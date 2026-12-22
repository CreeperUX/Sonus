//! Pure-Rust audio metadata & property extraction.
//!
//! Ported in part from Navidrome's `adapters/gotaglib/gotaglib.go` (GPL-3.0), © the Navidrome authors.
//! Uses `lofty` concrete tag types (never generic `TaggedFile::primary_tag()`) for MP3, FLAC, MP4/M4A/ALAC,
//! Ogg Vorbis, Opus, Speex, WAV, AIFF, APE, WavPack, MPC, and AAC, plus pure-Rust parsers for
//! DFF (DSDIFF), DSF, WMA/ASF, TAK, and TTA. No C libraries and no FFmpeg are used.

pub mod asf;
pub mod dff;
pub mod dsf;
pub mod lofty_reader;
pub mod pictures;
pub mod taglib_props;
pub mod tak;
pub mod tta;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Once;

use lofty::config::{GlobalOptions, ParseOptions, ParsingMode, apply_global_options};
use lofty::file::AudioFile;
use lofty::mpeg::MpegFile;

/// Upper bound (bytes) on single tag/picture allocations in `lofty` and custom parsers (20 MiB).
pub const MAX_TAG_ALLOCATION: usize = 20 * 1024 * 1024;

/// Upper bound on container chunks/objects scanned in a single file to defeat chunk bombs.
pub const MAX_CHUNKS: usize = 4096;

/// Lowercase raw tag map matching Navidrome's `model.RawTags` (`map[string][]string`).
pub type RawTags = BTreeMap<String, Vec<String>>;

/// Extracted audio stream properties matching Navidrome's `metadata.AudioProperties`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioProperties {
    /// Duration rounded to the nearest 10 ms (matching `gotaglib`: `props.Length.Round(10ms)`).
    pub duration_ms: u64,
    /// Bitrate in kbps.
    pub bit_rate: i32,
    /// Bits per sample (0 when unset/lossy).
    pub bit_depth: i32,
    /// Sample rate in Hz.
    pub sample_rate: i32,
    /// Channel count.
    pub channels: i32,
    /// Stored codec string matching `deluan/go-taglib` (`"AAC"`, `"ALAC"`, `"MP3"`, `"WMA2"`, ..., or `""`).
    pub codec: String,
}

/// Extracted metadata and properties for one audio file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtractedInfo {
    pub tags: RawTags,
    pub audio_properties: AudioProperties,
    pub has_picture: bool,
    /// What was left out to stay within the size caps (an embedded picture over 20 MiB, say).
    pub warnings: Vec<String>,
}

/// Extensions whose TagLib reader accepts any content: the frozen Navidrome imports such a file even when
/// it is empty or garbage, with whatever tags it finds and empty audio properties (measured with zero-byte
/// and random files of every format Go walks; FLAC, Ogg, MP4, WMA, DSF, Shorten and Matroska are refused).
/// Musepack is accepted too, but with properties read from the garbage, which this reader does not imitate.
pub const TAGLIB_LENIENT_EXTENSIONS: &[&str] = &["mp3", "aac", "aif", "aiff", "ape", "wav", "wv", "wvp"];

static INIT_LOFTY: Once = Once::new();

/// Ensures `lofty`'s global allocation limit is initialized once (20 MiB).
pub fn init_lofty_limits() {
    INIT_LOFTY.call_once(|| {
        apply_global_options(GlobalOptions::new().allocation_limit(MAX_TAG_ALLOCATION));
    });
}

/// Standard relaxed `ParseOptions` that keeps cover art detection enabled while staying safe. The junk window
/// is wide because TagLib looks for the first MPEG frame without a limit (an MP3 with 3 000 junk bytes after
/// its ID3v2 tag has its audio properties in Navidrome: measured).
pub fn default_parse_options() -> ParseOptions {
    init_lofty_limits();
    ParseOptions::new().parsing_mode(ParsingMode::Relaxed).read_properties(true).read_cover_art(true).max_junk_bytes(4 * 1024 * 1024)
}

/// Rounds milliseconds to the nearest 10 ms (half away from zero, matching Go `time.Duration.Round(10ms)`).
pub fn round_10ms(ms: u64) -> u64 {
    ((ms.saturating_add(5)) / 10) * 10
}

/// Pushes a non-empty value into `tags[key]` under its lowercase key.
pub fn push_tag(tags: &mut RawTags, key: &str, value: String) {
    if value.is_empty() {
        return;
    }
    tags.entry(key.to_lowercase()).or_default().push(value);
}

/// Extracts metadata and audio properties from a file on disk (strictly read-only).
pub fn extract_from_path(path: &Path) -> Result<ExtractedInfo, String> {
    init_lofty_limits();
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let meta = file.metadata().map_err(|e| format!("stat {}: {e}", path.display()))?;
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    let mut reader = BufReader::new(file);
    extract_from_reader(&mut reader, &ext, meta.len())
}

/// Extracts metadata and audio properties from a seekable reader given a lowercase extension hint (without `.`).
pub fn extract_from_reader<R: Read + Seek>(reader: &mut R, ext: &str, file_len: u64) -> Result<ExtractedInfo, String> {
    init_lofty_limits();
    let lenient = TAGLIB_LENIENT_EXTENSIONS.contains(&ext);
    if file_len == 0 {
        // TagLib refuses an empty file of most formats; for these it reports no tags and no audio.
        return if lenient { Ok(ExtractedInfo::default()) } else { Err("empty file (0 bytes)".into()) };
    }

    let primary = dispatch_by_ext(reader, ext, file_len);
    let mut info = match primary {
        Ok(info) => info,
        Err(first_err) if lenient => {
            // TagLib accepts the file anyway: empty audio properties, no codec, and the tags its reader for the
            // extension finds, the first that is not empty, never merged (measured).
            reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
            let mut info = ExtractedInfo::default();
            match ext {
                // MPEG: a leading ID3v2, else APE, else ID3v1.
                "mp3" | "aac" => {
                    let lyrics = lofty_reader::Id3Lyrics::RawFrames;
                    if !read_id3v2_capped_as(reader, 0, file_len, &mut info.tags, &mut info.has_picture, &mut info.warnings, lyrics) {
                        read_trailing_ape_and_id3v1(reader, file_len, &mut info.tags, &mut info.has_picture);
                    }
                }
                // APE, WavPack: APE, else ID3v1.
                "ape" | "wv" | "wvp" => {
                    read_trailing_ape_and_id3v1(reader, file_len, &mut info.tags, &mut info.has_picture);
                }
                // WAV and AIFF: only a RIFF/FORM file has tags (its ID3 chunk, read by the WAV/AIFF parser); one
                // that is not has none (measured: an APE and an ID3v1 at the end of a junk `.wav` are not read).
                _ => {}
            }
            info.warnings.push(format!("audio not readable ({first_err}); imported with empty audio properties, as TagLib does"));
            info
        }
        Err(first_err) => {
            // Content-sniff fallback for misnamed containers (e.g. FLAC saved as .ogg); TagLib also falls back
            // to the content when the extension's reader refuses the file.
            if reader.seek(SeekFrom::Start(0)).is_ok() {
                if let Some(sniffed) = sniff_and_parse(reader, file_len) {
                    sniffed
                } else {
                    return Err(first_err);
                }
            } else {
                return Err(first_err);
            }
        }
    };

    finalize_tags(&mut info.tags);
    Ok(info)
}

