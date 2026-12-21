//! Pure-Rust audio parser tests (DFF, DSF, WMA/ASF, TAK, TTA, ID3/TIPL/SYLT),
//! corrupt/boundary safety tests, walker/symlink security tests, and read-only `scan-compare` invariance tests.

use std::ffi::OsString;
use std::fs;
use std::io::Cursor;
use std::path::Path;

use rusqlite::Connection;
use sha2::{Digest, Sha256};
use sonus_server::scanner::cli::{CMD_SCAN_COMPARE, run};
use sonus_server::scanner::config::{FolderIdStyle, ScannerConfig};
use sonus_server::scanner::tags::{RawTags, expand_id3_genre, extract_from_path, extract_from_reader, parse_lyrics, parse_tipl, parse_tuple};
use sonus_server::scanner::walk::{is_dot_entry, is_ignored_entry, walk_library, walks_into};

#[test]
fn a_scan_walks_into_folders_of_the_library_that_it_does_not_skip() {
    let dir = std::env::temp_dir().join(format!("sonus-walks-into-{}", sonus_server::id::random_hex(6).unwrap()));
    let music = dir.join("music");
    fs::create_dir_all(music.join("Artist")).unwrap();
    fs::create_dir_all(dir.join("data")).unwrap();
    // there or not (yet), the library's own folder included
    for inside in ["", "Artist", "Artist/copies", "copies/deep", "...copies"] {
        assert!(walks_into(&music, &music.join(inside), true), "{inside:?}");
    }
    assert!(walks_into(&music, &dir.join("data").join("..").join("music").join("Artist"), true), "links and dots resolved");
    // beside it, a name that only starts the same, above it
    for outside in ["data/sonus-renditions", "music-copies", "data", "", "music/../music-copies"] {
        assert!(!walks_into(&music, &dir.join(outside), true), "{outside:?}");
    }
    // what a scan skips: hidden folders (unless the settings say so), the NAS's own
    assert!(!walks_into(&music, &music.join(".sonus/copies"), true));
    assert!(walks_into(&music, &music.join(".sonus/copies"), false));
    assert!(!walks_into(&music, &music.join("@eaDir/copies"), false));
    // ... and what .ndignore files keep from it: all of a folder, not some of its files
    fs::create_dir_all(music.join("kept/copies")).unwrap();
    fs::write(music.join("kept/.ndignore"), "*.flac\n").unwrap();
    assert!(walks_into(&music, &music.join("kept/copies"), true), "the Ogg files would still come in");
    fs::write(music.join("kept/.ndignore"), "").unwrap();
    assert!(!walks_into(&music, &music.join("kept/copies"), true));
    fs::write(music.join(".ndignore"), "/made-later\n").unwrap();
    assert!(!walks_into(&music, &music.join("made-later"), true));
    assert!(walks_into(&music, &music.join("Artist"), true));
    fs::remove_file(music.join(".ndignore")).unwrap();
    #[cfg(unix)]
    {
        // a link out of the library: Navidrome follows it; and a link into it
        std::os::unix::fs::symlink(dir.join("data"), music.join("link")).unwrap();
        assert!(walks_into(&music, &music.join("link/copies"), true));
        std::os::unix::fs::symlink(&music, dir.join("data/to-music")).unwrap();
        assert!(walks_into(&music, &dir.join("data/to-music/copies"), true));
    }
    fs::remove_dir_all(&dir).ok();
}

// --- Helpers to build minimal valid binary audio containers in-memory (no external files) ---

fn syncsafe(n: u32) -> [u8; 4] {
    [((n >> 21) & 0x7f) as u8, ((n >> 14) & 0x7f) as u8, ((n >> 7) & 0x7f) as u8, (n & 0x7f) as u8]
}

fn id3v24_text_frame(id: &[u8; 4], text: &str) -> Vec<u8> {
    let mut payload = vec![3u8]; // UTF-8
    payload.extend_from_slice(text.as_bytes());
    let mut out = Vec::new();
    out.extend_from_slice(id);
    out.extend_from_slice(&syncsafe(payload.len() as u32));
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&payload);
    out
}

fn id3v24_txxx_frame(desc: &str, val: &str) -> Vec<u8> {
    let mut payload = vec![3u8];
    payload.extend_from_slice(desc.as_bytes());
    payload.push(0);
    payload.extend_from_slice(val.as_bytes());
    let mut out = Vec::new();
    out.extend_from_slice(b"TXXX");
    out.extend_from_slice(&syncsafe(payload.len() as u32));
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&payload);
    out
}

fn id3v24_apic_frame() -> Vec<u8> {
    let mut payload = vec![0u8]; // Latin-1
    payload.extend_from_slice(b"image/jpeg\0");
    payload.push(3); // CoverFront
    payload.push(0); // empty desc
    payload.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10]); // tiny JPEG header
    let mut out = Vec::new();
    out.extend_from_slice(b"APIC");
    out.extend_from_slice(&syncsafe(payload.len() as u32));
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&payload);
    out
}

fn build_id3v24(frames: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = frames.iter().flat_map(|f| f.iter().copied()).collect();
    let mut tag = Vec::with_capacity(10 + body.len());
    tag.extend_from_slice(b"ID3");
    tag.extend_from_slice(&[4, 0, 0]); // v2.4.0, no flags
    tag.extend_from_slice(&syncsafe(body.len() as u32));
    tag.extend_from_slice(&body);
    tag
}

fn dff_chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + payload.len() + 1);
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0); // DSDIFF even-byte alignment pad
    }
    out
}

