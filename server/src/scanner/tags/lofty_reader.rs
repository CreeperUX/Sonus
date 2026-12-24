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

use lofty::ape::ApeFile;
use lofty::config::ParseOptions;
use lofty::file::AudioFile;
use lofty::flac::FlacFile;
use lofty::id3::v2::{Frame, Id3v2Tag, SyncTextContentType, SynchronizedTextFrame, TimestampFormat};
use lofty::iff::aiff::AiffFile;
use lofty::iff::wav::{RiffInfoList, WavFile};
use lofty::mp4::{AtomData, AtomIdent, Ilst, Mp4Codec, Mp4File};
use lofty::mpeg::{Layer, MpegFile};
use lofty::musepack::{MpcFile, MpcStreamVersion};
use lofty::ogg::{OggPictureStorage, OpusFile, SpeexFile, VorbisComments, VorbisFile};
use lofty::properties::FileProperties;
use lofty::tag::TagExt;
use lofty::wavpack::WavPackFile;

use super::taglib_props::{adts_props, flac_props, mp4_props, mpeg_first_frame_kbps, mpeg_xing_props, ogg_props};
use super::{AudioProperties, ExtractedInfo, RawTags, default_parse_options, expand_id3_genre, push_tag, round_10ms, taglib_genre};

/// What a file read again without its pictures says (`read_or_without_pictures`).
const BIG_PICTURE: &str = "a picture over 20 MiB: not read (the per-block limit), only its presence kept";

/// `lofty` refuses to allocate a block over `MAX_TAG_ALLOCATION` (decision 6e). A file whose picture is that big is
/// read again without pictures (skipped, never read), and the caller notes with a reader of its own whether one is
/// there: TagLib reads the file whole, and Go stores of the picture only that it is there. True when read again.
fn read_or_without_pictures<R: Read + Seek, T>(reader: &mut R, read: impl Fn(&mut R, ParseOptions) -> lofty::error::Result<T>) -> Result<(T, bool), String> {
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    match read(reader, default_parse_options()) {
        Ok(f) => Ok((f, false)),
        Err(e) if matches!(e.kind(), lofty::error::ErrorKind::TooMuchData) => {
            reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
            read(reader, default_parse_options().read_cover_art(false)).map(|f| (f, true)).map_err(|e| e.to_string())
        }
        Err(e) => Err(e.to_string()),
    }
}

/// The file's `ftyp` and `moov` atoms with every `covr` atom of `moov.udta.meta.ilst` left out, never read (its data
/// may be over the per-block limit), the sizes of `moov`, `udta`, `meta` and `ilst` lowered to match. `lofty` reads
/// the tags from it (it reads `ilst` whole); the audio properties come from the file itself. None when there is no
/// `covr` to leave out, or what is left is still over the limit.
fn mp4_without_covr<R: Read + Seek>(reader: &mut R, file_len: u64) -> Option<Vec<u8>> {
    use super::taglib_props::{Atom, mp4_children};
    let content = |a: &Atom| (a.offset + a.header, a.offset + a.length);
    let find = |list: Vec<Atom>, name: &[u8; 4]| list.into_iter().find(|a| &a.name == name);
    let top = mp4_children(reader, 0, file_len);
    let ftyp = *top.iter().find(|a| &a.name == b"ftyp")?;
    let moov = *top.iter().find(|a| &a.name == b"moov")?;
    let (s, e) = content(&moov);
    let udta = find(mp4_children(reader, s, e), b"udta")?;
    let (s, e) = content(&udta);
    let meta = find(mp4_children(reader, s, e), b"meta")?;
    // `meta` is a full box (version and flags first), unless written the QuickTime way: lofty's `meta_is_full` takes
    // it as such when one of these names follows where the version would be
    let (s, e) = content(&meta);
    let mut probe = [0u8; 8];
    let quicktime = reader.seek(SeekFrom::Start(s)).is_ok()
        && reader.read_exact(&mut probe).is_ok()
        && [b"hdlr", b"ilst", b"mhdr", b"ctry", b"lang"].iter().any(|n| &probe[4..8] == *n);
    let ilst = find(mp4_children(reader, if quicktime { s } else { s + 4 }, e), b"ilst")?;
    let (s, e) = content(&ilst);
    let covrs: Vec<Atom> = mp4_children(reader, s, e).into_iter().filter(|a| &a.name == b"covr").collect();
    let removed: u64 = covrs.iter().map(|a| a.length).sum();
    let kept = ftyp.length + moov.length - removed;
    if covrs.is_empty() || kept as usize > super::MAX_TAG_ALLOCATION {
        return None;
    }
    let mut out = Vec::with_capacity(kept as usize);
    let mut copy = |from: u64, to: u64, out: &mut Vec<u8>| -> Option<()> {
        reader.seek(SeekFrom::Start(from)).ok()?;
        let mut part = vec![0u8; usize::try_from(to - from).ok()?];
        reader.read_exact(&mut part).ok()?;
        out.extend_from_slice(&part);
        Some(())
    };
    copy(ftyp.offset, ftyp.offset + ftyp.length, &mut out)?;
    let base = out.len() as u64;
    let mut at = moov.offset;
    for c in &covrs {
        copy(at, c.offset, &mut out)?;
        at = c.offset + c.length;
    }
    copy(at, moov.offset + moov.length, &mut out)?;
    // the atoms around the `covr`s, smaller by what was left out (their headers come before it)
    for a in [moov, udta, meta, ilst] {
        let offset = usize::try_from(base + a.offset - moov.offset).ok()?;
        let size = a.length - removed;
        if a.header == 16 {
            out[offset + 8..offset + 16].copy_from_slice(&size.to_be_bytes());
        } else {
            out[offset..offset + 4].copy_from_slice(&u32::try_from(size).ok()?.to_be_bytes());
        }
    }
    Some(out)
}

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

/// Options for re-reading only the tags of a file whose audio `lofty` cannot parse.
fn tags_only_options() -> ParseOptions {
    default_parse_options().read_properties(false)
}

pub fn parse_mpeg<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    read_mpeg(reader, file_len, true)
}

/// An ADTS (`.aac`) file as TagLib 2 reads it: with its MPEG reader, so its tags are an MPEG file's (ID3v2, else
/// APE, else ID3v1) and its properties the first ADTS header's ([`adts_props`]). `lofty`'s own AAC
/// reader is not used: it refuses streams ffmpeg writes ("invalid sample frequency index").
pub fn parse_aac<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    let adts = adts_props(reader, file_len);
    let mut info = read_mpeg(reader, file_len, false)?;
    if let Some(p) = adts {
        info.audio_properties = AudioProperties { codec: "AAC".to_string(), sample_rate: p.sample_rate, channels: p.channels, ..AudioProperties::default() };
    }
    Ok(info)
}

