//! Ported in part from Navidrome's `adapters/gotaglib/gotaglib.go` (GPL-3.0), © the Navidrome authors.
//!
//! Concrete `lofty` readers for MP3, FLAC, MP4/M4A/ALAC, Ogg Vorbis, Opus, Speex,
//! WAV, AIFF, APE, WavPack, Musepack, and AAC.
//!
//! Deliberately bypasses `TaggedFile::primary_tag()` / `SplitTag` to avoid `lofty 0.22` bugs:
//! - `Id3v2Tag::split_tag` drops 4-char `TXXX` descriptions (`MOOD`, `WORK`, `ISRC`, `ASIN`, ...);
//! - `Ilst::split_tag` drops multi-value MP4 atoms and integer atoms (`tmpo`, `rtng`, `cpil`);
//! - `OpusProperties` reports input sample rate instead of RFC 7845 / TagLib's fixed `48000` Hz;
//! - `FlacProperties` truncates 36-bit `total_samples` in a `u32` (patched directly from STREAMINFO).
//!
//! Which tag a file's properties come from follows TagLib's `TagUnion::properties()`: the first tag that
//! is present and not empty supplies all of them; tags are never merged field by field (measured with the
//! frozen Navidrome: an MP3 whose ID3v2 has no genre does not take the genre of its ID3v1 tag). The order is
//! TagLib's: MPEG ID3v2, APE, ID3v1; FLAC Vorbis comments, ID3v2, ID3v1; WAV ID3v2, RIFF INFO; APE, WavPack and
//! Musepack APE, ID3v1. Audio properties that `lofty` computes differently come from [`super::taglib_props`].

use std::io::{Read, Seek, SeekFrom};

use lofty::aac::AacFile;
use lofty::ape::{ApeFile, ApeTag};
use lofty::config::ParseOptions;
use lofty::file::AudioFile;
use lofty::flac::FlacFile;
use lofty::id3::v1::Id3v1Tag;
use lofty::id3::v2::{Frame, Id3v2Tag, SyncTextContentType, SynchronizedTextFrame, TimestampFormat};
use lofty::iff::aiff::AiffFile;
use lofty::iff::wav::{RiffInfoList, WavFile};
use lofty::mp4::{AtomData, AtomIdent, Ilst, Mp4Codec, Mp4File};
use lofty::mpeg::{Layer, MpegFile};
use lofty::musepack::{MpcFile, MpcStreamVersion};
use lofty::ogg::{OggPictureStorage, OpusFile, SpeexFile, VorbisComments, VorbisFile};
use lofty::properties::FileProperties;
use lofty::tag::{ItemValue, TagExt};
use lofty::wavpack::WavPackFile;

use super::taglib_props::{flac_props, mp4_props, mpeg_first_frame_kbps, mpeg_xing_props, ogg_props};
use super::{AudioProperties, ExtractedInfo, RawTags, default_parse_options, emit_ape_key_value, expand_id3_genre, id3v1_genre, push_tag, round_10ms};

/// How lyrics frames of an ID3v2 tag reach Navidrome: go-taglib reads the raw `USLT`/`SYLT` frames (with
/// their language) only for MPEG, WAV and AIFF files; elsewhere (DSF, DSDIFF, FLAC's ID3v2) only TagLib's
/// property map has them, as `LYRICS` (or `LYRICS:<description>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Id3Lyrics {
    RawFrames,
    PropertyMap,
}

fn props_from_lofty(p: &FileProperties, codec: &str) -> AudioProperties {
    AudioProperties {
        duration_ms: round_10ms(p.duration().as_millis() as u64),
        bit_rate: p.audio_bitrate().or_else(|| p.overall_bitrate()).unwrap_or(0).min(i32::MAX as u32) as i32,
        bit_depth: i32::from(p.bit_depth().unwrap_or(0)),
        sample_rate: p.sample_rate().unwrap_or(0).min(i32::MAX as u32) as i32,
        channels: i32::from(p.channels().unwrap_or(0)),
        codec: codec.to_string(),
    }
}

/// TagLib's ID3v1 `isEmpty`: no title, artist, album, comment, genre name, year or track.
fn id3v1_is_empty(t: &Id3v1Tag) -> bool {
    let blank = |s: &Option<String>| s.as_deref().is_none_or(|v| v.trim().is_empty());
    blank(&t.title)
        && blank(&t.artist)
        && blank(&t.album)
        && blank(&t.comment)
        && t.year.as_deref().is_none_or(|y| y.trim().parse::<u32>().unwrap_or(0) == 0)
        && t.track_number.is_none_or(|n| n == 0)
        && t.genre.and_then(id3v1_genre).is_none()
}

/// Options for re-reading only the tags of a file whose audio `lofty` cannot parse.
fn tags_only_options() -> ParseOptions {
    default_parse_options().read_properties(false)
}