fn build_dff_uncompressed(sample_rate: u32, channels: u16, dsd_bytes: usize, id3: Option<&[u8]>, diin: Option<(&str, &str)>) -> Vec<u8> {
    let mut prop_body = Vec::new();
    prop_body.extend_from_slice(b"SND ");
    prop_body.extend_from_slice(&dff_chunk(b"FS  ", &sample_rate.to_be_bytes()));
    let mut chnl = Vec::new();
    chnl.extend_from_slice(&channels.to_be_bytes());
    for _ in 0..channels {
        chnl.extend_from_slice(b"SLFT");
    }
    prop_body.extend_from_slice(&dff_chunk(b"CHNL", &chnl));
    prop_body.extend_from_slice(&dff_chunk(b"CMPR", b"DSD \x0enot compressed"));

    let mut children = Vec::new();
    children.extend_from_slice(&dff_chunk(b"FVER", &[1, 5, 0, 0]));
    children.extend_from_slice(&dff_chunk(b"PROP", &prop_body));
    children.extend_from_slice(&dff_chunk(b"DSD ", &vec![0x69u8; dsd_bytes]));

    if let Some((artist, title)) = diin {
        let mut diin_body = Vec::new();
        let mut diar = (artist.len() as u32).to_be_bytes().to_vec();
        diar.extend_from_slice(artist.as_bytes());
        let mut diti = (title.len() as u32).to_be_bytes().to_vec();
        diti.extend_from_slice(title.as_bytes());
        diin_body.extend_from_slice(&dff_chunk(b"DIAR", &diar));
        diin_body.extend_from_slice(&dff_chunk(b"DITI", &diti));
        children.extend_from_slice(&dff_chunk(b"DIIN", &diin_body));
    }

    if let Some(id3_bytes) = id3 {
        children.extend_from_slice(&dff_chunk(b"ID3 ", id3_bytes));
    }

    let mut out = Vec::new();
    out.extend_from_slice(b"FRM8");
    out.extend_from_slice(&((4 + children.len()) as u64).to_be_bytes());
    out.extend_from_slice(b"DSD ");
    out.extend_from_slice(&children);
    out
}

fn build_dff_dst(sample_rate: u32, channels: u16, num_frames: u32, frame_rate: u16, id3: &[u8]) -> Vec<u8> {
    let mut prop_body = Vec::new();
    prop_body.extend_from_slice(b"SND ");
    prop_body.extend_from_slice(&dff_chunk(b"FS  ", &sample_rate.to_be_bytes()));
    let mut chnl = channels.to_be_bytes().to_vec();
    for _ in 0..channels {
        chnl.extend_from_slice(b"SLFT");
    }
    prop_body.extend_from_slice(&dff_chunk(b"CHNL", &chnl));
    prop_body.extend_from_slice(&dff_chunk(b"CMPR", b"DST \x0bDST Encoded"));

    let mut frte = Vec::new();
    frte.extend_from_slice(&num_frames.to_be_bytes());
    frte.extend_from_slice(&frame_rate.to_be_bytes());
    let mut dst_body = dff_chunk(b"FRTE", &frte);
    dst_body.extend_from_slice(&dff_chunk(b"DSTF", &[0u8; 64]));

    let mut children = Vec::new();
    children.extend_from_slice(&dff_chunk(b"PROP", &prop_body));
    children.extend_from_slice(&dff_chunk(b"DST ", &dst_body));
    children.extend_from_slice(&dff_chunk(b"ID3 ", id3));

    let mut out = Vec::new();
    out.extend_from_slice(b"FRM8");
    out.extend_from_slice(&((4 + children.len()) as u64).to_be_bytes());
    out.extend_from_slice(b"DSD ");
    out.extend_from_slice(&children);
    out
}

fn build_dsf(sample_rate: u32, channels: u32, sample_count: u64, id3: Option<&[u8]>) -> Vec<u8> {
    let data_bytes = 64usize;
    let data_chunk_size = (12 + data_bytes) as u64;
    let metadata_offset = if id3.is_some() { 28 + 52 + data_chunk_size } else { 0 };
    let total_size = 28 + 52 + data_chunk_size + id3.map_or(0, |b| b.len() as u64);

    let mut out = Vec::new();
    // DSD chunk (28 bytes)
    out.extend_from_slice(b"DSD ");
    out.extend_from_slice(&28u64.to_le_bytes());
    out.extend_from_slice(&total_size.to_le_bytes());
    out.extend_from_slice(&metadata_offset.to_le_bytes());
    // fmt chunk (52 bytes)
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&52u64.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // format version
    out.extend_from_slice(&0u32.to_le_bytes()); // DSD raw
    out.extend_from_slice(&2u32.to_le_bytes()); // stereo
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // bits per sample
    out.extend_from_slice(&sample_count.to_le_bytes());
    out.extend_from_slice(&4096u32.to_le_bytes()); // block size
    out.extend_from_slice(&0u32.to_le_bytes());
    // data chunk
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_chunk_size.to_le_bytes());
    out.extend_from_slice(&vec![0x69u8; data_bytes]);
    if let Some(tag) = id3 {
        out.extend_from_slice(tag);
    }
    out
}

fn utf16le_nul(s: &str) -> Vec<u8> {
    let mut v: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
    v.extend_from_slice(&[0, 0]);
    v
}