/// An MPEG file's tags (and, with `read_audio`, its audio properties) as TagLib's MPEG reader has them.
fn read_mpeg<R: Read + Seek>(reader: &mut R, file_len: u64, read_audio: bool) -> Result<ExtractedInfo, String> {
    let first_options = || if read_audio { default_parse_options() } else { tags_only_options() };
    // `lofty` on a whole stream: with audio when asked, else (no MPEG frame: a tag-only, truncated or junk file)
    // the tags alone, as TagLib reads them with empty audio properties and no codec (its layer is 0).
    let read = |mut r: &mut dyn ReadSeek| -> Result<(MpegFile, bool), String> {
        r.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        match MpegFile::read_from(&mut r, first_options()) {
            Ok(f) => Ok((f, read_audio)),
            Err(first_err) => {
                r.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
                MpegFile::read_from(&mut r, tags_only_options()).map(|f| (f, false)).map_err(|_| first_err.to_string())
            }
        }
    };
    // A leading ID3v2 tag over the allocation cap (a huge cover), or one `lofty` refuses (a frame it cannot
    // decode), is read frame by frame ([`super::read_id3v2_capped_as`]) and `lofty` reads only what follows it:
    // the tag never has to fit in memory, and one bad frame does not cost the file its tags and audio.
    let leading = leading_id3v2_len(reader, file_len);
    let oversized = leading.is_some_and(|n| n > super::MAX_TAG_ALLOCATION as u64);
    let direct = if oversized { None } else { Some(read(reader)) };
    let mut walked = ExtractedInfo::default();
    let mut walked_non_empty = None;
    let (mpeg, have_audio) = match (direct, leading) {
        (Some(Ok(read_whole)), _) => read_whole,
        (Some(Err(e)), None) => return Err(e),
        (direct, Some(len)) => {
            walked_non_empty =
                Some(super::read_id3v2_capped_as(reader, 0, file_len, &mut walked.tags, &mut walked.has_picture, &mut walked.warnings, Id3Lyrics::RawFrames));
            let mut rest = OffsetReader::new(reader, len.min(file_len), file_len)?;
            match read(&mut rest) {
                Ok(read_rest) => read_rest,
                Err(e) => {
                    // Nothing `lofty` accepts after the tag (no audio, no APE or ID3v1 it reads): TagLib still
                    // has the tag (measured: a tag-only MP3 with a 21 MiB cover keeps its title and cover), else
                    // what is at the end of the file.
                    let mut info = ExtractedInfo { warnings: walked.warnings, ..ExtractedInfo::default() };
                    if walked_non_empty == Some(true) {
                        info.tags = walked.tags;
                        info.has_picture = walked.has_picture;
                    } else {
                        super::read_trailing_ape_and_id3v1(reader, file_len, &mut info.tags, &mut info.has_picture);
                        if info.tags.is_empty() && !info.has_picture {
                            return Err(direct.and_then(Result::err).unwrap_or(e));
                        }
                    }
                    return Ok(info);
                }
            }
        }
        (None, None) => unreachable!("an oversized tag has a length"),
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
        } else {
            // TagLib finds no frame whose successor matches it: no audio properties and no codec, whatever
            // `lofty` accepted (measured: 44.1 and 48 kHz frames alternating).
            audio_properties = AudioProperties::default();
        }
    }

    // The first tag that is not empty, never merged: ID3v2, then APE, then ID3v1. A walked ID3v2 tag holding only
    // a skipped picture is not empty either.
    // The APE and ID3v1 tags are read here, not by `lofty` (`super::read_trailing_ape`, `super::taglib_id3v1`).
    let (checks, taglib_tag) = taglib_checks(leading_id3v2_bytes(reader, file_len));
    let id3v1 = super::read_trailing_id3v1(reader, file_len);
    let (ape, _) = super::read_trailing_ape(reader, file_len, id3v1.is_some());
    let ape = ape.unwrap_or_default();
    let mut tags = RawTags::new();
    let mut has_picture = false;
    if walked_non_empty == Some(true) {
        tags = std::mem::take(&mut walked.tags);
        has_picture = walked.has_picture;
    } else if let Some(id3v2) = taglib_tag.as_ref().or(mpeg.id3v2()).filter(|t| id3v2_not_empty(t, &checks)) {
        extract_id3v2_tag_checked(id3v2, &mut tags, &mut has_picture, Id3Lyrics::RawFrames, &checks);
    } else if ape.kept > 0 {
        tags = ape.tags;
    } else if let Some(props) = id3v1.as_ref().and_then(super::taglib_id3v1) {
        push_id3v1(props, &mut tags);
    }
    if !has_picture {
        has_picture = walked.has_picture || mpeg.id3v2().is_some_and(id3v2_has_picture) || ape.has_picture;
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: walked.warnings })
}

/// `Read + Seek` as one object type, so one reading closure serves the file and a window of it.
trait ReadSeek: Read + Seek {}
impl<T: Read + Seek + ?Sized> ReadSeek for T {}

/// A window `start..end` of a reader, seen as a whole stream (so `lofty` can read the audio after a tag it
/// should not load).
struct OffsetReader<'a, R> {
    inner: &'a mut R,
    start: u64,
    end: u64,
}

impl<'a, R: Read + Seek> OffsetReader<'a, R> {
    fn new(inner: &'a mut R, start: u64, end: u64) -> Result<Self, String> {
        inner.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        Ok(Self { inner, start, end: end.max(start) })
    }
}

impl<R: Read + Seek> Read for OffsetReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let pos = self.inner.stream_position()?;
        let left = self.end.saturating_sub(pos);
        let n = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        self.inner.read(&mut buf[..n])
    }
}

impl<R: Read + Seek> Seek for OffsetReader<'_, R> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let target = match to {
            SeekFrom::Start(n) => self.start.checked_add(n),
            SeekFrom::End(d) => self.end.checked_add_signed(d),
            SeekFrom::Current(d) => self.inner.stream_position()?.checked_add_signed(d),
        };
        match target {
            Some(t) if t >= self.start => Ok(self.inner.seek(SeekFrom::Start(t))? - self.start),
            _ => Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before the start of the window")),
        }
    }
}

/// The length of the ID3v2 tag at the start of a file (header, body and footer), without reading it.
fn leading_id3v2_len<R: Read + Seek>(reader: &mut R, file_len: u64) -> Option<u64> {
    let mut h = [0u8; 10];
    reader.seek(SeekFrom::Start(0)).ok()?;
    reader.read_exact(&mut h).ok()?;
    if &h[0..3] != b"ID3" || h[6..10].iter().any(|&b| b >= 0x80) {
        return None;
    }
    let size = (u64::from(h[6]) << 21) | (u64::from(h[7]) << 14) | (u64::from(h[8]) << 7) | u64::from(h[9]);
    Some((10 + size + if h[5] & 0x10 != 0 { 10 } else { 0 }).min(file_len))
}

