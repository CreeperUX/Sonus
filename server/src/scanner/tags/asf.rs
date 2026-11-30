//! Pure-Rust WMA / ASF container parser.
//!
//! Parses the Microsoft ASF Header Object GUID tree:
//! - File Properties Object (duration, preroll)
//! - Stream Properties Object (audio WAVEFORMATEX: `WMA1`/`WMA2`/`WMA9Pro`/`WMA9Lossless`, bitrate, sample rate, channels, bit depth)
//! - Content Description Object (Title, Author, Copyright, Description)
//! - Extended Content Description Object (`WM/*`, `MusicBrainz/*`, `WM/Picture`)
//! - Header Extension Object → Metadata Object & Metadata Library Object (multi-value attributes & pictures)
//!
//! Every length read from the file is untrusted: offsets are added with `checked_add` and compared against
//! the bytes actually present, so an object claiming `0xFFFF_FFFF_FFFF_FFFF` bytes ends the walk instead of
//! overflowing (debug builds) or wrapping into an out-of-bounds slice (release builds).

use std::io::{Read, Seek, SeekFrom};

use super::{AudioProperties, ExtractedInfo, MAX_CHUNKS, MAX_TAG_ALLOCATION, RawTags, push_tag, round_10ms};

/// ASF Top-Level Header Object GUID (`75B22630-668E-11CF-A6D9-00AA0062CE6C`).
pub const ASF_HEADER_GUID: [u8; 16] = [0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C];

const FILE_PROPS_GUID: [u8; 16] = [0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65];

const STREAM_PROPS_GUID: [u8; 16] = [0x91, 0x07, 0xDC, 0xB7, 0xB7, 0xA9, 0xCF, 0x11, 0x8E, 0xE6, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65];

const AUDIO_MEDIA_GUID: [u8; 16] = [0x40, 0x9E, 0x69, 0xF8, 0x4D, 0x5B, 0xCF, 0x11, 0xA8, 0xFD, 0x00, 0x80, 0x5F, 0x5C, 0x44, 0x2B];

const CONTENT_DESC_GUID: [u8; 16] = [0x33, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C];

const EXT_CONTENT_DESC_GUID: [u8; 16] = [0x40, 0xA4, 0xD0, 0xD2, 0x07, 0xE3, 0xD2, 0x11, 0x97, 0xF0, 0x00, 0xA0, 0xC9, 0x5E, 0xA8, 0x50];

const HEADER_EXT_GUID: [u8; 16] = [0xB5, 0x03, 0xBF, 0x5F, 0x2E, 0xA9, 0xCF, 0x11, 0x8E, 0xE3, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65];

const METADATA_OBJ_GUID: [u8; 16] = [0xEA, 0xCB, 0xF8, 0xC5, 0xAF, 0x5B, 0x77, 0x48, 0x84, 0x67, 0xAA, 0x8C, 0x44, 0xFA, 0x4C, 0xCA];

const METADATA_LIB_GUID: [u8; 16] = [0x94, 0x1C, 0x23, 0x44, 0x98, 0x94, 0xD1, 0x49, 0xA1, 0x41, 0x1D, 0x13, 0x4E, 0x45, 0x70, 0x54];

fn u16_le(s: &[u8]) -> u16 {
    u16::from_le_bytes([s[0], s[1]])
}

fn guid_at(s: &[u8]) -> [u8; 16] {
    let mut g = [0u8; 16];
    g.copy_from_slice(&s[..16]);
    g
}

fn u32_le(s: &[u8]) -> u32 {
    u32::from_le_bytes([s[0], s[1], s[2], s[3]])
}

fn u64_le(s: &[u8]) -> u64 {
    u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
}

fn decode_utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let s = String::from_utf16_lossy(&units);
    s.trim_end_matches('\0').to_string()
}