pub fn parse_mpeg<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    let (mpeg, have_audio) = match MpegFile::read_from(reader, default_parse_options()) {
        Ok(f) => (f, true),
        Err(first_err) => {
            // No MPEG frame (a tag-only, truncated or junk file): TagLib still reads the tags, with empty audio
            // properties and no codec (its layer is 0).
            reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
            (MpegFile::read_from(reader, tags_only_options()).map_err(|_| first_err.to_string())?, false)
        }
    };

    let mut audio_properties = if have_audio {
        let codec = match mpeg.properties().layer() {
            Layer::Layer1 => "MP1",
            Layer::Layer2 => "MP2",
            Layer::Layer3 => "MP3",
        };
        props_from_lofty(&FileProperties::from(*mpeg.properties()), codec)
    } else {
        AudioProperties::default()
    };
    if have_audio {
        // A Xing/Info/VBRI header gives TagLib's length and bit rate.
        if let Some(x) = mpeg_xing_props(reader, file_len) {
            audio_properties.duration_ms = round_10ms(x.length_ms);
            audio_properties.bit_rate = x.bit_rate;
        } else if let Some(kbps) = mpeg_first_frame_kbps(reader, file_len) {
            // No VBR header: TagLib takes the first frame's bit rate.
            audio_properties.bit_rate = kbps;
        }
    }

    let mut tags = RawTags::new();
    let mut has_picture = false;
    if let Some(id3v2) = mpeg.id3v2().filter(|t| !t.is_empty()) {
        let tipl_even = leading_id3v2_bytes(reader, file_len).is_none_or(|raw| tipl_frames_even(&raw));
        extract_id3v2_tag_checked(id3v2, &mut tags, &mut has_picture, Id3Lyrics::RawFrames, tipl_even);
    } else if let Some(ape) = mpeg.ape().filter(|t| !t.is_empty()) {
        extract_ape_tag(ape, &mut tags, &mut has_picture);
    } else if let Some(id3v1) = mpeg.id3v1().filter(|t| !id3v1_is_empty(t)) {
        extract_id3v1(id3v1, &mut tags);
    }
    if !has_picture {
        has_picture = mpeg.id3v2().is_some_and(id3v2_has_picture) || mpeg.ape().is_some_and(ape_has_picture);
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: Vec::new() })
}

/// The raw ID3v2 tag at the start of a file, when it fits the allocation cap.
fn leading_id3v2_bytes<R: Read + Seek>(reader: &mut R, file_len: u64) -> Option<Vec<u8>> {
    let mut h = [0u8; 10];
    reader.seek(SeekFrom::Start(0)).ok()?;
    reader.read_exact(&mut h).ok()?;
    if &h[0..3] != b"ID3" || h[6..10].iter().any(|&b| b >= 0x80) {
        return None;
    }
    let size = (u64::from(h[6]) << 21) | (u64::from(h[7]) << 14) | (u64::from(h[8]) << 7) | u64::from(h[9]);
    let total = (10 + size).min(file_len);
    if total as usize > super::MAX_TAG_ALLOCATION {
        return None;
    }
    let mut buf = vec![0u8; total as usize];
    reader.seek(SeekFrom::Start(0)).ok()?;
    reader.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn id3v2_has_picture(tag: &Id3v2Tag) -> bool {
    tag.into_iter().any(|f| matches!(f, Frame::Picture(p) if !p.picture.data().is_empty()))
}

fn ape_has_picture(tag: &ApeTag) -> bool {
    tag.into_iter().any(|item| item.key().to_lowercase().starts_with("cover art") && matches!(item.value(), ItemValue::Binary(b) if !b.is_empty()))
}

pub fn parse_flac<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    let taglib = flac_props(reader, file_len);
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;

    let flac = FlacFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let mut audio_properties = props_from_lofty(&FileProperties::from(*flac.properties()), "");
    if let Some(p) = taglib {
        // TagLib's length (36-bit sample count) and bit rate (frames over length).
        audio_properties.duration_ms = round_10ms(p.length_ms);
        audio_properties.bit_rate = p.bit_rate;
    }

    let mut tags = RawTags::new();
    let mut has_picture = !flac.pictures().is_empty();
    let id3v1 = read_trailing_id3v1(reader, file_len);
    if let Some(vc) = flac.vorbis_comments().filter(|vc| vc.items().any(|(_, v)| !v.is_empty())) {
        extract_vorbis_comments(vc, &mut tags, &mut has_picture);
    } else if let Some(id3v2) = flac.id3v2().filter(|t| !t.is_empty()) {
        extract_id3v2_tag(id3v2, &mut tags, &mut has_picture, Id3Lyrics::PropertyMap);
    } else if let Some(v1) = id3v1.as_ref().filter(|t| !id3v1_is_empty(t)) {
        extract_id3v1(v1, &mut tags);
    }
    if let Some(vc) = flac.vorbis_comments() {
        has_picture |= !vc.pictures().is_empty();
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: Vec::new() })
}

/// The ID3v1 tag in a file's last 128 bytes, if any (for formats whose `lofty` reader ignores it).
fn read_trailing_id3v1<R: Read + Seek>(reader: &mut R, file_len: u64) -> Option<Id3v1Tag> {
    if file_len < 128 {
        return None;
    }
    let mut buf = [0u8; 128];
    reader.seek(SeekFrom::Start(file_len - 128)).ok()?;
    reader.read_exact(&mut buf).ok()?;
    if &buf[0..3] != b"TAG" {
        return None;
    }
    let text = |s: &[u8]| -> Option<String> {
        let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
        let v: String = s[..end].iter().map(|&b| b as char).collect::<String>().trim().to_string();
        (!v.is_empty()).then_some(v)
    };
    let (comment_end, track) = if buf[125] == 0 && buf[126] != 0 { (125, Some(buf[126])) } else { (127, None) };
    Some(Id3v1Tag {
        title: text(&buf[3..33]),
        artist: text(&buf[33..63]),
        album: text(&buf[63..93]),
        year: text(&buf[93..97]),
        comment: text(&buf[97..comment_end]),
        track_number: track,
        genre: Some(buf[127]),
    })
}

