//! Pure-Rust TAK (`.tak` — Tom's Lossless Audio Kompressor) parser.
//!
//! Reads the `tBaK` header, walks metadata blocks (`0x01` StreamInfo bitfields for
//! sample rate, bit depth, channels, and sample count), and parses trailing APEv2 / ID3v1 tags.

use std::io::{Read, Seek, SeekFrom};

use super::{AudioProperties, ExtractedInfo, MAX_CHUNKS, RawTags, read_trailing_ape_and_id3v1, round_10ms};

/// LSB-first bit reader over a byte slice (matching TAK StreamInfo encoding).
struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn read_bits(&mut self, count: usize) -> Option<u64> {
        if count == 0 || count > 64 {
            return None;
        }
        if self.bit_pos + count > self.data.len() * 8 {
            return None;
        }
        let mut out = 0u64;
        for i in 0..count {
            let byte = self.data[self.bit_pos / 8];
            let bit = (byte >> (self.bit_pos % 8)) & 1;
            out |= u64::from(bit) << i;
            self.bit_pos += 1;
        }
        Some(out)
    }
}

pub fn parse<R: Read + Seek>(reader: &mut R, file_len: u64) -> Result<ExtractedInfo, String> {
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    if file_len < 18 {
        return Err("tak: file too short".into());
    }

    let mut magic = [0u8; 4];
    reader.read_exact(&mut magic).map_err(|e| format!("tak magic: {e}"))?;
    if &magic != b"tBaK" {
        return Err("tak: missing tBaK magic".into());
    }

    let mut sample_rate: u32 = 0;
    let mut bit_depth: u32 = 0;
    let mut channels: u32 = 0;
    let mut sample_count: u64 = 0;
    let mut found_stream_info = false;
    let mut audio_start: u64 = 4;

    let mut pos: u64 = 4;
    for _ in 0..MAX_CHUNKS {
        if pos.saturating_add(4) > file_len {
            break;
        }
        reader.seek(SeekFrom::Start(pos)).map_err(|e| e.to_string())?;
        let mut hdr = [0u8; 4];
        if reader.read_exact(&mut hdr).is_err() {
            break;
        }
        let block_id = hdr[0] & 0x7f;
        let block_size = u64::from(hdr[1]) | (u64::from(hdr[2]) << 8) | (u64::from(hdr[3]) << 16);
        let data_start = pos + 4;

        if block_id == 0x00 {
            // End of metadata; audio frames start immediately after the 4-byte header + block_size (0)
            audio_start = data_start.saturating_add(block_size);
            break;
        }

        if block_id == 0x01 && block_size >= 10 && data_start + 10 <= file_len {
            let mut si = [0u8; 10];
            reader.read_exact(&mut si).map_err(|e| format!("tak streaminfo: {e}"))?;
            let mut br = BitReader::new(&si);
            let _codec = br.read_bits(6);
            let _profile = br.read_bits(4);
            let _frame_size = br.read_bits(4);
            let samples = br.read_bits(35).unwrap_or(0);
            let _data_type = br.read_bits(3);
            let sr_off = br.read_bits(18).unwrap_or(0);
            let bps_off = br.read_bits(5).unwrap_or(0);
            let ch_off = br.read_bits(4).unwrap_or(0);

            sample_count = samples;
            sample_rate = (sr_off as u32) + 6000;
            bit_depth = (bps_off as u32) + 8;
            channels = (ch_off as u32) + 1;
            found_stream_info = true;
        }

        let next = data_start.saturating_add(block_size);
        if next <= pos || next > file_len {
            break;
        }
        pos = next;
        audio_start = next;
    }

    if !found_stream_info || sample_rate == 0 {
        return Err("tak: missing StreamInfo metadata block".into());
    }

    let mut tags = RawTags::new();
    let mut has_picture = false;
    let audio_end = read_trailing_ape_and_id3v1(reader, file_len, &mut tags, &mut has_picture);

    let raw_duration_ms = ((u128::from(sample_count) * 1000) / u128::from(sample_rate)) as u64;
    let audio_bytes = audio_end.saturating_sub(audio_start);
    let bit_rate = if raw_duration_ms > 0 { i32::try_from((u128::from(audio_bytes) * 8) / u128::from(raw_duration_ms)).unwrap_or(i32::MAX) } else { 0 };

    Ok(ExtractedInfo {
        tags,
        audio_properties: AudioProperties {
            duration_ms: round_10ms(raw_duration_ms),
            bit_rate,
            bit_depth: i32::try_from(bit_depth).unwrap_or(i32::MAX),
            sample_rate: i32::try_from(sample_rate).unwrap_or(i32::MAX),
            channels: i32::try_from(channels).unwrap_or(i32::MAX),
            codec: String::new(),
        },
        has_picture,
        warnings: Vec::new(),
    })
}