fn dispatch_by_ext<R: Read + Seek>(reader: &mut R, ext: &str, file_len: u64) -> Result<ExtractedInfo, String> {
    match ext {
        "dff" => dff::parse(reader, file_len),
        "dsf" => dsf::parse(reader, file_len),
        "wma" => asf::parse(reader, file_len),
        "tak" => tak::parse(reader, file_len),
        "tta" => tta::parse(reader, file_len),
        "mp3" | "mp2" | "mpga" => lofty_reader::parse_mpeg(reader, file_len),
        "flac" => lofty_reader::parse_flac(reader, file_len),
        "m4a" | "m4b" | "m4p" | "m4r" | "mp4" | "alac" => lofty_reader::parse_mp4(reader, file_len),
        "ogg" | "oga" => lofty_reader::parse_ogg(reader, file_len),
        "opus" => lofty_reader::parse_opus(reader, file_len),
        "spx" => lofty_reader::parse_speex(reader),
        "wav" => lofty_reader::parse_wav(reader, file_len),
        "aiff" | "aif" | "aifc" => lofty_reader::parse_aiff(reader, file_len),
        "ape" => lofty_reader::parse_ape(reader, file_len),
        "wv" | "wvp" => lofty_reader::parse_wavpack(reader),
        "mpc" => lofty_reader::parse_mpc(reader),
        "aac" => lofty_reader::parse_aac(reader, file_len),
        _ => sniff_and_parse(reader, file_len).ok_or_else(|| format!("unsupported audio extension: .{ext}")),
    }
}

fn sniff_and_parse<R: Read + Seek>(reader: &mut R, file_len: u64) -> Option<ExtractedInfo> {
    let mut magic = [0u8; 16];
    let n = reader.read(&mut magic).ok()?;
    let head = &magic[..n];
    reader.seek(SeekFrom::Start(0)).ok()?;

    if head.len() >= 16 && &head[0..4] == b"FRM8" && &head[12..16] == b"DSD " {
        return dff::parse(reader, file_len).ok();
    }
    if head.len() >= 4 && &head[0..4] == b"DSD " {
        return dsf::parse(reader, file_len).ok();
    }
    if head.len() >= 16 && head[0..16] == asf::ASF_HEADER_GUID {
        return asf::parse(reader, file_len).ok();
    }
    if head.len() >= 4 && &head[0..4] == b"tBaK" {
        return tak::parse(reader, file_len).ok();
    }
    if head.len() >= 4 && &head[0..4] == b"TTA1" {
        return tta::parse(reader, file_len).ok();
    }
    if head.len() >= 4 && &head[0..4] == b"fLaC" {
        return lofty_reader::parse_flac(reader, file_len).ok();
    }
    if head.len() >= 4 && &head[0..4] == b"OggS" {
        return lofty_reader::parse_ogg(reader, file_len).ok();
    }
    if head.len() >= 8 && &head[4..8] == b"ftyp" {
        return lofty_reader::parse_mp4(reader, file_len).ok();
    }
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WAVE" {
        return lofty_reader::parse_wav(reader, file_len).ok();
    }
    if head.len() >= 12 && &head[0..4] == b"FORM" && (&head[8..12] == b"AIFF" || &head[8..12] == b"AIFC") {
        return lofty_reader::parse_aiff(reader, file_len).ok();
    }
    if head.len() >= 4 && &head[0..4] == b"MAC " {
        return lofty_reader::parse_ape(reader, file_len).ok();
    }
    if head.len() >= 4 && &head[0..4] == b"wvpk" {
        return lofty_reader::parse_wavpack(reader).ok();
    }
    if head.len() >= 4 && (&head[0..4] == b"MPCK" || &head[0..3] == b"MP+") {
        return lofty_reader::parse_mpc(reader).ok();
    }
    None
}

/// Applies Navidrome's `gotaglib.go` post-processing to normalized raw tags (after the format readers,
/// which already did `parseID3v2Frames`' part for MPEG, WAV and AIFF).
pub fn finalize_tags(tags: &mut RawTags) {
    parse_tuple(tags, "track");
    parse_tuple(tags, "disc");
    parse_lyrics(tags);
    parse_tipl(tags);
    tags.remove("tmcl");
}

/// Ported from `adapters/gotaglib/gotaglib.go:parseTuple`.
/// Splits `"N/Total"` in `tracknumber`/`discnumber` into `tracknumber` + `tracktotal`.
pub fn parse_tuple(tags: &mut RawTags, prop: &str) {
    let tag_name = format!("{prop}number");
    let tag_total = format!("{prop}total");
    if let Some(values) = tags.get(&tag_name) {
        if let Some(first) = values.first().cloned() {
            let parts: Vec<&str> = first.split('/').collect();
            tags.insert(tag_name, vec![parts[0].to_string()]);
            if parts.len() == 2 {
                tags.insert(tag_total, vec![parts[1].to_string()]);
            }
        }
    }
}

/// Ported from `adapters/gotaglib/gotaglib.go:parseLyrics`: untagged `lyrics` become `lyrics:xxx` (replacing
/// any `lyrics:xxx`), whatever other `lyrics:<lang>` keys there are. A FLAC with `LYRICS` and `LYRICS:ENG` has
/// both in Navidrome (measured). For MPEG, WAV and AIFF the ID3v2 reader already dropped `lyrics` when the raw
/// frames gave `lyrics:<lang>` (`parseID3v2Frames`).
pub fn parse_lyrics(tags: &mut RawTags) {
    if let Some(lyrics) = tags.remove("lyrics") {
        if !lyrics.is_empty() {
            tags.insert("lyrics:xxx".to_string(), lyrics);
        }
    }
}

fn tipl_role(token: &str) -> Option<&'static str> {
    match token {
        "arranger" => Some("arranger"),
        "engineer" => Some("engineer"),
        "producer" => Some("producer"),
        "mix" => Some("mixer"),
        "DJ-mix" => Some("djmixer"),
        _ => None,
    }
}

