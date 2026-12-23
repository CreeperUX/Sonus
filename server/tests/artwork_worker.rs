//! The worker that looks for covers without Navidrome (`artwork/worker.rs`), on a small library, with a Deezer of its own.
//! What it finds in files is held against the real Navidrome in tools/contract/covers.mjs; here is what that cannot show:
//! Deezer, failures, retries, giving up, clearing up.

mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use common::*;
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};
use rusqlite::Connection;
use sonus_server::artwork::store::Store;
use sonus_server::artwork::worker::{Setup, Worker};
use sonus_server::artwork::{describe, hash};
use sonus_server::config::LibraryOptions;
use sonus_server::db::Db;
use sonus_server::deezer::{Deezer, Hosts};

const COVER: &[u8] = include_bytes!("../../tools/demo-server/covers/al0.jpg");
const FACE: &[u8] = include_bytes!("../../tools/demo-server/covers/al12.jpg");
const LONG_AGO: &str = "2026-01-01 10:00:00+00:00";

struct World {
    folder: PathBuf,
    worker: Arc<Worker>,
    db: Connection,
    asked: Arc<Mutex<Vec<String>>>,
    /// Deezer turns everybody away.
    away: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// Artists: Zed (Deezer has a picture), Bare (it has none), Nobody (it does not know them), Lost (the picture is gone), Text
/// (what it sends is no picture), Moved (it is at an address that is not Deezer's), Odd (Deezer answers with an error), Various
/// Artists. Zed's album One has a cover in its folder.
async fn world(options: LibraryOptions) -> World {
    let folder = std::env::temp_dir().join(format!("sonus-worker-{}", sonus_server::id::random_hex(8).unwrap()));
    let music = folder.join("music");
    std::fs::create_dir_all(music.join("Zed").join("One")).unwrap();
    std::fs::write(music.join("Zed").join("One").join("cover.jpg"), COVER).unwrap();
    let file = folder.join("navidrome.db");
    sonus_server::schema::create(&file, music.to_str().unwrap()).unwrap();
    let db = Connection::open(&file).unwrap();
    db.execute_batch("PRAGMA foreign_keys = OFF; PRAGMA busy_timeout = 10000;").unwrap();
    let folder_id = |path: &str| sonus_server::scanner::metadata::folder_id(1, path, sonus_server::scanner::config::FolderIdStyle::Auto);
    for (path, name, images) in [("", ".", "[]"), (".", "Zed", "[]"), ("Zed", "One", r#"["cover.jpg"]"#)] {
        let whole = [path, name].iter().filter(|part| !["", "."].contains(part)).copied().collect::<Vec<_>>().join("/");
        let id = folder_id(if whole.is_empty() { "." } else { &whole });
        let sql = "INSERT INTO folder (id, library_id, path, name, image_files, images_updated_at) VALUES (?1, 1, ?2, ?3, ?4, ?5)";
        db.execute(sql, (id, path, name, images, LONG_AGO)).unwrap();
    }
    for name in ["Zed", "Bare", "Nobody", "Lost", "Text", "Moved", "Odd"] {
        db.execute("INSERT INTO artist (id, name) VALUES (?1, ?1)", [name]).unwrap();
    }
    db.execute("INSERT INTO artist (id, name) VALUES ('63sqASlAfjbGMuLP4JhnZU', 'Various Artists')", []).unwrap();
    db.execute("INSERT INTO library_artist (library_id, artist_id) SELECT 1, id FROM artist", []).unwrap();
    let sql = "INSERT INTO album (id, name, library_id, folder_ids, participants) VALUES ('one', 'One', 1, ?1, '{\"albumartist\":[{\"id\":\"Zed\"}]}')";
    db.execute(sql, [format!("[\"{}\"]", folder_id("Zed/One"))]).unwrap();
    db.execute("INSERT INTO album_artists (album_id, artist_id, role, sub_role) VALUES ('one', 'Zed', 'albumartist', '')", []).unwrap();

    let (asked, away, paused) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (record, over) = (asked.clone(), away.clone());
    let server = upstream(move |request: Request<Incoming>| {
        let (record, over) = (record.clone(), over.clone());
        async move {
            let target = request.uri().path_and_query().map(|p| p.to_string()).unwrap_or_default();
            let here = format!("http://{}", request.headers()["host"].to_str().unwrap());
            record.lock().unwrap().push(target.clone());
            if over.load(Ordering::Relaxed) {
                return Response::new(full(r#"{"error":{"type":"Exception","message":"Quota limit exceeded","code":4}}"#));
            }
            let status = |status: StatusCode, body: &'static [u8]| Response::builder().status(status).body(full(body)).unwrap();
            match target.as_str() {
                "/pictures/zed-xl.jpg" => return status(StatusCode::OK, FACE),
                "/pictures/text.jpg" => return status(StatusCode::OK, b"<html>not a picture</html>"),
                target if target.starts_with("/pictures/") => return status(StatusCode::NOT_FOUND, b"gone"),
                _ => {}
            }
            let name = target.split(['=', '&']).nth(1).unwrap_or_default();
            let pictures = match name {
                "Zed" => format!(r#""picture_small":"{here}/pictures/zed-small.jpg","picture_xl":"{here}/pictures/zed-xl.jpg""#),
                "Bare" => format!(r#""picture_xl":"{here}/images/artist//1000x1000.jpg","picture_big":"""#),
                "Moved" => r#""picture_xl":"https://elsewhere.example/x.jpg""#.to_string(),
                "Odd" => return Response::new(full(r#"{"error":{"type":"Exception","message":"Internal error","code":500}}"#)),
                "Lost" => format!(r#""picture_xl":"{here}/pictures/lost.jpg""#),
                "Text" => format!(r#""picture_xl":"{here}/pictures/text.jpg""#),
                _ => return Response::new(full(r#"{"data":[],"total":0}"#)),
            };
            Response::new(full(format!(r#"{{"data":[{{"id":7,"name":"{name}","nb_fan":3,{pictures}}}]}}"#)))
        }
    })
    .await;
    let at = format!("http://{server}");
    let hosts = Hosts { api: at.clone(), auth: at.clone(), pipe: at.clone(), pictures: Some(format!("{at}/")) };
    let deezer = Deezer::new(hosts, Vec::new()).with_pace(Duration::ZERO);
    let stands_back = paused.clone();
    let worker = Worker::new(Setup {
        db: Db::open(&file).unwrap(),
        options: Arc::new(options),
        store: Store::of(&folder.join("data")),
        deezer: Some(Arc::new(deezer)),
        paused: Box::new(move || stands_back.load(Ordering::Relaxed)),
    });
    World { folder, worker, db, asked, away, paused }
}

impl World {
    /// Source, hash, path and what the last failure was.
    fn note(&self, kind: &str, id: &str) -> Option<(String, String, String, String)> {
        let sql = "SELECT source, hash, source_path, last_failure FROM item_artwork WHERE item_kind = ?1 AND item_id = ?2";
        self.db.query_row(sql, [kind, id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).ok()
    }

    fn source(&self, kind: &str, id: &str) -> Option<String> {
        self.note(kind, id).map(|(source, ..)| source)
    }

    fn trace(&self, table: &str, id: &str) -> String {
        self.db.query_row(&format!("SELECT CAST(trace AS TEXT) FROM {table} WHERE item_id = ?1"), [id], |r| r.get(0)).unwrap()
    }

    fn queued(&self) -> Vec<String> {
        let mut rows = self.db.prepare("SELECT item_id FROM artwork_queue ORDER BY item_id").unwrap();
        rows.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    }

    fn queue(&self, kind: &str, id: &str, attempts: i64, enqueued_at: &str) {
        let sql = "INSERT OR REPLACE INTO artwork_queue (item_kind, item_id, attempts, retry_at, enqueued_at) VALUES (?1, ?2, ?3, ?4, ?4)";
        self.db.execute(sql, (kind, id, attempts, enqueued_at)).unwrap();
    }

    fn stored(&self, bytes: &[u8]) -> PathBuf {
        let hash = hash(bytes);
        self.folder.join("data").join("artwork").join("hashed").join(&hash[..2]).join(&hash[2..4]).join(format!("{hash}.jpg"))
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

fn an_hour_ago() -> String {
    sonus_server::gotime::format(&(chrono::Utc::now() - chrono::TimeDelta::hours(1)))
}

#[tokio::test]
async fn every_item_is_looked_for_and_noted() {
    let w = world(LibraryOptions::default()).await;
    // Odd has a picture of before
    let before = "INSERT INTO item_artwork (item_kind, item_id, hash, source) VALUES ('ar', 'Odd', '0123456789abcdef', 'external:deezer')";
    w.db.execute(before, []).unwrap();
    w.queue("ar", "Odd", 0, &an_hour_ago());
    assert_eq!(w.worker.queue_missing(), Ok(8), "seven artists and an album");
    assert_eq!(w.worker.queue_missing(), Ok(0), "queued already");
    assert_eq!(w.worker.drain_all().await, 9);
    // the album's is a file of its own, and stays there
    let cover = w.folder.join("music").join("Zed").join("One").join("cover.jpg");
    assert_eq!(w.note("al", "one"), Some(("folder".into(), hash(COVER), cover.to_string_lossy().into_owned(), String::new())));
    assert!(!w.stored(COVER).exists());
    // the artist's is fetched, the largest there is, and kept
    assert_eq!(w.note("ar", "Zed"), Some(("external:deezer".into(), hash(FACE), String::new(), String::new())));
    assert_eq!(std::fs::read(w.stored(FACE)).unwrap(), FACE);
    let size: (String, u32, u32, u32) = w
        .db
        .query_row("SELECT mime, width, height, size_bytes FROM artwork WHERE hash = ?1", [hash(FACE)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap();
    let described = describe(FACE).unwrap().unwrap();
    assert_eq!(size, ("image/jpeg".into(), described.width, described.height, FACE.len() as u32));
    let trace = w.trace("item_artwork", "Zed");
    assert!(
        trace.starts_with(
            r#"[{"c":"upload","o":"miss"},{"c":"artist.*","o":"miss"},{"c":"album/artist.*","o":"miss"},{"c":"external:deezer","o":"hit","d":"http://"#
        ),
        "{trace}"
    );
    assert!(trace.ends_with(r#"/pictures/zed-xl.jpg"}]"#), "{trace}");
    // there is none: Deezer has only its silhouette, does not know them, has lost it
    for artist in ["Bare", "Nobody", "Lost"] {
        assert_eq!(w.note("ar", artist), Some(Default::default()), "{artist}");
        assert!(w.trace("item_artwork", artist).ends_with(r#"{"c":"external:deezer","o":"miss"}]"#), "{artist}");
    }
    assert!(w.trace("item_artwork", "63sqASlAfjbGMuLP4JhnZU").ends_with(r#"{"c":"external","o":"skipped","d":"synthetic artist"}]"#));
    // what came is no picture, or is said to be somewhere else, or was an error: that is no "there is none", and tried again
    assert_eq!((w.note("ar", "Text"), w.note("ar", "Moved"), w.queued()), (None, None, ["Moved", "Odd", "Text"].map(String::from).to_vec()));
    assert_eq!(w.note("ar", "Odd").unwrap().1, "0123456789abcdef", "what was shown stays");
    assert!(w.trace("artwork_queue", "Moved").contains("an address that is not one of Deezer's: https://elsewhere.example/"));
    assert!(w.trace("artwork_queue", "Text").ends_with(r#"{"c":"decode","o":"error","d":"image: unknown format"}]"#));
    let asked = w.asked();
    assert!(!asked.iter().any(|target| target.contains("Various") || target.contains("small")), "{asked:?}");
    assert_eq!(w.worker.drain_all().await, 0, "its time has not come");
}

#[tokio::test]
async fn while_deezer_is_away_artists_wait_and_nothing_is_lost() {
    let w = world(LibraryOptions { artist_art_priority: "external, artist.*".into(), ..LibraryOptions::default() }).await;
    // Zed has a picture beside the albums, which comes after Deezer's
    std::fs::write(w.folder.join("music").join("Zed").join("artist.jpg"), COVER).unwrap();
    w.away.store(true, Ordering::Relaxed);
    w.queue("ar", "Zed", 0, &an_hour_ago());
    assert_eq!(w.worker.drain_all().await, 1);
    assert_eq!(w.source("ar", "Zed").as_deref(), Some("folder"), "shown for now");
    assert_eq!(w.queued(), ["Zed"], "and asked about again");
    // five failures in a row, and nobody else is asked about; whoever is asked about from then on does not fail, but waits
    w.db.execute_batch("INSERT INTO artist (id, name) VALUES ('Zoe', 'Zoe'); INSERT INTO library_artist (library_id, artist_id) VALUES (1, 'Zoe');").unwrap();
    w.worker.queue_missing().unwrap();
    w.asked();
    w.worker.drain_all().await;
    assert_eq!(w.asked().len(), 4);
    assert_eq!(w.source("al", "one").as_deref(), Some("folder"), "files do not wait for Deezer");
    let untried: i64 = w.db.query_row("SELECT count(*) FROM artwork_queue WHERE item_kind = 'ar' AND attempts = 0", [], |r| r.get(0)).unwrap();
    assert_eq!((untried, w.queued().len()), (4, 8));
}

#[tokio::test]
async fn an_item_is_given_up_after_half_a_day_and_several_tries() {
    let w = world(LibraryOptions::default()).await;
    w.away.store(true, Ordering::Relaxed);
    let picture = "INSERT INTO item_artwork (item_kind, item_id, hash, source) VALUES ('ar', 'Bare', '33401af5b95c979a', 'external:deezer')";
    w.db.execute(picture, []).unwrap();
    w.queue("ar", "Zed", 9, LONG_AGO); // never had a picture
    w.queue("ar", "Bare", 9, LONG_AGO); // has one
    w.queue("ar", "Nobody", 2, LONG_AGO); // queued long ago, and hardly tried: the server was off
    assert_eq!(w.worker.drain_all().await, 3);
    let (source, hash, _, failure) = w.note("ar", "Zed").unwrap();
    assert_eq!((source.as_str(), hash.as_str()), ("", ""), "noted as having none");
    assert!(failure.contains("external:deezer") && failure.contains("error"), "and why: {failure}");
    let (source, hash, _, failure) = w.note("ar", "Bare").unwrap();
    assert_eq!((source.as_str(), hash.as_str()), ("external:deezer", "33401af5b95c979a"), "what was shown stays");
    assert!(failure.contains("error"));
    assert_eq!((w.note("ar", "Nobody"), w.queued()), (None, vec!["Nobody".to_string()]));
    // a song is not noted as having none: it is asked about again when somebody looks at it
    std::fs::write(w.folder.join("music").join("broken.mp4"), b"nothing").unwrap();
    w.db.execute("INSERT INTO media_file (id, library_id, path, has_cover_art) VALUES ('song', 1, 'broken.mp4', 1)", []).unwrap();
    w.queue("mf", "song", 9, LONG_AGO);
    assert_eq!(w.worker.drain_all().await, 1);
    assert_eq!((w.note("mf", "song"), w.queued().len()), (None, 1));
}

#[tokio::test]
async fn it_stands_back_for_a_scan_and_for_a_library_that_is_away() {
    let w = world(LibraryOptions::default()).await;
    w.worker.queue_missing().unwrap();
    w.queue("al", "gone", 0, &an_hour_ago());
    w.paused.store(true, Ordering::Relaxed);
    assert_eq!(w.worker.drain_all().await, 0);
    w.paused.store(false, Ordering::Relaxed);
    let (music, elsewhere) = (w.folder.join("music"), w.folder.join("elsewhere"));
    std::fs::rename(&music, &elsewhere).unwrap();
    assert_eq!(w.worker.drain_all().await, 0);
    std::fs::create_dir(&music).unwrap();
    assert_eq!(w.worker.drain_all().await, 0, "the empty place of a disk that is not mounted");
    let tried: i64 = w.db.query_row("SELECT count(*) FROM artwork_queue WHERE attempts > 0", [], |r| r.get(0)).unwrap();
    assert_eq!((tried, w.asked().len()), (0, 0));
    std::fs::remove_dir(&music).unwrap();
    std::fs::rename(&elsewhere, &music).unwrap();
    assert_eq!(w.worker.drain_all().await, 10);
    assert_eq!((w.note("al", "gone"), w.queued().len()), (None, 3), "an item that is gone leaves the queue");
}

#[tokio::test]
async fn a_playlist_gets_its_albums_covers_put_together() {
    let w = world(LibraryOptions::default()).await;
    w.db.execute_batch(
        "INSERT INTO album (id, name, library_id) VALUES ('bare', 'Bare', 1);
         INSERT INTO media_file (id, library_id, path, album_id) VALUES ('1', 1, 'Zed/One/1.mp3', 'one'), ('2', 1, '2.mp3', 'bare');
         INSERT INTO playlist (id, name, owner_id) VALUES ('mixed', 'Mixed', 'x'), ('bare', 'Bare', 'x'), ('empty', 'Empty', 'x');
         INSERT INTO playlist_tracks (id, playlist_id, media_file_id) VALUES (1, 'mixed', '1'), (2, 'mixed', '2'), (3, 'mixed', '1'), (1, 'bare', '2');",
    )
    .unwrap();
    for id in ["mixed", "bare", "empty"] {
        w.queue("pl", id, 0, &an_hour_ago());
    }
    assert_eq!(w.worker.drain_all().await, 3);
    let (source, hash, path, _) = w.note("pl", "mixed").unwrap();
    assert_eq!((source.as_str(), path.as_str()), ("generated", ""));
    let made = w.folder.join("data").join("artwork").join("hashed").join(&hash[..2]).join(&hash[2..4]).join(format!("{hash}.png"));
    let made = describe(&std::fs::read(made).unwrap()).unwrap().unwrap();
    assert_eq!((made.mime, made.width, made.height), ("image/png", 300, 300), "one album has a cover");
    for id in ["bare", "empty"] {
        assert_eq!(w.note("pl", id), Some(Default::default()), "{id}");
    }
    // albums whose files cannot be read now: the cover it has stays
    std::fs::write(w.folder.join("music").join("2.mp4"), b"nothing").unwrap();
    w.db.execute("UPDATE album SET embed_art_path = '2.mp4' WHERE id = 'bare'", []).unwrap();
    w.db.execute("UPDATE item_artwork SET hash = '0123456789abcdef', source = 'generated' WHERE item_id = 'bare'", []).unwrap();
    w.queue("pl", "bare", 0, &an_hour_ago());
    assert_eq!(w.worker.drain_all().await, 1);
    assert_eq!((w.note("pl", "bare").unwrap().1.as_str(), w.queued()), ("0123456789abcdef", vec!["bare".to_string()]));
}

#[tokio::test]
async fn it_works_by_itself_once_started() {
    let w = world(LibraryOptions { artwork_settings: "these".into(), ..LibraryOptions::default() }).await;
    w.worker.start();
    // nothing was queued: it finds out by itself
    for _ in 0..100 {
        if w.source("al", "one").is_some() && w.source("ar", "Zed").is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!((w.source("al", "one").as_deref(), w.source("ar", "Zed").as_deref()), (Some("folder"), Some("external:deezer")));
    let settings: String = w.db.query_row("SELECT value FROM property WHERE id = 'ArtConfFingerprint'", [], |r| r.get(0)).unwrap();
    assert_eq!(settings, "these");
}

#[tokio::test]
async fn an_artist_deezer_cannot_answer_about_holds_up_nobody() {
    let w = world(LibraryOptions::default()).await;
    for artist in ["Odd", "Moved", "Text"] {
        w.queue("ar", artist, 0, &an_hour_ago());
    }
    for tries in 1..=7 {
        w.worker.drain_all().await;
        let rows: (i64, i64) = w.db.query_row("SELECT min(attempts), max(attempts) FROM artwork_queue", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(rows, (tries, tries), "each try counts");
        w.db.execute("UPDATE artwork_queue SET retry_at = ?1", [an_hour_ago()]).unwrap();
    }
    w.asked();
    w.queue("ar", "Zed", 0, &an_hour_ago());
    w.worker.drain_all().await;
    assert_eq!(w.source("ar", "Zed").as_deref(), Some("external:deezer"), "Deezer answers, so it is asked");
    // and half a day after they were queued they are given up, as anybody
    w.db.execute("UPDATE artwork_queue SET retry_at = ?1, enqueued_at = ?1", [LONG_AGO]).unwrap();
    w.worker.drain_all().await;
    assert_eq!((w.queued().len(), w.note("ar", "Odd").map(|note| note.1)), (0, Some(String::new())));
}

#[tokio::test]
async fn an_outage_of_days_costs_no_artist_its_tries() {
    let w = world(LibraryOptions::default()).await;
    w.worker.queue_missing().unwrap();
    w.db.execute("UPDATE artwork_queue SET enqueued_at = ?1, attempts = 5 WHERE item_kind = 'ar'", [LONG_AGO]).unwrap();
    w.away.store(true, Ordering::Relaxed);
    w.worker.drain_all().await;
    // four failed before it was clear that it is Deezer; the fifth and those not asked about lost nothing
    let kept: i64 = w.db.query_row("SELECT count(*) FROM artwork_queue WHERE item_kind = 'ar' AND attempts = 5", [], |r| r.get(0)).unwrap();
    assert_eq!(kept, 3);
}

#[tokio::test]
async fn what_nobody_needs_is_cleared_away() {
    let w = world(LibraryOptions::default()).await;
    assert_eq!(w.worker.clear(), Ok(true), "nothing there yet");
    w.queue("ar", "Zed", 0, &an_hour_ago());
    w.worker.drain_all().await;
    let store = Store::of(&w.folder.join("data"));
    let age = |file: &Path| std::fs::File::options().append(true).open(file).unwrap().set_modified(SystemTime::now() - Duration::from_secs(7200)).unwrap();
    // an artist who is gone, with their picture; a file nobody knows; a queued album that is gone
    let (orphan, stray) = ("0123456789abcdef", "560ad02e92edcc95");
    for hash in [orphan, stray] {
        store.write(hash, "image/jpeg", b"old").unwrap();
        age(&store.file(hash, "image/jpeg"));
    }
    age(&w.stored(FACE));
    w.db.execute("INSERT INTO artwork (hash, mime, created_at) VALUES (?1, 'image/jpeg', ?2)", [orphan, LONG_AGO]).unwrap();
    w.db.execute("INSERT INTO item_artwork (item_kind, item_id, hash) VALUES ('ar', 'gone', ?1)", [orphan]).unwrap();
    w.queue("al", "gone", 0, "2999-01-01 10:00:00+00:00");
    assert_eq!(w.worker.clear(), Ok(true));
    assert!(w.note("ar", "gone").is_none() && w.queued().is_empty());
    assert!(!store.file(orphan, "image/jpeg").exists() && !store.file(stray, "image/jpeg").exists());
    assert!(w.stored(FACE).exists() && w.source("ar", "Zed").is_some(), "what is needed stays, however old");
    // another database beside these pictures: none is deleted
    w.db.execute_batch("DELETE FROM item_artwork; DELETE FROM artwork;").unwrap();
    assert_eq!(w.worker.clear(), Ok(false));
    assert!(w.stored(FACE).exists());
}