pub fn parse_mp4<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    let taglib = mp4_props(reader, file_len);
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mp4 = Mp4File::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let codec = match mp4.properties().codec() {
        Mp4Codec::AAC => "AAC",
        Mp4Codec::ALAC => "ALAC",
        Mp4Codec::MP3 => "MP3",
        Mp4Codec::FLAC => "FLAC",
        _ => "",
    };
    // TagLib names only AAC and ALAC (go-taglib's `extract_codec`).
    let codec = if matches!(codec, "AAC" | "ALAC") { codec } else { "" };
    let mut audio_properties = props_from_lofty(&FileProperties::from(mp4.properties().clone()), codec);
    if let Some(p) = taglib {
        if let Some(ms) = p.length_ms {
            audio_properties.duration_ms = round_10ms(ms);
        }
        if let Some(b) = p.bits_per_sample {
            audio_properties.bit_depth = b;
        }
        if let Some(b) = p.bit_rate {
            audio_properties.bit_rate = b;
        }
        if let Some(c) = p.channels {
            audio_properties.channels = c;
        }
        if let Some(sr) = p.sample_rate {
            audio_properties.sample_rate = sr;
        }
    }
    let mut tags = RawTags::new();
    let mut has_picture = false;

    if let Some(ilst) = mp4.ilst() {
        extract_mp4_ilst(ilst, &mut tags, &mut has_picture);
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: Vec::new() })
}

pub fn parse_ogg<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    // Inspect first Ogg page payload signature to distinguish Vorbis vs Opus vs Speex vs FLAC-in-Ogg.
    let mut header = [0u8; 64];
    let n = reader.read(&mut header).map_err(|e| e.to_string())?;
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;

    if n >= 28 && &header[0..4] == b"OggS" {
        let segs = header[26] as usize;
        let payload_start = 27 + segs;
        if payload_start + 8 <= n {
            let sig = &header[payload_start..payload_start + 8];
            if sig == b"OpusHead" {
                return parse_opus(reader, file_len);
            }
            if sig == b"Speex   " {
                return parse_speex(reader);
            }
        }
    }
    parse_vorbis(reader, file_len)
}

pub fn parse_vorbis<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    let ogg = VorbisFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let mut audio_properties = props_from_lofty(&FileProperties::from(*ogg.properties()), "");
    match ogg_props(reader, file_len, 3, ogg.properties().sample_rate(), 0) {
        Some(p) => {
            audio_properties.duration_ms = round_10ms(p.length_ms);
            audio_properties.bit_rate = p.bit_rate;
        }
        // TagLib's fallback: the nominal bit rate.
        None if ogg.properties().bitrate_nominal() > 0 => {
            audio_properties.bit_rate = (f64::from(ogg.properties().bitrate_nominal()) / 1000.0 + 0.5) as i32;
        }
        None => {}
    }
    let mut tags = RawTags::new();
    let mut has_picture = false;
    extract_vorbis_comments(ogg.vorbis_comments(), &mut tags, &mut has_picture);
    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: Vec::new() })
}

/// Opus's pre-skip (RFC 7845 §5.1: bytes 10..12 of `OpusHead`, little-endian).
fn opus_pre_skip<R: Read + Seek>(reader: &mut R) -> u64 {
    let mut head = [0u8; 27 + 255 + 19];
    if reader.seek(SeekFrom::Start(0)).is_err() || reader.read(&mut head).is_err() {
        return 0;
    }
    let payload = 27 + usize::from(head[26]);
    match head.get(payload..payload + 12) {
        Some(p) if &p[0..8] == b"OpusHead" => u64::from(u16::from_le_bytes([p[10], p[11]])),
        _ => 0,
    }
}

pub fn parse_opus<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    let pre_skip = opus_pre_skip(reader);
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let opus = OpusFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let mut audio_properties = props_from_lofty(&FileProperties::from(*opus.properties()), "");
    // RFC 7845 / TagLib always report 48000 Hz for Opus (lofty stores the input_sample_rate).
    audio_properties.sample_rate = 48_000;
    if let Some(p) = ogg_props(reader, file_len, 2, 48_000, pre_skip) {
        audio_properties.duration_ms = round_10ms(p.length_ms);
        audio_properties.bit_rate = p.bit_rate;
    }
    let mut tags = RawTags::new();
    let mut has_picture = false;
    extract_vorbis_comments(opus.vorbis_comments(), &mut tags, &mut has_picture);
    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: Vec::new() })
}

pub fn parse_speex<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let spx = SpeexFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let audio_properties = props_from_lofty(&FileProperties::from(*spx.properties()), "");
    let mut tags = RawTags::new();
    let mut has_picture = false;
    extract_vorbis_comments(spx.vorbis_comments(), &mut tags, &mut has_picture);
    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: Vec::new() })
}

pub fn parse_wav<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let wav = WavFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let audio_properties = props_from_lofty(&FileProperties::from(*wav.properties()), "");
    let mut tags = RawTags::new();
    let mut has_picture = false;

    // TagLib RIFF::WAV::File: ID3v2 if it is not empty, else RIFF INFO.
    if let Some(id3v2) = wav.id3v2().filter(|t| !t.is_empty()) {
        extract_id3v2_tag(id3v2, &mut tags, &mut has_picture, Id3Lyrics::RawFrames);
    } else if let Some(info) = wav.riff_info() {
        extract_riff_info(info, &mut tags);
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: Vec::new() })
}