/// Where the ID3v2 chunk of a WAV (`id3 `/`ID3 `, RIFF/WAVE) or AIFF (`ID3 `, FORM/AIFF or AIFC) file is:
/// its body's offset and length (cut at the end of the file). `None` for a file that is not RIFF/FORM.
pub(super) fn riff_id3_chunk<R: Read + Seek>(reader: &mut R, file_len: u64, big_endian: bool) -> Option<(u64, u64)> {
    let mut head = [0u8; 12];
    reader.seek(SeekFrom::Start(0)).ok()?;
    reader.read_exact(&mut head).ok()?;
    let container_ok =
        if big_endian { &head[0..4] == b"FORM" && matches!(&head[8..12], b"AIFF" | b"AIFC") } else { &head[0..4] == b"RIFF" && &head[8..12] == b"WAVE" };
    if !container_ok {
        return None;
    }
    let mut pos = 12u64;
    for _ in 0..super::MAX_CHUNKS {
        let mut h = [0u8; 8];
        reader.seek(SeekFrom::Start(pos)).ok()?;
        reader.read_exact(&mut h).ok()?;
        let size = u64::from(if big_endian { u32::from_be_bytes([h[4], h[5], h[6], h[7]]) } else { u32::from_le_bytes([h[4], h[5], h[6], h[7]]) });
        let body = pos + 8;
        if h[0..4].eq_ignore_ascii_case(b"id3 ") {
            return Some((body, size.min(file_len.saturating_sub(body))));
        }
        pos = body.checked_add(size)?.checked_add(size & 1)?;
        if pos + 8 > file_len {
            return None;
        }
    }
    None
}

/// The raw ID3v2 tag of a WAV or AIFF file, when it fits the cap.
fn riff_id3_bytes<R: Read + Seek>(reader: &mut R, file_len: u64, big_endian: bool) -> Option<Vec<u8>> {
    let (body, size) = riff_id3_chunk(reader, file_len, big_endian)?;
    if size as usize > super::MAX_TAG_ALLOCATION {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    reader.seek(SeekFrom::Start(body)).ok()?;
    reader.read_exact(&mut buf).ok()?;
    Some(buf)
}

/// A WAV or AIFF file `lofty` refuses (`err`): over its ID3 chunk (over the cap, or a frame it cannot decode),
/// or over a missing format chunk. TagLib reads it anyway (measured): the properties `lofty` reads without the
/// tags (`props`; none without a format chunk) and the ID3 chunk, walked frame by frame
/// ([`super::read_id3v2_capped_as`]). An ID3 chunk with no frame leaves no tags: the RIFF INFO list behind it is
/// not read here (`lofty` skips it with the tags).
fn riff_without_lofty_tags<R: Read + Seek>(
    reader: &mut R,
    file_len: u64,
    big_endian: bool,
    err: String,
    props: impl FnOnce(&mut R) -> Option<AudioProperties>,
) -> Result<ExtractedInfo, String> {
    let chunk = riff_id3_chunk(reader, file_len, big_endian);
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let audio = props(reader);
    if chunk.is_none() && audio.is_none() {
        return Err(err);
    }
    let mut info = ExtractedInfo { audio_properties: audio.unwrap_or_default(), ..ExtractedInfo::default() };
    if let Some((body, size)) = chunk {
        let mut walked = ExtractedInfo::default();
        if super::read_id3v2_capped_as(reader, body, body + size, &mut walked.tags, &mut walked.has_picture, &mut info.warnings, Id3Lyrics::RawFrames) {
            info.tags = walked.tags;
            info.has_picture = walked.has_picture;
        }
    }
    info.warnings.push(format!("the tag reader refused the file ({err}); its audio and its ID3 chunk were read apart"));
    Ok(info)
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

/// A FLAC file read by `lofty`, past a leading ID3v2 tag it refuses (as [`parse_flac`] reads it).
pub(super) fn flac_file<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<FlacFile, lofty::error::LoftyError> {
    reader.seek(SeekFrom::Start(0))?;
    FlacFile::read_from(reader, default_parse_options()).or_else(|e| {
        let Some(len) = leading_id3v2_len(reader, file_len) else { return Err(e) };
        let Ok(mut rest) = OffsetReader::new(reader, len.min(file_len), file_len) else { return Err(e) };
        FlacFile::read_from(&mut rest, default_parse_options())
    })
}

pub fn parse_flac<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    let taglib = flac_props(reader, file_len);
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;

    // `lofty` refuses the whole file when it refuses a leading ID3v2 tag (over the cap, or a frame it cannot
    // decode); TagLib reads the file (measured). The tag is then walked frame by frame and `lofty` reads the FLAC
    // stream after it.
    let mut walked = ExtractedInfo::default();
    let mut walked_non_empty = None;
    let flac = match FlacFile::read_from(reader, default_parse_options()) {
        Ok(f) => f,
        Err(e) => {
            let Some(len) = leading_id3v2_len(reader, file_len) else { return Err(e.to_string()) };
            walked_non_empty =
                Some(super::read_id3v2_capped_as(reader, 0, file_len, &mut walked.tags, &mut walked.has_picture, &mut walked.warnings, Id3Lyrics::PropertyMap));
            let mut rest = OffsetReader::new(reader, len.min(file_len), file_len)?;
            FlacFile::read_from(&mut rest, default_parse_options()).map_err(|_| e.to_string())?
        }
    };
    let mut audio_properties = props_from_lofty(&FileProperties::from(*flac.properties()), "");
    if let Some(p) = taglib {
        // TagLib's length (36-bit sample count) and bit rate (frames over length).
        audio_properties.duration_ms = round_10ms(p.length_ms);
        audio_properties.bit_rate = p.bit_rate;
    }

    // A FLAC's cover is its PICTURE blocks (TagLib's `FLAC::File::complexProperties("PICTURE")`): an APIC
    // frame in its ID3v2 tag does not count (measured: a 21 MiB one leaves `has_cover_art` 0).
    let mut tags = RawTags::new();
    let mut has_picture = !flac.pictures().is_empty();
    let mut id3_picture = false;
    let id3v1 = super::read_trailing_id3v1(reader, file_len).as_ref().and_then(super::taglib_id3v1);
    if let Some(vc) = flac.vorbis_comments().filter(|vc| vc.items().any(|(_, v)| !v.is_empty())) {
        extract_vorbis_comments(vc, &mut tags, &mut has_picture);
    } else if walked_non_empty == Some(true) {
        tags = std::mem::take(&mut walked.tags);
    } else if let Some((id3v2, checks)) = flac
        .id3v2()
        .map(|t| (t, taglib_checks(leading_id3v2_bytes(reader, file_len))))
        .filter(|(t, (checks, taglib_tag))| id3v2_not_empty(taglib_tag.as_ref().unwrap_or(t), checks))
    {
        let (checks, taglib_tag) = checks;
        extract_id3v2_tag_checked(taglib_tag.as_ref().unwrap_or(id3v2), &mut tags, &mut id3_picture, Id3Lyrics::PropertyMap, &checks);
    } else if let Some(props) = id3v1 {
        push_id3v1(props, &mut tags);
    }
    if let Some(vc) = flac.vorbis_comments() {
        has_picture |= !vc.pictures().is_empty();
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: walked.warnings })
}

