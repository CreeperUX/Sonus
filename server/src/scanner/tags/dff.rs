//! Pure-Rust DSDIFF (`.dff`) reader, read as the frozen Go reads it: TagLib 2's `DSDIFF::File::read`
//! (`taglib/dsdiff/dsdifffile.cpp` at deadc29, the TagLib that go-taglib bundles).
//!
//! - The root chunks are walked from byte 16 to the end of the file, not of the `FRM8` size. A chunk ID with a byte
//!   outside 32..=126, or a chunk whose size does not fit in the rest of the file, makes the file invalid:
//!   go-taglib opens nothing and Go does not import it, so this reader refuses it. After an odd chunk end, the next
//!   byte is padding only when it is 0.
//! - The children of `PROP` (after its 4-byte type, which is not checked), `DIIN` and `DST ` (up to its `FRTE`) are
//!   walked the same way within their chunk, and a bad one makes the file invalid too. So does a file without
//!   `PROP`. The children of every `PROP` (and of every `DIIN`) count. They are handled as they are found, never
//!   collected: one budget of chunks covers the whole file. The FRM8 header is not checked, as TagLib does not.
//! - The ID3v2 tag is the last root `ID3 `/`id3 ` chunk; only without one, the first `ID3 `/`id3 ` child of `PROP`
//!   (TagLib calls a later one a duplicate). It is read at the chunk's start by its own header's size.
//! - `DIIN`: `DITI` (title) and `DIAR` (artist) are a 4-byte length, at most the chunk's size, then that many bytes,
//!   Latin-1 up to the first NUL, untrimmed; the last of each wins.
//! - The tags (`TagUnion::properties`, ID3v2 first) are the ID3v2 tag's when it has any frame
//!   (`ID3v2::Tag::isEmpty`), else the `DIIN` title and artist when one is not empty (`Tag::isEmpty`). Never both:
//!   a root ID3 chunk holding only a picture and empty frames hides the text frames of the one in `PROP` and the
//!   `DIIN` chunk (the cause of the 45 DFF files of the 7b NAS run).
//! - Audio: `FS  ` and `CHNL` of `PROP`, the last of each; the last `DSD ` chunk, or the `FRTE` of a `DST ` chunk;
//!   length and bit rate as `DSDIFF::Properties` computes them (none for a sample rate of 0, or of 2^31 and more,
//!   which its `int` makes negative), each at least 0 as go-taglib reports them.

use std::io::{Read, Seek, SeekFrom};

use super::{AudioProperties, ExtractedInfo, MAX_TAG_ALLOCATION, RawTags, push_tag, read_id3v2_capped, round_10ms};

/// A chunk: its ID, where its data starts and its size.
struct Chunk {
    id: [u8; 4],
    offset: u64,
    size: u64,
}

/// TagLib's `isValidChunkID`: four bytes, each 32..=126.
fn valid_id(id: &[u8; 4]) -> bool {
    id.iter().all(|c| (32..=126).contains(c))
}

/// Up to `n` (at most 8) bytes at `offset` as a big-endian number of the bytes there are, as TagLib's
/// `readBlock(n).toUInt(...)` reads them at the end of the file.
fn read_be<R: Read + Seek>(reader: &mut R, offset: u64, n: usize) -> Result<u64, String> {
    reader.seek(SeekFrom::Start(offset)).map_err(|e| format!("dff: {e}"))?;
    let mut buf = [0u8; 8];
    let mut got = 0;
    while got < n {
        match reader.read(&mut buf[got..n]) {
            Ok(0) => break,
            Ok(k) => got += k,
            Err(e) => return Err(format!("dff: {e}")),
        }
    }
    Ok(buf[..got].iter().fold(0u64, |acc, &b| (acc << 8) | u64::from(b)))
}

/// Most chunks walked in one file, every list together. TagLib has no limit; a `DST ` chunk holds a `DSTF` chunk per
/// frame (about 22,500 in five minutes), so this is generous, and a file over it is refused rather than walked on.
const MAX_DFF_CHUNKS: usize = 1 << 20;

/// What a walk's handler gets: the reader, the file's chunk budget, and the chunk; it returns true to stop there.
type OnChunk<'a, R> = &'a mut dyn FnMut(&mut R, &mut usize, Chunk) -> Result<bool, String>;