/// Ported from `adapters/gotaglib/gotaglib.go:parseTIPL`.
/// Breaks space-delimited TagLib TIPL strings (`"arranger Andrew Powell producer Eric Woolfson"`)
/// into individual role keys.
pub fn parse_tipl(tags: &mut RawTags) {
    let Some(tipl_vals) = tags.remove("tipl") else {
        return;
    };
    let Some(first) = tipl_vals.first() else {
        return;
    };
    let mut current_role: Option<&'static str> = None;
    let mut current_value: Vec<&str> = Vec::new();
    let flush = |role: Option<&'static str>, vals: &[&str], out: &mut RawTags| {
        if let Some(r) = role {
            if !vals.is_empty() {
                out.entry(r.to_string()).or_default().push(vals.join(" "));
            }
        }
    };
    for part in first.split(' ') {
        if let Some(role) = tipl_role(part) {
            flush(current_role, &current_value, tags);
            current_role = Some(role);
            current_value.clear();
            continue;
        }
        current_value.push(part);
    }
    flush(current_role, &current_value, tags);
}

/// Parses a standalone ID3v2 byte buffer (starting with `"ID3"`) via `lofty::mpeg::MpegFile`
/// with `read_properties(false)`, reusing `lofty`'s full ID3v2.2/v2.3/v2.4 frame decoder (`lofty::id3::v2::read`
/// is `pub(crate)` in lofty 0.22). Used for DSF and DSDIFF, whose ID3v2 lyrics reach Navidrome only through
/// TagLib's property map.
pub fn parse_id3v2_slice(bytes: &[u8], tags: &mut RawTags, has_picture: &mut bool) {
    parse_id3v2_slice_as(bytes, tags, has_picture, lofty_reader::Id3Lyrics::PropertyMap);
}

/// [`parse_id3v2_slice`] with an explicit lyrics mode.
pub fn parse_id3v2_slice_as(bytes: &[u8], tags: &mut RawTags, has_picture: &mut bool, lyrics: lofty_reader::Id3Lyrics) {
    parse_id3v2_bytes(bytes, tags, has_picture, lyrics, &lofty_reader::involved_frames(bytes));
}

/// Parses a standalone ID3v2 tag with `lofty`, the involved-people frames taken from `involved`. `None` when
/// `lofty` refuses the tag (a frame it cannot decode, such as UTF-16 text without a byte-order mark), else
/// whether the tag has any frame (TagLib's "not empty").
fn parse_id3v2_bytes(
    bytes: &[u8],
    tags: &mut RawTags,
    has_picture: &mut bool,
    lyrics: lofty_reader::Id3Lyrics,
    involved: &lofty_reader::InvolvedFrames,
) -> Option<bool> {
    if bytes.len() < 10 || &bytes[..3] != b"ID3" || bytes.len() > MAX_TAG_ALLOCATION {
        return None;
    }
    // the frames TagLib keeps, when that is not all of them (`InvolvedFrames::odd`)
    let id3v2 = match taglib_view(bytes, involved) {
        Some(rebuilt) => lofty_id3v2(&rebuilt)?,
        None => lofty_id3v2(bytes)?,
    };
    // a tag TagLib finds no frame in (an ID3v2.3 extended header it skips short, say) has no tags, whatever `lofty`
    // reads in it
    let not_empty = lofty_reader::id3v2_not_empty(&id3v2, involved);
    if not_empty {
        lofty_reader::extract_id3v2_tag_checked(&id3v2, tags, has_picture, lyrics, involved);
    }
    Some(not_empty)
}

/// A raw ID3v2 tag rebuilt of exactly the frames TagLib keeps ([`lofty_reader::InvolvedFrames::kept`]), when that is
/// not all of them: its parse stopped early (a frame past the tag, an invalid ID), or it skipped an extended header
/// short (`InvolvedFrames::odd`). `None` when the tag can be read as it is.
pub(crate) fn taglib_view(raw: &[u8], involved: &lofty_reader::InvolvedFrames) -> Option<Vec<u8>> {
    if !involved.read || !involved.odd {
        return None;
    }
    let frames: Vec<Vec<u8>> = involved.kept.iter().map(|r| raw[r.clone()].to_vec()).collect();
    Some(rebuild_id3v2(raw[3], raw[4], raw[5], &frames))
}

/// `lofty`'s reading of a standalone ID3v2 tag, if it can read it.
pub(crate) fn lofty_id3v2(bytes: &[u8]) -> Option<lofty::id3::v2::Id3v2Tag> {
    // Pad 32 zero bytes so `MpegFile::read_from`'s `-32` APE-footer probe never underflows small tags.
    let mut padded = Vec::with_capacity(bytes.len() + 32);
    padded.extend_from_slice(bytes);
    padded.resize(bytes.len() + 32, 0);
    let opts = ParseOptions::new().parsing_mode(ParsingMode::Relaxed).read_properties(false).read_cover_art(true);
    let mpeg = MpegFile::read_from(&mut Cursor::new(padded), opts).ok()?;
    Some(mpeg.id3v2().cloned().unwrap_or_default())
}

/// An ID3v2 tag of `frames` (raw frames of a tag of `version`, `revision`), without extended header or footer.
fn rebuild_id3v2(version: u8, revision: u8, flags: u8, frames: &[Vec<u8>]) -> Vec<u8> {
    let size = frames.iter().map(Vec::len).sum::<usize>() as u32;
    let mut out = Vec::with_capacity(size as usize + 10);
    out.extend_from_slice(&[b'I', b'D', b'3', version, revision, flags & !0x50]);
    out.extend_from_slice(&[((size >> 21) & 0x7f) as u8, ((size >> 14) & 0x7f) as u8, ((size >> 7) & 0x7f) as u8, (size & 0x7f) as u8]);
    for f in frames {
        out.extend_from_slice(f);
    }
    out
}

/// Reads the ID3v2 tag at `start` (bounded by `end`). A tag within [`MAX_TAG_ALLOCATION`] that `lofty` reads is
/// read whole. A larger one, or one `lofty` refuses, is walked frame by frame and rebuilt: without the pictures
/// (`APIC`/`PIC`) that do not fit, which are skipped by seeking, still counted in `has_picture` (Navidrome
/// reports the cover), and without the frames `lofty` cannot decode on their own (TagLib decodes what it can of
/// them; `lofty` refuses the whole tag), both reported in `warnings`. So a file with a huge cover or one bad
/// frame keeps its title, artist and album (and so its IDs). Returns whether the tag has any frame (TagLib's
/// "not empty": a tag holding only a skipped picture still hides the APE and ID3v1 tags behind it).
pub fn read_id3v2_capped<R: Read + Seek>(reader: &mut R, start: u64, end: u64, tags: &mut RawTags, has_picture: &mut bool, warnings: &mut Vec<String>) -> bool {
    read_id3v2_capped_as(reader, start, end, tags, has_picture, warnings, lofty_reader::Id3Lyrics::PropertyMap)
}