pub fn parse_mp4<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    let taglib = mp4_props(reader, file_len);
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    // `lofty` reads `ilst` whole: with a picture over the per-block limit, the tags come from the file without its
    // `covr` atoms (`mp4_without_covr`), a picture there all the same
    // (`mdat` left out too: when `mp4_props` has no bit rate, `lofty`'s is 0 then)
    // No implicit conversions: `lofty` would turn `gnre` into `©gen` by its own genre names, after every other
    // atom; `extract_mp4_ilst` does it as TagLib does.
    let options = default_parse_options().implicit_conversions(false);
    let (mp4, without_pictures) = match Mp4File::read_from(reader, options) {
        Ok(f) => (f, false),
        Err(e) if matches!(e.kind(), lofty::error::ErrorKind::TooMuchData) => {
            let rest = mp4_without_covr(reader, file_len).ok_or_else(|| e.to_string())?;
            (Mp4File::read_from(&mut std::io::Cursor::new(rest), options).map_err(|e| e.to_string())?, true)
        }
        Err(e) => return Err(e.to_string()),
    };
    let codec = match mp4.properties().codec() {
        Mp4Codec::AAC => "AAC",
        Mp4Codec::ALAC => "ALAC",
        _ => "",
    };
    let mut audio_properties = props_from_lofty(&FileProperties::from(mp4.properties().clone()), codec);
    if let Some(p) = taglib {
        // TagLib names the codec by the sample entry: `AAC` for any `mp4a` (MP3 inside too), `ALAC`, else "".
        audio_properties.codec = p.codec.to_string();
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
    let mut warnings = Vec::new();
    if without_pictures {
        has_picture = true;
        warnings.push(BIG_PICTURE.to_string());
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings })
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

pub fn parse_wav<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    let wav = match WavFile::read_from(reader, default_parse_options()) {
        Ok(wav) => wav,
        Err(e) => {
            return riff_without_lofty_tags(reader, file_len, false, e.to_string(), |r| {
                WavFile::read_from(r, default_parse_options().read_tags(false)).ok().map(|w| props_from_lofty(&FileProperties::from(*w.properties()), ""))
            });
        }
    };
    let audio_properties = props_from_lofty(&FileProperties::from(*wav.properties()), "");
    let mut tags = RawTags::new();
    let mut has_picture = false;

    // TagLib RIFF::WAV::File: ID3v2 if it is not empty, else RIFF INFO.
    let (checks, taglib_tag) = taglib_checks(riff_id3_bytes(reader, file_len, false));
    if let Some(id3v2) = taglib_tag.as_ref().or(wav.id3v2()).filter(|t| id3v2_not_empty(t, &checks)) {
        extract_id3v2_tag_checked(id3v2, &mut tags, &mut has_picture, Id3Lyrics::RawFrames, &checks);
    } else if let Some(info) = wav.riff_info() {
        extract_riff_info(info, &mut tags);
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: Vec::new() })
}

pub fn parse_aiff<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    let aiff = match AiffFile::read_from(reader, default_parse_options()) {
        Ok(aiff) => aiff,
        Err(e) => {
            return riff_without_lofty_tags(reader, file_len, true, e.to_string(), |r| {
                AiffFile::read_from(r, default_parse_options().read_tags(false))
                    .ok()
                    .map(|a| props_from_lofty(&FileProperties::from(a.properties().clone()), ""))
            });
        }
    };
    let audio_properties = props_from_lofty(&FileProperties::from(aiff.properties().clone()), "");
    let mut tags = RawTags::new();
    let mut has_picture = false;

    // Match TagLib RIFF::AIFF::File: reads ID3v2 chunk only (AIFF NAME/AUTH text chunks are ignored by TagLib).
    let (checks, taglib_tag) = taglib_checks(riff_id3_bytes(reader, file_len, true));
    if let Some(id3v2) = taglib_tag.as_ref().or(aiff.id3v2()).filter(|t| id3v2_not_empty(t, &checks)) {
        extract_id3v2_tag_checked(id3v2, &mut tags, &mut has_picture, Id3Lyrics::RawFrames, &checks);
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: Vec::new() })
}

/// TagLib's APE, WavPack and Musepack files: the APE tag if it is not empty, else ID3v1.
///
/// Both read here, not by `lofty` (`super::read_trailing_ape`, `super::taglib_id3v1`): the tags and the picture
/// are complete whatever the size of a picture.
fn ape_or_id3v1<R: Read + Seek>(reader: &mut R, tags: &mut RawTags, has_picture: &mut bool) {
    let Ok(file_len) = reader.seek(SeekFrom::End(0)) else { return };
    super::read_trailing_ape_and_id3v1(reader, file_len, tags, has_picture);
}

pub fn parse_ape<R: Read + Seek>(reader: &mut R, _file_len: u64) -> Result<ExtractedInfo, String> {
    let (ape, without_pictures) = read_or_without_pictures(reader, |r, o| ApeFile::read_from(r, o))?;
    let audio_properties = props_from_lofty(&FileProperties::from(ape.properties().clone()), "");
    let mut tags = RawTags::new();
    let mut has_picture = false;
    ape_or_id3v1(reader, &mut tags, &mut has_picture);
    let mut warnings = Vec::new();
    if without_pictures {
        warnings.push(BIG_PICTURE.to_string());
    }
    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings })
}

pub fn parse_wavpack<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let wv = WavPackFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let audio_properties = props_from_lofty(&FileProperties::from(*wv.properties()), "");
    let mut tags = RawTags::new();
    let mut has_picture = false;
    ape_or_id3v1(reader, &mut tags, &mut has_picture);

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
    ape_or_id3v1(reader, &mut tags, &mut has_picture);
    Ok(ExtractedInfo { tags, audio_properties, has_picture, warnings: Vec::new() })
}

/// Whether every `TIPL`/`IPLS` frame of a raw ID3v2 tag has an even number of fields, counted as TagLib counts
/// them (trailing terminators dropped, empty fields skipped). TagLib drops a frame with an odd count whole.
pub fn tipl_frames_even(raw: &[u8]) -> bool {
    involved_frames(raw).tipl.iter().all(|f| f.as_ref().is_none_or(|fields| fields.len() % 2 == 0))
}

/// The involved-people frames of a raw ID3v2 tag as TagLib's field lists: each frame's fields decoded, the
/// empty ones dropped (`TextIdentificationFrame::parseFields`), so an empty role or person shifts the pairs
/// after it and an odd count drops the frame (all measured). `lofty` pairs the fields itself and loses both.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InvolvedFrames {
    /// Whether the tag could be walked; when not, `lofty`'s frames are used instead.
    pub read: bool,
    /// The tag's major version (2, 3 or 4), when walked.
    pub version: u8,
    /// `TIPL` (`IPLS`, `IPL`) frames in file order; `None` for one this reader cannot decode (compressed,
    /// encrypted, grouped or unsynchronised).
    pub tipl: Vec<Option<Vec<String>>>,
    /// `TMCL` frames in file order, likewise.
    pub tmcl: Vec<Option<Vec<String>>>,
    /// An ID3v2.2 or ID3v2.3 tag's date frames in file order, as TagLib's frame factory makes them, for [`taglib_dates`].
    pub dates: Vec<DateFrame>,
    /// How many frames TagLib keeps (`ID3v2::Tag::parse`: not the zero-size ones): any makes the tag not empty
    /// (`ID3v2::Tag::isEmpty` looks at the frame list only; `lofty` may drop frames TagLib keeps).
    pub frames: usize,
    /// TagLib's parse ended early (a frame past the tag, or an invalid frame ID): it returns before
    /// `rebuildAggregateFrames`.
    pub stopped: bool,
    /// The byte ranges (header included) of the frames TagLib keeps, in order.
    pub kept: Vec<std::ops::Range<usize>>,
    /// TagLib's frames are not all of the tag's: its parse stopped early, or an extended header put it off its frames
    /// (`super::taglib_view` rebuilds the tag of `kept` then).
    pub odd: bool,
}

