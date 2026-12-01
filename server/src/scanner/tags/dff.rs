//! Pure-Rust DSDIFF (`.dff`) reader, read as the frozen Go reads it: TagLib 2's `DSDIFF::File::read`
//! (`taglib/dsdiff/dsdifffile.cpp` at deadc29, the TagLib that go-taglib bundles).
//!
//! - The root chunks are walked from byte 16 to the end of the file, not of the `FRM8` size. A chunk ID with a byte
//!   outside 32..=126, or a chunk whose size does not fit in the rest of the file, makes the file invalid:
//!   go-taglib opens nothing and Go does not import it, so this reader refuses it. After an odd chunk end, the next
//!   byte is padding only when it is 0.
//! - The children of `PROP` (after its 4-byte type, which is not checked), `DIIN` and `DST ` (up to its `FRTE`) are
//!   walked the same way within their chunk, and a bad one makes the file invalid too. So does a file without
//!   `PROP`. The children of every `PROP` (and of every `DIIN`) count.
//! - The ID3v2 tag is the last root `ID3 `/`id3 ` chunk; only without one, the first `ID3 `/`id3 ` child of `PROP`
//!   (TagLib calls a later one a duplicate). It is read at the chunk's start by its own header's size.
//! - `DIIN`: `DITI` (title) and `DIAR` (artist) are a 4-byte length, at most the chunk's size, then that many bytes,
//!   Latin-1 up to the first NUL, untrimmed; the last of each wins.
//! - The tags (`TagUnion::properties`, ID3v2 first) are the ID3v2 tag's when it has any frame
//!   (`ID3v2::Tag::isEmpty`), else the `DIIN` title and artist when one is not empty (`Tag::isEmpty`). Never both:
//!   a root ID3 chunk holding only a picture and empty frames hides the text frames of the one in `PROP` and the
//!   `DIIN` chunk (the cause of the 45 DFF files of the 7b NAS run).
//! - Audio: `FS  ` and `CHNL` of `PROP`, the last of each; the last `DSD ` chunk, or the `FRTE` of a `DST ` chunk;
//!   length and bit rate as `DSDIFF::Properties` computes them (none for a sample rate of 0).

use std::io::{Read, Seek, SeekFrom};

use super::{AudioProperties, ExtractedInfo, MAX_CHUNKS, MAX_TAG_ALLOCATION, RawTags, push_tag, read_id3v2_capped, round_10ms};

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

/// TagLib's chunk walk: chunks from `pos` while a 12-byte header fits before `end` (`chunkFits`). An invalid ID
/// or a size past `end` is an error (TagLib's `setValid(false)`). `stop` ends the walk after that chunk, as
/// TagLib stops at `FRTE`.
fn walk<R: Read + Seek>(reader: &mut R, mut pos: u64, end: u64, stop: Option<&[u8; 4]>) -> Result<Vec<Chunk>, String> {
    let mut chunks = Vec::new();
    while pos <= end && end - pos >= 12 {
        if chunks.len() >= MAX_CHUNKS {
            return Err(format!("dff: more than {MAX_CHUNKS} chunks in one list"));
        }
        reader.seek(SeekFrom::Start(pos)).map_err(|e| format!("dff: {e}"))?;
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
        chunks.push(Chunk { id, offset, size });
        if stop == Some(&id) {
            break;
        }
        pos = offset + size;
        if pos & 1 == 1 {
            // TagLib reads one byte: padding only when it is there and 0.
            let mut b = [0u8; 1];
            if reader.seek(SeekFrom::Start(pos)).is_ok() && matches!(reader.read(&mut b), Ok(1)) && b[0] == 0 {
                pos += 1;
            }
        }
    }
    Ok(chunks)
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

pub fn parse<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    if file_len < 16 {
        return Err("dff: file too short".into());
    }
    let mut head = [0u8; 16];
    reader.read_exact(&mut head).map_err(|e| format!("dff header: {e}"))?;
    if &head[0..4] != b"FRM8" {
        return Err("dff: missing FRM8 header".into());
    }
    if &head[12..16] != b"DSD " {
        return Err("dff: form type is not DSD ".into());
    }

    let mut length_samples: u64 = 0;
    let mut audio_bytes: u64 = 0;
    let mut dst_frames: u64 = 0;
    let mut dst_rate: u64 = 0;
    let mut has_prop = false;
    let mut prop_children = Vec::new();
    let mut diin_children = Vec::new();
    let mut root_id3: Option<u64> = None;
    for c in walk(reader, 16, file_len, None)? {
        match &c.id {
            b"DSD " => {
                length_samples = c.size.wrapping_mul(8);
                audio_bytes = c.size;
            }
            b"DST " => {
                audio_bytes = c.size;
                if let Some(frte) = walk(reader, c.offset, c.offset + c.size, Some(b"FRTE"))?.pop().filter(|k| &k.id == b"FRTE") {
                    dst_frames = read_be(reader, frte.offset, 4)?;
                    dst_rate = read_be(reader, frte.offset + 4, 2)?;
                }
            }
            b"PROP" => {
                has_prop = true;
                prop_children.extend(walk(reader, c.offset + 4, c.offset + c.size, None)?);
            }
            b"DIIN" => diin_children.extend(walk(reader, c.offset, c.offset + c.size, None)?),
            b"ID3 " | b"id3 " => root_id3 = Some(c.offset),
            _ => {}
        }
    }
    if !has_prop {
        return Err("dff: no PROP chunk (TagLib reads no file)".into());
    }

    let mut sample_rate: u32 = 0;
    let mut channels: u16 = 0;
    let mut prop_id3: Option<u64> = None;
    for k in &prop_children {
        match &k.id {
            b"ID3 " | b"id3 " if root_id3.is_none() && prop_id3.is_none() => prop_id3 = Some(k.offset),
            b"FS  " => sample_rate = read_be(reader, k.offset, 4)? as u32,
            b"CHNL" => channels = read_be(reader, k.offset, 2)? as u16,
            _ => {}
        }
    }

    let mut title = String::new();
    let mut artist = String::new();
    for k in &diin_children {
        let target = match &k.id {
            b"DITI" => &mut title,
            b"DIAR" => &mut artist,
            _ => continue,
        };
        let len = read_be(reader, k.offset, 4)?;
        if len <= k.size {
            *target = read_latin1(reader, k.offset + 4, len)?;
        }
    }

    let mut tags = RawTags::new();
    let mut has_picture = false;
    let mut warnings = Vec::new();
    let id3_not_empty = match root_id3.or(prop_id3) {
        Some(offset) => read_id3v2_capped(reader, offset, file_len, &mut tags, &mut has_picture, &mut warnings),
        None => false,
    };
    if !id3_not_empty {
        tags.clear();
        has_picture = false;
        push_tag(&mut tags, "title", title);
        push_tag(&mut tags, "artist", artist);
    }

    // `DSDIFF::File::read` and `DSDIFF::Properties`.
    if length_samples == 0 {
        length_samples = if dst_rate > 0 { dst_frames.wrapping_mul(u64::from(sample_rate)) / dst_rate } else { 0 };
    } else if channels > 0 {
        length_samples /= u64::from(channels);
    }
    let bit_rate = if length_samples > 0 { (audio_bytes.wrapping_mul(8).wrapping_mul(u64::from(sample_rate)) / length_samples / 1000) as i32 } else { 0 };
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
            sample_rate: i32::try_from(sample_rate).unwrap_or(i32::MAX),
            channels: i32::from(channels),
            codec: String::new(),
        },
        has_picture,
        warnings,
    })
}
