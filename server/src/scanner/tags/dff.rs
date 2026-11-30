//! Pure-Rust DSDIFF (`.dff`) parser.
//!
//! Supports DSDIFF 1.5 (Philips / Sony):
//! - Uncompressed `DSD ` sound data chunk;
//! - Losslessly compressed `DST ` sound data chunk (reads `FRTE` frame count & frame rate);
//! - `PROP`/`SND ` sub-chunks (`FS  `, `CHNL`, `CMPR`, and embedded `ID3 `);
//! - `DIIN` sub-chunks (`DIAR` artist, `DITI` title) as metadata fallbacks;
//! - Unofficial trailing `ID3 ` chunk (JRiver / MusicBrainz Picard / Foobar2000 / Roon standard)
//!   and raw trailing `ID3v2` tag appended after `FRM8`.

use std::io::{Read, Seek, SeekFrom};

use super::{AudioProperties, ExtractedInfo, MAX_CHUNKS, RawTags, push_tag, read_id3v2_capped, round_10ms};

fn read_u16_be<R: Read>(r: &mut R) -> Result<u16, String> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b).map_err(|e| format!("dff read u16: {e}"))?;
    Ok(u16::from_be_bytes(b))
}

fn read_u32_be<R: Read>(r: &mut R) -> Result<u32, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b).map_err(|e| format!("dff read u32: {e}"))?;
    Ok(u32::from_be_bytes(b))
}

fn read_u64_be<R: Read>(r: &mut R) -> Result<u64, String> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b).map_err(|e| format!("dff read u64: {e}"))?;
    Ok(u64::from_be_bytes(b))
}