/// An ID3v2.3 date frame as TagLib's `FrameFactory` makes it (`prepareFrameHeader`, `updateFrame`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DateFrame {
    /// `TYER` (or an iTunes ID3v2.2 `TYE`/`TRD`) made `TDRC`, or an ID3v2.4 `TDRC`: its text fields; `None` for one
    /// TagLib keeps as an unknown frame (compressed or encrypted: go-taglib's TagLib has no zlib), which still counts
    /// as a `TDRC` frame but has no date.
    Tdrc(Option<Vec<String>>),
    /// `TDAT`, an unknown frame: its data (none for a compressed one, which TagLib cannot inflate).
    Tdat(Vec<u8>),
    /// `TIME`, likewise.
    Time(Vec<u8>),
}

impl InvolvedFrames {
    /// Whether every frame could be decoded, so the raw frames replace `lofty`'s.
    fn usable(&self) -> bool {
        self.read && self.tipl.iter().chain(&self.tmcl).all(Option::is_some)
    }
}

/// A `TIPL`/`IPLS`/`TMCL` frame's pairs from `lofty`'s pairs, when the raw frame is not available: the fields in
/// order without the empty ones, paired again; `None` for an odd count (TagLib drops the frame).
pub fn taglib_field_pairs(pairs: &[(String, String)]) -> Option<Vec<(&str, &str)>> {
    let fields: Vec<&str> = pairs.iter().flat_map(|(k, v)| [k.as_str(), v.as_str()]).filter(|f| !f.is_empty()).collect();
    (fields.len() % 2 == 0).then(|| fields.chunks(2).map(|c| (c[0], c[1])).collect())
}

/// A text frame's fields as TagLib 2 decodes them: Latin-1 byte for byte, UTF-8 (invalid bytes replaced),
/// UTF-16 by each field's byte-order mark, UTF-16BE, or UTF-16LE (encoding byte 4; above 4 is Latin-1, as
/// `Utils::textEncodingFromByte` reads it). A UTF-16 field without a byte-order mark takes the
/// first field's; when the first field has none either it decodes to an empty string, which drops a `TMCL`
/// or `TIPL` frame (all measured with the frozen Navidrome). Trailing terminators are dropped first; empty
/// fields are skipped before decoding.
fn taglib_text_fields(body: &[u8]) -> Vec<String> {
    let Some((&encoding, text)) = body.split_first() else { return Vec::new() };
    let encoding = if encoding <= 4 { encoding } else { 0 };
    let wide = matches!(encoding, 1 | 2 | 4);
    let mut len = text.len();
    while len > 0 && text[len - 1] == 0 {
        len -= 1;
    }
    if wide && len % 2 == 1 {
        len += 1;
    }
    let text = &text[..len.min(text.len())];
    let pieces: Vec<Vec<u8>> = if wide {
        text.chunks(2).collect::<Vec<_>>().split(|c| *c == [0, 0]).map(<[&[u8]]>::concat).filter(|f| !f.is_empty()).collect()
    } else {
        text.split(|&b| b == 0).filter(|f| !f.is_empty()).map(<[u8]>::to_vec).collect()
    };
    let mut first_le: Option<bool> = None;
    let mut out = Vec::with_capacity(pieces.len());
    for (i, piece) in pieces.iter().enumerate() {
        let decoded = match encoding {
            0 => piece.iter().map(|&b| char::from(b)).collect(),
            1 | 2 | 4 => {
                let (le, units) = match (encoding, piece.get(..2)) {
                    (1, Some([0xFF, 0xFE])) => (true, &piece[2..]),
                    (1, Some([0xFE, 0xFF])) => (false, &piece[2..]),
                    (1, _) => match first_le {
                        Some(le) if i > 0 => (le, &piece[..]),
                        _ => {
                            out.push(String::new());
                            continue;
                        }
                    },
                    (4, _) => (true, &piece[..]),
                    _ => (false, &piece[..]),
                };
                if i == 0 && encoding == 1 {
                    first_le = Some(le);
                }
                let units: Vec<u16> =
                    units.chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
                String::from_utf16_lossy(&units)
            }
            _ => String::from_utf8_lossy(piece).into_owned(),
        };
        out.push(decoded);
    }
    out
}

/// A raw ID3v2 tag as TagLib sees it: its [`InvolvedFrames`], and `lofty`'s tag of exactly TagLib's frames when they
/// are not all of the tag's (`super::taglib_view`), to read in place of the file reader's.
fn taglib_checks(raw: Option<Vec<u8>>) -> (InvolvedFrames, Option<Id3v2Tag>) {
    let Some(raw) = raw else { return (InvolvedFrames::default(), None) };
    let checks = involved_frames(&raw);
    let tag = super::taglib_view(&raw, &checks).and_then(|b| super::lofty_id3v2(&b));
    (checks, tag)
}

/// TagLib's `ID3v2::Tag::isEmpty` negated: any frame TagLib keeps, counted on the raw tag when it could be walked
/// (`lofty` may drop a frame TagLib keeps: an ID3v2.3 `TDRC` with a month, an empty text frame), else `lofty`'s.
pub fn id3v2_not_empty(tag: &Id3v2Tag, raw: &InvolvedFrames) -> bool {
    if raw.read { raw.frames > 0 } else { !tag.is_empty() }
}

