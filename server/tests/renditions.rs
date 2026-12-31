//! Integration tests for the playback library (`src/renditions/`):
//! - `sonusQuality` streaming (lossless FLAC, Opus 256/160/96 with `audio/ogg`, lossy original pass-through,
//!   `original`, HTTP Range 206, fallback when not ready, invariance when `sonusQuality` is omitted);
//! - `getOpenSubsonicExtensions` advertising `sonusRenditions` only when enabled;
//! - `getSonusRenditions` library visibility filtering & EBU R128 loudness reporting;
//! - `getSonusLibraryHealth` admin-only enforcement (error 50 for non-admin) & failed-item reporting;
//! - reconciliation (new, changed, missing, returned within 7-day grace, self-healing when files deleted, deletion brake);
//! - real end-to-end generation + 1-second FLAC SEEKTABLE + health check + corrupted-file detection when ffmpeg is present.

mod common;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, FixedOffset, TimeZone};
use common::database;
use common::*;
use hyper::header::{self, HeaderMap};
use hyper::{Request, Response, StatusCode};
use rusqlite::Connection;
use serde_json::Value;
use sonus_server::config::{LibraryOptions, TwoFactor};
use sonus_server::connect::{self, Connect};
use sonus_server::db::Db;
use sonus_server::library::transcoder::{Transcoder, find_program};
use sonus_server::library::{self, Library};
use sonus_server::mirror::s3::Stamp;
use sonus_server::renditions::ledger::{Change, Ledger, LoudnessChange, State};
use sonus_server::renditions::worker::{GRACE, RECIPE_NOTE, RELEASED_NOTE, Worker};
use sonus_server::renditions::{Renditions, Tier, rendition_path};
use sonus_server::secrets::Keys;
use sonus_server::subsonic::respond::Envelope;
use sonus_server::subsonic::{Setup, Subsonic};

const KEY: &str = "renditions test key";
const SECRET_HEADER: &str = "x-sonus-user-0123456789abcdef";
const ENVELOPE: &str = r#"{"subsonic-response":{"status":"ok","version":"1.16.1","type":"navidrome","serverVersion":"0.64.2-test","openSubsonic":true,"openSubsonicExtensions":[{"name":"sonusConnect","versions":[1]}]}}"#;
const ALICE: &str = "u=alice&p=sesame&v=1.16.1&c=test&f=json";
const BOB: &str = "u=bob&p=hunter2&v=1.16.1&c=test&f=json";
const ADMIN: &str = "u=root&p=toor&v=1.16.1&c=test&f=json";
const DAY: i64 = 24 * 3600;

static WORLDS: AtomicUsize = AtomicUsize::new(0);

