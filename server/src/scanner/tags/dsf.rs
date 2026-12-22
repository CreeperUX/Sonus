//! Pure-Rust DSF (`.dsf` — Sony DSD Stream File) parser.
//!
//! Reads the 28-byte `DSD ` chunk, the 52-byte `fmt ` chunk, and the optional ID3v2 tag
//! at `metadata_offset`, matching TagLib's `DSF::Properties` and ID3v2 extraction.

use std::io::{Read, Seek, SeekFrom};

use super::{AudioProperties, ExtractedInfo, RawTags, read_id3v2_capped, round_10ms};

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

/// Where the ID3v2 tag is; None: there is none.
pub fn id3_offset<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<Option<u64>, String> {
    let mut head = [0u8; 28];
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    reader.read_exact(&mut head).map_err(|e| format!("dsf header: {e}"))?;
    if &head[..4] != b"DSD " {
        return Err("dsf: missing DSD  magic".into());
    }
    let offset = u64::from_le_bytes(head[20..28].try_into().expect("eight bytes"));
    Ok((offset > 0 && offset < file_len).then_some(offset))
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

    // TagLib: `static_cast<int>(sampleCount * 1000.0 / samplingFrequency + 0.5)`.
    let raw_duration_ms = ((u128::from(sample_count) * 1000 + u128::from(sampling_freq) / 2) / u128::from(sampling_freq)).min(u128::from(u64::MAX)) as u64;
    let bps = if bits_per_sample == 0 { 1 } else { bits_per_sample };
    // Rounded, as TagLib's DSF reader does (2822400 Hz stereo: 5645 kbps, measured).
    let bit_rate = ((u64::from(sampling_freq) * u64::from(channel_num) * u64::from(bps) + 500) / 1000).min(i32::MAX as u64) as i32;

    // 3. Optional ID3v2 tag at metadata_offset
    let mut tags = RawTags::new();
    let mut has_picture = false;
    let mut warnings = Vec::new();
    if metadata_offset > 0 && metadata_offset < file_len {
        read_id3v2_capped(reader, metadata_offset, file_len, &mut tags, &mut has_picture, &mut warnings);
    }

    Ok(ExtractedInfo {
        tags,
        audio_properties: AudioProperties {
            duration_ms: round_10ms(raw_duration_ms),
            bit_rate,
            bit_depth: bps.min(i32::MAX as u32) as i32,
            sample_rate: sampling_freq.min(i32::MAX as u32) as i32,
            channels: channel_num.min(i32::MAX as u32) as i32,
            codec: String::new(),
        },
        has_picture,
        warnings,
    })
}