/// [`InvolvedFrames`] of a raw ID3v2 tag (`read` is false for a tag it cannot walk: an unsupported version or
/// ID3v2.2/2.3 tag-level unsynchronisation).
pub fn involved_frames(raw: &[u8]) -> InvolvedFrames {
    let mut out = InvolvedFrames::default();
    if raw.len() < 10 || &raw[0..3] != b"ID3" || raw[6..10].iter().any(|&b| b >= 0x80) {
        return out;
    }
    let version = raw[3];
    let flags = raw[5];
    if !(2..=4).contains(&version) || (flags & 0x80 != 0 && version < 4) {
        return out;
    }
    // `ID3v2::Tag::parse` on the tag's body (`tagSize` bytes, fewer at the end of the file), positions here counted
    // from the tag's start: the extended header (its flag in every version) is skipped by `SynchData::toUInt` of its
    // first 4 bytes and nothing more (an ID3v2.3 one, whose size leaves out those 4 bytes, so lands short of the
    // frames), when that fits; a footer (its flag in every version) comes off the end.
    let size = (usize::from(raw[6]) << 21) | (usize::from(raw[7]) << 14) | (usize::from(raw[8]) << 7) | usize::from(raw[9]);
    let mut end = size.saturating_add(10).min(raw.len());
    let mut pos = 10usize;
    if flags & 0x40 != 0 {
        let ext = taglib_synch_to_uint(&raw[10..raw.len().min(14)]);
        if ext <= end - 10 {
            pos += ext;
        }
    }
    if flags & 0x10 != 0 && end - 10 >= 10 {
        end -= 10;
    }
    out.read = true;
    out.version = version;
    out.odd = flags & 0x40 != 0;
    let hdr = if version == 2 { 6 } else { 10 };
    // `while(frameDataPosition < frameDataLength - Header::size())`: more than 10 bytes left, whatever the frame
    // header's size
    for _ in 0..super::MAX_CHUNKS {
        if pos + 10 >= end {
            break;
        }
        let h = &raw[pos..pos + hdr];
        if h[0] == 0 {
            break;
        }
        let (id, fsize, transformed) = match version {
            2 => (&h[0..3], (usize::from(h[3]) << 16) | (usize::from(h[4]) << 8) | usize::from(h[5]), false),
            // ID3v2.3 format flags: compression, encryption, grouping.
            3 => (&h[0..4], u32::from_be_bytes([h[4], h[5], h[6], h[7]]) as usize, h[9] & 0xE0 != 0),
            // ID3v2.4: grouping, compression, encryption, unsynchronisation, data length indicator.
            _ => (
                &h[0..4],
                (usize::from(h[4] & 0x7f) << 21) | (usize::from(h[5] & 0x7f) << 14) | (usize::from(h[6] & 0x7f) << 7) | usize::from(h[7] & 0x7f),
                h[9] & 0x4F != 0,
            ),
        };
        // TagLib's `prepareFrameHeader`: a frame past the tag, a data length indicator on a frame under 4 bytes, or
        // an ID of other than A-Z and 0-9 (an ID3v2.3 frame whose ID ends in NUL or a space is an iTunes ID3v2.2 one,
        // its 3 characters checked) ends the parse
        let itunes = version == 3 && matches!(h[3], 0 | b' ');
        let checked = if itunes { &id[..3] } else { id };
        let Some(body) = raw.get(pos + hdr..pos + hdr + fsize).filter(|_| pos + hdr + fsize <= end) else {
            out.stopped = true;
            break;
        };
        if (version == 4 && h[9] & 0x01 != 0 && fsize < 4) || !checked.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
            out.stopped = true;
            break;
        }
        let start = pos;
        pos += hdr + fsize;
        if fsize == 0 {
            // `parseFrames` drops a frame of size zero and goes on
            continue;
        }
        out.frames += 1;
        out.kept.push(start..pos);
        let list = if matches!(id, b"TIPL" | b"IPLS" | b"IPL") {
            Some(&mut out.tipl)
        } else if id == b"TMCL" {
            Some(&mut out.tmcl)
        } else {
            None
        };
        if let Some(list) = list {
            list.push((!transformed).then(|| taglib_text_fields(body)));
        }
        if version == 2 && matches!(checked, b"TYE" | b"TRD") {
            // ID3v2.2's `updateFrame`: `TYE` and `TRD` become `TDRC`; `TDA` and `TIM` are dropped as unknown frames
            // under those names, so nothing is ever aggregated
            out.dates.push(DateFrame::Tdrc(Some(taglib_text_fields(body))));
        }
        if version == 3 {
            // compressed or encrypted: an unknown frame under the ID it has by then (`updateFrame` not reached)
            let unknown = h[9] & 0xC0 != 0;
            let fields = || (!unknown).then(|| taglib_text_fields(body));
            let data = || if h[9] & 0x80 != 0 { Vec::new() } else { body.to_vec() };
            let frame = match (itunes, checked) {
                (true, b"TYE" | b"TRD") => Some(DateFrame::Tdrc(fields())),
                (false, b"TYER") if !unknown => Some(DateFrame::Tdrc(fields())),
                (false, b"TDRC") => Some(DateFrame::Tdrc(fields())),
                (false, b"TDAT") => Some(DateFrame::Tdat(data())),
                (false, b"TIME") => Some(DateFrame::Time(data())),
                _ => None,
            };
            out.dates.extend(frame);
        }
    }
    out.odd |= out.stopped;
    out
}

/// TagLib's `SynchData::toUInt`: up to 4 bytes as a synchsafe integer, or, when one has its high bit set (software
/// that wrote a plain integer), as a plain big-endian one.
pub(crate) fn taglib_synch_to_uint(bytes: &[u8]) -> usize {
    let bytes = &bytes[..bytes.len().min(4)];
    if bytes.iter().any(|&b| b & 0x80 != 0) {
        bytes.iter().fold(0usize, |acc, &b| (acc << 8) | usize::from(b))
    } else {
        bytes.iter().fold(0usize, |acc, &b| (acc << 7) | usize::from(b & 0x7f))
    }
}

/// The text of an ID3v2 frame TagLib keeps as an unknown frame (`TDAT`, `TIME` in ID3v2.3), as
/// `rebuildAggregateFrames` decodes it: `String(data.mid(1), Utils::textEncodingFromByte(data[0]))`, cut at the
/// first NUL. In UTF-16 code units, as TagLib counts a string's length: an unknown encoding byte is Latin-1,
/// UTF-16 without a byte-order mark is empty, and invalid UTF-8 is replaced (go-taglib's `tstring-wasm.patch`).
fn taglib_unknown_frame_text(data: &[u8]) -> Vec<u16> {
    let Some((&encoding, bytes)) = data.split_first() else { return Vec::new() };
    let units = |b: &[u8], le: bool| -> Vec<u16> {
        b.chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect()
    };
    let text: Vec<u16> = match encoding {
        1 => match bytes {
            [0xFF, 0xFE, rest @ ..] => units(rest, true),
            [0xFE, 0xFF, rest @ ..] => units(rest, false),
            _ => Vec::new(),
        },
        2 => units(bytes, false),
        3 => String::from_utf8_lossy(bytes).encode_utf16().collect(),
        4 => units(bytes, true),
        _ => bytes.iter().map(|&b| u16::from(b)).collect(),
    };
    text.into_iter().take_while(|&u| u != 0).collect()
}

