//! Concrete `lofty` readers for MP3, FLAC, MP4/M4A/ALAC, Ogg Vorbis, Opus, Speex,
//! WAV, AIFF, APE, WavPack, Musepack, and AAC.
//!
//! Deliberately bypasses `TaggedFile::primary_tag()` / `SplitTag` to avoid `lofty 0.22` bugs:
//! - `Id3v2Tag::split_tag` drops 4-char `TXXX` descriptions (`MOOD`, `WORK`, `ISRC`, `ASIN`, ...);
//! - `Ilst::split_tag` drops multi-value MP4 atoms and integer atoms (`tmpo`, `rtng`, `cpil`);
//! - `OpusProperties` reports input sample rate instead of RFC 7845 / TagLib's fixed `48000` Hz;
//! - `FlacProperties` truncates 36-bit `total_samples` in a `u32` (patched directly from STREAMINFO).

use std::io::{Read, Seek, SeekFrom};

use lofty::aac::AacFile;
use lofty::ape::{ApeFile, ApeTag};
use lofty::config::{ParseOptions, ParsingMode};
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
use lofty::tag::ItemValue;
use lofty::wavpack::WavPackFile;

use super::{AudioProperties, ExtractedInfo, RawTags, default_parse_options, emit_ape_key_value, expand_id3_genre, id3v1_genre, push_tag, round_10ms};

fn props_from_lofty(p: &FileProperties, codec: &str) -> AudioProperties {
    AudioProperties {
        duration_ms: round_10ms(p.duration().as_millis() as u64),
        bit_rate: p.audio_bitrate().or_else(|| p.overall_bitrate()).unwrap_or(0) as i32,
        bit_depth: i32::from(p.bit_depth().unwrap_or(0)),
        sample_rate: p.sample_rate().unwrap_or(0) as i32,
        channels: i32::from(p.channels().unwrap_or(0)),
        codec: codec.to_string(),
    }
}

pub fn parse_mpeg<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let opts = default_parse_options();
    let mpeg = match MpegFile::read_from(reader, opts) {
        Ok(f) => f,
        Err(first_err) => {
            // Fallback when MPEG frame sync fails (e.g. truncated/zero-audio tagged MP3):
            // retry with read_properties(false) to preserve tags if an ID3/APE tag actually exists.
            reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
            let fallback_opts = ParseOptions::new().parsing_mode(ParsingMode::Relaxed).read_properties(false).read_cover_art(true);
            let f = MpegFile::read_from(reader, fallback_opts).map_err(|_| first_err.to_string())?;
            if f.id3v2().is_none() && f.ape().is_none() && f.id3v1().is_none() {
                return Err(first_err.to_string());
            }
            f
        }
    };

    let codec = match mpeg.properties().layer() {
        Layer::Layer1 => "MP1",
        Layer::Layer2 => "MP2",
        Layer::Layer3 => "MP3",
    };
    let audio_properties = props_from_lofty(&FileProperties::from(*mpeg.properties()), codec);

    let mut tags = RawTags::new();
    let mut has_picture = false;

    // Priority: ID3v2 > APEv2 > ID3v1 (matches TagLib MPEG::File)
    if let Some(id3v2) = mpeg.id3v2() {
        extract_id3v2_tag(id3v2, &mut tags, &mut has_picture);
    }
    if let Some(ape) = mpeg.ape() {
        if tags.is_empty() {
            extract_ape_tag(ape, &mut tags, &mut has_picture);
        } else {
            let mut ape_tags = RawTags::new();
            extract_ape_tag(ape, &mut ape_tags, &mut has_picture);
            merge_missing(&mut tags, ape_tags);
        }
    }
    if let Some(id3v1) = mpeg.id3v1() {
        extract_id3v1_fallback(id3v1, &mut tags);
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture })
}

pub fn parse_flac<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let streaminfo_override = read_flac_streaminfo_64(reader);
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;

    let flac = FlacFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let mut audio_properties = props_from_lofty(&FileProperties::from(*flac.properties()), "");
    // Patch lofty's 32-bit total_samples overflow for >2^32-sample FLAC streams.
    if let Some((sr, total_samples)) = streaminfo_override {
        if sr > 0 && total_samples > u64::from(u32::MAX) {
            let ms = ((u128::from(total_samples) * 1000) / u128::from(sr)) as u64;
            audio_properties.duration_ms = round_10ms(ms);
        }
    }

    let mut tags = RawTags::new();
    let mut has_picture = !flac.pictures().is_empty();

    if let Some(vc) = flac.vorbis_comments() {
        extract_vorbis_comments(vc, &mut tags, &mut has_picture);
    }
    if let Some(id3v2) = flac.id3v2() {
        let mut id3_tags = RawTags::new();
        extract_id3v2_tag(id3v2, &mut id3_tags, &mut has_picture);
        merge_missing(&mut tags, id3_tags);
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture })
}

