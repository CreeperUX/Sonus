//! Audio properties computed the way TagLib 2 (inside go-taglib, which the frozen Navidrome uses) computes
//! them, where `lofty` reports something else: Ogg Vorbis and Opus bit rates (stream bytes over length, not
//! the nominal rate), FLAC bit rates (audio frames over length), MP4 AAC/ALAC (the sample entry's fields:
//! AAC's 16-bit sample size and `esds` average bit rate, ALAC's magic cookie), and MPEG bit rate and length
//! from a Xing/Info/VBRI header.
//!
//! The formulas follow TagLib's `ogg/vorbis/vorbisproperties.cpp`, `ogg/opus/opusproperties.cpp`,
//! `flac/flacproperties.cpp`, `mp4/mp4properties.cpp` and `mpeg/mpegproperties.cpp`/`xingheader.cpp`
//! (LGPL-2.1/MPL-1.1, © the TagLib authors; reimplemented, no code copied), and were checked against the
//! frozen Navidrome's scan of files made with ffmpeg 7.1.5 (`docs/scanner.md` §2, measurements).
//!
//! Every reader is bounded: it reads at most a few headers and seeks, and gives up (`None`) on anything
//! inconsistent rather than guessing.

use std::io::{Read, Seek, SeekFrom};

/// `static_cast<int>(x + 0.5)` for the non-negative values TagLib rounds this way.
fn round_half_up(x: f64) -> i32 {
    if x.is_finite() && x > 0.0 { (x + 0.5).min(f64::from(i32::MAX)) as i32 } else { 0 }
}

fn read_at<R: Read + Seek>(r: &mut R, pos: u64, buf: &mut [u8]) -> bool {
    r.seek(SeekFrom::Start(pos)).is_ok() && r.read_exact(buf).is_ok()
}

// ---------------------------------------------------------------- Ogg

/// Length (ms, as TagLib rounds it) and bit rate of an Ogg Vorbis or Opus stream, the TagLib way: the bytes of
/// the whole file minus the header packets (3 for Vorbis, 2 for Opus), over the length that the first and
/// last pages' granule positions give (less Opus's pre-skip, at 48 kHz for Opus).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OggProps {
    pub length_ms: u64,
    pub bit_rate: i32,
}

/// `header_packets`: 3 (Vorbis) or 2 (Opus); `rate`: the Vorbis sample rate, or 48000 for Opus;
/// `pre_skip`: Opus's pre-skip (0 for Vorbis).
pub fn ogg_props<R: Read + Seek>(r: &mut R, file_len: u64, header_packets: usize, rate: u32, pre_skip: u64) -> Option<OggProps> {
    if rate == 0 {
        return None;
    }
    // Walk pages from the start, summing segment lengths into packets until the header packets are complete.
    let mut pos = 0u64;
    let mut packets: Vec<u64> = Vec::with_capacity(header_packets);
    let mut current = 0u64;
    let mut first_granule: Option<i64> = None;
    let mut pages = 0usize;
    while packets.len() < header_packets {
        pages += 1;
        if pages > 64 {
            return None;
        }
        let mut hdr = [0u8; 27];
        if !read_at(r, pos, &mut hdr) || &hdr[0..4] != b"OggS" {
            return None;
        }
        let granule = i64::from_le_bytes(hdr[6..14].try_into().ok()?);
        if first_granule.is_none() {
            first_granule = Some(granule);
        }
        let nsegs = usize::from(hdr[26]);
        let mut lacing = vec![0u8; nsegs];
        if !read_at(r, pos + 27, &mut lacing) {
            return None;
        }
        for &l in &lacing {
            current += u64::from(l);
            if l < 255 {
                packets.push(current);
                current = 0;
                if packets.len() == header_packets {
                    break;
                }
            }
        }
        pos = pos.checked_add(27 + nsegs as u64 + lacing.iter().map(|&l| u64::from(l)).sum::<u64>())?;
    }
    // The last page: the last "OggS" in the file (TagLib's `lastPageHeader` searches backwards).
    let last_granule = last_page_granule(r, file_len)?;
    let start = first_granule?;
    if start < 0 || last_granule < 0 {
        return None;
    }
    let frames = (last_granule - start) as i128 - i128::from(pre_skip);
    if frames <= 0 {
        return None;
    }
    let length = frames as f64 * 1000.0 / f64::from(rate);
    let without_headers = file_len as f64 - packets.iter().map(|&p| p as f64).sum::<f64>();
    Some(OggProps { length_ms: round_half_up(length).max(0) as u64, bit_rate: round_half_up(without_headers * 8.0 / length) })
}

