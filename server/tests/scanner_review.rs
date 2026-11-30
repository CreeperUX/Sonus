//! Tests for the fixes the phase 7 step 1 review asked for (`REVIEW-PHASE7-STEP1.md`): no file lost to a
//! panic, `--keep-temp-db` never touching an input, a strict allow-list instead of blanket EXPECTED, WAL
//! snapshots, Go's folder and extension rules, `.ndignore` as go-gitignore reads it, and tags and audio
//! properties as the frozen Navidrome's TagLib reads them. Where a test pins a value Go wrote, the value was
//! measured by scanning a crafted file with the frozen Navidrome (`docs/scanner.md` §2, measurements).

use std::ffi::OsString;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use sha2::{Digest, Sha256};
use sonus_server::scanner::cli::{CMD_SCAN_COMPARE, create_keep_db_file, run};
use sonus_server::scanner::config::{FolderIdStyle, ScannerConfig};
use sonus_server::scanner::mappings::{TagMappings, is_go_word_rune};
use sonus_server::scanner::metadata::{FileMeta, Metadata, clean_folder_path, folder_id, go_parse_float_ok};
use sonus_server::scanner::tags::lofty_reader::tipl_frames_even;
use sonus_server::scanner::tags::taglib_props::{flac_props, mp4_props, mpeg_xing_props, ogg_props};
use sonus_server::scanner::tags::{ExtractedInfo, RawTags, TAGLIB_LENIENT_EXTENSIONS, asf, extract_from_reader, finalize_tags, parse_lyrics};
use sonus_server::scanner::tempdb::{ReadOnlyInputDb, make_temp_dir_outside, read_tracks, snapshot_wal_db};
use sonus_server::scanner::text::base_name;
use sonus_server::scanner::walk::{FormatPolicy, GO_AUDIO_EXTENSIONS, GO_IMAGE_EXTENSIONS, WalkedAudioFile, ndignore_matches, walk_library, walk_library_with};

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
    WalkedAudioFile { rel_path: rel.to_string(), fs_path: PathBuf::from(rel), name: rel.to_string(), meta: FileMeta::default(), import: true }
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
    assert!(GO_AUDIO_EXTENSIONS.contains(&"mka"));
    for ext in ["jxl", "heic", "heif"] {
        assert!(GO_IMAGE_EXTENSIONS.contains(&ext));
    }
    for ext in ["tif", "tiff", "avif", "svg"] {
        assert!(!GO_IMAGE_EXTENSIONS.contains(&ext));
    }
    let opt_in = FormatPolicy { with_tak_tta: true, ..Default::default() };
    assert!(opt_in.imports_ext("tak") && opt_in.imports_ext("tta"));
    let go_only = FormatPolicy { go_formats_only: true, ..Default::default() };
    assert!(!go_only.is_audio_ext("dff") && !go_only.is_audio_ext("tta"));

    // The list is Navidrome's own: compare with its mime_types.yaml when the fork's checkout is beside us.
    let yaml = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().map(|a| a.join("navidrome/resources/mime_types.yaml")).find(|p| p.is_file());
    if let Some(yaml) = yaml {
        let text = fs::read_to_string(yaml).unwrap();
        let mut audio = Vec::new();
        let mut images = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if let Some((ext, mime)) = line.split_once(':') {
                let (ext, mime) = (ext.trim(), mime.trim());
                if let Some(ext) = ext.strip_prefix('.') {
                    if mime.starts_with("audio/") && !matches!(mime, "audio/x-mpegurl" | "audio/x-scpls" | "audio/mpegurl") {
                        audio.push(ext.to_string());
                    } else if mime.starts_with("image/") {
                        images.push(ext.to_string());
                    }
                }
            }
        }
        audio.sort();
        images.sort();
        let mut ours: Vec<String> = GO_AUDIO_EXTENSIONS.iter().map(|s| s.to_string()).collect();
        ours.sort();
        let mut our_images: Vec<String> = GO_IMAGE_EXTENSIONS.iter().map(|s| s.to_string()).collect();
        our_images.sort();
        assert_eq!(ours, audio);
        assert_eq!(our_images, images);
    }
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
    assert_eq!(t["engineer"].iter().map(|s| s.trim()).collect::<Vec<_>>(), vec!["Eng B", "Eng C"]);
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

    // The 46 old MP3s: Go's codec is "" (the row predates the column), Rust's MP3: allow-listed, by name.
    let copy = root.join("stale.db");
    fs::copy(&go, &copy).unwrap();
    Connection::open(&copy).unwrap().execute("UPDATE media_file SET codec = '' WHERE path = 'Other/03.mp3'", []).unwrap();
    let (code, r) = compare(&copy, &music, &["--go-formats-only"]);
    assert_eq!(code, 0, "{r}");
    assert!(r["expected_by_rule"].as_array().unwrap().iter().any(|e| e["cause"] == "stale-codec"), "{r}");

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
