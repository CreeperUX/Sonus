//! Pure-Rust DSF (`.dsf` — Sony DSD Stream File) parser.
//!
//! Reads the 28-byte `DSD ` chunk, the 52-byte `fmt ` chunk, and the optional ID3v2 tag
//! at `metadata_offset`, matching TagLib's `DSF::Properties` and ID3v2 extraction.

use std::io::{Read, Seek, SeekFrom};

use super::{AudioProperties, ExtractedInfo, MAX_TAG_ALLOCATION, RawTags, parse_id3v2_slice, round_10ms};

fn read_u32_le<R: Read>(r: &mut R) -> Result<u32, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b).map_err(|e| format!("dsf read u32: {e}"))?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64_le<R: Read>(r: &mut R) -> Result<u64, String> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b).map_err(|e| format!("dsf read u64: {e}"))?;
    Ok(u64::from_le_bytes(b))
}

pub fn parse<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    if file_len < 80 {
        return Err("dsf: file too short (< 80 bytes)".into());
    }

    // 1. DSD chunk (28 bytes)
    let mut magic = [0u8; 4];
    reader.read_exact(&mut magic).map_err(|e| format!("dsf header: {e}"))?;
    if &magic != b"DSD " {
        return Err("dsf: missing DSD  magic".into());
    }
    let dsd_chunk_size = read_u64_le(reader)?;
    if dsd_chunk_size < 28 {
        return Err(format!("dsf: invalid DSD chunk size {dsd_chunk_size}"));
    }
    let _total_file_size = read_u64_le(reader)?;
    let metadata_offset = read_u64_le(reader)?;

    // 2. fmt chunk (starts at dsd_chunk_size, normally 28, at least 52 bytes)
    reader.seek(SeekFrom::Start(dsd_chunk_size)).map_err(|e| e.to_string())?;
    let mut fmt_magic = [0u8; 4];
    reader.read_exact(&mut fmt_magic).map_err(|e| format!("dsf fmt magic: {e}"))?;
    if &fmt_magic != b"fmt " {
        return Err("dsf: missing fmt  chunk".into());
    }
    let fmt_chunk_size = read_u64_le(reader)?;
    if fmt_chunk_size < 52 {
        return Err(format!("dsf: invalid fmt chunk size {fmt_chunk_size}"));
    }
    let _format_version = read_u32_le(reader)?;
    let _format_id = read_u32_le(reader)?;
    let _channel_type = read_u32_le(reader)?;
    let channel_num = read_u32_le(reader)?;
    let sampling_freq = read_u32_le(reader)?;
    let bits_per_sample = read_u32_le(reader)?;
    let sample_count = read_u64_le(reader)?;

    if sampling_freq == 0 || channel_num == 0 {
        return Err("dsf: invalid sampling frequency or channel count".into());
    }

    let raw_duration_ms = ((u128::from(sample_count) * 1000) / u128::from(sampling_freq)) as u64;
    let bps = if bits_per_sample == 0 { 1 } else { bits_per_sample };
    let bit_rate = ((u64::from(sampling_freq) * u64::from(channel_num) * u64::from(bps) + 500) / 1000) as i32;

    // 3. Optional ID3v2 tag at metadata_offset
    let mut tags = RawTags::new();
    let mut has_picture = false;
    if metadata_offset > 0 && metadata_offset < file_len {
        let meta_len = file_len - metadata_offset;
        if meta_len >= 10 && meta_len as usize <= MAX_TAG_ALLOCATION && reader.seek(SeekFrom::Start(metadata_offset)).is_ok() {
            let mut buf = vec![0u8; meta_len as usize];
            if reader.read_exact(&mut buf).is_ok() {
                parse_id3v2_slice(&buf, &mut tags, &mut has_picture);
            }
        }
    }

    Ok(ExtractedInfo {
        tags,
        audio_properties: AudioProperties {
            duration_ms: round_10ms(raw_duration_ms),
            bit_rate,
            bit_depth: bps as i32,
            sample_rate: sampling_freq as i32,
            channels: channel_num as i32,
            codec: String::new(),
        },
        has_picture,
    })
}