/// TagLib's chunk walk: chunks from `pos` while a 12-byte header fits before `end` (`chunkFits`), each handed to `on`
/// as it is found (nothing is collected), which stops the walk by returning true, as TagLib stops at `FRTE`. An
/// invalid ID or a size past `end` is an error (TagLib's `setValid(false)`), and so is going past the file's `budget`.
fn walk<R: Read + Seek>(reader: &mut R, mut pos: u64, end: u64, budget: &mut usize, on: OnChunk<'_, R>) -> Result<(), String> {
    while pos <= end && end - pos >= 12 {
        if *budget == 0 {
            return Err(format!("dff: more than {MAX_DFF_CHUNKS} chunks"));
        }
        *budget -= 1;
        go_to(reader, pos)?;
        let mut head = [0u8; 12];
        reader.read_exact(&mut head).map_err(|e| format!("dff chunk header: {e}"))?;
        let id = [head[0], head[1], head[2], head[3]];
        let size = u64::from_be_bytes([head[4], head[5], head[6], head[7], head[8], head[9], head[10], head[11]]);
        let offset = pos + 12;
        if !valid_id(&id) {
            return Err(format!("dff: the chunk at byte {pos} has an invalid ID {id:?} (TagLib reads no file)"));
        }
        if size > end - offset {
            return Err(format!("dff: the chunk {} at byte {pos} is larger than what holds it (TagLib reads no file)", String::from_utf8_lossy(&id)));
        }
        if on(reader, budget, Chunk { id, offset, size })? {
            break;
        }
        pos = offset + size;
        if pos & 1 == 1 {
            // TagLib reads one byte: padding only when it is there and 0.
            let mut b = [0u8; 1];
            if go_to(reader, pos).is_ok() && matches!(reader.read(&mut b), Ok(1)) && b[0] == 0 {
                pos += 1;
            }
        }
    }
    Ok(())
}

/// Moves the reader to `pos` by `Seek::seek_relative` from where it is: a `BufReader` keeps its buffer for a near
/// position (chunk headers one after another), where `SeekFrom::Start` would drop and refill it every time.
fn go_to<R: Read + Seek>(reader: &mut R, pos: u64) -> Result<(), String> {
    let here = reader.stream_position().map_err(|e| format!("dff: {e}"))?;
    if here != pos {
        let delta = i64::try_from(pos).ok().zip(i64::try_from(here).ok()).map(|(p, h)| p - h).ok_or("dff: an offset past i64")?;
        reader.seek_relative(delta).map_err(|e| format!("dff: {e}"))?;
    }
    Ok(())
}

/// A `DITI`/`DIAR` string: `len` bytes at `offset` (fewer at the end of the file), Latin-1 up to the first NUL.
fn read_latin1<R: Read + Seek>(reader: &mut R, offset: u64, len: u64) -> Result<String, String> {
    if len > MAX_TAG_ALLOCATION as u64 {
        return Err(format!("dff: a DIIN string of {len} bytes is over the {MAX_TAG_ALLOCATION}-byte cap"));
    }
    reader.seek(SeekFrom::Start(offset)).map_err(|e| format!("dff: {e}"))?;
    let mut buf = Vec::new();
    reader.take(len).read_to_end(&mut buf).map_err(|e| format!("dff DIIN: {e}"))?;
    Ok(buf.iter().take_while(|&&b| b != 0).map(|&b| char::from(b)).collect())
}

/// What the walk finds (`DSDIFF::File::read`).
#[derive(Default)]
struct Found {
    length_samples: u64,
    audio_bytes: u64,
    dst_frames: u64,
    dst_rate: u64,
    has_prop: bool,
    sample_rate: u32,
    channels: u16,
    root_id3: Option<u64>,
    prop_id3: Option<u64>,
    title: String,
    artist: String,
}

/// A `PROP` child: the first ID3 chunk, the last `FS  ` and `CHNL`.
fn prop_child<R: Read + Seek>(f: &mut Found, reader: &mut R, k: &Chunk) -> Result<(), String> {
    match &k.id {
        b"ID3 " | b"id3 " if f.prop_id3.is_none() => f.prop_id3 = Some(k.offset),
        b"FS  " => f.sample_rate = read_be(reader, k.offset, 4)? as u32,
        b"CHNL" => f.channels = read_be(reader, k.offset, 2)? as u16,
        _ => {}
    }
    Ok(())
}

