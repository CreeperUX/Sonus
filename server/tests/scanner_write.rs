//! Step 7b: the full scan written into a copy of the frozen Go's database (`docs/scanner.md` §4.9).
//!
//! The guard (`scanner::copydb`): a scan writes only into a copy `scan-copy` made and marked, and refuses anything
//! else. The full scan (`scanner::write`) on a database with the frozen Go's whole schema (`scanner_write_schema.sql`):
//! what Go's full scan keeps (ids, rowids, the insert-only times, annotations), moves, an album id change, a vanished
//! folder, and a second scan that changes nothing. These run without Navidrome; that the values are Go's was measured
//! against the frozen `navidrome.exe` on the fixture and crafted libraries (the PR and §4.9 list the runs).

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use sha2::{Digest, Sha256};
use sonus_server::scanner::config::ScannerConfig;
use sonus_server::scanner::copydb::{MARKER_TABLE, make_copy, open_for_scan, take_folder_hashes_from_go};
use sonus_server::scanner::dbcompare::{Mode, compare_copies};
use sonus_server::scanner::write::{AnalyzeMarks, ScanOptions, ScanReport, scan as run_scan};

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sonus-7b-{name}-{}", sonus_server::id::random_hex(6).unwrap()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn syncsafe(n: u32) -> [u8; 4] {
    [((n >> 21) & 0x7f) as u8, ((n >> 14) & 0x7f) as u8, ((n >> 7) & 0x7f) as u8, (n & 0x7f) as u8]
}

fn text_frame(id: &[u8; 4], value: &str) -> Vec<u8> {
    let mut body = vec![3u8];
    body.extend_from_slice(value.as_bytes());
    let mut out = id.to_vec();
    out.extend_from_slice(&syncsafe(body.len() as u32));
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&body);
    out
}

/// An MP3: an ID3v2.4 tag and twenty silent MPEG-1 Layer III frames.
fn mp3(title: &str, artist: &str, album: &str, track: &str) -> Vec<u8> {
    let frames: Vec<u8> = [text_frame(b"TIT2", title), text_frame(b"TPE1", artist), text_frame(b"TALB", album), text_frame(b"TRCK", track)].concat();
    let mut out = b"ID3\x04\x00\x00".to_vec();
    out.extend_from_slice(&syncsafe(frames.len() as u32));
    out.extend_from_slice(&frames);
    for _ in 0..20 {
        let mut f = vec![0u8; 417];
        f[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        out.extend_from_slice(&f);
    }
    out
}

fn put(music: &Path, rel: &str, bytes: &[u8]) {
    let p = music.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, bytes).unwrap();
}

/// A database as the frozen Go leaves it before its first scan: its schema, its goose version, one library.
fn go_database(path: &Path, music: &Path) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
    conn.execute_batch(include_str!("scanner_write_schema.sql")).unwrap();
    conn.execute("INSERT INTO goose_db_version (version_id, is_applied) VALUES (0, 1), (?1, 1)", [sonus_server::db::SCHEMA_VERSION]).unwrap();
    conn.execute(
        "INSERT INTO library (id, name, path, remote_path, last_scan_at, updated_at, created_at) VALUES (1, 'Music Library', ?1, '', '0000-00-00 00:00:00', '2026-01-01 00:00:00+00:00', '2026-01-01 00:00:00+00:00')",
        [music.to_string_lossy()],
    )
    .unwrap();
    // a listener whose stars and plays the scan must keep
    conn.execute(
        "INSERT INTO user (id, user_name, name, created_at, updated_at) VALUES ('u1', 'listener', 'Listener', '2026-01-01 00:00:00+00:00', '2026-01-01 00:00:00+00:00')",
        [],
    )
    .unwrap();
    conn.close().unwrap();
}

/// A library of three tracks in two albums, a source database, and a marked copy of it to scan.
struct Setup {
    dir: PathBuf,
    music: PathBuf,
    source: PathBuf,
    copy: PathBuf,
}

fn setup(name: &str) -> Setup {
    let dir = tmp(name);
    let music = dir.join("music");
    put(&music, "Ann/First/01 - One.mp3", &mp3("One", "Ann", "First", "1"));
    put(&music, "Ann/First/02 - Two.mp3", &mp3("Two", "Ann", "First", "2"));
    put(&music, "Bob/Second/01 - Three.mp3", &mp3("Three", "Bob", "Second", "1"));
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::create_dir_all(dir.join("copies")).unwrap();
    let source = dir.join("src").join("go.db");
    go_database(&source, &music);
    let copy = dir.join("copies").join("scan.db");
    make_copy(&source, &copy).unwrap();
    Setup { dir, music, source, copy }
}

fn no_env(_: &str) -> Option<String> {
    None
}

fn scan(s: &Setup) -> ScanReport {
    scan_with(s, true, &[], &ScannerConfig::default())
}

/// A scan through the guard (full or quick, of the whole library or of target folders), as the command runs it.
fn scan_with(s: &Setup, full: bool, targets: &[&str], cfg: &ScannerConfig) -> ScanReport {
    let targets: Vec<String> = targets.iter().map(|t| t.to_string()).collect();
    let mut conn = open_for_scan(&s.copy, &no_env).unwrap();
    let folder_hashes_from_go = take_folder_hashes_from_go(&conn).unwrap();
    let report = run_scan(
        &mut conn,
        &ScanOptions {
            music: &s.music,
            full,
            targets: &targets,
            cfg,
            threads: 2,
            go_reads_dff: false,
            folder_hashes_from_go,
            analyze: AnalyzeMarks::Command,
            artist_images_in: None,
            progress: None,
        },
    )
    .unwrap();
    conn.close().unwrap();
    report
}

fn read<T: rusqlite::types::FromSql>(db: &Path, sql: &str) -> T {
    let conn = Connection::open(db).unwrap();
    let v = conn.query_row(sql, [], |r| r.get(0)).unwrap();
    conn.close().unwrap();
    v
}

fn exec(db: &Path, sql: &str) {
    let conn = Connection::open(db).unwrap();
    conn.execute_batch(sql).unwrap();
    conn.close().unwrap();
}

fn sha(p: &Path) -> Vec<u8> {
    Sha256::digest(fs::read(p).unwrap()).to_vec()
}

/// Every entry under `dir`: its path, whether a folder, its modification time, and a file's size and content hash.
fn tree_state(dir: &Path) -> Vec<(PathBuf, bool, std::time::SystemTime, u64, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let m = fs::metadata(&d).unwrap();
        out.push((d.clone(), true, m.modified().unwrap(), 0, Vec::new()));
        for e in fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let m = fs::metadata(&p).unwrap();
                out.push((p.clone(), false, m.modified().unwrap(), m.len(), sha(&p)));
            }
        }
    }
    out.sort();
    out
}

/// A closed copy of `db` at `to` (a plain file copy: the scan left no `-wal`).
fn snapshot(db: &Path, to: &Path) {
    assert!(!PathBuf::from(format!("{}-wal", db.display())).exists());
    fs::copy(db, to).unwrap();
}

// ============================================================================
// The guard
// ============================================================================