/// The `DATE` values of an ID3v2.2 or ID3v2.3 tag as TagLib 2 (deadc29) reads them, from the raw frames. `None` for
/// an ID3v2.4 tag or one the walker could not read: `lofty`'s frames are used then. ID3v2.2: `TYE` and `TRD`, never
/// aggregated (`TDA` and `TIM` are dropped, not renamed); ID3v2.3:
/// - `FrameFactory::updateFrame`: `TYER` becomes `TDRC`, an ID3v2.4 `TDRC` frame stays, and `TDAT` and `TIME`
///   are kept as unknown frames, none of them a property.
/// - `FrameFactory::rebuildAggregateFrames`: with exactly one `TDRC` frame, holding one field of 4 characters,
///   and exactly one `TDAT` (at least 5 bytes, 4 characters: DDMM), the field becomes `YYYY-MM-DD`; with exactly
///   one `TIME` as well (likewise HHMM), `THH:MM` is added.
/// - `TextIdentificationFrame::asProperties`: the first `T` of each value becomes a space.
///
/// `lofty` drops an ID3v2.3 tag's `TDRC` frame that has a month (`construct_tdrc_from_v3`): a v2.3 tag with
/// `TDRC` `2002-12-16` and no `TYER` had no date. TagLib's date is `2002-12-16`.
pub fn taglib_dates(raw: &InvolvedFrames) -> Option<Vec<String>> {
    if !raw.read || !matches!(raw.version, 2 | 3) {
        return None;
    }
    let mut tdrc: Vec<Option<Vec<String>>> = Vec::new();
    let mut tdat: Vec<&[u8]> = Vec::new();
    let mut time: Vec<&[u8]> = Vec::new();
    for frame in &raw.dates {
        match frame {
            DateFrame::Tdrc(fields) => tdrc.push(fields.clone()),
            DateFrame::Tdat(data) => tdat.push(data),
            DateFrame::Time(data) => time.push(data),
        }
    }
    if let (false, [Some(fields)], [tdat]) = (raw.stopped, tdrc.as_mut_slice(), tdat.as_slice()) {
        if let [year] = fields.as_mut_slice() {
            let date = taglib_unknown_frame_text(tdat);
            if year.encode_utf16().count() == 4 && tdat.len() >= 5 && date.len() == 4 {
                let text = |u: &[u16]| String::from_utf16_lossy(u);
                *year = format!("{year}-{}-{}", text(&date[2..4]), text(&date[0..2]));
                if let [time] = time.as_slice() {
                    let hhmm = taglib_unknown_frame_text(time);
                    if time.len() >= 5 && hhmm.len() == 4 {
                        year.push_str(&format!("T{}:{}", text(&hhmm[0..2]), text(&hhmm[2..4])));
                    }
                }
            }
        }
    }
    Some(tdrc.into_iter().flatten().flatten().map(|v| v.replacen('T', " ", 1)).collect())
}

/// Tags from the raw involved-people frames; a frame with an odd field count is dropped whole.
fn push_involved(involved: &InvolvedFrames, tags: &mut RawTags) {
    fn pairs(fields: &[String]) -> Option<Vec<(&str, &str)>> {
        (fields.len() % 2 == 0).then(|| fields.chunks(2).map(|c| (c[0].as_str(), c[1].as_str())).collect())
    }
    for fields in involved.tipl.iter().flatten() {
        if let Some(p) = pairs(fields) {
            push_tipl(&p, tags);
        }
    }
    for fields in involved.tmcl.iter().flatten() {
        if let Some(p) = pairs(fields) {
            push_tmcl(&p, tags);
        }
    }
}

/// TagLib's `makeTIPLProperties`: every role must be one it knows (ASCII, any case), or the whole frame is
/// dropped. Names are split on commas, untrimmed. Measured with the frozen Navidrome (`mastering` drops the
/// frame; `Producer` is a producer).
fn push_tipl(pairs: &[(&str, &str)], tags: &mut RawTags) {
    let mapped: Option<Vec<(&str, &str)>> = pairs
        .iter()
        .map(|&(k, v)| {
            let role = match k.to_ascii_uppercase().as_str() {
                "ARRANGER" => "arranger",
                "ENGINEER" => "engineer",
                "PRODUCER" => "producer",
                "DJ-MIX" => "djmixer",
                "MIX" => "mixer",
                _ => return None,
            };
            Some((role, v))
        })
        .collect();
    for (role, names) in mapped.unwrap_or_default() {
        for name in names.split(',') {
            push_tag(tags, role, name.to_string());
        }
    }
}

/// TagLib's `makeTMCLProperties`: `PERFORMER:<INSTRUMENT>`, names split on commas, untrimmed; an empty
/// instrument (a UTF-16 field TagLib cannot decode) drops the frame.
fn push_tmcl(pairs: &[(&str, &str)], tags: &mut RawTags) {
    if pairs.iter().any(|(inst, _)| inst.is_empty()) {
        return;
    }
    for (inst, person) in pairs {
        let perf_key = format!("performer:{}", inst.to_lowercase());
        for p in person.split(',') {
            push_tag(tags, &perf_key, p.to_string());
        }
    }
}

/// Extracts all ID3v2 frames directly from `Id3v2Tag` without going through `lofty::SplitTag`.
pub fn extract_id3v2_tag(tag: &Id3v2Tag, tags: &mut RawTags, has_picture: &mut bool, lyrics: Id3Lyrics) {
    extract_id3v2_tag_checked(tag, tags, has_picture, lyrics, &InvolvedFrames::default());
}