/// Reads sample_rate (20-bit) and 36-bit total_samples directly from FLAC STREAMINFO block.
fn read_flac_streaminfo_64<R: Read + Seek>(reader: &mut R) -> Option<(u32, u64)> {
    reader.seek(SeekFrom::Start(0)).ok()?;
    let mut magic = [0u8; 4];
    reader.read_exact(&mut magic).ok()?;
    // Skip optional leading ID3v2 tag before fLaC
    if &magic[0..3] == b"ID3" {
        let mut rest = [0u8; 6];
        reader.read_exact(&mut rest).ok()?;
        if rest[2..6].iter().any(|&b| b >= 0x80) {
            return None;
        }
        let sz = ((u64::from(rest[2]) & 0x7f) << 21) | ((u64::from(rest[3]) & 0x7f) << 14) | ((u64::from(rest[4]) & 0x7f) << 7) | (u64::from(rest[5]) & 0x7f);
        let footer = if (rest[1] & 0x10) != 0 { 10 } else { 0 };
        reader.seek(SeekFrom::Current((sz + footer) as i64)).ok()?;
        reader.read_exact(&mut magic).ok()?;
    }
    if &magic != b"fLaC" {
        return None;
    }
    let mut hdr = [0u8; 4];
    reader.read_exact(&mut hdr).ok()?;
    let block_type = hdr[0] & 0x7f;
    let block_len = ((hdr[1] as usize) << 16) | ((hdr[2] as usize) << 8) | (hdr[3] as usize);
    if block_type != 0 || block_len < 34 {
        return None;
    }
    let mut si = [0u8; 34];
    reader.read_exact(&mut si).ok()?;
    // Bytes 10..18: sample_rate (20 bits), channels-1 (3 bits), bps-1 (5 bits), total_samples (36 bits)
    let sample_rate = ((u32::from(si[10]) << 12) | (u32::from(si[11]) << 4) | (u32::from(si[12]) >> 4)) & 0xFFFFF;
    let total_samples =
        ((u64::from(si[13]) & 0x0f) << 32) | (u64::from(si[14]) << 24) | (u64::from(si[15]) << 16) | (u64::from(si[16]) << 8) | u64::from(si[17]);
    Some((sample_rate, total_samples))
}

pub fn parse_mp4<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let mp4 = Mp4File::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let codec = match mp4.properties().codec() {
        Mp4Codec::AAC => "AAC",
        Mp4Codec::ALAC => "ALAC",
        Mp4Codec::MP3 => "MP3",
        Mp4Codec::FLAC => "FLAC",
        _ => "",
    };
    let audio_properties = props_from_lofty(&FileProperties::from(mp4.properties().clone()), codec);
    let mut tags = RawTags::new();
    let mut has_picture = false;

    if let Some(ilst) = mp4.ilst() {
        extract_mp4_ilst(ilst, &mut tags, &mut has_picture);
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture })
}

pub fn parse_ogg<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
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
                return parse_opus(reader);
            }
            if sig == b"Speex   " {
                return parse_speex(reader);
            }
        }
    }
    parse_vorbis(reader)
}

pub fn parse_vorbis<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let ogg = VorbisFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let audio_properties = props_from_lofty(&FileProperties::from(*ogg.properties()), "");
    let mut tags = RawTags::new();
    let mut has_picture = false;
    extract_vorbis_comments(ogg.vorbis_comments(), &mut tags, &mut has_picture);
    Ok(ExtractedInfo { tags, audio_properties, has_picture })
}

pub fn parse_opus<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let opus = OpusFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let mut audio_properties = props_from_lofty(&FileProperties::from(*opus.properties()), "");
    // RFC 7845 / TagLib always report 48000 Hz for Opus (lofty stores the input_sample_rate).
    audio_properties.sample_rate = 48_000;
    let mut tags = RawTags::new();
    let mut has_picture = false;
    extract_vorbis_comments(opus.vorbis_comments(), &mut tags, &mut has_picture);
    Ok(ExtractedInfo { tags, audio_properties, has_picture })
}