pub fn parse_aiff<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let aiff = AiffFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let audio_properties = props_from_lofty(&FileProperties::from(aiff.properties().clone()), "");
    let mut tags = RawTags::new();
    let mut has_picture = false;

    // Match TagLib RIFF::AIFF::File: reads ID3v2 chunk only (AIFF NAME/AUTH text chunks are ignored by TagLib).
    if let Some(id3v2) = aiff.id3v2() {
        extract_id3v2_tag(id3v2, &mut tags, &mut has_picture, Id3Lyrics::RawFrames);
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: Vec::new() })
}

/// TagLib's APE, WavPack and Musepack files: the APE tag if it is not empty, else ID3v1.
fn ape_or_id3v1(ape: Option<&ApeTag>, id3v1: Option<&Id3v1Tag>, tags: &mut RawTags, has_picture: &mut bool) {
    if let Some(tag) = ape.filter(|t| !t.is_empty()) {
        extract_ape_tag(tag, tags, has_picture);
    } else if let Some(v1) = id3v1.filter(|t| !id3v1_is_empty(t)) {
        extract_id3v1(v1, tags);
    }
    if !*has_picture {
        *has_picture = ape.is_some_and(ape_has_picture);
    }
}

pub fn parse_ape<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let ape = ApeFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let audio_properties = props_from_lofty(&FileProperties::from(ape.properties().clone()), "");
    let mut tags = RawTags::new();
    let mut has_picture = false;
    ape_or_id3v1(ape.ape(), ape.id3v1(), &mut tags, &mut has_picture);
    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: Vec::new() })
}

pub fn parse_wavpack<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let wv = WavPackFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let audio_properties = props_from_lofty(&FileProperties::from(*wv.properties()), "");
    let mut tags = RawTags::new();
    let mut has_picture = false;
    ape_or_id3v1(wv.ape(), wv.id3v1(), &mut tags, &mut has_picture);

    if audio_properties.sample_rate == 0 && audio_properties.channels == 0 && tags.is_empty() {
        return Err("wavpack: missing valid wvpk header".into());
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: Vec::new() })
}

pub fn parse_mpc<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let mpc = MpcFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let codec = match mpc.stream_version() {
        MpcStreamVersion::Sv8 => "MPC8",
        MpcStreamVersion::Sv7 => "MPC7",
        MpcStreamVersion::Sv4to6 => "",
    };
    let audio_properties = props_from_lofty(&FileProperties::from(mpc.properties().clone()), codec);
    let mut tags = RawTags::new();
    let mut has_picture = false;
    ape_or_id3v1(mpc.ape(), mpc.id3v1(), &mut tags, &mut has_picture);
    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: Vec::new() })
}

pub fn parse_aac<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let aac = AacFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let audio_properties = props_from_lofty(&FileProperties::from(*aac.properties()), "AAC");
    let mut tags = RawTags::new();
    let mut has_picture = false;

    if let Some(id3v2) = aac.id3v2().filter(|t| !t.is_empty()) {
        extract_id3v2_tag(id3v2, &mut tags, &mut has_picture, Id3Lyrics::RawFrames);
    } else if let Some(id3v1) = aac.id3v1().filter(|t| !id3v1_is_empty(t)) {
        extract_id3v1(id3v1, &mut tags);
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: Vec::new() })
}

/// Extracts all ID3v2 frames directly from `Id3v2Tag` without going through `lofty::SplitTag`.
/// Whether every `TIPL`/`IPLS` frame of a raw ID3v2 tag has an even number of fields, counted as TagLib counts
/// them (trailing terminators dropped, empty fields skipped). TagLib drops a frame with an odd count whole;
/// `lofty` keeps its complete pairs, so the raw bytes decide. Tags it cannot walk (tag-level unsynchronisation,
/// a frame-level transformation) count as even.
pub fn tipl_frames_even(raw: &[u8]) -> bool {
    if raw.len() < 10 || &raw[0..3] != b"ID3" || raw[6..10].iter().any(|&b| b >= 0x80) {
        return true;
    }
    let version = raw[3];
    let flags = raw[5];
    if !(2..=4).contains(&version) || (flags & 0x80 != 0 && version < 4) {
        return true;
    }
    let size = (usize::from(raw[6]) << 21) | (usize::from(raw[7]) << 14) | (usize::from(raw[8]) << 7) | usize::from(raw[9]);
    let end = size.saturating_add(10).min(raw.len());
    let mut pos = 10usize;
    if flags & 0x40 != 0 && version >= 3 {
        let Some(e) = raw.get(pos..pos + 4) else { return true };
        pos += if version == 3 {
            4 + u32::from_be_bytes([e[0], e[1], e[2], e[3]]) as usize
        } else {
            (usize::from(e[0] & 0x7f) << 21) | (usize::from(e[1] & 0x7f) << 14) | (usize::from(e[2] & 0x7f) << 7) | usize::from(e[3] & 0x7f)
        };
    }
    let hdr = if version == 2 { 6 } else { 10 };
    for _ in 0..super::MAX_CHUNKS {
        let Some(h) = raw.get(pos..pos + hdr).filter(|_| pos + hdr <= end) else { break };
        if h[0] == 0 {
            break;
        }
        let (id, fsize, fflags) = match version {
            2 => (&h[0..3], (usize::from(h[3]) << 16) | (usize::from(h[4]) << 8) | usize::from(h[5]), 0u8),
            3 => (&h[0..4], u32::from_be_bytes([h[4], h[5], h[6], h[7]]) as usize, h[9]),
            _ => (
                &h[0..4],
                (usize::from(h[4] & 0x7f) << 21) | (usize::from(h[5] & 0x7f) << 14) | (usize::from(h[6] & 0x7f) << 7) | usize::from(h[7] & 0x7f),
                h[9],
            ),
        };
        let Some(body) = raw.get(pos + hdr..pos + hdr + fsize).filter(|_| pos + hdr + fsize <= end) else { break };
        if matches!(id, b"TIPL" | b"IPLS" | b"IPL") && fflags & 0x0f == 0 && !body.is_empty() {
            let wide = matches!(body[0], 1 | 2);
            let mut text = &body[1..];
            // Drop the trailing terminators (keeping UTF-16's two-byte alignment).
            let mut len = text.len();
            while len > 0 && text[len - 1] == 0 {
                len -= 1;
            }
            if wide && len % 2 == 1 {
                len += 1;
            }
            text = &text[..len.min(text.len())];
            let fields = if wide {
                text.chunks(2).collect::<Vec<_>>().split(|c| *c == [0, 0]).filter(|f| !f.is_empty()).count()
            } else {
                text.split(|&b| b == 0).filter(|f| !f.is_empty()).count()
            };
            if fields % 2 != 0 {
                return false;
            }
        }
        pos += hdr + fsize;
    }
    true
}