pub fn parse<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    if file_len < 30 {
        return Err("asf: file too short".into());
    }

    let mut hdr = [0u8; 30];
    reader.read_exact(&mut hdr).map_err(|e| format!("asf header: {e}"))?;
    if hdr[0..16] != ASF_HEADER_GUID {
        return Err("asf: missing ASF header GUID".into());
    }
    let header_size = u64_le(&hdr[16..24]);
    let obj_count = u32_le(&hdr[24..28]);
    if header_size < 30 || header_size > file_len {
        return Err(format!("asf: invalid header size {header_size}"));
    }

    let mut duration_ms: u64 = 0;
    let mut bit_rate: i32 = 0;
    let mut bit_depth: i32 = 0;
    let mut sample_rate: i32 = 0;
    let mut channels: i32 = 0;
    let mut codec = String::new();
    let mut tags = RawTags::new();
    let mut has_picture = false;

    let mut pos: u64 = 30;
    let limit = (obj_count as usize).min(MAX_CHUNKS);
    for _ in 0..limit {
        if pos.saturating_add(24) > header_size {
            break;
        }
        reader.seek(SeekFrom::Start(pos)).map_err(|e| e.to_string())?;
        let mut obj_hdr = [0u8; 24];
        if reader.read_exact(&mut obj_hdr).is_err() {
            break;
        }
        let guid = guid_at(&obj_hdr);
        let obj_size = u64_le(&obj_hdr[16..24]);
        let Some(obj_end) = pos.checked_add(obj_size) else { break };
        if obj_size < 24 || obj_end > header_size {
            break;
        }
        // `obj_size >= 24` was checked; a body too large for this platform's usize is skipped like an oversized one.
        let body_len = usize::try_from(obj_size - 24).unwrap_or(usize::MAX);

        if body_len <= MAX_TAG_ALLOCATION {
            if guid == FILE_PROPS_GUID && body_len >= 80 {
                let mut buf = vec![0u8; body_len];
                if reader.read_exact(&mut buf).is_ok() {
                    // File Properties payload: file_id(16), file_size(8), creation(8), packets(8),
                    // play_duration(8 at offset 40, 100ns units), send_duration(8), preroll(8 at offset 56, ms)
                    let play_100ns = u64_le(&buf[40..48]);
                    let preroll_ms = u64_le(&buf[56..64]);
                    // TagLib: `static_cast<int>(duration / 10000.0 - preroll + 0.5)`, rounded half up, not
                    // truncated. Measured with the frozen Navidrome: 6104.5 ms of play less a 3100 ms preroll is
                    // 3005 ms (3.01 s after Navidrome's 10 ms rounding), 6104.4 ms is 3004 ms (3.00 s).
                    let ms = play_100ns as f64 / 10_000.0 - preroll_ms as f64 + 0.5;
                    duration_ms = if ms.is_finite() && ms > 0.0 { ms.min(f64::from(i32::MAX)) as u64 } else { 0 };
                }
            } else if guid == STREAM_PROPS_GUID && body_len >= 54 {
                let mut buf = vec![0u8; body_len];
                if reader.read_exact(&mut buf).is_ok() && buf[0..16] == AUDIO_MEDIA_GUID {
                    let ts_len = u32_le(&buf[40..44]) as usize;
                    if 54 + ts_len <= buf.len() && ts_len >= 16 {
                        let wf = &buf[54..54 + ts_len];
                        let format_tag = u16_le(&wf[0..2]);
                        channels = i32::from(u16_le(&wf[2..4]));
                        sample_rate = i32::try_from(u32_le(&wf[4..8])).unwrap_or(i32::MAX);
                        let avg_bytes_per_sec = u32_le(&wf[8..12]);
                        bit_rate = i32::try_from((u64::from(avg_bytes_per_sec) * 8 + 500) / 1000).unwrap_or(i32::MAX);
                        bit_depth = i32::from(u16_le(&wf[14..16]));
                        codec = match format_tag {
                            0x0160 => "WMA1",
                            0x0161 => "WMA2",
                            0x0162 => "WMA9Pro",
                            0x0163 => "WMA9Lossless",
                            _ => "",
                        }
                        .to_string();
                    }
                }
            } else if guid == CONTENT_DESC_GUID && body_len >= 10 {
                let mut buf = vec![0u8; body_len];
                if reader.read_exact(&mut buf).is_ok() {
                    parse_content_desc(&buf, &mut tags);
                }
            } else if guid == EXT_CONTENT_DESC_GUID && body_len >= 2 {
                let mut buf = vec![0u8; body_len];
                if reader.read_exact(&mut buf).is_ok() {
                    parse_ext_content_desc(&buf, &mut tags, &mut has_picture);
                }
            } else if guid == HEADER_EXT_GUID && body_len >= 22 {
                let mut buf = vec![0u8; body_len];
                if reader.read_exact(&mut buf).is_ok() {
                    parse_header_extension(&buf, &mut tags, &mut has_picture);
                }
            }
        }

        pos = obj_end;
    }

    if sample_rate == 0 && channels == 0 && duration_ms == 0 {
        return Err("asf: no audio stream properties found".into());
    }

    Ok(ExtractedInfo {
        tags,
        audio_properties: AudioProperties { duration_ms: round_10ms(duration_ms), bit_rate, bit_depth, sample_rate, channels, codec },
        has_picture,
        warnings: Vec::new(),
    })
}

