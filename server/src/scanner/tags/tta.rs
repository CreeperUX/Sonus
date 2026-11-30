//! Pure-Rust TrueAudio (`.tta`) parser.
//!
//! Reads an optional leading ID3v2 tag, the 22-byte `TTA1` header (channels, bit depth,
//! sample rate, sample count), and optional trailing APEv2 / ID3v1 tags.

use std::io::{Read, Seek, SeekFrom};

use super::{AudioProperties, ExtractedInfo, RawTags, read_id3v2_at_current, read_trailing_ape_and_id3v1, round_10ms};

pub fn parse<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut tags = RawTags::new();
    let mut has_picture = false;

    // 1. Optional leading ID3v2 tag
    let id3_size = read_id3v2_at_current(reader, file_len, &mut tags, &mut has_picture)?;
    let audio_start = id3_size;

    if file_len.saturating_sub(audio_start) < 22 {
        return Err("tta: file too short for TTA1 header".into());
    }

    // 2. TTA1 22-byte header
    let mut hdr = [0u8; 22];
    reader.read_exact(&mut hdr).map_err(|e| format!("tta header: {e}"))?;
    if &hdr[0..4] != b"TTA1" {
        return Err("tta: missing TTA1 magic".into());
    }
    let _format = u16::from_le_bytes([hdr[4], hdr[5]]);
    let channels = u16::from_le_bytes([hdr[6], hdr[7]]);
    let bits_per_sample = u16::from_le_bytes([hdr[8], hdr[9]]);
    let sample_rate = u32::from_le_bytes([hdr[10], hdr[11], hdr[12], hdr[13]]);
    let total_samples = u32::from_le_bytes([hdr[14], hdr[15], hdr[16], hdr[17]]);

    if sample_rate == 0 || channels == 0 {
        return Err("tta: invalid sample rate or channel count".into());
    }

    // 3. Optional trailing APEv2 / ID3v1, used only when there is no ID3v2 tag: the first tag that is not empty,
    // never merged, as TagLib reads every format it reads.
    let mut tail_tags = RawTags::new();
    let audio_end = read_trailing_ape_and_id3v1(reader, file_len, &mut tail_tags, &mut has_picture);
    if tags.is_empty() {
        tags = tail_tags;
    }

    let raw_duration_ms = ((u128::from(total_samples) * 1000) / u128::from(sample_rate)) as u64;
    let audio_bytes = audio_end.saturating_sub(audio_start);
    let bit_rate = if raw_duration_ms > 0 { i32::try_from((u128::from(audio_bytes) * 8) / u128::from(raw_duration_ms)).unwrap_or(i32::MAX) } else { 0 };

    Ok(ExtractedInfo {
        tags,
        audio_properties: AudioProperties {
            duration_ms: round_10ms(raw_duration_ms),
            bit_rate,
            bit_depth: i32::from(bits_per_sample),
            sample_rate: i32::try_from(sample_rate).unwrap_or(i32::MAX),
            channels: i32::from(channels),
            codec: String::new(),
        },
        has_picture,
        warnings: Vec::new(),
    })
}