pub fn extract_id3v2_tag(tag: &Id3v2Tag, tags: &mut RawTags, has_picture: &mut bool, lyrics: Id3Lyrics) {
    extract_id3v2_tag_checked(tag, tags, has_picture, lyrics, true);
}

/// [`extract_id3v2_tag`], with `tipl_even` from [`tipl_frames_even`] on the tag's raw bytes.
pub fn extract_id3v2_tag_checked(tag: &Id3v2Tag, tags: &mut RawTags, has_picture: &mut bool, lyrics: Id3Lyrics, tipl_even: bool) {
    let mut tyer: Option<String> = None;
    let mut tdat: Option<String> = None;
    let mut empty_desc_comments: Vec<String> = Vec::new();
    let mut other_comments: Vec<(String, String)> = Vec::new();

    for frame in tag {
        let id = frame.id_str().to_lowercase();
        match frame {
            Frame::Picture(p) => {
                if !p.picture.data().is_empty() {
                    *has_picture = true;
                }
            }
            Frame::Text(f) => {
                let parts: Vec<&str> = f.value.split('\0').filter(|s| !s.is_empty()).collect();
                if parts.is_empty() {
                    continue;
                }
                match id.as_str() {
                    "tcon" => {
                        for p in parts {
                            for g in expand_id3_genre(p) {
                                push_tag(tags, "tcon", g);
                            }
                        }
                    }
                    "trck" => {
                        for p in parts {
                            push_tag(tags, "tracknumber", p.to_string());
                        }
                    }
                    "tpos" => {
                        for p in parts {
                            push_tag(tags, "discnumber", p.to_string());
                        }
                    }
                    "mvin" => {
                        // ID3v2 MVIN can be "1/4"
                        if let Some((num, tot)) = parts[0].split_once('/') {
                            push_tag(tags, "mvin", num.to_string());
                            push_tag(tags, "movementtotal", tot.to_string());
                        } else {
                            push_tag(tags, "mvin", parts[0].to_string());
                        }
                    }
                    "tyer" => {
                        tyer = Some(parts[0].to_string());
                    }
                    "tdat" => {
                        tdat = Some(parts[0].to_string());
                    }
                    "tsse" => {
                        // Match TagLib ID3v2 PropertyMap: TSSE maps to ENCODING (not ENCODERSETTINGS).
                        for p in parts {
                            push_tag(tags, "encoding", p.to_string());
                        }
                    }
                    _ => {
                        for p in parts {
                            push_tag(tags, &id, p.to_string());
                        }
                    }
                }
            }
            Frame::Timestamp(f) => {
                let formatted = f.timestamp.to_string();
                push_tag(tags, &id, formatted);
            }
            Frame::UserText(f) => {
                let desc = f.description.to_lowercase();
                let parts: Vec<&str> = f.content.split('\0').filter(|s| !s.is_empty()).collect();
                if parts.is_empty() {
                    continue;
                }
                // Check for TXXX performer MBIDs or TXXX:<custom> tags.
                // Emit both `txxx:<desc>` and (when not colliding with standard ID3 frame IDs) `<desc>`,
                // matching TagLib's PropertyMap behavior (where TXXX:ALBUMVERSION → albumversion,
                // TXXX:MOOD → mood, TXXX:MusicBrainz Performer Id → txxx:musicbrainz performer id).
                let txxx_key = format!("txxx:{desc}");
                for p in &parts {
                    push_tag(tags, &txxx_key, (*p).to_string());
                }
                if !desc.is_empty() && (!is_standard_id3_frame_id(&desc) || desc == "tcmp") && desc != "lyrics" && !desc.starts_with("lyrics:") {
                    for p in &parts {
                        push_tag(tags, &desc, (*p).to_string());
                    }
                }
            }
            Frame::KeyValue(f) => {
                if (id == "tipl" || id == "ipls") && !tipl_even {
                    continue;
                }
                if id == "tipl" || id == "ipls" {
                    // TagLib's `makeTIPLProperties`: every role must be one it knows (any case), or the whole
                    // frame is dropped; a role without a person (an odd field count) drops it too. Names are
                    // split on commas. Measured with the frozen Navidrome (`mastering` drops the frame).
                    let mapped: Option<Vec<(&str, &str)>> = f
                        .key_value_pairs
                        .iter()
                        .map(|(k, v)| {
                            let role = match k.to_uppercase().as_str() {
                                "ARRANGER" => "arranger",
                                "ENGINEER" => "engineer",
                                "PRODUCER" => "producer",
                                "DJ-MIX" => "djmixer",
                                "MIX" => "mixer",
                                _ => return None,
                            };
                            (!v.is_empty()).then_some((role, v.as_str()))
                        })
                        .collect();
                    for (role, names) in mapped.unwrap_or_default() {
                        for name in names.split(',') {
                            push_tag(tags, role, name.to_string());
                        }
                    }
                } else if id == "tmcl" {
                    // TagLib's `makeTMCLProperties`: `PERFORMER:<INSTRUMENT>`, names split on commas.
                    if f.key_value_pairs.iter().any(|(_, v)| v.is_empty()) {
                        continue;
                    }
                    for (inst, person) in &f.key_value_pairs {
                        let perf_key = format!("performer:{}", inst.to_lowercase());
                        for p in person.split(',') {
                            push_tag(tags, &perf_key, p.to_string());
                        }
                    }
                }
            }
            Frame::Comment(f) => {
                // TagLib's property map: `COMMENT` for an empty description, `COMMENT:<DESCRIPTION>` otherwise
                // (an MP3 whose only comment has a description has no comment in Navidrome: measured).
                if f.content.is_empty() {
                    continue;
                }
                if f.description.is_empty() {
                    empty_desc_comments.push(f.content.clone());
                } else {
                    other_comments.push((format!("comment:{}", f.description.to_lowercase()), f.content.clone()));
                }
            }
            Frame::UnsynchronizedText(f) => {
                if f.content.is_empty() {
                    continue;
                }
                // The property map has `LYRICS` (or `LYRICS:<description>`); go-taglib adds the raw frame's
                // language as `lyrics:<lang>` for MPEG, WAV and AIFF only.
                let generic = if f.description.is_empty() { "lyrics".to_string() } else { format!("lyrics:{}", f.description.to_lowercase()) };
                push_tag(tags, &generic, f.content.clone());
                if lyrics == Id3Lyrics::RawFrames {
                    let lang = normalize_id3_lang(f.language);
                    push_tag(tags, &format!("lyrics:{lang}"), f.content.clone());
                }
            }
            Frame::UniqueFileIdentifier(f) => {
                let owner = f.owner.to_lowercase();
                let ident = String::from_utf8_lossy(&f.identifier).trim_end_matches('\0').to_string();
                if !ident.is_empty() {
                    push_tag(tags, &format!("ufid:{owner}"), ident);
                }
            }
            Frame::Url(f) => {
                push_tag(tags, &id, f.url().to_string());
            }
            Frame::UserUrl(f) => {
                let desc = f.description.to_lowercase();
                push_tag(tags, &format!("wxxx:{desc}"), f.content.clone());
                if desc.is_empty() || desc == "website" {
                    push_tag(tags, "website", f.content.clone());
                }
            }
            Frame::Binary(f) if id == "sylt" && lyrics == Id3Lyrics::RawFrames => {
                if let Ok(sylt) = SynchronizedTextFrame::parse(&f.data, f.flags()) {
                    if let Some(lrc) = format_sylt_as_lrc(&sylt) {
                        let lang = normalize_id3_lang(sylt.language);
                        push_tag(tags, &format!("lyrics:{lang}"), lrc);
                    }
                }
            }
            _ => {}
        }
    }

    for c in empty_desc_comments {
        push_tag(tags, "comment", c);
    }
    for (key, c) in other_comments {
        push_tag(tags, &key, c);
    }
    // go-taglib's `parseID3v2Frames`: with language-tagged lyrics from the raw frames, the generic key goes.
    if lyrics == Id3Lyrics::RawFrames && tags.keys().any(|k| k.starts_with("lyrics:")) {
        tags.remove("lyrics");
    }

    // Combine ID3v2.3 TYER + TDAT (DDMM) into tdrc if tdrc is absent
    if !tags.contains_key("tdrc") {
        if let Some(year) = tyer {
            let combined = match tdat {
                Some(ref d) if d.len() == 4 && d.bytes().all(|b| b.is_ascii_digit()) => {
                    // TDAT is DDMM
                    let dd = &d[0..2];
                    let mm = &d[2..4];
                    format!("{year}-{mm}-{dd}")
                }
                _ => year,
            };
            push_tag(tags, "tdrc", combined);
        }
    }
}