fn build_asf(format_tag: u16, sample_rate: u32, channels: u16, bit_depth: u16, duration_ms: u64) -> Vec<u8> {
    let mut objects = Vec::new();

    // 1. File Properties Object
    let mut fp = vec![0u8; 80];
    let play_100ns = (duration_ms + 500) * 10_000;
    fp[40..48].copy_from_slice(&play_100ns.to_le_bytes());
    fp[56..64].copy_from_slice(&500u64.to_le_bytes()); // preroll 500ms
    objects.extend_from_slice(&[0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65]);
    objects.extend_from_slice(&((24 + fp.len()) as u64).to_le_bytes());
    objects.extend_from_slice(&fp);

    // 2. Stream Properties Object (Audio Media)
    let mut sp = vec![0u8; 54 + 18];
    sp[0..16].copy_from_slice(&[0x40, 0x9E, 0x69, 0xF8, 0x4D, 0x5B, 0xCF, 0x11, 0xA8, 0xFD, 0x00, 0x80, 0x5F, 0x5C, 0x44, 0x2B]);
    sp[40..44].copy_from_slice(&18u32.to_le_bytes());
    sp[54..56].copy_from_slice(&format_tag.to_le_bytes());
    sp[56..58].copy_from_slice(&channels.to_le_bytes());
    sp[58..62].copy_from_slice(&sample_rate.to_le_bytes());
    sp[62..66].copy_from_slice(&16_000u32.to_le_bytes()); // 128 kbps
    sp[68..70].copy_from_slice(&bit_depth.to_le_bytes());
    objects.extend_from_slice(&[0x91, 0x07, 0xDC, 0xB7, 0xB7, 0xA9, 0xCF, 0x11, 0x8E, 0xE6, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65]);
    objects.extend_from_slice(&((24 + sp.len()) as u64).to_le_bytes());
    objects.extend_from_slice(&sp);

    // 3. Content Description Object
    let title = utf16le_nul("WMA Song");
    let author = utf16le_nul("WMA Artist");
    let mut cd = Vec::new();
    cd.extend_from_slice(&(title.len() as u16).to_le_bytes());
    cd.extend_from_slice(&(author.len() as u16).to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&title);
    cd.extend_from_slice(&author);
    objects.extend_from_slice(&[0x33, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C]);
    objects.extend_from_slice(&((24 + cd.len()) as u64).to_le_bytes());
    objects.extend_from_slice(&cd);

    // 4. Extended Content Description Object
    let mut ext = Vec::new();
    ext.extend_from_slice(&4u16.to_le_bytes()); // 4 descriptors
    for (k, dt, val) in [
        ("WM/AlbumTitle", 0u16, utf16le_nul("WMA Album")),
        ("WM/TrackNumber", 0u16, utf16le_nul("3/10")),
        ("WM/IsCompilation", 2u16, 1u32.to_le_bytes().to_vec()),
        ("WM/Picture", 1u16, vec![3, 0, 0, 0, 0xFF, 0xD8]),
    ] {
        let kb = utf16le_nul(k);
        ext.extend_from_slice(&(kb.len() as u16).to_le_bytes());
        ext.extend_from_slice(&kb);
        ext.extend_from_slice(&dt.to_le_bytes());
        ext.extend_from_slice(&(val.len() as u16).to_le_bytes());
        ext.extend_from_slice(&val);
    }
    objects.extend_from_slice(&[0x40, 0xA4, 0xD0, 0xD2, 0x07, 0xE3, 0xD2, 0x11, 0x97, 0xF0, 0x00, 0xA0, 0xC9, 0x5E, 0xA8, 0x50]);
    objects.extend_from_slice(&((24 + ext.len()) as u64).to_le_bytes());
    objects.extend_from_slice(&ext);

    let mut out = Vec::new();
    out.extend_from_slice(&sonus_server::scanner::tags::asf::ASF_HEADER_GUID);
    out.extend_from_slice(&((30 + objects.len()) as u64).to_le_bytes());
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&[1, 2]);
    out.extend_from_slice(&objects);
    out
}

fn build_ape_v2(items: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (k, v, item_type) in items {
        body.extend_from_slice(&(v.len() as u32).to_le_bytes());
        body.extend_from_slice(&((item_type & 3) << 1).to_le_bytes());
        body.extend_from_slice(k.as_bytes());
        body.push(0);
        body.extend_from_slice(v);
    }
    let tag_size = (body.len() + 32) as u32;
    let mut footer = Vec::with_capacity(32);
    footer.extend_from_slice(b"APETAGEX");
    footer.extend_from_slice(&2000u32.to_le_bytes());
    footer.extend_from_slice(&tag_size.to_le_bytes());
    footer.extend_from_slice(&(items.len() as u32).to_le_bytes());
    footer.extend_from_slice(&0u32.to_le_bytes()); // footer flags
    footer.extend_from_slice(&[0u8; 8]);
    body.extend_from_slice(&footer);
    body
}

fn build_tak(sample_rate: u32, bit_depth: u32, channels: u32, samples: u64, ape: &[u8]) -> Vec<u8> {
    let mut bits = [0u8; 10];
    let mut bit_pos = 0usize;
    let mut write_bits = |val: u64, count: usize| {
        for i in 0..count {
            if ((val >> i) & 1) != 0 {
                bits[bit_pos / 8] |= 1 << (bit_pos % 8);
            }
            bit_pos += 1;
        }
    };
    write_bits(2, 6); // codec
    write_bits(2, 4); // profile
    write_bits(1, 4); // frame_size
    write_bits(samples, 35);
    write_bits(0, 3); // data_type
    write_bits(u64::from(sample_rate - 6000), 18);
    write_bits(u64::from(bit_depth - 8), 5);
    write_bits(u64::from(channels - 1), 4);

    let mut out = Vec::new();
    out.extend_from_slice(b"tBaK");
    // StreamInfo block (id=1, size=13 = 10 + 3 CRC)
    out.extend_from_slice(&[0x01, 13, 0, 0]);
    out.extend_from_slice(&bits);
    out.extend_from_slice(&[0, 0, 0]);
    // End of metadata block (id=0, size=0)
    out.extend_from_slice(&[0x00, 0, 0, 0]);
    // Audio payload
    out.extend_from_slice(&vec![0u8; 10_000]);
    out.extend_from_slice(ape);
    out
}

