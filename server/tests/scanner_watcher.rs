//! Step 7d: the folder watcher (`scanner::watcher`, decision 3; `docs/scanner.md` §4.11): what each change asks for,
//! as Go's `scanner/watcher.go` decides it, and the watch itself on this machine's file system events (inotify on
//! Linux, ReadDirectoryChangesW on Windows), batched and scanned through `sonus-server watch`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use sonus_server::scanner::config::ScannerConfig;
use sonus_server::scanner::copydb::make_copy;
use sonus_server::scanner::walk::NdignoreCache;
use sonus_server::scanner::watcher::{Decision, Handler, Seen, WatchOptions, decide, watch};

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sonus-7d-{name}-{}", sonus_server::id::random_hex(6).unwrap()));
    fs::create_dir_all(&dir).unwrap();
    // the path the events name (on Windows, the canonical form a watch of it reports)
    fs::canonicalize(&dir).unwrap()
}

fn put(root: &Path, rel: &str, bytes: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, bytes).unwrap();
}

fn scan(folder: &str) -> Decision {
    Decision::Scan(folder.to_string())
}

#[test]
fn each_change_asks_for_the_folder_go_would_scan() {
    let root = tmp("decide");
    put(&root, "A/Album/01.mp3", b"x");
    put(&root, ".ndignore", b"Skip\nOld\nKeep\n!Keep/one.mp3\n");
    fs::create_dir_all(root.join("Skip")).unwrap();
    fs::create_dir_all(root.join("Keep")).unwrap();
    fs::create_dir_all(root.join("A/.hidden")).unwrap();
    let cfg = ScannerConfig::default();
    let d = |rel: &str| decide(&root, &root.join(rel), &cfg, &mut NdignoreCache::default());
    // a file: its folder; a folder: itself; the library: its root ("")
    assert_eq!(d("A/Album/01.mp3"), scan("A/Album"));
    assert_eq!(d("A/Album"), scan("A/Album"));
    assert_eq!(decide(&root, &root, &cfg, &mut NdignoreCache::default()), scan(""));
    // gone: the nearest folder above that is still there
    assert_eq!(d("A/Album/02.mp3"), scan("A/Album"));
    assert_eq!(d("A/Deleted/Disc 1/x.mp3"), scan("A"));
    assert_eq!(d("Deleted"), scan(""));
    // ignored names, and what is inside ignored folders
    for rel in ["A/Album/.x.mp3", "A/Album/.DS_Store", "A/.hidden", "A/.hidden/01.mp3", "A/@eaDir/x.jpg", "#snapshot/A/x.mp3"] {
        assert!(matches!(d(rel), Decision::Ignore(_)), "{rel}: {:?}", d(rel));
    }
    // .ndignore: the path itself, a deleted folder it names (before the path is resolved to the parent), and a path it
    // lets through in a folder it ignores (the folder is then ignored)
    assert_eq!(d("Skip/x.mp3"), Decision::Ignore("a .ndignore"));
    assert_eq!(d("Old/x.mp3"), Decision::Ignore("a .ndignore"));
    assert_eq!(d("Keep/one.mp3"), Decision::Ignore("a .ndignore (of its folder)"));
    // Scanner.IgnoreDotFolders off: a hidden folder counts, a hidden file still does not
    let shown = ScannerConfig { ignore_dot_folders: false, ..ScannerConfig::default() };
    assert_eq!(decide(&root, &root.join("A/.hidden/01.mp3"), &shown, &mut NdignoreCache::default()), scan("A/.hidden"));
    assert!(matches!(decide(&root, &root.join("A/Album/.x.mp3"), &shown, &mut NdignoreCache::default()), Decision::Ignore(_)));
    // not in the library
    assert_eq!(decide(&root, &std::env::temp_dir().join("elsewhere.mp3"), &cfg, &mut NdignoreCache::default()), Decision::Ignore("outside the library"));
    fs::remove_dir_all(&root).ok();
}

type Log<T> = Arc<Mutex<Vec<(Instant, T)>>>;

/// Records what the watcher hands on.
struct Recorder {
    started: mpsc::Sender<()>,
    seen: Log<Seen>,
    batches: Log<Vec<String>>,
    /// Report a running scan this many times first.
    busy: u32,
    deferred: u32,
}