fn last_page_granule<R: Read + Seek>(r: &mut R, file_len: u64) -> Option<i64> {
    const WINDOW: u64 = 64 * 1024;
    let mut end = file_len;
    // Scan backwards in overlapping windows, at most 1 MiB from the end.
    while end > 0 && file_len - end < 1024 * 1024 {
        let start = end.saturating_sub(WINDOW);
        let mut buf = vec![0u8; (end - start) as usize];
        if !read_at(r, start, &mut buf) {
            return None;
        }
        if let Some(i) = buf.windows(4).rposition(|w| w == b"OggS") {
            let at = start + i as u64;
            let mut hdr = [0u8; 14];
            if read_at(r, at, &mut hdr) {
                return Some(i64::from_le_bytes(hdr[6..14].try_into().ok()?));
            }
            return None;
        }
        if start == 0 {
            break;
        }
        end = start + 3; // keep an "OggS" split across windows
    }
    None
}

// ---------------------------------------------------------------- FLAC

/// TagLib's FLAC length and bit rate: length from STREAMINFO's 36-bit sample count; bit rate from the bytes
/// between the end of the metadata blocks and the end of the file (or the start of a trailing ID3v1 tag).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlacProps {
    pub length_ms: u64,
    pub bit_rate: i32,
    pub sample_rate: u32,
}

pub fn flac_props<R: Read + Seek>(r: &mut R, file_len: u64) -> Option<FlacProps> {
    let mut pos = 0u64;
    let mut magic = [0u8; 10];
    if !read_at(r, 0, &mut magic) {
        return None;
    }
    if &magic[0..3] == b"ID3" {
        if magic[6..10].iter().any(|&b| b >= 0x80) {
            return None;
        }
        let size = (u64::from(magic[6]) << 21) | (u64::from(magic[7]) << 14) | (u64::from(magic[8]) << 7) | u64::from(magic[9]);
        let footer = if magic[5] & 0x10 != 0 { 10 } else { 0 };
        pos = 10 + size + footer;
    }
    let mut flac = [0u8; 4];
    if !read_at(r, pos, &mut flac) || &flac != b"fLaC" {
        return None;
    }
    pos += 4;
    let mut sample_rate = 0u32;
    let mut total_samples = 0u64;
    for i in 0..1024 {
        let mut hdr = [0u8; 4];
        if !read_at(r, pos, &mut hdr) {
            return None;
        }
        let last = hdr[0] & 0x80 != 0;
        let kind = hdr[0] & 0x7f;
        let len = (u64::from(hdr[1]) << 16) | (u64::from(hdr[2]) << 8) | u64::from(hdr[3]);
        if i == 0 {
            if kind != 0 || len < 34 {
                return None;
            }
            let mut si = [0u8; 18];
            if !read_at(r, pos + 4, &mut si) {
                return None;
            }
            sample_rate = (u32::from(si[10]) << 12) | (u32::from(si[11]) << 4) | (u32::from(si[12]) >> 4);
            total_samples =
                ((u64::from(si[13]) & 0x0f) << 32) | (u64::from(si[14]) << 24) | (u64::from(si[15]) << 16) | (u64::from(si[16]) << 8) | u64::from(si[17]);
        }
        pos = pos.checked_add(4 + len)?;
        if last {
            break;
        }
    }
    let stream_start = pos;
    let mut tail = [0u8; 3];
    let stream_end = if file_len >= 128 && read_at(r, file_len - 128, &mut tail) && &tail == b"TAG" { file_len - 128 } else { file_len };
    if sample_rate == 0 {
        return Some(FlacProps { length_ms: 0, bit_rate: 0, sample_rate });
    }
    let length = total_samples as f64 * 1000.0 / f64::from(sample_rate);
    let stream_len = stream_end.saturating_sub(stream_start);
    let bit_rate = if length > 0.0 && stream_len > 0 { round_half_up(stream_len as f64 * 8.0 / length) } else { 0 };
    Some(FlacProps { length_ms: round_half_up(length).max(0) as u64, bit_rate, sample_rate })
}