fn build_tta(sample_rate: u32, bit_depth: u16, channels: u16, samples: u32, id3: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(id3);
    out.extend_from_slice(b"TTA1");
    out.extend_from_slice(&1u16.to_le_bytes()); // format
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&bit_depth.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&samples.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // crc
    out.extend_from_slice(&vec![0u8; 12_000]);
    out
}

// ============================================================================
// 1. Port of adapters/gotaglib/gotaglib_test.go unit tests
// ============================================================================

#[test]
fn gotaglib_parse_tipl_tuple_lyrics_and_genre() {
    let mut tags = RawTags::new();
    tags.insert("tipl".into(), vec!["arranger Andrew Powell DJ-mix François Kevorkian DJ-mix Jane Doe engineer Chris Blair".into()]);
    parse_tipl(&mut tags);
    assert_eq!(tags["arranger"], vec!["Andrew Powell"]);
    assert_eq!(tags["engineer"], vec!["Chris Blair"]);
    assert_eq!(tags["djmixer"], vec!["François Kevorkian", "Jane Doe"]);

    let mut t2 = RawTags::new();
    t2.insert("tipl".into(), vec!["engineer Pat Stapley producer engineer Chris Blair".into()]);
    parse_tipl(&mut t2);
    assert!(!t2.contains_key("producer"), "roles without names are discarded");
    assert_eq!(t2["engineer"], vec!["Pat Stapley", "Chris Blair"]);

    let mut t3 = RawTags::new();
    t3.insert("tipl".into(), vec![String::new()]);
    parse_tipl(&mut t3);
    assert!(t3.is_empty());

    // parse_tuple & parse_lyrics
    let mut t4 = RawTags::new();
    t4.insert("tracknumber".into(), vec!["2/10".into()]);
    t4.insert("lyrics".into(), vec!["Hello".into()]);
    parse_tuple(&mut t4, "track");
    parse_lyrics(&mut t4);
    assert_eq!(t4["tracknumber"], vec!["2"]);
    assert_eq!(t4["tracktotal"], vec!["10"]);
    assert_eq!(t4["lyrics:xxx"], vec!["Hello"]);
    assert!(!t4.contains_key("lyrics"));

    // ID3v2 TCON numeric genre expansion
    assert_eq!(expand_id3_genre("(17)"), vec!["Rock"]);
    assert_eq!(expand_id3_genre("8"), vec!["Jazz"]);
    assert_eq!(expand_id3_genre("(17)Rock"), vec!["Rock"]);
    // TagLib keeps RX and CR as they are (updateGenre, asProperties).
    assert_eq!(expand_id3_genre("(RX)Synthwave"), vec!["RX", "Synthwave"]);

    // Non-existent file returns error
    assert!(extract_from_path(Path::new("non_existent_sonus_scanner_file.ogg")).is_err());
}

// ============================================================================
// 2. Pure-Rust Custom Parser Tests: DFF, DSF, WMA/ASF, TAK, TTA
// ============================================================================

#[test]
fn dff_uncompressed_dst_and_diin_fallback() {
    let id3 = build_id3v24(&[
        id3v24_text_frame(b"TIT2", "DSD Nocturne"),
        id3v24_text_frame(b"TPE1", "Sakamoto"),
        id3v24_text_frame(b"TALB", "HiRes Master"),
        id3v24_text_frame(b"TRCK", "1/8"),
        id3v24_txxx_frame("REPLAYGAIN_TRACK_GAIN", "-4.50 dB"),
        id3v24_apic_frame(),
    ]);
    // 2.00s of stereo DSD64 (2822400 Hz * 2 ch / 8 bits = 705600 bytes/sec * 2 = 1411200 bytes)
    let dff_bytes = build_dff_uncompressed(2_822_400, 2, 1_411_200, Some(&id3), None);
    let len = dff_bytes.len() as u64;
    let info = extract_from_reader(&mut Cursor::new(&dff_bytes), "dff", len).unwrap();
    assert_eq!(info.audio_properties.sample_rate, 2_822_400);
    assert_eq!(info.audio_properties.channels, 2);
    assert_eq!(info.audio_properties.bit_depth, 1);
    assert_eq!(info.audio_properties.duration_ms, 2000);
    // go-taglib truncates DSDIFF's bit rate (2822400 Hz stereo: 5644, measured with the frozen Navidrome
    // reading .dff through a mime_types.yaml overlay); DSF rounds it (5645).
    assert_eq!(info.audio_properties.bit_rate, 5644);
    assert!(info.has_picture);
    assert_eq!(info.tags["tit2"], vec!["DSD Nocturne"]);
    assert_eq!(info.tags["tracknumber"], vec!["1"]);
    assert_eq!(info.tags["tracktotal"], vec!["8"]);
    assert_eq!(info.tags["replaygain_track_gain"], vec!["-4.50 dB"]);

    // DIIN fallback when no ID3 chunk exists
    let dff_diin = build_dff_uncompressed(5_644_800, 2, 1_411_200, None, Some(("DIIN Artist", "DIIN Title")));
    let len2 = dff_diin.len() as u64;
    let info2 = extract_from_reader(&mut Cursor::new(&dff_diin), "dff", len2).unwrap();
    assert_eq!(info2.audio_properties.sample_rate, 5_644_800);
    assert_eq!(info2.audio_properties.duration_ms, 1000);
    assert_eq!(info2.tags["artist"], vec!["DIIN Artist"]);
    assert_eq!(info2.tags["title"], vec!["DIIN Title"]);

    // DST compressed DFF with FRTE (300 frames @ 75 fps = 4.00s)
    let dff_dst = build_dff_dst(2_822_400, 2, 300, 75, &id3);
    let len3 = dff_dst.len() as u64;
    let info3 = extract_from_reader(&mut Cursor::new(&dff_dst), "dff", len3).unwrap();
    assert_eq!(info3.audio_properties.duration_ms, 4000);
    assert_eq!(info3.tags["tit2"], vec!["DSD Nocturne"]);
}