#[test]
fn only_a_marked_copy_in_its_own_place_is_ever_scanned() {
    let s = setup("guard");
    // the source itself was never marked
    let err = open_for_scan(&s.source, &no_env).unwrap_err();
    assert!(err.contains("not a copy made by `sonus-server scan-copy`"), "{err}");
    // the copy is
    drop(open_for_scan(&s.copy, &no_env).unwrap());
    let marked: String = read(&s.copy, &format!("SELECT copy_path FROM {MARKER_TABLE}"));
    assert_eq!(Path::new(&marked), fs::canonicalize(&s.copy).unwrap());
    // moved elsewhere (or restored over another database), it is no longer the copy that was made
    let moved = s.dir.join("copies").join("moved.db");
    fs::rename(&s.copy, &moved).unwrap();
    let err = open_for_scan(&moved, &no_env).unwrap_err();
    assert!(err.contains("was made as a copy at"), "{err}");
    fs::rename(&moved, &s.copy).unwrap();
    // never a file named navidrome.db, the live database's name, even one whose mark names it
    fs::create_dir_all(s.dir.join("data")).unwrap();
    let live = s.dir.join("data").join("navidrome.db");
    fs::copy(&s.copy, &live).unwrap();
    exec(&live, &format!("UPDATE {MARKER_TABLE} SET copy_path = '{}'", fs::canonicalize(&live).unwrap().to_string_lossy()));
    let err = open_for_scan(&live, &no_env).unwrap_err();
    assert!(err.contains("refusing a file named navidrome.db"), "{err}");
    // never the database this environment gives Navidrome, absolute or relative to its data folder
    let path = s.copy.to_string_lossy().into_owned();
    let env = move |k: &str| (k == "ND_DBPATH").then(|| path.clone());
    assert!(open_for_scan(&s.copy, &env).unwrap_err().contains("Navidrome is given"));
    let folder = s.dir.join("copies").to_string_lossy().into_owned();
    let env = move |k: &str| match k {
        "ND_DATAFOLDER" => Some(folder.clone()),
        "ND_DBPATH" => Some("scan.db".to_string()),
        _ => None,
    };
    assert!(open_for_scan(&s.copy, &env).unwrap_err().contains("Navidrome is given"), "a relative DbPath, against the data folder");
    // the DbPath of Navidrome's config file (ND_CONFIGFILE)
    let toml = s.dir.join("nd.toml");
    fs::write(&toml, format!("DbPath = '{}'\nTLSCert = 'cert.pem'\n", s.copy.to_string_lossy())).unwrap();
    let file = toml.to_string_lossy().into_owned();
    let env = move |k: &str| (k == "ND_CONFIGFILE").then(|| file.clone());
    assert!(open_for_scan(&s.copy, &env).unwrap_err().contains("Navidrome is given"), "ND_CONFIGFILE's DbPath, though the gateway refuses the file");
    // never one with a -wal, -shm or -journal beside it
    for suffix in ["-wal", "-shm", "-journal"] {
        let side = PathBuf::from(format!("{}{suffix}", s.copy.display()));
        fs::write(&side, b"").unwrap();
        let err = open_for_scan(&s.copy, &no_env).unwrap_err();
        assert!(err.contains(&format!("{suffix} exists")), "{err}");
        fs::remove_file(&side).unwrap();
    }
    // never one another connection has open (a rollback-journal database shows no sidecar while it is read)
    exec(&s.copy, "PRAGMA journal_mode = DELETE;");
    let other = Connection::open(&s.copy).unwrap();
    other.execute_batch("BEGIN; SELECT count(*) FROM library;").unwrap();
    let err = open_for_scan(&s.copy, &no_env).unwrap_err();
    assert!(err.contains("open in another process"), "{err}");
    other.execute_batch("COMMIT;").unwrap();
    drop(other);
    // and while a scan has it, nothing else can open it
    let held = open_for_scan(&s.copy, &no_env).unwrap();
    let intruder = Connection::open(&s.copy).unwrap();
    intruder.execute_batch("PRAGMA busy_timeout = 0;").unwrap();
    assert!(intruder.query_row("SELECT count(*) FROM library", [], |r| r.get::<_, i64>(0)).is_err(), "the scan's exclusive lock keeps others out");
    drop(intruder);
    drop(held);
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn other_names_schemas_and_marks_are_refused_too() {
    let s = setup("guard-more");
    // a symbolic link named like a copy, leading to a navidrome.db
    fs::create_dir_all(s.dir.join("data")).unwrap();
    let live = s.dir.join("data").join("navidrome.db");
    fs::copy(&s.copy, &live).unwrap();
    let link = s.dir.join("copies").join("x.db");
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&live, &link);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&live, &link);
    match made {
        Ok(()) => {
            let err = open_for_scan(&link, &no_env).unwrap_err();
            assert!(err.contains("leads to") && err.contains("navidrome.db"), "{err}");
            fs::remove_file(&link).unwrap();
        }
        Err(e) => eprintln!("skipped: cannot make a symbolic link here ({e})"),
    }
    // a copy beside a navidrome.db
    let beside = s.dir.join("data").join("beside.db");
    make_copy(&s.copy, &beside).unwrap();
    assert!(open_for_scan(&beside, &no_env).unwrap_err().contains("beside a navidrome.db"));
    // a schema this server does not know
    fs::create_dir_all(s.dir.join("schema")).unwrap();
    let newer = s.dir.join("schema").join("newer.db");
    make_copy(&s.copy, &newer).unwrap();
    exec(&newer, "INSERT INTO goose_db_version (version_id, is_applied) VALUES (20990101000000, 1)");
    assert!(open_for_scan(&newer, &no_env).unwrap_err().contains("schema version 20990101000000"));
    // a copy whose mark names it as its own source (the source is never scanned, under any name)
    fs::create_dir_all(s.dir.join("own")).unwrap();
    let own = s.dir.join("own").join("own.db");
    make_copy(&s.copy, &own).unwrap();
    exec(&own, &format!("UPDATE {MARKER_TABLE} SET source_path = '{}'", fs::canonicalize(&own).unwrap().to_string_lossy()));
    assert!(open_for_scan(&own, &no_env).unwrap_err().contains("the database this copy was made from"));
    // a mark of two rows
    fs::create_dir_all(s.dir.join("two")).unwrap();
    let two = s.dir.join("two").join("two.db");
    make_copy(&s.copy, &two).unwrap();
    exec(
        &two,
        &format!(
            "CREATE TABLE m AS SELECT * FROM {MARKER_TABLE}; DROP TABLE {MARKER_TABLE}; CREATE TABLE {MARKER_TABLE} (id INTEGER, copy_path TEXT, source_path TEXT, made_at TEXT, rust_scanned INTEGER);              INSERT INTO {MARKER_TABLE} SELECT * FROM m; INSERT INTO {MARKER_TABLE} SELECT 2, copy_path, source_path, made_at, rust_scanned FROM m; DROP TABLE m;"
        ),
    );
    assert!(open_for_scan(&two, &no_env).unwrap_err().contains("exactly one row"));
    // a hard link to a copy another connection holds open (its mark names the link)
    fs::create_dir_all(s.dir.join("held")).unwrap();
    let original = s.dir.join("held").join("original.db");
    make_copy(&s.copy, &original).unwrap();
    let hard = s.dir.join("held").join("alias.db");
    fs::hard_link(&original, &hard).unwrap();
    exec(&original, &format!("UPDATE {MARKER_TABLE} SET copy_path = '{}'", fs::canonicalize(&hard).unwrap().to_string_lossy()));
    let other = Connection::open(&original).unwrap();
    other.execute_batch("PRAGMA journal_mode = WAL; BEGIN; SELECT count(*) FROM library;").unwrap();
    let err = open_for_scan(&hard, &no_env).unwrap_err();
    assert!(err.contains("hard link") || err.contains("open in another process"), "{err}");
    other.execute_batch("COMMIT;").unwrap();
    drop(other);
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn while_a_scan_holds_a_wal_copy_nothing_else_reads_or_writes_it() {
    let s = setup("wal-lock");
    let mode: String = read(&s.copy, "PRAGMA journal_mode");
    assert_eq!(mode, "wal", "copies keep Go's WAL mode");
    let held = open_for_scan(&s.copy, &no_env).unwrap();
    let intruder = Connection::open(&s.copy).unwrap();
    intruder.execute_batch("PRAGMA busy_timeout = 0;").unwrap();
    assert!(intruder.query_row("SELECT count(*) FROM library", [], |r| r.get::<_, i64>(0)).is_err(), "no reader while the scan runs");
    assert!(intruder.execute("UPDATE library SET name = 'x'", []).is_err(), "no writer while the scan runs");
    drop(intruder);
    held.close().unwrap();
    for suffix in ["-wal", "-shm"] {
        assert!(!PathBuf::from(format!("{}{suffix}", s.copy.display())).exists(), "closed cleanly: no {suffix} left");
    }
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn a_copy_is_made_new_away_from_its_source_which_is_never_written() {
    let s = setup("copy");
    let before = sha(&s.source);
    // never over a file, never beside the source, never named navidrome.db
    assert!(make_copy(&s.source, &s.copy).unwrap_err().contains("already exists"));
    assert!(make_copy(&s.source, &s.dir.join("src").join("other.db")).unwrap_err().contains("source database's folder"));
    assert!(make_copy(&s.source, &s.dir.join("copies").join("navidrome.db")).unwrap_err().contains("navidrome.db"));
    // a copy of a copy is marked as itself
    fs::create_dir_all(s.dir.join("again")).unwrap();
    let again = s.dir.join("again").join("again.db");
    make_copy(&s.copy, &again).unwrap();
    let marked: String = read(&again, &format!("SELECT copy_path FROM {MARKER_TABLE}"));
    assert_eq!(Path::new(&marked), fs::canonicalize(&again).unwrap());
    assert_eq!(sha(&s.source), before, "the source is only read");
    fs::remove_dir_all(&s.dir).ok();
}

// ============================================================================
// The full scan
// ============================================================================

#[test]
fn a_full_scan_imports_the_library_and_a_second_one_changes_nothing() {
    let s = setup("twice");
    let music_before = tree_state(&s.music);
    let r = scan(&s);
    assert_eq!((r.tracks_inserted, r.tracks_updated, r.albums_inserted, r.folders_walked), (3, 0, 2, 5));
    let db = &s.copy;
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM media_file WHERE missing = 0"), 3);
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM album"), 2);
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM artist WHERE name IN ('Ann', 'Bob')"), 2);
    assert_eq!(read::<i64>(db, "SELECT total_songs FROM library"), 3);
    assert_eq!(read::<String>(db, "SELECT last_scan_started_at FROM library"), "0001-01-01 00:00:00+00:00");
    assert_eq!(read::<i64>(db, "SELECT full_scan_in_progress FROM library"), 0);
    assert_eq!(read::<String>(db, "SELECT value FROM property WHERE id = 'DBAnalyzePending'"), "1", "ANALYZE is left to Go");
    assert_eq!(read::<String>(db, "SELECT value FROM property WHERE id = 'PIDAlbum'"), ScannerConfig::default().pid_album);
    assert_eq!(read::<String>(db, "SELECT value FROM property WHERE id = 'LastScanType'"), "full");
    // the search index follows (Navidrome's triggers)
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM media_file_fts WHERE media_file_fts MATCH 'three'"), 1);

    let before = s.dir.join("before.db");
    snapshot(db, &before);
    let r2 = scan(&s);
    assert_eq!((r2.tracks_inserted, r2.tracks_updated, r2.albums_inserted, r2.moves.len()), (0, 3, 0, 0));
    let report = compare_copies(&before, &before, db, Mode::Before).unwrap();
    assert_eq!(report.total_differences(), 0, "{:#?}", report.diffs);
    assert!(report.tables.iter().any(|t| t.table == "folder" && t.stamped > 0), "the scan stamps its folders");
    assert_eq!(music_before, tree_state(&s.music), "the music is only read: same entries, times and contents");
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn an_updated_track_keeps_its_row_and_insert_only_times_and_loses_its_probe_data() {
    let s = setup("in-place");
    scan(&s);
    let db = &s.copy;
    let (id, rowid): (String, i64) = {
        let c = Connection::open(db).unwrap();
        let v = c.query_row("SELECT id, rowid FROM media_file WHERE title = 'One'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        c.close().unwrap();
        v
    };
    exec(
        db,
        "UPDATE media_file SET birth_time = '2000-01-01 00:00:00+00:00', created_at = '2000-02-02 00:00:00+00:00', probe_data = '{\"x\":1}' WHERE title = 'One'; PRAGMA journal_mode = WAL;",
    );
    scan(&s);
    let c = Connection::open(db).unwrap();
    let row: (String, i64, String, String, String) = c
        .query_row("SELECT id, rowid, birth_time, created_at, probe_data FROM media_file WHERE title = 'One'", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .unwrap();
    assert_eq!(row, (id, rowid, "2000-01-01 00:00:00+00:00".into(), "2000-02-02 00:00:00+00:00".into(), String::new()), "Go clears probe_data on a re-import");
    c.close().unwrap();
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn a_moved_track_keeps_its_id_its_times_and_what_users_did_with_it() {
    let s = setup("move");
    scan(&s);
    let db = &s.copy;
    let (id, created): (String, String) = {
        let c = Connection::open(db).unwrap();
        let v: (String, String) = c.query_row("SELECT id, created_at FROM media_file WHERE title = 'Two'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        c.execute("INSERT INTO annotation (user_id, item_id, item_type, play_count, starred) VALUES ('u1', ?1, 'media_file', 3, 1)", [&v.0]).unwrap();
        c.close().unwrap();
        v
    };
    fs::create_dir_all(s.music.join("Ann/Elsewhere")).unwrap();
    fs::rename(s.music.join("Ann/First/02 - Two.mp3"), s.music.join("Ann/Elsewhere/02 - Two.mp3")).unwrap();
    let r = scan(&s);
    assert_eq!(r.moves.len(), 1, "{:?}", r.moves);
    assert_eq!((r.moves[0].id.as_str(), r.moves[0].how), (id.as_str(), "exact"));
    let c = Connection::open(db).unwrap();
    let rows: Vec<(String, String, String, i64)> = c
        .prepare("SELECT id, path, created_at, missing FROM media_file WHERE title = 'Two'")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows, vec![(id.clone(), "Ann/Elsewhere/02 - Two.mp3".to_string(), created, 0)], "one row: the old one, at the new path");
    let stars: i64 = c.query_row("SELECT starred FROM annotation WHERE item_id = ?1", [&id], |r| r.get(0)).unwrap();
    assert_eq!(stars, 1);
    let links: i64 = c.query_row("SELECT count(*) FROM media_file_artists WHERE media_file_id = ?1", [&id], |r| r.get(0)).unwrap();
    assert!(links > 0, "the moved row has its participants");
    c.close().unwrap();
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn an_album_whose_id_changes_takes_the_old_albums_created_at_and_annotations() {
    let s = setup("album-id");
    scan(&s);
    let db = &s.copy;
    let old: String = read(db, "SELECT id FROM album WHERE name = 'First'");
    {
        let c = Connection::open(db).unwrap();
        c.execute("UPDATE album SET created_at = '2001-01-01 00:00:00+00:00' WHERE id = ?1", [&old]).unwrap();
        c.execute("INSERT INTO annotation (user_id, item_id, item_type, rating, starred) VALUES ('u1', ?1, 'album', 5, 1)", [&old]).unwrap();
        c.close().unwrap();
    }
    put(&s.music, "Ann/First/01 - One.mp3", &mp3("One", "Ann", "First (Remaster)", "1"));
    put(&s.music, "Ann/First/02 - Two.mp3", &mp3("Two", "Ann", "First (Remaster)", "2"));
    let r = scan(&s);
    assert_eq!(r.album_ids_changed, 1);
    let c = Connection::open(db).unwrap();
    let (new, created, rating): (String, String, f64) =
        c.query_row("SELECT id, created_at, average_rating FROM album WHERE name = 'First (Remaster)'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    assert_ne!(new, old);
    assert_eq!(created, "2001-01-01 00:00:00+00:00", "CopyAttributes keeps the old album's created_at");
    assert_eq!(rating, 5.0);
    let moved: i64 = c.query_row("SELECT count(*) FROM annotation WHERE item_id = ?1 AND item_type = 'album' AND rating = 5", [&new], |r| r.get(0)).unwrap();
    assert_eq!(moved, 1, "the annotation follows the album");
    let gone: i64 = c.query_row("SELECT count(*) FROM album WHERE id = ?1", [&old], |r| r.get(0)).unwrap();
    assert_eq!(gone, 0, "the garbage collector deletes the empty album");
    c.close().unwrap();
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn a_vanished_folder_is_marked_missing_with_its_tracks_and_album() {
    let s = setup("vanished");
    scan(&s);
    fs::remove_dir_all(s.music.join("Bob/Second")).unwrap();
    let r = scan(&s);
    assert_eq!(r.folders_marked_missing, 1);
    let db = &s.copy;
    assert_eq!(read::<i64>(db, "SELECT missing FROM folder WHERE name = 'Second'"), 1);
    assert_eq!(read::<i64>(db, "SELECT missing FROM media_file WHERE title = 'Three'"), 1, "kept, marked missing (PurgeMissing is never)");
    assert_eq!(read::<i64>(db, "SELECT missing FROM album WHERE name = 'Second'"), 1);
    assert_eq!(read::<i64>(db, "SELECT missing FROM artist WHERE name = 'Bob'"), 1);
    assert_eq!(read::<i64>(db, "SELECT total_missing_files FROM library"), 1);
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn empty_folders_are_stored_then_collected_one_link_at_a_time() {
    let s = setup("empty");
    fs::create_dir_all(s.music.join("Empty/Nested")).unwrap();
    let r = scan(&s);
    assert_eq!(r.gc_folders, 1, "only the last link of a chain of empty folders goes in one pass");
    assert_eq!(read::<i64>(&s.copy, "SELECT count(*) FROM folder WHERE name = 'Empty'"), 1);
    assert_eq!(read::<i64>(&s.copy, "SELECT count(*) FROM folder WHERE name = 'Nested'"), 0);
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn a_refused_scan_writes_nothing_not_even_the_mark() {
    let s = setup("refused-unmarked");
    let (db, music) = (s.copy.to_string_lossy().into_owned(), s.music.to_string_lossy().into_owned());
    let toml = s.dir.join("navidrome.toml");
    // a second library (the command reads the first one's path; the scan supports exactly one)
    exec(
        &s.copy,
        "INSERT INTO library (id, name, path, remote_path, last_scan_at, updated_at, created_at) VALUES (2, 'Other', 'other', '', '0000-00-00 00:00:00', '2026-01-01 00:00:00+00:00', '2026-01-01 00:00:00+00:00')",
    );
    let before = fs::read(&s.copy).unwrap();
    let err = cli(&["--db", &db, "--music", &music, "--full"]).unwrap_err();
    assert!(err.contains("2 libraries"), "{err}");
    assert_eq!(fs::read(&s.copy).unwrap(), before, "two libraries: nothing written");
    exec(&s.copy, "DELETE FROM library WHERE id = 2");
    let before = fs::read(&s.copy).unwrap();
    fs::write(&toml, "PlaylistsPath = \"lists/**\"\n").unwrap();
    let err = cli(&["--db", &db, "--music", &music, "--full", "--config", &toml.to_string_lossy()]).unwrap_err();
    assert!(err.contains("PlaylistsPath"), "{err}");
    assert_eq!(fs::read(&s.copy).unwrap(), before, "PlaylistsPath: nothing written");
    assert_eq!(read::<i64>(&s.copy, &format!("SELECT rust_scanned FROM {MARKER_TABLE}")), 0);
    // an empty variable Navidrome would take as unset (the file's value standing) is refused
    let env = |k: &str| (k == "ND_PLAYLISTSPATH").then(String::new);
    let err = cli_env(&["--db", &db, "--music", &music, "--full"], &env).unwrap_err();
    assert!(err.contains("ND_PLAYLISTSPATH is set but empty"), "{err}");
    fs::remove_dir_all(&s.dir).ok();
}

/// `Scanner.PurgeMissing`: missing tracks deleted after phase 2 (`full` on a full scan only, `always` on any), and the
/// garbage collector then removes what pointed at them: annotations, bookmarks, playlist entries, the empty album.
#[test]
fn purging_missing_tracks_deletes_them_and_what_pointed_at_them() {
    let s = setup("purge");
    scan(&s);
    let db = &s.copy;
    let id: String = read(db, "SELECT id FROM media_file WHERE title = 'Three'");
    exec(db, &format!("INSERT INTO annotation (user_id, item_id, item_type, play_count, starred) VALUES ('u1', '{id}', 'media_file', 3, 1)"));
    exec(db, &format!("INSERT INTO bookmark (user_id, item_id, item_type, position) VALUES ('u1', '{id}', 'media_file', 1000)"));
    exec(db, "INSERT INTO playlist (id, name, owner_id, song_count) VALUES ('pl1', 'Mix', 'u1', 2)");
    let one: String = read(db, "SELECT id FROM media_file WHERE title = 'One'");
    exec(db, &format!("INSERT INTO playlist_tracks (id, playlist_id, media_file_id) VALUES (1, 'pl1', '{id}'), (2, 'pl1', '{one}')"));
    fs::remove_file(s.music.join("Bob/Second/01 - Three.mp3")).unwrap();
    let cfg = |purge: &str| ScannerConfig { purge_missing: purge.into(), ..ScannerConfig::default() };
    // `full` keeps it on a quick scan
    let r = scan_with(&s, false, &[], &cfg("full"));
    assert_eq!(r.purged_missing, 0);
    assert_eq!(read::<i64>(db, &format!("SELECT missing FROM media_file WHERE id = '{id}'")), 1);
    // and deletes it on a full one, with everything that pointed at it
    let r = scan_with(&s, true, &[], &cfg("full"));
    assert_eq!(r.purged_missing, 1);
    assert_eq!(read::<i64>(db, &format!("SELECT count(*) FROM media_file WHERE id = '{id}'")), 0);
    assert_eq!(read::<i64>(db, &format!("SELECT count(*) FROM annotation WHERE item_id = '{id}'")), 0);
    assert_eq!(read::<i64>(db, &format!("SELECT count(*) FROM bookmark WHERE item_id = '{id}'")), 0);
    assert_eq!(read::<String>(db, "SELECT group_concat(id || ':' || media_file_id) FROM playlist_tracks"), format!("1:{one}"), "renumbered");
    assert_eq!(read::<i64>(db, "SELECT song_count FROM playlist WHERE id = 'pl1'"), 1);
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM album WHERE name = 'Second'"), 0, "the empty album is collected");
    // `always` deletes on a quick scan too
    fs::remove_file(s.music.join("Ann/First/02 - Two.mp3")).unwrap();
    let r = scan_with(&s, false, &[], &cfg("always"));
    assert_eq!(r.purged_missing, 1);
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM media_file WHERE title = 'Two'"), 0);
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn an_album_over_two_folders_is_aggregated_from_both() {
    let s = setup("two-folders");
    put(&s.music, "Ann/Double/CD1/01 - Left.mp3", &mp3("Left", "Ann", "Double", "1"));
    put(&s.music, "Ann/Double/CD2/01 - Right.mp3", &mp3("Right", "Ann", "Double", "2"));
    scan(&s);
    let db = &s.copy;
    // Phase 1 writes the album once per folder (the last one wins); phase 3 aggregates it from all its tracks.
    assert_eq!(read::<i64>(db, "SELECT song_count FROM album WHERE name = 'Double'"), 2);
    assert_eq!(read::<i64>(db, "SELECT json_array_length(folder_ids) FROM album WHERE name = 'Double'"), 2);
    fs::remove_dir_all(&s.dir).ok();
}

fn cli(args: &[&str]) -> Result<(String, u8), String> {
    cli_env(args, &no_env)
}

fn cli_env(args: &[&str], env: &dyn Fn(&str) -> Option<String>) -> Result<(String, u8), String> {
    sonus_server::scanner::cli::run(&"scan".into(), args.iter().map(Into::into).collect(), env)
}

/// A symbolic link to a file (Windows needs the privilege or developer mode).
fn symlink_file(target: &Path, at: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, at)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, at)
    }
}

#[test]
fn a_file_that_cannot_be_read_keeps_its_row_and_the_command_says_so() {
    let s = setup("unreadable");
    scan(&s);
    let db = &s.copy;
    // A row Go once wrote for a FLAC file that no longer reads (TagLib skips such a file, as this scan does), with the
    // file's size and modification time as Go wrote them
    put(&s.music, "Bob/Second/broken.flac", b"not a flac file");
    let file = s.music.join("Bob/Second/broken.flac");
    let mtime = sonus_server::gotime::format(&chrono::DateTime::<chrono::Local>::from(fs::metadata(&file).unwrap().modified().unwrap()));
    let folder: String = read(db, "SELECT folder_id FROM media_file WHERE title = 'Three'");
    exec(
        db,
        &format!(
            "INSERT INTO media_file (id, path, title, library_id, folder_id, size, updated_at) VALUES ('broken0000000000000001', 'Bob/Second/broken.flac', 'Broken', 1, '{folder}', 15, '{mtime}')"
        ),
    );
    let args = |s: &Setup| vec![s.copy.to_string_lossy().into_owned(), s.music.to_string_lossy().into_owned()];
    let a = args(&s);
    let out = cli(&["--db", &a[0], "--music", &a[1], "--full"]).unwrap();
    assert_eq!(out.1, 1, "{}", out.0);
    assert!(out.0.contains("Bob/Second/broken.flac"), "{}", out.0);
    assert_eq!(read::<String>(db, "SELECT title || ' ' || missing || ' ' || size FROM media_file WHERE id = 'broken0000000000000001'"), "Broken 0 15");
    // the row's time written with another offset (Go running in another timezone then) is the same instant: unchanged
    let elsewhere = chrono::DateTime::<chrono::Local>::from(fs::metadata(&file).unwrap().modified().unwrap())
        .with_timezone(&chrono::FixedOffset::east_opt(5 * 3600 + 1800).unwrap())
        .format("%Y-%m-%d %H:%M:%S%.f%:z")
        .to_string();
    exec(db, &format!("UPDATE media_file SET updated_at = '{elsewhere}' WHERE id = 'broken0000000000000001'"));
    let out = cli(&["--db", &a[0], "--music", &a[1], "--full"]).unwrap();
    assert_eq!(out.1, 1, "{}", out.0);
    // the file changed since its row was written (its size is not the row's): the row is stale, a hard stop
    put(&s.music, "Bob/Second/broken.flac", b"still not a flac file");
    let out = cli(&["--db", &a[0], "--music", &a[1], "--full"]).unwrap();
    assert_eq!(out.1, 2, "{}", out.0);
    assert!(out.0.contains("broken.flac: its size or modification time is not its row's"), "{}", out.0);
    // a row marked missing: its time is the scan's that marked it, so whether the file changed cannot be told
    put(&s.music, "Bob/Second/broken.flac", b"not a flac file");
    exec(db, "UPDATE media_file SET missing = 1 WHERE id = 'broken0000000000000001'");
    let out = cli(&["--db", &a[0], "--music", &a[1], "--full"]).unwrap();
    assert_eq!(out.1, 2, "{}", out.0);
    assert!(out.0.contains("broken.flac: its row is marked missing"), "{}", out.0);
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn a_changed_image_queues_the_folders_albums_and_artists_afresh() {
    let s = setup("images");
    scan(&s);
    let db = &s.copy;
    let album: String = read(db, "SELECT id FROM album WHERE name = 'First'");
    let artist: String = read(db, "SELECT id FROM artist WHERE name = 'Ann'");
    // queued by the first scan (nothing resolved yet); a retry budget half spent
    exec(db, "UPDATE artwork_queue SET attempts = 3");
    put(&s.music, "Ann/First/cover.jpg", b"jpeg");
    put(&s.music, "Ann/artist.jpg", b"jpeg");
    scan(&s);
    let attempts = |kind: &str, id: &str| -> i64 { read(db, &format!("SELECT attempts FROM artwork_queue WHERE item_kind = '{kind}' AND item_id = '{id}'")) };
    assert_eq!(attempts("al", &album), 0, "the album of a folder whose images changed is queued afresh (Enqueue)");
    assert_eq!(attempts("ar", &artist), 0, "so is the sole album artist below an artist image");
    let other: String = read(db, "SELECT id FROM album WHERE name = 'Second'");
    assert_eq!(attempts("al", &other), 3, "a full scan's own enqueue never resets a queued item (EnqueueIfMissing)");
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn an_interrupted_full_scan_is_resumed_where_it_stopped() {
    let s = setup("resume");
    scan(&s);
    // a scan that started long before the folders were last written, and did not end
    exec(&s.copy, "UPDATE library SET full_scan_in_progress = 1, last_scan_started_at = '2000-01-01 00:00:00+00:00'");
    let r = scan(&s);
    assert!(r.resumed);
    assert_eq!(r.folders_scanned, 0, "folders done since the scan started (and unchanged) are not read again");
    assert_eq!(read::<i64>(&s.copy, "SELECT full_scan_in_progress FROM library"), 0);
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn the_command_refuses_another_music_folder_and_other_pid_settings() {
    let s = setup("refusals");
    scan(&s);
    let db = s.copy.to_string_lossy().into_owned();
    let other = s.dir.join("other");
    fs::create_dir_all(&other).unwrap();
    let err = cli(&["--db", &db, "--music", &other.to_string_lossy(), "--full"]).unwrap_err();
    assert!(err.contains("not the library's path"), "{err}");
    let music = s.music.to_string_lossy().into_owned();
    let toml = s.dir.join("navidrome.toml");
    fs::write(&toml, "[PID]\nAlbum = \"album_legacy\"\n").unwrap();
    let err = cli(&["--db", &db, "--music", &music, "--full", "--config", &toml.to_string_lossy()]).unwrap_err();
    assert!(err.contains("PIDAlbum") && err.contains("--allow-pid-change"), "{err}");
    // targets Navidrome would take otherwise than as written: refused
    for target in ["../elsewhere", "Ann/", "./Ann", "Ann//First"] {
        let err = cli(&["--db", &db, "--music", &music, "--target", target]).unwrap_err();
        assert!(err.contains("give the folder as Navidrome takes it"), "{target}: {err}");
    }
    // an invalid PurgeMissing, with which Navidrome does not start
    fs::write(&toml, "[Scanner]\nPurgeMissing = \"Always\"\n").unwrap();
    let err = cli(&["--db", &db, "--music", &music, "--config", &toml.to_string_lossy()]).unwrap_err();
    assert!(err.contains("invalid Scanner.PurgeMissing"), "{err}");
    // no copy is made in the music folder, and a copy moved there is not scanned (its -wal and -shm would change it)
    let inside = s.music.join("copy.db");
    assert!(make_copy(&s.source, &inside).unwrap_err().contains("music folder"));
    assert!(!inside.exists());
    fs::copy(&s.copy, &inside).unwrap();
    let err = cli(&["--db", &inside.to_string_lossy(), "--music", &music, "--full"]).unwrap_err();
    assert!(err.contains("inside --music"), "{err}");
    fs::remove_file(&inside).unwrap();
    // PlaylistsPath, which this scan does not apply yet
    let err = cli(&["--db", &db, "--music", &music, "--full", "--config", &{
        fs::write(&toml, "PlaylistsPath = \"playlists/**\"\n").unwrap();
        toml.to_string_lossy().into_owned()
    }])
    .unwrap_err();
    assert!(err.contains("PlaylistsPath"), "{err}");
    // a config file in another format than TOML is refused (Navidrome would read it; the scanner cannot)
    let yaml = s.dir.join("navidrome.yaml");
    fs::write(&yaml, "Scanner:\n  FollowSymlinks: false\n").unwrap();
    let file = yaml.to_string_lossy().into_owned();
    let env = move |k: &str| (k == "ND_CONFIGFILE").then(|| file.clone());
    let err = cli_env(&["--db", &db, "--music", &music, "--full"], &env).unwrap_err();
    assert!(err.contains("not a .toml file"), "{err}");
    // the database a --config file names as Navidrome's is refused
    fs::write(&toml, format!("DbPath = '{db}'\n")).unwrap();
    let err = cli(&["--db", &db, "--music", &music, "--full", "--config", &toml.to_string_lossy()]).unwrap_err();
    assert!(err.contains("Navidrome is given"), "{err}");
    fs::write(&toml, "PlaylistsPath = \"playlists/**\"\n").unwrap();
    // without --config, Navidrome's own file (ND_CONFIGFILE) is read
    let file = toml.to_string_lossy().into_owned();
    let env = move |k: &str| (k == "ND_CONFIGFILE").then(|| file.clone());
    let err = cli_env(&["--db", &db, "--music", &music, "--full"], &env).unwrap_err();
    assert!(err.contains("PlaylistsPath"), "{err}");
    // SQLite's temporary files never in the music folder
    let tmp = s.music.join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    let tmp_text = tmp.to_string_lossy().into_owned();
    let env = move |k: &str| (k == "SQLITE_TMPDIR").then(|| tmp_text.clone());
    let err = cli_env(&["--db", &db, "--music", &music, "--full"], &env).unwrap_err();
    assert!(err.contains("temporary folder"), "{err}");
    fs::remove_dir_all(&tmp).unwrap();
    // no copy of a database whose music folder is not here (the copy could not be kept out of it)
    fs::create_dir_all(s.dir.join("away")).unwrap();
    let away = s.dir.join("away").join("away.db");
    make_copy(&s.source, &away).unwrap();
    exec(&away, "UPDATE library SET path = '/no/such/music/folder'");
    fs::create_dir_all(s.dir.join("away2")).unwrap();
    let err = make_copy(&away, &s.dir.join("away2").join("copy.db")).unwrap_err();
    assert!(err.contains("is not here"), "{err}");
    assert!(!s.dir.join("away2").join("copy.db").exists());
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn a_scan_in_another_timezone_than_gos_is_refused() {
    use chrono::{Local, Offset, TimeZone, Utc};
    let s = setup("timezone");
    let at = Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).single().unwrap();
    let here = Local.offset_from_utc_datetime(&at.naive_utc()).fix().local_minus_utc();
    let other = chrono::FixedOffset::east_opt(here + 3600).unwrap();
    let text = sonus_server::gotime::format(&at.with_timezone(&other));
    exec(&s.copy, &format!("UPDATE library SET last_scan_at = '{text}'"));
    let before = fs::read(&s.copy).unwrap();
    let err = cli(&["--db", &s.copy.to_string_lossy(), "--music", &s.music.to_string_lossy(), "--full"]).unwrap_err();
    assert!(err.contains("timezone"), "{err}");
    assert_eq!(fs::read(&s.copy).unwrap(), before, "refused before anything was written, the mark included");
    assert_eq!(read::<i64>(&s.copy, &format!("SELECT rust_scanned FROM {MARKER_TABLE}")), 0);
    let same = sonus_server::gotime::format(&at.with_timezone(&chrono::FixedOffset::east_opt(here).unwrap()));
    exec(&s.copy, &format!("UPDATE library SET last_scan_at = '{same}'"));
    scan(&s);
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn the_copy_comparison_sees_a_changed_cell_a_moved_rowid_and_the_search_index() {
    let s = setup("compare");
    scan(&s);
    let before = s.dir.join("before.db");
    snapshot(&s.copy, &before);
    let changed = s.dir.join("changed.db");
    snapshot(&s.copy, &changed);
    exec(&changed, "UPDATE media_file SET title = 'Uno' WHERE title = 'One'");
    let r = compare_copies(&before, &before, &changed, Mode::Before).unwrap();
    assert!(r.diffs.iter().any(|d| d.table == "media_file" && d.column == "title"), "{:#?}", r.diffs);
    assert!(r.diffs.iter().any(|d| d.table == "media_file_fts" && d.column.contains("uno")), "the index follows the trigger: {:#?}", r.diffs);
    let moved = s.dir.join("moved.db");
    snapshot(&s.copy, &moved);
    exec(
        &moved,
        "CREATE TEMP TABLE t AS SELECT * FROM media_file WHERE title = 'Two'; DELETE FROM media_file WHERE title = 'Two'; INSERT INTO media_file SELECT * FROM t;",
    );
    let r = compare_copies(&before, &before, &moved, Mode::Before).unwrap();
    assert!(r.diffs.iter().any(|d| d.table == "media_file" && d.column == "rowid"), "{:#?}", r.diffs);
    assert!(r.total_differences() > 0);
    fs::remove_dir_all(&s.dir).ok();
}

/// A name that is not UTF-8 (Go reads it, this scan cannot): the result may not be Go's, and the command says so.
#[cfg(unix)]
#[test]
fn a_name_that_is_not_utf8_makes_the_command_exit_1() {
    use std::os::unix::ffi::OsStrExt;
    let s = setup("non-utf8");
    let name = std::ffi::OsStr::from_bytes(b"Bob/Second/\xff.mp3");
    if let Err(e) = fs::write(s.music.join(name), mp3("Odd", "Bob", "Second", "9")) {
        eprintln!("skipped: this filesystem refuses a name that is not UTF-8 ({e})");
        fs::remove_dir_all(&s.dir).ok();
        return;
    }
    let out = cli(&["--db", &s.copy.to_string_lossy(), "--music", &s.music.to_string_lossy(), "--full"]).unwrap();
    assert_eq!(out.1, 1, "{}", out.0);
    assert!(out.0.contains("not valid UTF-8"), "{}", out.0);
    fs::remove_dir_all(&s.dir).ok();
}

/// A new file that cannot be read: Go inserts it if TagLib reads it, so the result may not be Go's. Only a folder Go
/// itself last processed as it is now (its stored hash, written by Go, unchanged) shows Go read the file and refused it;
/// a hash a Rust scan wrote shows nothing, so running the scan again never clears it.
#[test]
fn a_new_file_that_cannot_be_read_exits_1_unless_go_read_its_folder_as_it_is() {
    let s = setup("new-unreadable");
    put(&s.music, "Bob/Second/new.flac", b"not a flac file either");
    scan(&s);
    let (db, music) = (s.copy.to_string_lossy().into_owned(), s.music.to_string_lossy().into_owned());
    for _ in 0..2 {
        let out = cli(&["--db", &db, "--music", &music, "--full"]).unwrap();
        assert_eq!(out.1, 1, "the folder's hash is this scan's own: {}", out.0);
        assert!(
            out.0.contains("settings: PID.Track=") && out.0.contains("Scanner.PurgeMissing=\"never\"") && out.0.contains("PlaylistsPath=\"\""),
            "{}",
            out.0
        );
        assert!(out.0.contains("Bob/Second/new.flac: a new file that could not be read"), "{}", out.0);
    }
    // a copy of it is still one whose hashes a Rust scan wrote
    fs::create_dir_all(s.dir.join("again")).unwrap();
    let again = s.dir.join("again").join("again.db");
    make_copy(&s.copy, &again).unwrap();
    let out = cli(&["--db", &again.to_string_lossy(), "--music", &music, "--full"]).unwrap();
    assert_eq!(out.1, 1, "{}", out.0);
    // a copy whose hashes Go wrote (as a fresh copy of Go's own database), the folder as Go last processed it
    exec(&s.copy, &format!("UPDATE {MARKER_TABLE} SET rust_scanned = 0"));
    let out = cli(&["--db", &db, "--music", &music, "--full"]).unwrap();
    assert_eq!(out.1, 0, "Go read the file then and did not insert it: {}", out.0);
    assert!(out.0.contains("did not insert it either"), "{}", out.0);
    let out = cli(&["--db", &db, "--music", &music, "--full"]).unwrap();
    assert_eq!(out.1, 1, "after that scan the hashes are Rust's: {}", out.0);
    fs::remove_dir_all(&s.dir).ok();
}

/// A dangling link is skipped by Go too; a link to a file outside the library Go follows, this scan does not.
#[test]
fn a_dangling_link_is_skipped_as_go_skips_it_and_a_link_out_of_the_library_is_not() {
    let s = setup("links");
    scan(&s);
    let (db, music) = (s.copy.to_string_lossy().into_owned(), s.music.to_string_lossy().into_owned());
    if let Err(e) = symlink_file(&s.dir.join("nothing.mp3"), &s.music.join("Bob/Second/dangling.mp3")) {
        eprintln!("skipped: cannot make a symbolic link here ({e})");
        fs::remove_dir_all(&s.dir).ok();
        return;
    }
    let out = cli(&["--db", &db, "--music", &music, "--full"]).unwrap();
    assert_eq!(out.1, 0, "{}", out.0);
    fs::write(s.dir.join("outside.mp3"), mp3("Out", "Bob", "Second", "7")).unwrap();
    symlink_file(&s.dir.join("outside.mp3"), &s.music.join("Bob/Second/outside.mp3")).unwrap();
    let out = cli(&["--db", &db, "--music", &music, "--full"]).unwrap();
    assert_eq!(out.1, 1, "{}", out.0);
    assert!(out.0.contains("not followed"), "{}", out.0);
    fs::remove_dir_all(&s.dir).ok();
}

/// Every column of a table's rows, in a stable order: what a scan that changes nothing must leave as it was.
fn dump(db: &Path, table: &str, order: &str) -> Vec<String> {
    let conn = Connection::open(db).unwrap();
    let mut stmt = conn.prepare(&format!("SELECT * FROM {table} ORDER BY {order}")).unwrap();
    let n = stmt.column_count();
    let rows = stmt
        .query_map([], |r| {
            let cells: Vec<String> = (0..n).map(|i| format!("{:?}", r.get_ref(i).unwrap())).collect();
            Ok(cells.join("|"))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    drop(stmt);
    conn.close().unwrap();
    rows
}

fn set_mtime(path: &Path, t: std::time::SystemTime) {
    fs::OpenOptions::new().write(true).open(path).unwrap().set_modified(t).unwrap();
}

/// A quick scan of a library that did not change writes the scan's own bookkeeping only: no folder, track, album or
/// artist row changes, and no garbage collection, statistics or totals (Go's `changesDetected` stays false).
#[test]
fn a_quick_scan_of_an_unchanged_library_changes_nothing_else() {
    let s = setup("quick-unchanged");
    scan(&s);
    let db = &s.copy;
    exec(db, "UPDATE property SET value = '0' WHERE id = 'DBAnalyzePending'; UPDATE library SET total_songs = 999");
    let tables =
        [("folder", "id"), ("media_file", "id"), ("album", "id"), ("artist", "id"), ("library_artist", "artist_id"), ("artwork_queue", "item_kind, item_id")];
    let before: Vec<Vec<String>> = tables.iter().map(|(t, o)| dump(db, t, o)).collect();
    let r = scan_with(&s, false, &[], &ScannerConfig::default());
    assert!(!r.changes_detected && !r.full);
    assert_eq!((r.folders_scanned, r.tracks_updated, r.tracks_inserted), (0, 0, 0));
    let after: Vec<Vec<String>> = tables.iter().map(|(t, o)| dump(db, t, o)).collect();
    assert_eq!(before, after);
    assert_eq!(read::<String>(db, "SELECT value FROM property WHERE id = 'LastScanType'"), "quick");
    assert_eq!(read::<String>(db, "SELECT value FROM property WHERE id = 'DBAnalyzePending'"), "0", "no changes: ANALYZE is not marked pending");
    assert_eq!(read::<i64>(db, "SELECT total_songs FROM library"), 999, "no changes: the totals are not refreshed");
    assert_eq!(read::<String>(db, "SELECT last_scan_started_at FROM library"), sonus_server::gotime::ZERO);
    fs::remove_dir_all(&s.dir).ok();
}

/// In a folder whose hash changed, a quick scan reads only the files not stored, newer than their row, or missing: a
/// file whose tags changed but whose time did not keeps its row, as in Go.
#[test]
fn a_quick_scan_reads_only_new_newer_or_missing_files() {
    let s = setup("quick-files");
    scan(&s);
    let db = &s.copy;
    let one = s.music.join("Ann/First/01 - One.mp3");
    let kept = fs::metadata(&one).unwrap().modified().unwrap();
    put(&s.music, "Ann/First/01 - One.mp3", &mp3("One (new tags)", "Ann", "First", "1"));
    set_mtime(&one, kept);
    let two = s.music.join("Ann/First/02 - Two.mp3");
    put(&s.music, "Ann/First/02 - Two.mp3", &mp3("Two (new tags)", "Ann", "First", "2"));
    set_mtime(&two, fs::metadata(&two).unwrap().modified().unwrap() + std::time::Duration::from_secs(5));
    put(&s.music, "Ann/First/03 - Four.mp3", &mp3("Four", "Ann", "First", "3"));
    exec(db, "UPDATE property SET value = '0' WHERE id = 'DBAnalyzePending'");
    let r = scan_with(&s, false, &[], &ScannerConfig::default());
    assert!(r.changes_detected);
    assert_eq!((r.folders_scanned, r.files_unchanged, r.tracks_updated, r.tracks_inserted), (1, 1, 1, 1), "{r:?}");
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM media_file WHERE title = 'One'"), 1, "not read again: same time");
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM media_file WHERE title = 'Two (new tags)'"), 1);
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM media_file WHERE title = 'Four'"), 1);
    assert_eq!(read::<String>(db, "SELECT value FROM property WHERE id = 'DBAnalyzePending'"), "1", "changes mark ANALYZE pending");
    // a full scan reads it all
    scan(&s);
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM media_file WHERE title = 'One (new tags)'"), 1);
    fs::remove_dir_all(&s.dir).ok();
}

/// A quick scan does not store a new empty folder (Go: "Skipping new empty folder"); its parent, no longer anyone's
/// parent, is then collected. A full scan stores both, and the collector removes only the last link.
#[test]
fn a_quick_scan_does_not_store_a_new_empty_folder() {
    let s = setup("quick-empty");
    scan(&s);
    let db = &s.copy;
    fs::create_dir_all(s.music.join("Ann/E1/E2")).unwrap();
    let r = scan_with(&s, false, &[], &ScannerConfig::default());
    assert_eq!(r.folders_new_empty_skipped, 1);
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM folder WHERE name IN ('E1', 'E2')"), 0);
    scan(&s);
    assert_eq!(read::<String>(db, "SELECT group_concat(name) FROM folder WHERE name IN ('E1', 'E2')"), "E1");
    fs::remove_dir_all(&s.dir).ok();
}

/// A quick scan queues what it read afresh (`Enqueue`: a queued item's retries start over); a full scan only fills
/// gaps (`EnqueueIfMissing`).
#[test]
fn a_quick_scan_queues_artwork_afresh_where_a_full_scan_fills_gaps() {
    let s = setup("quick-queue");
    scan(&s);
    let db = &s.copy;
    let album: String = read(db, "SELECT id FROM album WHERE name = 'First'");
    exec(db, "UPDATE artwork_queue SET attempts = 3");
    put(&s.music, "Ann/First/03 - Four.mp3", &mp3("Four", "Ann", "First", "3"));
    scan_with(&s, false, &[], &ScannerConfig::default());
    let attempts = |id: &str| -> i64 { read(db, &format!("SELECT attempts FROM artwork_queue WHERE item_kind = 'al' AND item_id = '{id}'")) };
    assert_eq!(attempts(&album), 0, "queued afresh");
    let other: String = read(db, "SELECT id FROM album WHERE name = 'Second'");
    assert_eq!(attempts(&other), 3, "a folder the quick scan did not read");
    exec(db, "UPDATE artwork_queue SET attempts = 3");
    scan(&s);
    assert_eq!(attempts(&album), 3, "a full scan does not reset a queued item");
    fs::remove_dir_all(&s.dir).ok();
}

/// A selective scan walks its targets only: changes elsewhere wait, and only folders in the targets are marked missing.
#[test]
fn a_selective_scan_only_sees_its_targets() {
    let s = setup("selective");
    scan(&s);
    let db = &s.copy;
    fs::remove_file(s.music.join("Bob/Second/01 - Three.mp3")).unwrap();
    put(&s.music, "Ann/First/03 - Four.mp3", &mp3("Four", "Ann", "First", "3"));
    let r = scan_with(&s, false, &["Ann"], &ScannerConfig::default());
    assert_eq!(read::<String>(db, "SELECT value FROM property WHERE id = 'LastScanType'"), "quick-selective");
    assert_eq!(r.scan_type, "quick-selective");
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM media_file WHERE title = 'Four'"), 1);
    assert_eq!(read::<i64>(db, "SELECT missing FROM media_file WHERE title = 'Three'"), 0, "outside the target: not seen yet");
    scan_with(&s, false, &["Bob/Second"], &ScannerConfig::default());
    assert_eq!(read::<i64>(db, "SELECT missing FROM media_file WHERE title = 'Three'"), 1);
    // a target folder that is gone: it and the folders below it are marked missing
    fs::remove_dir_all(s.music.join("Bob")).unwrap();
    let r = scan_with(&s, false, &["Bob"], &ScannerConfig::default());
    assert_eq!(r.folders_marked_missing, 2, "{r:?}");
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM folder WHERE missing = 1"), 2);
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM folder WHERE missing = 0 AND name = 'Ann'"), 1);
    fs::remove_dir_all(&s.dir).ok();
}

/// A quick scan asked while a full scan is unfinished resumes it as a full one, ANALYZE marked pending first.
#[test]
fn a_quick_scan_resumes_an_interrupted_full_scan_as_full() {
    let s = setup("quick-resume");
    scan(&s);
    let db = &s.copy;
    exec(
        db,
        "UPDATE library SET full_scan_in_progress = 1, last_scan_started_at = '2000-01-01 00:00:00+00:00'; UPDATE property SET value = '0' WHERE id = 'DBAnalyzePending'",
    );
    let r = scan_with(&s, false, &[], &ScannerConfig::default());
    assert!(r.full && r.resumed, "{r:?}");
    assert!(!r.changes_detected, "nothing to redo: the pending mark below is the one made before the scan");
    assert_eq!(read::<String>(db, "SELECT value FROM property WHERE id = 'LastScanType'"), "full");
    assert_eq!(read::<String>(db, "SELECT value FROM property WHERE id = 'DBAnalyzePending'"), "1");
    assert_eq!(read::<i64>(db, "SELECT full_scan_in_progress FROM library"), 0);
    fs::remove_dir_all(&s.dir).ok();
}

/// A quick scan refreshes the statistics of the artists it wrote only (`RefreshStats(false)`); a full one all of them.
#[test]
fn a_quick_scan_refreshes_the_statistics_of_the_artists_it_wrote() {
    let s = setup("quick-stats");
    scan(&s);
    let db = &s.copy;
    let bob: String = read(db, "SELECT id FROM artist WHERE name = 'Bob'");
    let ann: String = read(db, "SELECT id FROM artist WHERE name = 'Ann'");
    exec(db, &format!("UPDATE library_artist SET stats = '{{\"stale\":1}}' WHERE artist_id IN ('{bob}', '{ann}')"));
    put(&s.music, "Ann/First/03 - Four.mp3", &mp3("Four", "Ann", "First", "3"));
    scan_with(&s, false, &[], &ScannerConfig::default());
    let stats = |id: &str| -> String { read(db, &format!("SELECT stats FROM library_artist WHERE artist_id = '{id}'")) };
    assert_ne!(stats(&ann), "{\"stale\":1}");
    assert_eq!(stats(&bob), "{\"stale\":1}", "not written by this quick scan");
    scan(&s);
    assert_ne!(stats(&bob), "{\"stale\":1}");
    fs::remove_dir_all(&s.dir).ok();
}

/// Go's artwork prune (`core/artwork/prune.go`: `PurgeDanglingItems`, `PurgeDangling`) deletes the artwork state of
/// entities it cannot find. Running it over and over while a Rust scan writes (as Go's worker does, not knowing a Rust
/// scan runs: `docs/scanner.md` §5.2), no album or artist that exists before and after the scan loses its state: the
/// scan never leaves one absent between its transactions.
#[test]
fn artwork_prune_during_a_scan_never_loses_a_present_album_s_state() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let s = setup("prune");
    for i in 0..40 {
        put(&s.music, &format!("Cara/Album {i:02}/01 - Song.mp3"), &mp3("Song", "Cara", &format!("Album {i:02}"), "1"));
    }
    scan(&s);
    let db = s.copy.clone();
    // Go's worker has resolved every album, artist and track
    for (kind, table) in [("al", "album"), ("ar", "artist"), ("mf", "media_file")] {
        exec(
            &db,
            &format!(
                "INSERT INTO item_artwork (item_kind, item_id, image_type, hash, attempted_at, updated_at) SELECT '{kind}', id, 'primary', 'h', '2026-01-01', '2026-01-01' FROM {table}"
            ),
        );
    }
    let ids = |table: &str| -> Vec<String> { dump(&db, &format!("(SELECT id FROM {table})"), "id") };
    let (albums_before, artists_before) = (ids("album"), ids("artist"));
    // the library changes: an album renamed (a new id), tracks moved, one removed, every folder read again (full)
    put(&s.music, "Ann/First/01 - One.mp3", &mp3("One", "Ann", "First (Deluxe)", "1"));
    put(&s.music, "Cara/Album 02/01 - Song.mp3", &mp3("Song", "Cara", "Album 02 (Remastered)", "1"));
    fs::rename(s.music.join("Cara/Album 00/01 - Song.mp3"), s.music.join("Cara/Album 01/02 - Song.mp3")).unwrap();
    fs::remove_file(s.music.join("Bob/Second/01 - Three.mp3")).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let prunes = Arc::new(AtomicUsize::new(0));
    let pruner = {
        let (db, stop, prunes) = (db.clone(), stop.clone(), prunes.clone());
        std::thread::spawn(move || {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch("PRAGMA busy_timeout = 10000;").unwrap();
            while !stop.load(Ordering::SeqCst) {
                for table in ["item_artwork", "artwork_queue"] {
                    for (kind, owner) in [("al", "album"), ("ar", "artist"), ("pl", "playlist"), ("mf", "media_file")] {
                        conn.execute(&format!("DELETE FROM {table} WHERE (item_kind = ?1 AND item_id NOT IN (SELECT id FROM {owner}))"), [kind]).unwrap();
                    }
                }
                prunes.fetch_add(1, Ordering::SeqCst);
            }
        })
    };
    // the scan on its own connection (the guard's exclusive lock would keep the pruner out), in WAL mode as Go keeps it
    let mut conn = Connection::open(&db).unwrap();
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 10000;").unwrap();
    let during = prunes.load(Ordering::SeqCst);
    let cfg = ScannerConfig::default();
    run_scan(
        &mut conn,
        &ScanOptions {
            music: &s.music,
            full: true,
            targets: &[],
            cfg: &cfg,
            threads: 2,
            go_reads_dff: false,
            folder_hashes_from_go: false,
            analyze: AnalyzeMarks::Command,
            artist_images_in: None,
            progress: None,
        },
    )
    .unwrap();
    let ran = prunes.load(Ordering::SeqCst) - during;
    stop.store(true, Ordering::SeqCst);
    pruner.join().unwrap();
    conn.close().unwrap();
    assert!(ran > 0, "the prune ran while the scan did");

    let (albums_after, artists_after) = (ids("album"), ids("artist"));
    let with_state = |kind: &str| -> Vec<String> { dump(&db, &format!("(SELECT item_id AS id FROM item_artwork WHERE item_kind = '{kind}')"), "id") };
    let (album_state, artist_state) = (with_state("al"), with_state("ar"));
    for id in albums_before.iter().filter(|a| albums_after.contains(a)) {
        assert!(album_state.contains(id), "album {id} lost its artwork state");
    }
    for id in artists_before.iter().filter(|a| artists_after.contains(a)) {
        assert!(artist_state.contains(id), "artist {id} lost its artwork state");
    }
    assert!(albums_before.iter().any(|a| !albums_after.contains(a)), "an album went away (its state may go too)");
    fs::remove_dir_all(&s.dir).ok();
}

/// A stored path that is not UTF-8 (Go stores the bytes of such a name) never stops a quick scan of its folder.
#[test]
fn a_quick_scan_reads_a_stored_path_that_is_not_utf8() {
    let s = setup("quick-bytes");
    scan(&s);
    let db = &s.copy;
    exec(
        db,
        "CREATE TEMP TABLE t AS SELECT * FROM media_file WHERE title = 'One';
         UPDATE t SET id = 'bytes00000000000000001', path = CAST(X'416E6E2F46697273742FFF2E6D7033' AS TEXT), title = 'Bytes';
         INSERT INTO media_file SELECT * FROM t;",
    );
    put(&s.music, "Ann/First/03 - Four.mp3", &mp3("Four", "Ann", "First", "3"));
    let r = scan_with(&s, false, &[], &ScannerConfig::default());
    assert_eq!(r.tracks_inserted, 1);
    assert_eq!(read::<i64>(db, "SELECT missing FROM media_file WHERE id = 'bytes00000000000000001'"), 1, "not on disk under that name");
    fs::remove_dir_all(&s.dir).ok();
}

/// An absolute target is made relative to the music folder as written, so a folder deleted since is still a target.
#[test]
fn an_absolute_target_to_a_deleted_folder_marks_it_missing() {
    let s = setup("target-gone");
    scan(&s);
    fs::remove_dir_all(s.music.join("Bob")).unwrap();
    let gone = s.music.join("Bob");
    let out = cli(&["--db", &s.copy.to_string_lossy(), "--music", &s.music.to_string_lossy(), "--target", &gone.to_string_lossy()]).unwrap();
    assert_eq!(out.1, 0, "{}", out.0);
    assert_eq!(read::<i64>(&s.copy, "SELECT count(*) FROM folder WHERE missing = 1"), 2);
    fs::remove_dir_all(&s.dir).ok();
}

// ------------------------------------------------------------------------------------------------- #79 review items

/// A symbolic link to a folder (Windows needs the privilege or developer mode).
fn symlink_dir(target: &Path, at: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, at)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(target, at)
    }
}

#[test]
fn the_copy_comparison_refuses_a_copy_scanned_in_another_time_zone() {
    use chrono::{Local, Offset, TimeZone, Utc};
    let s = setup("compare-tz");
    scan(&s);
    let same = s.dir.join("same.db");
    snapshot(&s.copy, &same);
    let other = s.dir.join("other.db");
    snapshot(&s.copy, &other);
    // the same instant written with another offset than this process's zone has then
    let at = Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).single().unwrap();
    let here = Local.offset_from_utc_datetime(&at.naive_utc()).fix().local_minus_utc();
    let text = sonus_server::gotime::format(&at.with_timezone(&chrono::FixedOffset::east_opt(here + 3600).unwrap()));
    exec(&other, &format!("UPDATE library SET last_scan_at = '{text}'"));
    for (source, left, right, which) in
        [(&same, &same, &other, "the right copy"), (&same, &other, &same, "the left copy"), (&other, &same, &same, "the source")]
    {
        let err = compare_copies(source, left, right, Mode::Pair).unwrap_err();
        assert!(err.starts_with(which) && err.contains("timezone"), "{which}: {err}");
    }
    assert!(compare_copies(&same, &same, &same, Mode::Pair).is_ok());
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn a_folder_stored_with_gos_zero_time_is_new_so_its_images_are_not_diffed() {
    let s = setup("images-zero");
    scan(&s);
    let db = &s.copy;
    let album: String = read(db, "SELECT id FROM album WHERE name = 'First'");
    exec(db, "UPDATE artwork_queue SET attempts = 3");
    // Go's isNew(): a folder whose stored updated_at is the zero time has no image state to compare with
    exec(db, &format!("UPDATE folder SET updated_at = '{}' WHERE name = 'First'", sonus_server::gotime::ZERO));
    put(&s.music, "Ann/First/cover.jpg", b"jpeg");
    let r = scan(&s);
    assert!(r.folders_new >= 1, "{r:?}");
    let attempts: i64 = read(db, &format!("SELECT attempts FROM artwork_queue WHERE item_kind = 'al' AND item_id = '{album}'"));
    assert_eq!(attempts, 3, "no image-change enqueue (it would reset the attempts), only the full scan's EnqueueIfMissing");
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn refused_targets_leave_the_copy_byte_for_byte() {
    let s = setup("target-refusals");
    scan(&s);
    let db = s.copy.to_string_lossy().into_owned();
    let music = s.music.to_string_lossy().into_owned();
    let before = fs::read(&s.copy).unwrap();
    let elsewhere = s.dir.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let dotted = format!("{}/Ann/../Bob", music);
    let cases: Vec<(String, &str)> =
        vec![(elsewhere.to_string_lossy().into_owned(), "not inside the library's folder"), (dotted, "no '.' or '..'"), (String::new(), "--target is empty")];
    for (target, want) in &cases {
        let err = cli(&["--db", &db, "--music", &music, "--target", target]).unwrap_err();
        assert!(err.contains(want), "{target:?}: {err}");
        assert_eq!(fs::read(&s.copy).unwrap(), before, "{target:?}: refused before anything was written");
    }
    // a drive prefix is not a plain relative path on Windows (on Unix `C:foo` is a folder name)
    #[cfg(windows)]
    for target in ["C:foo", "D:"] {
        let err = cli(&["--db", &db, "--music", &music, "--target", target]).unwrap_err();
        assert!(err.contains("give the folder as Navidrome takes it"), "{target}: {err}");
        assert_eq!(fs::read(&s.copy).unwrap(), before);
    }
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn a_target_that_leads_out_of_the_library_through_a_link_is_skipped_and_exits_1() {
    let s = setup("target-link");
    let outside = s.dir.join("outside");
    put(&outside, "Elsewhere/01 - Far.mp3", &mp3("Far", "Cy", "Elsewhere", "1"));
    if let Err(e) = symlink_dir(&outside, &s.music.join("Linked")) {
        eprintln!("skipped: cannot make a folder link here ({e})");
        fs::remove_dir_all(&s.dir).ok();
        return;
    }
    scan(&s);
    let db = s.copy.to_string_lossy().into_owned();
    let out = cli(&["--db", &db, "--music", &s.music.to_string_lossy(), "--target", "Linked"]).unwrap();
    // Go walks a target whatever it resolves to; this scan keeps to the library, so the result may not be Go's
    assert_eq!(out.1, 1, "{}", out.0);
    assert!(out.0.contains("symbolic links not followed"), "{}", out.0);
    assert_eq!(read::<i64>(&s.copy, "SELECT count(*) FROM media_file WHERE title = 'Far'"), 0, "nothing read from outside the library");
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn a_gc_step_that_fails_in_a_scan_takes_the_steps_before_it_back() {
    let s = setup("gc-rollback");
    scan(&s);
    let db = &s.copy;
    // an album no track points at (the first GC step deletes it) and an orphan annotation (a later step deletes it,
    // and a trigger makes that step fail)
    exec(
        db,
        "INSERT INTO album (id, name, library_id) VALUES ('al-empty', 'Empty', 1);
         INSERT INTO annotation (user_id, item_id, item_type, play_count) VALUES ('u1', 'al-gone', 'album', 1);
         CREATE TRIGGER gc_fails BEFORE DELETE ON annotation BEGIN SELECT RAISE(ABORT, 'refused by the test'); END;",
    );
    let mut conn = open_for_scan(&s.copy, &no_env).unwrap();
    let folder_hashes_from_go = take_folder_hashes_from_go(&conn).unwrap();
    let cfg = ScannerConfig::default();
    let err = run_scan(
        &mut conn,
        &ScanOptions {
            music: &s.music,
            full: true,
            targets: &[],
            cfg: &cfg,
            threads: 2,
            go_reads_dff: false,
            folder_hashes_from_go,
            analyze: AnalyzeMarks::Command,
            artist_images_in: None,
            progress: None,
        },
    )
    .unwrap_err();
    conn.close().unwrap();
    assert!(err.contains("GC"), "{err}");
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM album WHERE id = 'al-empty'"), 1, "the album purge went back with the failing step");
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM annotation WHERE item_id = 'al-gone'"), 1);
    fs::remove_dir_all(&s.dir).ok();
}

// ============================================================================
// Phase 4: playlist files (step 7d, decision 4)
// ============================================================================

const SMART_NSP: &str = r#"{
  // loved and recent
  "name": "Smart", "comment": "from a file", "public": true,
  "all": [{"inTheLast": {"dateAdded": 30}}, {"is": {"loved": "true"}}],
  /* newest first */ "sort": "dateAdded", "order": "desc", "limit": 50
}"#;

/// The setup's library with its user made an admin and two playlist files in `Lists`: an `.m3u` (a name of its own, a
/// relative and an absolute entry, a missing one) and an `.nsp`.
fn setup_playlists(name: &str) -> Setup {
    let s = setup(name);
    exec(&s.copy, "UPDATE user SET is_admin = 1 WHERE id = 'u1'");
    let abs = s.music.join("Bob").join("Second").join("01 - Three.mp3");
    let m3u = format!("#EXTM3U\n#PLAYLIST:Road Mix\n../Ann/First/01 - One.mp3\n{}\n../Ann/First/09 - Gone.mp3\n", abs.display());
    put(&s.music, "Lists/mix.m3u", m3u.as_bytes());
    put(&s.music, "Lists/smart.nsp", SMART_NSP.as_bytes());
    s
}

/// The titles of a playlist's tracks, in its order.
fn playlist_titles(db: &Path, file: &str) -> String {
    read::<Option<String>>(
        db,
        &format!(
            "SELECT group_concat(title, ',') FROM (SELECT m.title FROM playlist_tracks pt JOIN media_file m ON m.id = pt.media_file_id
             JOIN playlist p ON p.id = pt.playlist_id WHERE p.path LIKE '%{file}' ORDER BY pt.id)"
        ),
    )
    .unwrap_or_default()
}

#[test]
fn phase_4_imports_playlist_files_for_the_first_admin() {
    let s = setup_playlists("pl-import");
    let r = scan(&s);
    assert_eq!((r.playlists.refreshed, r.playlists.written, r.playlists.failed.len(), r.playlists.deferred), (2, 2, 0, false), "{:?}", r.playlists);
    let db = &s.copy;
    assert_eq!(
        read::<String>(
            db,
            "SELECT name || '|' || comment || '|' || owner_id || '|' || sync || '|' || public || '|' || song_count FROM playlist WHERE path LIKE '%mix.m3u'"
        ),
        "Road Mix|Auto-imported from 'mix.m3u'|u1|1|0|2"
    );
    assert_eq!(playlist_titles(db, "mix.m3u"), "One,Three", "the missing entry left out, the absolute one found");
    // Go's refreshCounters reads the sum into a float32
    let sum: f64 = read(db, "SELECT sum(duration) FROM media_file WHERE title IN ('One', 'Three')");
    assert_eq!(read::<f64>(db, "SELECT duration FROM playlist WHERE path LIKE '%mix.m3u'"), f64::from(sum as f32));
    assert_eq!(
        read::<String>(db, "SELECT name || '|' || comment || '|' || public || '|' || song_count FROM playlist WHERE path LIKE '%smart.nsp'"),
        "Smart|from a file|1|0"
    );
    assert_eq!(
        read::<String>(db, "SELECT CAST(rules AS TEXT) FROM playlist WHERE path LIKE '%smart.nsp'"),
        r#"{"all":[{"inTheLast":{"dateAdded":30}},{"is":{"loved":true}}],"sort":"dateAdded","order":"desc","limit":50}"#
    );
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM artwork_queue WHERE item_kind = 'pl' AND item_id IN (SELECT id FROM playlist)"), 2);
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn phase_4_reimports_an_m3u_keeping_what_users_changed_and_skips_an_unchanged_nsp_or_a_playlist_not_synced() {
    let s = setup_playlists("pl-again");
    scan(&s);
    let db = &s.copy;
    let smart_at: String = read(db, "SELECT updated_at FROM playlist WHERE path LIKE '%smart.nsp'");
    let mix_at: String = read(db, "SELECT updated_at FROM playlist WHERE path LIKE '%mix.m3u'");
    exec(db, "UPDATE playlist SET name = 'Mine', comment = 'my words', public = 1 WHERE path LIKE '%mix.m3u'");
    put(&s.music, "Lists/mix.m3u", b"#PLAYLIST:Renamed In File\n../Bob/Second/01 - Three.mp3\n");
    // a full scan touches every folder: the .m3u is read again, the .nsp only when its content changed
    let r = scan(&s);
    assert_eq!((r.playlists.refreshed, r.playlists.written), (2, 1), "{:?}", r.playlists);
    assert_eq!(
        read::<String>(db, "SELECT name || '|' || comment || '|' || public || '|' || song_count FROM playlist WHERE path LIKE '%mix.m3u'"),
        "Mine|my words|1|1",
        "the user's name, comment and visibility kept; the tracks replaced"
    );
    assert_eq!(playlist_titles(db, "mix.m3u"), "Three");
    assert_ne!(read::<String>(db, "SELECT updated_at FROM playlist WHERE path LIKE '%mix.m3u'"), mix_at);
    assert_eq!(read::<String>(db, "SELECT updated_at FROM playlist WHERE path LIKE '%smart.nsp'"), smart_at, "unchanged: skipped");
    // sync turned off: the file is left alone
    exec(db, "UPDATE playlist SET sync = 0 WHERE path LIKE '%mix.m3u'");
    put(&s.music, "Lists/mix.m3u", b"../Ann/First/02 - Two.mp3\n");
    let r = scan(&s);
    assert_eq!((r.playlists.refreshed, r.playlists.written), (2, 0), "{:?}", r.playlists);
    assert_eq!(playlist_titles(db, "mix.m3u"), "Three");
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn without_an_admin_phase_4_waits_and_the_next_scan_takes_every_folder() {
    let s = setup_playlists("pl-no-admin");
    let db = &s.copy;
    exec(db, "UPDATE user SET is_admin = 0");
    let r = scan(&s);
    assert!(r.playlists.deferred);
    assert_eq!(r.playlists.refreshed, 0);
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM playlist"), 0);
    assert_eq!(read::<String>(db, "SELECT value FROM property WHERE id = 'PlaylistsImportPending'"), "1");
    // an admin now: a quick scan that finds no folder changed still imports them all, and clears the flag
    exec(db, "UPDATE user SET is_admin = 1");
    let r = scan_with(&s, false, &[], &ScannerConfig::default());
    assert_eq!(r.folders_scanned, 0);
    assert_eq!((r.playlists.refreshed, r.playlists.deferred), (2, false));
    assert_eq!(read::<i64>(db, "SELECT count(*) FROM property WHERE id = 'PlaylistsImportPending'"), 0);
    fs::remove_dir_all(&s.dir).ok();
}

#[test]
fn with_auto_import_off_phase_4_does_nothing() {
    let s = setup_playlists("pl-off");
    let cfg = ScannerConfig { auto_import_playlists: false, ..ScannerConfig::default() };
    let r = scan_with(&s, true, &[], &cfg);
    assert_eq!((r.playlists.refreshed, r.playlists.deferred), (0, false));
    assert_eq!(read::<i64>(&s.copy, "SELECT count(*) FROM playlist"), 0);
    assert_eq!(read::<i64>(&s.copy, "SELECT count(*) FROM property WHERE id = 'PlaylistsImportPending'"), 0);
    fs::remove_dir_all(&s.dir).ok();
}

/// Each scan draws new playlist ids (Go's are random too): the comparison keys a playlist, its tracks and its artwork
/// by the file's path, so two scans of the same files agree.
#[test]
fn two_imports_of_the_same_playlists_compare_equal_whatever_ids_they_drew() {
    let s = setup_playlists("pl-compare");
    let other = s.dir.join("copies").join("other.db");
    make_copy(&s.source, &other).unwrap();
    exec(&other, "UPDATE user SET is_admin = 1 WHERE id = 'u1'");
    scan(&s);
    let second = Setup { dir: s.dir.clone(), music: s.music.clone(), source: s.source.clone(), copy: other.clone() };
    scan(&second);
    assert_ne!(
        read::<String>(&s.copy, "SELECT id FROM playlist WHERE path LIKE '%mix.m3u'"),
        read::<String>(&other, "SELECT id FROM playlist WHERE path LIKE '%mix.m3u'")
    );
    let r = compare_copies(&s.source, &s.copy, &other, Mode::Pair).unwrap();
    assert_eq!(r.total_differences(), 0, "{:#?}", r.diffs);
    // an entry pointing at another track (new in both copies, so its id alone says nothing) is a difference
    exec(
        &other,
        "UPDATE playlist_tracks SET media_file_id = (SELECT id FROM media_file WHERE title = 'Two')
         WHERE id = 1 AND playlist_id = (SELECT id FROM playlist WHERE path LIKE '%mix.m3u')",
    );
    let r = compare_copies(&s.source, &s.copy, &other, Mode::Pair).unwrap();
    assert!(r.tables.iter().any(|t| t.table == "playlist_tracks" && t.only_left == 1 && t.only_right == 1), "{:#?}", r.tables);
    fs::remove_dir_all(&s.dir).ok();
}

// ---------------------------------------------------------------- untrusted playlist files

/// The setup's library, its user an admin, with `Lists/<name>` holding `bytes`.
fn setup_one_playlist(name: &str, file: &str, bytes: &[u8]) -> Setup {
    let s = setup(name);
    exec(&s.copy, "UPDATE user SET is_admin = 1 WHERE id = 'u1'");
    put(&s.music, &format!("Lists/{file}"), bytes);
    s
}

/// Entries that lead out of the library, or are URLs, add nothing: entries are only looked up in the database.
#[test]
fn playlist_entries_outside_the_library_add_no_tracks() {
    let s = setup("pl-outside");
    exec(&s.copy, "UPDATE user SET is_admin = 1 WHERE id = 'u1'");
    // a real file beside the library, which an entry names in three ways
    put(&s.dir, "outside/x.mp3", &mp3("Outside", "Eve", "Far", "1"));
    let abs = s.dir.join("outside").join("x.mp3");
    let url = format!("file://{}", abs.to_string_lossy().replace('\\', "/"));
    let m3u =
        format!("../../outside/x.mp3\n{}\n{url}\nhttp://example.invalid/x.mp3\nhttps://example.invalid/y.mp3\n../Ann/First/01 - One.mp3\n", abs.display());
    put(&s.music, "Lists/mix.m3u", m3u.as_bytes());
    let r = scan(&s);
    assert_eq!((r.playlists.refreshed, r.playlists.failed.len()), (1, 0), "{:?}", r.playlists);
    assert_eq!(playlist_titles(&s.copy, "mix.m3u"), "One");
    assert_eq!(read::<i64>(&s.copy, "SELECT count(*) FROM media_file WHERE title = 'Outside'"), 0);
    fs::remove_dir_all(&s.dir).ok();
}

/// A file past the limit is read up to its last whole line in it, and the report says so.
#[test]
fn an_m3u_past_the_limit_is_read_up_to_it_and_listed() {
    let mut m3u = b"../Ann/First/01 - One.mp3\n".to_vec();
    let filler = format!("#{}\n", "x".repeat(1023));
    while m3u.len() < 17 * 1024 * 1024 {
        m3u.extend_from_slice(filler.as_bytes());
    }
    m3u.extend_from_slice(b"../Ann/First/02 - Two.mp3\n");
    let s = setup_one_playlist("pl-big", "big.m3u", &m3u);
    let r = scan(&s);
    assert_eq!(r.playlists.refreshed, 1);
    assert_eq!(playlist_titles(&s.copy, "big.m3u"), "One", "the entry past the limit is not read");
    assert!(r.differs_from_go.iter().any(|d| d.contains("big.m3u") && d.contains("larger than 16 MiB")), "{:?}", r.differs_from_go);
    fs::remove_dir_all(&s.dir).ok();
}

/// A link to a device, or a FIFO, named like a playlist: not opened (a scan never blocks on one or reads one without
/// end), listed; nor a link out of the library; a link to a huge file in it is read up to the limit.
#[cfg(unix)]
#[test]
fn a_playlist_that_is_a_device_a_fifo_or_a_huge_file_does_not_hold_the_scan() {
    let s = setup_one_playlist("pl-special", "ok.m3u", b"../Ann/First/01 - One.mp3\n");
    let lists = s.music.join("Lists");
    std::os::unix::fs::symlink("/dev/zero", lists.join("zero.m3u")).unwrap();
    let fifo = std::ffi::CString::new(lists.join("fifo.nsp").to_string_lossy().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o644) }, 0);
    fs::create_dir_all(s.music.join("Data")).unwrap();
    fs::File::create(s.music.join("Data/huge.bin")).unwrap().set_len(1 << 30).unwrap();
    std::os::unix::fs::symlink("../Data/huge.bin", lists.join("huge.m3u")).unwrap();
    put(&s.dir, "outside/out.m3u", b"../Ann/First/01 - One.mp3\n");
    std::os::unix::fs::symlink(s.dir.join("outside/out.m3u"), lists.join("out.m3u")).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let s2 = Setup { dir: s.dir.clone(), music: s.music.clone(), source: s.source.clone(), copy: s.copy.clone() };
    std::thread::spawn(move || tx.send(scan(&s2)).unwrap());
    let r = rx.recv_timeout(std::time::Duration::from_secs(120)).expect("the scan finished");
    let failed: Vec<&str> = r.playlists.failed.iter().map(|(p, _)| p.rsplit('/').next().unwrap()).collect();
    assert!(failed.contains(&"zero.m3u") && failed.contains(&"fifo.nsp") && failed.contains(&"out.m3u"), "{:?}", r.playlists);
    assert!(r.differs_from_go.iter().any(|d| d.contains("out.m3u") && d.contains("out of the music folder")), "{:?}", r.differs_from_go);
    assert!(r.differs_from_go.iter().any(|d| d.contains("zero.m3u") && d.contains("not a regular file")), "{:?}", r.differs_from_go);
    assert!(r.differs_from_go.iter().any(|d| d.contains("huge.m3u") && d.contains("larger than")), "{:?}", r.differs_from_go);
    // the ordinary one and the huge one (zeros: one line of 64 KiB and more, so no entry) are imported
    assert_eq!(playlist_titles(&s.copy, "ok.m3u"), "One");
    assert_eq!(read::<i64>(&s.copy, "SELECT song_count FROM playlist WHERE path LIKE '%huge.m3u'"), 0);
    fs::remove_dir_all(&s.dir).ok();
}

/// With the library scanned from elsewhere (`--allow-other-music`), the playlist files are read under the music folder
/// scanned, never under the library's path in the database, which is still the stored path.
#[test]
fn playlists_are_read_under_the_music_folder_scanned() {
    let s = setup_one_playlist("pl-other", "mix.m3u", b"../Ann/First/02 - Two.mp3\n");
    // the library's path in the database: another folder, with another mix.m3u
    let elsewhere = s.dir.join("elsewhere");
    put(&elsewhere, "Lists/mix.m3u", b"../Ann/First/01 - One.mp3\n");
    exec(&s.copy, &format!("UPDATE library SET path = '{}'", elsewhere.to_string_lossy().replace('\'', "''")));
    let r = scan(&s);
    assert_eq!((r.playlists.refreshed, r.playlists.failed.len()), (1, 0), "{:?}", r.playlists);
    assert_eq!(playlist_titles(&s.copy, "mix.m3u"), "Two", "read under the music folder scanned");
    let stored: String = read(&s.copy, "SELECT path FROM playlist WHERE path LIKE '%mix.m3u'");
    assert!(Path::new(&stored).starts_with(&elsewhere), "stored as Go has it: {stored}");
    fs::remove_dir_all(&s.dir).ok();
}