pub fn parse<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    if file_len < 16 {
        return Err("dff: file too short".into());
    }

    let mut magic = [0u8; 4];
    reader.read_exact(&mut magic).map_err(|e| format!("dff header: {e}"))?;
    if &magic != b"FRM8" {
        return Err("dff: missing FRM8 header".into());
    }
    let frm8_size = read_u64_be(reader)?;
    let mut form_type = [0u8; 4];
    reader.read_exact(&mut form_type).map_err(|e| format!("dff form type: {e}"))?;
    if &form_type != b"DSD " {
        return Err("dff: form type is not DSD ".into());
    }

    // Clamp FRM8 end to actual file_len to tolerate slightly short files without failing.
    let frm8_end = 12u64.saturating_add(frm8_size).min(file_len);

    let mut sample_rate: u32 = 0;
    let mut channels: u16 = 0;
    let mut dsd_data_size: Option<u64> = None;
    let mut dst_duration_ms: Option<u64> = None;
    let mut dst_data_size: Option<u64> = None;
    let mut diin_artist: Option<String> = None;
    let mut diin_title: Option<String> = None;
    let mut tags = RawTags::new();
    let mut has_picture = false;
    let mut warnings = Vec::new();

    let mut pos: u64 = 16;
    let mut chunks_seen: usize = 0;
    while pos.saturating_add(12) <= frm8_end && chunks_seen < MAX_CHUNKS {
        chunks_seen += 1;
        reader.seek(SeekFrom::Start(pos)).map_err(|e| e.to_string())?;
        let mut ck_id = [0u8; 4];
        if reader.read_exact(&mut ck_id).is_err() {
            break;
        }
        let Ok(ck_size) = read_u64_be(reader) else {
            break;
        };
        let data_start = pos.saturating_add(12);
        let data_end = data_start.saturating_add(ck_size).min(frm8_end);

        match &ck_id {
            b"PROP" => {
                parse_prop(reader, data_start, data_end, &mut sample_rate, &mut channels, &mut tags, &mut has_picture, &mut warnings)?;
            }
            b"DSD " => {
                dsd_data_size = Some(ck_size);
            }
            b"DST " => {
                dst_data_size = Some(ck_size);
                dst_duration_ms = parse_dst_frte(reader, data_start, data_end);
            }
            b"DIIN" => {
                parse_diin(reader, data_start, data_end, &mut diin_artist, &mut diin_title);
            }
            b"ID3 " => {
                read_id3_chunk(reader, data_start, data_end, &mut tags, &mut has_picture, &mut warnings);
            }
            _ => {}
        }

        // DSDIFF chunks are padded to an even byte boundary when ck_size is odd.
        let padded_size = ck_size.saturating_add(ck_size & 1);
        let next = data_start.saturating_add(padded_size);
        if next <= pos {
            break;
        }
        pos = next;
    }

    // Some taggers append a raw ID3v2 tag after FRM8 (outside the FRM8 size)
    if tags.is_empty() && frm8_end.saturating_add(10) <= file_len {
        let trailing_len = file_len - frm8_end;
        if reader.seek(SeekFrom::Start(frm8_end)).is_ok() {
            let mut probe = [0u8; 4];
            if reader.read_exact(&mut probe).is_ok() {
                if &probe[0..3] == b"ID3" {
                    read_id3_chunk(reader, frm8_end, file_len, &mut tags, &mut has_picture, &mut warnings);
                } else if &probe == b"ID3 " && trailing_len >= 12 {
                    if let Ok(sz) = read_u64_be(reader) {
                        let start = frm8_end + 12;
                        let end = start.saturating_add(sz).min(file_len);
                        read_id3_chunk(reader, start, end, &mut tags, &mut has_picture, &mut warnings);
                    }
                }
            }
        }
    }

    if sample_rate == 0 || channels == 0 {
        return Err("dff: missing required PROP/FS or PROP/CHNL audio properties".into());
    }

    // TagLib's DSDIFF file: the ID3v2 tag if it is not empty, else the DIIN chunk; never field by field (a DFF
    // whose ID3v2 has only a title has no artist in go-taglib, whatever DIAR says: measured).
    if tags.is_empty() {
        if let Some(artist) = diin_artist {
            push_tag(&mut tags, "artist", artist);
        }
        if let Some(title) = diin_title {
            push_tag(&mut tags, "title", title);
        }
    }

    let (raw_duration_ms, bit_rate) = if let Some(ms) = dst_duration_ms {
        let br = if ms > 0 {
            let bytes = dst_data_size.unwrap_or(0);
            i32::try_from((u128::from(bytes) * 8) / u128::from(ms)).unwrap_or(i32::MAX)
        } else {
            0
        };
        (ms, br)
    } else if let Some(dsd_bytes) = dsd_data_size {
        // 1 bit per sample per channel: total_samples_per_ch = (dsd_bytes * 8) / channels
        let samples_per_ch = (u128::from(dsd_bytes) * 8) / u128::from(channels);
        let ms = ((samples_per_ch * 1000 + u128::from(sample_rate) / 2) / u128::from(sample_rate)).min(u128::from(u64::MAX)) as u64;
        // Truncated, as go-taglib's DSDIFF reader does (2822400 Hz stereo: 5644 kbps, measured; DSF rounds).
        let br = ((u64::from(sample_rate) * u64::from(channels)) / 1000).min(i32::MAX as u64) as i32;
        (ms, br)
    } else {
        (0, ((u64::from(sample_rate) * u64::from(channels)) / 1000).min(i32::MAX as u64) as i32)
    };

    Ok(ExtractedInfo {
        tags,
        audio_properties: AudioProperties {
            duration_ms: round_10ms(raw_duration_ms),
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

#[allow(clippy::too_many_arguments)]
fn parse_prop<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
    sample_rate: &mut u32,
    channels: &mut u16,
    tags: &mut RawTags,
    has_picture: &mut bool,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    if end.saturating_sub(start) < 4 {
        return Ok(());
    }
    reader.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
    let mut prop_type = [0u8; 4];
    reader.read_exact(&mut prop_type).map_err(|e| format!("dff PROP type: {e}"))?;
    if &prop_type != b"SND " {
        return Ok(());
    }

    let mut pos = start + 4;
    let mut sub_chunks = 0usize;
    while pos.saturating_add(12) <= end && sub_chunks < MAX_CHUNKS {
        sub_chunks += 1;
        reader.seek(SeekFrom::Start(pos)).map_err(|e| e.to_string())?;
        let mut id = [0u8; 4];
        if reader.read_exact(&mut id).is_err() {
            break;
        }
        let Ok(sz) = read_u64_be(reader) else {
            break;
        };
        let d_start = pos + 12;
        let d_end = d_start.saturating_add(sz).min(end);

        match &id {
            b"FS  " if d_end - d_start >= 4 => {
                *sample_rate = read_u32_be(reader)?;
            }
            b"CHNL" if d_end - d_start >= 2 => {
                *channels = read_u16_be(reader)?;
            }
            b"ID3 " => {
                read_id3_chunk(reader, d_start, d_end, tags, has_picture, warnings);
            }
            _ => {}
        }

        let next = d_start.saturating_add(sz.saturating_add(sz & 1));
        if next <= pos {
            break;
        }
        pos = next;
    }
    Ok(())
}

fn parse_dst_frte<R: Read + Seek>(reader: &mut R, start: u64, end: u64) -> Option<u64> {
    let mut pos = start;
    let mut count = 0usize;
    while pos.saturating_add(12) <= end && count < 64 {
        count += 1;
        reader.seek(SeekFrom::Start(pos)).ok()?;
        let mut id = [0u8; 4];
        reader.read_exact(&mut id).ok()?;
        let sz = read_u64_be(reader).ok()?;
        let d_start = pos + 12;
        if &id == b"FRTE" && sz >= 6 && d_start + 6 <= end {
            let num_frames = read_u32_be(reader).ok()?;
            let frame_rate = read_u16_be(reader).ok()?;
            if frame_rate > 0 {
                return Some(((u128::from(num_frames) * 1000) / u128::from(frame_rate)) as u64);
            }
            return None;
        }
        let next = d_start.saturating_add(sz.saturating_add(sz & 1));
        if next <= pos {
            break;
        }
        pos = next;
    }
    None
}

fn parse_diin<R: Read + Seek>(reader: &mut R, start: u64, end: u64, artist: &mut Option<String>, title: &mut Option<String>) {
    let mut pos = start;
    let mut count = 0usize;
    while pos.saturating_add(12) <= end && count < MAX_CHUNKS {
        count += 1;
        if reader.seek(SeekFrom::Start(pos)).is_err() {
            break;
        }
        let mut id = [0u8; 4];
        if reader.read_exact(&mut id).is_err() {
            break;
        }
        let Ok(sz) = read_u64_be(reader) else {
            break;
        };
        let d_start = pos + 12;
        let d_end = d_start.saturating_add(sz).min(end);

        if (&id == b"DIAR" || &id == b"DITI") && d_end - d_start >= 4 {
            if let Ok(str_len) = read_u32_be(reader) {
                let avail = (d_end - d_start - 4) as usize;
                let take = (str_len as usize).min(avail).min(4096);
                let mut buf = vec![0u8; take];
                if reader.read_exact(&mut buf).is_ok() {
                    let text = String::from_utf8_lossy(&buf).trim_matches('\0').trim().to_string();
                    if !text.is_empty() {
                        if &id == b"DIAR" {
                            *artist = Some(text);
                        } else {
                            *title = Some(text);
                        }
                    }
                }
            }
        }

        let next = d_start.saturating_add(sz.saturating_add(sz & 1));
        if next <= pos {
            break;
        }
        pos = next;
    }
}

fn read_id3_chunk<R: Read + Seek>(reader: &mut R, start: u64, end: u64, tags: &mut RawTags, has_picture: &mut bool, warnings: &mut Vec<String>) {
    read_id3v2_capped(reader, start, end, tags, has_picture, warnings);
}