#[test]
fn dsf_parser_extracts_properties_and_id3() {
    let id3 = build_id3v24(&[id3v24_text_frame(b"TIT2", "DSF Dawn"), id3v24_text_frame(b"TPE1", "Studio A"), id3v24_apic_frame()]);
    let bytes = build_dsf(2_822_400, 2, 5_644_800, Some(&id3));
    let len = bytes.len() as u64;
    let info = extract_from_reader(&mut Cursor::new(&bytes), "dsf", len).unwrap();
    assert_eq!(info.audio_properties.sample_rate, 2_822_400);
    assert_eq!(info.audio_properties.channels, 2);
    assert_eq!(info.audio_properties.bit_depth, 1);
    assert_eq!(info.audio_properties.duration_ms, 2000);
    assert_eq!(info.audio_properties.bit_rate, 5645);
    assert!(info.has_picture);
    assert_eq!(info.tags["tit2"], vec!["DSF Dawn"]);

    // DSF with metadata_offset = 0
    let bare = build_dsf(2_822_400, 2, 2_822_400, None);
    let bare_len = bare.len() as u64;
    let info_bare = extract_from_reader(&mut Cursor::new(&bare), "dsf", bare_len).unwrap();
    assert_eq!(info_bare.audio_properties.duration_ms, 1000);
    assert!(!info_bare.has_picture);
}

#[test]
fn asf_wma_parser_extracts_codecs_and_tags() {
    for (tag_code, want_codec) in [(0x0161, "WMA2"), (0x0162, "WMA9Pro"), (0x0163, "WMA9Lossless")] {
        let bytes = build_asf(tag_code, 44_100, 2, 16, 3000);
        let len = bytes.len() as u64;
        let info = extract_from_reader(&mut Cursor::new(&bytes), "wma", len).unwrap();
        assert_eq!(info.audio_properties.codec, want_codec);
        assert_eq!(info.audio_properties.sample_rate, 44_100);
        assert_eq!(info.audio_properties.channels, 2);
        assert_eq!(info.audio_properties.bit_depth, 16);
        assert_eq!(info.audio_properties.duration_ms, 3000);
        assert_eq!(info.audio_properties.bit_rate, 128);
        assert!(info.has_picture);
        assert_eq!(info.tags["title"], vec!["WMA Song"]);
        assert_eq!(info.tags["author"], vec!["WMA Artist"]);
        assert_eq!(info.tags["wm/albumtitle"], vec!["WMA Album"]);
        assert_eq!(info.tags["tracknumber"], vec!["3"]);
        assert_eq!(info.tags["tracktotal"], vec!["10"]);
        assert_eq!(info.tags["wm/iscompilation"], vec!["1"]);
    }
}

#[test]
fn tak_and_tta_parsers_extract_properties_and_tags() {
    let ape = build_ape_v2(&[
        ("Title", b"TAK Track", 0),
        ("Artist", b"Artist One\0Artist Two", 0),
        ("Track", b"4/12", 0),
        ("Cover Art (Front)", b"cover.jpg\0\xFF\xD8", 1),
    ]);
    let tak = build_tak(44_100, 16, 2, 88_200, &ape);
    let tak_len = tak.len() as u64;
    let info_tak = extract_from_reader(&mut Cursor::new(&tak), "tak", tak_len).unwrap();
    assert_eq!(info_tak.audio_properties.sample_rate, 44_100);
    assert_eq!(info_tak.audio_properties.bit_depth, 16);
    assert_eq!(info_tak.audio_properties.channels, 2);
    assert_eq!(info_tak.audio_properties.duration_ms, 2000);
    assert!(info_tak.has_picture);
    assert_eq!(info_tak.tags["title"], vec!["TAK Track"]);
    assert_eq!(info_tak.tags["artist"], vec!["Artist One", "Artist Two"]);
    assert_eq!(info_tak.tags["tracknumber"], vec!["4"]);
    assert_eq!(info_tak.tags["tracktotal"], vec!["12"]);

    let id3 = build_id3v24(&[id3v24_text_frame(b"TIT2", "TrueAudio Song"), id3v24_text_frame(b"TPE1", "TTA Artist")]);
    let tta = build_tta(48_000, 24, 2, 96_000, &id3);
    let tta_len = tta.len() as u64;
    let info_tta = extract_from_reader(&mut Cursor::new(&tta), "tta", tta_len).unwrap();
    assert_eq!(info_tta.audio_properties.sample_rate, 48_000);
    assert_eq!(info_tta.audio_properties.bit_depth, 24);
    assert_eq!(info_tta.audio_properties.channels, 2);
    assert_eq!(info_tta.audio_properties.duration_ms, 2000);
    assert_eq!(info_tta.tags["tit2"], vec!["TrueAudio Song"]);
}