/// [`read_id3v2_capped`] with an explicit lyrics mode (MPEG reads raw lyrics frames).
pub fn read_id3v2_capped_as<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
    tags: &mut RawTags,
    has_picture: &mut bool,
    warnings: &mut Vec<String>,
    lyrics: lofty_reader::Id3Lyrics,
) -> bool {
    let mut h = [0u8; 10];
    if end.saturating_sub(start) < 10 || reader.seek(SeekFrom::Start(start)).is_err() || reader.read_exact(&mut h).is_err() || &h[0..3] != b"ID3" {
        return false;
    }
    if h[6..10].iter().any(|&b| b >= 0x80) {
        return false;
    }
    let version = h[3];
    let flags = h[5];
    let body = (u64::from(h[6]) << 21) | (u64::from(h[7]) << 14) | (u64::from(h[8]) << 7) | u64::from(h[9]);
    let footer = if flags & 0x10 != 0 { 10 } else { 0 };
    let total = 10 + body + footer;
    let available = end - start;
    if total <= available && total as usize <= MAX_TAG_ALLOCATION {
        let mut buf = vec![0u8; total as usize];
        if reader.seek(SeekFrom::Start(start)).is_err() || reader.read_exact(&mut buf).is_err() {
            return false;
        }
        if let Some(non_empty) = parse_id3v2_bytes(&buf, tags, has_picture, lyrics, &lofty_reader::involved_frames(&buf)) {
            return non_empty;
        }
        // `lofty` refused the tag: walk it frame by frame below.
    }
    if !(2..=4).contains(&version) || (flags & 0x80 != 0 && version < 4) {
        warnings.push(format!("an ID3v2.{version} tag of {total} bytes cannot be read, whole or frame by frame: its tags are skipped"));
        return false;
    }
    let Some(walked) = walk_id3v2(reader, start, end, &h) else { return false };
    let (hdr_len, id_len) = (walked.header, if version == 2 { 3 } else { 4 });
    let mut kept: Vec<Vec<u8>> = Vec::new();
    let mut kept_len = 0u64;
    let mut skipped_pictures = 0u64;
    let mut skipped_other = 0u64;
    for frame in &walked.frames {
        let whole = hdr_len + frame.size;
        if kept_len.saturating_add(whole) <= MAX_TAG_ALLOCATION as u64 - 10 {
            let Some(bytes) = read_frame(reader, frame.pos, whole) else { break };
            kept_len += whole;
            kept.push(bytes);
        } else if frame.picture {
            *has_picture = true;
            skipped_pictures += frame.size;
        } else {
            skipped_other += frame.size;
        }
    }
    if skipped_pictures > 0 {
        warnings.push(format!("embedded picture data of {skipped_pictures} bytes is over the {MAX_TAG_ALLOCATION}-byte cap: skipped, the other tags are kept"));
    }
    if skipped_other > 0 {
        warnings.push(format!("ID3v2 frames of {skipped_other} bytes are over the {MAX_TAG_ALLOCATION}-byte cap: skipped"));
    }
    let all = rebuild_id3v2(version, h[4], flags, &kept);
    let mut involved = lofty_reader::involved_frames(&all);
    // TagLib stopped before its date aggregation; the frames it skipped over still count for "not empty"
    involved.stopped |= walked.stopped;
    involved.frames = walked.frames.len();
    if parse_id3v2_bytes(&all, tags, has_picture, lyrics, &involved).is_none() {
        // Keep the frames `lofty` reads on their own; the involved-people frames still come from the raw ones.
        let (good, bad): (Vec<Vec<u8>>, Vec<Vec<u8>>) =
            kept.into_iter().partition(|f| lofty_id3v2(&rebuild_id3v2(version, h[4], flags, std::slice::from_ref(f))).is_some());
        let names: Vec<String> = bad.iter().map(|f| String::from_utf8_lossy(&f[..id_len]).into_owned()).collect();
        warnings.push(format!("ID3v2 frames the tag reader cannot decode were skipped: {}", names.join(", ")));
        parse_id3v2_bytes(&rebuild_id3v2(version, h[4], flags, &good), tags, has_picture, lyrics, &involved);
    }
    !walked.frames.is_empty()
}

/// A frame of an ID3v2 tag: where its header is, the size of its body, and whether it holds a picture.
struct Id3v2Frame {
    pos: u64,
    size: u64,
    picture: bool,
}

/// The frames TagLib finds in an ID3v2 tag ([`walk_id3v2`]).
struct Id3v2Frames {
    /// The length of a frame's header.
    header: u64,
    frames: Vec<Id3v2Frame>,
    /// It stopped before the end of the tag.
    stopped: bool,
}

/// `len` bytes at `pos`.
fn read_frame<R: Read + Seek>(reader: &mut R, pos: u64, len: u64) -> Option<Vec<u8>> {
    let mut frame = vec![0u8; usize::try_from(len).ok()?];
    reader.seek(SeekFrom::Start(pos)).ok()?;
    reader.read_exact(&mut frame).ok()?;
    Some(frame)
}