fn parse_content_desc(buf: &[u8], tags: &mut RawTags) {
    let title_len = u16_le(&buf[0..2]) as usize;
    let author_len = u16_le(&buf[2..4]) as usize;
    let cprt_len = u16_le(&buf[4..6]) as usize;
    let desc_len = u16_le(&buf[6..8]) as usize;
    let _rating_len = u16_le(&buf[8..10]) as usize;

    let mut off = 10usize;
    let mut take = |len: usize| -> String {
        if len == 0 || off.saturating_add(len) > buf.len() {
            off = off.saturating_add(len).min(buf.len());
            return String::new();
        }
        let s = decode_utf16le(&buf[off..off + len]);
        off += len;
        s
    };

    push_tag(tags, "title", take(title_len));
    push_tag(tags, "author", take(author_len));
    push_tag(tags, "copyright", take(cprt_len));
    push_tag(tags, "description", take(desc_len));
}

fn parse_ext_content_desc(buf: &[u8], tags: &mut RawTags, has_picture: &mut bool) {
    let count = usize::from(u16_le(&buf[0..2])).min(MAX_CHUNKS);
    let mut pos = 2usize;
    for _ in 0..count {
        let Some(name_start) = pos.checked_add(2).filter(|&e| e <= buf.len()) else { break };
        let name_len = usize::from(u16_le(&buf[pos..name_start]));
        let Some(name_end) = name_start.checked_add(name_len) else { break };
        let Some(head_end) = name_end.checked_add(4).filter(|&e| e <= buf.len()) else { break };
        let name = decode_utf16le(&buf[name_start..name_end]);
        let data_type = u16_le(&buf[name_end..name_end + 2]);
        let val_len = usize::from(u16_le(&buf[name_end + 2..head_end]));
        let Some(val_end) = head_end.checked_add(val_len).filter(|&e| e <= buf.len()) else { break };
        let val_bytes = &buf[head_end..val_end];
        pos = val_end;

        emit_asf_attribute(&name, data_type, val_bytes, tags, has_picture);
    }
}