#[test]
fn corrupt_empty_and_oversized_inputs_never_panic() {
    let garbage = b"not a valid audio container at all 0123456789abcdef";
    for ext in ["mp3", "flac", "m4a", "ogg", "opus", "wav", "aiff", "wma", "ape", "wv", "dsf", "dff", "tak", "tta"] {
        // TagLib (so the frozen Navidrome) imports an empty or garbage MP3, WAV, AIFF, APE or WavPack file with
        // empty audio properties (measured); every other format is refused.
        let lenient = sonus_server::scanner::tags::TAGLIB_LENIENT_EXTENSIONS.contains(&ext);
        for (what, bytes) in [("empty", &[][..]), ("garbage", &garbage[..])] {
            let got = extract_from_reader(&mut Cursor::new(bytes), ext, bytes.len() as u64);
            if lenient {
                let info = got.unwrap_or_else(|e| panic!("{what} .{ext} must be read as TagLib reads it: {e}"));
                assert_eq!(info.audio_properties, Default::default(), "{what} .{ext}");
            } else {
                assert!(got.is_err(), "{what} .{ext}");
            }
        }
    }

    // DFF with absurd 100 GiB chunk size must fail gracefully without allocating
    let mut bomb = Vec::new();
    bomb.extend_from_slice(b"FRM8");
    bomb.extend_from_slice(&u64::MAX.to_be_bytes());
    bomb.extend_from_slice(b"DSD ");
    bomb.extend_from_slice(b"ID3 ");
    bomb.extend_from_slice(&(100u64 * 1024 * 1024 * 1024).to_be_bytes());
    assert!(extract_from_reader(&mut Cursor::new(&bomb), "dff", bomb.len() as u64).is_err());
}

// ============================================================================
// 3. Walker, Ignore Rules, Symlink Containment, and Read-Only scan-compare Tests
// ============================================================================