/// Walks the frames of the ID3v2 tag of version 2 to 4 at `start` (its header is `h`; bounded by `end`) without reading
/// their bodies. TagLib's frame loop, as `lofty_reader::involved_frames` follows it: the extended header skipped by
/// `SynchData::toUInt` of its first 4 bytes when that fits, a footer off the end, more than 10 bytes left; a frame past
/// the tag, an invalid ID or a short frame with a data length indicator stops the parse; size zero is dropped. None: the
/// extended header cannot be read.
fn walk_id3v2<R: Read + Seek>(reader: &mut R, start: u64, end: u64, h: &[u8; 10]) -> Option<Id3v2Frames> {
    let (version, flags) = (h[3], h[5]);
    let body = (u64::from(h[6]) << 21) | (u64::from(h[7]) << 14) | (u64::from(h[8]) << 7) | u64::from(h[9]);
    let body_end = start.saturating_add(10).saturating_add(body).min(end);
    let mut tag_end = body_end;
    let mut pos = start + 10;
    if flags & 0x40 != 0 {
        let mut e = Vec::new();
        if reader.seek(SeekFrom::Start(pos)).is_err() || reader.by_ref().take(4).read_to_end(&mut e).is_err() {
            return None;
        }
        let ext = lofty_reader::taglib_synch_to_uint(&e) as u64;
        if ext <= body_end - pos {
            pos += ext;
        }
    }
    if flags & 0x10 != 0 && tag_end - (start + 10) >= 10 {
        tag_end -= 10;
    }
    let hdr_len: u64 = if version == 2 { 6 } else { 10 };
    let id_len = if version == 2 { 3 } else { 4 };
    let mut frames = Vec::new();
    let mut stopped = false;
    for _ in 0..MAX_CHUNKS {
        if pos.saturating_add(10) >= tag_end {
            break;
        }
        let frame_body = pos + hdr_len;
        let mut fh = [0u8; 10];
        let fh = &mut fh[..hdr_len as usize];
        if reader.seek(SeekFrom::Start(pos)).is_err() || reader.read_exact(fh).is_err() || fh[0] == 0 {
            break;
        }
        let size = match version {
            2 => (u64::from(fh[3]) << 16) | (u64::from(fh[4]) << 8) | u64::from(fh[5]),
            3 => u64::from(u32::from_be_bytes([fh[4], fh[5], fh[6], fh[7]])),
            _ => (u64::from(fh[4] & 0x7f) << 21) | (u64::from(fh[5] & 0x7f) << 14) | (u64::from(fh[6] & 0x7f) << 7) | u64::from(fh[7] & 0x7f),
        };
        let itunes = version == 3 && matches!(fh[3], 0 | b' ');
        let checked = if itunes { &fh[..3] } else { &fh[..id_len] };
        let Some(frame_end) = frame_body.checked_add(size).filter(|&e| e <= tag_end) else {
            stopped = true;
            break;
        };
        if (version == 4 && fh[9] & 0x01 != 0 && size < 4) || !checked.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
            stopped = true;
            break;
        }
        if size == 0 {
            pos = frame_end;
            continue;
        }
        frames.push(Id3v2Frame { pos, size, picture: &fh[..id_len] == if version == 2 { &b"PIC"[..] } else { &b"APIC"[..] } });
        pos = frame_end;
    }
    Some(Id3v2Frames { header: hdr_len, frames, stopped })
}

/// Reads an ID3v2 tag starting at the current stream position (if `"ID3"` magic is present)
/// and returns the total byte size consumed (including optional 10-byte footer), or `0`.
pub fn read_id3v2_at_current<R: Read + Seek>(reader: &mut R, max_len: u64, tags: &mut RawTags, has_picture: &mut bool) -> Result<u64, String> {
    let start = reader.stream_position().map_err(|e| e.to_string())?;
    let mut header = [0u8; 10];
    if reader.read_exact(&mut header).is_err() {
        let _ = reader.seek(SeekFrom::Start(start));
        return Ok(0);
    }
    if &header[0..3] != b"ID3" {
        let _ = reader.seek(SeekFrom::Start(start));
        return Ok(0);
    }
    // Syncsafe 28-bit size
    if header[6..10].iter().any(|&b| b >= 0x80) {
        let _ = reader.seek(SeekFrom::Start(start));
        return Ok(0);
    }
    let body_size =
        ((u64::from(header[6]) & 0x7f) << 21) | ((u64::from(header[7]) & 0x7f) << 14) | ((u64::from(header[8]) & 0x7f) << 7) | (u64::from(header[9]) & 0x7f);
    let has_footer = (header[5] & 0x10) != 0;
    let total_size = 10u64.saturating_add(body_size).saturating_add(if has_footer { 10 } else { 0 });

    if total_size > max_len || total_size as usize > MAX_TAG_ALLOCATION {
        // Still advance past it if within file bounds, without allocating more than MAX_TAG_ALLOCATION
        let skip = total_size.min(max_len);
        let _ = reader.seek(SeekFrom::Start(start.saturating_add(skip)));
        return Ok(skip);
    }

    let mut buf = vec![0u8; total_size as usize];
    buf[..10].copy_from_slice(&header);
    if reader.read_exact(&mut buf[10..]).is_ok() {
        parse_id3v2_slice(&buf, tags, has_picture);
    }
    Ok(total_size)
}

/// Pure-Rust trailing APEv2 (+ optional ID3v1 fallback) reader for formats `lofty` does not own (TAK, TTA) and
/// for files no reader accepts. The ID3v1 tag is read only when there is no APE item: TagLib takes the first
/// tag that is not empty and never merges them (measured). Returns the byte offset where trailing tags begin (so
/// callers know audio payload size).
pub fn read_trailing_ape_and_id3v1<R: Read + Seek>(reader: &mut R, file_len: u64, tags: &mut RawTags, has_picture: &mut bool) -> u64 {
    let id3v1 = read_trailing_id3v1(reader, file_len);
    let (ape, audio_end) = read_trailing_ape(reader, file_len, id3v1.is_some());
    match ape {
        Some(ape) if ape.kept > 0 => {
            for (key, values) in ape.tags {
                tags.entry(key).or_default().extend(values);
            }
            *has_picture |= ape.has_picture;
        }
        _ => {
            if let Some(buf) = id3v1 {
                apply_raw_id3v1(&buf, tags);
            }
        }
    }
    audio_end
}

/// An APEv2 tag's items as TagLib keeps them ([`stream_ape_items`]): how many (none: TagLib's tag is empty), their
/// properties, and whether a picture item is there.
#[derive(Debug, Default)]
pub struct TrailingApe {
    pub kept: u32,
    pub tags: RawTags,
    pub has_picture: bool,
}

/// The APEv2 tag that ends a file, or ends it before its ID3v1 tag (`id3v1`: one is there, [`read_trailing_id3v1`]),
/// where TagLib's MPEG, APE, WavPack and Musepack readers look for it; and where the trailing tags begin. Read with
/// [`stream_ape_items`]: `lofty`'s `ApeTag` drops every empty item, which TagLib keeps (an empty `COVER ART (FRONT)`
/// is a picture; an empty item replaces an earlier one of its key).
pub fn read_trailing_ape<R: Read + Seek>(reader: &mut R, file_len: u64, id3v1: bool) -> (Option<TrailingApe>, u64) {
    read_trailing_ape_with(reader, file_len, id3v1, None)
}

/// The binary picture items of an APEv2 tag, by upper-cased key, for who asks for them. None: one over the limit.
type ApePictures = BTreeMap<String, Option<Vec<u8>>>;