// ---------------------------------------------------------------- MP4

/// What TagLib reads from an MP4 audio track's `mdhd` and `stsd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mp4Props {
    pub length_ms: Option<u64>,
    /// `Some` for AAC (the sample entry's sample size, 16 for every encoder) and ALAC (the cookie's bit depth).
    pub bits_per_sample: Option<i32>,
    pub bit_rate: Option<i32>,
    pub channels: Option<i32>,
    pub sample_rate: Option<i32>,
    /// go-taglib's codec: `AAC` for any `mp4a` sample entry (even MP3 inside, measured), `ALAC` for an `alac`
    /// entry TagLib reads (an 88-byte `stsd`), `""` for anything else (a FLAC entry, measured).
    pub codec: &'static str,
}

/// An atom found by its header: where it starts, its length, its name, its header's length (8, or 16 for a 64-bit size).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Atom {
    pub(crate) offset: u64,
    pub(crate) length: u64,
    pub(crate) name: [u8; 4],
    pub(crate) header: u64,
}

/// The child atoms of `[start, end)`, walked by their headers (nothing else read).
pub(crate) fn mp4_children<R: Read + Seek>(r: &mut R, start: u64, end: u64) -> Vec<Atom> {
    let mut out = Vec::new();
    let mut pos = start;
    while pos + 8 <= end && out.len() < 4096 {
        let mut hdr = [0u8; 16];
        if !read_at(r, pos, &mut hdr[..8]) {
            break;
        }
        let mut length = u64::from(u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]));
        let name = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let mut header = 8;
        if length == 1 {
            header = 16;
            if !read_at(r, pos + 8, &mut hdr[8..16]) {
                break;
            }
            length = u64::from_be_bytes(hdr[8..16].try_into().unwrap_or([0; 8]));
        } else if length == 0 {
            length = end - pos;
        }
        // TagLib refuses an atom shorter than 8 bytes (a 64-bit one shorter than its header has no children)
        if length < 8 || pos.saturating_add(length) > end {
            break;
        }
        out.push(Atom { offset: pos, length, name, header });
        pos += length;
    }
    out
}

fn mp4_find<'a>(atoms: &'a [Atom], name: &[u8; 4]) -> Option<&'a Atom> {
    atoms.iter().find(|a| &a.name == name)
}

/// An atom's children, from the end of its header (8 bytes, 16 with a 64-bit size; no full box on this path).
fn kids<R: Read + Seek>(r: &mut R, a: &Atom) -> Vec<Atom> {
    mp4_children(r, a.offset + a.header, a.offset + a.length)
}