impl Handler for Recorder {
    fn started(&mut self) {
        self.started.send(()).unwrap();
    }
    fn seen(&mut self, seen: &Seen) {
        self.seen.lock().unwrap().push((Instant::now(), seen.clone()));
    }
    fn scanning(&mut self) -> bool {
        if self.busy > 0 {
            self.busy -= 1;
            return true;
        }
        false
    }
    fn scan(&mut self, folders: Vec<String>) -> Result<(), Vec<String>> {
        self.batches.lock().unwrap().push((Instant::now(), folders));
        Ok(())
    }
    fn deferred(&mut self, _retry_in: Duration) {
        self.deferred += 1;
    }
}

/// The real watch: reads start nothing; changes are gathered and handed on once the wait passed without one, three
/// times the wait later when a scan is running then; a folder made during the watch is watched too.
#[test]
fn the_watch_batches_changed_folders_and_ignores_reads() {
    let root = tmp("watch");
    put(&root, "A/Album/01.mp3", b"x");
    // generous for a slow machine: the pauses below stay well within the wait, so the changes make one batch
    let wait = Duration::from_secs(1);
    let cfg = ScannerConfig { watcher_wait_ns: wait.as_nanos() as i64, ..ScannerConfig::default() };
    let (started_tx, started) = mpsc::channel();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let batches = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let (root, seen, batches, stop) = (root.clone(), seen.clone(), batches.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut rec = Recorder { started: started_tx, seen, batches, busy: 1, deferred: 0 };
            let until = Some(Instant::now() + Duration::from_secs(60));
            let report = watch(&WatchOptions { root: &root, cfg: &cfg, stop: &stop, until }, &mut rec).unwrap();
            (report, rec.deferred)
        })
    };
    started.recv_timeout(Duration::from_secs(20)).expect("the watch started");
    // reads: no change
    for _ in 0..5 {
        fs::read(root.join("A/Album/01.mp3")).unwrap();
    }
    std::thread::sleep(wait * 3);
    let changed_at = Instant::now();
    assert!(seen.lock().unwrap().is_empty(), "reads are no changes: {:?}", seen.lock().unwrap());
    put(&root, "A/Album/02.mp3", b"y");
    put(&root, "A/Album/.hidden.mp3", b"h");
    // a new folder, a folder in it once it is watched, a file in that one once it is watched (inotify adds a watch for
    // a new folder when it hears of it: what is made in it before is not heard, but the scan of its folder finds it)
    fs::create_dir(root.join("B")).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    fs::create_dir(root.join("B/New")).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    put(&root, "B/New/01.flac", b"f");
    // the first batch is put off (a scan is running), the next one goes
    let deadline = Instant::now() + Duration::from_secs(30);
    while batches.lock().unwrap().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let (report, deferred) = thread.join().unwrap();
    let batches = batches.lock().unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(batches.len(), 1, "{batches:?}");
    let (at, folders) = &batches[0];
    assert!(folders.contains(&"A/Album".to_string()) && folders.contains(&"B".to_string()), "{folders:?}");
    let last_change = seen.iter().map(|(t, _)| *t).max().unwrap();
    assert!(*at >= last_change + wait, "the batch waits for a quiet wait");
    assert!(seen.iter().all(|(t, _)| *t >= changed_at));
    assert!(seen.iter().any(|(_, s)| s.path.ends_with(".hidden.mp3") && matches!(s.decision, Decision::Ignore(_))));
    assert!(seen.iter().any(|(_, s)| s.path.ends_with("01.flac") && s.decision == scan("B/New")), "the new folder is watched: {seen:?}");
    assert_eq!((report.batches, report.deferred, deferred, report.rescans), (1, 1, 1, 0));
    fs::remove_dir_all(&root).ok();
}

#[test]
fn a_wait_of_zero_turns_the_watcher_off() {
    let root = tmp("off");
    let cfg = ScannerConfig { watcher_wait_ns: 0, ..ScannerConfig::default() };
    let stop = AtomicBool::new(false);
    let (tx, _rx) = mpsc::channel();
    let mut rec = Recorder { started: tx, seen: Arc::default(), batches: Arc::default(), busy: 0, deferred: 0 };
    let err = watch(&WatchOptions { root: &root, cfg: &cfg, stop: &stop, until: None }, &mut rec).unwrap_err();
    assert!(err.contains("off"), "{err}");
    fs::remove_dir_all(&root).ok();
}

