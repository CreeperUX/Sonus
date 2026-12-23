//! A server without Navidrome (`SONUS_NAVIDROME=off`, `src/alone`), from an empty data folder to its end and its next start,
//! inside this process: the database made, the first scan, covers and statistics, a sign-in, stopping. What the start does
//! to a database, case by case, is in `src/alone/tests.rs`.

mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use common::*;
use hyper::{Request, StatusCode};
use rusqlite::Connection;
use rusqlite::types::FromSql;
use sonus_server::alone::serve::{self, Start};
use sonus_server::config::{Config, RealFiles, Sources};
use sonus_server::gateway::{Gateway, Settings};
use sonus_server::scan::{ScanController, ScanError, ScanKind, ScanRequest};
use sonus_server::scanner::config::ScannerConfig;
use sonus_server::scanner::control::RustScanController;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

const COVER: &[u8] = include_bytes!("../../tools/demo-server/covers/al0.jpg");

fn text_frame(id: &[u8; 4], value: &str) -> Vec<u8> {
    [&id[..], &[0, 0, 0, value.len() as u8 + 1, 0, 0, 3], value.as_bytes()].concat()
}

/// A song (its tag is shorter than 128 bytes, so its length is one byte).
fn mp3(title: &str, artist: &str, album: &str) -> Vec<u8> {
    let frames = [text_frame(b"TIT2", title), text_frame(b"TPE1", artist), text_frame(b"TALB", album)].concat();
    let mut out = b"ID3\x04\x00\x00\x00\x00\x00".to_vec();
    out.push(frames.len() as u8);
    out.extend_from_slice(&frames);
    for _ in 0..20 {
        let mut frame = vec![0u8; 417];
        frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        out.extend_from_slice(&frame);
    }
    out
}

struct World(PathBuf);

impl Drop for World {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

struct Running {
    addr: std::net::SocketAddr,
    scanner: Arc<OnceLock<RustScanController>>,
    stop: oneshot::Sender<()>,
    ended: tokio::task::JoinHandle<Result<(), String>>,
}

impl World {
    fn new(name: &str) -> World {
        let world = World(std::env::temp_dir().join(format!("sonus-alone-run-{name}-{}", sonus_server::id::random_hex(6).unwrap())));
        std::fs::create_dir_all(world.0.join("data")).unwrap();
        world
    }

    fn put(&self, file: &str, bytes: &[u8]) {
        let file = self.0.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    }

    fn music(&self) {
        self.put("music/Ann/First/01.mp3", &mp3("One", "Ann", "First"));
        self.put("music/Ann/First/cover.jpg", COVER);
        self.put("music/Bob/Second/01.mp3", &mp3("Two", "Bob", "Second"));
    }

    async fn start(&self) -> Running {
        self.start_with(&[]).await
    }