pub fn mp4_props<R: Read + Seek>(r: &mut R, file_len: u64) -> Option<Mp4Props> {
    let top = mp4_children(r, 0, file_len);
    let moov = mp4_find(&top, b"moov")?;
    let moov_kids = kids(r, moov);
    // The first track whose handler is "soun".
    let mut trak_kids = None;
    for trak in moov_kids.iter().filter(|a| &a.name == b"trak") {
        let tk = kids(r, trak);
        let Some(mdia) = mp4_find(&tk, b"mdia") else { continue };
        let mk = kids(r, mdia);
        let Some(hdlr) = mp4_find(&mk, b"hdlr") else { continue };
        let mut h = [0u8; 20];
        if read_at(r, hdlr.offset, &mut h) && &h[16..20] == b"soun" {
            trak_kids = Some(mk);
            break;
        }
    }
    let mdia_kids = trak_kids?;
    let mut props = Mp4Props::default();

    if let Some(mdhd) = mp4_find(&mdia_kids, b"mdhd") {
        let mut d = vec![0u8; mdhd.length.min(64) as usize];
        if read_at(r, mdhd.offset, &mut d) && d.len() >= 32 {
            let (unit, length) = if d[8] == 1 && d.len() >= 44 {
                (u64::from_be_bytes(d[28..36].try_into().ok()?), u64::from_be_bytes(d[36..44].try_into().ok()?))
            } else {
                (u64::from(u32::from_be_bytes(d[20..24].try_into().ok()?)), u64::from(u32::from_be_bytes(d[24..28].try_into().ok()?)))
            };
            if unit > 0 && length > 0 {
                props.length_ms = Some(round_half_up(length as f64 * 1000.0 / unit as f64).max(0) as u64);
            }
        }
    }

    let minf = mp4_find(&mdia_kids, b"minf")?;
    let minf_kids = kids(r, minf);
    let stbl = mp4_find(&minf_kids, b"stbl")?;
    let stbl_kids = kids(r, stbl);
    let stsd = mp4_find(&stbl_kids, b"stsd")?;
    let mut d = vec![0u8; stsd.length.min(4096) as usize];
    if !read_at(r, stsd.offset, &mut d) {
        return Some(props);
    }
    let at = |i: usize| d.get(i).copied().unwrap_or(0);
    let u16_at = |i: usize| u16::from_be_bytes([at(i), at(i + 1)]);
    let u32_at = |i: usize| u32::from_be_bytes([at(i), at(i + 1), at(i + 2), at(i + 3)]);
    let length_ms = props.length_ms.unwrap_or(0);
    // TagLib's `calculateMdatLength`, then `* 8 / length` in integers: whole `mdat` atoms, header included
    // (measured: a 48387-byte mdat over 10 ms is 38709 kbps, not 38703), and an invalid atom after them does
    // not zero it (measured: a trailing 3-byte `free` atom leaves 128 kbps).
    let mdat_bits = || -> u64 { top.iter().filter(|a| &a.name == b"mdat").map(|a| a.length).sum::<u64>() * 8 };

    if d.get(20..24) == Some(b"mp4a") {
        props.codec = "AAC";
        props.channels = Some(i32::from(u16_at(40)));
        props.bits_per_sample = Some(i32::from(u16_at(42)));
        props.sample_rate = Some(u32_at(46) as i32);
        if d.get(56..60) == Some(b"esds") && at(64) == 0x03 {
            let mut pos = 65usize;
            if d.get(pos..pos + 3) == Some(b"\x80\x80\x80") {
                pos += 3;
            }
            pos += 4;
            if at(pos) == 0x04 {
                pos += 1;
                if d.get(pos..pos + 3) == Some(b"\x80\x80\x80") {
                    pos += 3;
                }
                pos += 10;
                let value = u32_at(pos);
                // `(avgBitrate + 500) / 1000` in integers: 127941 -> 128, 64565 -> 65, 1378 -> 1 (measured).
                props.bit_rate = Some(if value != 0 || length_ms == 0 {
                    ((u64::from(value) + 500) / 1000).min(i32::MAX as u64) as i32
                } else {
                    (mdat_bits() / length_ms).min(i32::MAX as u64) as i32
                });
            }
        }
    } else if d.get(20..24) == Some(b"alac") {
        if stsd.length == 88 && d.get(56..60) == Some(b"alac") {
            props.codec = "ALAC";
            props.bits_per_sample = Some(i32::from(at(69)));
            props.channels = Some(i32::from(at(73)));
            let mut br = round_half_up(f64::from(u32_at(80)) / 1000.0);
            props.sample_rate = Some(u32_at(84) as i32);
            if br == 0 && length_ms > 0 {
                br = (mdat_bits() / length_ms).min(i32::MAX as u64) as i32;
            }
            props.bit_rate = Some(br);
        } else {
            // Any other `alac` entry (ffmpeg's `-f mp4` writes a 108-byte `stsd`): TagLib reports only the length
            // (measured: no codec, bit rate, channels, sample rate or bit depth).
            props.bits_per_sample = Some(0);
            props.channels = Some(0);
            props.sample_rate = Some(0);
            props.bit_rate = Some(0);
        }
    } else if d.len() >= 50 {
        // Any other sample entry (FLAC, Opus in MP4): the AudioSampleEntry's channels, sample size and rate, and the
        // bit rate from the `mdat` atoms; no codec (measured: Opus 2 channels, 16 bits, 48000 Hz, 108 kbps).
        props.channels = Some(i32::from(u16_at(40)));
        props.bits_per_sample = Some(i32::from(u16_at(42)));
        props.sample_rate = Some(u32_at(46) as i32);
        props.bit_rate = Some(mdat_bits().checked_div(length_ms).map_or(0, |b| b.min(i32::MAX as u64) as i32));
    }
    Some(props)
}