/// An MP3: an ID3v2.4 tag and twenty silent MPEG-1 Layer III frames.
fn mp3(title: &str) -> Vec<u8> {
    let body = [&[3u8][..], title.as_bytes()].concat();
    let size = body.len() as u32;
    let mut frame = b"TIT2".to_vec();
    frame.extend_from_slice(&[((size >> 21) & 0x7f) as u8, ((size >> 14) & 0x7f) as u8, ((size >> 7) & 0x7f) as u8, (size & 0x7f) as u8, 0, 0]);
    frame.extend_from_slice(&body);
    let n = frame.len() as u32;
    let mut out = b"ID3\x04\x00\x00".to_vec();
    out.extend_from_slice(&[((n >> 21) & 0x7f) as u8, ((n >> 14) & 0x7f) as u8, ((n >> 7) & 0x7f) as u8, (n & 0x7f) as u8]);
    out.extend_from_slice(&frame);
    for _ in 0..20 {
        let mut f = vec![0u8; 417];
        f[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        out.extend_from_slice(&f);
    }
    out
}

/// `sonus-server watch --db`: a change while it watches is scanned into the copy, behind `scan`'s checks.
#[test]
fn the_watch_command_scans_each_batch_into_the_copy() {
    let dir = tmp("cmd");
    let music = dir.join("music");
    put(&music, "Ann/First/01 - One.mp3", &mp3("One"));
    fs::create_dir_all(dir.join("src")).unwrap();
    let source = dir.join("src").join("go.db");
    let conn = Connection::open(&source).unwrap();
    conn.execute_batch(include_str!("scanner_write_schema.sql")).unwrap();
    conn.execute("INSERT INTO goose_db_version (version_id, is_applied) VALUES (0, 1), (?1, 1)", [sonus_server::db::SCHEMA_VERSION]).unwrap();
    conn.execute(
        "INSERT INTO library (id, name, path, remote_path, last_scan_at, updated_at, created_at) VALUES (1, 'Music Library', ?1, '', '0000-00-00 00:00:00', '2026-01-01 00:00:00+00:00', '2026-01-01 00:00:00+00:00')",
        [music.to_string_lossy()],
    )
    .unwrap();
    conn.close().unwrap();
    let copy = dir.join("watch.db");
    make_copy(&source, &copy).unwrap();
    let scanned = sonus_server::scanner::cli::run(
        &"scan".into(),
        ["--db", &copy.to_string_lossy(), "--music", &music.to_string_lossy(), "--full"].iter().map(Into::into).collect(),
        &|_| None,
    )
    .unwrap();
    assert_eq!(scanned.1, 0, "{}", scanned.0);
    let args: Vec<std::ffi::OsString> =
        ["--music", &music.to_string_lossy(), "--db", &copy.to_string_lossy(), "--wait", "500ms", "--for", "20s"].iter().map(Into::into).collect();
    let thread = std::thread::spawn(move || sonus_server::scanner::cli::run(&"watch".into(), args, &|_| None));
    // changes over a few seconds, so that some fall after the watch started however long that took
    for n in 1..=6 {
        std::thread::sleep(Duration::from_millis(1500));
        put(&music, &format!("Ann/First/0{} - New {n}.mp3", n + 1), &mp3(&format!("New {n}")));
    }
    let (out, code) = thread.join().unwrap().unwrap();
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("stopped:") && !out.contains(" 0 batches"), "{out}");
    let conn = Connection::open(&copy).unwrap();
    let new: i64 = conn.query_row("SELECT count(*) FROM media_file WHERE title LIKE 'New %'", [], |r| r.get(0)).unwrap();
    let scan_type: String = conn.query_row("SELECT value FROM property WHERE id = 'LastScanType'", [], |r| r.get(0)).unwrap_or_default();
    conn.close().unwrap();
    assert!(new >= 1, "the watched changes were scanned in ({new}): {out}");
    assert_eq!(scan_type, "quick-selective");
    // the command refuses what `scan` refuses: here, a database that is not a marked copy
    let err = sonus_server::scanner::cli::run(
        &"watch".into(),
        ["--music", &music.to_string_lossy(), "--db", &source.to_string_lossy(), "--for", "1s"].iter().map(Into::into).collect(),
        &|_| None,
    )
    .unwrap_err();
    assert!(err.contains("scan-copy"), "{err}");
    fs::remove_dir_all(&dir).ok();
}