pub fn parse_speex<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let spx = SpeexFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let audio_properties = props_from_lofty(&FileProperties::from(*spx.properties()), "");
    let mut tags = RawTags::new();
    let mut has_picture = false;
    extract_vorbis_comments(spx.vorbis_comments(), &mut tags, &mut has_picture);
    Ok(ExtractedInfo { tags, audio_properties, has_picture })
}

pub fn parse_wav<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let wav = WavFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let audio_properties = props_from_lofty(&FileProperties::from(*wav.properties()), "");
    let mut tags = RawTags::new();
    let mut has_picture = false;

    // Priority: ID3v2 > RIFF INFO (matches TagLib RIFF::WAV::File::properties)
    if let Some(id3v2) = wav.id3v2() {
        extract_id3v2_tag(id3v2, &mut tags, &mut has_picture);
    }
    if tags.is_empty() {
        if let Some(info) = wav.riff_info() {
            extract_riff_info(info, &mut tags);
        }
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture })
}

pub fn parse_aiff<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let aiff = AiffFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let audio_properties = props_from_lofty(&FileProperties::from(aiff.properties().clone()), "");
    let mut tags = RawTags::new();
    let mut has_picture = false;

    // Match TagLib RIFF::AIFF::File: reads ID3v2 chunk only (AIFF NAME/AUTH text chunks are ignored by TagLib).
    if let Some(id3v2) = aiff.id3v2() {
        extract_id3v2_tag(id3v2, &mut tags, &mut has_picture);
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture })
}

pub fn parse_ape<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let ape = ApeFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let audio_properties = props_from_lofty(&FileProperties::from(ape.properties().clone()), "");
    let mut tags = RawTags::new();
    let mut has_picture = false;

    if let Some(tag) = ape.ape() {
        extract_ape_tag(tag, &mut tags, &mut has_picture);
    }
    if let Some(id3v1) = ape.id3v1() {
        extract_id3v1_fallback(id3v1, &mut tags);
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture })
}

pub fn parse_wavpack<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let wv = WavPackFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let audio_properties = props_from_lofty(&FileProperties::from(*wv.properties()), "");
    let mut tags = RawTags::new();
    let mut has_picture = false;

    if let Some(tag) = wv.ape() {
        extract_ape_tag(tag, &mut tags, &mut has_picture);
    }
    if let Some(id3v1) = wv.id3v1() {
        extract_id3v1_fallback(id3v1, &mut tags);
    }

    if audio_properties.sample_rate == 0 && audio_properties.channels == 0 && tags.is_empty() {
        return Err("wavpack: missing valid wvpk header".into());
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture })
}

pub fn parse_mpc<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let mpc = MpcFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let codec = match mpc.stream_version() {
        MpcStreamVersion::Sv8 => "MPC8",
        MpcStreamVersion::Sv7 => "MPC7",
        MpcStreamVersion::Sv4to6 => "MPC",
    };
    let audio_properties = props_from_lofty(&FileProperties::from(mpc.properties().clone()), codec);
    let mut tags = RawTags::new();
    let mut has_picture = false;

    if let Some(tag) = mpc.ape() {
        extract_ape_tag(tag, &mut tags, &mut has_picture);
    }
    if let Some(id3v2) = mpc.id3v2() {
        let mut id3_tags = RawTags::new();
        extract_id3v2_tag(id3v2, &mut id3_tags, &mut has_picture);
        merge_missing(&mut tags, id3_tags);
    }
    if let Some(id3v1) = mpc.id3v1() {
        extract_id3v1_fallback(id3v1, &mut tags);
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture })
}

pub fn parse_aac<R: Read + Seek>(reader: &mut R) -> Result<ExtractedInfo, String> {
    let aac = AacFile::read_from(reader, default_parse_options()).map_err(|e| e.to_string())?;
    let audio_properties = props_from_lofty(&FileProperties::from(*aac.properties()), "AAC");
    let mut tags = RawTags::new();
    let mut has_picture = false;

    if let Some(id3v2) = aac.id3v2() {
        extract_id3v2_tag(id3v2, &mut tags, &mut has_picture);
    }
    if let Some(id3v1) = aac.id3v1() {
        extract_id3v1_fallback(id3v1, &mut tags);
    }

    Ok(ExtractedInfo { tags, audio_properties, has_picture })
}