fn parse_header_extension(buf: &[u8], tags: &mut RawTags, has_picture: &mut bool) {
    // 16B reserved1, 2B reserved2, 4B data_size
    let data_size = usize::try_from(u32_le(&buf[18..22])).unwrap_or(usize::MAX);
    let end = data_size.saturating_add(22).min(buf.len());
    let mut pos = 22usize;
    let mut count = 0usize;

    while count < MAX_CHUNKS {
        count += 1;
        let Some(head_end) = pos.checked_add(24).filter(|&e| e <= end) else { break };
        let guid = guid_at(&buf[pos..head_end]);
        let obj_size = u64_le(&buf[pos + 16..head_end]);
        // An object size beyond the buffer (or beyond usize) ends the walk: never slice past `end`.
        let Some(obj_end) = usize::try_from(obj_size).ok().and_then(|n| pos.checked_add(n)) else { break };
        if obj_size < 24 || obj_end > end {
            break;
        }
        let body = &buf[head_end..obj_end];
        if (guid == METADATA_OBJ_GUID || guid == METADATA_LIB_GUID) && body.len() >= 2 {
            parse_metadata_records(body, tags, has_picture);
        }
        pos = obj_end;
    }
}

fn parse_metadata_records(buf: &[u8], tags: &mut RawTags, has_picture: &mut bool) {
    let count = usize::from(u16_le(&buf[0..2])).min(MAX_CHUNKS);
    let mut pos = 2usize;
    for _ in 0..count {
        // 2B lang_idx, 2B stream_num, 2B name_len, 2B data_type, 4B data_len
        let Some(head_end) = pos.checked_add(12).filter(|&e| e <= buf.len()) else { break };
        let name_len = usize::from(u16_le(&buf[pos + 4..pos + 6]));
        let data_type = u16_le(&buf[pos + 6..pos + 8]);
        let val_len = usize::try_from(u32_le(&buf[pos + 8..head_end])).unwrap_or(usize::MAX);
        let Some(name_end) = head_end.checked_add(name_len).filter(|&e| e <= buf.len()) else { break };
        let Some(val_end) = name_end.checked_add(val_len).filter(|&e| e <= buf.len()) else { break };
        let name = decode_utf16le(&buf[head_end..name_end]);
        let val_bytes = &buf[name_end..val_end];
        pos = val_end;

        emit_asf_attribute(&name, data_type, val_bytes, tags, has_picture);
    }
}

fn emit_asf_attribute(name: &str, data_type: u16, val_bytes: &[u8], tags: &mut RawTags, has_picture: &mut bool) {
    let key = name.to_lowercase();
    if key == "wm/picture" {
        if !val_bytes.is_empty() {
            *has_picture = true;
        }
        return;
    }

    let text = match data_type {
        0 => decode_utf16le(val_bytes), // Unicode string
        1 => return,                    // Byte array (non-picture)
        2 => {
            // BOOL (2 or 4 bytes)
            let is_true = val_bytes.iter().any(|&b| b != 0);
            if is_true { "1".to_string() } else { "0".to_string() }
        }
        3 if val_bytes.len() >= 4 => u32_le(val_bytes).to_string(),
        4 if val_bytes.len() >= 8 => u64_le(val_bytes).to_string(),
        5 if val_bytes.len() >= 2 => u16_le(val_bytes).to_string(),
        _ => return,
    };

    if text.is_empty() {
        return;
    }

    // Match TagLib's PropertyMap + gotaglib raw ASF attribute behavior:
    // `WM/TrackNumber` → `tracknumber` (for `parse_tuple` support), `WM/PartOfSet` → `discnumber`,
    // `WM/Lyrics` → `lyrics`, `WM/Year` → `date` & `wm/year`, `Author` → `author` (already in mappings).
    match key.as_str() {
        "wm/tracknumber" => {
            push_tag(tags, "tracknumber", text);
        }
        "wm/partofset" => {
            push_tag(tags, "discnumber", text);
        }
        "wm/lyrics" | "wm/lyrics_synchronised" => {
            push_tag(tags, "lyrics", text);
        }
        "wm/year" => {
            // TagLib ASF PropertyMap maps WM/Year to DATE while gotaglib raw attrs also keep wm/year.
            push_tag(tags, "date", text.clone());
            push_tag(tags, "wm/year", text);
        }
        _ => {
            push_tag(tags, &key, text);
        }
    }
}