fn normalize_id3_lang(lang: [u8; 3]) -> String {
    if lang.iter().all(|b| b.is_ascii_alphabetic()) { String::from_utf8_lossy(&lang).to_ascii_lowercase() } else { "xxx".to_string() }
}

fn format_sylt_as_lrc(sylt: &SynchronizedTextFrame<'_>) -> Option<String> {
    if sylt.timestamp_format != TimestampFormat::MS {
        return None;
    }
    if !matches!(sylt.content_type, SyncTextContentType::Lyrics | SyncTextContentType::Other) {
        return None;
    }
    if sylt.content.is_empty() {
        return None;
    }
    let mut out = String::new();
    for (ms, text) in &sylt.content {
        let total_sec = ms / 1000;
        let minutes = total_sec / 60;
        let seconds = total_sec % 60;
        let centis = (ms % 1000) / 10;
        // Strip leading newline that many ID3v2 SYLT writers prepend to each synced line
        let clean = text.trim_matches(|c| c == '\r' || c == '\n');
        out.push_str(&format!("[{minutes:02}:{seconds:02}.{centis:02}]{clean}\n"));
    }
    Some(out)
}

fn is_standard_id3_frame_id(s: &str) -> bool {
    matches!(
        s,
        "tit1"
            | "tit2"
            | "tit3"
            | "tpe1"
            | "tpe2"
            | "tpe3"
            | "tpe4"
            | "talb"
            | "tcom"
            | "tcon"
            | "tcop"
            | "tenc"
            | "text"
            | "tkey"
            | "tlan"
            | "tmed"
            | "tmoo"
            | "tpos"
            | "tpub"
            | "trck"
            | "tsrc"
            | "tsse"
            | "tsst"
            | "tbpm"
            | "tcmp"
            | "tdrc"
            | "tdor"
            | "tdrl"
            | "tory"
            | "tyer"
            | "tdat"
            | "tsoa"
            | "tsop"
            | "tsot"
            | "tso2"
            | "tsoc"
            | "tipl"
            | "ipls"
            | "tmcl"
            | "uslt"
            | "sylt"
            | "comm"
            | "ufid"
            | "woar"
            | "wcop"
            | "mvnm"
            | "mvin"
            | "grp1"
    )
}