/// [`extract_id3v2_tag`], with the involved-people frames from [`involved_frames`] on the tag's raw bytes.
pub fn extract_id3v2_tag_checked(tag: &Id3v2Tag, tags: &mut RawTags, has_picture: &mut bool, lyrics: Id3Lyrics, involved: &InvolvedFrames) {
    let raw_involved = involved.usable();
    // An ID3v2.2 or ID3v2.3 tag's dates come from the raw frames, all of them (`lofty`'s are left out).
    let raw_dates = taglib_dates(involved);
    let mut involved_done = false;
    let involved_count = involved.tipl.len() + involved.tmcl.len();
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
            Frame::Text(_) | Frame::Timestamp(_) if raw_dates.is_some() && matches!(id.as_str(), "tdrc" | "tyer" | "tdat" | "time") => {}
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
                if raw_involved {
                    // The raw frames replace lofty's, all at the first one's place.
                    if !involved_done {
                        push_involved(involved, tags);
                        involved_done = true;
                    }
                    continue;
                }
                let Some(pairs) = taglib_field_pairs(&f.key_value_pairs) else { continue };
                if id == "tipl" || id == "ipls" {
                    push_tipl(&pairs, tags);
                } else if id == "tmcl" {
                    push_tmcl(&pairs, tags);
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
    // Involved-people frames `lofty` left out (refused alone, or dropped) are TagLib's all the same.
    if raw_involved && !involved_done && involved_count > 0 {
        push_involved(involved, tags);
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

    if let Some(dates) = raw_dates {
        for date in dates {
            push_tag(tags, "tdrc", date);
        }
    } else if !tags.contains_key("tdrc") {
        // Combine ID3v2.3 TYER + TDAT (DDMM) into tdrc if tdrc is absent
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
///
/// Read with `implicit_conversions(false)`: `gnre` comes as it is.
pub fn extract_mp4_ilst(ilst: &Ilst, tags: &mut RawTags, has_picture: &mut bool) {
    // TagLib's `MP4::Tag::addItem` keeps the first item of each name (go-taglib's raw atoms come from the same item
    // map), `ItemFactory::parseGnre` names `gnre` `©gen`, and a freeform item is named `----:<mean>:<name>`
    // (`mp4tag.cpp`, `mp4itemfactory.cpp`). An atom that gives nothing here is taken as one TagLib makes no item of.
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let count = |tags: &RawTags| tags.values().map(Vec::len).sum::<usize>();
    for atom in ilst {
        let name = match atom.ident() {
            AtomIdent::Fourcc([b'g', b'n', b'r', b'e']) => "\u{a9}gen".to_string(),
            AtomIdent::Fourcc(fourcc) => fourcc.iter().map(|&b| char::from(b)).collect(),
            AtomIdent::Freeform { mean, name } => format!("----:{mean}:{name}"),
        };
        if seen.contains(&name) {
            continue;
        }
        let before = (count(tags), *has_picture);
        let taken = match atom.ident() {
            AtomIdent::Fourcc(fourcc) if fourcc == b"gnre" || fourcc == b"\xa9gen" => extract_mp4_genre(fourcc, atom.data(), tags),
            AtomIdent::Fourcc(fourcc) => {
                extract_mp4_fourcc(fourcc, atom.data(), tags, has_picture);
                (count(tags), *has_picture) != before
            }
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
                count(tags) != before.0
            }
        };
        if taken {
            seen.insert(name);
        }
    }
}

/// A `gnre` or `©gen` atom as TagLib reads it; false when TagLib makes no item of it (the next one may):
/// - `parseGnre`: the first data block's first two bytes, a signed big-endian number; above 0, the genre is
///   `ID3v1::genre(n - 1)` (empty outside the table, an item all the same).
/// - `©gen`, `parseText` with flags 1: the UTF-8 data blocks; an item only when there is one.
fn extract_mp4_genre<'a>(fourcc: &[u8; 4], mut data_iter: impl Iterator<Item = &'a AtomData>, tags: &mut RawTags) -> bool {
    if fourcc == b"gnre" {
        let number = match data_iter.next() {
            Some(AtomData::Unknown { data, .. }) => match data.as_slice() {
                [] => 0,
                [b] => i16::from(*b),
                [a, b, ..] => i16::from_be_bytes([*a, *b]),
            },
            _ => 0,
        };
        if number <= 0 {
            return false;
        }
        push_tag(tags, "©gen", taglib_genre(i32::from(number) - 1).to_string());
        return true;
    }
    let mut taken = false;
    for d in data_iter {
        if let AtomData::UTF8(s) = d {
            push_tag(tags, "©gen", s.clone());
            taken = true;
        }
    }
    taken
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

    let mapped_key: Option<&str> = match fourcc {
        b"\xa9nam" => Some("©nam"),
        b"\xa9ART" => Some("©art"),
        b"\xa9alb" => Some("©alb"),
        b"\xa9day" => Some("©day"),
        b"\xa9wrt" => Some("©wrt"),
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

/// An ID3v1 tag's properties (`taglib_id3v1`).
fn push_id3v1(props: Vec<(&'static str, String)>, tags: &mut RawTags) {
    for (key, value) in props {
        push_tag(tags, key, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An atom: its 32-bit header, or a 64-bit one with `wide`.
    fn atom(name: &[u8; 4], body: &[u8], wide: bool) -> Vec<u8> {
        let mut out = Vec::new();
        if wide {
            out.extend(1u32.to_be_bytes());
            out.extend(name);
            out.extend((16 + body.len() as u64).to_be_bytes());
        } else {
            out.extend((8 + body.len() as u32).to_be_bytes());
            out.extend(name);
        }
        out.extend(body);
        out
    }

    /// `ftyp`, then `moov.udta.meta.ilst` with a title and the given `covr` atoms; `meta` full or QuickTime-style.
    fn mp4(covrs: &[Vec<u8>], wide_moov: bool, full_meta: bool) -> Vec<u8> {
        let title = atom(b"\xa9nam", &atom(b"data", b"\0\0\0\x01\0\0\0\0Title", false), false);
        let mut ilst_body = title.clone();
        for c in covrs {
            ilst_body.extend(c);
        }
        let ilst = atom(b"ilst", &ilst_body, false);
        let hdlr = atom(b"hdlr", &[0u8; 25], false);
        let mut meta_body = if full_meta { vec![0u8; 4] } else { Vec::new() };
        meta_body.extend(hdlr);
        meta_body.extend(ilst);
        let udta = atom(b"udta", &atom(b"meta", &meta_body, false), false);
        let mvhd = atom(b"mvhd", &[0u8; 100], false);
        let mut moov_body = mvhd;
        moov_body.extend(udta);
        let mut out = atom(b"ftyp", b"M4A \0\0\0\0M4A ", false);
        out.extend(atom(b"moov", &moov_body, wide_moov));
        out.extend(atom(b"mdat", &[0u8; 64], false));
        out
    }

    /// Every atom on the way to `ilst` is as long as it says (its children fill it exactly), and no `covr` is left.
    fn check(out: &[u8], full_meta: bool) {
        use super::super::taglib_props::{Atom, mp4_children};
        let len = out.len() as u64;
        let mut r = std::io::Cursor::new(out.to_vec());
        let fills = |r: &mut std::io::Cursor<Vec<u8>>, start: u64, end: u64| -> Vec<Atom> {
            let kids = mp4_children(r, start, end);
            assert_eq!(kids.iter().map(|a| a.length).sum::<u64>(), end - start, "children fill {start}..{end}");
            kids
        };
        let top = fills(&mut r, 0, len);
        let moov = *top.iter().find(|a| &a.name == b"moov").unwrap();
        let udta = *fills(&mut r, moov.offset + moov.header, moov.offset + moov.length).iter().find(|a| &a.name == b"udta").unwrap();
        let meta = *fills(&mut r, udta.offset + udta.header, udta.offset + udta.length).iter().find(|a| &a.name == b"meta").unwrap();
        let start = meta.offset + meta.header + if full_meta { 4 } else { 0 };
        let ilst = *fills(&mut r, start, meta.offset + meta.length).iter().find(|a| &a.name == b"ilst").unwrap();
        let items = fills(&mut r, ilst.offset + ilst.header, ilst.offset + ilst.length);
        assert_eq!(items.iter().map(|a| a.name).collect::<Vec<_>>(), vec![*b"\xa9nam"], "only the title is left");
        assert!(out.windows(5).any(|w| w == b"Title"));
    }

    #[test]
    fn an_mp4_is_copied_without_its_covr_atoms_with_every_size_right() {
        let cover = |n: usize| atom(b"covr", &atom(b"data", &vec![0x5a; n], false), false);
        for (wide, full) in [(false, true), (true, true), (false, false)] {
            let file = mp4(&[cover(1000), cover(3000)], wide, full);
            let out = mp4_without_covr(&mut std::io::Cursor::new(file.clone()), file.len() as u64).expect("a copy");
            check(&out, full);
            assert_eq!(out.len(), file.len() - 64 - 8 - (1000 + 16) - (3000 + 16), "ftyp and moov, less the two covrs");
        }
        // no covr: nothing to leave out
        let file = mp4(&[], false, true);
        assert!(mp4_without_covr(&mut std::io::Cursor::new(file.clone()), file.len() as u64).is_none());
    }
}