// ---------------------------------------------------------------- MPEG

/// MPEG length and bit rate from a Xing/Info or VBRI header in the first frame, as TagLib computes them
/// (`None` when there is no valid header: then the first frame's bit rate stands, as in TagLib).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XingProps {
    pub length_ms: u64,
    pub bit_rate: i32,
}

struct MpegHeader {
    version: u8, // 1, 2, 25
    layer: u8,
    bitrate_kbps: u32,
    sample_rate: u32,
    padding: bool,
}

impl MpegHeader {
    fn parse(b: [u8; 4]) -> Option<Self> {
        if b[0] != 0xFF || b[1] & 0xE0 != 0xE0 {
            return None;
        }
        let version = match (b[1] >> 3) & 0x03 {
            0 => 25,
            2 => 2,
            3 => 1,
            _ => return None,
        };
        let layer = match (b[1] >> 1) & 0x03 {
            1 => 3,
            2 => 2,
            3 => 1,
            _ => return None,
        };
        let br_idx = usize::from(b[2] >> 4);
        let sr_idx = usize::from((b[2] >> 2) & 0x03);
        if br_idx == 0 || br_idx == 15 || sr_idx == 3 {
            return None;
        }
        const BR_V1: [[u32; 15]; 3] = [
            [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448],
            [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384],
            [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
        ];
        const BR_V2: [[u32; 15]; 3] = [
            [0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256],
            [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
            [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
        ];
        let bitrate_kbps = if version == 1 { BR_V1[usize::from(layer - 1)][br_idx] } else { BR_V2[usize::from(layer - 1)][br_idx] };
        let sample_rate = match version {
            1 => [44100, 48000, 32000][sr_idx],
            2 => [22050, 24000, 16000][sr_idx],
            _ => [11025, 12000, 8000][sr_idx],
        };
        Some(Self { version, layer, bitrate_kbps, sample_rate, padding: b[2] & 0x02 != 0 })
    }

    fn samples_per_frame(&self) -> u32 {
        match (self.layer, self.version) {
            (1, _) => 384,
            (2, _) => 1152,
            (_, 1) => 1152,
            _ => 576,
        }
    }

    fn frame_length(&self) -> u64 {
        let br = u64::from(self.bitrate_kbps) * 1000;
        let sr = u64::from(self.sample_rate);
        let pad = u64::from(self.padding);
        match (self.layer, self.version) {
            (1, _) => (12 * br / sr + pad) * 4,
            (3, v) if v != 1 => 72 * br / sr + pad,
            _ => 144 * br / sr + pad,
        }
    }
}

/// Finds the first MPEG frame after `start` whose header is valid and whose successor (or the end of the
/// file) is where its length says, like TagLib's `firstFrameOffset` with `checkLength`.
fn first_frame<R: Read + Seek>(r: &mut R, start: u64, file_len: u64) -> Option<(u64, MpegHeader)> {
    const CHUNK: usize = 64 * 1024;
    let mut pos = start;
    let limit = file_len.min(start.saturating_add(16 * 1024 * 1024));
    while pos + 4 <= limit {
        let n = ((limit - pos) as usize).min(CHUNK + 3);
        let mut buf = vec![0u8; n];
        if !read_at(r, pos, &mut buf) {
            return None;
        }
        for i in 0..n.saturating_sub(3) {
            if buf[i] != 0xFF {
                continue;
            }
            let Some(h) = MpegHeader::parse([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]) else { continue };
            let at = pos + i as u64;
            // TagLib's `checkLength`: the next frame's header must be readable and consistent; a frame whose
            // successor would lie past the end of the file is not a first frame (a one-frame MP3 has no audio
            // properties in Navidrome, measured).
            let next = at + h.frame_length();
            if next + 4 > file_len {
                continue;
            }
            let mut nb = [0u8; 4];
            if read_at(r, next, &mut nb) {
                if let Some(nh) = MpegHeader::parse(nb) {
                    if nh.version == h.version && nh.layer == h.layer && nh.sample_rate == h.sample_rate {
                        return Some((at, h));
                    }
                }
            }
        }
        pos += CHUNK as u64;
    }
    None
}

/// How much junk before an MPEG file's first frame is searched for its ID3v2 tag (as the tags' reader does).
const MAX_JUNK: u64 = 4 * 1024 * 1024;

/// Where an MPEG file's ID3v2 tag is for this server's scanner: at its start, else anywhere before its first frame. Not
/// Navidrome's: it reads no tag behind zeroes or junk (measured), and then asks for no picture there either.
pub fn mpeg_id3v2_offset<R: Read + Seek>(r: &mut R, file_len: u64) -> Option<u64> {
    let mut head = [0u8; 3];
    if read_at(r, 0, &mut head) && &head == b"ID3" {
        return Some(0);
    }
    let end = first_frame(r, 0, file_len).map_or(file_len, |(at, _)| at).min(MAX_JUNK);
    let mut junk = vec![0u8; usize::try_from(end).ok()?];
    if !read_at(r, 0, &mut junk) {
        return None;
    }
    junk.windows(3).position(|bytes| bytes == b"ID3").map(|at| at as u64)
}

fn mpeg_first_frame<R: Read + Seek>(r: &mut R, file_len: u64) -> Option<(u64, MpegHeader)> {
    // Skip an ID3v2 tag at the start.
    let mut start = 0u64;
    let mut h = [0u8; 10];
    if read_at(r, 0, &mut h) && &h[0..3] == b"ID3" && h[6..10].iter().all(|&b| b < 0x80) {
        let size = (u64::from(h[6]) << 21) | (u64::from(h[7]) << 14) | (u64::from(h[8]) << 7) | u64::from(h[9]);
        start = 10 + size + if h[5] & 0x10 != 0 { 10 } else { 0 };
    }
    first_frame(r, start, file_len)
}

/// What TagLib 2's MPEG reader, which also reads ADTS (`.aac`), reports for an ADTS stream: the first frame's
/// sample rate and channel configuration, and neither a bit rate nor a length (an ADTS header has no bit rate
/// and there is no Xing header). Measured with the frozen Navidrome: 44.1 kHz mono, stereo and 5.1 streams
/// give 1, 2 and 6 channels, 0 kbps, 0 s, codec `AAC`, no bit depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdtsProps {
    pub sample_rate: i32,
    pub channels: i32,
}

const ADTS_SAMPLE_RATES: [i32; 13] = [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000, 7_350];

/// An ADTS header: (sample-rate index, channel configuration, frame length).
fn adts_header(b: [u8; 7]) -> Option<(usize, u8, u64)> {
    // 12-bit sync, then the MPEG ID bit, and a layer of 0.
    if b[0] != 0xFF || b[1] & 0xF6 != 0xF0 {
        return None;
    }
    let sfi = usize::from((b[2] >> 2) & 0x0F);
    let channels = ((b[2] & 0x01) << 2) | (b[3] >> 6);
    let frame_length = (u64::from(b[3] & 0x03) << 11) | (u64::from(b[4]) << 3) | u64::from(b[5] >> 5);
    (sfi < ADTS_SAMPLE_RATES.len() && frame_length >= 7).then_some((sfi, channels, frame_length))
}

/// [`AdtsProps`] of the first ADTS frame after a leading ID3v2 tag whose successor is a matching ADTS header
/// (TagLib's `checkLength`), within the first 16 MiB.
pub fn adts_props<R: Read + Seek>(r: &mut R, file_len: u64) -> Option<AdtsProps> {
    const CHUNK: usize = 64 * 1024;
    let mut start = 0u64;
    let mut h = [0u8; 10];
    if read_at(r, 0, &mut h) && &h[0..3] == b"ID3" && h[6..10].iter().all(|&b| b < 0x80) {
        let size = (u64::from(h[6]) << 21) | (u64::from(h[7]) << 14) | (u64::from(h[8]) << 7) | u64::from(h[9]);
        start = 10 + size + if h[5] & 0x10 != 0 { 10 } else { 0 };
    }
    let limit = file_len.min(start.saturating_add(16 * 1024 * 1024));
    let mut pos = start;
    while pos + 7 <= limit {
        let n = ((limit - pos) as usize).min(CHUNK + 6);
        let mut buf = vec![0u8; n];
        if !read_at(r, pos, &mut buf) {
            return None;
        }
        for i in 0..n.saturating_sub(6) {
            if buf[i] != 0xFF {
                continue;
            }
            let Some((sfi, channels, len)) = adts_header(buf[i..i + 7].try_into().unwrap_or([0; 7])) else { continue };
            let next = pos + i as u64 + len;
            let mut nb = [0u8; 7];
            if next + 7 <= file_len && read_at(r, next, &mut nb) && adts_header(nb).is_some_and(|(s, c, _)| s == sfi && c == channels) {
                return Some(AdtsProps { sample_rate: ADTS_SAMPLE_RATES[sfi], channels: i32::from(channels) });
            }
        }
        pos += CHUNK as u64;
    }
    None
}

/// The first frame's bit rate: TagLib's MPEG bit rate when there is no Xing/Info/VBRI header (it assumes a
/// constant bit rate rather than averaging over the file).
pub fn mpeg_first_frame_kbps<R: Read + Seek>(r: &mut R, file_len: u64) -> Option<i32> {
    mpeg_first_frame(r, file_len).map(|(_, h)| i32::try_from(h.bitrate_kbps).unwrap_or(i32::MAX))
}

pub fn mpeg_xing_props<R: Read + Seek>(r: &mut R, file_len: u64) -> Option<XingProps> {
    let (at, header) = mpeg_first_frame(r, file_len)?;
    let len = header.frame_length().min(4096) as usize;
    let mut frame = vec![0u8; len];
    if !read_at(r, at, &mut frame) {
        return None;
    }
    let find = |pat: &[u8]| frame.windows(pat.len()).position(|w| w == pat);
    let be32 = |i: usize| -> Option<u32> { frame.get(i..i + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]])) };
    let (frames, size) = if let Some(off) = find(b"Xing").or_else(|| find(b"Info")) {
        if frame.len() < off + 16 || frame[off + 7] & 0x03 != 0x03 {
            return None;
        }
        (be32(off + 8)?, be32(off + 12)?)
    } else {
        let off = find(b"VBRI")?;
        if frame.len() < off + 32 {
            return None;
        }
        (be32(off + 14)?, be32(off + 10)?)
    };
    if frames == 0 || size == 0 {
        return None;
    }
    let time_per_frame = f64::from(header.samples_per_frame()) * 1000.0 / f64::from(header.sample_rate);
    let length = time_per_frame * f64::from(frames);
    Some(XingProps { length_ms: round_half_up(length).max(0) as u64, bit_rate: round_half_up(f64::from(size) * 8.0 / length) })
}