    /// As main.rs starts it, with some more settings. Nobody outside is asked anything.
    async fn start_with(&self, more: &[(&'static str, String)]) -> Running {
        let folder = |name: &str| self.0.join(name).to_string_lossy().into_owned();
        let mut vars = vec![
            ("SONUS_NAVIDROME", "off".to_string()),
            ("ND_DATAFOLDER", folder("data")),
            ("ND_MUSICFOLDER", folder("music")),
            ("ND_PASSWORDENCRYPTIONKEY", "a key of the test's".to_string()),
            ("ND_SONUS_TWOFACTOR", "off".to_string()),
            ("ND_ENABLEEXTERNALSERVICES", "false".to_string()),
        ];
        vars.extend_from_slice(more);
        let var = |name: &str| vars.iter().find(|(known, _)| *known == name).map(|(_, value)| value.clone());
        let mut config = Config::load(Sources { var: &var, args: Vec::new(), files: &RealFiles }).unwrap();
        let ready = Arc::new(AtomicBool::new(false));
        let gateway = Gateway::new(
            Settings {
                upstream: config.upstream.clone(),
                trusted: std::mem::take(&mut config.trusted),
                user_header: None,
                upstream_user_header: config.upstream_user_header.clone(),
                base_path: config.base_path.clone(),
                checks_sign_ins: true,
                alone: true,
                rust_scanner: true,
            },
            ready.clone(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel();
        let scanner = Arc::default();
        let start = Start {
            config,
            scanner_config: ScannerConfig::load(None, &var).unwrap(),
            listener,
            gateway,
            ready,
            web_serving: false,
            scan_signal: Arc::clone(&scanner),
        };
        let ended = tokio::spawn(serve::run(start, async move {
            let _ = stopped.await;
        }));
        Running { addr, scanner, stop, ended }
    }

    fn read<T: FromSql>(&self, sql: &str) -> Option<T> {
        let conn = Connection::open_with_flags(self.0.join("data/navidrome.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.query_row(sql, [], |r| r.get(0)).ok()
    }

    async fn until(&self, what: &str, sql: &str) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.read::<bool>(sql) != Some(true) {
            assert!(Instant::now() < deadline, "{what}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

impl Running {
    async fn stop(self) {
        self.stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(30), self.ended).await.expect("it stops").unwrap().unwrap();
    }
}

const SCANNED: &str = "SELECT count(*) = 2 AND (SELECT last_scan_started_at LIKE '0001-%' FROM library) FROM media_file WHERE missing = 0";

#[tokio::test(flavor = "multi_thread")]
async fn from_an_empty_folder_to_the_next_start() {
    let w = World::new("whole");
    w.music();
    let server = w.start().await;
    // it takes its time to answer, and then does: the first account is the admin's
    let account = r#"{"username":"admin","password":"sesame"}"#;
    let request = Request::post("/auth/createAdmin").header("host", "sonus.test").header("content-type", "application/json").body(full(account)).unwrap();
    let response = send(server.addr, request).await;
    assert_eq!(response.status(), StatusCode::OK);

    // the full scan a new database asks for, the covers, and the statistics right after the scan
    w.until("the first scan", SCANNED).await;
    assert_eq!(w.read::<String>("SELECT value FROM property WHERE id = 'LastScanType'").as_deref(), Some("full"));
    w.until("the mark is cleared", "SELECT count(*) = 0 FROM property WHERE id = 'FullScanAfterMigration'").await;
    w.until("a cover", "SELECT count(*) = 1 FROM item_artwork WHERE item_kind = 'al' AND source = 'folder'").await;
    w.until("the statistics", "SELECT count(*) = 1 FROM property WHERE id = 'LastDBAnalyzeAt'").await;
    assert_eq!(w.read::<String>("SELECT value FROM property WHERE id = 'DBAnalyzePending'").as_deref(), Some("0"));

    let albums = |addr| {
        let query = "/rest/getAlbumList2?type=alphabeticalByName&u=admin&p=sesame&v=1.16.1&c=test&f=json";
        async move {
            let response = send(addr, Request::get(query).header("host", "sonus.test").body(empty()).unwrap()).await;
            String::from_utf8(body_bytes(response.into_body()).await.to_vec()).unwrap()
        }
    };
    let said = albums(server.addr).await;
    assert!(said.contains(r#""type":"sonus""#) && said.contains("First") && said.contains("Second"), "{said}");
    // maintenance and scans keep out of each other's way
    let scanner = server.scanner.get().unwrap().clone();
    assert_eq!(scanner.outside_scan(|| 1), Some(1));
    let during = scanner.outside_scan(|| {
        scanner.start_blocking(ScanRequest { kind: ScanKind::Quick, targets: Vec::new(), requested_by: None }).unwrap();
        std::thread::sleep(Duration::from_millis(700));
        (scanner.scanning(), w.read::<String>("SELECT value FROM property WHERE id = 'LastScanType'"))
    });
    assert_eq!(during, Some((true, Some("full".to_string()))), "it is asked for, and waits");
    w.until("the scan after it", "SELECT value = 'quick' FROM property WHERE id = 'LastScanType'").await;
    server.stop().await;

    // the next start: the same secrets, no full scan, the same account
    let secrets = "SELECT group_concat(value) FROM property WHERE id IN ('JWTSecret', 'JWTPublicSecret', 'InitialSetup', 'PasswordsEncryptedKey')";
    let before: Option<String> = w.read(secrets);
    let last = w.read::<String>("SELECT last_scan_at FROM library").unwrap();
    let server = w.start().await;
    assert!(albums(server.addr).await.contains("Second"));
    w.until("the scan of the start", &format!("SELECT last_scan_at <> '{last}' FROM library")).await;
    assert_eq!(w.read::<String>("SELECT value FROM property WHERE id = 'LastScanType'").as_deref(), Some("quick"));
    assert_eq!(w.read(secrets), before);
    assert!(before.is_some());
    let status = server.scanner.get().unwrap().status().await.unwrap();
    assert_eq!((status.count, status.error), (2, None));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn music_that_is_not_there_is_waited_for() {
    let w = World::new("later");
    let server = w.start().await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(w.read::<i64>("SELECT count(*) FROM property WHERE id = 'FullScanAfterMigration'"), Some(1), "asked for still");
    w.music();
    w.until("scanned once it is there", SCANNED).await;
    // and the folder watcher watches it: changes are made until one is seen
    let deadline = Instant::now() + Duration::from_secs(60);
    for n in 0.. {
        if w.read::<bool>("SELECT count(*) > 2 FROM media_file") == Some(true) {
            break;
        }
        assert!(Instant::now() < deadline, "a change is seen");
        w.put(&format!("music/Cee/Third/{n}.mp3"), &mp3(&format!("New {n}"), "Cee", "Third"));
        tokio::time::sleep(Duration::from_secs(6)).await;
    }
    server.stop().await;

    // the disk is not mounted at the next start: its place is there, and empty
    std::fs::rename(w.0.join("music"), w.0.join("disk")).unwrap();
    std::fs::create_dir(w.0.join("music")).unwrap();
    let server = w.start().await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let request = ScanRequest { kind: ScanKind::Full, targets: Vec::new(), requested_by: None };
    assert!(matches!(server.scanner.get().unwrap().start(request).await, Err(ScanError::Refused(_))), "nor does one that is asked for begin");
    assert_eq!(w.read::<i64>("SELECT count(*) FROM media_file WHERE missing"), Some(0));
    // the wait goes on until it is there
    let last = w.read::<String>("SELECT last_scan_at FROM library").unwrap();
    std::fs::remove_dir(w.0.join("music")).unwrap();
    std::fs::rename(w.0.join("disk"), w.0.join("music")).unwrap();
    w.until("scanned when the disk is back", &format!("SELECT last_scan_at <> '{last}' FROM library")).await;
    assert_eq!(w.read::<i64>("SELECT count(*) FROM media_file WHERE missing"), Some(0));
    assert_eq!(w.read::<String>("SELECT value FROM property WHERE id = 'LastScanError'").as_deref(), Some(""));
    server.stop().await;
}

/// The bucket may hold all that is left of the server before this one.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_database_is_not_mirrored_before_the_next_start() {
    let w = World::new("mirror");
    w.music();
    // (nobody listens there)
    let mirror = [
        ("SONUS_R2_ENDPOINT", "http://127.0.0.1:1".to_string()),
        ("SONUS_R2_BUCKET", "music".to_string()),
        ("SONUS_R2_ACCESS_KEY_ID", "test-key".to_string()),
        ("SONUS_R2_SECRET_ACCESS_KEY", "test-secret-value".to_string()),
    ];
    for (start, runs) in [("first", false), ("next", true)] {
        let server = w.start_with(&mirror).await;
        // (the first answer comes when everything is there)
        send(server.addr, Request::get("/rest/getOpenSubsonicExtensions?f=json").header("host", "sonus.test").body(empty()).unwrap()).await;
        assert_eq!(w.0.join("data/sonus-mirror.db").exists(), runs, "the {start} start");
        server.stop().await;
    }
}

/// A client asks once what the server can do.
#[tokio::test(flavor = "multi_thread")]
async fn the_first_answer_names_the_playback_library() {
    let w = World::new("extensions");
    w.put("music/readme.txt", b"no songs, so ffmpeg is never run");
    w.put("ffmpeg", b"not a program");
    let ffmpeg = w.0.join("ffmpeg").to_string_lossy().into_owned();
    let server = w.start_with(&[("SONUS_RENDITIONS_ENABLED", "true".into()), ("ND_FFMPEGPATH", ffmpeg)]).await;
    let request = Request::get("/rest/getOpenSubsonicExtensions?f=json").header("host", "sonus.test").body(empty()).unwrap();
    let said = String::from_utf8(body_bytes(send(server.addr, request).await.into_body()).await.to_vec()).unwrap();
    assert!(said.contains("sonusRenditions"), "{said}");
    server.stop().await;
}

/// `docker stop` while the database is prepared.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_during_the_start_ends_it() {
    let w = World::new("stopped");
    // somebody holds the database, so that the start waits
    sonus_server::schema::create(&w.0.join("data/navidrome.db"), &w.0.join("music").to_string_lossy()).unwrap();
    let holder = Connection::open(w.0.join("data/navidrome.db")).unwrap();
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let server = w.start().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!server.ended.is_finished());
    let since = Instant::now();
    let addr = server.addr;
    server.stop().await;
    assert!(since.elapsed() < Duration::from_secs(5), "it did not wait for the database");
    assert!(tokio::net::TcpStream::connect(addr).await.is_err());
    holder.execute_batch("COMMIT").unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_fails_serves_nothing() {
    let w = World::new("fails");
    w.put("data/navidrome.db-wal", b"what is left of a database");
    let server = w.start().await;
    let why = tokio::time::timeout(Duration::from_secs(30), server.ended).await.unwrap().unwrap().unwrap_err();
    assert!(why.contains("navidrome.db-wal"), "{why}");
    assert!(tokio::net::TcpStream::connect(server.addr).await.is_err(), "nobody listens any more");
    assert!(!Path::new(&w.0).join("data/navidrome.db").exists());
}