fn read_trailing_ape_with<R: Read + Seek>(reader: &mut R, file_len: u64, id3v1: bool, pictures: Option<&mut ApePictures>) -> (Option<TrailingApe>, u64) {
    let mut audio_end = if id3v1 { file_len - 128 } else { file_len };
    let mut footer = [0u8; 32];
    if audio_end < 32 || reader.seek(SeekFrom::Start(audio_end - 32)).is_err() || reader.read_exact(&mut footer).is_err() || &footer[0..8] != b"APETAGEX" {
        return (None, audio_end);
    }
    let tag_size = u64::from(u32::from_le_bytes([footer[12], footer[13], footer[14], footer[15]]));
    let item_count = u32::from_le_bytes([footer[16], footer[17], footer[18], footer[19]]);
    let flags = u32::from_le_bytes([footer[20], footer[21], footer[22], footer[23]]);
    let has_header = (flags & (1 << 31)) != 0;
    if tag_size < 32 || tag_size > audio_end || item_count as usize > MAX_CHUNKS {
        return (None, audio_end);
    }
    let items_start = audio_end - tag_size;
    let total_ape_len = tag_size + if has_header { 32 } else { 0 };
    audio_end = if total_ape_len <= audio_end { audio_end - total_ape_len } else { items_start };
    let mut ape = TrailingApe::default();
    if reader.seek(SeekFrom::Start(items_start)).is_ok() {
        ape.kept = stream_ape_items(reader, items_start, tag_size - 32, item_count, &mut ape.tags, &mut ape.has_picture, pictures);
    }
    (Some(ape), audio_end)
}

/// The items of an APEv2 tag (`len` bytes from `start`), read one by one as TagLib's `APE::Tag::parse` keeps them:
/// under the upper-cased key, the last of a key winning. A binary item is never read: whether it is a picture is all
/// that counts (TagLib reads it whole, Go stores only that it is there, `has_cover_art`). Text values are read while
/// they fit within `MAX_TAG_ALLOCATION` together (the limit, decision 6e). An item whose key TagLib refuses
/// (`isKeyValid`: 2 to 255 printable ASCII characters, not `ID3`, `TAG`, `OGGS` or `MP+`) is skipped and does not
/// count. `pictures`: takes the picture items' bytes. Then [`apply_ape_items`]. How many items TagLib keeps (none: its tag is empty, its ID3v1 fallback applies).
fn stream_ape_items<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    len: u64,
    item_count: u32,
    tags: &mut RawTags,
    has_picture: &mut bool,
    mut pictures: Option<&mut ApePictures>,
) -> u32 {
    let end = start.saturating_add(len);
    let mut pos = start;
    let mut held = 0usize;
    let mut items: BTreeMap<String, ApeValue> = BTreeMap::new();
    'items: for _ in 0..item_count {
        if pos + 9 > end {
            break;
        }
        let mut head = [0u8; 8];
        if reader.read_exact(&mut head).is_err() {
            break;
        }
        let val_size = u64::from(u32::from_le_bytes([head[0], head[1], head[2], head[3]]));
        let flags = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        pos += 8;
        // the key, up to its NUL
        let mut key = Vec::new();
        loop {
            let mut b = [0u8; 1];
            if pos >= end || reader.read_exact(&mut b).is_err() {
                break 'items;
            }
            pos += 1;
            if b[0] == 0 {
                break;
            }
            if key.len() < 256 {
                key.push(b[0]);
            }
        }
        if pos.saturating_add(val_size) > end {
            break;
        }
        let item_type = (flags >> 1) & 3;
        let value = if !ape_key_valid(&key) {
            None
        } else if item_type == 0 && held.saturating_add(val_size as usize) <= MAX_TAG_ALLOCATION {
            let mut val = vec![0u8; val_size as usize];
            if reader.read_exact(&mut val).is_err() {
                break;
            }
            held += val.len();
            Some(ApeValue::Text(val))
        } else if let (1, true, Some(pictures)) = (item_type, ape_picture_key(&String::from_utf8_lossy(&key)), pictures.as_deref_mut()) {
            let mut val = None;
            if val_size as usize <= MAX_TAG_ALLOCATION {
                let bytes = val.insert(vec![0u8; val_size as usize]);
                if reader.read_exact(bytes).is_err() {
                    break;
                }
            } else if reader.seek(SeekFrom::Current(val_size as i64)).is_err() {
                break;
            }
            pictures.insert(String::from_utf8_lossy(&key).to_ascii_uppercase(), val);
            Some(ApeValue::Binary)
        } else {
            if reader.seek(SeekFrom::Current(val_size as i64)).is_err() {
                break;
            }
            Some(if item_type == 1 { ApeValue::Binary } else { ApeValue::Other })
        };
        if let Some(value) = value {
            // the key is printable ASCII (`ape_key_valid`)
            let key = String::from_utf8_lossy(&key).to_ascii_uppercase();
            if let (Some(pictures), false) = (pictures.as_deref_mut(), matches!(value, ApeValue::Binary)) {
                pictures.remove(&key); // the last of a key wins, whatever its kind
            }
            items.insert(key, value);
        }
        pos += val_size;
    }
    let kept = items.len() as u32;
    apply_ape_items(items, tags, has_picture);
    kept
}

/// An APE item as [`stream_ape_items`] keeps it: a text item's value, a binary item (never read), or another kind
/// (a locator, type 3, or a text value over the limit).
enum ApeValue {
    Text(Vec<u8>),
    Binary,
    Other,
}

/// Whether an APE item key is one of TagLib's picture items (`APE::Tag::complexProperties("PICTURE")` looks up
/// exactly `COVER ART (FRONT)` and `COVER ART (BACK)` in its upper-cased keys; a binary one counts even empty).
pub fn ape_picture_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("COVER ART (FRONT)") || key.eq_ignore_ascii_case("COVER ART (BACK)")
}

/// The kept items as TagLib's `APE::Tag::properties` has them, in its key order: text items only (a locator is not
/// one), split at NULs; and whether a picture item is there.
fn apply_ape_items(items: BTreeMap<String, ApeValue>, tags: &mut RawTags, has_picture: &mut bool) {
    for (key, value) in items {
        match value {
            ApeValue::Text(bytes) => {
                let key_lower = key.to_ascii_lowercase();
                for part in String::from_utf8_lossy(&bytes).split('\0') {
                    if !part.is_empty() {
                        emit_ape_key_value(&key_lower, part, tags);
                    }
                }
            }
            ApeValue::Binary if ape_picture_key(&key) => *has_picture = true,
            ApeValue::Binary | ApeValue::Other => {}
        }
    }
}

/// TagLib's `APE::Item::isKeyValid` with the tag's length check: 2 to 255 characters, each printable ASCII (space to
/// `~`), and none of `ID3`, `TAG`, `OGGS`, `MP+` (any case).
fn ape_key_valid(key: &[u8]) -> bool {
    (2..=255).contains(&key.len())
        && key.iter().all(|b| (0x20..=0x7e).contains(b))
        && !["ID3", "TAG", "OGGS", "MP+"].iter().any(|k| key.eq_ignore_ascii_case(k.as_bytes()))
}