/// A `DIIN` child: the last `DITI` and `DIAR`, when the length fits the chunk's size.
fn diin_child<R: Read + Seek>(f: &mut Found, reader: &mut R, k: &Chunk) -> Result<(), String> {
    let is_title = match &k.id {
        b"DITI" => true,
        b"DIAR" => false,
        _ => return Ok(()),
    };
    let len = read_be(reader, k.offset, 4)?;
    if len <= k.size {
        let text = read_latin1(reader, k.offset + 4, len)?;
        if is_title {
            f.title = text;
        } else {
            f.artist = text;
        }
    }
    Ok(())
}

/// Where the ID3v2 tag is that counts; None: there is none.
pub fn id3_offset<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<Option<u64>, String> {
    // a PROP one only without a root one (TagLib calls it a duplicate then)
    find(reader, file_len).map(|f| f.root_id3.or(f.prop_id3))
}

fn find<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<Found, String> {
    // TagLib reads the 16-byte FRM8 header without checking it (the file is opened by its extension) and walks the
    // chunks from byte 16.
    let mut f = Found::default();
    let mut budget = MAX_DFF_CHUNKS;
    walk(reader, 16, file_len, &mut budget, &mut |reader, budget, c| {
        match &c.id {
            b"DSD " => {
                f.length_samples = c.size.wrapping_mul(8);
                f.audio_bytes = c.size;
            }
            b"DST " => {
                f.audio_bytes = c.size;
                let (mut frames, mut rate) = (None, 0);
                walk(reader, c.offset, c.offset + c.size, budget, &mut |reader, _, k| {
                    if &k.id != b"FRTE" {
                        return Ok(false);
                    }
                    frames = Some(read_be(reader, k.offset, 4)?);
                    rate = read_be(reader, k.offset + 4, 2)?;
                    Ok(true)
                })?;
                if let Some(frames) = frames {
                    f.dst_frames = frames;
                    f.dst_rate = rate;
                }
            }
            b"PROP" => {
                f.has_prop = true;
                walk(reader, c.offset + 4, c.offset + c.size, budget, &mut |reader, _, k| prop_child(&mut f, reader, &k).map(|()| false))?;
            }
            b"DIIN" => walk(reader, c.offset, c.offset + c.size, budget, &mut |reader, _, k| diin_child(&mut f, reader, &k).map(|()| false))?,
            b"ID3 " | b"id3 " => f.root_id3 = Some(c.offset),
            _ => {}
        }
        Ok(false)
    })?;
    if !f.has_prop {
        return Err("dff: no PROP chunk (TagLib reads no file)".into());
    }
    Ok(f)
}

pub fn parse<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    let f = find(reader, file_len)?;

    let mut tags = RawTags::new();
    let mut has_picture = false;
    let mut warnings = Vec::new();
    // a PROP one only without a root one (TagLib calls it a duplicate then)
    let id3_not_empty = match f.root_id3.or(f.prop_id3) {
        Some(offset) => read_id3v2_capped(reader, offset, file_len, &mut tags, &mut has_picture, &mut warnings),
        None => false,
    };
    if !id3_not_empty {
        tags.clear();
        has_picture = false;
        push_tag(&mut tags, "title", f.title);
        push_tag(&mut tags, "artist", f.artist);
    }

    // `DSDIFF::File::read` (the sample rate unsigned) and `DSDIFF::Properties` (an `int` sample rate: from 2^31 on
    // negative, so no length); go-taglib's `read_file_properties` reports each at least 0.
    let mut length_samples = f.length_samples;
    if length_samples == 0 {
        length_samples = f.dst_frames.wrapping_mul(u64::from(f.sample_rate)).checked_div(f.dst_rate).unwrap_or(0);
    } else if f.channels > 0 {
        length_samples /= u64::from(f.channels);
    }
    let bit_rate = f.audio_bytes.wrapping_mul(8).wrapping_mul(u64::from(f.sample_rate)).checked_div(length_samples).map_or(0, |b| ((b / 1000) as i32).max(0));
    let sample_rate = f.sample_rate as i32;
    let mut duration_ms: u64 = 0;
    if sample_rate > 0 && length_samples > 0 {
        let ms = length_samples as f64 * 1000.0 / f64::from(sample_rate) + 0.5;
        if ms < f64::from(i32::MAX) {
            duration_ms = ms as u64;
        }
    }

    Ok(ExtractedInfo {
        tags,
        audio_properties: AudioProperties {
            duration_ms: round_10ms(duration_ms),
            bit_rate,
            bit_depth: 1,
            sample_rate: sample_rate.max(0),
            channels: i32::from(f.channels),
            codec: String::new(),
        },
        has_picture,
        warnings,
    })
}