/// Extracts all Vorbis Comment items directly (preserving multi-values and case-lowered keys).
pub fn extract_vorbis_comments(vc: &VorbisComments, tags: &mut RawTags, has_picture: &mut bool) {
    if !vc.pictures().is_empty() {
        *has_picture = true;
    }
    for (k, v) in vc.items() {
        if v.is_empty() {
            continue;
        }
        let key_lower = k.to_lowercase();
        if key_lower == "metadata_block_picture" {
            *has_picture = true;
            continue;
        }
        push_tag(tags, &key_lower, v.to_string());
    }
}

/// Extracts all MP4 `Ilst` atoms directly without `lofty::SplitTag` data loss.
pub fn extract_mp4_ilst(ilst: &Ilst, tags: &mut RawTags, has_picture: &mut bool) {
    for atom in ilst {
        match atom.ident() {
            AtomIdent::Fourcc(fourcc) => extract_mp4_fourcc(fourcc, atom.data(), tags, has_picture),
            AtomIdent::Freeform { mean, name } => {
                let mean_lower = mean.to_lowercase();
                let name_lower = name.to_lowercase();
                let full_key = format!("----:{mean_lower}:{name_lower}");
                let is_itunes = mean.eq_ignore_ascii_case("com.apple.iTunes");
                for data in atom.data() {
                    if let Some(s) = atom_data_to_string(data) {
                        push_tag(tags, &full_key, s.clone());
                        if is_itunes && !name_lower.is_empty() {
                            // Matches `gotaglib.go:parseMP4Atoms`: strip `----:com.apple.iTunes:`
                            // Avoid colliding with pair keys that already match via `----:com.apple.itunes:...`
                            if !name_lower.starts_with("musicbrainz performer id") && name_lower != "lyrics" && !name_lower.starts_with("lyrics:") {
                                push_tag(tags, &name_lower, s);
                            }
                        }
                    }
                }
            }
        }
    }
}

fn extract_mp4_fourcc<'a>(fourcc: &[u8; 4], data_iter: impl Iterator<Item = &'a AtomData>, tags: &mut RawTags, has_picture: &mut bool) {
    if fourcc == b"covr" {
        for d in data_iter {
            if matches!(d, AtomData::Picture(p) if !p.data().is_empty()) || matches!(d, AtomData::Unknown { data, .. } if !data.is_empty()) {
                *has_picture = true;
            }
        }
        return;
    }

    if fourcc == b"trkn" || fourcc == b"disk" {
        let (num_key, tot_key) = if fourcc == b"trkn" { ("tracknumber", "tracktotal") } else { ("discnumber", "disctotal") };
        for d in data_iter {
            if let AtomData::Unknown { data, .. } = d {
                if data.len() >= 4 {
                    let num = u16::from_be_bytes([data[2], data[3]]);
                    if num > 0 {
                        push_tag(tags, num_key, num.to_string());
                    }
                }
                if data.len() >= 6 {
                    let tot = u16::from_be_bytes([data[4], data[5]]);
                    if tot > 0 {
                        push_tag(tags, tot_key, tot.to_string());
                    }
                }
            }
        }
        return;
    }

    if fourcc == b"gnre" {
        for d in data_iter {
            let code_opt = match d {
                AtomData::Unknown { data, .. } if data.len() >= 2 => Some(u16::from_be_bytes([data[0], data[1]])),
                AtomData::UnsignedInteger(n) => Some(*n as u16),
                AtomData::SignedInteger(n) if *n > 0 => Some(*n as u16),
                _ => None,
            };
            if let Some(code) = code_opt {
                if code >= 1 {
                    if let Some(name) = id3v1_genre((code - 1) as u8) {
                        push_tag(tags, "genre", name.to_string());
                    }
                }
            }
        }
        return;
    }

    let mapped_key: Option<&str> = match fourcc {
        b"\xa9nam" => Some("©nam"),
        b"\xa9ART" => Some("©art"),
        b"\xa9alb" => Some("©alb"),
        b"\xa9day" => Some("©day"),
        b"\xa9wrt" => Some("©wrt"),
        b"\xa9gen" => Some("©gen"),
        b"\xa9cmt" => Some("©cmt"),
        b"\xa9too" => Some("©too"),
        b"\xa9grp" => Some("©grp"),
        b"\xa9lyr" => Some("lyrics"),
        b"\xa9mvn" => Some("©mvn"),
        b"\xa9wrk" => Some("©wrk"),
        b"\xa9dir" => Some("©dir"),
        b"aART" => Some("aart"),
        b"sonm" => Some("sonm"),
        b"soar" => Some("soar"),
        b"soaa" => Some("soaa"),
        b"soal" => Some("soal"),
        b"soco" => Some("soco"),
        b"cprt" => Some("cprt"),
        b"tmpo" => Some("tmpo"),
        b"cpil" => Some("cpil"),
        b"rtng" => Some("rtng"),
        b"\xa9mvi" | b"mvi " => Some("mvi"),
        b"\xa9mvc" | b"mvc " => Some("mvc"),
        _ => None,
    };

    if let Some(key) = mapped_key {
        for d in data_iter {
            if let Some(val) = atom_data_to_string(d) {
                if key == "©day" {
                    // TagLib PropertyMap maps ©day to DATE while gotaglib raw atoms also keep ©day.
                    push_tag(tags, "date", val.clone());
                }
                push_tag(tags, key, val);
            }
        }
    }
}