#[test]
fn walker_dot_rules_ndignore_and_symlink_escape_protection() {
    assert!(is_dot_entry(".hidden"));
    assert!(!is_dot_entry("."));
    assert!(!is_dot_entry(".."));
    assert!(!is_dot_entry("...unhidden_folder"));
    assert!(is_ignored_entry("$Recycle.Bin", true, true));
    assert!(is_ignored_entry("#snapshot", true, true));
    assert!(is_ignored_entry("@eaDir", true, true));
    assert!(is_ignored_entry(".hidden_file.mp3", false, false));
    assert!(!is_ignored_entry(".Hack Sign", true, false));

    let tmp = std::env::temp_dir().join(format!("sonus-walk-test-{}", sonus_server::id::random_hex(6).unwrap()));
    let lib = tmp.join("music");
    let outside = tmp.join("outside");
    fs::create_dir_all(lib.join("Album")).unwrap();
    fs::create_dir_all(lib.join("IgnoredByEmpty")).unwrap();
    fs::create_dir_all(lib.join("...unhidden")).unwrap();
    fs::create_dir_all(lib.join(".hidden")).unwrap();
    fs::create_dir_all(lib.join("#snapshot")).unwrap();
    fs::create_dir_all(&outside).unwrap();

    let dff = build_dff_uncompressed(2_822_400, 2, 705_600, None, Some(("A", "B")));
    fs::write(lib.join("Album/01.dff"), &dff).unwrap();
    fs::write(lib.join("IgnoredByEmpty/.ndignore"), "").unwrap();
    fs::write(lib.join("IgnoredByEmpty/02.dff"), &dff).unwrap();
    fs::write(lib.join("...unhidden/03.dff"), &dff).unwrap();
    fs::write(lib.join(".hidden/04.dff"), &dff).unwrap();
    fs::write(lib.join("#snapshot/05.dff"), &dff).unwrap();
    fs::write(outside.join("secret.dff"), &dff).unwrap();

    // Try creating a symlink escaping library root (may require Developer Mode on Windows)
    let link_path = lib.join("Album/escape.dff");
    #[cfg(unix)]
    let created_link = std::os::unix::fs::symlink(outside.join("secret.dff"), &link_path).is_ok();
    #[cfg(windows)]
    let created_link = std::os::windows::fs::symlink_file(outside.join("secret.dff"), &link_path).is_ok();

    let cfg = ScannerConfig::default();
    let walked = walk_library(&lib, 1, &cfg, FolderIdStyle::Unix).unwrap();
    let found_paths: Vec<String> = walked.folders.iter().flat_map(|f| f.audio_files.iter().map(|a| a.rel_path.clone())).collect();
    assert!(found_paths.contains(&"Album/01.dff".to_string()));
    assert!(found_paths.contains(&"...unhidden/03.dff".to_string()));
    assert!(!found_paths.contains(&"IgnoredByEmpty/02.dff".to_string()));
    assert!(!found_paths.contains(&".hidden/04.dff".to_string()));
    assert!(!found_paths.contains(&"#snapshot/05.dff".to_string()));
    if created_link {
        assert!(!found_paths.contains(&"Album/escape.dff".to_string()), "escaping symlink must be rejected");
        assert!(walked.skipped_symlinks >= 1);
    }

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn an_ndignore_link_is_read_only_when_it_leads_to_a_file_in_the_library() {
    let tmp = std::env::temp_dir().join(format!("sonus-ndignore-link-{}", sonus_server::id::random_hex(6).unwrap()));
    let lib = tmp.join("music");
    let outside = tmp.join("outside");
    for dir in ["In", "Out", "Rules"] {
        fs::create_dir_all(lib.join(dir)).unwrap();
    }
    fs::create_dir_all(&outside).unwrap();
    let dff = build_dff_uncompressed(2_822_400, 2, 705_600, None, Some(("A", "B")));
    fs::write(lib.join("In/01.dff"), &dff).unwrap();
    fs::write(lib.join("Out/02.dff"), &dff).unwrap();
    fs::write(
        lib.join("Rules/skip.txt"),
        "*.dff
",
    )
    .unwrap();
    fs::write(
        outside.join("skip.txt"),
        "*.dff
",
    )
    .unwrap();
    #[cfg(unix)]
    let link = |target: &Path, at: &Path| std::os::unix::fs::symlink(target, at).is_ok();
    #[cfg(windows)]
    let link = |target: &Path, at: &Path| std::os::windows::fs::symlink_file(target, at).is_ok();
    // links need Developer Mode on Windows: without it there is nothing to test
    if !(link(&lib.join("Rules/skip.txt"), &lib.join("In/.ndignore")) && link(&outside.join("skip.txt"), &lib.join("Out/.ndignore"))) {
        let _ = fs::remove_dir_all(&tmp);
        return;
    }
    let walked = walk_library(&lib, 1, &ScannerConfig::default(), FolderIdStyle::Unix).unwrap();
    let found: Vec<String> = walked.folders.iter().flat_map(|f| f.audio_files.iter().map(|a| a.rel_path.clone())).collect();
    assert!(!found.contains(&"In/01.dff".to_string()), "a link to rules inside the library is read, as Go reads it");
    assert!(found.contains(&"Out/02.dff".to_string()), "a link out of the library is not read");
    assert_eq!(walked.symlinks_not_followed, 1);
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn scan_compare_never_writes_to_input_db_or_music_folder() {
    let tmp = std::env::temp_dir().join(format!("sonus-ro-test-{}", sonus_server::id::random_hex(6).unwrap()));
    let db_dir = tmp.join("db");
    let music_dir = tmp.join("music");
    fs::create_dir_all(&db_dir).unwrap();
    fs::create_dir_all(music_dir.join("Solo")).unwrap();

    // Create minimal empty Navidrome-compatible schema DB
    let db_path = db_dir.join("navidrome.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE library (id INTEGER PRIMARY KEY, name TEXT, path TEXT, remote_path TEXT,
                last_scan_at TEXT, updated_at TEXT, created_at TEXT, last_scan_started_at TEXT,
                full_scan_in_progress INTEGER, total_songs INTEGER, total_albums INTEGER,
                total_artists INTEGER, total_folders INTEGER, total_files INTEGER,
                total_missing_files INTEGER, total_size INTEGER, total_duration REAL, default_new_users INTEGER);
             INSERT INTO library VALUES (1,'Music','/m','', '0001-01-01 00:00:00+00:00','0001-01-01 00:00:00+00:00',
                '0001-01-01 00:00:00+00:00','0001-01-01 00:00:00+00:00',0,0,0,0,0,0,0,0,0.0,1);
             CREATE TABLE folder (id TEXT PRIMARY KEY, library_id INTEGER, path TEXT, name TEXT, missing INTEGER,
                parent_id TEXT, num_audio_files INTEGER, num_playlists INTEGER, image_files TEXT,
                images_updated_at TEXT, updated_at TEXT, created_at TEXT, hash TEXT);
             CREATE TABLE tag (id TEXT PRIMARY KEY, tag_name TEXT, tag_value TEXT);
             CREATE TABLE library_tag (tag_id TEXT, library_id INTEGER, album_count INTEGER DEFAULT 0,
                media_file_count INTEGER DEFAULT 0, PRIMARY KEY (tag_id, library_id));
             CREATE TABLE artist (id TEXT PRIMARY KEY, name TEXT, full_text TEXT, biography TEXT,
                small_image_url TEXT, medium_image_url TEXT, large_image_url TEXT, external_url TEXT,
                external_info_updated_at TEXT, order_artist_name TEXT, sort_artist_name TEXT,
                mbz_artist_id TEXT, missing INTEGER, similar_artists TEXT, updated_at TEXT,
                created_at TEXT, average_rating REAL, search_normalized TEXT, uploaded_image TEXT);
             CREATE TABLE library_artist (library_id INTEGER, artist_id TEXT, stats TEXT,
                PRIMARY KEY (library_id, artist_id));
             CREATE TABLE album (id TEXT PRIMARY KEY, name TEXT, embed_art_path TEXT, album_artist TEXT,
                min_year INTEGER, max_year INTEGER, compilation INTEGER, song_count INTEGER, duration REAL,
                genre TEXT, created_at TEXT, updated_at TEXT, full_text TEXT, album_artist_id TEXT,
                size INTEGER, description TEXT, small_image_url TEXT, medium_image_url TEXT,
                large_image_url TEXT, external_url TEXT, external_info_updated_at TEXT, date TEXT,
                min_original_year INTEGER, max_original_year INTEGER, original_date TEXT, release_date TEXT,
                releases INTEGER, order_album_name TEXT, order_album_artist_name TEXT, sort_album_name TEXT,
                sort_album_artist_name TEXT, catalog_num TEXT, comment TEXT, mbz_album_id TEXT,
                mbz_album_artist_id TEXT, mbz_album_type TEXT, mbz_album_comment TEXT, discs TEXT,
                library_id INTEGER, imported_at TEXT, missing INTEGER, mbz_release_group_id TEXT,
                tags TEXT, participants TEXT, folder_ids TEXT, explicit_status TEXT, average_rating REAL,
                search_participants TEXT, search_normalized TEXT, rg_album_gain REAL, rg_album_peak REAL);
             CREATE TABLE album_artists (album_id TEXT, artist_id TEXT, role TEXT, sub_role TEXT,
                PRIMARY KEY (artist_id, album_id, role, sub_role));
             CREATE TABLE album_tags (album_id TEXT, tag_id TEXT, PRIMARY KEY (album_id, tag_id));
             CREATE TABLE media_file (id TEXT PRIMARY KEY, path TEXT, title TEXT, album TEXT, artist TEXT,
                artist_id TEXT, album_artist TEXT, album_id TEXT, has_cover_art INTEGER, track_number INTEGER,
                disc_number INTEGER, year INTEGER, size INTEGER, suffix TEXT, duration REAL, bit_rate INTEGER,
                genre TEXT, compilation INTEGER, created_at TEXT, updated_at TEXT, full_text TEXT,
                album_artist_id TEXT, date TEXT, original_year INTEGER, original_date TEXT, release_year INTEGER,
                release_date TEXT, order_album_name TEXT, order_album_artist_name TEXT, order_artist_name TEXT,
                sort_album_name TEXT, sort_artist_name TEXT, sort_album_artist_name TEXT, sort_title TEXT,
                disc_subtitle TEXT, catalog_num TEXT, comment TEXT, order_title TEXT, mbz_recording_id TEXT,
                mbz_album_id TEXT, mbz_artist_id TEXT, mbz_album_artist_id TEXT, mbz_album_type TEXT,
                mbz_album_comment TEXT, mbz_release_track_id TEXT, channels INTEGER, lyrics TEXT,
                sample_rate INTEGER, library_id INTEGER, folder_id TEXT, pid TEXT, missing INTEGER,
                mbz_release_group_id TEXT, tags TEXT, participants TEXT, explicit_status TEXT,
                birth_time TEXT, rg_album_gain REAL, rg_album_peak REAL, rg_track_gain REAL,
                rg_track_peak REAL, average_rating REAL, search_participants TEXT, search_normalized TEXT,
                codec TEXT, probe_data TEXT, bpm INTEGER, bit_depth INTEGER);
             CREATE TABLE media_file_artists (media_file_id TEXT, artist_id TEXT, role TEXT, sub_role TEXT,
                PRIMARY KEY (artist_id, media_file_id, role, sub_role));
             CREATE TABLE media_file_tags (media_file_id TEXT, tag_id TEXT, PRIMARY KEY (media_file_id, tag_id));",
        )
        .unwrap();
    }

    let id3 = build_id3v24(&[id3v24_text_frame(b"TIT2", "Solo DSD"), id3v24_text_frame(b"TPE1", "DFF Artist"), id3v24_text_frame(b"TALB", "DFF Album")]);
    let dff_file = music_dir.join("Solo/01.dff");
    fs::write(&dff_file, build_dff_uncompressed(2_822_400, 2, 705_600, Some(&id3), None)).unwrap();

    let hash_file = |p: &Path| -> Vec<u8> { Sha256::digest(fs::read(p).unwrap()).to_vec() };
    let db_hash_before = hash_file(&db_path);
    let dff_hash_before = hash_file(&dff_file);
    let db_entries_before: Vec<_> = fs::read_dir(&db_dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    let music_entries_before: Vec<_> = fs::read_dir(music_dir.join("Solo")).unwrap().map(|e| e.unwrap().file_name()).collect();

    let (json_out, code) = run(
        &OsString::from(CMD_SCAN_COMPARE),
        vec![
            OsString::from("--db"),
            db_path.as_os_str().to_os_string(),
            OsString::from("--music"),
            music_dir.as_os_str().to_os_string(),
            OsString::from("--json"),
        ],
        &|_| None,
    )
    .unwrap();

    // Input DB and music folder must be 100% untouched (no -wal/-shm, identical hashes)
    assert_eq!(hash_file(&db_path), db_hash_before, "input DB bytes changed!");
    assert_eq!(hash_file(&dff_file), dff_hash_before, "music file bytes changed!");
    let db_entries_after: Vec<_> = fs::read_dir(&db_dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    let music_entries_after: Vec<_> = fs::read_dir(music_dir.join("Solo")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(db_entries_after, db_entries_before, "sidecar files created in input DB dir!");
    assert_eq!(music_entries_after, music_entries_before, "files created in music folder!");

    // The DFF track and what only it brings (its folder, album, artist) are allow-listed. The hand-made Go DB
    // lacks the library's root folder row, which the frozen Go writes for every scan: under the strict
    // default that one difference fails the run.
    let report: serde_json::Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(report["summary"]["tracks_imported"], 1);
    assert_eq!(report["summary"]["id_diffs"], 0);
    let failing: Vec<&serde_json::Value> = report["diffs"].as_array().unwrap().iter().filter(|d| d["severity"] != "EXPECTED").collect();
    assert_eq!(failing.len(), 1, "{json_out}");
    assert_eq!(failing[0]["table"], "folder");
    assert_eq!(failing[0]["row"], "/.");
    assert!(report["diffs"].as_array().unwrap().iter().any(|d| d["table"] == "media_file" && d["cause"] == "new-format-row"), "{json_out}");
    assert_eq!(code, 1, "strict by default: {json_out}");

    let _ = fs::remove_dir_all(&tmp);
}
