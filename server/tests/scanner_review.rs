//! Tests for the fixes the phase 7 step 1 review asked for (`REVIEW-PHASE7-STEP1.md`): no file lost to a
//! panic, `--keep-temp-db` never touching an input, a strict allow-list instead of blanket EXPECTED, WAL
//! snapshots, Go's folder and extension rules, `.ndignore` as go-gitignore reads it, and tags and audio
//! properties as the frozen Navidrome's TagLib reads them. Where a test pins a value Go wrote, the value was
//! measured by scanning a crafted file with the frozen Navidrome (`docs/scanner.md` §2, measurements).
//!
//! The comparator tests (`scan-compare` end to end) use the Rust scanner's own database as the "Go database"
//! and change it one difference at a time: they test the comparison's rules, not Go's values. In particular the
//! DFF test with `--go-reads-dff` is no evidence of what a Go that reads DFF writes; that evidence is the DFF
//! golden fixture built with the frozen Navidrome (`docs/scanner.md` §2.7).

use std::ffi::OsString;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use sha2::{Digest, Sha256};
use sonus_server::scanner::cli::{CMD_SCAN_COMPARE, create_keep_db_file, run};
use sonus_server::scanner::config::{FolderIdStyle, ScannerConfig};
use sonus_server::scanner::lyrics::parse_lyrics as parse_lrc;
use sonus_server::scanner::mappings::{TagMappings, is_go_word_rune};
use sonus_server::scanner::metadata::{FileMeta, Metadata, clean_folder_path, date_year, folder_id, go_parse_float_ok, parse_date};
use sonus_server::scanner::tags::lofty_reader::tipl_frames_even;
use sonus_server::scanner::tags::taglib_props::{adts_props, flac_props, mp4_props, mpeg_xing_props, ogg_props};
use sonus_server::scanner::tags::{AudioProperties, ExtractedInfo, RawTags, TAGLIB_LENIENT_EXTENSIONS, asf, extract_from_reader, finalize_tags, parse_lyrics};
use sonus_server::scanner::tempdb::{ReadOnlyInputDb, WAL_HEADER_CHECKED, is_panic_failure, make_temp_dir_outside, read_tracks, snapshot_wal_db};
use sonus_server::scanner::text::base_name;
use sonus_server::scanner::walk::{
    FormatPolicy, GO_AUDIO_EXTENSIONS, GO_IMAGE_EXTENSIONS, WalkedAudioFile, WalkedFolder, go_birth_time, ndignore_matches, purge_empty_folders, walk_library,
    walk_library_with,
};

// ============================================================================
// Builders
// ============================================================================

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sonus-review-{name}-{}", sonus_server::id::random_hex(6).unwrap()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn syncsafe(n: u32) -> [u8; 4] {
    [((n >> 21) & 0x7f) as u8, ((n >> 14) & 0x7f) as u8, ((n >> 7) & 0x7f) as u8, (n & 0x7f) as u8]
}

fn frame(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(id);
    out.extend_from_slice(&syncsafe(body.len() as u32));
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(body);
    out
}

fn text(id: &[u8; 4], values: &[&str]) -> Vec<u8> {
    let mut body = vec![3u8];
    body.extend_from_slice(values.join("\0").as_bytes());
    frame(id, &body)
}

fn txxx(desc: &str, val: &str) -> Vec<u8> {
    let mut body = vec![3u8];
    body.extend_from_slice(desc.as_bytes());
    body.push(0);
    body.extend_from_slice(val.as_bytes());
    frame(b"TXXX", &body)
}

fn comm(desc: &str, val: &str) -> Vec<u8> {
    let mut body = vec![3u8];
    body.extend_from_slice(b"eng");
    body.extend_from_slice(desc.as_bytes());
    body.push(0);
    body.extend_from_slice(val.as_bytes());
    frame(b"COMM", &body)
}

fn uslt(lang: &str, desc: &str, val: &str) -> Vec<u8> {
    let mut body = vec![3u8];
    body.extend_from_slice(lang.as_bytes());
    body.extend_from_slice(desc.as_bytes());
    body.push(0);
    body.extend_from_slice(val.as_bytes());
    frame(b"USLT", &body)
}

fn apic(size: usize) -> Vec<u8> {
    let mut body = vec![0u8];
    body.extend_from_slice(b"image/jpeg\0");
    body.push(3);
    body.push(0);
    body.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE0]);
    body.resize(body.len() + size, 0x5A);
    frame(b"APIC", &body)
}

fn id3(frames: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = frames.concat();
    let mut tag = b"ID3\x04\x00\x00".to_vec();
    tag.extend_from_slice(&syncsafe(body.len() as u32));
    tag.extend_from_slice(&body);
    tag
}

fn id3v1(title: &str, genre: u8) -> Vec<u8> {
    let mut t = b"TAG".to_vec();
    let mut field = |s: &str, n: usize| {
        let mut b = s.as_bytes().to_vec();
        b.resize(n, 0);
        t.extend_from_slice(&b);
    };
    field(title, 30);
    field("", 30);
    field("", 30);
    field("", 4);
    field("", 30);
    t.push(genre);
    t
}

fn ape_tag(items: &[(&str, &str)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (k, v) in items {
        body.extend_from_slice(&(v.len() as u32).to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(k.as_bytes());
        body.push(0);
        body.extend_from_slice(v.as_bytes());
    }
    let footer = |is_header: bool| {
        let mut f = b"APETAGEX".to_vec();
        f.extend_from_slice(&2000u32.to_le_bytes());
        f.extend_from_slice(&((body.len() + 32) as u32).to_le_bytes());
        f.extend_from_slice(&(items.len() as u32).to_le_bytes());
        f.extend_from_slice(&((1u32 << 31) | if is_header { 1 << 29 } else { 0 }).to_le_bytes());
        f.extend_from_slice(&[0u8; 8]);
        f
    };
    [footer(true), body.clone(), footer(false)].concat()
}

/// `n` MPEG-1 Layer III frames, 128 kbps, 44.1 kHz, joint... (417 bytes each, silent payload).
fn mpeg_frames(n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for _ in 0..n {
        let mut f = vec![0u8; 417];
        f[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        out.extend_from_slice(&f);
    }
    out
}

fn dsf(sample_count: u64, id3: Option<&[u8]>) -> Vec<u8> {
    let data = vec![0x69u8; 64];
    let data_chunk = (12 + data.len()) as u64;
    let meta = if id3.is_some() { 28 + 52 + data_chunk } else { 0 };
    let total = 28 + 52 + data_chunk + id3.map_or(0, |b| b.len() as u64);
    let mut out = b"DSD ".to_vec();
    out.extend_from_slice(&28u64.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&meta.to_le_bytes());
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&52u64.to_le_bytes());
    for v in [1u32, 0, 2, 2, 2_822_400, 1] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&sample_count.to_le_bytes());
    out.extend_from_slice(&4096u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_chunk.to_le_bytes());
    out.extend_from_slice(&data);
    if let Some(t) = id3 {
        out.extend_from_slice(t);
    }
    out
}

fn dff_chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn dff(dsd_bytes: usize, id3: Option<&[u8]>, diin: Option<(&str, &str)>) -> Vec<u8> {
    let mut prop = b"SND ".to_vec();
    prop.extend(dff_chunk(b"FS  ", &2_822_400u32.to_be_bytes()));
    prop.extend(dff_chunk(b"CHNL", &[0, 2, b'S', b'L', b'F', b'T', b'S', b'R', b'G', b'T']));
    prop.extend(dff_chunk(b"CMPR", b"DSD \x0enot compressed"));
    let mut kids = dff_chunk(b"FVER", &[1, 5, 0, 0]);
    kids.extend(dff_chunk(b"PROP", &prop));
    kids.extend(dff_chunk(b"DSD ", &vec![0x69u8; dsd_bytes]));
    if let Some((artist, title)) = diin {
        let mut body = Vec::new();
        for (id, v) in [(b"DIAR", artist), (b"DITI", title)] {
            let mut p = (v.len() as u32).to_be_bytes().to_vec();
            p.extend_from_slice(v.as_bytes());
            body.extend(dff_chunk(id, &p));
        }
        kids.extend(dff_chunk(b"DIIN", &body));
    }
    if let Some(t) = id3 {
        kids.extend(dff_chunk(b"ID3 ", t));
    }
    let mut out = b"FRM8".to_vec();
    out.extend_from_slice(&((4 + kids.len()) as u64).to_be_bytes());
    out.extend_from_slice(b"DSD ");
    out.extend(kids);
    out
}

fn riff_chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
    if body.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn wav_with_info(info: &[(&[u8; 4], &str)]) -> Vec<u8> {
    let mut fmt = Vec::new();
    for v in [1u16, 2] {
        fmt.extend_from_slice(&v.to_le_bytes());
    }
    fmt.extend_from_slice(&44_100u32.to_le_bytes());
    fmt.extend_from_slice(&176_400u32.to_le_bytes());
    fmt.extend_from_slice(&4u16.to_le_bytes());
    fmt.extend_from_slice(&16u16.to_le_bytes());
    let mut list = b"INFO".to_vec();
    for (id, v) in info {
        let mut z = v.as_bytes().to_vec();
        z.push(0);
        list.extend(riff_chunk(id, &z));
    }
    let body = [b"WAVE".to_vec(), riff_chunk(b"fmt ", &fmt), riff_chunk(b"data", &vec![0u8; 176_400]), riff_chunk(b"LIST", &list)].concat();
    [b"RIFF".to_vec(), (body.len() as u32).to_le_bytes().to_vec(), body].concat()
}

fn flac_streaminfo(total_samples: u64, extra: &[u8]) -> Vec<u8> {
    let mut si = [0u8; 34];
    si[0..2].copy_from_slice(&4096u16.to_be_bytes());
    si[2..4].copy_from_slice(&4096u16.to_be_bytes());
    // sample rate 44100 (20 bits), 2 channels (3 bits: 1), 16 bits (5 bits: 15), 36-bit total samples
    let sr: u64 = 44_100;
    let packed: u64 = (sr << 44) | (1u64 << 41) | (15u64 << 36) | total_samples;
    si[10..18].copy_from_slice(&packed.to_be_bytes());
    let mut out = b"fLaC".to_vec();
    out.extend_from_slice(&[0x80, 0, 0, 34]);
    out.extend_from_slice(&si);
    out.extend_from_slice(extra);
    out
}

fn mfile(rel: &str) -> WalkedAudioFile {
    WalkedAudioFile {
        rel_path: rel.to_string(),
        fs_path: PathBuf::from(rel),
        name: rel.to_string(),
        meta: FileMeta::default(),
        entry_mod_time: chrono::DateTime::default(),
        import: true,
    }
}

fn sha(p: &Path) -> Vec<u8> {
    Sha256::digest(fs::read(p).unwrap()).to_vec()
}

// ============================================================================
// §1.1  A panicking or malformed file never takes others with it
// ============================================================================

#[test]
fn asf_object_sizes_that_overflow_end_the_walk_instead_of_panicking() {
    let guid_hdr_ext: [u8; 16] = [0xB5, 0x03, 0xBF, 0x5F, 0x2E, 0xA9, 0xCF, 0x11, 0x8E, 0xE3, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65];
    let guid_file_props: [u8; 16] = [0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65];
    let guid_metadata: [u8; 16] = [0xEA, 0xCB, 0xF8, 0xC5, 0xAF, 0x5B, 0x77, 0x48, 0x84, 0x67, 0xAA, 0x8C, 0x44, 0xFA, 0x4C, 0xCA];
    for inner_size in [u64::MAX, u64::MAX - 10, (usize::MAX as u64).wrapping_sub(5), 1 << 40] {
        // A Header Extension whose inner object claims an absurd size, then a metadata record with a huge length.
        let mut inner = guid_metadata.to_vec();
        inner.extend_from_slice(&inner_size.to_le_bytes());
        inner.extend_from_slice(&[1, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]);
        let mut ext_body = vec![0u8; 18];
        ext_body.extend_from_slice(&(inner.len() as u32).to_le_bytes());
        ext_body.extend_from_slice(&inner);
        let mut objects = guid_file_props.to_vec();
        objects.extend_from_slice(&104u64.to_le_bytes());
        let mut fp = vec![0u8; 80];
        fp[40..48].copy_from_slice(&(30_000_000u64).to_le_bytes());
        objects.extend_from_slice(&fp);
        objects.extend_from_slice(&guid_hdr_ext);
        objects.extend_from_slice(&((24 + ext_body.len()) as u64).to_le_bytes());
        objects.extend_from_slice(&ext_body);
        let mut file = asf::ASF_HEADER_GUID.to_vec();
        file.extend_from_slice(&((30 + objects.len()) as u64).to_le_bytes());
        file.extend_from_slice(&2u32.to_le_bytes());
        file.extend_from_slice(&[1, 2]);
        file.extend_from_slice(&objects);
        let len = file.len() as u64;
        // Must return (Ok or Err), never panic, in debug and release alike.
        let got = asf::parse(&mut Cursor::new(&file), len);
        assert!(got.is_ok(), "{got:?}");
        let _ = extract_from_reader(&mut Cursor::new(&file), "wma", len);
    }
}

#[test]
fn a_panicking_file_is_recorded_as_failed_by_name_and_nothing_else_is_lost() {
    let cfg = ScannerConfig::default();
    let mappings = TagMappings::from_config(&cfg);
    let files: Vec<WalkedAudioFile> = (0..40).map(|i| mfile(&format!("A/{i:02}.mp3"))).collect();
    let items: Vec<(usize, &WalkedAudioFile)> = files.iter().map(|f| (0usize, f)).collect();
    for threads in [1usize, 4, 16] {
        let (ok, failed) = read_tracks(&items, threads, |_, af| {
            if af.rel_path == "A/07.mp3" {
                panic!("a malformed object size");
            }
            if af.rel_path == "A/13.mp3" {
                return Err("unreadable".to_string());
            }
            let md = Metadata::new(&af.rel_path, &ExtractedInfo::default(), FileMeta::default(), &mappings);
            Ok(md.to_media_file(1, "folder", &cfg, &mappings))
        });
        assert_eq!(ok.len(), 38, "threads={threads}");
        assert_eq!(failed.len(), 2, "threads={threads}");
        let panicked = failed.iter().find(|(p, _)| p == "A/07.mp3").expect("the panicking file is named");
        assert!(panicked.1.contains("panicked") && panicked.1.contains("a malformed object size"), "{panicked:?}");
        // A panic is told apart from a read error: it fails the run whatever the policy.
        assert_eq!(failed.iter().filter(|(_, why)| is_panic_failure(why)).count(), 1, "threads={threads}");
        assert!(failed.iter().any(|(p, e)| p == "A/13.mp3" && e == "unreadable"));
    }
}

// ============================================================================
// §1.2  --keep-temp-db and the temporary directory never touch an input
// ============================================================================

#[test]
fn keep_temp_db_refuses_inputs_and_existing_files_and_creates_a_new_one() {
    let root = tmp("keep");
    let db_dir = root.join("data");
    let music = root.join("music");
    let out = root.join("out");
    for d in [&db_dir, &music, &out] {
        fs::create_dir_all(d).unwrap();
    }
    let db = db_dir.join("navidrome.db");
    fs::write(&db, b"not touched").unwrap();
    fs::write(db_dir.join("navidrome.db-wal"), b"wal").unwrap();
    let existing = out.join("existing.db");
    fs::write(&existing, b"keep me").unwrap();
    let forbidden = [db_dir.clone(), music.clone()];

    for (path, why) in [
        (db.clone(), "the input database"),
        (db_dir.join("navidrome.db-wal"), "its -wal"),
        (db_dir.join("navidrome.db-shm"), "its -shm"),
        (db_dir.join("other.db"), "inside its folder"),
        (music.join("x.db"), "inside --music"),
        (existing.clone(), "an existing file"),
    ] {
        assert!(create_keep_db_file(&path, &db, &forbidden).is_err(), "{why}: {}", path.display());
    }
    assert_eq!(fs::read(&db).unwrap(), b"not touched");
    assert_eq!(fs::read(db_dir.join("navidrome.db-wal")).unwrap(), b"wal");
    assert_eq!(fs::read(&existing).unwrap(), b"keep me");
    assert!(!db_dir.join("navidrome.db-shm").exists() && !db_dir.join("other.db").exists() && !music.join("x.db").exists());

    let fresh = out.join("fresh.db");
    let made = create_keep_db_file(&fresh, &db, &forbidden).unwrap();
    assert!(made.ends_with("fresh.db") && fresh.is_file());

    // Through the command: an existing --keep-temp-db stops the run before anything is written.
    let err = run(
        &OsString::from(CMD_SCAN_COMPARE),
        ["--db", db.to_str().unwrap(), "--music", music.to_str().unwrap(), "--keep-temp-db", existing.to_str().unwrap()].iter().map(OsString::from).collect(),
        &|_| None,
    )
    .unwrap_err();
    assert!(err.contains("already exists"), "{err}");
    assert_eq!(fs::read(&existing).unwrap(), b"keep me");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_temporary_directory_is_refused_inside_an_input() {
    let base = std::env::temp_dir();
    assert!(make_temp_dir_outside("sonus-review", std::slice::from_ref(&base)).is_err());
    let elsewhere = tmp("elsewhere");
    let made = make_temp_dir_outside("sonus-review", std::slice::from_ref(&elsewhere)).unwrap();
    assert!(made.is_dir() && !made.starts_with(&elsewhere));
    let _ = fs::remove_dir_all(made);
    let _ = fs::remove_dir_all(elsewhere);
}

// ============================================================================
// §2  WAL snapshots
// ============================================================================

#[test]
fn a_wal_database_is_read_from_a_private_copy_without_its_shm_and_left_untouched() {
    let dir = tmp("wal");
    let db = dir.join("navidrome.db");
    let writer = Connection::open(&db).unwrap();
    writer.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0; CREATE TABLE t (v INTEGER);").unwrap();
    for i in 0..50 {
        writer.execute("INSERT INTO t VALUES (?1)", [i]).unwrap();
    }
    let wal = dir.join("navidrome.db-wal");
    let shm = dir.join("navidrome.db-shm");
    assert!(wal.is_file() && fs::metadata(&wal).unwrap().len() > 0, "rows must be in the WAL only");
    let before: Vec<(String, Vec<u8>)> = [&db, &wal, &shm].iter().map(|p| (p.display().to_string(), sha(p))).collect();

    {
        let ro = ReadOnlyInputDb::open(&db, std::slice::from_ref(&dir)).unwrap();
        let n: i64 = ro.conn.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 50, "the rows that are only in the -wal must be visible");
        assert!(ro.conn.execute("INSERT INTO t VALUES (1)", []).is_err(), "query_only");
    }
    let after: Vec<(String, Vec<u8>)> = [&db, &wal, &shm].iter().map(|p| (p.display().to_string(), sha(p))).collect();
    assert_eq!(before, after, "database, -wal and -shm unchanged");

    // A database that changes while it is copied is refused after three attempts, naming the remedy.
    let copy_dir = tmp("walcopy");
    let err = snapshot_wal_db(&db, &copy_dir, &|attempt| {
        writer.execute("INSERT INTO t VALUES (?1)", [1000 + i64::from(attempt)]).unwrap();
    })
    .unwrap_err();
    assert!(err.contains("kept changing") && err.contains(".backup"), "{err}");
    assert!(!copy_dir.join("input.db-shm").exists(), "the live -shm is never copied");
    drop(writer);
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&copy_dir);
}

#[test]
fn a_damaged_database_fails_quick_check_instead_of_being_compared() {
    let dir = tmp("corrupt");
    let db = dir.join("navidrome.db");
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch("PRAGMA page_size = 1024; CREATE TABLE t (v TEXT); CREATE INDEX t_v ON t (v);").unwrap();
        for i in 0..2000 {
            c.execute("INSERT INTO t VALUES (?1)", [format!("value-{i:05}-padding-padding")]).unwrap();
        }
    }
    let mut bytes = fs::read(&db).unwrap();
    let len = bytes.len();
    // Scramble pages in the middle of the file (index and table b-tree pages), not the header.
    for b in &mut bytes[len / 2..len / 2 + 4096] {
        *b ^= 0xA5;
    }
    fs::write(&db, &bytes).unwrap();
    let got = ReadOnlyInputDb::open(&db, std::slice::from_ref(&dir));
    assert!(got.is_err(), "a damaged database must be refused");
    let _ = fs::remove_dir_all(&dir);
}

// ============================================================================
// §2  Folders and file types as Go has them
// ============================================================================