fn atom_data_to_string(data: &AtomData) -> Option<String> {
    match data {
        AtomData::UTF8(s) | AtomData::UTF16(s) => Some(s.clone()),
        AtomData::SignedInteger(n) => Some(n.to_string()),
        AtomData::UnsignedInteger(n) => Some(n.to_string()),
        AtomData::Bool(b) => Some(if *b { "1".to_string() } else { "0".to_string() }),
        AtomData::Picture(_) | AtomData::Unknown { .. } => None,
    }
}

/// Extracts all APEv2 items directly (splitting `\0`-delimited multi-values).
pub fn extract_ape_tag(ape: &ApeTag, tags: &mut RawTags, has_picture: &mut bool) {
    for item in ape {
        let key_lower = item.key().to_lowercase();
        match item.value() {
            ItemValue::Binary(b) => {
                if key_lower.starts_with("cover art") && !b.is_empty() {
                    *has_picture = true;
                }
            }
            ItemValue::Text(s) | ItemValue::Locator(s) => {
                for part in s.split('\0') {
                    if !part.is_empty() {
                        emit_ape_key_value(&key_lower, part, tags);
                    }
                }
            }
        }
    }
}

/// The RIFF INFO chunks that reach Navidrome, under TagLib's property names, measured with the frozen
/// Navidrome (a WAV carrying 23 INFO chunks): `IENG` becomes the arranger, `IPRT` the track number; `ITRK`,
/// `TRCK`, `IPRO`, `IALB`, `IDIT`, `YEAR`, `TORG`, `IKEY`, `ISBJ`, `IENC` and `ISFT` reach no column or tag, so
/// they are dropped here too (passing them on raw would let `itrk`, `ipro` and others match Navidrome's aliases).
const RIFF_INFO_KEYS: &[(&str, &str)] = &[
    ("INAM", "title"),
    ("IART", "artist"),
    ("IPRD", "album"),
    ("IGNR", "genre"),
    ("ICRD", "date"),
    ("IPRT", "tracknumber"),
    ("ICMT", "comment"),
    ("ICOP", "copyright"),
    ("IENG", "arranger"),
    ("IMUS", "composer"),
    ("IWRI", "lyricist"),
    ("ISRC", "isrc"),
    ("ITCH", "encodedby"),
    ("ILNG", "language"),
    ("IBPM", "bpm"),
];

fn extract_riff_info(info: &RiffInfoList, tags: &mut RawTags) {
    for (k, v) in info {
        if v.is_empty() {
            continue;
        }
        if let Some((_, key)) = RIFF_INFO_KEYS.iter().find(|(id, _)| id.eq_ignore_ascii_case(k)) {
            push_tag(tags, key, v.to_string());
        }
    }
}

/// An ID3v1 tag as TagLib's property map has it (used only when it is the first non-empty tag).
fn extract_id3v1(id3v1: &Id3v1Tag, tags: &mut RawTags) {
    let mut put = |key: &str, val: Option<&String>| {
        if let Some(v) = val.map(|s| s.trim()).filter(|s| !s.is_empty()) {
            push_tag(tags, key, v.to_string());
        }
    };
    put("title", id3v1.title.as_ref());
    put("artist", id3v1.artist.as_ref());
    put("album", id3v1.album.as_ref());
    put("date", id3v1.year.as_ref().filter(|y| y.trim().parse::<u32>().unwrap_or(0) != 0));
    put("comment", id3v1.comment.as_ref());
    if let Some(track) = id3v1.track_number.filter(|&t| t > 0) {
        push_tag(tags, "tracknumber", track.to_string());
    }
    if let Some(g) = id3v1.genre.and_then(id3v1_genre) {
        push_tag(tags, "genre", g.to_string());
    }
}
