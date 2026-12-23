//! Step 7e: the Rust scanner as scan control (`scanner::control::RustScanController`, `scanner::live`;
//! `docs/scanner.md` §4.12) on a database with the frozen Go's whole schema (`src/schema/baseline.sql`) in its data
//! folder, as the server runs it: one scan at a time, its status as Go's scan control gives it, `ANALYZE` marked by
//! the controller's rules, the refusals, the purged artists' images deleted, the folder watcher's scans, and what Go's
//! start-up would scan for.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use sonus_server::db::Db;
use sonus_server::scan::{ScanController, ScanError, ScanKind, ScanRequest, ScanTarget};
use sonus_server::scanner::config::ScannerConfig;
use sonus_server::scanner::control::RustScanController;
use sonus_server::scanner::live::{self, Live, StartupScan};

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sonus-7e-{name}-{}", sonus_server::id::random_hex(6).unwrap()));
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

fn put(root: &Path, rel: &str, bytes: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, bytes).unwrap();
}

/// A data folder with Navidrome's database before its first scan (one library, an admin), and the library's music.
struct Fixture {
    dir: PathBuf,
    data: PathBuf,
    db: PathBuf,
    music: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.dir).ok();
    }
}

fn fixture(name: &str) -> Fixture {
    let dir = tmp(name);
    let music = dir.join("music");
    put(&music, "Ann/First/01 - One.mp3", &mp3("One", "Ann", "First", "1"));
    put(&music, "Ann/First/02 - Two.mp3", &mp3("Two", "Ann", "First", "2"));
    put(&music, "Bob/Second/01 - Three.mp3", &mp3("Three", "Bob", "Second", "1"));
    let data = dir.join("data");
    fs::create_dir_all(&data).unwrap();
    let db = data.join("navidrome.db");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
    conn.execute_batch(sonus_server::schema::BASELINE_SQL).unwrap();
    conn.execute("INSERT INTO goose_db_version (version_id, is_applied) VALUES (0, 1), (?1, 1)", [sonus_server::db::SCHEMA_VERSION]).unwrap();
    conn.execute(
        "INSERT INTO library (id, name, path, remote_path, last_scan_at, updated_at, created_at) VALUES (1, 'Music Library', ?1, '', '0000-00-00 00:00:00', '2026-01-01 00:00:00+00:00', '2026-01-01 00:00:00+00:00')",
        [music.to_string_lossy()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO user (id, user_name, name, is_admin, created_at, updated_at) VALUES ('u1', 'admin', 'Admin', 1, '2026-01-01 00:00:00+00:00', '2026-01-01 00:00:00+00:00')",
        [],
    )
    .unwrap();
    conn.close().unwrap();
    Fixture { dir, data, db, music }
}

impl Fixture {
    fn controller(&self, cfg: ScannerConfig) -> RustScanController {
        RustScanController::new(Live::new(self.db.clone(), self.data.clone(), cfg), Db::open(&self.db).unwrap())
    }

    fn read<T: rusqlite::types::FromSql>(&self, sql: &str) -> T {
        let conn = Connection::open(&self.db).unwrap();
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn exec(&self, sql: &str) {
        Connection::open(&self.db).unwrap().execute_batch(sql).unwrap();
    }
}

fn quick() -> ScanRequest {
    ScanRequest { kind: ScanKind::Quick, targets: Vec::new(), requested_by: Some("admin".into()) }
}

async fn idle(c: &RustScanController) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while c.scanning() {
        assert!(Instant::now() < deadline, "the scan ended");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scan_runs_and_its_status_reads_as_gos_scan_control() {
    let f = fixture("status");
    let c = f.controller(ScannerConfig::default());
    let started = c.start(quick()).await.unwrap();
    assert!(started.scanning);
    assert_eq!(started.scan_type, Some(ScanKind::Quick));
    idle(&c).await;
    let s = c.status().await.unwrap();
    assert!(!s.scanning);
    assert_eq!((s.count, s.scan_type, s.selective, s.error.as_deref()), (3, Some(ScanKind::Quick), false, None));
    assert_eq!(s.folder_count, f.read::<i64>("SELECT total_folders FROM library") as u64);
    assert!(s.last_scan.as_deref().is_some_and(|t| t.contains('T')), "Go's JSON time: {s:?}");
    // a library never scanned: ANALYZE marked pending (Go's scan control)
    assert_eq!(f.read::<String>("SELECT value FROM property WHERE id = 'DBAnalyzePending'"), "1");
    assert_eq!(f.read::<i64>("SELECT rust_wrote_hashes FROM sonus_scan_state"), 1, "the hashes are a Rust scan's from now on");

    // a quick scan that changed something marks nothing (Go's command would)
    f.exec("UPDATE property SET value = '0' WHERE id = 'DBAnalyzePending'");
    put(&f.music, "Bob/Second/02 - Four.mp3", &mp3("Four", "Bob", "Second", "2"));
    c.start(quick()).await.unwrap();
    idle(&c).await;
    assert_eq!(f.read::<i64>("SELECT count(*) FROM media_file WHERE title = 'Four'"), 1);
    assert_eq!(f.read::<String>("SELECT value FROM property WHERE id = 'DBAnalyzePending'"), "0");
    // a full one marks it, and says so
    c.start(ScanRequest { kind: ScanKind::Full, ..quick() }).await.unwrap();
    idle(&c).await;
    assert_eq!(f.read::<String>("SELECT value FROM property WHERE id = 'DBAnalyzePending'"), "1");
    let s = c.status().await.unwrap();
    assert_eq!((s.count, s.scan_type), (4, Some(ScanKind::Full)));

    // to scan control the root is a selective scan of ".", as Go's ScanFolders makes it (the special case that makes
    // the one library's root a whole scan is Subsonic startScan's alone); an absolute folder inside the library is
    // made relative to it (libraryRelativePath)
    c.start(ScanRequest { targets: vec![ScanTarget { library_id: 1, folder_path: String::new() }], ..quick() }).await.unwrap();
    idle(&c).await;
    assert_eq!(f.read::<String>("SELECT value FROM property WHERE id = 'LastScanType'"), "quick-selective");
    let absolute = f.read::<String>("SELECT path FROM library WHERE id = 1") + std::path::MAIN_SEPARATOR_STR + "Ann";
    c.start(ScanRequest { targets: vec![ScanTarget { library_id: 1, folder_path: absolute }], ..quick() }).await.unwrap();
    idle(&c).await;
    assert_eq!(f.read::<String>("SELECT value FROM property WHERE id = 'LastScanType'"), "quick-selective");
    assert_eq!(f.read::<String>("SELECT coalesce(value, '') FROM property WHERE id = 'LastScanError'"), "");
    c.start(ScanRequest { targets: vec![ScanTarget { library_id: 1, folder_path: "Ann".into() }], ..quick() }).await.unwrap();
    idle(&c).await;
    assert!(c.status().await.unwrap().selective);

    // idle, the elapsed time is Go's `getScanInfo`: the library's last scan time less the last scan's start, a signed
    // time.Duration in nanoseconds (what getScanStatus answers), digits below the millisecond kept
    for (start, last, expected, why) in [
        ("2026-12-01T10:00:00+01:00", "2026-12-01 09:00:01.234567891+00:00", (1_234_567_891, 1_234), "below the millisecond"),
        ("2026-12-01T10:00:05+01:00", "2026-12-01 09:00:01.5+00:00", (-3_500_000_000, 0), "a start after it: negative"),
        ("2026-12-01T10:00:00+01:00", "0001-01-01 00:00:00+00:00", (0, 0), "never scanned: none"),
        ("2026-12-01T10:00:00+01:00", "0000-00-00 00:00:00", (0, 0), "never scanned: none"),
        ("", "2026-12-01 09:00:01+00:00", (0, 0), "no start: none"),
    ] {
        f.exec(&format!("UPDATE property SET value = '{start}' WHERE id = 'LastScanStartTime'; UPDATE library SET last_scan_at = '{last}'"));
        let s = c.status().await.unwrap();
        assert_eq!((s.elapsed_nanos(), s.elapsed_ms), expected, "{why}: {start} to {last}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn scan_control_refuses_a_second_scan_and_targets_it_cannot_scan_as_given() {
    let f = fixture("refusals");
    let c = f.controller(ScannerConfig::default());
    // another writer holds the database: the scan starts and waits for it
    let blocker = Connection::open(&f.db).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    c.start(quick()).await.unwrap();
    assert_eq!(c.start(quick()).await.unwrap_err(), ScanError::AlreadyRunning);
    blocker.execute_batch("COMMIT").unwrap();
    idle(&c).await;

    let target = |library_id: i64, folder: &str| ScanRequest { targets: vec![ScanTarget { library_id, folder_path: folder.into() }], ..quick() };
    assert_eq!(c.start(target(2, "Ann")).await.unwrap_err(), ScanError::UnknownLibrary(2));
    for unclean in ["Ann/../Bob", "/Ann", "Ann//First", "Ann/"] {
        assert!(matches!(c.start(target(1, unclean)).await, Err(ScanError::InvalidTarget(_))), "{unclean}");
    }
    // a target Go's LIKE stretches past (`_` matches any character): refused before anything is marked missing
    f.exec("INSERT INTO folder (id, library_id, path, name, missing, parent_id) VALUES ('fx', 1, 'AnnXBee/Sub', 'CD1', 0, '')");
    let refused = c.start(target(1, "Ann_Bee")).await.unwrap_err();
    assert!(matches!(&refused, ScanError::InvalidTarget(why) if why.contains("AnnXBee/Sub/CD1")), "{refused:?}");
    assert!(!c.scanning());
    assert_eq!(f.read::<i64>("SELECT missing FROM folder WHERE id = 'fx'"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_scan_starts_while_navidrome_is_starting() {
    let f = fixture("hold");
    let c = f.controller(ScannerConfig::default());
    c.hold(std::time::Duration::from_millis(500));
    assert!(matches!(c.start(quick()).await, Err(ScanError::Unavailable(_))));
    assert!(!c.scanning());
    std::thread::sleep(std::time::Duration::from_millis(600));
    c.start(quick()).await.unwrap();
    idle(&c).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scan_that_resumes_a_full_one_says_so_and_an_error_before_it_begins_is_recorded() {
    let f = fixture("resume");
    let c = f.controller(ScannerConfig::default());
    c.start(quick()).await.unwrap();
    idle(&c).await;
    // an interrupted full scan: a quick one resumes it as full, and its status says so from the start (Go's
    // LastScanType); another writer holds the database meanwhile, so the scan is seen running
    f.exec("UPDATE library SET full_scan_in_progress = 1");
    let blocker = Connection::open(&f.db).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = c.start(quick()).await.unwrap();
    assert_eq!((started.scanning, started.scan_type), (true, Some(ScanKind::Full)));
    blocker.execute_batch("COMMIT").unwrap();
    idle(&c).await;
    assert_eq!(c.status().await.unwrap().scan_type, Some(ScanKind::Full));
    // a scan that fails before its own steps (the library's folder gone): Go's status shows the error
    fs::rename(&f.music, f.dir.join("moved")).unwrap();
    c.start(quick()).await.unwrap();
    idle(&c).await;
    let s = c.status().await.unwrap();
    assert!(s.error.as_deref().is_some_and(|e| e.contains("the library's folder")), "{s:?}");
    fs::rename(f.dir.join("moved"), &f.music).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_garbage_collector_deletes_the_images_of_the_artists_it_purges() {
    let f = fixture("images");
    let images = f.data.join("artwork").join("artist");
    fs::create_dir_all(&images).unwrap();
    fs::write(images.join("ghost.jpg"), b"jpeg").unwrap();
    fs::write(images.join("kept.jpg"), b"jpeg").unwrap();
    // an artist on no album (purged), with an uploaded image
    f.exec("INSERT INTO artist (id, name, uploaded_image) VALUES ('ar-ghost', 'Ghost', 'ghost.jpg')");
    let c = f.controller(ScannerConfig::default());
    c.start(ScanRequest { kind: ScanKind::Full, ..quick() }).await.unwrap();
    idle(&c).await;
    assert_eq!(f.read::<i64>("SELECT count(*) FROM artist WHERE id = 'ar-ghost'"), 0);
    assert!(!images.join("ghost.jpg").exists(), "the purged artist's image is deleted on the live database");
    assert!(images.join("kept.jpg").exists());
}

#[test]
fn what_gos_start_up_would_scan_for_is_known_first() {
    let f = fixture("startup");
    let cfg = ScannerConfig::default();
    let check = || live::startup_scan(&live::open_live(&f.db).unwrap(), &cfg).unwrap();
    // a database never scanned has no PIDs stored: Go's pidHashChanged says changed
    assert_eq!(check(), Some(StartupScan::PidChanged));
    f.exec(&format!("INSERT INTO property (id, value) VALUES ('PIDTrack', '{}'), ('PIDAlbum', '{}')", cfg.pid_track.to_uppercase(), cfg.pid_album));
    // the column's default ('0000-00-00 00:00:00') is not Go's zero time: a library never scanned is resumed too
    assert_eq!(check(), Some(StartupScan::Interrupted));
    f.exec(&format!("UPDATE library SET last_scan_started_at = '{}'", sonus_server::gotime::ZERO));
    assert_eq!(check(), None, "the PIDs compared without case, as strings.EqualFold; no scan begun and not ended");
    f.exec("INSERT INTO property (id, value) VALUES ('FullScanAfterMigration', '1')");
    assert_eq!(check(), Some(StartupScan::AfterMigration));
    assert!(check().unwrap().full());
    live::clear_after_migration(&live::open_live(&f.db).unwrap()).unwrap();
    assert_eq!(check(), None);
    f.exec("UPDATE library SET last_scan_started_at = '2026-12-01 10:00:00+01:00'");
    assert_eq!(check(), Some(StartupScan::Interrupted));
    assert!(!check().unwrap().full(), "an interrupted scan is resumed, as Go resumes it");
}

#[test]
fn a_database_not_at_this_servers_schema_is_refused() {
    let f = fixture("schema");
    f.exec("INSERT INTO goose_db_version (version_id, is_applied) VALUES (20990101000000, 1)");
    let err = live::open_live(&f.db).unwrap_err();
    assert!(err.contains("schema version"), "{err}");
    let err = Live::new(f.db.clone(), f.data.clone(), ScannerConfig::default()).open().unwrap_err();
    assert!(err.contains("schema version"), "{err}");
}

#[test]
fn a_playback_library_inside_the_music_is_not_scanned() {
    let f = fixture("renditions-inside");
    let live = |folder: PathBuf| Live::new(f.db.clone(), f.data.clone(), ScannerConfig::default()).with_renditions(folder);
    // the default place, and one that is not there (yet): nothing to scan
    put(&f.data, "sonus-renditions/aB/aB1_0123456789abcdef_high.ogg", b"x");
    assert!(live(f.data.join("sonus-renditions")).open().is_ok());
    assert!(live(f.music.join("copies")).open().is_ok());
    put(&f.music, "copies/aB/aB1_0123456789abcdef_high.ogg", b"x");
    let err = live(f.music.join("copies")).open().unwrap_err();
    assert!(err.contains("is inside the library's folder") && err.contains("SONUS_RENDITIONS_DIR"), "{err}");
    // the music folder itself
    assert!(live(f.music.clone()).open().is_err());
    // a hidden folder is not scanned, unless the settings say so
    put(&f.music, ".sonus/copies/aB/aB1_0123456789abcdef_high.ogg", b"x");
    let hidden = f.music.join(".sonus").join("copies");
    assert!(live(hidden.clone()).open().is_ok());
    let cfg = ScannerConfig { ignore_dot_folders: false, ..ScannerConfig::default() };
    assert!(Live::new(f.db.clone(), f.data.clone(), cfg).with_renditions(hidden).open().is_err());
}

#[test]
fn dff_tracks_need_a_navidrome_that_reads_dff() {
    let f = fixture("dff");
    f.exec("INSERT INTO media_file (id, path, library_id, suffix) VALUES ('m-dff', 'x.dff', 1, 'dff')");
    let live = Live::new(f.db.clone(), f.data.clone(), ScannerConfig::default());
    assert!(live.open().unwrap_err().contains("does not read .dff"));
    put(&f.data, "resources/mime_types.yaml", b"types:\n  .dff: audio/x-dff\n");
    assert!(live.open().unwrap().1.go_reads_dff);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_folder_watcher_scans_what_changes() {
    let f = fixture("watcher");
    let cfg = ScannerConfig { watcher_wait_ns: Duration::from_millis(500).as_nanos() as i64, ..ScannerConfig::default() };
    let c = f.controller(cfg);
    c.start(quick()).await.unwrap();
    idle(&c).await;
    c.start_watcher().unwrap();
    // the watch is set up in its own thread: changes keep coming until one is scanned
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut n = 0;
    while f.read::<i64>("SELECT count(*) FROM media_file WHERE title LIKE 'New %'") == 0 {
        assert!(Instant::now() < deadline, "a change was scanned");
        n += 1;
        put(&f.music, &format!("Cee/Third/0{n} - New.mp3"), &mp3(&format!("New {n}"), "Cee", "Third", &n.to_string()));
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }
    c.stop_watcher();
    idle(&c).await;
    let scan_type: String = f.read("SELECT value FROM property WHERE id = 'LastScanType'");
    assert_eq!(scan_type, "quick-selective", "the watcher scans the folders that changed");
}

/// Without Navidrome (`Live::alone`) no scan takes the library for gone because its disk is.
#[tokio::test(flavor = "multi_thread")]
async fn without_navidrome_no_scan_begins_while_the_music_is_away() {
    let f = fixture("brake");
    let away = f.dir.join("disk");
    let alone = |cfg: ScannerConfig| RustScanController::new(Live::new(f.db.clone(), f.data.clone(), cfg).alone(), Db::open(&f.db).unwrap());
    let c = alone(ScannerConfig::default());
    let mut events = c.subscribe();
    c.start(quick()).await.unwrap();
    idle(&c).await;
    let error = || f.read::<String>("SELECT value FROM property WHERE id = 'LastScanError'");
    let missing = || f.read::<i64>("SELECT count(*) FROM media_file WHERE missing");
    assert_eq!((error().as_str(), missing()), ("", 0));

    let refused = |result: Result<_, ScanError>| match result {
        Err(ScanError::Refused(why)) => why,
        other => panic!("{other:?}"),
    };
    // unmounted: its place is there and empty; and gone altogether
    fs::rename(&f.music, &away).unwrap();
    for there in [true, false] {
        if there {
            fs::create_dir(&f.music).unwrap();
        } else {
            fs::remove_dir(&f.music).unwrap();
        }
        let target = ScanRequest { targets: vec![ScanTarget { library_id: 1, folder_path: "Ann".into() }], ..quick() };
        for request in [quick(), ScanRequest { kind: ScanKind::Full, ..quick() }, target] {
            let why = refused(c.start(request).await);
            assert!(why.contains("the library has songs") && why.contains("put any file or folder into it"), "{why}");
            // what the admin page shows
            assert_eq!(c.status().await.unwrap().error.as_deref(), Some(why.as_str()));
        }
        assert_eq!(missing(), 0);
    }
    let mut said = 0;
    while let Ok(event) = events.try_recv() {
        said += u32::from(matches!(event, sonus_server::scan::ScanEvent::Status(status) if status.error.is_some()));
    }
    assert_eq!(said, 2, "each reason once");
    // songs marked missing before (a server with Navidrome does so) are the library's all the same
    f.exec("UPDATE media_file SET missing = 1");
    refused(c.start(quick()).await);
    f.exec("UPDATE media_file SET missing = 0");

    // it is back: the reason is gone, before any scan
    fs::rename(&away, &f.music).unwrap();
    assert_eq!(c.refusal(), Ok(None));
    assert_eq!((error().as_str(), c.status().await.unwrap().error), ("", None));
    c.start(quick()).await.unwrap();
    idle(&c).await;
    assert_eq!(missing(), 0);

    // where missing songs are deleted, a stray file does not make it the music's folder
    fs::rename(&f.music, &away).unwrap();
    put(&f.music, "lost+found/x", b"x");
    for purge in ["always", "full"] {
        let c = alone(ScannerConfig { purge_missing: purge.into(), ..ScannerConfig::default() });
        let why = refused(c.start(quick()).await);
        assert!(why.contains(&format!("Scanner.PurgeMissing={purge}")) && why.contains("to never"), "{why}");
    }
    assert_eq!(f.read::<i64>("SELECT count(*) FROM media_file"), 3);
    // one song is enough to know it by
    put(&f.music, "Ann/First/01 - One.mp3", &mp3("One", "Ann", "First", "1"));
    assert_eq!(alone(ScannerConfig { purge_missing: "full".into(), ..ScannerConfig::default() }).refusal(), Ok(None));
    fs::remove_dir_all(f.music.join("Ann")).unwrap();
    // and where they are kept, any file is the owner's word that the folder is meant to be so
    c.start(quick()).await.unwrap();
    idle(&c).await;
    assert_eq!(missing(), 3);

    // with Navidrome beside it nothing changes
    fs::remove_dir_all(&f.music).unwrap();
    fs::create_dir(&f.music).unwrap();
    assert_eq!(f.controller(ScannerConfig::default()).refusal(), Ok(None));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_navidrome_another_time_zone_is_said_in_words_of_its_own() {
    let f = fixture("zone");
    // an hour away from this computer's
    let here = chrono::Local::now().fixed_offset();
    let there = chrono::FixedOffset::east_opt(if here.offset().local_minus_utc() > 0 { -3600 } else { 3600 } + here.offset().local_minus_utc()).unwrap();
    let last = here.with_timezone(&there).format("%Y-%m-%d %H:%M:%S%:z");
    f.exec(&format!("UPDATE library SET last_scan_at = '{last}'"));
    let live = Live::new(f.db.clone(), f.data.clone(), ScannerConfig::default());
    assert!(live.open().unwrap_err().contains("Go wrote"), "with Navidrome as ever");
    let c = RustScanController::new(live.alone(), Db::open(&f.db).unwrap());
    let refusal = c.refusal().unwrap().unwrap();
    assert!(refusal.for_good && refusal.why.contains("set TZ back") && !refusal.why.contains("Go "), "{}", refusal.why);
    assert_eq!(c.start(quick()).await.unwrap_err(), ScanError::Refused(refusal.why));
}