#[test]
fn folders_are_what_gos_full_scan_and_garbage_collector_leave() {
    let lib = tmp("folders");
    for d in ["empty/leaf", "empty/chain/a/b", "empty/txtonly", "empty/imgonly", "tak", "dsd"] {
        fs::create_dir_all(lib.join(d)).unwrap();
    }
    fs::write(lib.join("empty/txtonly/readme.txt"), b"x").unwrap();
    fs::write(lib.join("empty/imgonly/cover.jpg"), b"\xFF\xD8").unwrap();
    fs::write(lib.join("tak/01.tak"), b"tBaK").unwrap();
    fs::write(lib.join("dsd/01.dsf"), dsf(2_822_400, None)).unwrap();
    let walked = walk_library(&lib, 1, &ScannerConfig::default(), FolderIdStyle::Unix).unwrap();
    let got: std::collections::BTreeSet<String> = walked.folders.iter().map(|f| f.rel_path.clone()).collect();
    // Measured: Go keeps empty, empty/chain, empty/chain/a (a parent when its GC ran), empty/imgonly (an image)
    // and tak (a .tak counts as audio); it deletes empty/leaf, empty/chain/a/b and empty/txtonly.
    let want: std::collections::BTreeSet<String> =
        [".", "empty", "empty/chain", "empty/chain/a", "empty/imgonly", "tak", "dsd"].iter().map(|s| s.to_string()).collect();
    assert_eq!(got, want);
    assert_eq!(walked.purged_empty_folders, 3);
    let tak = walked.folders.iter().find(|f| f.rel_path == "tak").unwrap();
    assert_eq!(tak.num_audio_files, 1, "Go counts the .tak");
    assert!(!tak.audio_files[0].import, "but TagLib cannot open it, so it is not imported");
    let _ = fs::remove_dir_all(&lib);
}

#[test]
fn extensions_follow_gos_mime_types_yaml_plus_dff() {
    let p = FormatPolicy::default();
    for ext in GO_AUDIO_EXTENSIONS {
        assert!(p.is_audio_ext(ext), "{ext}");
    }
    assert!(p.is_audio_ext("dff") && p.imports_ext("dff"));
    assert!(p.is_audio_ext("tak") && !p.imports_ext("tak"), "Go counts .tak but never imports it");
    for ext in ["tta", "mp2", "mpga", "m4p", "m4r", "aifc", "spx", "mp4"] {
        assert!(!p.is_audio_ext(ext), "{ext} is not in Go's list");
    }
    assert!(p.is_audio_ext("weba"), "Go's built-in table makes .weba audio (measured)");
    let opt_in = FormatPolicy { with_tak_tta: true, ..Default::default() };
    assert!(opt_in.imports_ext("tak") && opt_in.imports_ext("tta"));
    let go_only = FormatPolicy { go_formats_only: true, ..Default::default() };
    assert!(!go_only.is_audio_ext("dff") && !go_only.is_audio_ext("tta"));

    // Go's lists are the frozen Navidrome's mime_types.yaml plus Go 1.27's built-in MIME table (`mime/type.go`),
    // vendored here so the check always runs (measured: `.weba` is audio; `.svg`, `.avif`, `.tif`, `.ico`,
    // `.apng` and `.jfif` are images to the frozen Go).
    const YAML_AUDIO: &[&str] =
        &["mp3", "ogg", "oga", "opus", "aac", "alac", "m4a", "m4b", "flac", "wav", "wma", "ape", "mpc", "shn", "aif", "aiff", "dsf", "wv", "wvp", "tak", "mka"];
    const YAML_IMAGES: &[&str] = &["gif", "jpg", "jpeg", "webp", "png", "bmp", "jxl", "heic", "heif"];
    const GO_BUILTIN_AUDIO: &[&str] = &["flac", "m4a", "mp3", "oga", "ogg", "opus", "wav", "weba"];
    const GO_BUILTIN_IMAGES: &[&str] =
        &["apng", "avif", "bmp", "gif", "ico", "jfif", "jpeg", "jpg", "pjp", "pjpeg", "png", "svg", "tif", "tiff", "webp", "xbm"];
    let set = |lists: &[&[&str]]| lists.iter().flat_map(|l| l.iter().map(|s| s.to_string())).collect::<std::collections::BTreeSet<String>>();
    assert_eq!(set(&[GO_AUDIO_EXTENSIONS]), set(&[YAML_AUDIO, GO_BUILTIN_AUDIO]));
    assert_eq!(set(&[GO_IMAGE_EXTENSIONS]), set(&[YAML_IMAGES, GO_BUILTIN_IMAGES]));

    // The vendored yaml lists against Navidrome's own file, when the fork's checkout is beside us.
    let yaml = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().map(|a| a.join("navidrome/resources/mime_types.yaml")).find(|p| p.is_file());
    let Some(yaml) = yaml else {
        eprintln!("NOTE: navidrome/resources/mime_types.yaml is not beside this checkout; the vendored lists were not re-checked against it");
        return;
    };
    let text = fs::read_to_string(yaml).unwrap();
    let mut audio = Vec::new();
    let mut images = Vec::new();
    for line in text.lines() {
        if let Some((ext, mime)) = line.trim().split_once(':') {
            let (ext, mime) = (ext.trim(), mime.trim());
            if let Some(ext) = ext.strip_prefix('.') {
                if mime.starts_with("audio/") && !matches!(mime, "audio/x-mpegurl" | "audio/x-scpls" | "audio/mpegurl") {
                    audio.push(ext);
                } else if mime.starts_with("image/") {
                    images.push(ext);
                }
            }
        }
    }
    assert_eq!(set(&[&audio]), set(&[YAML_AUDIO]));
    assert_eq!(set(&[&images]), set(&[YAML_IMAGES]));
}

#[test]
fn backslashes_split_paths_only_where_go_splits_them() {
    // On Unix `\` is part of a file name: Go's filepath.Clean and path.Ext/Base leave it alone.
    assert_eq!(clean_folder_path("A\\B/C", FolderIdStyle::Unix), "A\\B/C");
    assert_eq!(clean_folder_path("A\\B/C", FolderIdStyle::Windows), "A\\B\\C");
    assert_ne!(folder_id(1, "A\\B", FolderIdStyle::Unix), folder_id(1, "A/B", FolderIdStyle::Unix));
    assert_eq!(folder_id(1, "A\\B", FolderIdStyle::Windows), folder_id(1, "A/B", FolderIdStyle::Windows));
    assert_eq!(base_name("Dir/back\\slash.mp3"), "back\\slash");
    assert_eq!(base_name("x.y\\z"), "x");
    assert_eq!(base_name(".hidden"), "", "path.Ext(\".hidden\") is the whole name");
    let cfg = ScannerConfig::default();
    let mappings = TagMappings::from_config(&cfg);
    let md = Metadata::new("Dir/odd\\name.flac", &ExtractedInfo::default(), FileMeta::default(), &mappings);
    assert_eq!(md.suffix(), "flac");
    let mf = md.to_media_file(1, "f", &cfg, &mappings);
    assert_eq!(mf.title, "odd\\name");
}

#[test]
fn names_that_are_not_unicode_are_counted_and_warned_about() {
    let lib = tmp("nonutf8");
    fs::write(lib.join("ok.dsf"), dsf(2_822_400, None)).unwrap();
    #[cfg(unix)]
    let bad = {
        use std::os::unix::ffi::OsStringExt;
        lib.join(OsString::from_vec(b"bad-\xff\xfe.dsf".to_vec()))
    };
    #[cfg(windows)]
    let bad = {
        use std::os::windows::ffi::OsStringExt;
        lib.join(OsString::from_wide(&[0x62, 0xD800, 0x2E, 0x64, 0x73, 0x66]))
    };
    let made = fs::write(&bad, dsf(2_822_400, None)).is_ok();
    let walked = walk_library(&lib, 1, &ScannerConfig::default(), FolderIdStyle::Unix).unwrap();
    if made {
        assert_eq!(walked.non_utf8_names, 1);
        assert!(walked.warnings.iter().any(|w| w.contains("not valid Unicode")), "{:?}", walked.warnings);
    }
    let root = walked.folders.iter().find(|f| f.rel_path == ".").unwrap();
    assert_eq!(root.audio_files.len(), 1);
    let _ = fs::remove_dir_all(&lib);
}

// ============================================================================
// §2  .ndignore as go-gitignore reads it
// ============================================================================

#[test]
fn ndignore_patterns_are_flattened_and_matched_against_library_paths() {
    // Measured: ign/.ndignore = "/sub\n*.ogg" ignores ign/x.ogg but NOT ign/sub (the leading / anchors at the
    // library root, not at ign/); ign/sub2/.ndignore = "deep/" ignores what is inside deep, not deep itself.
    // (One string per .ndignore file on the way down; folders without one add nothing.)
    let ign = ["/sub\n*.ogg\n"];
    assert!(!ndignore_matches(&ign, "ign/sub"));
    assert!(!ndignore_matches(&ign, "ign/sub/sub.flac"));
    assert!(ndignore_matches(&ign, "ign/x.ogg"));
    assert!(ndignore_matches(&ign, "ign/deeper/y.ogg"));
    assert!(ndignore_matches(&["/sub"], "sub"));
    assert!(ndignore_matches(&["/sub"], "sub/a.flac"));
    let deep = ["deep/\n"];
    assert!(!ndignore_matches(&deep, "ign/sub2/deep"));
    assert!(ndignore_matches(&deep, "ign/sub2/deep/sub.flac"));
    // An empty file ignores everything below it.
    assert!(ndignore_matches(&[""], "ign2/z.flac"));
    // Negation clears a match made by an earlier line only.
    assert!(!ndignore_matches(&["*.flac\n!keep.flac"], "a/keep.flac"));
    assert!(ndignore_matches(&["*.flac\n!keep.flac"], "a/drop.flac"));
    // go-gitignore quirks: `?` matches a literal question mark, `**/` any depth.
    assert!(!ndignore_matches(&["a?c"], "abc"));
    assert!(ndignore_matches(&["a?c"], "a?c"));
    assert!(ndignore_matches(&["**/live"], "x/y/live/song.flac"));
    // Comments and blank lines are dropped first, so a file of only comments counts as empty (Go's
    // `loadPatternsFromFolder`): it ignores everything below it.
    assert!(ndignore_matches(&["# *.flac\n\n"], "a.flac"));
    assert!(!ndignore_matches(&["# a comment\n*.ogg"], "a.flac"));
}

#[test]
fn the_walker_applies_ndignore_the_way_the_frozen_go_did() {
    let lib = tmp("ndignore");
    for d in ["ign/sub", "ign/sub2/deep", "ign2"] {
        fs::create_dir_all(lib.join(d)).unwrap();
    }
    let track = dsf(2_822_400, None);
    for f in ["ign/keep.dsf", "ign/sub/sub.dsf", "ign/sub2/deep/sub.dsf", "ign2/z.dsf"] {
        fs::write(lib.join(f), &track).unwrap();
    }
    fs::write(lib.join("ign/x.ogg"), b"OggS").unwrap();
    fs::write(lib.join("ign/.ndignore"), "/sub\n*.ogg\n").unwrap();
    fs::write(lib.join("ign/sub2/.ndignore"), "deep/\n").unwrap();
    fs::write(lib.join("ign2/.ndignore"), "").unwrap();
    let walked = walk_library(&lib, 1, &ScannerConfig::default(), FolderIdStyle::Unix).unwrap();
    let files: Vec<String> = walked.folders.iter().flat_map(|f| f.audio_files.iter().map(|a| a.rel_path.clone())).collect();
    assert!(files.contains(&"ign/keep.dsf".to_string()));
    assert!(files.contains(&"ign/sub/sub.dsf".to_string()), "/sub is anchored at the library root");
    assert!(!files.contains(&"ign/sub2/deep/sub.dsf".to_string()));
    assert!(!files.contains(&"ign2/z.dsf".to_string()));
    assert!(!files.iter().any(|f| f.ends_with(".ogg")));
    let _ = fs::remove_dir_all(&lib);
}

// ============================================================================
// §2  Tags as TagLib reads them (measured with the frozen Navidrome)
// ============================================================================

fn read(bytes: &[u8], ext: &str) -> ExtractedInfo {
    extract_from_reader(&mut Cursor::new(bytes), ext, bytes.len() as u64).unwrap()
}

#[test]
fn the_first_non_empty_tag_wins_and_tags_are_never_merged() {
    // ID3v2 without a genre + an ID3v1 with genre 0 (Blues): Navidrome has no genre and no ID3v1 comment.
    let f = [id3(&[text(b"TIT2", &["Merge V1"]), text(b"TPE1", &["A"])]), mpeg_frames(20), id3v1("V1 Title", 0)].concat();
    let t = read(&f, "mp3").tags;
    assert_eq!(t["tit2"], vec!["Merge V1"]);
    assert!(!t.contains_key("genre") && !t.contains_key("title") && !t.contains_key("comment"), "{t:?}");

    // ID3v2 with a title only + APE with album and genre: only the ID3v2 is read.
    let f = [id3(&[text(b"TIT2", &["Merge APE"])]), mpeg_frames(20), ape_tag(&[("Album", "APE Album"), ("Genre", "Jazz")])].concat();
    let t = read(&f, "mp3").tags;
    assert!(!t.contains_key("album") && !t.contains_key("genre"), "{t:?}");

    // An ID3v2 that holds only a TXXX frame is not empty: the ID3v1 title is not used.
    let f = [id3(&[txxx("MOOD", "Calm")]), mpeg_frames(20), id3v1("TXXX V1 Title", 255)].concat();
    let t = read(&f, "mp3").tags;
    assert_eq!(t["mood"], vec!["Calm"]);
    assert!(!t.contains_key("title"));

    // An ID3v2 with no frames is empty: the ID3v1 is read.
    let empty_id3 = [b"ID3\x04\x00\x00".to_vec(), syncsafe(64).to_vec(), vec![0u8; 64]].concat();
    let f = [empty_id3, mpeg_frames(20), id3v1("V1 After Empty", 255)].concat();
    assert_eq!(read(&f, "mp3").tags["title"], vec!["V1 After Empty"]);

    // APE only, and an ID3v1 with genre 0 only.
    let f = [mpeg_frames(20), ape_tag(&[("Title", "APE Only"), ("Track", "4/9"), ("Year", "2003")])].concat();
    let t = read(&f, "mp3").tags;
    assert_eq!(
        (t["title"].clone(), t["tracknumber"].clone(), t["tracktotal"].clone(), t["date"].clone()),
        (vec!["APE Only".to_string()], vec!["4".to_string()], vec!["9".to_string()], vec!["2003".to_string()])
    );
    let f = [mpeg_frames(20), id3v1("V1 Genre Zero", 0)].concat();
    assert_eq!(read(&f, "mp3").tags["genre"], vec!["Blues"]);

    // FLAC: an empty Vorbis comment block falls through to the ID3v2 tag; a trailing ID3v1 is read when
    // there is nothing else.
    let mut vc = Vec::new();
    vc.extend_from_slice(&4u32.to_le_bytes());
    vc.extend_from_slice(b"meas");
    vc.extend_from_slice(&0u32.to_le_bytes());
    let mut flac = b"fLaC".to_vec();
    let si = &flac_streaminfo(44_100 * 3, &[])[8..];
    flac.extend_from_slice(&[0x00, 0, 0, 34]);
    flac.extend_from_slice(si);
    flac.extend_from_slice(&[0x84, 0, 0, vc.len() as u8]);
    flac.extend_from_slice(&vc);
    flac.extend_from_slice(&[0u8; 300]);
    let f = [id3(&[text(b"TIT2", &["ID3 Behind Empty Xiph"])]), flac.clone()].concat();
    assert_eq!(read(&f, "flac").tags["tit2"], vec!["ID3 Behind Empty Xiph"]);
    let f = [flac_streaminfo(44_100 * 3, &[0u8; 300]), id3v1("FLAC V1", 17)].concat();
    let t = read(&f, "flac").tags;
    assert_eq!((t["title"].clone(), t["genre"].clone()), (vec!["FLAC V1".to_string()], vec!["Rock".to_string()]));
}

#[test]
fn comments_lyrics_and_involved_people_have_taglibs_keys() {
    // A COMM with a description is `comment:<description>` (Navidrome's comment stays empty).
    let f = [id3(&[text(b"TIT2", &["C"]), comm("foo", "only desc")]), mpeg_frames(20)].concat();
    let t = read(&f, "mp3").tags;
    assert_eq!(t["comment:foo"], vec!["only desc"]);
    assert!(!t.contains_key("comment"));

    // TIPL: known roles in any case, comma-separated names; one unknown role or an odd field count drops the frame.
    let f =
        [id3(&[text(b"TIT2", &["T"]), text(b"TIPL", &["PRODUCER", "Prod A", "engineer", "Eng B, Eng C", "MIX", "Mix D", "DJ-MIX", "Dj E"])]), mpeg_frames(20)]
            .concat();
    let t = read(&f, "mp3").tags;
    assert_eq!(t["producer"], vec!["Prod A"]);
    assert_eq!(t["engineer"], vec!["Eng B", " Eng C"], "TagLib's split leaves the space (Navidrome trims the participant)");
    assert_eq!(t["mixer"], vec!["Mix D"]);
    assert_eq!(t["djmixer"], vec!["Dj E"]);
    for frames in [vec!["producer", "Prod Name", "mastering", "Master Guy"], vec!["PRODUCER", "Prod A", "ENGINEER"], vec!["producer", "", "engineer", "Eng Z"]]
    {
        let tag = id3(&[text(b"TIT2", &["T"]), text(b"TIPL", &frames)]);
        assert!(!tipl_frames_even(&tag) || frames.len() == 4 && frames[2] == "mastering", "{frames:?}");
        let t = read(&[tag, mpeg_frames(20)].concat(), "mp3").tags;
        assert!(!t.contains_key("producer") && !t.contains_key("engineer"), "{frames:?}: {t:?}");
    }

    // Lyrics: an MP3's USLT gives lyrics:<lang> and, with a description, lyrics:<description> too.
    let f = [id3(&[text(b"TIT2", &["L"]), uslt("eng", "Desc1", "desc words")]), mpeg_frames(20)].concat();
    let t = read(&f, "mp3").tags;
    assert_eq!(t["lyrics:eng"], vec!["desc words"]);
    assert_eq!(t["lyrics:desc1"], vec!["desc words"]);
    assert!(!t.contains_key("lyrics") && !t.contains_key("lyrics:xxx"));
    // A DSF's USLT reaches Navidrome only through TagLib's property map: its language is lost (lyrics:xxx).
    let t = read(&dsf(2_822_400, Some(&id3(&[text(b"TIT2", &["D"]), uslt("eng", "", "dsf words")]))), "dsf").tags;
    assert_eq!(t["lyrics:xxx"], vec!["dsf words"]);
    assert!(!t.contains_key("lyrics:eng"));
    // Untagged lyrics become lyrics:xxx whatever language-tagged ones exist (a FLAC with LYRICS and LYRICS:ENG).
    let mut tags = RawTags::new();
    tags.insert("lyrics".into(), vec!["plain words".into()]);
    tags.insert("lyrics:eng".into(), vec!["english words".into()]);
    parse_lyrics(&mut tags);
    assert_eq!(tags["lyrics:xxx"], vec!["plain words"]);
    assert_eq!(tags["lyrics:eng"], vec!["english words"]);
    let mut tags2 = tags.clone();
    finalize_tags(&mut tags2);
    assert_eq!(tags2, tags);
}

#[test]
fn riff_info_chunks_map_as_taglib_maps_them() {
    let f = wav_with_info(&[
        (b"INAM", "Info"),
        (b"IART", "Artist"),
        (b"IPRD", "Album"),
        (b"ITRK", "7"),
        (b"IPRT", "4"),
        (b"IENG", "Eng"),
        (b"IPRO", "Prod"),
        (b"ICRD", "2005-06-07"),
    ]);
    let t = read(&f, "wav").tags;
    assert_eq!(t["title"], vec!["Info"]);
    assert_eq!(t["tracknumber"], vec!["4"], "IPRT, not ITRK");
    assert_eq!(t["arranger"], vec!["Eng"], "TagLib names IENG the arranger");
    assert_eq!(t["date"], vec!["2005-06-07"]);
    assert!(!t.contains_key("itrk") && !t.contains_key("ipro") && !t.contains_key("producer"), "{t:?}");
}