/// Maps APEv2 keys to match TagLib's PropertyMap conventions (shared by `lofty_reader` and `parse_ape_items`).
pub fn emit_ape_key_value(key_lower: &str, value: &str, tags: &mut RawTags) {
    if value.is_empty() {
        return;
    }
    match key_lower {
        "track" => push_tag(tags, "tracknumber", value.to_string()),
        "disc" => push_tag(tags, "discnumber", value.to_string()),
        "year" => push_tag(tags, "date", value.to_string()),
        "album artist" => push_tag(tags, "albumartist", value.to_string()),
        "mixartist" => push_tag(tags, "remixer", value.to_string()),
        _ => push_tag(tags, key_lower, value.to_string()),
    }
}

/// TagLib's `String::stripWhiteSpace`: tab, newline, form feed, carriage return and space only.
fn taglib_strip(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, '\t' | '\n' | '\u{c}' | '\r' | ' '))
}

/// TagLib's `String(ByteVector, Latin1)`: Latin-1, cut at the first NUL.
fn latin1_to_nul(bytes: &[u8]) -> String {
    bytes.iter().take_while(|&&b| b != 0).map(|&b| char::from(b)).collect()
}

/// TagLib 2's `String::toInt()` without `ok`: `wcstol(s, 10)` (wasi-libc: musl's white space, an optional sign,
/// the digits up to the first other character; 0 when there are none), as an `int`.
fn taglib_int_prefix(s: &str) -> i32 {
    let t = s.trim_start_matches(|c: char| TAGLIB_SPACES.contains(&c));
    let (negative, digits) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let n = digits.bytes().take_while(u8::is_ascii_digit).fold(0i64, |acc, d| (acc * 10 + i64::from(d - b'0')).min(i64::from(i32::MAX)));
    (if negative { -n } else { n }) as i32
}

/// The properties of an ID3v1 tag (128 bytes from `TAG`) as TagLib 2 (deadc29) has them, under the keys the raw
/// tags use; `None` for a tag TagLib finds empty (`Tag::isEmpty`: all of these empty or 0), which hides nothing.
/// - `ID3v1::Tag::parse`: title, artist, album and year are Latin-1 cut at the first NUL, then stripped
///   (`StringHandler::parse`); the year is `toInt()` (`0000` none, `0099` 99, `199x` 199), written back by
///   `String::number(int)` (`-5` stays `-5`).
///   ID3v1.1 (byte 125 zero, byte 126 not): a 28-byte stripped comment and the track; else the 30 bytes, cut at
///   the first NUL but not stripped.
/// - `Tag::properties`: each non-empty one; the genre by name (none past the table), date and track when not 0.
pub fn taglib_id3v1(buf: &[u8; 128]) -> Option<Vec<(&'static str, String)>> {
    let field = |b: &[u8]| taglib_strip(&latin1_to_nul(b)).to_string();
    let year = taglib_int_prefix(&field(&buf[93..97]));
    let (comment, track) = if buf[125] == 0 && buf[126] != 0 { (field(&buf[97..125]), buf[126]) } else { (latin1_to_nul(&buf[97..127]), 0) };
    let props = [
        ("title", field(&buf[3..33])),
        ("artist", field(&buf[33..63])),
        ("album", field(&buf[63..93])),
        ("comment", comment),
        ("genre", taglib_genre(i32::from(buf[127])).to_string()),
        ("date", if year == 0 { String::new() } else { year.to_string() }),
        ("tracknumber", if track == 0 { String::new() } else { track.to_string() }),
    ];
    let out: Vec<(&'static str, String)> = props.into_iter().filter(|(_, v)| !v.is_empty()).collect();
    (!out.is_empty()).then_some(out)
}

/// An ID3v1 tag's properties ([`taglib_id3v1`]) under keys nothing else set (see `read_trailing_ape_and_id3v1`).
fn apply_raw_id3v1(buf: &[u8; 128], tags: &mut RawTags) {
    for (key, value) in taglib_id3v1(buf).unwrap_or_default() {
        let aliases: &[&str] = match key {
            "title" => &["title", "tit2"],
            "artist" => &["artist", "tpe1"],
            "album" => &["album", "talb"],
            "date" => &["date", "tdrc", "year", "releasedate"],
            "tracknumber" => &["tracknumber", "trck", "track"],
            "comment" => &["comment", "comm:description"],
            _ => &["genre", "tcon"],
        };
        if aliases.iter().all(|k| !tags.contains_key(*k)) {
            push_tag(tags, key, value);
        }
    }
}

/// The last 128 bytes of a file when they are an ID3v1 tag, found as TagLib's `Utils::findID3v1` finds one (every
/// format): from 131 bytes on, `TAG` 128 bytes before the end, unless the 8 bytes from 131 before it are `APETAGEX`
/// (an APE footer ending the file); a file of 128 to 130 bytes, `TAG` at its start.
pub fn read_trailing_id3v1<R: Read + Seek>(reader: &mut R, file_len: u64) -> Option<[u8; 128]> {
    let back = file_len.min(131);
    if back < 128 {
        return None;
    }
    let mut buf = vec![0u8; back as usize];
    reader.seek(SeekFrom::Start(file_len - back)).ok()?;
    reader.read_exact(&mut buf).ok()?;
    let skip = (back - 128) as usize;
    if &buf[skip..skip + 3] != b"TAG" || (back == 131 && &buf[..8] == b"APETAGEX") {
        return None;
    }
    let mut tag = [0u8; 128];
    tag.copy_from_slice(&buf[skip..]);
    Some(tag)
}

/// TagLib's ID3v1 genre names (`id3v1genres.cpp`, index 0..=191), as the frozen Go's go-taglib bundles them.
pub fn id3v1_genre(code: u8) -> Option<&'static str> {
    ID3V1_GENRES.get(usize::from(code)).copied()
}

/// TagLib's `ID3v1::genre(int)`: the name, or an empty string outside the table.
pub fn taglib_genre(index: i32) -> &'static str {
    usize::try_from(index).ok().and_then(|i| ID3V1_GENRES.get(i)).copied().unwrap_or("")
}

/// musl's `iswspace`, which its `wcstol` skips (go-taglib's TagLib runs on wasi-libc).
const TAGLIB_SPACES: [char; 21] = [
    ' ', '\t', '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2008}',
    '\u{2009}', '\u{200a}', '\u{2028}', '\u{2029}', '\u{205f}', '\u{3000}',
];