/// Extracts all ID3v2 frames directly from `Id3v2Tag` without going through `lofty::SplitTag`.
pub fn extract_id3v2_tag(tag: &Id3v2Tag, tags: &mut RawTags, has_picture: &mut bool) {
    let mut tyer: Option<String> = None;
    let mut tdat: Option<String> = None;
    let mut empty_desc_comments: Vec<String> = Vec::new();
    let mut other_comments: Vec<String> = Vec::new();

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
                if id == "tipl" || id == "ipls" {
                    for (k, v) in &f.key_value_pairs {
                        if v.is_empty() {
                            continue;
                        }
                        let role_key = match k.to_lowercase().as_str() {
                            "arranger" => Some("tipl:arranger"),
                            "engineer" => Some("tipl:engineer"),
                            "producer" => Some("tipl:producer"),
                            "mix" => Some("tipl:mix"),
                            "dj-mix" => Some("tipl:dj-mix"),
                            _ => None,
                        };
                        if let Some(rk) = role_key {
                            for p in v.split('\0').filter(|s| !s.is_empty()) {
                                push_tag(tags, rk, p.to_string());
                            }
                        }
                    }
                } else if id == "tmcl" {
                    for (inst, person) in &f.key_value_pairs {
                        if person.is_empty() {
                            continue;
                        }
                        let inst_lower = inst.trim().to_lowercase();
                        let perf_key = format!("performer:{inst_lower}");
                        for p in person.split('\0').filter(|s| !s.is_empty()) {
                            push_tag(tags, &perf_key, p.to_string());
                        }
                    }
                }
            }
            Frame::Comment(f) => {
                if f.content.is_empty() || is_itunes_internal_comment(&f.description) {
                    continue;
                }
                if f.description.is_empty() {
                    empty_desc_comments.push(f.content.clone());
                } else {
                    other_comments.push(f.content.clone());
                }
            }
            Frame::UnsynchronizedText(f) => {
                if f.content.is_empty() {
                    continue;
                }
                let lang = normalize_id3_lang(f.language);
                push_tag(tags, &format!("lyrics:{lang}"), f.content.clone());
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
            Frame::Binary(f) if id == "sylt" => {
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

    // Comments: prefer empty-description COMM over named COMM, matching TagLib
    for c in empty_desc_comments {
        push_tag(tags, "comment", c);
    }
    for c in other_comments {
        push_tag(tags, "comment", c);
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

fn is_itunes_internal_comment(desc: &str) -> bool {
    matches!(desc, "iTunPGAP" | "iTunNORM" | "iTunSMPB" | "iTunes_CDDB_1" | "iTunes_CDDB_TrackNumber" | "iTunes_CDDB_IDs")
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

fn extract_riff_info(info: &RiffInfoList, tags: &mut RawTags) {
    for (k, v) in info {
        if v.is_empty() {
            continue;
        }
        let lower = k.to_lowercase();
        if lower == "iprt" || lower == "itrk" {
            // TagLib RIFF::Info::Tag maps IPRT/ITRK to TRACKNUMBER (split into track/tracktotal by parse_tuple).
            push_tag(tags, "tracknumber", v.to_string());
        } else {
            push_tag(tags, &lower, v.to_string());
        }
    }
}

fn extract_id3v1_fallback(id3v1: &Id3v1Tag, tags: &mut RawTags) {
    let set_if = |tags: &mut RawTags, keys: &[&str], target: &str, val: Option<&String>| {
        if let Some(v) = val.filter(|s| !s.is_empty()) {
            if keys.iter().all(|k| !tags.contains_key(*k)) {
                push_tag(tags, target, v.clone());
            }
        }
    };
    set_if(tags, &["title", "tit2"], "title", id3v1.title.as_ref());
    set_if(tags, &["artist", "tpe1"], "artist", id3v1.artist.as_ref());
    set_if(tags, &["album", "talb"], "album", id3v1.album.as_ref());
    set_if(tags, &["date", "tdrc", "year", "releasedate"], "date", id3v1.year.as_ref());
    set_if(tags, &["comment", "comm:description"], "comment", id3v1.comment.as_ref());
    if let Some(track) = id3v1.track_number.filter(|&t| t > 0) {
        if ["tracknumber", "trck", "track"].iter().all(|k| !tags.contains_key(*k)) {
            push_tag(tags, "tracknumber", track.to_string());
        }
    }
    if let Some(g_code) = id3v1.genre {
        if let Some(g) = id3v1_genre(g_code) {
            if ["genre", "tcon"].iter().all(|k| !tags.contains_key(*k)) {
                push_tag(tags, "genre", g.to_string());
            }
        }
    }
}

fn merge_missing(primary: &mut RawTags, secondary: RawTags) {
    for (k, v) in secondary {
        primary.entry(k).or_insert(v);
    }
}