#[test]
fn files_taglib_accepts_whatever_they_hold_are_read_with_empty_properties() {
    for ext in TAGLIB_LENIENT_EXTENSIONS {
        let info = extract_from_reader(&mut Cursor::new(&[][..]), ext, 0).unwrap();
        assert_eq!(info, ExtractedInfo::default(), ".{ext}");
    }
    for ext in ["flac", "ogg", "opus", "m4a", "wma", "dsf", "dff"] {
        assert!(extract_from_reader(&mut Cursor::new(&[][..]), ext, 0).is_err(), ".{ext}");
    }
    // A tag without audio: the tags, no codec, no properties (Go writes codec "" for such an MP3).
    let f = id3(&[text(b"TIT2", &["Tag Only"]), text(b"TPE1", &["A"])]);
    let info = read(&f, "mp3");
    assert_eq!(info.tags["tit2"], vec!["Tag Only"]);
    assert_eq!(info.audio_properties.codec, "");
    assert_eq!(info.audio_properties.bit_rate, 0);
    // A FLAC named .mp3: TagLib reads it as an MP3 with nothing in it.
    let flac = flac_streaminfo(44_100 * 3, &[0u8; 300]);
    let info = read(&flac, "mp3");
    assert!(info.tags.is_empty());
    assert_eq!(info.audio_properties.duration_ms, 0);
}

// ============================================================================
// §2  Audio properties as TagLib computes them
// ============================================================================

#[test]
fn flac_bit_rate_is_audio_bytes_over_length() {
    // Measured: a FLAC cut to 300 bytes (STREAMINFO says 3 s) is 1 kbps in Navidrome: 258 bytes * 8 / 3000 ms.
    let f = flac_streaminfo(44_100 * 3, &[0u8; 258]);
    let p = flac_props(&mut Cursor::new(&f), f.len() as u64).unwrap();
    assert_eq!((p.length_ms, p.bit_rate), (3000, 1));
    assert_eq!(read(&f, "flac").audio_properties.bit_rate, 1);
    // A 36-bit sample count (over 2^32) is not truncated.
    let f = flac_streaminfo((1u64 << 32) + 44_100, &[0u8; 64]);
    let p = flac_props(&mut Cursor::new(&f), f.len() as u64).unwrap();
    assert_eq!(p.length_ms, (((1u64 << 32) + 44_100) as f64 * 1000.0 / 44_100.0 + 0.5) as u64);
}