struct World {
    gateway: SocketAddr,
    dir: PathBuf,
    music: PathBuf,
    renditions_dir: PathBuf,
    database: PathBuf,
    db: Arc<Db>,
    ledger: Arc<Ledger>,
    renditions: Arc<Renditions>,
    clock: Arc<Mutex<DateTime<FixedOffset>>>,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl World {
    async fn new(enable_renditions: bool) -> World {
        World::new_with_ffmpeg(enable_renditions, None).await
    }

    async fn new_with_ffmpeg(enable_renditions: bool, ffmpeg: Option<PathBuf>) -> World {
        let dir = std::env::temp_dir().join(format!("sonus-renditions-test-{}-{}", std::process::id(), WORLDS.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        let music = dir.join("music");
        let data = dir.join("data");
        let renditions_dir = data.join("sonus-renditions");
        std::fs::create_dir_all(&music).unwrap();
        std::fs::create_dir_all(&renditions_dir).unwrap();

        let database = data.join("navidrome.db");
        let conn = database::create(&database);
        conn.execute_batch("DROP TABLE media_file;").unwrap();
        conn.execute_batch(include_str!("common/library.sql")).unwrap();
        conn.execute("UPDATE library SET path = ?1 WHERE id = 1", [music.to_str().unwrap()]).unwrap();
        let keys = Keys::new(KEY);
        let alice = database::add_user(&conn, &keys, "alice", "sesame");
        database::grant_library(&conn, &alice);
        database::add_user(&conn, &keys, "bob", "hunter2");
        let root = database::add_user(&conn, &keys, "root", "toor");
        database::make_admin(&conn, &root);
        // album + 2 songs (1 lossless FLAC, 1 lossy MP3)
        conn.execute(
            "INSERT INTO album (id, name, album_artist, album_artist_id, min_year, max_year, song_count, duration, order_album_name, order_album_artist_name, participants, tags, created_at, updated_at, imported_at)
             VALUES ('al-1', 'Test Album', 'Test Artist', 'ar-1', 2026, 2026, 2, 120.0, 'test album', 'test artist', '{}', '{}', '2026-01-01 12:00:00+00:00', '2026-01-01 12:00:00+00:00', '2026-01-01 12:00:00+00:00')",
            [],
        )
        .unwrap();
        drop(conn);

        let navidrome = upstream(|_req| async move {
            Response::builder().status(StatusCode::OK).header(header::CONTENT_TYPE, "application/json").body(full(ENVELOPE.as_bytes())).unwrap()
        })
        .await;

        let db = Db::open(&database).unwrap();
        let ledger = Arc::new(Ledger::open(&data).unwrap());
        let renditions = Arc::new(Renditions::new(ledger.clone(), renditions_dir.clone()));

        let envelope = Envelope::from_json(ENVELOPE.as_bytes()).unwrap();
        let connect = Connect::new(connect::Setup::new(db.clone())).unwrap();
        let subsonic = Subsonic::new(Setup {
            db: db.clone(),
            keys: Keys::new(KEY),
            two_factor: TwoFactor::Off,
            limit: 0,
            window: Duration::from_secs(20),
            envelope: envelope.clone(),
            frame_options: "DENY".into(),
        });
        let ffmpeg_path = ffmpeg.map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "nonexistent-sonus-test-ffmpeg".into());
        let library = Library::new(library::Setup {
            db: db.clone(),
            options: LibraryOptions { data_folder: data.to_string_lossy().into_owned(), ffmpeg_path, ..LibraryOptions::default() },
            envelope,
            frame_options: "DENY".into(),
            base_path: String::new(),
            public_signer: None,
        });
        if enable_renditions {
            library.set_renditions(renditions.clone());
        }
        let setup = GatewaySetup {
            upstream_user_header: SECRET_HEADER,
            checks_sign_ins: true,
            subsonic: Some(subsonic),
            connect: Some(connect),
            library: Some(library),
            ..GatewaySetup::default()
        };
        let (addr, _ready) = gateway(navidrome, setup).await;
        let clock = Arc::new(Mutex::new(FixedOffset::east_opt(0).unwrap().with_ymd_and_hms(2026, 11, 28, 2, 0, 0).unwrap()));
        World { gateway: addr, dir, music, renditions_dir, database, db, ledger, renditions, clock }
    }

    fn conn(&self) -> Connection {
        Connection::open(&self.database).unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    fn add_song(
        &self,
        id: &str,
        rel_path: &str,
        suffix: &str,
        codec: &str,
        sample_rate: i64,
        bit_depth: i64,
        bit_rate: i64,
        duration: f64,
        bytes: &[u8],
    ) -> Stamp {
        let full_path = self.music.join(rel_path);
        if let Some(parent) = full_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&full_path, bytes).unwrap();
        let conn = self.conn();
        conn.execute(
            "INSERT INTO media_file (id, path, title, album, artist, artist_id, album_artist, album_artist_id, album_id, track_number, disc_number, year, size,
             suffix, codec, duration, bit_rate, channels, sample_rate, bit_depth, order_title, order_album_name, order_artist_name, participants, tags, created_at, updated_at)
             VALUES (?1, ?2, ?1, 'Test Album', 'Test Artist', 'ar-1', 'Test Artist', 'ar-1', 'al-1', 1, 1, 2026, ?3,
                     ?4, ?5, ?6, ?7, 2, ?8, ?9, lower(?1), 'test album', 'test artist', '{}', '{}', '2026-01-01 12:00:00+00:00', '2026-01-01 12:00:00+00:00')",
            rusqlite::params![id, rel_path, bytes.len() as i64, suffix, codec, duration, bit_rate, sample_rate, bit_depth],
        )
        .unwrap();
        Stamp::of(&full_path).unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    fn seed_ready_rendition(&self, song_id: &str, version: &str, tier: Tier, sample_rate: u32, bit_depth: u8, total_samples: u64, bytes: &[u8]) {
        let path = rendition_path(&self.renditions_dir, song_id, version, tier).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        self.ledger.apply(&[Change::Add { song_id: song_id.into(), version: version.into(), tier, album_id: "al-1".into() }]).unwrap();
        self.ledger.mark_ready(song_id, version, tier, sample_rate, bit_depth, 2, total_samples, bytes.len() as u64, 1_700_000_000).unwrap();
    }

    async fn get(&self, target: &str, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = Request::get(target);
        for &(k, v) in headers {
            req = req.header(k, v);
        }
        let resp = send(self.gateway, req.body(empty()).unwrap()).await;
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = body_bytes(resp.into_body()).await.to_vec();
        (status, headers, body)
    }

    async fn head(&self, target: &str, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = Request::head(target);
        for &(k, v) in headers {
            req = req.header(k, v);
        }
        let resp = send(self.gateway, req.body(empty()).unwrap()).await;
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = body_bytes(resp.into_body()).await.to_vec();
        (status, headers, body)
    }

    fn worker(&self, ffmpeg: PathBuf) -> Arc<Worker> {
        let clock = self.clock.clone();
        Arc::new(Worker {
            ledger: self.ledger.clone(),
            db: self.db.clone(),
            dir: self.renditions_dir.clone(),
            ffmpeg,
            concurrency: 2,
            hours: None,
            delete_brake: Some(0.10),
            min_free_bytes: 0,
            live_transcodes: Arc::new(Transcoder::new(Default::default())),
            priority: self.renditions.priority.clone(),
            clock: Arc::new(move || *clock.lock().unwrap()),
            known: Default::default(),
            said: Default::default(),
        })
    }
}

#[tokio::test]
async fn extensions_advertise_sonus_renditions_only_when_enabled() {
    let off = World::new(false).await;
    let (status, _, body) = off.get("/rest/getOpenSubsonicExtensions?f=json", &[]).await;
    assert_eq!(status, StatusCode::OK);
    let json: Value = serde_json::from_slice(&body).unwrap();
    let exts = json["subsonic-response"]["openSubsonicExtensions"].as_array().unwrap();
    assert!(!exts.iter().any(|e| e["name"] == "sonusRenditions"), "disabled by default: {exts:?}");

    let on = World::new(true).await;
    let (status, _, body) = on.get("/rest/getOpenSubsonicExtensions?f=json", &[]).await;
    assert_eq!(status, StatusCode::OK);
    let json: Value = serde_json::from_slice(&body).unwrap();
    let exts = json["subsonic-response"]["openSubsonicExtensions"].as_array().unwrap();
    assert!(exts.iter().any(|e| e["name"] == "sonusRenditions" && e["versions"] == serde_json::json!([1])), "{exts:?}");
}

#[tokio::test]
async fn stream_serves_renditions_with_range_and_headers_and_leaves_legacy_unchanged() {
    let w = World::new(true).await;
    let flac_orig = b"ORIGINAL-FLAC-BYTES-0123456789abcdef";
    let mp3_orig = b"ORIGINAL-MP3-BYTES-0123456789abcdef";
    let flac_stamp = w.add_song("s-flac", "a/hi.flac", "flac", "flac", 96000, 24, 3200, 10.0, flac_orig);
    let mp3_stamp = w.add_song("s-mp3", "a/pop.mp3", "mp3", "mp3", 44100, 0, 320, 10.0, mp3_orig);

    let rendition_flac = b"fLaC-GENERATED-SEEKABLE-RENDITION-96KHZ-24BIT-PAYLOAD";
    let rendition_opus160 = b"OggS-OPUS-160-KBPS-RENDITION-BYTES-0123456789";
    let mp3_opus160 = b"OggS-MP3-TO-OPUS-160-BYTES-0123456789";
    w.seed_ready_rendition("s-flac", &flac_stamp.version(), Tier::Lossless, 96000, 24, 960_000, rendition_flac);
    w.seed_ready_rendition("s-flac", &flac_stamp.version(), Tier::High, 48000, 0, 480_000, rendition_opus160);
    w.seed_ready_rendition("s-mp3", &mp3_stamp.version(), Tier::High, 48000, 0, 480_000, mp3_opus160);

    // 1. Without sonusQuality: exact unchanged bytes, NO X-Sonus-* headers
    let (status, headers, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-flac"), &[]).await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, flac_orig.as_slice()));
    assert!(headers.get("x-sonus-quality").is_none());
    assert!(headers.get("x-sonus-format").is_none());

    // 2. Lossless rendition with Range -> 206 Partial Content + X-Sonus-* headers
    let (status, headers, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-flac&sonusQuality=lossless"), &[("Range", "bytes=0-15")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body.as_slice(), &rendition_flac[..16]);
    assert_eq!(headers[header::CONTENT_TYPE], "audio/flac");
    assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
    assert_eq!(headers["x-sonus-quality"], "lossless");
    assert_eq!(headers["x-sonus-format"], "flac");
    assert_eq!(headers["x-sonus-sample-rate"], "96000");
    assert_eq!(headers["x-sonus-bit-depth"], "24");

    // 3. Opus rendition -> Content-Type MUST be audio/ogg for browser compatibility
    let (status, headers, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-flac&sonusQuality=high"), &[]).await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, rendition_opus160.as_slice()));
    assert_eq!(headers[header::CONTENT_TYPE], "audio/ogg");
    assert_eq!(headers["x-sonus-quality"], "high");
    assert_eq!(headers["x-sonus-format"], "opus");
    assert_eq!(headers["x-sonus-sample-rate"], "48000");
    assert_eq!(headers["x-sonus-bit-rate"], "160");
    assert!(headers.get("x-sonus-bit-depth").is_none());

    // 4. MP3 original requested at lossless or veryHigh -> serves original directly (never upsampled)
    for q in ["lossless", "veryHigh", "original"] {
        let (status, headers, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-mp3&sonusQuality={q}"), &[]).await;
        assert_eq!((status, body.as_slice()), (StatusCode::OK, mp3_orig.as_slice()), "{q}");
        assert_eq!(headers["x-sonus-quality"], "original");
        assert_eq!(headers["x-sonus-format"], "mp3");
        assert_eq!(headers["x-sonus-bit-rate"], "320");
    }

    // 5. MP3 original requested at high -> serves generated Opus 160
    let (status, headers, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-mp3&sonusQuality=high"), &[]).await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, mp3_opus160.as_slice()));
    assert_eq!(headers[header::CONTENT_TYPE], "audio/ogg");
    assert_eq!(headers["x-sonus-quality"], "high");

    // 6. Requested tier not ready yet (normal on s-flac) -> falls back transparently to original
    let (status, headers, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-flac&sonusQuality=normal"), &[]).await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, flac_orig.as_slice()));
    assert_eq!(headers["x-sonus-quality"], "original");

    // 7. Invalid sonusQuality -> Subsonic error 0
    let (status, _, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-flac&sonusQuality=ultra"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["subsonic-response"]["status"], "failed");
    assert_eq!(json["subsonic-response"]["error"]["code"], 0);

    // 8. User without library access (Bob) cannot stream rendition -> error 70
    let (_, _, body) = w.get(&format!("/rest/stream?{BOB}&id=s-flac&sonusQuality=lossless"), &[]).await;
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["subsonic-response"]["error"]["code"], 70);
}

#[tokio::test]
async fn query_endpoints_enforce_visibility_and_admin_authorization() {
    let w = World::new(true).await;
    let stamp = w.add_song("s-1", "a/one.flac", "flac", "flac", 96000, 24, 2900, 120.0, b"flac-data");
    w.seed_ready_rendition("s-1", &stamp.version(), Tier::Lossless, 96000, 24, 11_520_000, b"rendition-flac");
    w.ledger.apply_loudness(&[LoudnessChange::Add { song_id: "s-1".into(), version: stamp.version(), album_id: "al-1".into(), duration: 120.0 }]).unwrap();
    w.ledger.record_track_loudness("s-1", &stamp.version(), "al-1", -11.4, 0.92, 1_700_000_000).unwrap();
    w.ledger.apply(&[Change::Add { song_id: "s-1".into(), version: stamp.version(), tier: Tier::High, album_id: "al-1".into() }]).unwrap();
    w.ledger.mark_attempt_failed("s-1", &stamp.version(), Tier::High, 3, 0, true, "decode check failed").unwrap();

    // Alice sees song s-1 with ready lossless rendition and EBU R128 loudness
    let (status, _, body) = w.get(&format!("/rest/getSonusRenditions?{ALICE}&id=s-1&id=missing"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    let json: Value = serde_json::from_slice(&body).unwrap();
    let sr = &json["subsonic-response"]["sonusRenditions"];
    assert_eq!(sr["enabled"], true);
    assert_eq!(sr["songs"].as_array().unwrap().len(), 1);
    assert_eq!(sr["songs"][0]["id"], "s-1");
    assert_eq!(sr["songs"][0]["sourceLossless"], true);
    assert!((sr["songs"][0]["loudness"]["trackLufs"].as_f64().unwrap() - (-11.4)).abs() < 1e-6);
    assert!((sr["songs"][0]["loudness"]["albumLufs"].as_f64().unwrap() - (-11.4)).abs() < 1e-6);
    assert_eq!(sr["songs"][0]["renditions"][0]["tier"], "lossless");
    assert_eq!(sr["songs"][0]["renditions"][0]["sampleRate"], 96000);
    assert_eq!(sr["songs"][0]["renditions"][0]["bitDepth"], 24);

    // Bob has no library access -> empty songs list (never leaks song existence or loudness)
    let (_, _, body) = w.get(&format!("/rest/getSonusRenditions?{BOB}&id=s-1"), &[]).await;
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["subsonic-response"]["sonusRenditions"]["songs"].as_array().unwrap().len(), 0);

    // Non-admin Alice is refused getSonusLibraryHealth with error 50
    let (_, _, body) = w.get(&format!("/rest/getSonusLibraryHealth?{ALICE}"), &[]).await;
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["subsonic-response"]["status"], "failed");
    assert_eq!(json["subsonic-response"]["error"]["code"], 50);

    // Admin gets counts and the failed item hydrated with title/artist/album
    let (_, _, body) = w.get(&format!("/rest/getSonusLibraryHealth?{ADMIN}"), &[]).await;
    let json: Value = serde_json::from_slice(&body).unwrap();
    let health = &json["subsonic-response"]["sonusLibraryHealth"];
    assert_eq!(health["enabled"], true);
    assert_eq!(health["counts"]["ready"], 1);
    assert_eq!(health["counts"]["failed"], 1);
    assert_eq!(health["totalIssues"], 1);
    assert_eq!(health["issues"][0]["songId"], "s-1");
    assert_eq!(health["issues"][0]["title"], "s-1");
    assert_eq!(health["issues"][0]["tier"], "high");
    assert_eq!(health["issues"][0]["health"], "decode check failed");
}

#[tokio::test]
async fn reconcile_grace_period_self_heal_and_deletion_brake() {
    let w = World::new(true).await;
    let worker = w.worker(PathBuf::from("nonexistent-ffmpeg"));

    // Add 25 MP3 songs so deleting all 25 triggers the deletion brake (>20 songs and >10%)
    let mut stamps = Vec::new();
    for i in 0..25 {
        let id = format!("s-{i:02}");
        let stamp = w.add_song(&id, &format!("a/{id}.mp3"), "mp3", "mp3", 44100, 0, 320, 10.0, format!("mp3-{i}").as_bytes());
        w.seed_ready_rendition(&id, &stamp.version(), Tier::High, 48000, 0, 480_000, b"ogg-high");
        w.seed_ready_rendition(&id, &stamp.version(), Tier::Normal, 48000, 0, 480_000, b"ogg-normal");
        stamps.push((id, stamp));
    }
    let counts = worker.reconcile().await.unwrap();
    assert_eq!(counts.added, 0, "all seeded renditions already ready");

    // Self-heal: delete one rendition file on disk -> next reconcile resets it to pending
    let p0 = rendition_path(&w.renditions_dir, "s-00", &stamps[0].1.version(), Tier::High).unwrap();
    std::fs::remove_file(&p0).unwrap();
    let counts = worker.reconcile().await.unwrap();
    assert_eq!(counts.added, 1);
    assert_eq!(w.ledger.get("s-00", &stamps[0].1.version(), Tier::High).unwrap().unwrap().state, State::Pending);
    // Restore it for the brake test
    std::fs::write(&p0, b"ogg-high").unwrap();
    w.ledger.mark_ready("s-00", &stamps[0].1.version(), Tier::High, 48000, 0, 2, 480_000, 8, 1_700_000_000).unwrap();

    // Remove 1 song: enters deleting, stays for 6 days, returns -> kept ready without re-encode!
    w.conn().execute("DELETE FROM media_file WHERE id = 's-00'", []).unwrap();
    let counts = worker.reconcile().await.unwrap();
    assert_eq!(counts.gone, 2);
    *w.clock.lock().unwrap() += chrono::Duration::seconds(6 * DAY);
    worker.delete_due().await;
    assert!(p0.is_file(), "still within 7-day grace");

    // Now remove all 25 songs -> triggers deletion brake (>20 songs & >10%)
    w.conn().execute("DELETE FROM media_file", []).unwrap();
    worker.reconcile().await.unwrap();
    *w.clock.lock().unwrap() += chrono::Duration::seconds(10 * DAY);
    worker.delete_due().await;
    let remaining = w.ledger.all_renditions().unwrap().len();
    assert_eq!(remaining, 50, "deletion brake holds all 50 renditions");

    // Owner releases deletions via renditions-allow-deletions note -> now deleted!
    let now = w.clock.lock().unwrap().timestamp();
    w.ledger.set_note(RELEASED_NOTE, &now.to_string()).unwrap();
    worker.delete_due().await;
    assert_eq!(w.ledger.all_renditions().unwrap().len(), 0, "all expired renditions removed after release");
    assert!(!p0.exists());
    let _ = GRACE;
}

/// Finds ffmpeg via `SONUS_TEST_FFMPEG` or `PATH`.
fn local_ffmpeg() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("SONUS_TEST_FFMPEG") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    find_program("ffmpeg")
}

/// Writes a valid stereo 44.1 kHz / 16-bit PCM WAV file of `secs` seconds (440 Hz sine wave).
fn write_test_wav_secs(path: &Path, secs: u32) {
    let sample_rate = 44_100u32;
    let channels = 2u16;
    let bits = 16u16;
    let total_frames = sample_rate * secs;
    let data_bytes = total_frames * u32::from(channels) * u32::from(bits / 8);
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * u32::from(channels) * u32::from(bits / 8)).to_le_bytes());
    wav.extend_from_slice(&(channels * (bits / 8)).to_le_bytes());
    wav.extend_from_slice(&bits.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..total_frames {
        let t = i as f64 / sample_rate as f64;
        let v = ((2.0 * std::f64::consts::PI * 440.0 * t).sin() * 12000.0) as i16;
        wav.extend_from_slice(&v.to_le_bytes());
        wav.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, wav).unwrap();
}

/// Writes a valid 2-second stereo 44.1 kHz / 16-bit PCM WAV file (440 Hz sine wave).
fn write_test_wav(path: &Path) {
    write_test_wav_secs(path, 2);
}

#[tokio::test]
async fn real_ffmpeg_generates_seekable_flac_opus_loudness_and_catches_corrupt_files() {
    let Some(ffmpeg) = local_ffmpeg() else {
        eprintln!("skipping real_ffmpeg test: ffmpeg binary not found");
        return;
    };
    let w = World::new(true).await;
    let wav_path = w.music.join("a/good.wav");
    write_test_wav(&wav_path);
    let wav_bytes = std::fs::read(&wav_path).unwrap();
    let good_stamp = w.add_song("s-good", "a/good.wav", "wav", "pcm_s16le", 44100, 16, 1411, 2.0, &wav_bytes);
    let bad_stamp = w.add_song("s-bad", "a/corrupt.flac", "flac", "flac", 44100, 16, 1000, 2.0, b"NOT A REAL FLAC FILE");

    let worker = w.worker(ffmpeg);
    worker.reconcile().await.unwrap();
    // Run a single round: good song finishes all 4 tiers + loudness, and corrupt s-bad fails permanently on attempt 1
    // (no pointless 3x retry on deterministic source decode errors).
    worker.process_round(tokio::time::Instant::now() + Duration::from_secs(60)).await;
    worker.process_round(tokio::time::Instant::now() + Duration::from_secs(60)).await;

    // Verify all 4 tiers for s-good are ready and valid
    let (rows, track_l, album_l) = w.renditions.song_info("s-good", &good_stamp.version(), "al-1");
    assert_eq!(rows.len(), 4, "expected all 4 tiers ready: {rows:?}");
    let flac_row = rows.iter().find(|r| r.tier == Tier::Lossless).unwrap();
    assert_eq!((flac_row.sample_rate, flac_row.bit_depth, flac_row.channels), (44100, 16, 2));
    assert_eq!(flac_row.total_samples, 88_200);
    // Verify FLAC SEEKTABLE block (type 3) is present right after STREAMINFO
    let flac_file = rendition_path(&w.renditions_dir, "s-good", &good_stamp.version(), Tier::Lossless).unwrap();
    let flac_hdr = std::fs::read(&flac_file).unwrap();
    assert_eq!(&flac_hdr[0..4], b"fLaC");
    assert_eq!(flac_hdr[4 + 4 + 34] & 0x7F, 3, "SEEKTABLE block must follow STREAMINFO");

    // Verify EBU R128 loudness measured for track and album
    let tl = track_l.expect("track loudness measured");
    assert!(tl.lufs.unwrap() < -5.0 && tl.lufs.unwrap() > -30.0, "lufs={:?}", tl.lufs);
    assert!(tl.peak.unwrap() > 0.1 && tl.peak.unwrap() <= 1.0, "peak={:?}", tl.peak);
    assert!(album_l.is_some());

    // Verify s-bad failed permanently on its first attempt (failures=1) while original file remains untouched
    let report = w.renditions.health_report(50, 0).unwrap();
    assert!(report.failed >= 1, "corrupt file should be flagged: {report:?}");
    let bad_issue = report.issues.iter().find(|i| i.song_id == "s-bad").expect("s-bad in health issues");
    assert_eq!(bad_issue.failures, 1, "deterministic corrupt source must fail immediately without 3x retries");
    assert_eq!(std::fs::read(w.music.join("a/corrupt.flac")).unwrap(), b"NOT A REAL FLAC FILE", "original untouched");
    let _ = bad_stamp;
}

/// A ledger from an older recipe (`renditions::worker::RECIPE`): on the first reconcile, what failed for good is
/// tried again and a surround source's ready Opus renditions are made again; its lossless rendition and a stereo
/// song's renditions stay as they are, and a later reconcile changes nothing more.
#[tokio::test]
async fn a_newer_recipe_retries_failures_and_remakes_only_surround_opus() {
    let w = World::new(true).await;
    let surround = w.add_song("s-51", "a/live.flac", "flac", "flac", 48000, 16, 1500, 10.0, b"SURROUND-FLAC");
    w.conn().execute("UPDATE media_file SET channels = 6 WHERE id = 's-51'", []).unwrap();
    let stereo = w.add_song("s-st", "a/studio.flac", "flac", "flac", 44100, 16, 1000, 10.0, b"STEREO-FLAC");
    let mp3 = w.add_song("s-mp3", "a/cbr.mp3", "mp3", "mp3", 44100, 0, 320, 10.0, b"CBR-MP3");
    for (id, stamp) in [("s-51", &surround), ("s-st", &stereo)] {
        for tier in [Tier::Lossless, Tier::VeryHigh, Tier::High, Tier::Normal] {
            w.seed_ready_rendition(id, &stamp.version(), tier, 48000, 16, 480_000, format!("{id}-{}", tier.as_str()).as_bytes());
        }
    }
    w.seed_ready_rendition("s-mp3", &mp3.version(), Tier::Normal, 48000, 0, 480_000, b"MP3-OPUS-NORMAL");
    w.ledger.apply(&[Change::Add { song_id: "s-mp3".into(), version: mp3.version(), tier: Tier::High, album_id: "al-1".into() }]).unwrap();
    w.ledger.mark_attempt_failed("s-mp3", &mp3.version(), Tier::High, 1, 0, true, "duration mismatch: diff=0.308s").unwrap();
    w.ledger.set_note(RECIPE_NOTE, "2").unwrap();

    let state = |id: &str, tier: Tier| w.ledger.all_renditions().unwrap().into_iter().find(|r| r.song_id == id && r.tier == tier).unwrap().state;
    let worker = w.worker(PathBuf::from("nonexistent-ffmpeg"));
    worker.reconcile().await.unwrap();
    assert_eq!(state("s-51", Tier::Lossless), State::Ready);
    for tier in [Tier::VeryHigh, Tier::High, Tier::Normal] {
        assert_eq!(state("s-51", tier), State::Pending, "5.1 {}", tier.as_str());
        assert_eq!(state("s-st", tier), State::Ready, "stereo {}", tier.as_str());
        // the old file stays until the new one replaces it
        assert!(rendition_path(&w.renditions_dir, "s-51", &surround.version(), tier).unwrap().is_file());
    }
    assert_eq!(state("s-st", Tier::Lossless), State::Ready);
    assert_eq!(state("s-mp3", Tier::High), State::Pending, "failed for good: another try");
    assert_eq!(state("s-mp3", Tier::Normal), State::Ready);
    assert_eq!(w.ledger.note(RECIPE_NOTE).unwrap().as_deref(), Some("3"));

    // made again (here: marked ready by hand), and a later reconcile leaves them be
    for tier in [Tier::VeryHigh, Tier::High, Tier::Normal] {
        let bytes = format!("s-51-{}", tier.as_str());
        w.ledger.mark_ready("s-51", &surround.version(), tier, 48000, 0, 2, 480_000, bytes.len() as u64, 1_700_000_100).unwrap();
    }
    worker.reconcile().await.unwrap();
    for tier in [Tier::VeryHigh, Tier::High, Tier::Normal] {
        assert_eq!(state("s-51", tier), State::Ready, "once only: {}", tier.as_str());
    }
}

/// Makes `path` with the real ffmpeg from a lavfi source and output options.
fn ffmpeg_make(ffmpeg: &Path, source: &str, options: &[&str], path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let status =
        std::process::Command::new(ffmpeg).args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", source]).args(options).arg(path).status().unwrap();
    assert!(status.success(), "ffmpeg could not make {}", path.display());
}

/// A file's EBU R128 true peak (dBTP), measured by the real ffmpeg.
fn true_peak_db(ffmpeg: &Path, file: &Path) -> f64 {
    let out = std::process::Command::new(ffmpeg)
        .args(["-nostdin", "-nostats", "-i"])
        .arg(file)
        .args(["-af", "ebur128=peak=true", "-f", "null", "-"])
        .output()
        .unwrap();
    let measured = sonus_server::renditions::audio_meta::parse_ebur128(&String::from_utf8_lossy(&out.stderr)).expect("ebur128 summary");
    20.0 * measured.peak.log10()
}

/// The channel count in an Ogg Opus stream's `OpusHead`.
fn opus_head_channels(ogg: &[u8]) -> Option<u8> {
    let at = ogg.windows(8).position(|w| w == b"OpusHead")?;
    ogg.get(at + 9).copied()
}

/// The NAS trial's two failures (2026-11-30): a six-channel FLAC (read as 5.1(side), which ffmpeg's libopus wrapper
/// rejects for its default mapping) must give stereo Opus tiers, downmixed at the clients' level, and a six-channel
/// lossless tier, live sonusQuality Opus included; and a CBR MP3 whose library duration is the tag reader's estimate,
/// a few hundred ms short of what decodes, must not fail the duration check.
#[tokio::test]
async fn real_ffmpeg_makes_surround_opus_stereo_and_takes_a_lossy_sources_estimated_duration() {
    let Some(ffmpeg) = local_ffmpeg() else {
        eprintln!("skipping real_ffmpeg test: ffmpeg binary not found");
        return;
    };
    let w = World::new_with_ffmpeg(true, Some(ffmpeg.clone())).await;
    let surround = w.music.join("a/surround.flac");
    ffmpeg_make(
        &ffmpeg,
        "aevalsrc=0.45*sin(2*PI*440*t)|0.45*sin(2*PI*550*t)|0.45*sin(2*PI*660*t)|0.2*sin(2*PI*60*t)|0.45*sin(2*PI*770*t)|0.45*sin(2*PI*880*t):s=48000:d=2:c=5.1(side)",
        &["-c:a", "flac", "-sample_fmt", "s16"],
        &surround,
    );
    let mp3 = w.music.join("a/cbr.mp3");
    ffmpeg_make(&ffmpeg, "sine=frequency=440:sample_rate=44100:duration=2", &["-ac", "2", "-c:a", "libmp3lame", "-b:a", "192k"], &mp3);

    let surround_stamp = w.add_song("s-51", "a/surround.flac", "flac", "flac", 48000, 16, 1500, 2.0, &std::fs::read(&surround).unwrap());
    w.conn().execute("UPDATE media_file SET channels = 6 WHERE id = 's-51'", []).unwrap();
    // 0.3 s short, like the trial's LAME 3.93 MP3s (0.13–0.31 s)
    let mp3_stamp = w.add_song("s-mp3", "a/cbr.mp3", "mp3", "mp3", 44100, 0, 192, 1.7, &std::fs::read(&mp3).unwrap());

    // while its renditions are pending, a sonusQuality Opus stream of the 5.1 song is a live transcode: stereo too,
    // through the same limited downmix
    for target in [format!("/rest/stream?{ALICE}&id=s-51&sonusQuality=high"), format!("/rest/stream?{ALICE}&id=s-51&sonusQuality=normal&timeOffset=1")] {
        let (status, headers, body) = w.get(&target, &[]).await;
        assert_eq!(status, StatusCode::OK, "{target}");
        assert_eq!(headers["x-sonus-quality"], "transcode", "{target}");
        assert_eq!(opus_head_channels(&body), Some(2), "{target}");
        let live = w.dir.join("live.opus");
        std::fs::write(&live, &body).unwrap();
        let peak = true_peak_db(&ffmpeg, &live);
        assert!(peak <= -0.8, "{target}: live downmix true peak {peak:.2} dBTP");
    }

    let worker = w.worker(ffmpeg.clone());
    worker.reconcile().await.unwrap();
    for _ in 0..8 {
        worker.process_round(tokio::time::Instant::now() + Duration::from_secs(60)).await;
        let report = w.renditions.health_report(50, 0).unwrap();
        if report.pending == 0 {
            break;
        }
    }
    let report = w.renditions.health_report(50, 0).unwrap();
    assert_eq!(report.failed, 0, "nothing fails: {report:?}");

    let (rows, track, _) = w.renditions.song_info("s-51", &surround_stamp.version(), "al-1");
    let mut channels: Vec<(String, u8)> = rows.iter().map(|r| (r.tier.as_str().to_string(), r.channels)).collect();
    channels.sort();
    assert_eq!(channels, [("high".to_string(), 2), ("lossless".to_string(), 6), ("normal".to_string(), 2), ("veryHigh".to_string(), 2)], "5.1 song: {rows:?}");
    // the downmix is at unity gain, as the clients downmix the lossless tier: near the stored (six-channel) loudness,
    // not the ~8 dB lower that ffmpeg's scaled-down matrix gives a 16-bit source
    let stored = track.and_then(|t| t.lufs).expect("track loudness measured");
    let opus = rendition_path(&w.renditions_dir, "s-51", &surround_stamp.version(), Tier::High).unwrap();
    let out = std::process::Command::new(&ffmpeg)
        .args(["-nostdin", "-nostats", "-i"])
        .arg(&opus)
        .args(["-af", "ebur128=peak=true", "-f", "null", "-"])
        .output()
        .unwrap();
    let measured = sonus_server::renditions::audio_meta::parse_ebur128(&String::from_utf8_lossy(&out.stderr)).expect("ebur128 summary");
    // about 1.6 dB under from the matrix (EBU R128 weighs surrounds 1.41, the downmix folds them in at 0.5) and about
    // 1.8 dB from the limiter, which these tones keep busy; the 8 dB of a scaled-down matrix stays well outside
    assert!((measured.lufs - stored).abs() < 5.0, "Opus downmix {:.1} LUFS against the source's {stored:.1} LUFS", measured.lufs);
    // its unity-gain downmix peaks near +0.3 dBTP (0.45 + 2 × 0.318 of tones that never peak together): the limiter
    // holds it under -1 dBTP or so, more than a dB from what an unlimited downmix gives, and does not squash it
    let peak_db = 20.0 * measured.peak.log10();
    assert!(peak_db <= -0.8, "Opus downmix true peak {peak_db:.2} dBTP");
    assert!(peak_db >= -2.5, "limited at the peaks, not squashed: {peak_db:.2} dBTP");

    let (rows, _, _) = w.renditions.song_info("s-mp3", &mp3_stamp.version(), "al-1");
    let mut tiers: Vec<&str> = rows.iter().map(|r| r.tier.as_str()).collect();
    tiers.sort();
    assert_eq!(tiers, ["high", "normal"], "MP3 song: {rows:?}");
}

/// DSD64's bit rate, per channel.
const DSD64: u32 = 2_822_400;

/// A DSD64 bit stream of a sine (first-order sigma-delta), `bytes` bytes, the first bit in the high bit (DSDIFF's
/// order, `dsd_msbf`).
fn dsd_sine(freq: f64, amplitude: f64, bytes: usize) -> Vec<u8> {
    let (mut integrator, mut out) = (0.0f64, 0.0f64);
    let mut stream = Vec::with_capacity(bytes);
    for i in 0..bytes {
        let mut byte = 0u8;
        for bit in 0..8 {
            let n = (i * 8 + bit) as f64;
            integrator += amplitude * (2.0 * std::f64::consts::PI * freq * n / f64::from(DSD64)).sin() - out;
            out = if integrator >= 0.0 { 1.0 } else { -1.0 };
            byte = (byte << 1) | u8::from(out > 0.0);
        }
        stream.push(byte);
    }
    stream
}

fn dff_chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut chunk = id.to_vec();
    chunk.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    chunk.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        chunk.push(0);
    }
    chunk
}

/// A stereo DSD64 DSDIFF (`.dff`, uncompressed): ffmpeg reads DSDIFF but cannot write it (no DSD encoder, no DSDIFF
/// muxer in n7.1.5), so it is put together here. Samples interleave byte by byte, high bit first.
fn dff_file(left: &[u8], right: &[u8]) -> Vec<u8> {
    let mut prop = b"SND ".to_vec();
    prop.extend(dff_chunk(b"FS  ", &DSD64.to_be_bytes()));
    prop.extend(dff_chunk(b"CHNL", b"\x00\x02SLFTSRGT"));
    prop.extend(dff_chunk(b"CMPR", b"DSD \x0enot compressed\x00")); // a pstring, padded to even within the chunk
    let samples: Vec<u8> = left.iter().zip(right).flat_map(|(l, r)| [*l, *r]).collect();
    let mut body = b"DSD ".to_vec();
    body.extend(dff_chunk(b"FVER", &[1, 5, 0, 0]));
    body.extend(dff_chunk(b"PROP", &prop));
    body.extend(dff_chunk(b"DSD ", &samples));
    let mut file = b"FRM8".to_vec();
    file.extend_from_slice(&(body.len() as u64).to_be_bytes());
    file.extend(body);
    file
}

/// The same samples as a DSF (`.dsf`): each channel in 4096-byte blocks, the first bit in the low bit.
fn dsf_file(left: &[u8], right: &[u8]) -> Vec<u8> {
    const BLOCK: usize = 4096;
    assert!(left.len() == right.len() && left.len() % BLOCK == 0, "whole blocks, so there is no padding to trim");
    let data_len = (left.len() * 2) as u64;
    let mut file = b"DSD ".to_vec();
    file.extend_from_slice(&28u64.to_le_bytes());
    file.extend_from_slice(&(28 + 52 + 12 + data_len).to_le_bytes());
    file.extend_from_slice(&0u64.to_le_bytes()); // no metadata
    file.extend_from_slice(b"fmt ");
    file.extend_from_slice(&52u64.to_le_bytes());
    for field in [1u32, 0, 2, 2, DSD64, 1] {
        // version, DSD raw, stereo, two channels, sampling frequency, one bit
        file.extend_from_slice(&field.to_le_bytes());
    }
    file.extend_from_slice(&((left.len() * 8) as u64).to_le_bytes());
    file.extend_from_slice(&(BLOCK as u32).to_le_bytes());
    file.extend_from_slice(&0u32.to_le_bytes());
    file.extend_from_slice(b"data");
    file.extend_from_slice(&(12 + data_len).to_le_bytes());
    for (l, r) in left.chunks(BLOCK).zip(right.chunks(BLOCK)) {
        file.extend(l.iter().map(|b| b.reverse_bits()));
        file.extend(r.iter().map(|b| b.reverse_bits()));
    }
    file
}

/// The share of a signal's power at one frequency (Goertzel over the whole signal): about 1 for a pure tone there.
fn tone_share(samples: &[f64], freq: f64, rate: f64) -> f64 {
    let coeff = 2.0 * (2.0 * std::f64::consts::PI * freq / rate).cos();
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for x in samples {
        let s0 = x + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    let power_at = s1 * s1 + s2 * s2 - coeff * s1 * s2;
    let energy: f64 = samples.iter().map(|x| x * x).sum();
    2.0 * power_at / (samples.len() as f64 * energy)
}

/// Owner's decision 7: with the overlay, the frozen Go answers a DFF song's content type as `audio/x-dff` (measured),
/// and so must the gateway, itself, not by handing the song to Navidrome: in its lists and for the raw file. Needs no
/// ffmpeg, so CI runs it.
#[tokio::test]
async fn the_gateway_answers_a_dff_song_itself() {
    let w = World::new(true).await;
    let (left, right) = (dsd_sine(1000.0, 0.5, 4096), dsd_sine(1500.0, 0.5, 4096));
    let dff = dff_file(&left, &right);
    let secs = (4096 * 8) as f64 / f64::from(DSD64);
    w.add_song("s-dff", "d/dsdiff.dff", "dff", "", i64::from(DSD64), 1, 5644, secs, &dff);

    // Navidrome, the test's upstream, would answer without a song: the song here is the gateway's own answer
    let (status, _, body) = w.get(&format!("/rest/getSong?{ALICE}&id=s-dff"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    let song: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(song["subsonic-response"]["song"]["contentType"], "audio/x-dff", "{song}");
    assert_eq!(song["subsonic-response"]["song"]["suffix"], "dff", "{song}");
    let (status, _, body) = w.get(&format!("/rest/getAlbum?{ALICE}&id=al-1"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    let album: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(album["subsonic-response"]["album"]["song"][0]["contentType"], "audio/x-dff", "{album}");
    let (status, headers, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-dff&format=raw"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "audio/x-dff");
    assert!(body == dff, "the original DFF, byte for byte");
}

/// Owner's decision 7 (2026-11-30): the frozen Go imports DFF through a `mime_types.yaml` overlay, and the gateway
/// must then answer for DFF songs as for DSF ones. A DFF song (as Go stores it: no codec, 1 bit, 5644 kbps) is
/// served raw as `audio/x-dff` by the gateway itself, transcoded live while its renditions are pending, and given
/// the same four renditions as a DSF song holding the same DSD bits: the same 88.2 kHz / 24-bit FLAC, sample for
/// sample (STREAMINFO's MD5), and the same loudness.
#[tokio::test]
async fn real_ffmpeg_makes_a_dff_songs_renditions_as_a_dsf_songs() {
    let Some(ffmpeg) = local_ffmpeg() else {
        eprintln!("skipping real_ffmpeg test: ffmpeg binary not found");
        return;
    };
    let w = World::new_with_ffmpeg(true, Some(ffmpeg.clone())).await;
    let bytes = 4096 * 172; // about 2 s of DSD64 per channel
    let (left, right) = (dsd_sine(1000.0, 0.5, bytes), dsd_sine(1500.0, 0.5, bytes));
    let (dff, dsf) = (dff_file(&left, &right), dsf_file(&left, &right));
    let secs = (bytes * 8) as f64 / f64::from(DSD64);
    let dff_stamp = w.add_song("s-dff", "d/dsdiff.dff", "dff", "", i64::from(DSD64), 1, 5644, secs, &dff);
    let dsf_stamp = w.add_song("s-dsf", "d/dsd.dsf", "dsf", "", i64::from(DSD64), 1, 5645, secs, &dsf);

    // (how the gateway answers for a DFF song without ffmpeg: `the_gateway_answers_a_dff_song_itself`)
    // while its renditions are pending, a sonusQuality stream is a live Opus transcode of the DFF itself
    let (status, headers, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-dff&sonusQuality=high"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-sonus-quality"], "transcode");
    assert_eq!(opus_head_channels(&body), Some(2));

    let worker = w.worker(ffmpeg.clone());
    worker.reconcile().await.unwrap();
    // a DSD song's loudness is measured from its FLAC, in a round after the renditions
    let measured = |id: &str, stamp: &Stamp| w.renditions.song_info(id, &stamp.version(), "al-1").1.and_then(|t| t.lufs).is_some();
    for _ in 0..12 {
        worker.process_round(tokio::time::Instant::now() + Duration::from_secs(60)).await;
        if w.renditions.health_report(50, 0).unwrap().pending == 0 && measured("s-dff", &dff_stamp) && measured("s-dsf", &dsf_stamp) {
            break;
        }
    }
    let report = w.renditions.health_report(50, 0).unwrap();
    assert_eq!((report.failed, report.pending), (0, 0), "{report:?}");

    let mut made = Vec::new();
    for (id, stamp) in [("s-dff", &dff_stamp), ("s-dsf", &dsf_stamp)] {
        let (rows, track, _) = w.renditions.song_info(id, &stamp.version(), "al-1");
        let mut tiers: Vec<&str> = rows.iter().map(|r| r.tier.as_str()).collect();
        tiers.sort();
        assert_eq!(tiers, ["high", "lossless", "normal", "veryHigh"], "{id}: {rows:?}");
        let lossless = rows.iter().find(|r| r.tier == Tier::Lossless).unwrap();
        assert_eq!((lossless.sample_rate, lossless.bit_depth, lossless.channels), (88_200, 24, 2), "{id}: DSD to 88.2 kHz / 24-bit");
        let lufs = track.and_then(|t| t.lufs).unwrap_or_else(|| panic!("{id}: loudness measured"));
        assert!((-30.0..-3.0).contains(&lufs), "{id}: {lufs} LUFS");
        let flac = std::fs::read(rendition_path(&w.renditions_dir, id, &stamp.version(), Tier::Lossless).unwrap()).unwrap();
        assert_eq!(&flac[0..4], b"fLaC");
        let md5 = flac[8 + 18..8 + 34].to_vec(); // STREAMINFO's MD5 of the decoded samples
        assert!(md5.iter().any(|b| *b != 0), "{id}: the encoder wrote an MD5");
        made.push((lossless.total_samples, lufs, md5));
    }
    let (dff_made, dsf_made) = (&made[0], &made[1]);
    let expected_samples = (bytes as u64 * 8) * 88_200 / u64::from(DSD64);
    assert!(dff_made.0.abs_diff(expected_samples) <= 2, "DFF: {} samples, {expected_samples} expected", dff_made.0);
    assert_eq!(dff_made.0, dsf_made.0, "the same length as the DSF's");
    assert!((dff_made.1 - dsf_made.1).abs() < 0.05, "loudness: DFF {} against DSF {} LUFS", dff_made.1, dsf_made.1);
    assert_eq!(dff_made.2, dsf_made.2, "the same DSD bits decode to the same samples in either container");
    // on its own, too: the DFF's FLAC is the 1 kHz tone on the left and the 1.5 kHz one on the right (a wrong bit
    // order or a swapped channel would fail here even if both writers made the same mistake)
    let flac = rendition_path(&w.renditions_dir, "s-dff", &dff_stamp.version(), Tier::Lossless).unwrap();
    let pcm = std::process::Command::new(&ffmpeg)
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(&flac)
        .args(["-f", "s32le", "-acodec", "pcm_s32le", "-"])
        .output()
        .unwrap()
        .stdout;
    let (left, right): (Vec<f64>, Vec<f64>) = pcm
        .chunks_exact(8)
        .map(|frame| {
            let s = |b: &[u8]| f64::from(i32::from_le_bytes(b.try_into().unwrap())) / f64::from(i32::MAX);
            (s(&frame[..4]), s(&frame[4..]))
        })
        .unzip();
    assert_eq!(left.len() as u64, dff_made.0);
    for (channel, samples, tone, other) in [("left", &left, 1000.0, 1500.0), ("right", &right, 1500.0, 1000.0)] {
        let (at_tone, at_other) = (tone_share(samples, tone, 88_200.0), tone_share(samples, other, 88_200.0));
        assert!(at_tone > 0.9 && at_other < 0.01, "{channel}: {:.3} of its power at {tone} Hz, {:.4} at {other} Hz", at_tone, at_other);
    }

    // and a lossless stream of the DFF is now its FLAC rendition
    let (status, headers, _) = w.get(&format!("/rest/stream?{ALICE}&id=s-dff&sonusQuality=lossless"), &[("Range", "bytes=0-3")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(headers["x-sonus-quality"], "lossless");
    assert_eq!(headers[header::CONTENT_TYPE], "audio/flac");
    assert_eq!(headers["x-sonus-sample-rate"], "88200");
    assert_eq!(headers["x-sonus-bit-depth"], "24");
}

#[tokio::test]
async fn renditions_disabled_handles_sonus_quality_safely() {
    let w = World::new(false).await;
    let flac_orig = b"ORIGINAL-FLAC-DISABLED-MODE";
    w.add_song("s-off", "a/off.flac", "flac", "flac", 44100, 16, 1000, 10.0, flac_orig);

    for q in ["lossless", "high", "original"] {
        let (status, headers, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-off&sonusQuality={q}"), &[]).await;
        assert_eq!((status, body.as_slice()), (StatusCode::OK, flac_orig.as_slice()), "{q}");
        assert_eq!(headers["x-sonus-quality"], "original");
    }
    let (status, _, body) = w.get(&format!("/rest/getSonusRenditions?{ALICE}&id=s-off"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["subsonic-response"]["sonusRenditions"]["enabled"], false);
    assert_eq!(json["subsonic-response"]["sonusRenditions"]["songs"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn rendition_etag_head_preconditions_range_and_cors() {
    let w = World::new(true).await;
    let orig = b"ORIGINAL-FLAC-BYTES-0123456789";
    let stamp = w.add_song("s-et", "a/et.flac", "flac", "flac", 44100, 16, 1000, 10.0, orig);
    let rendition = b"fLaC-RENDITION-PAYLOAD-FOR-ETAG-AND-RANGE-TESTS-0123456789";
    w.seed_ready_rendition("s-et", &stamp.version(), Tier::Lossless, 44100, 16, 441_000, rendition);
    let rend_path = rendition_path(&w.renditions_dir, "s-et", &stamp.version(), Tier::Lossless).unwrap();
    let rend_stamp = Stamp::of(&rend_path).unwrap();
    let url = format!("/rest/stream?{ALICE}&id=s-et&sonusQuality=lossless");
    let expected_etag = format!("\"{}-lossless-{}\"", stamp.version(), rend_stamp.version());
    let orig_etag = format!("\"{}-original\"", stamp.version());

    // 1. HEAD returns metadata + strong ETag (including rendition file stamp) and empty body
    let (status, headers, body) = w.head(&url, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.is_empty());
    assert_eq!(headers[header::ETAG], expected_etag.as_str());
    assert_eq!(headers[header::CONTENT_LENGTH], rendition.len().to_string().as_str());
    assert!(headers.get(header::ACCESS_CONTROL_EXPOSE_HEADERS).is_none(), "no Origin -> no CORS expose header");

    // 2. With Origin, Access-Control-Expose-Headers merges Navidrome's headers and X-Sonus-* headers
    let (status, headers, _) = w.head(&url, &[("Origin", "https://app.example")]).await;
    assert_eq!(status, StatusCode::OK);
    let exposed = headers[header::ACCESS_CONTROL_EXPOSE_HEADERS].to_str().unwrap();
    for needed in ["X-Content-Duration", "X-Total-Count", "X-Nd-Authorization", "X-Sonus-Quality", "X-Sonus-Format", "X-Sonus-Bit-Rate"] {
        assert!(exposed.contains(needed), "missing {needed} in {exposed}");
    }

    // 3. If-Range matching strong ETag -> 206 Partial Content
    let (status, headers, body) = w.get(&url, &[("Range", "bytes=5-14"), ("If-Range", &expected_etag)]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body.as_slice(), &rendition[5..15]);
    assert_eq!(headers[header::ETAG], expected_etag.as_str());

    // 4. If-Range carrying the original's ETag (a FLAC begun before its rendition was ready, or outside the home) -> the
    //    original goes on, under its own ETag (never splices original + rendition!)
    let (status, headers, body) = w.get(&url, &[("Range", "bytes=5-14"), ("If-Range", &orig_etag)]).await;
    assert_eq!((status, body.as_slice()), (StatusCode::PARTIAL_CONTENT, &orig[5..15]));
    assert_eq!((headers[header::ETAG].to_str().unwrap(), headers["x-sonus-quality"].to_str().unwrap()), (orig_etag.as_str(), "original"));
    //    ... but one of another version of the file -> 200 OK full rendition
    let (status, headers, body) = w.get(&url, &[("Range", "bytes=5-14"), ("If-Range", "\"0123456789abcdef-original\"")]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_slice(), rendition.as_slice());
    assert_eq!(headers[header::ETAG], expected_etag.as_str());

    // 4b. Date-based If-Range on sonusQuality URL is rejected as mismatch -> 200 OK full rendition (review2 2.4)
    let last_mod = headers[header::LAST_MODIFIED].to_str().unwrap().to_string();
    let (status, _, body) = w.get(&url, &[("Range", "bytes=5-14"), ("If-Range", &last_mod)]).await;
    assert_eq!(status, StatusCode::OK, "date-based If-Range must never splice representations on sonusQuality URLs");
    assert_eq!(body.as_slice(), rendition.as_slice());

    // 4c. Regenerating the rendition file for the same source version produces a NEW ETag
    let rendition_v2 = b"fLaC-REGENERATED-RENDITION-WITH-DIFFERENT-SIZE-0123456789ABCDEF";
    w.seed_ready_rendition("s-et", &stamp.version(), Tier::Lossless, 44100, 16, 441_000, rendition_v2);
    let (status, headers_v2, _) = w.head(&url, &[]).await;
    assert_eq!(status, StatusCode::OK);
    let etag_v2 = headers_v2[header::ETAG].to_str().unwrap().to_string();
    assert_ne!(etag_v2, expected_etag, "regenerated rendition must not reuse old ETag");
    // Restore v1 for remaining assertions
    w.seed_ready_rendition("s-et", &stamp.version(), Tier::Lossless, 44100, 16, 441_000, rendition);
    let rend_stamp = Stamp::of(&rend_path).unwrap();
    let expected_etag = format!("\"{}-lossless-{}\"", stamp.version(), rend_stamp.version());

    // 5. If-Match mismatch -> 412; match -> 200
    let (status, _, _) = w.get(&url, &[("If-Match", &orig_etag)]).await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    let (status, _, body) = w.get(&url, &[("If-Match", &expected_etag)]).await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, rendition.as_slice()));

    // 6. If-None-Match match -> 304 Not Modified with empty body
    let (status, headers, body) = w.get(&url, &[("If-None-Match", &expected_etag)]).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());
    assert_eq!(headers[header::ETAG], expected_etag.as_str());

    // 7. Out-of-bounds Range -> 416 Range Not Satisfiable
    let (status, headers, _) = w.get(&url, &[("Range", "bytes=99999-")]).await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(headers[header::CONTENT_RANGE], format!("bytes */{}", rendition.len()).as_str());

    // 8. Multi-range on rendition is answered self-contained (200 full rendition, NEVER delegated to Navidrome!)
    let (status, headers, body) = w.get(&url, &[("Range", "bytes=0-3, 10-13")]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_slice(), rendition.as_slice());
    assert_eq!(headers["x-sonus-quality"], "lossless");
}

#[tokio::test]
async fn modified_source_never_serves_stale_rendition_and_defers_until_reconcile() {
    let w = World::new(true).await;
    let orig_v1 = b"VERSION-ONE-FLAC-BYTES";
    let stamp_v1 = w.add_song("s-mod", "a/mod.flac", "flac", "flac", 44100, 16, 1000, 10.0, orig_v1);
    let rend_v1 = b"fLaC-VERSION-ONE-RENDITION";
    w.seed_ready_rendition("s-mod", &stamp_v1.version(), Tier::Lossless, 44100, 16, 441_000, rend_v1);
    let worker = w.worker(PathBuf::from("nonexistent-ffmpeg"));
    worker.reconcile().await.unwrap();

    // Plant a genuine orphan rendition file (matching shard + filename format) and a foreign file
    let orphan = w.renditions_dir.join("zz").join("zz-orphan_0000000000000000_high.ogg");
    let foreign = w.renditions_dir.join("zz").join("orphan_0000000000000000_high.ogg");
    std::fs::create_dir_all(orphan.parent().unwrap()).unwrap();
    std::fs::write(&orphan, b"stale-orphan").unwrap();
    std::fs::write(&foreign, b"foreign-wrong-shard").unwrap();

    // Modify the source file on disk -> version changes from v1 to v2
    let orig_v2 = b"VERSION-TWO-DIFFERENT-SIZE-FLAC-BYTES-LONGER";
    std::fs::write(w.music.join("a/mod.flac"), orig_v2).unwrap();
    let stamp_v2 = Stamp::of(&w.music.join("a/mod.flac")).unwrap();
    assert_ne!(stamp_v1.version(), stamp_v2.version());

    // Immediate stream MUST NOT serve stale v1 rendition; serves v2 original with v2 ETag
    let (status, headers, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-mod&sonusQuality=lossless"), &[]).await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, orig_v2.as_slice()));
    assert_eq!(headers["x-sonus-quality"], "original");
    assert_eq!(headers[header::ETAG], format!("\"{}-original\"", stamp_v2.version()).as_str());

    // Worker process_round before reconcile sees version mismatch BEFORE spawning ffmpeg, defers stale v1 rows
    // with failures=0 (no re-encode loop!)
    worker.process_round(tokio::time::Instant::now() + Duration::from_secs(10)).await;
    let v1_high = w.ledger.get("s-mod", &stamp_v1.version(), Tier::High).unwrap().unwrap();
    assert_eq!(v1_high.failures, 0, "stale version mismatch should defer without counting failures");
    assert!(v1_high.next_try > w.clock.lock().unwrap().timestamp(), "stale row should be deferred until reconcile");

    // Reconcile adds v2 pending, marks v1 lossless deleting, and records (does NOT immediately delete) the orphan
    let counts = worker.reconcile().await.unwrap();
    assert!(counts.added >= 4);
    assert!(orphan.is_file(), "reconcile must hold orphan for the 7-day grace window");
    assert!(foreign.is_file(), "foreign file with mismatched shard must never be touched");
    assert_eq!(w.ledger.get("s-mod", &stamp_v1.version(), Tier::Lossless).unwrap().unwrap().state, State::Deleting);
    assert_eq!(w.ledger.get("s-mod", &stamp_v2.version(), Tier::Lossless).unwrap().unwrap().state, State::Pending);

    // Past the 7-day grace window: the real orphan is deleted, the foreign file stays untouched, and v1 stays while
    // replacement v2 is still pending!
    *w.clock.lock().unwrap() += chrono::Duration::seconds(10 * DAY);
    worker.delete_due().await;
    assert!(!orphan.exists(), "genuine orphan rendition is removed after 7-day grace");
    assert!(foreign.is_file(), "foreign file must remain untouched even past grace");
    let p_v1 = rendition_path(&w.renditions_dir, "s-mod", &stamp_v1.version(), Tier::Lossless).unwrap();
    assert!(p_v1.is_file(), "old version stays on disk while new version is pending");
}

#[tokio::test]
async fn orphan_cleanup_preserves_foreign_files_symlinks_case_shards_and_honors_grace_and_brake() {
    let w = World::new(true).await;
    let worker = w.worker(PathBuf::from("nonexistent-ffmpeg"));

    // Two songs whose shard prefixes differ only in ASCII case ("aB" vs "AB"): must NEVER orphan each other
    let s1 = w.add_song("aB1", "a/ab1.flac", "flac", "flac", 44100, 16, 1000, 10.0, b"flac-ab1");
    let s2 = w.add_song("AB2", "a/ab2.flac", "flac", "flac", 44100, 16, 1000, 10.0, b"flac-ab2");
    w.seed_ready_rendition("aB1", &s1.version(), Tier::Lossless, 44100, 16, 441_000, b"fLaC-ab1");
    w.seed_ready_rendition("AB2", &s2.version(), Tier::Lossless, 44100, 16, 441_000, b"fLaC-ab2");
    let p_s1 = rendition_path(&w.renditions_dir, "aB1", &s1.version(), Tier::Lossless).unwrap();
    let p_s2 = rendition_path(&w.renditions_dir, "AB2", &s2.version(), Tier::Lossless).unwrap();

    // Foreign files at depth 1, depth 2 (wrong names/exts/versions/shards), depth 3, and foreign .part files
    let foreign_paths = [
        w.renditions_dir.join("navidrome.db"),
        w.renditions_dir.join("ab1_0123456789abcdef_high.ogg"), // depth 1, not depth 2
        w.renditions_dir.join("aB").join("cover.jpg"),
        w.renditions_dir.join("aB").join("original.flac"),
        w.renditions_dir.join("aB").join("aB9_nothex16_high.ogg"),
        w.renditions_dir.join("aB").join("aB9_0123456789abcdef_lossless.ogg"), // wrong extension for lossless
        w.renditions_dir.join("aB").join("aB9_0123456789ABCDEF_high.ogg"),     // uppercase hex rejected
        w.renditions_dir.join("aB").join("zz9_0123456789abcdef_high.ogg"),     // wrong shard
        w.renditions_dir.join("aB").join("sub").join("aB9_0123456789abcdef_high.ogg"), // depth 3
        w.renditions_dir.join("aB").join("user-download.part"),
        w.renditions_dir.join("foreign.part"),
    ];
    for p in &foreign_paths {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"keep-me").unwrap();
    }

    // Genuine leftover worker .part file at depth 2 SHOULD be removed by cleanup_part_files
    let worker_part = w.renditions_dir.join("aB").join("aB9_0123456789abcdef_high.ogg.0123456789abcdef.part");
    std::fs::write(&worker_part, b"tmp-part").unwrap();

    // Outside directory containing a file matching the exact rendition pattern, linked into renditions_dir via symlink
    let outside = w.dir.join("outside-music");
    std::fs::create_dir_all(&outside).unwrap();
    let outside_dir_target = outside.join("ln1_0123456789abcdef_high.ogg");
    let outside_dir_part = outside.join("ln1_0123456789abcdef_high.ogg.0123456789abcdef.part");
    let outside_file_target = outside.join("real-song.flac");
    std::fs::write(&outside_dir_target, b"do-not-delete-via-dir-link").unwrap();
    std::fs::write(&outside_dir_part, b"do-not-delete-part-via-dir-link").unwrap();
    std::fs::write(&outside_file_target, b"do-not-delete-via-file-link").unwrap();

    let dir_link = w.renditions_dir.join("ln");
    let file_link_dir = w.renditions_dir.join("fl");
    std::fs::create_dir_all(&file_link_dir).unwrap();
    let file_link = file_link_dir.join("fl1_0123456789abcdef_lossless.flac");

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, &dir_link).unwrap();
        std::os::unix::fs::symlink(&outside_file_target, &file_link).unwrap();
    }
    #[cfg(windows)]
    {
        let dir_linked = std::os::windows::fs::symlink_dir(&outside, &dir_link).is_ok();
        if !dir_linked {
            // Directory junctions work without admin/Developer Mode and report is_symlink() via symlink_metadata
            let _ = std::process::Command::new("cmd").args(["/C", "mklink", "/J", dir_link.to_str().unwrap(), outside.to_str().unwrap()]).output();
        }
        let _ = std::os::windows::fs::symlink_file(&outside_file_target, &file_link);
    }

    // Startup .part cleanup removes only exact worker .part files, never foreign .part or symlinked dirs
    sonus_server::renditions::worker::cleanup_part_files(&w.renditions_dir);
    assert!(!worker_part.exists(), "worker .part file at depth 2 is cleaned up");
    assert!(outside_dir_part.is_file(), "part file behind symlinked directory must stay untouched");

    // Plant 25 genuine orphan rendition files (>20 songs and >10%) to test both grace period and deletion brake
    let mut orphan_files = Vec::new();
    for i in 0..25 {
        let id = format!("or{i:02}");
        let p = rendition_path(&w.renditions_dir, &id, "0123456789abcdef", Tier::High).unwrap();
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"orphan-rendition").unwrap();
        orphan_files.push(p);
    }

    // Reconcile records orphans without deleting them; case-different shards are NOT orphaned
    worker.reconcile().await.unwrap();
    assert_eq!(w.ledger.all_orphans().unwrap().len(), 25);
    assert!(p_s1.is_file() && p_s2.is_file(), "case-different shard renditions must remain intact");

    // 6 days later (within 7-day grace): nothing deleted
    *w.clock.lock().unwrap() += chrono::Duration::seconds(6 * DAY);
    worker.delete_due().await;
    assert!(orphan_files.iter().all(|p| p.is_file()), "orphans stay during 7-day grace");

    // 10 days later (past grace): deletion brake holds all 25 orphans (>20 songs & >10%)!
    *w.clock.lock().unwrap() += chrono::Duration::seconds(4 * DAY);
    worker.delete_due().await;
    assert!(orphan_files.iter().all(|p| p.is_file()), "deletion brake holds >20 orphan songs");

    // Release deletion brake -> all 25 genuine orphans removed, while EVERY foreign file, symlink target, and
    // case-different shard rendition remains intact!
    let now = w.clock.lock().unwrap().timestamp();
    w.ledger.set_note(RELEASED_NOTE, &now.to_string()).unwrap();
    worker.delete_due().await;
    assert!(orphan_files.iter().all(|p| !p.exists()), "genuine orphans removed after grace + brake release");
    assert_eq!(w.ledger.all_orphans().unwrap().len(), 0);
    assert!(p_s1.is_file() && p_s2.is_file(), "tracked case-different shard renditions untouched");
    for p in &foreign_paths {
        assert!(p.is_file(), "foreign file must never be deleted: {}", p.display());
    }
    assert!(outside_dir_target.is_file(), "target behind symlinked dir must never be deleted");
    assert!(outside_file_target.is_file(), "target behind symlinked file must never be deleted");
    if std::fs::symlink_metadata(&file_link).is_ok() {
        assert!(std::fs::symlink_metadata(&file_link).unwrap().file_type().is_symlink(), "file symlink itself must stay");
    }
}

#[tokio::test]
async fn wma_serves_high_opus_and_aac_m4a_generates_lossy_tiers_only() {
    let w = World::new(true).await;
    let wma_orig = b"RAW-WMA-UNPLAYABLE-BYTES";
    let wma_stamp = w.add_song("s-wma", "a/old.wma", "wma", "wmav2", 44100, 16, 128, 10.0, wma_orig);
    let aac_stamp = w.add_song("s-aac", "a/pop.m4a", "m4a", "aac", 44100, 16, 128, 10.0, b"AAC-M4A-BYTES");
    let alac_stamp = w.add_song("s-alac", "a/hi.m4a", "m4a", "alac", 44100, 16, 950, 10.0, b"ALAC-M4A-BYTES");

    let worker = w.worker(PathBuf::from("nonexistent-ffmpeg"));
    worker.reconcile().await.unwrap();

    // AAC m4a (even with bit_depth=16!) must ONLY get High + Normal (never lossless FLAC)
    assert!(w.ledger.get("s-aac", &aac_stamp.version(), Tier::Lossless).unwrap().is_none());
    assert!(w.ledger.get("s-aac", &aac_stamp.version(), Tier::VeryHigh).unwrap().is_none());
    assert!(w.ledger.get("s-aac", &aac_stamp.version(), Tier::High).unwrap().is_some());
    assert!(w.ledger.get("s-aac", &aac_stamp.version(), Tier::Normal).unwrap().is_some());

    // ALAC m4a gets all 4 tiers
    assert!(w.ledger.get("s-alac", &alac_stamp.version(), Tier::Lossless).unwrap().is_some());

    // Legacy Navidrome DB rows where codec is empty on .m4a: high bitrate (>=400 kbps) -> ALAC (4 tiers), low -> AAC (2 tiers)
    let legacy_alac = w.add_song("s-alac-legacy", "a/legacy-alac.m4a", "m4a", "", 44100, 16, 920, 10.0, b"LEGACY-ALAC");
    let legacy_aac = w.add_song("s-aac-legacy", "a/legacy-aac.m4a", "m4a", "", 44100, 16, 256, 10.0, b"LEGACY-AAC");
    worker.reconcile().await.unwrap();
    assert!(w.ledger.get("s-alac-legacy", &legacy_alac.version(), Tier::Lossless).unwrap().is_some());
    assert!(w.ledger.get("s-aac-legacy", &legacy_aac.version(), Tier::Lossless).unwrap().is_none());
    assert!(w.ledger.get("s-aac-legacy", &legacy_aac.version(), Tier::High).unwrap().is_some());

    // Requesting a pending song bumps it ahead of lexicographically earlier songs in the worker's queue
    let urgent_stamp = w.add_song("zz-urgent", "a/urgent.flac", "flac", "flac", 44100, 16, 1000, 10.0, b"URGENT-FLAC");
    worker.reconcile().await.unwrap();
    let _ = w.get(&format!("/rest/stream?{ALICE}&id=zz-urgent&sonusQuality=high"), &[]).await;
    let picked = w.ledger.pending_renditions_prioritized(i64::MAX, 4, &w.renditions.priority.snapshot()).unwrap();
    assert_eq!(picked[0].song_id, "zz-urgent", "requested pending song must jump to front of worker queue");
    let _ = urgent_stamp;

    // WMA with ready `high` Opus serves `high` Opus when asked for `lossless` or `veryHigh` (never raw WMA!)
    let wma_opus = b"OggS-WMA-HIGH-OPUS-160";
    w.seed_ready_rendition("s-wma", &wma_stamp.version(), Tier::High, 48000, 0, 480_000, wma_opus);
    for q in ["lossless", "veryHigh", "high"] {
        let (status, headers, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-wma&sonusQuality={q}"), &[]).await;
        assert_eq!((status, body.as_slice()), (StatusCode::OK, wma_opus.as_slice()), "{q}");
        assert_eq!(headers[header::CONTENT_TYPE], "audio/ogg");
        assert_eq!(headers["x-sonus-quality"], "high");
        assert_eq!(headers["x-sonus-format"], "opus");
    }
}

#[tokio::test]
async fn low_disk_space_pauses_generation_and_album_loudness_recomputes() {
    let w = World::new(true).await;
    let stamp1 = w.add_song("s-d1", "a/d1.flac", "flac", "flac", 44100, 16, 1000, 100.0, b"flac1");
    let stamp2 = w.add_song("s-d2", "a/d2.flac", "flac", "flac", 44100, 16, 1000, 300.0, b"flac2");

    let mut worker = Arc::try_unwrap(w.worker(PathBuf::from("nonexistent-ffmpeg"))).ok().unwrap();
    worker.min_free_bytes = u64::MAX; // guaranteed above available disk space
    let worker = Arc::new(worker);
    worker.reconcile().await.unwrap();
    let worked = worker.process_round(tokio::time::Instant::now() + Duration::from_secs(10)).await;
    assert!(!worked, "low disk space must pause generation");
    let row = w.ledger.get("s-d1", &stamp1.version(), Tier::Lossless).unwrap().unwrap();
    assert_eq!((row.state, row.failures), (State::Pending, 0), "pausing must not mark rows failed");

    // Album loudness recomputes as tracks are measured and updated
    w.ledger.record_track_loudness("s-d1", &stamp1.version(), "al-1", -10.0, 0.90, 1_700_000_000).unwrap();
    let a1 = w.ledger.get_album_loudness("al-1").unwrap().unwrap();
    assert!((a1.lufs - (-10.0)).abs() < 1e-6 && a1.track_count == 1);

    w.ledger.record_track_loudness("s-d2", &stamp2.version(), "al-1", -16.0, 0.96, 1_700_000_001).unwrap();
    let a2 = w.ledger.get_album_loudness("al-1").unwrap().unwrap();
    assert_eq!(a2.track_count, 2);
    assert!((a2.peak - 0.96).abs() < 1e-6);
    assert!(a2.lufs < -12.0 && a2.lufs > -15.0, "weighted mean lufs={}", a2.lufs);

    // Re-measuring track 1 updates album loudness cleanly
    w.ledger.record_track_loudness("s-d1", &stamp1.version(), "al-1", -14.0, 0.85, 1_700_000_002).unwrap();
    let a3 = w.ledger.get_album_loudness("al-1").unwrap().unwrap();
    assert!(a3.lufs < a2.lufs, "quieter track 1 lowers album loudness: {} vs {}", a3.lufs, a2.lufs);
}

#[tokio::test]
async fn songs_that_change_album_take_their_loudness_along() {
    let w = World::new(true).await;
    let worker = w.worker(PathBuf::from("nonexistent-ffmpeg"));
    let mut versions = std::collections::HashMap::new();
    for (id, duration) in [("s-a1", 100.0), ("s-a2", 300.0), ("s-b1", 200.0), ("s-late", 50.0), ("s-back", 80.0)] {
        let stamp = w.add_song(id, &format!("m/{id}.mp3"), "mp3", "mp3", 44100, 0, 320, duration, id.as_bytes());
        w.seed_ready_rendition(id, &stamp.version(), Tier::High, 48000, 0, 480_000, b"ogg-high");
        w.seed_ready_rendition(id, &stamp.version(), Tier::Normal, 48000, 0, 480_000, b"ogg-normal");
        versions.insert(id, stamp.version());
    }
    let to_album = |ids: &str, album: &str| w.conn().execute(&format!("UPDATE media_file SET album_id = '{album}' WHERE id IN ({ids})"), []).unwrap();
    let album = |id: &str| w.ledger.get_album_loudness(id).unwrap().map(|a| (a.track_count, (a.lufs * 100.0).round() / 100.0, a.peak));
    let measure = |id: &str, album: &str, lufs: f64, peak: f64| w.ledger.record_track_loudness(id, &versions[id], album, lufs, peak, 1_700_000_000).unwrap();
    // energy, weighted by duration, as the ledger combines it
    let mix = |tracks: &[(f64, f64)]| {
        let (energy, weight) = tracks.iter().fold((0.0, 0.0), |(e, w), (duration, lufs)| (e + 10f64.powf(lufs / 10.0) * duration, w + duration));
        (10.0 * (energy / weight).log10() * 100.0).round() / 100.0
    };
    to_album("'s-b1'", "al-2");
    worker.reconcile().await.unwrap();
    measure("s-a1", "al-1", -10.0, 0.9);
    measure("s-a2", "al-1", -16.0, 0.8);
    measure("s-back", "al-1", -20.0, 0.5);
    measure("s-b1", "al-2", -12.0, 0.7);
    assert_eq!(album("al-1"), Some((3, mix(&[(100.0, -10.0), (300.0, -16.0), (80.0, -20.0)]), 0.9)));

    // a full scan joins the two albums, one song (not measured yet) with them; the files are the same
    to_album("'s-a1', 's-late'", "al-2");
    let counts = worker.reconcile().await.unwrap();
    assert_eq!((counts.added, counts.gone), (0, 0), "nothing is made again");
    assert_eq!(album("al-1"), Some((2, mix(&[(300.0, -16.0), (80.0, -20.0)]), 0.8)), "the album it left");
    assert_eq!(album("al-2"), Some((1, -12.0, 0.7)), "the album it joined waits for the song not measured yet");
    measure("s-late", "al-2", -8.0, 0.95);
    assert_eq!(album("al-2"), Some((3, mix(&[(200.0, -12.0), (100.0, -10.0), (50.0, -8.0)]), 0.95)), "all three");

    // a song gone for a while comes back in the other album; an album all songs left has no loudness
    w.conn().execute("UPDATE media_file SET missing = 1 WHERE id = 's-back'", []).unwrap();
    worker.reconcile().await.unwrap();
    assert_eq!(album("al-1"), Some((1, -16.0, 0.8)), "without the one that is gone");
    w.conn().execute("UPDATE media_file SET missing = 0 WHERE id = 's-back'", []).unwrap();
    to_album("'s-back', 's-a2'", "al-2");
    worker.reconcile().await.unwrap();
    assert_eq!(album("al-1"), None);
    assert_eq!(album("al-2"), Some((5, mix(&[(200.0, -12.0), (100.0, -10.0), (50.0, -8.0), (300.0, -16.0), (80.0, -20.0)]), 0.95)));
    for id in ["s-a1", "s-a2", "s-late", "s-back"] {
        for tier in [Tier::High, Tier::Normal] {
            let row = w.ledger.get(id, &versions[id], tier).unwrap().unwrap();
            assert_eq!((row.state, row.album_id.as_str()), (State::Ready, "al-2"), "{id}: not made again, and in its album");
        }
    }
    // a replaced file: the album keeps its loudness until the new one is measured
    let before = album("al-2");
    std::fs::write(w.music.join("m/s-b1.mp3"), b"another recording").unwrap();
    worker.reconcile().await.unwrap();
    assert_eq!(album("al-2"), before);
    let replaced = Stamp::of(&w.music.join("m/s-b1.mp3")).unwrap().version();
    assert_ne!(replaced, versions["s-b1"]);
    w.ledger.record_track_loudness("s-b1", &replaced, "al-2", -9.0, 0.6, 1_700_000_000).unwrap();
    assert_eq!(album("al-2"), Some((5, mix(&[(200.0, -9.0), (100.0, -10.0), (50.0, -8.0), (300.0, -16.0), (80.0, -20.0)]), 0.95)));
    // tagged anew into another album, so the file is another too: the old album is without it at once
    std::fs::write(w.music.join("m/s-late.mp3"), b"the same song, other tags").unwrap();
    to_album("'s-late'", "al-3");
    worker.reconcile().await.unwrap();
    assert_eq!(album("al-2"), Some((4, mix(&[(200.0, -9.0), (100.0, -10.0), (300.0, -16.0), (80.0, -20.0)]), 0.9)));
    assert_eq!(album("al-3"), None, "not measured yet");
    // a replaced file that is gone before it was measured, or that cannot be measured: its old version counts no more
    let write = |id: &str, bytes: &[u8]| {
        std::fs::write(w.music.join(format!("m/{id}.mp3")), bytes).unwrap();
        Stamp::of(&w.music.join(format!("m/{id}.mp3"))).unwrap().version()
    };
    write("s-back", b"replaced, then deleted");
    worker.reconcile().await.unwrap();
    assert_eq!(album("al-2").unwrap().0, 4, "waiting for the new file");
    w.conn().execute("UPDATE media_file SET missing = 1 WHERE id = 's-back'", []).unwrap();
    worker.reconcile().await.unwrap();
    assert_eq!(album("al-2"), Some((3, mix(&[(200.0, -9.0), (100.0, -10.0), (300.0, -16.0)]), 0.9)));
    let broken = write("s-a2", b"no sound in it");
    worker.reconcile().await.unwrap();
    w.ledger.mark_loudness_failed("s-a2", &broken, 3, 0, true, "decode error").unwrap();
    worker.reconcile().await.unwrap();
    assert_eq!(album("al-2"), Some((2, mix(&[(200.0, -9.0), (100.0, -10.0)]), 0.9)));
    // what an earlier version left wrong is put right: a wrong value, a missing one, one of an album that is no more
    let ledger = Connection::open(w.database.with_file_name("sonus-renditions.db")).unwrap();
    ledger
        .execute_batch("UPDATE sonus_album_loudness SET lufs = -30.0, track_count = 9; INSERT INTO sonus_album_loudness VALUES ('al-gone', -1.0, 1.0, 1, 0);")
        .unwrap();
    worker.reconcile().await.unwrap();
    assert_eq!((album("al-2").unwrap().0, album("al-gone")), (2, None));
    ledger.execute_batch("DELETE FROM sonus_album_loudness;").unwrap();
    worker.reconcile().await.unwrap();
    assert_eq!(album("al-2"), Some((2, mix(&[(200.0, -9.0), (100.0, -10.0)]), 0.9)));
    // everything gone (a disk not mounted) and back
    w.conn().execute("UPDATE media_file SET missing = 1", []).unwrap();
    worker.reconcile().await.unwrap();
    assert_eq!(album("al-2"), None);
    w.conn().execute("UPDATE media_file SET missing = 0 WHERE id IN ('s-b1', 's-a1')", []).unwrap();
    worker.reconcile().await.unwrap();
    assert_eq!(album("al-2"), Some((2, mix(&[(200.0, -9.0), (100.0, -10.0)]), 0.9)));
    // settled: the next reconcile writes nothing
    let settled = w.ledger.get_album_loudness("al-2").unwrap().unwrap().updated_at;
    *w.clock.lock().unwrap() += chrono::Duration::seconds(900);
    worker.reconcile().await.unwrap();
    assert_eq!(w.ledger.get_album_loudness("al-2").unwrap().unwrap().updated_at, settled);
}

#[tokio::test]
async fn real_ffmpeg_pending_fallback_honours_format_and_transcodes_lossy_tiers() {
    let Some(ffmpeg) = local_ffmpeg() else {
        eprintln!("skipping real_ffmpeg fallback test: ffmpeg binary not found");
        return;
    };
    let w = World::new_with_ffmpeg(true, Some(ffmpeg.clone())).await;
    let wav_path = w.music.join("a/src.wav");
    write_test_wav(&wav_path);

    // Create a real FLAC and a real WMA from the test WAV using ffmpeg
    let flac_path = w.music.join("a/hi.flac");
    let wma_path = w.music.join("a/old.wma");
    let wv_path = w.music.join("a/pack.wv");
    let run = |args: &[&str]| {
        let st = std::process::Command::new(&ffmpeg).args(args).status().unwrap();
        assert!(st.success(), "ffmpeg helper failed: {args:?}");
    };
    run(&["-v", "error", "-y", "-i", wav_path.to_str().unwrap(), "-c:a", "flac", flac_path.to_str().unwrap()]);
    run(&["-v", "error", "-y", "-i", wav_path.to_str().unwrap(), "-c:a", "wmav2", "-b:a", "128k", wma_path.to_str().unwrap()]);
    run(&["-v", "error", "-y", "-i", wav_path.to_str().unwrap(), "-c:a", "wavpack", wv_path.to_str().unwrap()]);

    let flac_bytes = std::fs::read(&flac_path).unwrap();
    let wma_bytes = std::fs::read(&wma_path).unwrap();
    let wv_bytes = std::fs::read(&wv_path).unwrap();
    w.add_song("s-f", "a/hi.flac", "flac", "flac", 44100, 16, 1000, 2.0, &flac_bytes);
    w.add_song("s-wma", "a/old.wma", "wma", "wmav2", 44100, 16, 128, 2.0, &wma_bytes);
    w.add_song("s-wv", "a/pack.wv", "wv", "wavpack", 44100, 16, 900, 2.0, &wv_bytes);

    // 1. Pending WV with sonusQuality=lossless&format=mp3&maxBitRate=320 -> returns real MP3 (review 1.1)
    let (status, headers, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-wv&sonusQuality=lossless&format=mp3&maxBitRate=320"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "audio/mpeg");
    assert_eq!(headers["x-sonus-quality"], "transcode");
    assert_eq!(headers["x-sonus-format"], "mp3");
    assert!(body.len() > 1000, "non-empty MP3 transcode");

    // 2. Pending WMA with sonusQuality=lossless&format=mp3&maxBitRate=320 -> returns real MP3 (never raw WMA!)
    let (status, headers, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-wma&sonusQuality=lossless&format=mp3&maxBitRate=320"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "audio/mpeg");
    assert_eq!(headers["x-sonus-quality"], "transcode");
    assert!(body.len() > 1000);

    // 3. Pending WMA with sonusQuality=lossless (NO format=) -> transcodes on-the-fly to Opus (audio/ogg)
    let (status, headers, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-wma&sonusQuality=lossless"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "audio/ogg");
    assert_eq!(headers["x-sonus-quality"], "transcode");
    assert_eq!(&body[..4], b"OggS");

    // 4. Pending FLAC at `high` and `normal` -> transcodes on-the-fly to Opus 160 / 96 kbps (never full raw FLAC!),
    // and timeOffset=1 seeks the live transcode cleanly.
    let mut high_full_len = 0usize;
    for (tier, kbps) in [("high", "160"), ("normal", "96")] {
        let (status, headers, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-f&sonusQuality={tier}"), &[]).await;
        assert_eq!(status, StatusCode::OK, "{tier}");
        assert_eq!(headers[header::CONTENT_TYPE], "audio/ogg", "{tier}");
        assert_eq!(headers["x-sonus-quality"], "transcode", "{tier}");
        assert_eq!(headers["x-sonus-format"], "opus", "{tier}");
        assert_eq!(headers["x-sonus-bit-rate"], kbps, "{tier}");
        assert_eq!(&body[..4], b"OggS", "{tier}");
        if tier == "high" {
            high_full_len = body.len();
        }
    }
    let (status, headers, seek_body) = w.get(&format!("/rest/stream?{ALICE}&id=s-f&sonusQuality=high&timeOffset=1"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-sonus-quality"], "transcode");
    assert_eq!(&seek_body[..4], b"OggS");
    assert!(seek_body.len() < high_full_len, "timeOffset=1 should produce shorter Opus stream ({} < {})", seek_body.len(), high_full_len);

    // 4b. Live transcode HEAD answers directly (empty body, strong param-hashed ETag) and honors If-Match / If-None-Match;
    // different bitrates and timeOffsets receive distinct ETags (review2 2.4 & §3).
    let (st_h, hdr_high, body_h) = w.head(&format!("/rest/stream?{ALICE}&id=s-f&sonusQuality=high&timeOffset=2"), &[]).await;
    assert_eq!(st_h, StatusCode::OK);
    assert!(body_h.is_empty());
    assert_eq!(hdr_high["x-sonus-quality"], "transcode");
    assert_eq!(hdr_high[header::ACCEPT_RANGES], "none");
    let etag_high_t2 = hdr_high[header::ETAG].to_str().unwrap().to_string();

    let (st_n, hdr_norm, _) = w.head(&format!("/rest/stream?{ALICE}&id=s-f&sonusQuality=normal&timeOffset=2"), &[]).await;
    assert_eq!(st_n, StatusCode::OK);
    let etag_norm_t2 = hdr_norm[header::ETAG].to_str().unwrap().to_string();
    assert_ne!(etag_high_t2, etag_norm_t2, "different transcode bitrates must have distinct ETags");

    let (st_412, hdr_412, _) =
        w.get(&format!("/rest/stream?{ALICE}&id=s-f&sonusQuality=high&timeOffset=2"), &[("If-Match", &etag_norm_t2), ("Origin", "https://app.example")]).await;
    assert_eq!(st_412, StatusCode::PRECONDITION_FAILED);
    assert_eq!(hdr_412["x-sonus-quality"], "transcode");
    assert!(hdr_412[header::ACCESS_CONTROL_EXPOSE_HEADERS].to_str().unwrap().contains("X-Sonus-Quality"));
    let (st_304, hdr_304, body_304) = w
        .get(&format!("/rest/stream?{ALICE}&id=s-f&sonusQuality=high&timeOffset=2"), &[("If-None-Match", &etag_high_t2), ("Origin", "https://app.example")])
        .await;
    assert_eq!(st_304, StatusCode::NOT_MODIFIED);
    assert!(body_304.is_empty());
    assert_eq!(hdr_304["x-sonus-quality"], "transcode");
    assert!(hdr_304[header::ACCESS_CONTROL_EXPOSE_HEADERS].to_str().unwrap().contains("X-Sonus-Quality"));

    // 5. Corrupted FLAC frame (damaged byte inside audio frames where ffmpeg skips and exits 0) still appears in
    // the health report (as a warning if duration holds, or failed if frames were truncated), while a playable MP3
    // with trailing garbage still produces Ready renditions flagged as `warning` (review2 2.2).
    let mut damaged_flac = flac_bytes.clone();
    let mid = damaged_flac.len() / 2;
    for b in &mut damaged_flac[mid..mid + 32] {
        *b ^= 0xFF;
    }
    w.add_song("s-dmg", "a/damaged.flac", "flac", "flac", 44100, 16, 1000, 2.0, &damaged_flac);

    let mp3_path = w.music.join("a/trailing.mp3");
    run(&["-v", "error", "-y", "-i", wav_path.to_str().unwrap(), "-c:a", "libmp3lame", "-b:a", "192k", mp3_path.to_str().unwrap()]);
    let mut mp3_garbage = std::fs::read(&mp3_path).unwrap();
    // Append a malformed fake MP3 sync header + garbage bytes at EOF (similar to trailing Lyrics3/corrupt tail)
    mp3_garbage.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x64, 0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0xFF, 0xFB, 0x90]);
    let mp3_stamp = w.add_song("s-mp3warn", "a/trailing.mp3", "mp3", "mp3", 44100, 0, 192, 2.0, &mp3_garbage);

    let worker = w.worker(ffmpeg);
    worker.reconcile().await.unwrap();
    for _ in 0..3 {
        worker.process_round(tokio::time::Instant::now() + Duration::from_secs(60)).await;
    }
    let report = w.renditions.health_report(50, 0).unwrap();
    assert!(report.issues.iter().any(|i| i.song_id == "s-dmg"), "corrupted FLAC frame must appear in health report: {report:?}");

    // Playable MP3 with trailing garbage MUST still produce Ready renditions (not permanently failed!)
    let (mp3_rows, _, _) = w.renditions.song_info("s-mp3warn", &mp3_stamp.version(), "al-1");
    assert_eq!(mp3_rows.len(), 2, "MP3 with trailing garbage must still generate both lossy tiers: {mp3_rows:?}");
    let mp3_high = w.ledger.get("s-mp3warn", &mp3_stamp.version(), Tier::High).unwrap().unwrap();
    assert_eq!(mp3_high.state, State::Ready);
    if mp3_high.health.starts_with("warning:") {
        assert!(report.issues.iter().any(|i| i.song_id == "s-mp3warn" && i.state == "warning"));
    }
}

#[tokio::test]
async fn real_ffmpeg_time_offset_honored_after_rendition_becomes_ready_and_legacy_unchanged() {
    let Some(ffmpeg) = local_ffmpeg() else {
        eprintln!("skipping real_ffmpeg timeOffset test: ffmpeg binary not found");
        return;
    };
    let w = World::new_with_ffmpeg(true, Some(ffmpeg.clone())).await;
    let wav_path = w.music.join("a/five.wav");
    write_test_wav_secs(&wav_path, 5);
    let flac_path = w.music.join("a/five.flac");
    let mp3_path = w.music.join("a/five.mp3");
    let run = |args: &[&str]| {
        let st = std::process::Command::new(&ffmpeg).args(args).status().unwrap();
        assert!(st.success(), "ffmpeg helper failed: {args:?}");
    };
    run(&["-v", "error", "-y", "-i", wav_path.to_str().unwrap(), "-c:a", "flac", flac_path.to_str().unwrap()]);
    run(&["-v", "error", "-y", "-i", wav_path.to_str().unwrap(), "-c:a", "libmp3lame", "-b:a", "320k", mp3_path.to_str().unwrap()]);
    let flac_bytes = std::fs::read(&flac_path).unwrap();
    let mp3_bytes = std::fs::read(&mp3_path).unwrap();
    let flac_stamp = w.add_song("s-seek", "a/five.flac", "flac", "flac", 44100, 16, 1000, 5.0, &flac_bytes);
    w.add_song("s-mp3seek", "a/five.mp3", "mp3", "mp3", 44100, 0, 320, 5.0, &mp3_bytes);

    let inspect_ogg_secs = |name: &str, bytes: &[u8]| -> f64 {
        let p = w.dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        sonus_server::renditions::audio_meta::inspect_ogg_opus(&p).unwrap().duration_secs()
    };
    let inspect_flac_secs = |name: &str, bytes: &[u8]| -> f64 {
        let src = w.dir.join(format!("{name}.src.flac"));
        let dst = w.dir.join(format!("{name}.dst.flac"));
        std::fs::write(&src, bytes).unwrap();
        sonus_server::renditions::audio_meta::write_flac_with_seektable(&src, &dst).unwrap().duration_secs()
    };

    // Phase 1: Song starts playing while renditions are still pending; timeOffset=2 live-transcodes from 2s (~3s audio)
    let (st, hdr, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-seek&sonusQuality=high&timeOffset=2"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdr["x-sonus-quality"], "transcode");
    let dur = inspect_ogg_secs("pending-high-t2.ogg", &body);
    assert!((dur - 3.0).abs() < 0.35, "pending high timeOffset=2 should yield ~3.0s audio, got {dur:.3}s");
    // the same request again (review 4 §2.1): never answered from the transcoding cache as a seekable file, and the
    // same bytes under the same strong ETag (ffmpeg runs bit-exact: no random Ogg serial)
    let first = (hdr[header::ETAG].clone(), body);
    let (st, hdr, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-seek&sonusQuality=high&timeOffset=2"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdr["x-sonus-quality"], "transcode");
    assert_eq!(hdr[header::ACCEPT_RANGES], "none", "a timeOffset stream again: still not offered as a seekable file");
    assert_eq!(hdr[header::ETAG], first.0);
    assert!(body == first.1, "the same strong ETag promises the same bytes");
    // and what seeks to 3 s get while the renditions are pending, all transcoded from the original
    let (_, hdr, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-seek&sonusQuality=high&timeOffset=3"), &[]).await;
    let high_t3_pending = (hdr[header::ETAG].clone(), body);
    let (_, hdr, _) = w.get(&format!("/rest/stream?{ALICE}&id=s-seek&sonusQuality=lossless&timeOffset=3"), &[]).await;
    let lossless_t3_etag_from_original = hdr[header::ETAG].clone();

    let (st, hdr, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-seek&sonusQuality=lossless&timeOffset=2"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdr["x-sonus-quality"], "transcode");
    assert_eq!(hdr["x-sonus-format"], "flac");
    let dur = inspect_flac_secs("pending-lossless-t2", &body);
    assert!((dur - 3.0).abs() < 0.35, "pending lossless timeOffset=2 should yield ~3.0s audio, got {dur:.3}s");

    // Phase 2: Renditions finish generating mid-song
    let worker = w.worker(ffmpeg);
    worker.reconcile().await.unwrap();
    for _ in 0..3 {
        worker.process_round(tokio::time::Instant::now() + Duration::from_secs(60)).await;
    }
    let (rows, _, _) = w.renditions.song_info("s-seek", &flac_stamp.version(), "al-1");
    assert_eq!(rows.len(), 4, "all 4 renditions should now be ready");

    // Phase 3: Client seeks using timeOffset=3 AFTER renditions became ready -> MUST still honor timeOffset=3
    // with X-Sonus-Quality: transcode (~2.0s audio), NEVER restarting from 0:00!
    let (st, hdr, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-seek&sonusQuality=high&timeOffset=3"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdr["x-sonus-quality"], "transcode");
    assert_eq!(hdr[header::ACCEPT_RANGES], "none");
    let dur = inspect_ogg_secs("ready-high-t3.ogg", &body);
    assert!((dur - 2.0).abs() < 0.35, "ready high timeOffset=3 must yield ~2.0s audio, got {dur:.3}s");
    // still transcoded from the original (only lossless and DSD seek from a rendition): the same ETag and the same bytes
    assert_eq!(hdr[header::ETAG], high_t3_pending.0);
    assert!(body == high_t3_pending.1, "same source, same request: the same bytes under the same ETag");

    let (st, hdr, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-seek&sonusQuality=lossless&timeOffset=3"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdr["x-sonus-quality"], "transcode");
    assert_eq!(hdr["x-sonus-format"], "flac");
    let dur = inspect_flac_secs("ready-lossless-t3", &body);
    assert!((dur - 2.0).abs() < 0.35, "ready lossless timeOffset=3 must yield ~2.0s audio, got {dur:.3}s");
    assert_eq!(hdr[header::ACCEPT_RANGES], "none");
    assert_ne!(
        hdr[header::ETAG],
        lossless_t3_etag_from_original,
        "the same request, now transcoded from the ready FLAC rendition: another source, another ETag (review 4 §2.1)"
    );

    let (st, hdr, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-mp3seek&sonusQuality=veryHigh&timeOffset=3"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdr["x-sonus-quality"], "transcode");
    let dur = inspect_ogg_secs("ready-mp3-vh-t3.ogg", &body);
    assert!((dur - 2.0).abs() < 0.35, "playable lossy veryHigh timeOffset=3 must yield ~2.0s audio, got {dur:.3}s");

    // Phase 4: Without timeOffset, ready rendition is served directly with Accept-Ranges: bytes and full 5.0s duration
    let (st, hdr, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-seek&sonusQuality=high"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdr["x-sonus-quality"], "high");
    assert_eq!(hdr[header::ACCEPT_RANGES], "bytes");
    let dur = inspect_ogg_secs("ready-high-full.ogg", &body);
    assert!((dur - 5.0).abs() < 0.25, "full ready rendition should be ~5.0s, got {dur:.3}s");

    // Phase 5: Legacy request WITHOUT sonusQuality (even with timeOffset=3) stays byte-for-byte unchanged!
    let (st, hdr, body) = w.get(&format!("/rest/stream?{ALICE}&id=s-seek&timeOffset=3"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(hdr.get("x-sonus-quality").is_none(), "legacy path must never emit X-Sonus-Quality");
    assert_eq!(body, flac_bytes, "legacy non-sonusQuality raw stream must remain byte-for-byte unchanged");
}

#[tokio::test]
async fn priority_request_preempts_in_progress_batch_and_head_does_not_prioritize() {
    let Some(ffmpeg) = local_ffmpeg() else {
        eprintln!("skipping priority preemption test: ffmpeg binary not found");
        return;
    };
    let w = World::new_with_ffmpeg(true, Some(ffmpeg.clone())).await;
    let wav_path = w.music.join("a/base.wav");
    write_test_wav_secs(&wav_path, 2);
    let wav_bytes = std::fs::read(&wav_path).unwrap();
    for i in 0..6 {
        w.add_song(&format!("a-{i:02}"), &format!("a/a-{i:02}.wav"), "wav", "pcm_s16le", 44100, 16, 1411, 2.0, &wav_bytes);
    }
    let urgent_stamp = w.add_song("zz-urgent", "a/urgent.wav", "wav", "pcm_s16le", 44100, 16, 1411, 2.0, &wav_bytes);

    // HEAD request for a pending song must NOT bump the priority queue
    let (st, _, _) = w.head(&format!("/rest/stream?{ALICE}&id=zz-urgent&sonusQuality=high"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(w.renditions.priority.snapshot().is_empty(), "HEAD probe must not prioritize song");

    let mut worker = Arc::try_unwrap(w.worker(ffmpeg)).ok().unwrap();
    worker.concurrency = 1; // batch_size = max(1*4, 8) = 8 jobs dispatched serially
    let worker = Arc::new(worker);
    worker.reconcile().await.unwrap();

    // Start round 1; once the first job finishes, push zz-urgent so round 1 preempts instead of draining all 8 jobs
    let w_task = worker.clone();
    let round1 = tokio::spawn(async move { w_task.process_round(tokio::time::Instant::now() + Duration::from_secs(60)).await });
    for _ in 0..200 {
        if w.ledger.health_report(10, 0).unwrap().ready >= 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    w.renditions.prioritize("zz-urgent");
    assert!(round1.await.unwrap());

    let after_r1 = w.ledger.health_report(10, 0).unwrap();
    assert!(after_r1.ready < 8, "round 1 should preempt mid-batch instead of running all 8 queued jobs (ready={})", after_r1.ready);

    // Next round immediately picks zz-urgent first and generates all 4 of its tiers!
    assert!(worker.process_round(tokio::time::Instant::now() + Duration::from_secs(60)).await);
    let (urgent_rows, _, _) = w.renditions.song_info("zz-urgent", &urgent_stamp.version(), "al-1");
    assert_eq!(urgent_rows.len(), 4, "zz-urgent must run first in the very next round: {urgent_rows:?}");
}