/// TagLib 2's `String::toInt(&ok)` (`tstring.cpp`): `wcstol(s, 10)` must take the whole string (leading white
/// space and a sign allowed, nothing after the digits) without overflow, and the value must lie strictly between
/// `INT_MIN` and `INT_MAX`. The white space is musl's `iswspace` (go-taglib's TagLib runs on wasi-libc).
pub fn taglib_to_int(s: &str) -> Option<i32> {
    let t = s.trim_start_matches(|c: char| TAGLIB_SPACES.contains(&c));
    let (negative, digits) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut n: i64 = 0;
    for d in digits.bytes() {
        n = n * 10 + i64::from(d - b'0');
        if n > i64::from(i32::MAX) {
            return None;
        }
    }
    let n = if negative { -n } else { n };
    i32::try_from(n).ok().filter(|&n| n > i32::MIN && n < i32::MAX)
}

/// The genres of one ID3v2 `TCON` field as the frozen Go gets them from TagLib (deadc29):
/// - `FrameFactory::updateGenre` (`id3v2framefactory.cpp`, every ID3v2 version) takes each leading `(code)`: it
///   keeps `code` when it is a number in 0..=255 whose name is not the rest of the field, or `RX`/`CR`; then the
///   rest of the field, when not empty. So `(17)Rock` is `Rock`, `(255)` is nothing, `(17)(255)Rock` is `17`,
///   `255`, `Rock`, and `((Foo)` is nothing.
/// - `TextIdentificationFrame::asProperties` turns a field that is a whole number ([`taglib_to_int`]) into its
///   ID3v1 name ([`taglib_genre`]), empty outside the table. `RX` and `CR` stay as they are; nothing is trimmed.
///
/// Empty names are left out here: Go drops them (`filterDuplicatedOrEmptyValues`).
pub fn expand_id3_genre(field: &str) -> Vec<String> {
    let mut fields: Vec<&str> = Vec::new();
    let mut s = field;
    while s.starts_with('(') {
        let Some(end) = s[1..].find(')').map(|i| i + 1) else { break };
        let code = &s[1..end];
        s = &s[end + 1..];
        let number = taglib_to_int(code).filter(|n| (0..=255).contains(n));
        if number.is_some_and(|n| taglib_genre(n) != s) || code == "RX" || code == "CR" {
            fields.push(code);
        }
    }
    if !s.is_empty() {
        fields.push(s);
    }
    fields.into_iter().map(|f| taglib_to_int(f).map_or_else(|| f.to_string(), |n| taglib_genre(n).to_string())).filter(|g| !g.is_empty()).collect()
}

const ID3V1_GENRES: [&str; 192] = [
    "Blues",
    "Classic Rock",
    "Country",
    "Dance",
    "Disco",
    "Funk",
    "Grunge",
    "Hip-Hop",
    "Jazz",
    "Metal",
    "New Age",
    "Oldies",
    "Other",
    "Pop",
    "R&B",
    "Rap",
    "Reggae",
    "Rock",
    "Techno",
    "Industrial",
    "Alternative",
    "Ska",
    "Death Metal",
    "Pranks",
    "Soundtrack",
    "Euro-Techno",
    "Ambient",
    "Trip-Hop",
    "Vocal",
    "Jazz-Funk",
    "Fusion",
    "Trance",
    "Classical",
    "Instrumental",
    "Acid",
    "House",
    "Game",
    "Sound Clip",
    "Gospel",
    "Noise",
    "Alternative Rock",
    "Bass",
    "Soul",
    "Punk",
    "Space",
    "Meditative",
    "Instrumental Pop",
    "Instrumental Rock",
    "Ethnic",
    "Gothic",
    "Darkwave",
    "Techno-Industrial",
    "Electronic",
    "Pop-Folk",
    "Eurodance",
    "Dream",
    "Southern Rock",
    "Comedy",
    "Cult",
    "Gangsta",
    "Top 40",
    "Christian Rap",
    "Pop/Funk",
    "Jungle",
    "Native American",
    "Cabaret",
    "New Wave",
    "Psychedelic",
    "Rave",
    "Showtunes",
    "Trailer",
    "Lo-Fi",
    "Tribal",
    "Acid Punk",
    "Acid Jazz",
    "Polka",
    "Retro",
    "Musical",
    "Rock & Roll",
    "Hard Rock",
    "Folk",
    "Folk Rock",
    "National Folk",
    "Swing",
    "Fast Fusion",
    "Bebop",
    "Latin",
    "Revival",
    "Celtic",
    "Bluegrass",
    "Avant-garde",
    "Gothic Rock",
    "Progressive Rock",
    "Psychedelic Rock",
    "Symphonic Rock",
    "Slow Rock",
    "Big Band",
    "Chorus",
    "Easy Listening",
    "Acoustic",
    "Humour",
    "Speech",
    "Chanson",
    "Opera",
    "Chamber Music",
    "Sonata",
    "Symphony",
    "Booty Bass",
    "Primus",
    "Porn Groove",
    "Satire",
    "Slow Jam",
    "Club",
    "Tango",
    "Samba",
    "Folklore",
    "Ballad",
    "Power Ballad",
    "Rhythmic Soul",
    "Freestyle",
    "Duet",
    "Punk Rock",
    "Drum Solo",
    "A Cappella",
    "Euro-House",
    "Dancehall",
    "Goa",
    "Drum & Bass",
    "Club-House",
    "Hardcore Techno",
    "Terror",
    "Indie",
    "Britpop",
    "Worldbeat",
    "Polsk Punk",
    "Beat",
    "Christian Gangsta Rap",
    "Heavy Metal",
    "Black Metal",
    "Crossover",
    "Contemporary Christian",
    "Christian Rock",
    "Merengue",
    "Salsa",
    "Thrash Metal",
    "Anime",
    "Jpop",
    "Synthpop",
    "Abstract",
    "Art Rock",
    "Baroque",
    "Bhangra",
    "Big Beat",
    "Breakbeat",
    "Chillout",
    "Downtempo",
    "Dub",
    "EBM",
    "Eclectic",
    "Electro",
    "Electroclash",
    "Emo",
    "Experimental",
    "Garage",
    "Global",
    "IDM",
    "Illbient",
    "Industro-Goth",
    "Jam Band",
    "Krautrock",
    "Leftfield",
    "Lounge",
    "Math Rock",
    "New Romantic",
    "Nu-Breakz",
    "Post-Punk",
    "Post-Rock",
    "Psytrance",
    "Shoegaze",
    "Space Rock",
    "Trop Rock",
    "World Music",
    "Neoclassical",
    "Audiobook",
    "Audio Theatre",
    "Neue Deutsche Welle",
    "Podcast",
    "Indie Rock",
    "G-Funk",
    "Dubstep",
    "Garage Rock",
    "Psybient",
];