fn ogg_page(granule: i64, packets: &[usize], seq: u32) -> Vec<u8> {
    let mut lacing = Vec::new();
    for &p in packets {
        let mut n = p;
        while n >= 255 {
            lacing.push(255u8);
            n -= 255;
        }
        lacing.push(n as u8);
    }
    let mut out = b"OggS\x00\x00".to_vec();
    out.extend_from_slice(&granule.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.push(lacing.len() as u8);
    out.extend_from_slice(&lacing);
    out.extend(std::iter::repeat_n(0x11u8, packets.iter().sum()));
    out
}

#[test]
fn ogg_bit_rate_is_file_bytes_without_header_packets_over_the_granule_length() {
    // Vorbis: three header packets (30, 600 spanning lacing, 3000), then audio pages; 5 s at 44.1 kHz.
    let f = [ogg_page(0, &[30], 0), ogg_page(0, &[600, 3000], 1), ogg_page(100_000, &[4000], 2), ogg_page(220_500, &[4000], 3)].concat();
    let p = ogg_props(&mut Cursor::new(&f), f.len() as u64, 3, 44_100, 0).unwrap();
    let want = ((f.len() - 30 - 600 - 3000) as f64 * 8.0 / 5000.0 + 0.5) as i32;
    assert_eq!((p.length_ms, p.bit_rate), (5000, want));
    // Opus: two header packets, pre-skip subtracted, 48 kHz.
    let f = [ogg_page(0, &[19], 0), ogg_page(0, &[200], 1), ogg_page(240_312, &[5000], 2)].concat();
    let p = ogg_props(&mut Cursor::new(&f), f.len() as u64, 2, 48_000, 312).unwrap();
    let want = ((f.len() - 19 - 200) as f64 * 8.0 / 5000.0 + 0.5) as i32;
    assert_eq!((p.length_ms, p.bit_rate), (5000, want));
}

fn atom(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [((8 + body.len()) as u32).to_be_bytes().to_vec(), name.to_vec(), body.to_vec()].concat()
}

fn mp4_with_stsd(entry: &[u8], length: u32) -> Vec<u8> {
    let mut hdlr = vec![0u8; 24];
    hdlr[8..12].copy_from_slice(b"soun");
    let mut mdhd = vec![0u8; 24];
    mdhd[12..16].copy_from_slice(&44_100u32.to_be_bytes());
    mdhd[16..20].copy_from_slice(&length.to_be_bytes());
    let stsd = atom(b"stsd", &[vec![0u8; 4], 1u32.to_be_bytes().to_vec(), entry.to_vec()].concat());
    let minf = atom(b"minf", &atom(b"stbl", &stsd));
    let mdia = atom(b"mdia", &[atom(b"hdlr", &hdlr), atom(b"mdhd", &mdhd), minf].concat());
    [atom(b"ftyp", b"M4A \0\0\0\0"), atom(b"moov", &atom(b"trak", &mdia)), atom(b"mdat", &[0u8; 1000])].concat()
}

#[test]
fn mp4_reads_the_sample_entry_as_taglib_does() {
    // AAC: bit depth 16 from the sample entry; bit rate `(avgBitrate + 500) / 1000` in integers
    // (measured: 127941 -> 128, 64565 -> 65, 1378 -> 1).
    for (avg, want) in [(127_941u32, 128), (64_565, 65), (1_378, 1)] {
        let mut e = vec![0u8; 28];
        e[16..18].copy_from_slice(&2u16.to_be_bytes());
        e[18..20].copy_from_slice(&16u16.to_be_bytes());
        e[24..26].copy_from_slice(&44_100u16.to_be_bytes());
        let mut esds = vec![0u8; 4];
        esds.extend_from_slice(&[0x03, 0x19, 0, 1, 0, 0x04, 0x11, 0x40, 0x15, 0, 0, 0]);
        esds.extend_from_slice(&avg.to_be_bytes());
        esds.extend_from_slice(&avg.to_be_bytes());
        let entry = atom(b"mp4a", &[e, atom(b"esds", &esds)].concat());
        let f = mp4_with_stsd(&entry, 220_500);
        let p = mp4_props(&mut Cursor::new(&f), f.len() as u64).unwrap();
        assert_eq!(p.bits_per_sample, Some(16));
        assert_eq!(p.bit_rate, Some(want), "avg {avg}");
        assert_eq!(p.length_ms, Some(5000));
    }
    // ALAC: the magic cookie's bit depth, channels, sample rate and average bit rate (1411200 -> 1411).
    let mut e = vec![0u8; 28];
    e[16..18].copy_from_slice(&2u16.to_be_bytes());
    e[18..20].copy_from_slice(&16u16.to_be_bytes());
    let mut cookie = vec![0u8; 28];
    cookie[4..8].copy_from_slice(&4096u32.to_be_bytes());
    cookie[9] = 24;
    cookie[13] = 2;
    cookie[20..24].copy_from_slice(&2_304_000u32.to_be_bytes());
    cookie[24..28].copy_from_slice(&48_000u32.to_be_bytes());
    let entry = atom(b"alac", &[e, atom(b"alac", &cookie)].concat());
    assert_eq!(entry.len(), 72, "an 88-byte stsd, as TagLib requires");
    let f = mp4_with_stsd(&entry, 240_000);
    let p = mp4_props(&mut Cursor::new(&f), f.len() as u64).unwrap();
    assert_eq!((p.bits_per_sample, p.channels, p.sample_rate, p.bit_rate), (Some(24), Some(2), Some(48_000), Some(2304)));
}

#[test]
fn a_xing_header_gives_taglibs_length_and_bit_rate() {
    let mut frames = mpeg_frames(40);
    // "Xing" after MPEG-1 stereo side info (4 + 32 bytes): flags frames+bytes, 38 frames, 12345 bytes.
    frames[36..40].copy_from_slice(b"Xing");
    frames[40..44].copy_from_slice(&3u32.to_be_bytes());
    frames[44..48].copy_from_slice(&38u32.to_be_bytes());
    frames[48..52].copy_from_slice(&12_345u32.to_be_bytes());
    let f = [id3(&[text(b"TIT2", &["VBR"])]), frames].concat();
    let p = mpeg_xing_props(&mut Cursor::new(&f), f.len() as u64).unwrap();
    let length = 1152.0 * 1000.0 / 44_100.0 * 38.0;
    assert_eq!(p.length_ms, (length + 0.5) as u64);
    assert_eq!(p.bit_rate, (12_345.0 * 8.0 / length + 0.5) as i32);
    let info = read(&f, "mp3");
    assert_eq!(info.audio_properties.bit_rate, p.bit_rate);
    // Without a Xing header there is nothing to read: the first frame's bit rate stands.
    let f = mpeg_frames(40);
    assert!(mpeg_xing_props(&mut Cursor::new(&f), f.len() as u64).is_none());
    assert_eq!(read(&f, "mp3").audio_properties.bit_rate, 128);
}

#[test]
fn dsd_bit_rates_round_for_dsf_and_truncate_for_dff_and_tags_never_mix() {
    assert_eq!(read(&dsf(2 * 2_822_400, None), "dsf").audio_properties.bit_rate, 5645);
    let info = read(&dff(705_600, Some(&id3(&[text(b"TIT2", &["DFF ID3 Title"])])), Some(("DIIN Artist", "DIIN Title"))), "dff");
    assert_eq!(info.audio_properties.bit_rate, 5644);
    // The ID3v2 tag is not empty, so DIIN is not read at all (measured: no artist).
    assert_eq!(info.tags["tit2"], vec!["DFF ID3 Title"]);
    assert!(!info.tags.contains_key("artist") && !info.tags.contains_key("title"), "{:?}", info.tags);
    let info = read(&dff(705_600, None, Some(("DIIN Artist", "DIIN Title"))), "dff");
    assert_eq!(info.tags["artist"], vec!["DIIN Artist"]);
}

#[test]
fn a_picture_over_the_cap_is_skipped_and_the_other_tags_are_kept() {
    let big = id3(&[text(b"TIT2", &["DSF Big Picture"]), text(b"TPE1", &["Meas Artist"]), apic(21 * 1024 * 1024), text(b"TALB", &["Album After"])]);
    let info = read(&dsf(2_822_400, Some(&big)), "dsf");
    assert_eq!(info.tags["tit2"], vec!["DSF Big Picture"]);
    assert_eq!(info.tags["talb"], vec!["Album After"], "frames after the picture are kept too");
    assert!(info.has_picture, "Navidrome reports the cover");
    assert!(info.warnings.iter().any(|w| w.contains("picture")), "{:?}", info.warnings);
    let info = read(&dff(705_600, Some(&big), None), "dff");
    assert_eq!(info.tags["tit2"], vec!["DSF Big Picture"]);
    assert!(info.has_picture && !info.warnings.is_empty());
}

#[test]
fn small_nits_follow_go() {
    // Go's unicode.IsLetter/IsDigit (L and Nd), not Rust's is_alphabetic/is_numeric.
    assert!(is_go_word_rune('a') && is_go_word_rune('林') && is_go_word_rune('٣'));
    assert!(!is_go_word_rune('½') && !is_go_word_rune('Ⅳ') && !is_go_word_rune('²'));
    // strconv.ParseFloat keeps NaN and Inf, refuses out-of-range literals.
    for ok in ["1.5", "-2", "NaN", "nan", "Inf", "+Inf", "-infinity"] {
        assert!(go_parse_float_ok(ok), "{ok}");
    }
    for bad in ["1e400", "abc", ""] {
        assert!(!go_parse_float_ok(bad), "{bad}");
    }
}

// ============================================================================
// §1.3  The comparison: strict by default, an explicit allow-list
// ============================================================================

/// A Navidrome-shaped schema (the tables `scan-compare` reads and writes).
fn schema_db(path: &Path) {
    let c = Connection::open(path).unwrap();
    c.execute_batch(include_str!("scanner_review_schema.sql")).unwrap();
}

/// Scans `music` with `extra` flags, keeping the Rust result as a database: a stand-in for a Go database
/// with exactly what Go would write (the tests then change it to make one difference at a time).
fn rust_db(root: &Path, music: &Path, name: &str, extra: &[&str]) -> PathBuf {
    let schema_dir = root.join(format!("{name}-schema"));
    fs::create_dir_all(&schema_dir).unwrap();
    let schema = schema_dir.join("schema.db");
    schema_db(&schema);
    let keep_dir = root.join(format!("{name}-kept"));
    fs::create_dir_all(&keep_dir).unwrap();
    let keep = keep_dir.join("navidrome.db");
    let mut args: Vec<OsString> =
        ["--db", schema.to_str().unwrap(), "--music", music.to_str().unwrap(), "--keep-temp-db", keep.to_str().unwrap(), "--path-sep", "unix"]
            .iter()
            .map(OsString::from)
            .collect();
    args.extend(extra.iter().map(OsString::from));
    run(&OsString::from(CMD_SCAN_COMPARE), args, &|_| None).unwrap();
    let c = Connection::open(&keep).unwrap();
    c.execute("DROP TABLE IF EXISTS sonus_goview_album", []).unwrap();
    keep
}

fn compare(db: &Path, music: &Path, extra: &[&str]) -> (u8, serde_json::Value) {
    let mut args: Vec<OsString> =
        ["--db", db.to_str().unwrap(), "--music", music.to_str().unwrap(), "--json", "--path-sep", "unix"].iter().map(OsString::from).collect();
    args.extend(extra.iter().map(OsString::from));
    let (out, code) = run(&OsString::from(CMD_SCAN_COMPARE), args, &|_| None).unwrap();
    (code, serde_json::from_str(&out).unwrap())
}

fn library(root: &Path, dff_artist: &str) -> PathBuf {
    let music = root.join("music");
    fs::create_dir_all(music.join("Album")).unwrap();
    fs::create_dir_all(music.join("Other")).unwrap();
    let tags = |title: &str, artist: &str| id3(&[text(b"TIT2", &[title]), text(b"TPE1", &[artist]), text(b"TALB", &["Mixed"]), text(b"TPE2", &["Band"])]);
    fs::write(music.join("Album/01.dsf"), dsf(2_822_400, Some(&tags("One", "Band")))).unwrap();
    fs::write(music.join("Album/02.dff"), dff(705_600, Some(&tags("Two", dff_artist)), None)).unwrap();
    fs::write(music.join("Other/03.mp3"), [id3(&[text(b"TIT2", &["Three"]), text(b"TPE1", &["Solo"])]), mpeg_frames(30)].concat()).unwrap();
    music
}

#[test]
fn strict_is_the_default_and_lenient_is_opt_in() {
    let root = tmp("strict");
    let music = library(&root, "Band");
    // The Go view: what a Go that never reads .dff writes.
    let go = rust_db(&root, &music, "go", &["--go-formats-only"]);
    let (code, r) = compare(&go, &music, &["--go-formats-only"]);
    assert_eq!(code, 0, "{r}");
    assert_eq!(r["summary"]["column_diffs"], 0);
    assert_eq!(r["summary"]["expected_diffs"], 0);

    // One column differs: strict fails, lenient passes.
    let c = Connection::open(&go).unwrap();
    c.execute("UPDATE media_file SET title = 'Changed' WHERE path = 'Other/03.mp3'", []).unwrap();
    let (code, r) = compare(&go, &music, &["--go-formats-only"]);
    assert_eq!((code, r["summary"]["column_diffs"].as_u64()), (1, Some(1)), "{r}");
    let (code, _) = compare(&go, &music, &["--go-formats-only", "--lenient"]);
    assert_eq!(code, 0);
    c.execute("UPDATE media_file SET title = 'Three' WHERE path = 'Other/03.mp3'", []).unwrap();

    // A tolerance is gone: a duration 10 ms off, a bit rate 1 kbps off, an AAC-style NULL bit depth all fail.
    for (sql, col) in [
        ("UPDATE media_file SET duration = duration + 0.01 WHERE path = 'Other/03.mp3'", "duration"),
        ("UPDATE media_file SET bit_rate = bit_rate + 1 WHERE path = 'Other/03.mp3'", "bit_rate"),
        ("UPDATE media_file SET bit_depth = 16 WHERE path = 'Other/03.mp3'", "bit_depth"),
    ] {
        let copy = root.join(format!("tol-{col}.db"));
        fs::copy(&go, &copy).unwrap();
        Connection::open(&copy).unwrap().execute(sql, []).unwrap();
        let (code, r) = compare(&copy, &music, &["--go-formats-only"]);
        assert_eq!(code, 1, "{col}: {r}");
        assert!(r["diffs"].as_array().unwrap().iter().any(|d| d["column"] == col && d["severity"] == "COLUMN_DIFF"), "{col}: {r}");
    }

    // An empty Go codec (the old MP3s whose rows predate the column): see `an_empty_go_codec_is_a_difference_however_old_the_row`.

    // A folder hash Go would not have written fails (Go would re-import the folder).
    let copy = root.join("hash.db");
    fs::copy(&go, &copy).unwrap();
    Connection::open(&copy).unwrap().execute("UPDATE folder SET hash = 'x' WHERE name = 'Other'", []).unwrap();
    let (code, r) = compare(&copy, &music, &["--go-formats-only"]);
    assert_eq!(code, 1, "{r}");
    assert!(r["diffs"].as_array().unwrap().iter().any(|d| d["table"] == "folder" && d["column"] == "hash"));

    // A track's mtime (updated_at) is compared.
    let copy = root.join("mtime.db");
    fs::copy(&go, &copy).unwrap();
    Connection::open(&copy).unwrap().execute("UPDATE media_file SET updated_at = '2001-01-01 00:00:00+00:00' WHERE path = 'Other/03.mp3'", []).unwrap();
    let (code, r) = compare(&copy, &music, &["--go-formats-only"]);
    assert_eq!(code, 1);
    assert!(r["diffs"].as_array().unwrap().iter().any(|d| d["column"] == "updated_at"), "{r}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn duplicate_keys_are_reported_never_merged() {
    let root = tmp("dups");
    let music = library(&root, "Band");
    let go = rust_db(&root, &music, "go", &["--go-formats-only"]);
    let c = Connection::open(&go).unwrap();
    c.execute(
        "INSERT INTO folder (id, library_id, path, name, missing, parent_id, num_audio_files, num_playlists, image_files, images_updated_at, updated_at, created_at, hash)
         SELECT 'duplicate-id', library_id, path, name, missing, parent_id, num_audio_files, num_playlists, image_files, images_updated_at, updated_at, created_at, hash
         FROM folder WHERE name = 'Other'",
        [],
    )
    .unwrap();
    let (code, r) = compare(&go, &music, &["--go-formats-only"]);
    assert_eq!(code, 1);
    assert!(
        r["diffs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["table"] == "folder" && d["severity"] == "FATAL" && d["reason"].as_str().unwrap().contains("more than once")),
        "{r}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_dff_in_an_album_go_has_changes_only_aggregates_or_fails() {
    // Same artist: the DFF adds a song to "Mixed"; only song_count, duration, size, ... differ, all allow-listed.
    let root = tmp("dffagg");
    let music = library(&root, "Band");
    let go = rust_db(&root, &music, "go", &["--go-formats-only"]);
    let (code, r) = compare(&go, &music, &[]);
    assert_eq!(code, 0, "{r}");
    let rules: Vec<String> =
        r["expected_by_rule"].as_array().unwrap().iter().map(|e| format!("{}.{}", e["table"].as_str().unwrap(), e["column"].as_str().unwrap())).collect();
    assert!(rules.contains(&"album.song_count".to_string()) && rules.contains(&"media_file.<row>".to_string()), "{rules:?}");
    // --go-formats-only leaves the DFF out: no difference at all.
    let (code, r) = compare(&go, &music, &["--go-formats-only"]);
    assert_eq!((code, r["summary"]["expected_diffs"].as_u64()), (0, Some(0)));
    let _ = fs::remove_dir_all(&root);

    // Another artist on the DFF: the album's participants change, which is not an aggregate: it fails.
    let root = tmp("dffpart");
    let music = library(&root, "Guest");
    let go = rust_db(&root, &music, "go", &["--go-formats-only"]);
    let (code, r) = compare(&go, &music, &[]);
    assert_eq!(code, 1, "{r}");
    assert!(r["diffs"].as_array().unwrap().iter().any(|d| d["table"] == "album" && d["column"] == "participants" && d["severity"] == "COLUMN_DIFF"), "{r}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_go_that_reads_dff_is_held_to_its_dff_values() {
    // The "Go database" is the Rust scan's own: this tests that --go-reads-dff holds DFF rows to the database's
    // values, not what a Go that reads DFF writes (the DFF golden fixture, built with the frozen Navidrome, is).
    let root = tmp("dffgold");
    let music = library(&root, "Band");
    // A Go that reads .dff (mime_types.yaml overlay): DFF rows are ordinary rows.
    let go = rust_db(&root, &music, "go", &["--go-reads-dff"]);
    let (code, r) = compare(&go, &music, &["--go-reads-dff"]);
    assert_eq!((code, r["summary"]["expected_diffs"].as_u64()), (0, Some(0)), "{r}");
    Connection::open(&go).unwrap().execute("UPDATE media_file SET bit_rate = 5645 WHERE path = 'Album/02.dff'", []).unwrap();
    let (code, _) = compare(&go, &music, &["--go-reads-dff"]);
    assert_eq!(code, 1, "a DFF value Go did not write fails");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn go_formats_only_and_the_other_format_flags_exclude_each_other() {
    let root = tmp("flags");
    let db_dir = tmp("flags-db");
    let db = db_dir.join("x.db");
    schema_db(&db);
    for flag in ["--with-tak-tta", "--go-reads-dff"] {
        let err = run(
            &OsString::from(CMD_SCAN_COMPARE),
            ["--db", db.to_str().unwrap(), "--music", root.to_str().unwrap(), "--go-formats-only", flag].iter().map(OsString::from).collect(),
            &|_| None,
        )
        .unwrap_err();
        assert!(err.contains("contradicts"), "{err}");
    }
    let walked =
        walk_library_with(&root, 1, &ScannerConfig::default(), FolderIdStyle::Unix, FormatPolicy { with_tak_tta: true, ..Default::default() }).unwrap();
    assert_eq!(walked.folders.len(), 0, "an empty library leaves no folder (Go's GC removes the empty root)");
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&db_dir);
}

// ============================================================================
// The second review (an independent static review): each fix, measured where it changes what is read
// ============================================================================

/// An ID3v2.4 text frame with an explicit encoding and already-encoded fields.
fn text_raw(id: &[u8; 4], encoding: u8, fields: &[Vec<u8>]) -> Vec<u8> {
    let sep: &[u8] = if matches!(encoding, 1 | 2) { &[0, 0] } else { &[0] };
    let mut body = vec![encoding];
    body.extend(fields.join(sep));
    frame(id, &body)
}

/// UTF-16 text, little- or big-endian, with or without a byte-order mark.
fn utf16(s: &str, le: bool, bom: bool) -> Vec<u8> {
    let mut out = Vec::new();
    if bom {
        out.extend_from_slice(if le { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] });
    }
    for u in s.encode_utf16() {
        out.extend_from_slice(&if le { u.to_le_bytes() } else { u.to_be_bytes() });
    }
    out
}

/// `n` ADTS frames (MPEG-4 AAC LC, 44.1 kHz, `channels` channels, 200 bytes each, silent payload).
fn adts_frames(n: usize, channels: u8) -> Vec<u8> {
    let len = 200usize;
    let mut out = Vec::new();
    for _ in 0..n {
        let mut f = vec![0u8; len];
        f[0] = 0xFF;
        f[1] = 0xF1;
        f[2] = 0x40 | (4 << 2) | ((channels >> 2) & 1);
        f[3] = ((channels & 3) << 6) | ((len >> 11) & 3) as u8;
        f[4] = ((len >> 3) & 0xFF) as u8;
        f[5] = (((len & 7) << 5) | 0x1F) as u8;
        f[6] = 0xFC;
        out.extend(f);
    }
    out
}

/// A one-second 16-bit stereo WAV with an `id3 ` chunk.
fn wav_with_id3(tag: &[u8]) -> Vec<u8> {
    let mut fmt = Vec::new();
    for v in [1u16, 2] {
        fmt.extend_from_slice(&v.to_le_bytes());
    }
    fmt.extend_from_slice(&44_100u32.to_le_bytes());
    fmt.extend_from_slice(&176_400u32.to_le_bytes());
    fmt.extend_from_slice(&4u16.to_le_bytes());
    fmt.extend_from_slice(&16u16.to_le_bytes());
    let body = [b"WAVE".to_vec(), riff_chunk(b"fmt ", &fmt), riff_chunk(b"data", &vec![0u8; 176_400]), riff_chunk(b"id3 ", tag)].concat();
    [b"RIFF".to_vec(), (body.len() as u32).to_le_bytes().to_vec(), body].concat()
}

/// A one-second 16-bit stereo AIFF with an `ID3 ` chunk.
fn aiff_with_id3(tag: &[u8]) -> Vec<u8> {
    let chunk = |id: &[u8; 4], body: &[u8]| {
        let mut out = id.to_vec();
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
        out
    };
    let mut comm = Vec::new();
    comm.extend_from_slice(&2u16.to_be_bytes());
    comm.extend_from_slice(&44_100u32.to_be_bytes());
    comm.extend_from_slice(&16u16.to_be_bytes());
    comm.extend_from_slice(&[0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]);
    let ssnd = vec![0u8; 8 + 176_400];
    let body = [b"AIFF".to_vec(), chunk(b"COMM", &comm), chunk(b"SSND", &ssnd), chunk(b"ID3 ", tag)].concat();
    [b"FORM".to_vec(), (body.len() as u32).to_be_bytes().to_vec(), body].concat()
}

/// A track's participants, as Navidrome maps the tags read from it.
fn participants_of(info: &ExtractedInfo) -> serde_json::Value {
    let cfg = ScannerConfig::default();
    let mappings = TagMappings::from_config(&cfg);
    let mf = Metadata::new("A/01.mp3", info, FileMeta::default(), &mappings).to_media_file(1, "f", &cfg, &mappings);
    serde_json::from_str(&mf.participants.to_db_json()).unwrap()
}

fn names(p: &serde_json::Value, role: &str) -> Vec<String> {
    p[role].as_array().map(|a| a.iter().map(|x| x["name"].as_str().unwrap().to_string()).collect()).unwrap_or_default()
}

#[test]
fn involved_people_frames_are_taglibs_field_lists() {
    let mp3 = |frames: Vec<Vec<u8>>| read(&[id3(&[vec![text(b"TIT2", &["T"])], frames].concat()), mpeg_frames(20)].concat(), "mp3");
    // Names split on commas keep the space TagLib's split leaves; Navidrome trims it in the participant
    // (measured: "Eng B, Eng C" gives the engineers "Eng B" and "Eng C").
    let info = mp3(vec![text(b"TIPL", &["engineer", "Eng B, Eng C"]), text(b"TMCL", &["piano", "Pia A, Pia B"])]);
    assert_eq!(info.tags["engineer"], vec!["Eng B", " Eng C"]);
    assert_eq!(info.tags["performer:piano"], vec!["Pia A", " Pia B"]);
    let p = participants_of(&info);
    assert_eq!(names(&p, "engineer"), vec!["Eng B", "Eng C"]);
    assert_eq!(names(&p, "performer"), vec!["Pia A", "Pia B"]);
    // An odd field count drops a TMCL as it drops a TIPL; an empty field is skipped before pairing, so an empty
    // person makes the count odd, or shifts the pairs after it (all measured).
    for frames in [vec!["guitar", "Gui G", "bass"], vec!["guitar", "", "bass", "Ba B"]] {
        let t = mp3(vec![text(b"TMCL", &frames)]).tags;
        assert!(!t.keys().any(|k| k.starts_with("performer")), "{frames:?}: {t:?}");
    }
    assert_eq!(mp3(vec![text(b"TMCL", &["guitar", "", "bass", ""])]).tags["performer:guitar"], vec!["bass"]);
    assert_eq!(mp3(vec![text(b"TIPL", &["producer", "", "engineer", ""])]).tags["producer"], vec!["engineer"]);
    assert_eq!(mp3(vec![text(b"TIPL", &["Producer", "Prod Case"])]).tags["producer"], vec!["Prod Case"]);
    // UTF-16: a field without a byte-order mark takes the first field's (little- or big-endian); UTF-16BE has
    // none (measured).
    let frames = |enc: u8, a: Vec<u8>, b: Vec<u8>| vec![text_raw(b"TIPL", enc, &[a, b])];
    assert_eq!(mp3(frames(1, utf16("producer", true, true), utf16("Prod First", true, false))).tags["producer"], vec!["Prod First"]);
    assert_eq!(mp3(frames(1, utf16("producer", false, true), utf16("Prod First BE", false, false))).tags["producer"], vec!["Prod First BE"]);
    assert_eq!(mp3(frames(2, utf16("producer", false, false), utf16("Prod BE", false, false))).tags["producer"], vec!["Prod BE"]);
    // With no mark at all TagLib decodes the instrument as empty and drops the frame; `lofty` refuses the whole
    // tag, so the frame is left out of it and the rest of the tag and the audio are still read (measured).
    let info = mp3(vec![text_raw(b"TMCL", 1, &[utf16("guitar", true, false), utf16("Gui None", true, false)]), text(b"TPE1", &["Still Read"])]);
    assert!(!info.tags.keys().any(|k| k.starts_with("performer")), "{:?}", info.tags);
    assert_eq!(info.tags["tpe1"], vec!["Still Read"]);
    assert_eq!((info.audio_properties.codec.as_str(), info.audio_properties.bit_rate), ("MP3", 128));
    assert!(info.warnings.iter().any(|w| w.contains("TMCL")), "{:?}", info.warnings);
}

#[test]
fn odd_involved_frames_are_dropped_in_every_format_that_carries_id3v2() {
    let odd = id3(&[text(b"TIT2", &["Odd"]), text(b"TIPL", &["producer", "Prod P", "engineer"]), text(b"TMCL", &["guitar", "Gui G", "bass"])]);
    let even = id3(&[text(b"TIT2", &["Even"]), text(b"TIPL", &["producer", "Prod Q"]), text(b"TMCL", &["drums", "Dru D"])]);
    let files = |tag: &[u8]| -> Vec<(&'static str, Vec<u8>)> {
        vec![
            ("flac", [tag.to_vec(), flac_streaminfo(44_100 * 3, &[0u8; 300])].concat()),
            ("aac", [tag.to_vec(), adts_frames(10, 2)].concat()),
            ("wav", wav_with_id3(tag)),
            ("aiff", aiff_with_id3(tag)),
        ]
    };
    // Measured: a FLAC's, an ADTS file's, a WAV's and an AIFF's ID3v2 lose an odd TIPL and an odd TMCL.
    for (ext, f) in files(&odd) {
        let t = read(&f, ext).tags;
        assert!(t.values().flatten().any(|v| v == "Odd"), ".{ext}: {t:?}");
        assert!(!t.contains_key("producer") && !t.contains_key("engineer") && !t.keys().any(|k| k.starts_with("performer")), ".{ext}: {t:?}");
    }
    for (ext, f) in files(&even) {
        let t = read(&f, ext).tags;
        assert_eq!((t["producer"].clone(), t["performer:drums"].clone()), (vec!["Prod Q".to_string()], vec!["Dru D".to_string()]), ".{ext}");
    }
}

#[test]
fn adts_is_read_the_way_taglibs_mpeg_reader_reads_it() {
    // Measured: the first header's sample rate and channel configuration, no bit rate, no length, codec AAC.
    for channels in [1u8, 2, 6] {
        let f = [id3(&[text(b"TIT2", &["ADTS"])]), adts_frames(10, channels)].concat();
        let info = read(&f, "aac");
        let p = &info.audio_properties;
        assert_eq!((p.codec.as_str(), p.sample_rate, p.channels, p.bit_rate, p.duration_ms, p.bit_depth), ("AAC", 44_100, i32::from(channels), 0, 0, 0));
        assert_eq!(info.tags["tit2"], vec!["ADTS"]);
    }
    // One frame (nothing to check it against) or no ADTS at all: no properties and no codec (measured).
    for f in [adts_frames(1, 2), vec![0x11u8; 2048]] {
        assert!(adts_props(&mut Cursor::new(&f), f.len() as u64).is_none());
        assert_eq!(read(&f, "aac").audio_properties, AudioProperties::default());
    }
    // An APE or an ID3v1 tag counts when there is no ID3v2: TagLib reads `.aac` as an MPEG file (measured).
    let f = [adts_frames(10, 2), ape_tag(&[("Title", "ADTS APE")])].concat();
    assert_eq!(read(&f, "aac").tags["title"], vec!["ADTS APE"]);
    let f = [adts_frames(10, 2), id3v1("ADTS V1", 255)].concat();
    assert_eq!(read(&f, "aac").tags["title"], vec!["ADTS V1"]);
}

#[test]
fn dates_and_synced_lyrics_use_gos_ascii_classes() {
    assert_eq!(parse_date("2020-01\u{1F600}"), "2020", "Go cuts 10 bytes inside the emoji: no YYYY-MM is left (measured)");
    assert_eq!(parse_date("2020-01-02\u{1F600}"), "2020-01-02");
    assert_eq!(parse_date("2020-01"), "2020-01");
    assert_eq!(parse_date("2０２０"), "", "full-width digits are no year (measured)");
    assert_eq!(parse_date("1٢٣٤"), "", "nor Arabic-Indic ones (measured)");
    assert_eq!(date_year("2020-05-06"), 2020);
    assert_eq!(date_year("2０20"), 0, "Atoi of four bytes that are not four digits");
    assert_eq!(date_year("20"), 0);
    assert_eq!(date_year(""), 0);
    let synced = |s: &str| parse_lrc("xxx", s).map(|l| l.synced);
    assert_eq!(synced(" \t[00:01.00]space line"), Some(true));
    assert_eq!(synced("\u{b}[00:01.00]vertical tab line"), Some(false), "RE2's \\s has no vertical tab (measured)");
    assert_eq!(synced("\u{3000}[00:01.00]ideographic line"), Some(false), "nor any Unicode space (measured)");
}

#[test]
fn mp4_codec_and_mdat_bit_rate_are_taglibs() {
    let entry = |kind: &[u8; 4], oti: u8, avg: u32| {
        let mut e = vec![0u8; 28];
        e[16..18].copy_from_slice(&2u16.to_be_bytes());
        e[18..20].copy_from_slice(&16u16.to_be_bytes());
        e[24..26].copy_from_slice(&44_100u16.to_be_bytes());
        let mut esds = vec![0u8; 4];
        esds.extend_from_slice(&[0x03, 0x19, 0, 1, 0, 0x04, 0x11, oti, 0x15, 0, 0, 0]);
        esds.extend_from_slice(&64_000u32.to_be_bytes());
        esds.extend_from_slice(&avg.to_be_bytes());
        atom(kind, &[e, atom(b"esds", &esds)].concat())
    };
    // Any `mp4a` entry is AAC to go-taglib, even with MP3 inside; a FLAC entry has no codec (measured).
    let f = mp4_with_stsd(&entry(b"mp4a", 0x6B, 128_000), 220_500);
    assert_eq!(mp4_props(&mut Cursor::new(&f), f.len() as u64).unwrap().codec, "AAC");
    let f = mp4_with_stsd(&entry(b"fLaC", 0x40, 128_000), 220_500);
    assert_eq!(mp4_props(&mut Cursor::new(&f), f.len() as u64).unwrap().codec, "");
    // No average bit rate: whole mdat atoms (header included) * 8 / length in integers, not the maximum bit
    // rate, and an invalid atom after the mdat changes nothing (measured: a 48387-byte mdat over 10 ms is 38709).
    let f = mp4_with_stsd(&entry(b"mp4a", 0x40, 0), 441);
    assert_eq!(mp4_props(&mut Cursor::new(&f), f.len() as u64).unwrap().bit_rate, Some(1008 * 8 / 10));
    let bad = [f, vec![0, 0, 0, 3], b"free".to_vec()].concat();
    assert_eq!(mp4_props(&mut Cursor::new(&bad), bad.len() as u64).unwrap().bit_rate, Some(806));
}

#[test]
fn a_one_frame_mpeg_stream_has_no_audio_properties() {
    // Measured: TagLib needs a second frame header to accept the first.
    let f = [id3(&[text(b"TIT2", &["One Frame"])]), mpeg_frames(1)].concat();
    let info = read(&f, "mp3");
    let p = &info.audio_properties;
    assert_eq!((p.codec.as_str(), p.bit_rate, p.duration_ms), ("", 0, 0));
    assert_eq!(info.tags["tit2"], vec!["One Frame"]);
    // A second header, even of a frame cut short, is enough (measured: MP3, 128 kbps).
    let f = [id3(&[text(b"TIT2", &["Cut"])]), mpeg_frames(1), vec![0xFF, 0xFB, 0x90, 0x00], vec![0u8; 96]].concat();
    let p = read(&f, "mp3").audio_properties;
    assert_eq!((p.codec.as_str(), p.bit_rate), ("MP3", 128));
}

/// An ASF header holding only a File Properties object.
fn asf_with_play_duration(play_100ns: u64, preroll_ms: u64) -> Vec<u8> {
    let file_props: [u8; 16] = [0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65];
    let mut body = vec![0u8; 80];
    body[40..48].copy_from_slice(&play_100ns.to_le_bytes());
    body[56..64].copy_from_slice(&preroll_ms.to_le_bytes());
    let mut object = file_props.to_vec();
    object.extend_from_slice(&104u64.to_le_bytes());
    object.extend_from_slice(&body);
    let mut file = asf::ASF_HEADER_GUID.to_vec();
    file.extend_from_slice(&((30 + object.len()) as u64).to_le_bytes());
    file.extend_from_slice(&1u32.to_le_bytes());
    file.extend_from_slice(&[1, 2]);
    file.extend_from_slice(&object);
    file
}

#[test]
fn wma_length_rounds_half_up_before_navidromes_10_ms_rounding() {
    // Measured with a 6.1 s play duration and a 3100 ms preroll patched by a few tenths of a millisecond:
    // +4.5 ms and +4.7 ms are 3.01 s in Navidrome (3005 ms, rounded), +4.4 ms is 3.00 s.
    for (add_100ns, want_ms) in [(45_000u64, 3010u64), (47_000, 3010), (44_000, 3000), (0, 3000)] {
        let f = asf_with_play_duration(61_000_000 + add_100ns, 3100);
        let info = asf::parse(&mut Cursor::new(&f), f.len() as u64).unwrap();
        assert_eq!(info.audio_properties.duration_ms, want_ms, "+{add_100ns}");
    }
}

#[test]
fn an_mp3_with_an_id3v2_tag_over_the_cap_is_read_frame_by_frame() {
    let ape = ape_tag(&[("Title", "APE Behind")]);
    let small = [id3(&[text(b"TIT2", &["Big"])]), mpeg_frames(30), ape.clone()].concat();
    let want = read(&small, "mp3").audio_properties;
    let f = [id3(&[text(b"TIT2", &["Big"]), apic(21 * 1024 * 1024), text(b"TALB", &["After"])]), mpeg_frames(30), ape.clone()].concat();
    let info = read(&f, "mp3");
    assert_eq!(info.audio_properties, want, "the audio after the tag is read as without the picture");
    assert_eq!((info.tags["tit2"].clone(), info.tags["talb"].clone()), (vec!["Big".to_string()], vec!["After".to_string()]));
    assert!(info.has_picture && info.warnings.iter().any(|w| w.contains("picture")), "{:?}", info.warnings);
    assert!(!info.tags.contains_key("title"), "the APE tag behind a non-empty ID3v2 is not read");
    // A tag holding only the picture is not empty either: the APE tag stays unread (measured: the title is the
    // file name).
    let f = [id3(&[apic(21 * 1024 * 1024)]), mpeg_frames(30), ape].concat();
    let info = read(&f, "mp3");
    assert!(info.tags.is_empty() && info.has_picture, "{:?}", info.tags);
    assert_eq!(info.audio_properties, want);
}

#[test]
fn a_wal_restarted_during_the_copy_is_noticed_by_its_header() {
    let dir = tmp("walsalt");
    let db = dir.join("navidrome.db");
    let writer = Connection::open(&db).unwrap();
    writer.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0; CREATE TABLE t (v INTEGER); INSERT INTO t VALUES (1);").unwrap();
    let wal = dir.join("navidrome.db-wal");
    let copy_dir = tmp("walsaltcopy");
    let attempts = std::cell::Cell::new(0u32);
    snapshot_wal_db(&db, &copy_dir, &|attempt| {
        attempts.set(attempt + 1);
        if attempt == 0 {
            // Another checkpoint sequence and other salts, same size and modification time: only the header tells.
            use std::io::{Seek, SeekFrom, Write};
            let mtime = fs::metadata(&wal).unwrap().modified().unwrap();
            let mut header = fs::read(&wal).unwrap()[WAL_HEADER_CHECKED.start as usize..WAL_HEADER_CHECKED.end as usize].to_vec();
            header.iter_mut().for_each(|b| *b ^= 0x5A);
            let mut f = fs::OpenOptions::new().write(true).open(&wal).unwrap();
            f.seek(SeekFrom::Start(WAL_HEADER_CHECKED.start)).unwrap();
            f.write_all(&header).unwrap();
            f.set_modified(mtime).unwrap();
        }
    })
    .unwrap();
    assert_eq!(attempts.get(), 2, "the first copy is refused and the copy made again");
    assert_eq!(fs::read(copy_dir.join("input.db-wal")).unwrap(), fs::read(&wal).unwrap(), "the copy is of the -wal as it is now");
    drop(writer);
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&copy_dir);
}

#[cfg(windows)]
#[test]
fn keep_temp_db_refuses_an_alternate_data_stream() {
    let root = tmp("keepads");
    let db_dir = root.join("data");
    let out = root.join("out");
    for d in [&db_dir, &out] {
        fs::create_dir_all(d).unwrap();
    }
    let db = db_dir.join("navidrome.db");
    fs::write(&db, b"not touched").unwrap();
    let existing = out.join("existing.db");
    fs::write(&existing, b"keep me").unwrap();
    for name in ["existing.db:stream", "new.db:stream"] {
        let err = create_keep_db_file(&out.join(name), &db, std::slice::from_ref(&db_dir)).unwrap_err();
        assert!(err.contains("alternate data stream"), "{err}");
    }
    assert_eq!(fs::read(&existing).unwrap(), b"keep me");
    assert!(!out.join("new.db").exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_walk_counts_files_by_extension_and_the_gc_keeps_folders_with_tracks() {
    let lib = tmp("byext");
    fs::create_dir_all(lib.join("A")).unwrap();
    fs::write(lib.join("A/01.dsf"), dsf(2_822_400, None)).unwrap();
    fs::write(lib.join("A/02.DSF"), dsf(2_822_400, None)).unwrap();
    fs::write(lib.join("A/rip.cue"), b"FILE").unwrap();
    fs::write(lib.join("A/rip.log"), b"log").unwrap();
    fs::write(lib.join("A/README"), b"x").unwrap();
    fs::write(lib.join("A/cover.svg"), b"<svg/>").unwrap();
    let walked = walk_library(&lib, 1, &ScannerConfig::default(), FolderIdStyle::Unix).unwrap();
    assert_eq!(walked.audio_by_ext.iter().map(|(k, v)| (k.as_str(), *v)).collect::<Vec<_>>(), vec![("dsf", 2)]);
    assert_eq!(walked.other_by_ext.iter().map(|(k, v)| (k.as_str(), *v)).collect::<Vec<_>>(), vec![("", 1), ("cue", 1), ("log", 1)]);
    let a = walked.folders.iter().find(|f| f.rel_path == "A").unwrap();
    assert_eq!(a.image_files, vec!["cover.svg"], "an SVG is an image (Go's built-in MIME table, measured)");
    let _ = fs::remove_dir_all(&lib);

    // Go's purgeEmpty also keeps a folder a track row points at (a missing track keeps its folder).
    let folder = |id: &str, parent: &str| WalkedFolder {
        id: id.into(),
        library_id: 1,
        path: String::new(),
        name: id.into(),
        rel_path: id.into(),
        parent_id: parent.into(),
        num_audio_files: 0,
        num_playlists: 0,
        num_sub_folders: 0,
        image_files: Vec::new(),
        images_updated_at: None,
        mod_time: FileMeta::default().mod_time,
        hash: String::new(),
        audio_files: Vec::new(),
        go_view: None,
    };
    let folders = vec![folder("root", ""), folder("a", "root"), folder("b", "root")];
    let kept: Vec<String> = purge_empty_folders(folders.clone(), &std::collections::HashSet::new()).into_iter().map(|f| f.id).collect();
    assert_eq!(kept, vec!["root"]);
    let with_track: std::collections::HashSet<String> = ["b".to_string()].into_iter().collect();
    let kept: Vec<String> = purge_empty_folders(folders, &with_track).into_iter().map(|f| f.id).collect();
    assert_eq!(kept, vec!["root", "b"]);
}

/// Makes a symbolic link to a file, or says visibly why this test cannot (Windows without the right to).
fn symlink_file(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(target, link);
    match made {
        Ok(()) => true,
        Err(e) => {
            eprintln!("SKIPPED: cannot create a symbolic link here ({e}); this test checks nothing on this machine");
            false
        }
    }
}

#[test]
fn symbolic_links_are_followed_where_go_follows_them() {
    let root = tmp("symlinks");
    // The walk: a linked track is its target (size, times), but the folder's hash and time use the link (lstat).
    let lib = root.join("music");
    fs::create_dir_all(lib.join("real")).unwrap();
    fs::create_dir_all(lib.join("links")).unwrap();
    let target = lib.join("real/01.dsf");
    fs::write(&target, dsf(2_822_400, None)).unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(10 * 24 * 3600);
    fs::File::options().write(true).open(&target).unwrap().set_modified(later).unwrap();
    if !symlink_file(&target, &lib.join("links/01.dsf")) {
        let _ = fs::remove_dir_all(&root);
        return;
    }
    let walked = walk_library(&lib, 1, &ScannerConfig::default(), FolderIdStyle::Unix).unwrap();
    let links = walked.folders.iter().find(|f| f.rel_path == "links").unwrap();
    let track = &links.audio_files[0];
    assert_eq!(track.meta.size, fs::metadata(&target).unwrap().len() as i64);
    assert_eq!(std::time::SystemTime::from(track.meta.mod_time), later, "the track is the target's");
    assert!(std::time::SystemTime::from(links.mod_time) < later, "the folder's time is the link's own");

    // The database: a linked --db is read with the -wal beside its target.
    let data = root.join("data");
    fs::create_dir_all(&data).unwrap();
    let db = data.join("navidrome.db");
    let writer = Connection::open(&db).unwrap();
    writer.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0; CREATE TABLE t (v INTEGER); INSERT INTO t VALUES (1), (2);").unwrap();
    let link = root.join("navidrome-link.db");
    assert!(symlink_file(&db, &link));
    let ro = ReadOnlyInputDb::open(&link, std::slice::from_ref(&data)).unwrap();
    let n: i64 = ro.conn.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 2, "the rows only in the target's -wal are seen");
    drop(ro);
    drop(writer);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn an_empty_go_codec_is_a_difference_however_old_the_row() {
    // Decision 9: no row's codec is excused, not even one older than Go's codec column that Go never re-read. Against
    // a real library, compare a copy Go has fully rescanned (`docs/scanner.md` §4.7), which rewrites every codec.
    let root = tmp("stale");
    let music = library(&root, "Band");
    let go = rust_db(&root, &music, "go", &["--go-formats-only"]);
    let c = Connection::open(&go).unwrap();
    c.execute("UPDATE media_file SET codec = '', created_at = '2001-01-01 00:00:00+00:00' WHERE path = 'Other/03.mp3'", []).unwrap();
    // What the removed cause checked: a codec migration after the row was inserted and the file last changed, and no
    // full scan since. None of it matters now.
    c.execute_batch(
        "CREATE TABLE goose_db_version (id INTEGER PRIMARY KEY AUTOINCREMENT, version_id INTEGER NOT NULL, is_applied INTEGER NOT NULL, tstamp TIMESTAMP);
         INSERT INTO goose_db_version (version_id, is_applied, tstamp) VALUES (20260307175815, 1, '2999-01-01 00:00:00');
         CREATE TABLE property (id varchar(255) NOT NULL PRIMARY KEY, value varchar(255) DEFAULT '' NOT NULL);
         INSERT INTO property (id, value) VALUES ('LastScanType', 'quick');",
    )
    .unwrap();
    let (code, r) = compare(&go, &music, &["--go-formats-only"]);
    assert_eq!(code, 1, "{r}");
    let codec: Vec<&serde_json::Value> = r["diffs"].as_array().unwrap().iter().filter(|d| d["column"] == "codec").collect();
    assert!(codec.len() == 1 && codec[0]["severity"] == "COLUMN_DIFF" && codec[0]["go"] == "" && codec[0]["rust"] == "MP3", "{r}");
    assert_eq!(r["summary"]["column_diffs"], 1, "the carried created_at is no difference: {r}");
    assert!(r["allow_list"].as_array().unwrap().iter().all(|rule| rule["column"] != "codec"), "{r}");
    // The flag that excused it is gone: an old invocation fails loudly instead of comparing something else.
    let err = run(
        &OsString::from(CMD_SCAN_COMPARE),
        ["--db", go.to_str().unwrap(), "--music", music.to_str().unwrap(), "--allow-stale-codec"].iter().map(OsString::from).collect(),
        &|_| None,
    )
    .unwrap_err();
    assert!(err.contains("unknown argument: --allow-stale-codec"), "{err}");
    let _ = fs::remove_dir_all(&root);
}

/// `(severity, go, rust)` of the first difference in `table.col`.
fn diff_of(r: &serde_json::Value, table: &str, col: &str) -> Option<(String, String, String)> {
    r["diffs"].as_array().unwrap().iter().find(|d| d["table"] == table && d["column"] == col).map(|d| {
        let s = |k: &str| d[k].as_str().unwrap_or("").to_string();
        (s("severity"), s("go"), s("rust"))
    })
}

/// A column of the row at `path` in a scanned database.
fn track_text(db: &Path, path: &str, col: &str) -> String {
    Connection::open(db).unwrap().query_row(&format!("SELECT {col} FROM media_file WHERE path = ?1"), [path], |r| r.get(0)).unwrap()
}

/// `(stored, derived)` of each album whose carried `created_at` differs from the one derived from its tracks.
fn album_differs(r: &serde_json::Value) -> Vec<(String, String)> {
    r["album_created_at_stored_differs_from_derived"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["stored"].as_str().unwrap().to_string(), a["derived"].as_str().unwrap().to_string()))
        .collect()
}

/// The `created_at` of the only album in a scanned database.
fn album_created(db: &Path) -> String {
    Connection::open(db).unwrap().query_row("SELECT created_at FROM album", [], |r| r.get(0)).unwrap()
}

/// Two discs of one album, one track each.
fn two_discs(root: &Path) -> PathBuf {
    let music = root.join("music");
    for d in ["Disc1", "Disc2"] {
        fs::create_dir_all(music.join(d)).unwrap();
    }
    let tags = |t: &str| id3(&[text(b"TIT2", &[t]), text(b"TPE1", &["Band"]), text(b"TALB", &["Two Discs"]), text(b"TPE2", &["Band"])]);
    fs::write(music.join("Disc1/01.dsf"), dsf(2_822_400, Some(&tags("One")))).unwrap();
    fs::write(music.join("Disc2/01.dsf"), dsf(2_822_400, Some(&tags("Two")))).unwrap();
    music
}

#[test]
fn insert_only_times_are_gos_album_created_at_included() {
    // Go writes media_file.birth_time and created_at, and album.created_at, once, on the first insert, and never updates
    // them; a scan into its database keeps them. So the comparison carries Go's values over for every track and album Go
    // has, and they compare exactly. The album's created_at is still derived from the tracks' as Go derives it, and an
    // album whose stored value differs is listed, without failing the run.
    let root = tmp("births");
    let music = two_discs(&root);
    let go = rust_db(&root, &music, "go", &["--go-formats-only"]);
    let c = Connection::open(&go).unwrap();
    let disc1 = track_text(&go, "Disc1/01.dsf", "birth_time");
    let original = album_created(&go);
    assert_eq!(original, disc1, "new tracks share one created_at, so the first folder in walk order wins");

    // Go's times for Disc1 are not the file's (a file replaced since Go stored it, or a scan on a filesystem without
    // birth times): carried over verbatim, offset and all, they are no difference. Nor is the album's created_at, which
    // Go never updates; but the derivation from the carried times now gives b1, so the report lists the album.
    let (b1, c1) = ("2001-01-01 00:00:00+05:30", "2001-01-02 00:00:00.123456789+05:30");
    c.execute("UPDATE media_file SET birth_time = ?1, created_at = ?2 WHERE path = 'Disc1/01.dsf'", [b1, c1]).unwrap();
    let keep = root.join("kept1.db");
    let (code, r) = compare(&go, &music, &["--go-formats-only", "--keep-temp-db", keep.to_str().unwrap()]);
    assert_eq!((code, r["summary"]["column_diffs"].as_u64(), r["summary"]["expected_diffs"].as_u64()), (0, Some(0), Some(0)), "{r}");
    assert_eq!((r["summary"]["times_carried_from_go"].as_u64(), r["summary"]["albums_created_at_carried_from_go"].as_u64()), (Some(2), Some(1)));
    assert_eq!(album_differs(&r), vec![(original.clone(), b1.to_string())], "{r}");
    assert_eq!((track_text(&keep, "Disc1/01.dsf", "birth_time"), track_text(&keep, "Disc1/01.dsf", "created_at")), (b1.into(), c1.into()));
    assert_eq!(album_created(&keep), original, "Go's album created_at is written back as stored");
    // Once Go's stored value is the derived one, nothing is listed.
    c.execute("UPDATE album SET created_at = ?1", [b1]).unwrap();
    let (code, r) = compare(&go, &music, &["--go-formats-only"]);
    assert_eq!((code, album_differs(&r)), (0, Vec::new()), "{r}");

    // Go stored Disc2 first (its track's created_at is the album's earliest): the derivation takes Disc2's oldest birth
    // time, whatever the walk order. No allow-list entry is needed for the order Go's folder workers ran in.
    c.execute("UPDATE media_file SET created_at = '2000-12-31 00:00:00+00:00' WHERE path = 'Disc2/01.dsf'", []).unwrap();
    let disc2 = track_text(&go, "Disc2/01.dsf", "birth_time");
    let (code, r) = compare(&go, &music, &["--go-formats-only"]);
    assert_eq!((code, album_differs(&r)), (0, vec![(b1.to_string(), disc2.clone())]), "{r}");
    c.execute("UPDATE album SET created_at = ?1", [&disc2]).unwrap();
    let (code, r) = compare(&go, &music, &["--go-formats-only"]);
    assert_eq!((code, album_differs(&r), r["summary"]["expected_diffs"].as_u64()), (0, Vec::new(), Some(0)), "{r}");
    // What is left on the allow-list is only about files Go never imports.
    assert!(r["allow_list"].as_array().unwrap().iter().all(|rule| rule["cause"].as_str().unwrap().starts_with("new-format-")), "{r}");

    // A track new to Go comes after every track Go has, whatever their stored clocks say: Go has no row for Disc2 now,
    // and Disc1's created_at lies in the future, yet Disc1 is still the folder Go stored first.
    c.execute_batch(
        "UPDATE media_file SET created_at = '2999-01-01 00:00:00+00:00' WHERE path = 'Disc1/01.dsf';
         DELETE FROM media_file_artists WHERE media_file_id = (SELECT id FROM media_file WHERE path = 'Disc2/01.dsf');
         DELETE FROM media_file WHERE path = 'Disc2/01.dsf';",
    )
    .unwrap();
    let (_, r) = compare(&go, &music, &["--go-formats-only"]);
    assert_eq!(album_differs(&r), vec![(disc2, b1.to_string())], "{r}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn times_go_stored_that_are_not_times_are_not_carried() {
    let root = tmp("badtimes");
    let music = two_discs(&root);
    let go = rust_db(&root, &music, "go", &["--go-formats-only"]);
    let c = Connection::open(&go).unwrap();
    // A track's: computed as for a track new to Go, so the difference shows, with a warning about Go's database (its
    // raw value cut short).
    let long = format!("garbage{}", "x".repeat(500));
    c.execute("UPDATE media_file SET birth_time = ?1 WHERE path = 'Disc1/01.dsf'", [&long]).unwrap();
    // An album's: derived as for an album new to Go, so that difference shows too.
    c.execute("UPDATE album SET created_at = 'not a time'", []).unwrap();
    let (code, r) = compare(&go, &music, &["--go-formats-only"]);
    assert_eq!(code, 1, "{r}");
    assert_eq!(diff_of(&r, "media_file", "birth_time").map(|d| d.0), Some("COLUMN_DIFF".into()), "{r}");
    assert_eq!(diff_of(&r, "album", "created_at").map(|d| (d.0, d.1)), Some(("COLUMN_DIFF".into(), "not a time".into())), "{r}");
    assert_eq!((r["summary"]["times_carried_from_go"].as_u64(), r["summary"]["albums_created_at_carried_from_go"].as_u64()), (Some(1), Some(0)));
    let warnings: Vec<&str> = r["go_db_warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).collect();
    assert!(warnings.iter().any(|w| w.starts_with("Disc1/01.dsf: Go's birth_time \"garbage") && w.len() < 300), "{warnings:?}");
    assert!(warnings.iter().any(|w| w.contains("Go's created_at \"not a time\" is not a time")), "{warnings:?}");
    assert!(r["warnings"].as_array().unwrap().iter().all(|w| !w.as_str().unwrap().contains("is not a time")), "kept apart from the walk's: {r}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_missing_row_and_a_duplicated_path_carry_as_go_matches_them() {
    let root = tmp("carrymatch");
    let music = library(&root, "Band");
    let go = rust_db(&root, &music, "go", &["--go-formats-only"]);
    let c = Connection::open(&go).unwrap();
    // A row Go marked missing: its file is back, Go's next scan matches it by path and keeps its times, so they are
    // carried; the comparison still shows the row itself (Go's present rows have no such path).
    let (m1, m2) = ("2002-02-02 02:02:02+00:00", "2002-02-03 02:02:02+00:00");
    c.execute("UPDATE media_file SET missing = 1, birth_time = ?1, created_at = ?2 WHERE path = 'Other/03.mp3'", [m1, m2]).unwrap();
    // A path twice: Go's lookup returns the first row by rowid (here a missing one), not the present one.
    let (first_birth, first_created) = (track_text(&go, "Album/01.dsf", "birth_time"), track_text(&go, "Album/01.dsf", "created_at"));
    c.execute_batch(
        "CREATE TEMP TABLE t AS SELECT * FROM media_file WHERE path = 'Album/01.dsf';
         UPDATE t SET id = 'second-row', birth_time = '2003-03-03 03:03:03+00:00', created_at = '2003-03-04 03:03:03+00:00';
         INSERT INTO media_file SELECT * FROM t;
         UPDATE media_file SET missing = 1 WHERE path = 'Album/01.dsf' AND id != 'second-row';",
    )
    .unwrap();
    let keep = root.join("kept.db");
    let (code, r) = compare(&go, &music, &["--go-formats-only", "--keep-temp-db", keep.to_str().unwrap()]);
    assert_eq!(code, 1, "{r}");
    assert_eq!((track_text(&keep, "Other/03.mp3", "birth_time"), track_text(&keep, "Other/03.mp3", "created_at")), (m1.into(), m2.into()));
    assert!(r["diffs"].as_array().unwrap().iter().any(|d| d["table"] == "media_file" && d["row"] == "Other/03.mp3" && d["severity"] == "FATAL"), "{r}");
    assert_eq!((track_text(&keep, "Album/01.dsf", "birth_time"), track_text(&keep, "Album/01.dsf", "created_at")), (first_birth, first_created));
    // the times carried are the first row's (the missing one), so the comparison shows the difference with Go's present
    // row, whose times are the second's
    for (column, go_value) in [("birth_time", "2003-03-03 03:03:03+00:00"), ("created_at", "2003-03-04 03:03:03+00:00")] {
        assert!(
            r["diffs"].as_array().unwrap().iter().any(|d| d["table"] == "media_file"
                && d["row"] == "Album/01.dsf"
                && d["column"] == column
                && d["go"] == go_value
                && d["severity"] == "COLUMN_DIFF"),
            "{column}: {r}"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_derived_album_created_at_skips_gos_zero_time() {
    // Go's `older` skips its zero time, so an album new to Go takes the oldest birth time that is not zero. (Old
    // databases can hold zero times, and carried values are written back verbatim.)
    let root = tmp("zerobirth");
    let music = root.join("music");
    fs::create_dir_all(music.join("Album")).unwrap();
    let tags = |t: &str| id3(&[text(b"TIT2", &[t]), text(b"TPE1", &["Band"]), text(b"TALB", &["Zero"]), text(b"TPE2", &["Band"])]);
    fs::write(music.join("Album/01.dsf"), dsf(2_822_400, Some(&tags("One")))).unwrap();
    fs::write(music.join("Album/02.dsf"), dsf(2_822_400, Some(&tags("Two")))).unwrap();
    let go = rust_db(&root, &music, "go", &["--go-formats-only"]);
    let c = Connection::open(&go).unwrap();
    let zero = sonus_server::gotime::ZERO;
    c.execute_batch(&format!(
        "UPDATE media_file SET birth_time = '{zero}' WHERE path = 'Album/01.dsf';
         UPDATE media_file SET birth_time = '2005-05-05 05:05:05+00:00' WHERE path = 'Album/02.dsf';
         DELETE FROM album_artists; DELETE FROM album;"
    ))
    .unwrap();
    let keep = root.join("kept.db");
    let (_, r) = compare(&go, &music, &["--go-formats-only", "--keep-temp-db", keep.to_str().unwrap()]);
    assert_eq!(r["summary"]["albums_created_at_carried_from_go"], 0, "{r}");
    assert_eq!(album_created(&keep), "2005-05-05 05:05:05+00:00");
    assert_eq!(track_text(&keep, "Album/01.dsf", "birth_time"), zero);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_track_new_to_go_gets_its_files_own_birth_time() {
    // Only tracks Go does not have get computed times: the birth time is the file's own, written exactly as Go writes
    // a time, and created_at is the time of this scan. The Go stand-in has no .dff (as the frozen Go).
    let started = chrono::Utc::now();
    let root = tmp("newbirth");
    let music = library(&root, "Band");
    let go = rust_db(&root, &music, "go", &["--go-formats-only"]);
    let c = Connection::open(&go).unwrap();
    let (b1, c1) = ("2001-01-01 00:00:00+00:00", "2001-01-02 00:00:00+00:00");
    c.execute("UPDATE media_file SET birth_time = ?1, created_at = ?2 WHERE path = 'Album/01.dsf'", [b1, c1]).unwrap();
    c.execute("UPDATE album SET created_at = ?1 WHERE id = (SELECT album_id FROM media_file WHERE path = 'Album/01.dsf')", [b1]).unwrap();
    let keep = root.join("kept.db");
    let (code, r) = compare(&go, &music, &["--keep-temp-db", keep.to_str().unwrap()]);
    assert_eq!((code, r["summary"]["column_diffs"].as_u64()), (0, Some(0)), "{r}");
    assert_eq!((r["summary"]["times_carried_from_go"].as_u64(), r["summary"]["times_computed"].as_u64()), (Some(2), Some(1)), "{r}");
    // The tracks Go has keep Go's times...
    assert_eq!((track_text(&keep, "Album/01.dsf", "birth_time"), track_text(&keep, "Album/01.dsf", "created_at")), (b1.into(), c1.into()));
    assert_eq!(track_text(&keep, "Other/03.mp3", "birth_time"), track_text(&go, "Other/03.mp3", "birth_time"));
    // ... the new one gets the time of this scan as created_at, and its file's own birth time: checked exactly against the
    // file (Go has no row to check it against; that a carried or computed value then compares exactly is the test above).
    let created = sonus_server::gotime::parse(&track_text(&keep, "Album/02.dff", "created_at")).unwrap();
    assert!(created.timestamp() >= started.timestamp() - 1, "{created} is before this scan ({started})");
    match fs::metadata(music.join("Album/02.dff")).unwrap().created() {
        Ok(born) => {
            let expected = sonus_server::gotime::format(&chrono::DateTime::<chrono::Local>::from(born));
            assert_eq!(track_text(&keep, "Album/02.dff", "birth_time"), expected);
        }
        Err(_) => eprintln!("SKIPPED the birth time check: this filesystem reports no birth time"),
    }
    let _ = fs::remove_dir_all(&root);
}

// ============================================================================
// The third review: what lofty refuses but TagLib reads, the comparator's last guards
// ============================================================================

/// A TMCL frame whose UTF-16 fields have no byte-order mark: TagLib reads the field as empty, `lofty` refuses
/// the whole tag.
fn bom_less_tmcl() -> Vec<u8> {
    text_raw(b"TMCL", 1, &[utf16("guitar", true, false), utf16("Gui None", true, false)])
}

/// A FLAC with STREAMINFO, an optional Vorbis comment block and 300 bytes of audio.
fn flac_with(vorbis: Option<&[(&str, &str)]>) -> Vec<u8> {
    let si = &flac_streaminfo(44_100 * 3, &[])[8..];
    let mut out = b"fLaC".to_vec();
    out.push(if vorbis.is_some() { 0x00 } else { 0x80 });
    out.extend_from_slice(&[0, 0, 34]);
    out.extend_from_slice(si);
    if let Some(items) = vorbis {
        let mut vc = Vec::new();
        vc.extend_from_slice(&4u32.to_le_bytes());
        vc.extend_from_slice(b"meas");
        vc.extend_from_slice(&(items.len() as u32).to_le_bytes());
        for (k, v) in items {
            let item = format!("{k}={v}");
            vc.extend_from_slice(&(item.len() as u32).to_le_bytes());
            vc.extend_from_slice(item.as_bytes());
        }
        out.push(0x84);
        out.extend_from_slice(&(vc.len() as u32).to_be_bytes()[1..]);
        out.extend_from_slice(&vc);
    }
    out.extend_from_slice(&[0u8; 300]);
    out
}

#[test]
fn wav_and_aiff_whose_id3_chunk_lofty_refuses_are_read_as_taglib_reads_them() {
    let pcm = |p: &AudioProperties| (p.sample_rate, p.channels, p.bit_depth, p.duration_ms);
    // Measured: a BOM-less UTF-16 frame or a 21 MiB cover in the ID3 chunk; Go keeps the tags (not the TMCL), the
    // cover and the audio properties.
    for tag in [
        id3(&[text(b"TIT2", &["Refused"]), text(b"TPE1", &["Meas Artist"]), bom_less_tmcl()]),
        id3(&[text(b"TIT2", &["Refused"]), text(b"TPE1", &["Meas Artist"]), apic(21 * 1024 * 1024)]),
    ] {
        let big = tag.len() > 1024 * 1024;
        for (ext, f) in [("wav", wav_with_id3(&tag)), ("aiff", aiff_with_id3(&tag))] {
            let info = read(&f, ext);
            assert_eq!(info.tags["tit2"], vec!["Refused"], ".{ext}");
            assert_eq!(info.tags["tpe1"], vec!["Meas Artist"], ".{ext}");
            assert!(!info.tags.keys().any(|k| k.starts_with("performer")), ".{ext}: {:?}", info.tags);
            assert_eq!(pcm(&info.audio_properties), (44_100, 2, 16, 1000), ".{ext}");
            assert_eq!(info.has_picture, big, ".{ext}");
            assert!(info.warnings.iter().any(|w| w.contains("refused")), ".{ext}: {:?}", info.warnings);
        }
    }
    // A RIFF/FORM file without its format chunk: the ID3 chunk's tags, no properties (measured).
    let tag = id3(&[text(b"TIT2", &["No Format"])]);
    let wav = {
        let body = [b"WAVE".to_vec(), riff_chunk(b"id3 ", &tag), riff_chunk(b"data", &[0u8; 4000])].concat();
        [b"RIFF".to_vec(), (body.len() as u32).to_le_bytes().to_vec(), body].concat()
    };
    let info = read(&wav, "wav");
    assert_eq!((info.tags["tit2"].clone(), info.audio_properties.clone()), (vec!["No Format".to_string()], AudioProperties::default()));
    // A `.wav` that is no RIFF file has no tags, whatever is at its end (measured).
    let junk = [vec![0x11u8; 3000], ape_tag(&[("Title", "Tail APE")]), id3v1("Tail V1", 255)].concat();
    assert!(read(&junk, "wav").tags.is_empty());
    // A small cover in a WAV's ID3 chunk is its cover (measured).
    let f = wav_with_id3(&id3(&[text(b"TIT2", &["Pic"]), apic(2000)]));
    assert!(read(&f, "wav").has_picture);
}

#[test]
fn a_flac_whose_leading_id3v2_lofty_refuses_is_read_as_taglib_reads_it() {
    // Measured: Go reads the tags from the ID3v2 (no Vorbis comment), the audio properties, and no cover: a
    // FLAC's cover is its PICTURE blocks, never an ID3v2 APIC (even a small one).
    for (frames, why) in [
        (vec![text(b"TIT2", &["FLAC Refused"]), text(b"TPE1", &["Meas Artist"]), bom_less_tmcl()], "a frame lofty cannot decode"),
        (vec![text(b"TIT2", &["FLAC Refused"]), text(b"TPE1", &["Meas Artist"]), apic(21 * 1024 * 1024)], "a tag over the cap"),
        (vec![text(b"TIT2", &["FLAC Refused"]), text(b"TPE1", &["Meas Artist"]), apic(2000)], "a small picture"),
    ] {
        let info = read(&[id3(&frames), flac_with(None)].concat(), "flac");
        assert!(info.tags.values().flatten().any(|v| v == "FLAC Refused"), "{why}: {:?}", info.tags);
        assert!(!info.tags.keys().any(|k| k.starts_with("performer")), "{why}");
        assert_eq!((info.audio_properties.sample_rate, info.audio_properties.duration_ms), (44_100, 3000), "{why}");
        assert!(!info.has_picture, "{why}");
    }
    // The Vorbis comment still comes first (measured).
    let f = [id3(&[text(b"TIT2", &["Under VC"]), apic(21 * 1024 * 1024)]), flac_with(Some(&[("TITLE", "VC Wins")]))].concat();
    assert_eq!(read(&f, "flac").tags["title"], vec!["VC Wins"]);
}

#[test]
fn files_no_reader_accepts_keep_the_first_tag_taglib_reads() {
    // An MP3 that is only a tag: with a 21 MiB cover it keeps its title and cover; with a frame lofty cannot
    // decode, its other frames (measured).
    let info = read(&id3(&[text(b"TIT2", &["Tag Only"]), apic(21 * 1024 * 1024)]), "mp3");
    assert_eq!((info.tags["tit2"].clone(), info.has_picture, info.audio_properties.codec.as_str()), (vec!["Tag Only".to_string()], true, ""));
    let info = read(&[id3(&[text(b"TIT2", &["Bad BOM"]), bom_less_tmcl()]), vec![0x11u8; 3000]].concat(), "mp3");
    assert_eq!(info.tags["tit2"], vec!["Bad BOM"]);
    // No reader accepts the audio: APE, else ID3v1, never merged (measured with .mp3, .ape and .wv).
    let tail = [ape_tag(&[("Title", "Tail APE")]), id3v1("Tail V1", 255)].concat();
    for ext in ["mp3", "ape", "wv"] {
        let t = read(&[vec![0x11u8; 3000], tail.clone()].concat(), ext).tags;
        assert_eq!(t["title"], vec!["Tail APE"], ".{ext}");
        assert!(!t.contains_key("genre") && t.len() == 1, ".{ext}: {t:?}");
    }
    let t = read(&[vec![0x11u8; 3000], id3v1("Only V1", 255)].concat(), "ape").tags;
    assert_eq!(t["title"], vec!["Only V1"]);
}

#[test]
fn mpeg_frames_taglib_never_accepts_leave_no_audio_properties() {
    // 44.1 kHz and 48 kHz frames alternating: no frame's successor matches it (measured: no properties).
    let mut frames = Vec::new();
    for i in 0..40 {
        let mut f = vec![0u8; if i % 2 == 0 { 417 } else { 384 }];
        f[..4].copy_from_slice(if i % 2 == 0 { &[0xFF, 0xFB, 0x90, 0x00] } else { &[0xFF, 0xFB, 0x94, 0x00] });
        frames.extend(f);
    }
    let info = read(&[id3(&[text(b"TIT2", &["Alternating"])]), frames].concat(), "mp3");
    assert_eq!(info.audio_properties, AudioProperties::default());
    assert_eq!(info.tags["tit2"], vec!["Alternating"]);
}

#[test]
fn other_sample_entries_in_mp4_are_taglibs() {
    let mut e = vec![0u8; 28];
    e[16..18].copy_from_slice(&2u16.to_be_bytes());
    e[18..20].copy_from_slice(&16u16.to_be_bytes());
    e[24..26].copy_from_slice(&48_000u16.to_be_bytes());
    // Opus (or FLAC) in MP4: the AudioSampleEntry's fields and the mdat bit rate, no codec (measured).
    let f = mp4_with_stsd(&atom(b"Opus", &e), 240_000);
    let p = mp4_props(&mut Cursor::new(&f), f.len() as u64).unwrap();
    assert_eq!((p.codec, p.channels, p.bits_per_sample, p.sample_rate, p.bit_rate), ("", Some(2), Some(16), Some(48_000), Some(1008 * 8 / 5442)));
    // An `alac` entry TagLib does not read (its stsd is not 88 bytes): only the length (measured).
    let f = mp4_with_stsd(&atom(b"alac", &[e.clone(), atom(b"alac", &[0u8; 36])].concat()), 240_000);
    let p = mp4_props(&mut Cursor::new(&f), f.len() as u64).unwrap();
    assert_eq!((p.codec, p.channels, p.bits_per_sample, p.sample_rate, p.bit_rate), ("", Some(0), Some(0), Some(0), Some(0)));
    assert!(p.length_ms.is_some_and(|l| l > 0));
}

#[test]
fn raw_involved_frames_lofty_never_yields_are_still_read() {
    use sonus_server::scanner::tags::lofty_reader::{Id3Lyrics, InvolvedFrames, extract_id3v2_tag_checked};
    // `lofty` dropped the TIPL frame (no KeyValue frame reaches the loop): the raw one is TagLib's all the same.
    let tag = lofty::id3::v2::Id3v2Tag::new();
    let involved = InvolvedFrames { read: true, version: 4, tipl: vec![Some(vec!["producer".into(), "Prod X".into()])], ..Default::default() };
    let mut tags = RawTags::new();
    let mut pic = false;
    extract_id3v2_tag_checked(&tag, &mut tags, &mut pic, Id3Lyrics::RawFrames, &involved);
    assert_eq!(tags["producer"], vec!["Prod X"]);
}

#[test]
fn a_walked_birth_time_is_the_files_own() {
    // Pins the source of birth_time for a track new to Go (one Go has keeps Go's value): a scanner that took ctime
    // or the scan time would write a time Go never writes for a file that has a birth time.
    let lib = tmp("birth");
    let f = lib.join("01.dsf");
    fs::write(&f, dsf(2_822_400, None)).unwrap();
    let Ok(created) = fs::metadata(&f).unwrap().created() else {
        eprintln!("SKIPPED: this filesystem reports no birth time; nothing to pin here");
        let _ = fs::remove_dir_all(&lib);
        return;
    };
    let walked = walk_library(&lib, 1, &ScannerConfig::default(), FolderIdStyle::Unix).unwrap();
    let meta = &walked.folders.iter().find(|f| f.rel_path == ".").unwrap().audio_files[0].meta;
    assert!(meta.birth_time_known);
    assert_eq!(std::time::SystemTime::from(meta.birth_time), created);
    let _ = fs::remove_dir_all(&lib);
}

#[test]
fn without_a_birth_time_on_disk_it_is_the_time_the_file_is_read() {
    // Go's `BirthTime` falls back to `time.Now()`; so does the walk (every file goes through `go_birth_time`). This
    // machine's filesystem keeps birth times, so the fallback is pinned on the function itself.
    let before = chrono::Local::now();
    let (at, known) = go_birth_time(None);
    let after = chrono::Local::now();
    assert!(!known && before <= at && at <= after, "{before} <= {at} <= {after}");
    let born = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let (at, known) = go_birth_time(Some(born));
    assert!(known);
    assert_eq!(std::time::SystemTime::from(at), born);
}

#[test]
fn a_go_path_that_is_not_utf8_is_reported_not_fatal_to_the_run() {
    let root = tmp("nonutf8db");
    let music = library(&root, "Band");
    let go = rust_db(&root, &music, "go", &["--go-formats-only"]);
    let c = Connection::open(&go).unwrap();
    // Go stores a Linux file name as its bytes: `Other/b\xff.mp3`.
    c.execute_batch(
        "CREATE TEMP TABLE t AS SELECT * FROM media_file WHERE path = 'Other/03.mp3';
         UPDATE t SET id = 'not-utf8', path = CAST(x'4f746865722f62ff2e6d7033' AS TEXT);
         INSERT INTO media_file SELECT * FROM t;
         INSERT INTO media_file_artists (media_file_id, artist_id, role, sub_role)
           SELECT 'not-utf8', artist_id, role, sub_role FROM media_file_artists
           WHERE media_file_id = (SELECT id FROM media_file WHERE path = 'Other/03.mp3');",
    )
    .unwrap();
    let (code, r) = compare(&go, &music, &["--go-formats-only"]);
    assert_eq!(code, 1, "{r}");
    let rows: Vec<&serde_json::Value> = r["diffs"].as_array().unwrap().iter().filter(|d| d["row"].as_str().unwrap_or("").contains('\u{FFFD}')).collect();
    assert!(rows.iter().any(|d| d["table"] == "media_file" && d["severity"] == "FATAL"), "{r}");
    let _ = fs::remove_dir_all(&root);
}

// ============================================================================
// Pictures over the per-block limit (20 MiB, decision 6e) in formats `lofty` reads: never read, their presence kept,
// the rest of the file as TagLib reads it (measured against the frozen Go on the same files, docs/scanner.md §2.7)
// ============================================================================

/// A Monkey's Audio 3.99 header (2 s, 44.1 kHz, 16-bit stereo, one frame of zeroes) and an APEv2 tag with a title, an
/// artist, an album and a `picture`-byte "Cover Art (Front)".
fn ape_with_picture(picture: usize) -> Vec<u8> {
    let le16 = |n: u16| n.to_le_bytes().to_vec();
    let le32 = |n: u32| n.to_le_bytes().to_vec();
    let frame = 4096u32;
    let mut out = b"MAC ".to_vec();
    for part in [le16(3990), le16(0), le32(52), le32(24), le32(4), le32(0), le32(frame), le32(0), le32(0), vec![0; 16]] {
        out.extend(part);
    }
    for part in [le16(2000), le16(0), le32(73728), le32(88200), le32(1), le16(16), le16(2), le32(44100), le32(52 + 24 + 4)] {
        out.extend(part);
    }
    out.extend(vec![0u8; frame as usize]);
    let mut items = Vec::new();
    let mut count = 0u32;
    let mut item = |key: &str, flags: u32, value: &[u8]| {
        items.extend(le32(value.len() as u32));
        items.extend(le32(flags));
        items.extend(key.as_bytes());
        items.push(0);
        items.extend(value);
        count += 1;
    };
    item("Title", 0, b"Big APE");
    item("Artist", 0, b"Big");
    item("Album", 0, b"Covers");
    let mut cover = b"cover.jpg\0".to_vec();
    cover.extend([0xff, 0xd8, 0xff, 0xe0]);
    cover.resize(cover.len() + picture, 0x5a);
    item("Cover Art (Front)", 1 << 1, &cover);
    let header = |is_header: bool| {
        let mut h = b"APETAGEX".to_vec();
        h.extend(le32(2000));
        h.extend(le32(items.len() as u32 + 32));
        h.extend(le32(count));
        h.extend(le32(0x8000_0000 | if is_header { 0x2000_0000 } else { 0 }));
        h.extend([0u8; 8]);
        h
    };
    let (head, foot) = (header(true), header(false));
    out.extend(head);
    out.extend(&items);
    out.extend(foot);
    out
}

#[test]
fn an_ape_file_with_a_picture_over_the_limit_keeps_its_tags_and_properties() {
    let bytes = ape_with_picture(21 * 1024 * 1024);
    let len = bytes.len() as u64;
    let info = extract_from_reader(&mut Cursor::new(bytes), "ape", len).unwrap();
    // the frozen Go on the same file: title, 2 s, 44.1 kHz, 16-bit stereo, a cover
    assert_eq!(info.tags.get("title").map(|v| v[0].as_str()), Some("Big APE"));
    assert_eq!(info.tags.get("album").map(|v| v[0].as_str()), Some("Covers"));
    assert!(info.has_picture);
    let p = &info.audio_properties;
    assert_eq!((p.duration_ms, p.sample_rate, p.channels, p.bit_depth), (2000, 44100, 2, 16));
    assert!(info.warnings.iter().any(|w| w.contains("over 20 MiB")), "{:?}", info.warnings);
    // a small picture: read as before
    let small = ape_with_picture(1024);
    let len = small.len() as u64;
    let info = extract_from_reader(&mut Cursor::new(small), "ape", len).unwrap();
    assert!(info.has_picture && info.warnings.is_empty());
}

#[test]
fn an_mp3_whose_trailing_ape_tag_is_over_the_limit_keeps_its_other_items() {
    // the same APE tag behind junk with no MPEG frame: TagLib's lenient MPEG reading takes its items
    let ape = ape_with_picture(21 * 1024 * 1024);
    let tag_at = ape.windows(8).position(|w| w == b"APETAGEX").unwrap();
    let mut bytes = vec![0u8; 512];
    bytes.extend(&ape[tag_at..]);
    let len = bytes.len() as u64;
    let info = extract_from_reader(&mut Cursor::new(bytes), "mp3", len).unwrap();
    assert_eq!(info.tags.get("title").map(|v| v[0].as_str()), Some("Big APE"));
    assert!(info.has_picture);
}

#[test]
fn an_m4a_with_a_picture_over_the_limit_keeps_its_tags_and_properties() {
    let ffmpeg = std::env::var("SONUS_TEST_FFMPEG")
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| std::process::Command::new("ffmpeg").arg("-version").output().ok().filter(|o| o.status.success()).map(|_| PathBuf::from("ffmpeg")));
    let Some(ffmpeg) = ffmpeg else {
        eprintln!("skipped: no ffmpeg (SONUS_TEST_FFMPEG or PATH)");
        return;
    };
    let root = tmp("bigcover-m4a");
    let ff = |args: &[&str]| {
        let out = std::process::Command::new(&ffmpeg).args(["-hide_banner", "-loglevel", "error", "-y"]).args(args).current_dir(&root).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    };
    // a PNG of noise over 20 MiB, as the cover of a 2 s AAC file
    ff(&["-f", "lavfi", "-i", "nullsrc=s=4200x3000,geq=random(1)*255:random(2)*255:random(3)*255", "-frames:v", "1", "big.png"]);
    assert!(fs::metadata(root.join("big.png")).unwrap().len() > 20 * 1024 * 1024);
    ff(&[
        "-f",
        "lavfi",
        "-i",
        "sine=d=2",
        "-i",
        "big.png",
        "-map",
        "0",
        "-map",
        "1",
        "-c:a",
        "aac",
        "-c:v",
        "copy",
        "-disposition:v",
        "attached_pic",
        "-metadata",
        "title=Big M4A",
        "-metadata",
        "artist=Big",
        "-metadata",
        "album=Covers",
        "big.m4a",
    ]);
    let info = sonus_server::scanner::tags::extract_from_path(&root.join("big.m4a")).unwrap();
    // the frozen Go on such a file: its title, AAC, 44.1 kHz mono 16-bit, about 2 s, a cover
    assert!(info.tags.values().flatten().any(|v| v == "Big M4A"), "{:?}", info.tags);
    assert!(info.has_picture);
    let p = &info.audio_properties;
    assert_eq!((p.codec.as_str(), p.sample_rate, p.channels), ("AAC", 44100, 1));
    assert!((2000..=2100).contains(&p.duration_ms), "{}", p.duration_ms);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ape_pictures_do_not_crowd_out_text_and_items_taglib_refuses_do_not_count() {
    // two pictures of nearly 10 MiB each, then a comment: the comment is read (pictures are never held)
    let le32 = |n: u32| n.to_le_bytes().to_vec();
    let tag = |items: &[(&str, u32, Vec<u8>)]| {
        let mut body = Vec::new();
        for (key, flags, value) in items {
            body.extend(le32(value.len() as u32));
            body.extend(le32(*flags));
            body.extend(key.as_bytes());
            body.push(0);
            body.extend(value);
        }
        let header = |is_header: bool| {
            let mut h = b"APETAGEX".to_vec();
            h.extend(le32(2000));
            h.extend(le32(body.len() as u32 + 32));
            h.extend(le32(items.len() as u32));
            h.extend(le32(0x8000_0000 | if is_header { 0x2000_0000 } else { 0 }));
            h.extend([0u8; 8]);
            h
        };
        let mut out = vec![0u8; 512];
        out.extend(header(true));
        out.extend(&body);
        out.extend(header(false));
        out
    };
    let picture = vec![0x5au8; 10 * 1024 * 1024 - 100];
    let bytes = tag(&[
        ("Cover Art (Front)", 1 << 1, picture.clone()),
        ("Cover Art (Back)", 1 << 1, picture),
        ("Comment", 0, vec![b'c'; 300]),
        ("Title", 0, b"Kept".to_vec()),
    ]);
    let len = bytes.len() as u64;
    let (mut tags, mut picture) = (RawTags::new(), false);
    sonus_server::scanner::tags::read_trailing_ape_and_id3v1(&mut Cursor::new(bytes), len, &mut tags, &mut picture);
    assert_eq!(tags.get("comment").map(|v| v[0].len()), Some(300));
    assert_eq!(tags.get("title").map(|v| v[0].as_str()), Some("Kept"));
    assert!(picture);
    // an APE tag whose only item TagLib refuses (a one-letter key) is empty: the ID3v1 tag behind it is read
    let mut bytes = tag(&[("T", 0, b"Refused".to_vec())]);
    let mut id3v1 = [0u8; 128];
    id3v1[..3].copy_from_slice(b"TAG");
    id3v1[3..12].copy_from_slice(b"From ID3v");
    bytes.extend(id3v1);
    let len = bytes.len() as u64;
    let (mut tags, mut picture) = (RawTags::new(), false);
    sonus_server::scanner::tags::read_trailing_ape_and_id3v1(&mut Cursor::new(bytes), len, &mut tags, &mut picture);
    assert_eq!(tags.get("title").map(|v| v[0].as_str()), Some("From ID3v"), "{tags:?}");
}

// ============================================================================
// The 7b evidence run on the real library (2026-12-01): reader fixes, each test failing without its fix.
// TagLib is the one the frozen Go's go-taglib bundles (deadc29); the sources are named in each reader.
// ============================================================================

/// An ID3v2.3 frame: a plain 32-bit size and no flags.
fn frame23(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [id.to_vec(), (body.len() as u32).to_be_bytes().to_vec(), vec![0, 0], body.to_vec()].concat()
}

/// An ID3v2.3 Latin-1 text frame.
fn text23(id: &[u8; 4], value: &str) -> Vec<u8> {
    frame23(id, &[&[0u8][..], value.as_bytes()].concat())
}

/// An ID3v2.3 tag of `frames`.
fn id3v23(frames: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = frames.concat();
    [b"ID3\x03\x00\x00".to_vec(), syncsafe(body.len() as u32).to_vec(), body].concat()
}

/// A DSDIFF: `FVER`, `PROP` (`FS  `, `CHNL`, `CMPR`, then `prop_extra`), `DSD ` (0.5 s), then `after`. The FRM8
/// size covers all of it, or only up to the `DSD ` chunk with `frm8_short`.
fn dff_of(prop_extra: &[Vec<u8>], after: &[Vec<u8>], frm8_short: bool) -> Vec<u8> {
    let mut prop = b"SND ".to_vec();
    prop.extend(dff_chunk(b"FS  ", &2_822_400u32.to_be_bytes()));
    prop.extend(dff_chunk(b"CHNL", &[0, 2, b'S', b'L', b'F', b'T', b'S', b'R', b'G', b'T']));
    prop.extend(dff_chunk(b"CMPR", b"DSD \x0enot compressed"));
    prop.extend(prop_extra.concat());
    let mut kids = dff_chunk(b"FVER", &[1, 5, 0, 0]);
    kids.extend(dff_chunk(b"PROP", &prop));
    kids.extend(dff_chunk(b"DSD ", &vec![0x69u8; 352_800]));
    let covered = kids.len();
    kids.extend(after.concat());
    let frm8 = if frm8_short { covered } else { kids.len() };
    [b"FRM8".to_vec(), ((4 + frm8) as u64).to_be_bytes().to_vec(), b"DSD ".to_vec(), kids].concat()
}

/// A `DIIN` chunk: `DIAR` and `DITI`, each with the length field given.
fn diin(artist: (&[u8], u32), title: (&[u8], u32)) -> Vec<u8> {
    let string = |(bytes, len): (&[u8], u32)| [len.to_be_bytes().to_vec(), bytes.to_vec()].concat();
    dff_chunk(b"DIIN", &[dff_chunk(b"DIAR", &string(artist)), dff_chunk(b"DITI", &string(title))].concat())
}

fn try_read(bytes: &[u8], ext: &str) -> Result<ExtractedInfo, String> {
    extract_from_reader(&mut Cursor::new(bytes), ext, bytes.len() as u64)
}

#[test]
fn a_dff_takes_one_id3_chunk_root_first_and_diin_only_when_it_is_empty() {
    let prop_id3 = dff_chunk(b"ID3 ", &id3(&[text(b"TIT2", &["Prop Title"]), text(b"TPE1", &["Prop Artist"]), text(b"TALB", &["Prop Album"])]));
    let comt = dff_chunk(b"COMT", &[0, 0]);
    let names = diin((b"DIIN Artist", 11), (b"DIIN Title", 10));
    // The NAS files: text frames in the PROP chunk's ID3, and a root ID3 chunk after DSD/DIIN/COMT holding only an
    // empty COMM, an empty TCON and a picture. TagLib takes the root tag, which is not empty (it has frames), so
    // neither the PROP tag nor DIIN counts: no title, artist or album; the cover is there.
    let root_id3 = dff_chunk(b"ID3 ", &id3(&[comm("", ""), text(b"TCON", &[""]), apic(64)]));
    let info = read(&dff_of(std::slice::from_ref(&prop_id3), &[names.clone(), comt.clone(), root_id3], false), "dff");
    for key in ["tit2", "tpe1", "talb", "title", "artist", "album"] {
        assert!(!info.tags.contains_key(key), "{key}: {:?}", info.tags);
    }
    assert!(info.has_picture);
    assert_eq!((info.audio_properties.duration_ms, info.audio_properties.bit_rate), (500, 5644));

    // A root ID3 chunk whose tag has no frame is empty: DIIN counts, still not the PROP tag (TagLib reads only one).
    let empty_root = dff_chunk(b"ID3 ", &id3(&[]));
    let info = read(&dff_of(std::slice::from_ref(&prop_id3), &[names.clone(), empty_root], false), "dff");
    assert_eq!(info.tags.get("title"), Some(&vec!["DIIN Title".to_string()]), "{:?}", info.tags);
    assert_eq!(info.tags.get("artist"), Some(&vec!["DIIN Artist".to_string()]));
    assert!(!info.tags.contains_key("tit2") && !info.has_picture, "{:?}", info.tags);

    // Without a root ID3 chunk, the PROP one: DIIN does not count.
    let info = read(&dff_of(std::slice::from_ref(&prop_id3), &[names.clone(), comt.clone()], false), "dff");
    assert_eq!(info.tags["tit2"], vec!["Prop Title"]);
    assert!(!info.tags.contains_key("title") && !info.tags.contains_key("artist"), "{:?}", info.tags);

    // Two in PROP: the first (TagLib calls the second a duplicate). Two at the root: the last.
    let second = dff_chunk(b"ID3 ", &id3(&[text(b"TIT2", &["Second"])]));
    assert_eq!(read(&dff_of(&[prop_id3.clone(), second.clone()], &[], false), "dff").tags["tit2"], vec!["Prop Title"]);
    let first_root = dff_chunk(b"id3 ", &id3(&[text(b"TIT2", &["First root"])]));
    assert_eq!(read(&dff_of(std::slice::from_ref(&prop_id3), &[first_root, second], false), "dff").tags["tit2"], vec!["Second"]);

    // TagLib walks the root chunks to the end of the file, past the FRM8 size.
    let outside = dff_chunk(b"ID3 ", &id3(&[text(b"TIT2", &["Outside FRM8"])]));
    assert_eq!(read(&dff_of(std::slice::from_ref(&prop_id3), &[outside], true), "dff").tags["tit2"], vec!["Outside FRM8"]);

    // DIIN strings: Latin-1 up to the first NUL, untrimmed; a length over the chunk's size leaves the string out.
    let info = read(&dff_of(&[], &[diin((b"Caf\xe9\0junk", 9), (b" Spaced ", 8))], false), "dff");
    assert_eq!(info.tags["artist"], vec!["Café"]);
    assert_eq!(info.tags["title"], vec![" Spaced "]);
    let info = read(&dff_of(&[], &[diin((b"Artist", 6), (b"Title", 100))], false), "dff");
    assert_eq!(info.tags["artist"], vec!["Artist"]);
    assert!(!info.tags.contains_key("title"), "{:?}", info.tags);
}

#[test]
fn a_dff_taglib_finds_invalid_is_refused_and_one_without_a_sample_rate_is_read() {
    let ok = dff_of(&[], &[], false);
    assert!(try_read(&ok, "dff").is_ok());
    // Bytes after the last chunk that are not a chunk: an ID outside 32..=126 makes the file invalid (go-taglib
    // opens nothing, Go imports nothing).
    assert!(try_read(&[ok.clone(), vec![0u8; 16]].concat(), "dff").is_err());
    // A chunk larger than the rest of the file, at the root or in PROP.
    let big = [b"COMT".to_vec(), 1000u64.to_be_bytes().to_vec(), vec![0u8; 10]].concat();
    assert!(try_read(&[ok.clone(), big].concat(), "dff").is_err());
    assert!(try_read(&dff_of(&[[b"COMT".to_vec(), 1000u64.to_be_bytes().to_vec()].concat()], &[], false), "dff").is_err());
    // A bad ID inside DIIN.
    assert!(try_read(&dff_of(&[], &[dff_chunk(b"DIIN", &dff_chunk(b"DI\x01R", &[0, 0, 0, 0]))], false), "dff").is_err());
    // No PROP chunk.
    let no_prop = [b"FRM8".to_vec(), 16u64.to_be_bytes().to_vec(), b"DSD ".to_vec(), dff_chunk(b"FVER", &[1, 5, 0, 0])].concat();
    assert!(try_read(&no_prop, "dff").is_err());
    // An odd chunk followed by a byte that is not 0: no padding, the next chunk starts there.
    let odd = [dff_chunk(b"COMT", &[0, 0, 0])[..15].to_vec(), dff_chunk(b"ID3 ", &id3(&[text(b"TIT2", &["Unpadded"])]))].concat();
    assert_eq!(read(&dff_of(&[], &[odd], false), "dff").tags["tit2"], vec!["Unpadded"]);
    // PROP without FS: TagLib reads the file, with no length and no bit rate.
    let mut prop = b"SND ".to_vec();
    prop.extend(dff_chunk(b"CHNL", &[0, 2, b'S', b'L', b'F', b'T', b'S', b'R', b'G', b'T']));
    let kids = [dff_chunk(b"PROP", &prop), dff_chunk(b"DSD ", &[0x69u8; 64])].concat();
    let no_fs = [b"FRM8".to_vec(), ((4 + kids.len()) as u64).to_be_bytes().to_vec(), b"DSD ".to_vec(), kids].concat();
    let p = read(&no_fs, "dff").audio_properties;
    assert_eq!((p.sample_rate, p.channels, p.duration_ms, p.bit_rate), (0, 2, 0, 0));
}

#[test]
fn an_id3v23_tags_tdrc_and_aggregated_dates_are_read_in_every_format() {
    let title = text23(b"TIT2", "Dated");
    let cases: [(Vec<Vec<u8>>, Vec<&str>); 5] = [
        // A v2.4 TDRC frame in a v2.3 tag, no TYER: TagLib keeps it (lofty dropped it: no date).
        (vec![title.clone(), text23(b"TDRC", "2002-12-16")], vec!["2002-12-16"]),
        // TYER + TDAT (DDMM) + TIME (HHMM): one date, its first `T` a space.
        (vec![title.clone(), text23(b"TYER", "2002"), text23(b"TDAT", "1612"), text23(b"TIME", "1030")], vec!["2002-12-16 10:30"]),
        // TYER and TDRC are two TDRC frames: both values, no TDAT added.
        (vec![title.clone(), text23(b"TYER", "2002"), text23(b"TDRC", "2003-01-02"), text23(b"TDAT", "1612")], vec!["2002", "2003-01-02"]),
        // A TDAT under 5 bytes (its encoding byte and 4 characters) is not added.
        (vec![title.clone(), text23(b"TYER", "2002"), text23(b"TDAT", "16")], vec!["2002"]),
        (vec![title.clone(), text23(b"TYER", "2002")], vec!["2002"]),
    ];
    for (frames, want) in cases {
        let tag = id3v23(&frames);
        let files = [
            ("mp3", [tag.clone(), mpeg_frames(20)].concat()),
            ("dsf", dsf(2_822_400, Some(&tag))),
            ("wav", wav_with_id3(&tag)),
            ("aiff", aiff_with_id3(&tag)),
            ("flac", [tag.clone(), flac_with(None)].concat()),
            ("dff", dff_of(&[], &[dff_chunk(b"ID3 ", &tag)], false)),
        ];
        for (ext, f) in files {
            let info = read(&f, ext);
            assert_eq!(info.tags.get("tdrc").cloned().unwrap_or_default(), want, "{ext}: {:?}", info.tags);
            assert_eq!(info.tags["tit2"], vec!["Dated"], "{ext}");
            assert!(!info.tags.contains_key("tdat") && !info.tags.contains_key("time"), "{ext}: {:?}", info.tags);
        }
    }
}

#[test]
fn tcon_numbers_are_genres_as_taglib_reads_them() {
    use sonus_server::scanner::tags::{expand_id3_genre, taglib_to_int};
    let cases: [(&str, &[&str]); 16] = [
        ("(255)", &[]),
        ("255", &[]),
        ("-1", &[]),
        ("(17)", &["Rock"]),
        ("17", &["Rock"]),
        (" 17", &["Rock"]),
        ("17 ", &["17 "]),
        ("(17)Rock", &["Rock"]),
        ("(17)(255)Rock", &["Rock", "Rock"]),
        ("(RX)Synthwave", &["RX", "Synthwave"]),
        ("(CR)", &["CR"]),
        ("((Foo)", &[]),
        ("(Foo)Bar", &["Bar"]),
        ("(29)", &["Jazz-Funk"]),
        ("(133)", &["Worldbeat"]),
        ("Rock ", &["Rock "]),
    ];
    for (field, want) in cases {
        assert_eq!(expand_id3_genre(field), want.to_vec(), "{field:?}");
    }
    let ints = [
        ("17", Some(17)),
        ("+17", Some(17)),
        ("\t-3", Some(-3)),
        ("", None),
        (" ", None),
        ("1a", None),
        ("2147483647", None),
        ("2147483646", Some(2_147_483_646)),
        ("-2147483648", None),
        ("99999999999", None),
    ];
    for (s, want) in ints {
        assert_eq!(taglib_to_int(s), want, "{s:?}");
    }
    // In a file: the NAS MP3's TCON "(255)" has no genre (it was "(255)").
    for (tcon, want) in [("(255)", Vec::<String>::new()), ("(17)(255)Rock", vec!["Rock".into(), "Rock".into()])] {
        let tag = id3v23(&[text23(b"TIT2", "Genre"), text23(b"TCON", tcon)]);
        let info = read(&[tag, mpeg_frames(20)].concat(), "mp3");
        assert_eq!(info.tags.get("tcon").cloned().unwrap_or_default(), want, "{tcon}");
    }
}

#[test]
fn id3v1_genres_have_taglibs_names() {
    use sonus_server::scanner::tags::id3v1_genre;
    for (i, name) in [(29u8, "Jazz-Funk"), (81, "Folk Rock"), (90, "Avant-garde"), (125, "Dancehall"), (132, "Britpop"), (133, "Worldbeat"), (191, "Psybient")]
    {
        assert_eq!(id3v1_genre(i), Some(name), "{i}");
    }
    assert_eq!(id3v1_genre(192), None);
    // An MP3 with only an ID3v1 tag.
    let info = read(&[mpeg_frames(20), id3v1("V1", 133)].concat(), "mp3");
    assert_eq!(info.tags["genre"], vec!["Worldbeat"]);
}

/// An AAC M4A (`mp4_with_stsd`) with `items` in `moov.udta.meta.ilst`.
fn m4a_with_ilst(items: &[Vec<u8>]) -> Vec<u8> {
    let mut e = vec![0u8; 28];
    e[16..18].copy_from_slice(&2u16.to_be_bytes());
    e[18..20].copy_from_slice(&16u16.to_be_bytes());
    e[24..26].copy_from_slice(&44_100u16.to_be_bytes());
    let f = mp4_with_stsd(&atom(b"mp4a", &e), 220_500);
    // ftyp, moov, mdat: moov again, with udta after trak.
    let ftyp_len = u32::from_be_bytes(f[0..4].try_into().unwrap()) as usize;
    let moov_len = u32::from_be_bytes(f[ftyp_len..ftyp_len + 4].try_into().unwrap()) as usize;
    let moov_body = &f[ftyp_len + 8..ftyp_len + moov_len];
    let mut hdlr = vec![0u8; 25];
    hdlr[8..12].copy_from_slice(b"mdir");
    hdlr[12..16].copy_from_slice(b"appl");
    let meta = atom(b"meta", &[vec![0u8; 4], atom(b"hdlr", &hdlr), atom(b"ilst", &items.concat())].concat());
    let moov = atom(b"moov", &[moov_body.to_vec(), atom(b"udta", &meta)].concat());
    [f[..ftyp_len].to_vec(), moov, f[ftyp_len + moov_len..].to_vec()].concat()
}

/// An `ilst` item with one `data` atom of `flags`.
fn mp4_item(name: &[u8; 4], flags: u32, payload: &[u8]) -> Vec<u8> {
    atom(name, &atom(b"data", &[flags.to_be_bytes().to_vec(), vec![0u8; 4], payload.to_vec()].concat()))
}

#[test]
fn an_mp4_genre_is_the_first_gnre_or_gen_item_with_taglibs_names() {
    let gnre = |n: u16| mp4_item(b"gnre", 0, &n.to_be_bytes());
    let named = mp4_item(b"\xa9gen", 1, b"Synth");
    let cases: [(Vec<Vec<u8>>, &[&str]); 6] = [
        (vec![gnre(30)], &["Jazz-Funk"]),
        (vec![gnre(134)], &["Worldbeat"]),
        // TagLib's MP4::Tag keeps the first item of a name, and it names gnre ©gen.
        (vec![gnre(18), named.clone()], &["Rock"]),
        (vec![named.clone(), gnre(18)], &["Synth"]),
        // gnre 0 makes no item, so the ©gen after it counts; a number past the table makes an empty one that does.
        (vec![gnre(0), named.clone()], &["Synth"]),
        (vec![gnre(200), named.clone()], &[]),
    ];
    for (items, want) in cases {
        let info = read(&m4a_with_ilst(&items), "m4a");
        let got: Vec<String> = ["©gen", "genre"].iter().flat_map(|k| info.tags.get(*k).cloned().unwrap_or_default()).collect();
        assert_eq!(got, want.to_vec(), "{items:?}");
    }
}

// ============================================================================
// #79's review: ID3v1 and APE as TagLib reads them in every reader
// ============================================================================

/// An ID3v1 tag with raw fields (each padded with NULs).
fn id3v1_raw(title: &[u8], year: &[u8; 4], comment: &[u8], track: Option<u8>, genre: u8) -> Vec<u8> {
    let pad = |b: &[u8], n: usize| {
        let mut v = b.to_vec();
        v.resize(n, 0);
        v
    };
    let comment = match track {
        Some(t) => [pad(comment, 28), vec![0, t]].concat(),
        None => pad(comment, 30),
    };
    [b"TAG".to_vec(), pad(title, 30), pad(b"V1 Artist", 30), pad(b"V1 Album", 30), year.to_vec(), comment, vec![genre]].concat()
}

#[test]
fn id3v1_fields_are_taglibs_in_every_reader() {
    // the year is `toInt()` of the stripped field: none for 0, the number otherwise (leading digits)
    let years: [(&[u8; 4], Option<&str>); 6] =
        [(b"0000", None), (b"0099", Some("99")), (b"1999", Some("1999")), (b"199x", Some("199")), (b" 42 ", Some("42")), (b"\0\0\0\0", None)];
    for (year, want) in years {
        let tag = id3v1_raw(b"Year", year, b"", None, 255);
        let raw = |bytes: Vec<u8>| {
            let (mut tags, mut picture) = (RawTags::new(), false);
            sonus_server::scanner::tags::read_trailing_ape_and_id3v1(&mut Cursor::new(&bytes), bytes.len() as u64, &mut tags, &mut picture);
            tags
        };
        let readers = [
            ("mp3", read(&[mpeg_frames(20), tag.clone()].concat(), "mp3").tags),
            ("flac", read(&[flac_with(None), tag.clone()].concat(), "flac").tags),
            ("raw", raw([vec![0u8; 64], tag.clone()].concat())),
        ];
        for (reader, tags) in readers {
            assert_eq!(tags.get("date").map(|v| v[0].as_str()), want, "{reader} {year:?}: {tags:?}");
        }
    }
    // Latin-1 cut at the first NUL (lofty dropped every NUL: "Abcd"); an ID3v1.0 comment is not stripped, an ID3v1.1
    // one is; only TagLib's white space (tab, newline, form feed, carriage return, space) is stripped
    let tag = id3v1_raw(b"Ab\0cd", b"2001", b"  spaced  ", None, 17);
    let t = read(&[mpeg_frames(20), tag].concat(), "mp3").tags;
    assert_eq!((t["title"][0].as_str(), t["comment"][0].as_str(), t["genre"][0].as_str()), ("Ab", "  spaced  ", "Rock"));
    let tag = id3v1_raw(b"\x0bTitle\xa0", b"2001", b"  spaced  ", Some(7), 255);
    let t = read(&[mpeg_frames(20), tag].concat(), "mp3").tags;
    assert_eq!((t["title"][0].as_str(), t["comment"][0].as_str(), t["tracknumber"][0].as_str()), ("\u{b}Title\u{a0}", "spaced", "7"));
    assert!(!t.contains_key("genre"), "{t:?}");
}

/// An APEv2 tag (header and footer) of `(key, type, value)` items: type 0 text, 1 binary, 2 locator.
fn ape_items_tag(items: &[(&str, u32, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (k, kind, v) in items {
        body.extend_from_slice(&(v.len() as u32).to_le_bytes());
        body.extend_from_slice(&(kind << 1).to_le_bytes());
        body.extend_from_slice(k.as_bytes());
        body.push(0);
        body.extend_from_slice(v);
    }
    let footer = |is_header: bool| {
        let mut f = b"APETAGEX".to_vec();
        f.extend_from_slice(&2000u32.to_le_bytes());
        f.extend_from_slice(&((body.len() + 32) as u32).to_le_bytes());
        f.extend_from_slice(&(items.len() as u32).to_le_bytes());
        f.extend_from_slice(&((1u32 << 31) | if is_header { 1 << 29 } else { 0 }).to_le_bytes());
        f.extend_from_slice(&[0u8; 8]);
        f
    };
    [footer(true), body.clone(), footer(false)].concat()
}

#[test]
fn ape_items_are_taglibs_last_of_a_key_text_only_and_two_named_pictures() {
    let items: [(&str, u32, &[u8]); 5] = [
        ("Title", 0, b"First"),
        ("TITLE", 0, b"Second"),
        ("Website", 2, b"http://example.invalid"),
        ("Cover Art (Front)", 1, b""),
        ("Cover Art (Other)", 1, b"jpeg"),
    ];
    let other_only: [(&str, u32, &[u8]); 2] = [("Cover Art (Other)", 1, b"jpeg"), ("Title", 0, b"T")];
    for (case, want_picture) in [(&items[..], true), (&other_only[..], false)] {
        let tag = ape_items_tag(case);
        let streamed = {
            let bytes = [vec![0u8; 64], tag.clone()].concat();
            let (mut tags, mut picture) = (RawTags::new(), false);
            sonus_server::scanner::tags::read_trailing_ape_and_id3v1(&mut Cursor::new(&bytes), bytes.len() as u64, &mut tags, &mut picture);
            (tags, picture)
        };
        let lofty = {
            let info = read(&[mpeg_frames(20), tag].concat(), "mp3");
            (info.tags, info.has_picture)
        };
        for (reader, (tags, picture)) in [("streamed", streamed), ("lofty", lofty)] {
            assert_eq!(picture, want_picture, "{reader}: a binary COVER ART (FRONT)/(BACK) item, even empty");
            assert!(!tags.contains_key("website"), "{reader}: a locator is no property: {tags:?}");
            if want_picture {
                assert_eq!(tags["title"], vec!["Second"], "{reader}: the last item of a key");
            }
        }
    }
}

// ============================================================================
// The independent review of the reader fixes: TagLib's frame parse, DFF lists and audio limits
// ============================================================================

/// An ID3v2.3 frame with format flags (the second flag byte).
fn frame23_flagged(id: &[u8; 4], flags: u8, body: &[u8]) -> Vec<u8> {
    [id.to_vec(), (body.len() as u32).to_be_bytes().to_vec(), vec![0, flags], body.to_vec()].concat()
}

#[test]
fn id3v23_dates_follow_taglibs_frame_parse() {
    let title = text23(b"TIT2", "Dated");
    let utf16le: Vec<u8> = [vec![4u8], "2002".encode_utf16().flat_map(u16::to_le_bytes).collect()].concat();
    /// The frames of a v2.3 tag, the dates TagLib reads, and what the case is.
    type Case<'a> = (Vec<Vec<u8>>, Vec<&'a str>, &'a str);
    let cases: [Case; 7] = [
        // iTunes writes ID3v2.2 frames in ID3v2.3 tags: TYE (and TRD) become TDRC (TagLib's prepareFrameHeader)
        (vec![title.clone(), frame23(b"TYE\0", b"\x002002")], vec!["2002"], "iTunes TYE"),
        (vec![title.clone(), frame23(b"TRD ", b"\x002003")], vec!["2003"], "iTunes TRD"),
        // an invalid frame ID ends TagLib's parse before rebuildAggregateFrames: no TDAT added
        (vec![title.clone(), text23(b"TYER", "2002"), text23(b"TDAT", "1612"), text23(b"tit2", "x")], vec!["2002"], "stopped"),
        // a frame of size zero is dropped, the parse goes on: one TDAT
        (vec![title.clone(), text23(b"TYER", "2002"), frame23(b"TDAT", b""), text23(b"TDAT", "1612")], vec!["2002-12-16"], "zero-size TDAT"),
        // a TDAT of 5 bytes or more that is not 4 characters is not added
        (vec![title.clone(), text23(b"TYER", "2002"), text23(b"TDAT", "16123")], vec!["2002"], "TDAT of 5 characters"),
        // encoding byte 4 is UTF-16LE (Utils::textEncodingFromByte)
        (vec![title.clone(), frame23(b"TYER", &utf16le)], vec!["2002"], "UTF-16LE"),
        // a compressed TYER stays an unknown frame: go-taglib's TagLib has no zlib
        (vec![title.clone(), frame23_flagged(b"TYER", 0x80, b"\0\0\0\x05\x002002")], vec![], "compressed"),
    ];
    for (frames, want, what) in cases {
        let tag = id3v23(&frames);
        for (ext, f) in [("mp3", [tag.clone(), mpeg_frames(20)].concat()), ("dsf", dsf(2_822_400, Some(&tag)))] {
            let info = read(&f, ext);
            assert_eq!(info.tags.get("tdrc").cloned().unwrap_or_default(), want, "{what} {ext}: {:?}", info.tags);
        }
    }
}

#[test]
fn a_tag_taglib_keeps_frames_of_is_not_empty_whatever_lofty_drops() {
    // lofty drops an ID3v2.3 TDRC with a month; TagLib keeps the frame, so the tag is not empty: it hides DIIN (DFF)
    // and the APE tag (MP3), and its date is read
    let only_date = id3v23(&[text23(b"TDRC", "2002-12-16")]);
    let info = read(&dff_of(&[], &[diin((b"DIIN Artist", 11), (b"DIIN Title", 10)), dff_chunk(b"ID3 ", &only_date)], false), "dff");
    assert_eq!(info.tags.get("tdrc"), Some(&vec!["2002-12-16".to_string()]), "{:?}", info.tags);
    assert!(!info.tags.contains_key("title") && !info.tags.contains_key("artist"), "{:?}", info.tags);
    let info = read(&[only_date, mpeg_frames(20), ape_tag(&[("Title", "From APE")])].concat(), "mp3");
    assert_eq!(info.tags.get("tdrc"), Some(&vec!["2002-12-16".to_string()]), "{:?}", info.tags);
    assert!(!info.tags.contains_key("title"), "{:?}", info.tags);
}

#[test]
fn every_prop_and_diin_chunk_counts_and_a_dst_chunk_is_walked_whole() {
    // two DIIN chunks: the title from the first, the artist from the second (the last of each)
    let one = dff_chunk(b"DIIN", &dff_chunk(b"DITI", &[5u32.to_be_bytes().to_vec(), b"Title".to_vec()].concat()));
    let two = dff_chunk(b"DIIN", &dff_chunk(b"DIAR", &[6u32.to_be_bytes().to_vec(), b"Artist".to_vec()].concat()));
    let info = read(&dff_of(&[], &[one, two], false), "dff");
    assert_eq!((info.tags["title"][0].as_str(), info.tags["artist"][0].as_str()), ("Title", "Artist"));
    // a second PROP chunk: its FS, the last, is the sample rate
    let prop2 = dff_chunk(b"PROP", &[b"SND ".to_vec(), dff_chunk(b"FS  ", &5_644_800u32.to_be_bytes())].concat());
    assert_eq!(read(&dff_of(&[], &[prop2], false), "dff").audio_properties.sample_rate, 5_644_800);
    // a DST chunk with more DSTF chunks than one list's old cap, and no FRTE: TagLib reads the file, no length
    let mut prop = b"SND ".to_vec();
    prop.extend(dff_chunk(b"FS  ", &2_822_400u32.to_be_bytes()));
    prop.extend(dff_chunk(b"CHNL", &[0, 2, b'S', b'L', b'F', b'T', b'S', b'R', b'G', b'T']));
    let dst: Vec<u8> = (0..5000).flat_map(|_| dff_chunk(b"DSTF", &[0u8; 4])).collect();
    let kids = [dff_chunk(b"PROP", &prop), dff_chunk(b"DST ", &dst)].concat();
    let f = [b"FRM8".to_vec(), ((4 + kids.len()) as u64).to_be_bytes().to_vec(), b"DSD ".to_vec(), kids].concat();
    let p = read(&f, "dff").audio_properties;
    assert_eq!((p.duration_ms, p.bit_rate), (0, 0));
    // with FRTE: 300 frames at 75 a second, 4 s; the bit rate from the DST chunk's bytes
    let dst = [dff_chunk(b"FRTE", &[300u32.to_be_bytes().to_vec(), 75u16.to_be_bytes().to_vec()].concat()), dff_chunk(b"DSTF", &[0u8; 64])].concat();
    let kids = [dff_chunk(b"PROP", &prop), dff_chunk(b"DST ", &dst)].concat();
    let f = [b"FRM8".to_vec(), ((4 + kids.len()) as u64).to_be_bytes().to_vec(), b"DSD ".to_vec(), kids].concat();
    let p = read(&f, "dff").audio_properties;
    let samples = 300u64 * 2_822_400 / 75;
    assert_eq!((p.duration_ms, p.bit_rate), (4000, (dst.len() as u64 * 8 * 2_822_400 / samples / 1000) as i32));
}

#[test]
fn dff_audio_properties_stay_within_what_go_taglib_reports() {
    let with = |fs: u32, channels: u16, dsd: usize| {
        let mut prop = b"SND ".to_vec();
        prop.extend(dff_chunk(b"FS  ", &fs.to_be_bytes()));
        prop.extend(dff_chunk(b"CHNL", &channels.to_be_bytes()));
        let kids = [dff_chunk(b"PROP", &prop), dff_chunk(b"DSD ", &vec![0u8; dsd])].concat();
        read(&[b"FRM8".to_vec(), ((4 + kids.len()) as u64).to_be_bytes().to_vec(), b"DSD ".to_vec(), kids].concat(), "dff").audio_properties
    };
    // a sample rate of 2^31 and more is negative in DSDIFF::Properties: no length, and go-taglib reports 0
    let p = with(0x8000_0000, 2, 4096);
    assert_eq!((p.sample_rate, p.duration_ms), (0, 0));
    // a bit rate past i32 wraps negative in TagLib; go-taglib reports at least 0
    let p = with(u32::MAX, 1000, 1000);
    assert!(p.bit_rate >= 0, "{p:?}");
}

// ============================================================================
// #81's review nits: TagLib's frame loop, ID3v2.2 dates, negative ID3v1 years, MP4 item names, DFF limits
// ============================================================================

/// An ID3v2.2 frame: a 3-character ID and a 3-byte size.
fn frame22(id: &[u8; 3], body: &[u8]) -> Vec<u8> {
    let n = body.len() as u32;
    [id.to_vec(), vec![(n >> 16) as u8, (n >> 8) as u8, n as u8], body.to_vec()].concat()
}

#[test]
fn id3v22_dates_are_the_year_only_and_a_negative_id3v1_year_stays_negative() {
    // ID3v2.2's updateFrame drops TDA and TIM without renaming them: TYE alone, never aggregated
    let frames = [frame22(b"TT2", b"\0Dated"), frame22(b"TYE", b"\x002002"), frame22(b"TDA", b"\x001612"), frame22(b"TIM", b"\x001030")].concat();
    let tag = [b"ID3\x02\x00\x00".to_vec(), syncsafe(frames.len() as u32).to_vec(), frames].concat();
    let info = read(&[tag, mpeg_frames(20)].concat(), "mp3");
    assert_eq!(info.tags.get("tdrc").cloned().unwrap_or_default(), vec!["2002"], "{:?}", info.tags);
    // TagLib writes the year with String::number(int)
    let t = read(&[mpeg_frames(20), id3v1_raw(b"Negative", b"-5\0\0", b"", None, 255)].concat(), "mp3").tags;
    assert_eq!(t["date"], vec!["-5"]);
}

#[test]
fn the_frame_loop_is_taglibs_on_odd_tags() {
    // An ID3v2.3 extended header: TagLib skips SynchData::toUInt of its first 4 bytes (6), not the 10 it takes, lands
    // on the header's zero padding size and stops: no frame, an empty tag, so the ID3v1 tag is read
    let ext = [0u8, 0, 0, 6, 0, 0, 0, 0, 0, 0];
    let frames = [ext.to_vec(), text23(b"TIT2", "Hidden"), text23(b"TYER", "2002")].concat();
    let tag = [b"ID3\x03\x00\x40".to_vec(), syncsafe(frames.len() as u32).to_vec(), frames].concat();
    let t = read(&[tag.clone(), mpeg_frames(20), id3v1("From V1", 255)].concat(), "mp3").tags;
    assert_eq!(t.get("title"), Some(&vec!["From V1".to_string()]), "{t:?}");
    assert!(!t.contains_key("tit2") && !t.contains_key("tdrc"), "{t:?}");
    let t = read(&dsf(2_822_400, Some(&tag)), "dsf").tags;
    assert!(!t.contains_key("tit2"), "{t:?}");
    // fewer than 11 bytes left ends the loop (not a stop): the date is still aggregated
    let frames = [text23(b"TYER", "2002"), text23(b"TDAT", "1612"), vec![b'X'; 10]].concat();
    let tag = [b"ID3\x03\x00\x00".to_vec(), syncsafe(frames.len() as u32).to_vec(), frames].concat();
    let t = read(&[tag, mpeg_frames(20)].concat(), "mp3").tags;
    assert_eq!(t.get("tdrc"), Some(&vec!["2002-12-16".to_string()]), "{t:?}");
    // an ID3v2.4 frame with a data length indicator and under 4 bytes ends TagLib's parse: no date aggregated in a v2.3
    // tag is not at stake here, so check the frame count instead: a tag whose first frame is that one is empty
    let bad = [b"TXXX".to_vec(), syncsafe(2).to_vec(), vec![0, 0x01], vec![0, 0]].concat();
    let frames = [bad, text(b"TIT2", &["After"])].concat();
    let tag = [b"ID3\x04\x00\x00".to_vec(), syncsafe(frames.len() as u32).to_vec(), frames].concat();
    let t = read(&[tag, mpeg_frames(20), id3v1("From V1", 255)].concat(), "mp3").tags;
    assert_eq!(t.get("title"), Some(&vec!["From V1".to_string()]), "{t:?}");
}

#[test]
fn an_mp4_keeps_the_first_item_of_each_name_and_reads_a_typed_gnre() {
    let typed_gnre = mp4_item(b"gnre", 21, &30u16.to_be_bytes());
    let info = read(&m4a_with_ilst(&[typed_gnre]), "m4a");
    assert_eq!(info.tags.get("\u{a9}gen"), Some(&vec!["Jazz-Funk".to_string()]), "{:?}", info.tags);
    let freeform = |v: &str| {
        let mean = atom(b"mean", &[vec![0u8; 4], b"com.apple.iTunes".to_vec()].concat());
        let name = atom(b"name", &[vec![0u8; 4], b"MOOD".to_vec()].concat());
        let data = atom(b"data", &[1u32.to_be_bytes().to_vec(), vec![0u8; 4], v.as_bytes().to_vec()].concat());
        atom(b"----", &[mean, name, data].concat())
    };
    let items = [mp4_item(b"\xa9nam", 1, b"First"), mp4_item(b"\xa9nam", 1, b"Second"), freeform("Calm"), freeform("Wild")];
    let t = read(&m4a_with_ilst(&items), "m4a").tags;
    assert_eq!(t.get("\u{a9}nam"), Some(&vec!["First".to_string()]), "{t:?}");
    assert_eq!(t.get("mood"), Some(&vec!["Calm".to_string()]), "{t:?}");
}

#[test]
fn a_dff_over_the_chunk_budget_or_with_a_huge_chunk_is_refused() {
    // 2^20 empty chunks after PROP: the budget, not the file's end, stops the walk
    let many: Vec<u8> = (0..(1usize << 20)).flat_map(|_| dff_chunk(b"COMT", &[])).collect();
    let err = try_read(&dff_of(&[], &[many], false), "dff").unwrap_err();
    assert!(err.contains("more than"), "{err}");
    // a chunk whose size is u64::MAX: larger than the file, no overflow
    let huge = [b"COMT".to_vec(), u64::MAX.to_be_bytes().to_vec()].concat();
    let err = try_read(&dff_of(&[], &[huge], false), "dff").unwrap_err();
    assert!(err.contains("larger than"), "{err}");
}
