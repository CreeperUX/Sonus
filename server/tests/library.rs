//! The library's reads answered by the gateway (`src/library`), on a database with Navidrome's own tables
//! (`common/library.sql`), in front of a fake Navidrome that registers players as the real one does (a cookie for a
//! `ping`) and records everything that reaches it. What reaches it is half of what is asserted: a request answered
//! here must not, and one that is Navidrome's must, signed in and whole.

mod common;

use std::io::Read;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::database;
use common::*;
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap};
use hyper::{Request, Response, StatusCode};
use rusqlite::Connection;
use serde_json::{Value, json};
use sonus_server::config::{LibraryOptions, TwoFactor};
use sonus_server::db::Db;
use sonus_server::deezer::{Deezer, Hosts};
use sonus_server::jwt::{Claims, Signer};
use sonus_server::library::{self, Library};
use sonus_server::mirror::Mirror;
use sonus_server::scan::{BoxFuture, ScanController, ScanError, ScanEvent, ScanKind, ScanRequest, ScanStatus, ScanTarget};
use sonus_server::secrets::Keys;
use sonus_server::subsonic::params::Params;
use sonus_server::subsonic::respond::Envelope;
use sonus_server::subsonic::{Setup, SignedIn, Subsonic};

const KEY: &str = "the test's encryption key";
const SESSION_SECRET: &str = "the test's session secret";
const SECRET_HEADER: &str = "x-sonus-user-0123456789abcdef";
const ENVELOPE: &str = r#"{"subsonic-response":{"status":"ok","version":"1.16.1","type":"navidrome","serverVersion":"0.64.2-test","openSubsonic":true,"openSubsonicExtensions":[]}}"#;
const OK: &str = r#"{"subsonic-response":{"status":"ok","version":"1.16.1","type":"navidrome","serverVersion":"0.64.2-test","openSubsonic":true"#;
/// How every request signs in: alice, unless a test says otherwise.
const ALICE: &str = "u=alice&p=sesame&v=1.16.1&c=test&f=json";
const BOB: &str = "u=bob&p=hunter2&v=1.16.1&c=test&f=json";
const ADMIN: &str = "u=root&p=toor&v=1.16.1&c=test&f=json";

fn failed(code: i32, message: &str) -> String {
    format!(
        r#"{{"subsonic-response":{{"status":"failed","version":"1.16.1","type":"navidrome","serverVersion":"0.64.2-test","openSubsonic":true,"error":{{"code":{code},"message":"{message}"}}}}}}"#
    )
}

/// What the fake Navidrome saw of a request.
#[derive(Debug, Clone)]
struct Seen {
    target: String,
    headers: HeaderMap,
}

struct World {
    /// The users told of, each time a mark was written.
    marked: Arc<Mutex<Vec<String>>>,
    /// The turns at reading covers' pictures.
    turns: Arc<tokio::sync::Semaphore>,
    gateway: SocketAddr,
    seen: Arc<Mutex<Vec<Seen>>>,
    database: PathBuf,
    dir: PathBuf,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

static WORLDS: AtomicUsize = AtomicUsize::new(0);

fn hex(text: &[u8]) -> String {
    text.iter().map(|b| format!("{b:02x}")).collect()
}

/// An album: its name is what the tests order by; `year` its only year.
fn add_album(conn: &Connection, id: &str, name: &str, artist: &str, year: i64, created_at: &str) {
    let participants = format!(r#"{{"albumartist":[{{"id":"ar-{artist}","name":"{artist}"}}]}}"#);
    conn.execute(
        "INSERT INTO album (id, name, album_artist, album_artist_id, min_year, max_year, song_count, duration, order_album_name, order_album_artist_name, \
         participants, tags, created_at, updated_at, imported_at) \
         VALUES (?1, ?2, ?3, 'ar-' || ?3, ?4, ?4, 1, 61.9, lower(?2), lower(?3), ?5, '{\"genre\":[{\"id\":\"g-rock\",\"value\":\"Rock\"}]}', ?6, '2026-01-01 13:00:00+01:00', '2026-11-24 23:42:35+01:00')",
        (id, name, artist, year, participants, created_at),
    )
    .unwrap();
    conn.execute("INSERT OR IGNORE INTO tag (id, tag_name, tag_value) VALUES ('g-rock', 'genre', 'Rock')", []).unwrap();
    conn.execute("INSERT INTO album_tags (album_id, tag_id) VALUES (?1, 'g-rock')", [id]).unwrap();
}

fn add_song(conn: &Connection, id: &str, title: &str, album_id: &str, track: i64, suffix: &str) {
    conn.execute(
        "INSERT INTO media_file (id, path, title, album, artist, artist_id, album_artist, album_artist_id, album_id, track_number, disc_number, year, size, \
         suffix, duration, bit_rate, channels, sample_rate, order_title, order_album_name, order_artist_name, participants, tags, created_at, updated_at) \
         SELECT ?1, 'a/' || ?2 || '.' || ?5, ?2, name, album_artist, album_artist_id, album_artist, album_artist_id, id, ?4, 1, max_year, 1000, ?5, 61.9, 320, 2, \
         44100, lower(?2), order_album_name, order_album_artist_name, participants, tags, '2026-11-24 23:42:33.5+01:00', '2026-01-01 13:00:00+01:00' \
         FROM album WHERE id = ?3",
        (id, title, album_id, track, suffix),
    )
    .unwrap();
}

fn annotate(conn: &Connection, user: &str, item: &str, kind: &str, play_count: i64, rating: i64, starred: bool) {
    conn.execute(
        "INSERT INTO annotation (user_id, item_id, item_type, play_count, play_date, rating, starred, starred_at) \
         VALUES (?1, ?2, ?3, ?4, CASE WHEN ?4 > 0 THEN '2026-01-04 22:15:00+01:00' END, ?5, ?6, CASE WHEN ?6 THEN '2026-11-24 23:42:33.88+01:00' END)",
        (user, item, kind, play_count, rating, starred),
    )
    .unwrap();
}

/// alice (the library granted), bob (no library), root (an admin, no library granted); four albums and their songs.
fn make_database() -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("sonus-library-test-{}-{}", std::process::id(), WORLDS.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("navidrome.db");
    let keys = Keys::new(KEY);
    let conn = database::create(&file);
    conn.execute_batch("DROP TABLE media_file;").unwrap();
    conn.execute_batch(include_str!("common/library.sql")).unwrap();
    let alice = database::add_user(&conn, &keys, "alice", "sesame");
    database::grant_library(&conn, &alice);
    database::add_user(&conn, &keys, "bob", "hunter2");
    let root = database::add_user(&conn, &keys, "root", "toor");
    database::make_admin(&conn, &root);
    database::set_session_secret(&conn, &keys, SESSION_SECRET);

    add_album(&conn, "al-10", "Album 10", "Zed", 2010, "2026-11-01 10:00:00+01:00");
    add_album(&conn, "al-2", "Album 2", "Zed", 2002, "2026-11-02 10:00:00+01:00");
    add_album(&conn, "al-b", "Blue", "Abe", 2020, "2026-11-03 10:00:00+01:00");
    add_album(&conn, "al-c", "<Cyan> & \"Co\"", "Abe", 1999, "2026-11-04 10:00:00+01:00");
    add_song(&conn, "s-1", "One", "al-b", 1, "flac");
    add_song(&conn, "s-2", "Two", "al-b", 2, "mp3");
    add_song(&conn, "s-3", "Three", "al-c", 1, "ogg");
    add_song(&conn, "s-x", "Odd", "al-10", 1, "xyz");
    conn.execute("UPDATE album SET song_count = 2 WHERE id = 'al-b'", []).unwrap();
    conn.execute("INSERT INTO item_artwork (item_kind, item_id, hash) VALUES ('al', 'al-b', '33401af5b95c979a'), ('al', 'al-c', '')", []).unwrap();
    annotate(&conn, &alice, "al-b", "album", 4, 5, true);
    annotate(&conn, &alice, "s-1", "media_file", 3, 4, true);
    annotate(&conn, &root, "al-2", "album", 1, 0, false);
    (dir, file)
}

/// The fake Navidrome: for a `ping` it finds or makes the player of the user and client, as the real one does, and
/// answers with its cookie; anything else gets "from navidrome".
fn register(database: &Path, user: &[u8], client: &str) -> String {
    let conn = Connection::open(database).unwrap();
    let user_id: String = conn.query_row("SELECT id FROM user WHERE user_name = ?1 COLLATE NOCASE", [String::from_utf8_lossy(user)], |r| r.get(0)).unwrap();
    let known: Option<String> = conn.query_row("SELECT id FROM player WHERE user_id = ?1 AND client = ?2", (&user_id, client), |r| r.get(0)).ok();
    known.unwrap_or_else(|| {
        let id = format!("player-{user_id}-{client}");
        conn.execute("INSERT INTO player (id, name, user_agent, user_id, client, ip) VALUES (?1, ?3, 'test', ?2, ?3, '127.0.0.1')", (&id, &user_id, client))
            .unwrap();
        id
    })
}

async fn world_with(options: LibraryOptions, registers: bool) -> World {
    world_with_mirror(options, registers, None).await
}

async fn world_with_mirror(options: LibraryOptions, registers: bool, mirror: Option<Arc<Mirror>>) -> World {
    world_full(options, registers, mirror, None, None, "", None).await
}

async fn world_with_playback(
    options: LibraryOptions,
    registers: bool,
    mirror: Option<Arc<Mirror>>,
    renditions: Option<Arc<sonus_server::renditions::ledger::Ledger>>,
) -> World {
    world_full(options, registers, mirror, renditions, None, "", None).await
}

/// The world, its scan control the Rust scanner's (`SONUS_SCANNER=rust`) when `scan` is given, behind the proxies
/// `trusted` names (their `Remote-User` believed).
async fn world_full(
    options: LibraryOptions,
    registers: bool,
    mirror: Option<Arc<Mirror>>,
    renditions: Option<Arc<sonus_server::renditions::ledger::Ledger>>,
    scan: Option<Arc<dyn ScanController>>,
    trusted: &'static str,
    deezer: Option<Deezer>,
) -> World {
    let (dir, file) = make_database();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (record, database) = (seen.clone(), file.clone());
    let navidrome = upstream(move |req: Request<Incoming>| {
        let (record, database) = (record.clone(), database.clone());
        async move {
            let target = req.uri().path_and_query().map(|p| p.to_string()).unwrap_or_default();
            record.lock().unwrap().push(Seen { target: target.clone(), headers: req.headers().clone() });
            if req.uri().path() == "/rest/ping" && registers {
                let user = req.headers().get(SECRET_HEADER).map(|v| v.as_bytes().to_vec()).unwrap_or_default();
                let client = target.split(['?', '&']).find_map(|pair| pair.strip_prefix("c=")).unwrap_or("").replace('+', " ");
                let player = register(&database, &user, &client);
                let cookie = format!("nd-player-{}={player}; Path=/; Max-Age=31536000; HttpOnly; SameSite=Strict", hex(&user));
                return Response::builder().header(header::SET_COOKIE, cookie).body(full(format!("{OK}}}}}"))).unwrap();
            }
            Response::new(full("from navidrome"))
        }
    })
    .await;
    let db = Db::open(&file).unwrap();
    let envelope = Envelope::from_json(ENVELOPE.as_bytes()).unwrap();
    let subsonic = Subsonic::new(Setup {
        db: db.clone(),
        keys: Keys::new(KEY),
        two_factor: TwoFactor::Optional,
        limit: 0,
        window: Duration::from_secs(20),
        envelope: envelope.clone(),
        frame_options: "DENY".into(),
    });
    let library = Library::new(library::Setup { db, options, envelope, frame_options: "DENY".into(), base_path: String::new(), public_signer: None });
    if let Some(mirror) = mirror {
        library.set_mirror(mirror);
    }
    if let Some(deezer) = deezer {
        library.set_deezer(Arc::new(deezer));
    }
    if let Some(ledger) = renditions {
        library.set_renditions(Arc::new(sonus_server::renditions::Renditions::new(ledger, dir.join("playback"))));
    }
    let turns = library.cover_turns();
    let marked = Arc::new(Mutex::new(Vec::new()));
    let told = marked.clone();
    library.set_marked(move |user| told.lock().unwrap().push(user.to_string()));
    let rust_scanner = scan.is_some();
    if let Some(scan) = scan {
        library.set_scan(scan, Some(Signer::new(SESSION_SECRET.as_bytes())));
    }
    let setup = GatewaySetup {
        upstream_user_header: SECRET_HEADER,
        checks_sign_ins: true,
        rust_scanner,
        trusted,
        subsonic: Some(subsonic),
        library: Some(library),
        ..GatewaySetup::default()
    };
    let (gateway, _) = gateway(navidrome, setup).await;
    World { turns, gateway, seen, marked, database: file, dir }
}

async fn world() -> World {
    world_with(LibraryOptions::default(), true).await
}

impl World {
    async fn request(&self, request: Request<TestBody>) -> (StatusCode, HeaderMap, Vec<u8>) {
        let response = send(self.gateway, request).await;
        let (status, headers) = (response.status(), response.headers().clone());
        (status, headers, body_bytes(response.into_body()).await.to_vec())
    }

    async fn get(&self, target: &str) -> (HeaderMap, String) {
        let (status, headers, body) = self.request(Request::get(target).body(empty()).unwrap()).await;
        assert_eq!(status, StatusCode::OK, "{target}");
        (headers, String::from_utf8(body).unwrap())
    }

    /// A request the library must answer: its headers and the `subsonic-response`. Navidrome saw nothing of it but,
    /// at most, the player's registration.
    async fn here(&self, target: &str) -> (HeaderMap, Value) {
        let before = self.seen.lock().unwrap().len();
        let (headers, body) = self.get(target).await;
        assert_eq!(headers.get(library::ANSWERED_HEADER).map(|v| v.as_bytes()), Some(&b"rust"[..]), "answered here: {target}: {body}");
        let seen = self.seen.lock().unwrap();
        for request in &seen[before..] {
            assert!(request.target.starts_with("/rest/ping?"), "only a registration reaches Navidrome, not {}", request.target);
        }
        let json: Value = serde_json::from_str(&body).unwrap_or_else(|e| panic!("{target}: {e}: {body}"));
        (headers, json["subsonic-response"].clone())
    }

    /// A request that is Navidrome's: it reached Navidrome, signed in and without its credentials.
    async fn navidromes(&self, target: &str) -> Seen {
        let (headers, body) = self.get(target).await;
        assert_eq!(body, "from navidrome", "{target}");
        assert!(headers.get(library::ANSWERED_HEADER).is_none());
        let seen = self.seen.lock().unwrap().last().cloned().expect("the request reached Navidrome");
        assert!(seen.headers.contains_key(SECRET_HEADER), "signed in by the gateway");
        assert!(!seen.target.contains("p=sesame"), "without its credentials: {}", seen.target);
        seen
    }

    fn reached(&self) -> Vec<String> {
        self.seen.lock().unwrap().iter().map(|seen| seen.target.clone()).collect()
    }

    fn db(&self) -> Connection {
        Connection::open(&self.database).unwrap()
    }
}

fn names(list: &Value) -> Vec<&str> {
    list.as_array().map(|items| items.iter().map(|item| item["name"].as_str().or(item["title"].as_str()).unwrap_or("?")).collect()).unwrap_or_default()
}

#[tokio::test]
async fn a_song_is_answered_here_as_navidrome_answers_it() {
    let w = world().await;
    let (headers, body) = w.get(&format!("/rest/getSong?{ALICE}&id=s-1")).await;
    // Navidrome's bytes for this row: its struct's field order, what it leaves out, its times and numbers
    let song = concat!(
        r#""song":{"id":"s-1","parent":"al-b","isDir":false,"title":"One","album":"Blue","artist":"Abe","track":1,"year":2020,"genre":"Rock","#,
        r#""coverArt":"dc-al-b:1","size":1000,"contentType":"audio/flac","suffix":"flac","starred":"2026-11-24T23:42:33.88+01:00","duration":61,"bitRate":320,"#,
        r#""path":"Abe/Blue/01-01 - One.flac","playCount":3,"discNumber":1,"created":"2026-11-24T23:42:33.5+01:00","albumId":"al-b","artistId":"ar-Abe","#,
        r#""type":"music","userRating":4,"played":"2026-01-04T22:15:00+01:00","bpm":0,"comment":"","sortName":"one","mediaType":"song","musicBrainzId":"","#,
        r#""isrc":[],"genres":[{"name":"Rock"}],"replayGain":{},"channelCount":2,"samplingRate":44100,"bitDepth":0,"moods":[],"artists":[],"#,
        r#""displayArtist":"Abe","albumArtists":[{"id":"ar-Abe","name":"Abe"}],"displayAlbumArtist":"Abe","contributors":[],"displayComposer":"","#,
        r#""explicitStatus":"","groupings":[],"works":[],"movements":[]}"#
    );
    assert_eq!(body, format!("{OK},{song}}}}}"));
    assert_eq!(headers["content-type"], "application/json");
    // the player's cookie, as Navidrome sets it: a new player's id (22 characters of base 62)
    let cookie = headers["set-cookie"].to_str().unwrap();
    let id = cookie.strip_prefix("nd-player-616c696365=").unwrap().strip_suffix("; Path=/; Max-Age=31536000; HttpOnly; SameSite=Strict").unwrap();
    assert!(id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric()), "{cookie}");
    assert_eq!((headers["x-content-type-options"].as_bytes(), headers["x-frame-options"].as_bytes()), (&b"nosniff"[..], &b"DENY"[..]));
    assert_eq!(headers[library::ANSWERED_HEADER], "rust");
    assert!(headers.get("content-encoding").is_none(), "not asked for");
    // registered here, as Navidrome registers it; Navidrome saw nothing
    assert!(w.reached().is_empty());
    let row: (String, String, String, String, bool, bool) = w
        .db()
        .query_row("SELECT name, coalesce(user_agent, ''), client, ip, report_real_path, scrobble_enabled FROM player WHERE id = ?1", [id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })
        .unwrap();
    assert_eq!(row, ("test []".into(), String::new(), "test".into(), "127.0.0.1".into(), false, true));
    // what Navidrome wrote for every request it answered: the user's last access
    let last_access: Option<String> = w.db().query_row("SELECT last_access_at FROM user WHERE user_name = 'alice'", [], |r| r.get(0)).unwrap();
    assert!(last_access.is_some());
}

#[tokio::test]
async fn the_player_is_registered_here_as_navidrome_registers_it() {
    let w = world().await;
    let alice: String = w.db().query_row("SELECT id FROM user WHERE user_name = 'alice'", [], |r| r.get(0)).unwrap();
    w.db()
        .execute(
            "INSERT INTO player (id, name, user_agent, user_id, client, ip, max_bit_rate, report_real_path, scrobble_enabled) \
             VALUES ('p1', 'test [old]', 'old', ?1, 'test', '10.0.0.1', 192, 0, 0)",
            [&alice],
        )
        .unwrap();
    let request = |cookie: &str, agent: &str, target: &str| {
        let mut request = Request::get(target).header(header::USER_AGENT, agent);
        if !cookie.is_empty() {
            request = request.header(header::COOKIE, cookie);
        }
        request.body(empty()).unwrap()
    };
    let player_of = |headers: &HeaderMap| headers["set-cookie"].to_str().unwrap().split(';').next().unwrap().split_once('=').unwrap().1.to_string();
    let row = |id: &str| -> (String, String, String, Option<String>, i64, bool, bool) {
        w.db()
            .query_row("SELECT name, user_agent, ip, last_seen, max_bit_rate, report_real_path, scrobble_enabled FROM player WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
            })
            .unwrap()
    };
    let song = format!("/rest/getSong?{ALICE}&id=s-1");
    let firefox = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:133.0) Gecko/20100101 Firefox/133.0";
    // the cookie's player, the user's and this client's: written with the browser as Navidrome names it, its
    // settings kept
    let (_, headers, _) = w.request(request("nd-player-616c696365=p1; other=1", firefox, &song)).await;
    assert_eq!(player_of(&headers), "p1");
    let (name, agent, ip, seen, max_bit_rate, real_path, scrobbles) = row("p1");
    assert_eq!(
        (name.as_str(), agent.as_str(), ip.as_str(), max_bit_rate, real_path, scrobbles),
        ("test [Firefox/Windows]", "Firefox/Windows", "127.0.0.1", 192, false, false)
    );
    assert!(seen.is_some());
    // written at most once a minute
    w.db().execute("UPDATE player SET last_seen = 'marker' WHERE id = 'p1'", []).unwrap();
    w.request(request("nd-player-616c696365=p1", firefox, &song)).await;
    assert_eq!(row("p1").3.as_deref(), Some("marker"));
    // no cookie: the user's player for this client and browser
    let (_, headers, _) = w.request(request("", firefox, &song)).await;
    assert_eq!(player_of(&headers), "p1");
    // another browser, another client: new players; a cookie for another client's player is not that player
    let (_, headers, _) = w.request(request("", "okhttp/4.12.0", &song)).await;
    let okhttp = player_of(&headers);
    assert_ne!(okhttp, "p1");
    assert_eq!(row(&okhttp).0, "test [okhttp]");
    let other = "/rest/ping?u=alice&p=sesame&v=1.16.1&c=other+app&f=json";
    let (_, headers, _) = w.request(request("nd-player-616c696365=p1", firefox, other)).await;
    let other_app = player_of(&headers);
    assert!(other_app != "p1" && other_app != okhttp);
    assert_eq!(row(&other_app).0, "other app [Firefox/Windows]");
    // another user's player named in the cookie is not theirs
    let (_, headers, _) = w.request(request("nd-player-726f6f74=p1", firefox, &format!("/rest/ping?{ADMIN}"))).await;
    assert_ne!(player_of(&headers), "p1");
    // the cookie is named after the user name as the request carries it
    let (_, headers, _) = w.request(request("", firefox, "/rest/ping?u=ALICE&p=sesame&v=1.16.1&c=test&f=json")).await;
    assert!(headers["set-cookie"].to_str().unwrap().starts_with("nd-player-414c494345=p1;"));
    // a player that is gone (an admin removed it) is made anew
    w.db().execute("DELETE FROM player WHERE id = 'p1'", []).unwrap();
    let (_, headers, _) = w.request(request("nd-player-616c696365=p1", firefox, &song)).await;
    assert_ne!(player_of(&headers), "p1");
    assert!(w.reached().is_empty(), "Navidrome registered nothing");
}

#[tokio::test]
async fn what_is_navidromes_goes_to_navidrome_signed_in() {
    let w = world().await;
    // XML and JSONP (decision 1: JSON only)
    for format in ["", "&f=xml", "&f=jsonp&callback=cb"] {
        let seen = w.navidromes(&format!("/rest/getSong?u=alice&p=sesame&v=1.16.1&c=test{format}&id=s-1")).await;
        assert!(seen.target.starts_with("/rest/getSong?u=alice&v=1.16.1&c=test"), "{}", seen.target);
    }
    // a parameter Sonus clients do not send
    w.navidromes(&format!("/rest/getAlbumList2?{ALICE}&type=newest&musicFolderId=1")).await;
    w.navidromes(&format!("/rest/getAlbumList2?{ALICE}&type=newest&musicFolderId=")).await;
    // an offset without a limit: Navidrome's query fails, and it says so
    w.navidromes(&format!("/rest/getAlbumList2?{ALICE}&type=newest&size=0&offset=2")).await;
    // methods not taken over
    w.navidromes(&format!("/rest/getAlbumList?{ALICE}&type=newest")).await;
    w.navidromes(&format!("/rest/getArtists?{ALICE}")).await;
    w.navidromes(&format!("/rest/getTopSongs?{ALICE}&artist=Abe")).await;
    // a song whose content type Go would ask the operating system for, alone and in its album
    w.navidromes(&format!("/rest/getSong?{ALICE}&id=s-x")).await;
    w.navidromes(&format!("/rest/getAlbum?{ALICE}&id=al-10")).await;
    // parameters that are not text
    w.navidromes(&format!("/rest/getSong?{ALICE}&id=%ff")).await;
    // rows this server does not read as Go's decoders do
    w.db().execute("UPDATE media_file SET participants = '{\"singer\":[]}' WHERE id = 's-3'", []).unwrap();
    w.navidromes(&format!("/rest/getSong?{ALICE}&id=s-3")).await;
    w.db().execute("UPDATE album SET discs = '[1]' WHERE id = 'al-c'", []).unwrap();
    w.navidromes(&format!("/rest/getAlbum?{ALICE}&id=al-c")).await;
    // a player with a transcoding set (songs then carry transcodedSuffix)
    w.db().execute("UPDATE player SET transcoding_id = 'tr-1'", []).unwrap();
    w.navidromes(&format!("/rest/getSong?{ALICE}&id=s-1")).await;
    w.navidromes(&format!("/rest/getAlbumList2?{ALICE}&type=newest")).await;
}

#[tokio::test]
async fn a_player_whose_transcoding_is_gone_is_navidromes() {
    // Navidrome registers no player then (its Register fails), so it answers the request itself
    let w = world().await;
    w.here(&format!("/rest/getSong?{ALICE}&id=s-1")).await;
    w.db().execute("UPDATE player SET transcoding_id = 'gone'", []).unwrap();
    w.navidromes(&format!("/rest/getSong?{ALICE}&id=s-1")).await;
}

#[tokio::test]
async fn a_user_sees_what_navidrome_would_show_them() {
    let w = world().await;
    // bob has no library: nothing is there for him
    assert_eq!(w.get(&format!("/rest/getSong?{BOB}&id=s-1")).await.1, failed(70, "Song not found"));
    assert_eq!(w.get(&format!("/rest/getAlbum?{BOB}&id=al-b")).await.1, failed(70, "Album not found"));
    let (headers, list) = w.here(&format!("/rest/getAlbumList2?{BOB}&type=alphabeticalByName")).await;
    assert_eq!(list["albumList2"], serde_json::json!({}), "an empty list has no album member");
    assert_eq!(headers["x-total-count"], "0");
    // an admin sees every library, granted or not; and their own annotations, not alice's
    let (_, list) = w.here(&format!("/rest/getAlbumList2?{ADMIN}&type=alphabeticalByName")).await;
    assert_eq!(names(&list["albumList2"]["album"]).len(), 4);
    let (_, album) = w.here(&format!("/rest/getAlbum?{ADMIN}&id=al-b")).await;
    assert!(album["album"].get("starred").is_none() && album["album"].get("playCount").is_none(), "{album}");
    assert_eq!(album["album"]["userRating"], 0);
    assert_eq!(names(&w.here(&format!("/rest/getAlbumList2?{ADMIN}&type=frequent")).await.1["albumList2"]["album"]), ["Album 2"]);
    // alice sees hers
    let (_, album) = w.here(&format!("/rest/getAlbum?{ALICE}&id=al-b")).await;
    let album = &album["album"];
    assert_eq!(
        (album["starred"].as_str(), album["playCount"].as_i64(), album["userRating"].as_i64()),
        (Some("2026-11-24T23:42:33.88+01:00"), Some(4), Some(5))
    );
    assert_eq!(album["played"], "2026-01-04T22:15:00+01:00");
    assert_eq!(album["coverArt"], "al-al-b_33401af5b95c979a");
    assert_eq!(names(&album["song"]), ["One", "Two"]);
    assert_eq!(album["song"][1]["contentType"], "audio/mpeg");
    // an album known to have no picture: no coverArt; its song falls back to its disc
    let (_, album) = w.here(&format!("/rest/getAlbum?{ALICE}&id=al-c")).await;
    assert!(album["album"].get("coverArt").is_none());
    assert_eq!(album["album"]["name"], "<Cyan> & \"Co\"");
    assert_eq!(album["album"]["song"][0]["coverArt"], "dc-al-c:1");
    // an unknown id, no id, a song's id for an album
    for target in ["getAlbum?id=nope", "getAlbum?", "getAlbum?id=", "getAlbum?id=s-1"] {
        assert_eq!(w.get(&format!("/rest/{target}&{ALICE}")).await.1, failed(70, "Album not found"), "{target}");
    }
    assert_eq!(w.get(&format!("/rest/getSong?{ALICE}")).await.1, failed(70, "Song not found"));
}

#[tokio::test]
async fn names_are_escaped_as_go_escapes_them() {
    let w = world().await;
    let (_, body) = w.get(&format!("/rest/getAlbum?{ALICE}&id=al-c")).await;
    let u = "\\u";
    assert!(body.contains(&format!(r#""name":"{u}003cCyan{u}003e {u}0026 \"Co\"""#)), "{body}");
}

#[tokio::test]
async fn album_lists_in_every_order() {
    let w = world().await;
    let list = async |query: &str| {
        let (headers, body) = w.here(&format!("/rest/getAlbumList2?{ALICE}&{query}")).await;
        let albums = names(&body["albumList2"]["album"]).into_iter().map(str::to_string).collect::<Vec<_>>();
        (albums, headers["x-total-count"].to_str().unwrap().to_string())
    };
    let all = |names: &[&str]| (names.iter().map(|n| n.to_string()).collect::<Vec<_>>(), "4".to_string());
    assert_eq!(list("type=alphabeticalByName").await, all(&["<Cyan> & \"Co\"", "Album 10", "Album 2", "Blue"]));
    assert_eq!(list("type=alphabeticalByArtist").await, all(&["<Cyan> & \"Co\"", "Blue", "Album 10", "Album 2"]));
    assert_eq!(list("type=newest").await, all(&["<Cyan> & \"Co\"", "Blue", "Album 2", "Album 10"]));
    assert_eq!(list("type=byYear&fromYear=1990&toYear=2015").await, (vec!["<Cyan> & \"Co\"".into(), "Album 2".into(), "Album 10".into()], "3".into()));
    assert_eq!(list("type=byYear&fromYear=2015&toYear=1990").await.0, ["Album 10", "Album 2", "<Cyan> & \"Co\""]);
    assert_eq!(list("type=byGenre&genre=rock").await.1, "4");
    assert_eq!(list("type=byGenre&genre=Jazz").await, (vec![], "0".into()));
    for kind in ["starred", "frequent", "recent", "highest"] {
        assert_eq!(list(&format!("type={kind}")).await, (vec!["Blue".into()], "1".into()), "{kind}");
    }
    // paging: the count is the whole list's
    assert_eq!(list("type=alphabeticalByName&size=2&offset=1").await, (vec!["Album 10".into(), "Album 2".into()], "4".into()));
    assert_eq!(list("type=alphabeticalByName&size=2&offset=3").await.0, ["Blue"]);
    assert_eq!(list("type=alphabeticalByName&size=2&offset=4").await.0, Vec::<String>::new());
    assert_eq!(list("type=alphabeticalByName&size=0").await.0.len(), 4);
    assert_eq!(list("type=alphabeticalByName&size=1&offset=-3").await.0, ["<Cyan> & \"Co\""]);
    // errors, in Navidrome's words
    for (query, code, message) in [
        ("size=3", 10, "missing parameter: 'type'"),
        ("type=byGenre", 10, "missing parameter: 'genre'"),
        ("type=byYear&fromYear=1990", 10, "missing parameter: 'toYear'"),
        ("type=byYear&fromYear=x&toYear=1", 0, "invalid parameter 'fromYear': expected integer, got 'x'"),
        ("type=best", 0, "type 'best' not implemented"),
    ] {
        assert_eq!(w.get(&format!("/rest/getAlbumList2?{ALICE}&{query}")).await.1, failed(code, message), "{query}");
    }
    // the same as a form post, and under .view
    let form = Request::post("/rest/getAlbumList2.view")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(full(format!("{ALICE}&type=alphabeticalByName&size=1&offset=3")))
        .unwrap();
    let (_, headers, body) = w.request(form).await;
    assert_eq!(headers[library::ANSWERED_HEADER], "rust");
    assert!(String::from_utf8(body).unwrap().contains(r#""albumList2":{"album":[{"id":"al-b","name":"Blue""#));
}

#[tokio::test]
async fn a_random_list_pages_over_every_album_once() {
    let w = world().await;
    let page = async |offset: usize| {
        let (_, body) = w.here(&format!("/rest/getAlbumList2?{ALICE}&type=random&size=2&offset={offset}")).await;
        names(&body["albumList2"]["album"]).into_iter().map(str::to_string).collect::<Vec<_>>()
    };
    let mut orders = std::collections::HashSet::new();
    for _ in 0..12 {
        // a pass from the start: the pages belong together, as Navidrome's do until the list starts over
        let mut seen = page(0).await;
        seen.extend(page(2).await);
        assert!(page(4).await.is_empty());
        orders.insert(seen.clone());
        seen.sort();
        assert_eq!(seen, ["<Cyan> & \"Co\"", "Album 10", "Album 2", "Blue"], "each album once");
    }
    assert!(orders.len() > 1, "another order when the list starts over");
}

#[tokio::test]
async fn navidromes_settings_change_the_lists() {
    // EnableNaturalSorting: "Album 2" before "Album 10" (Navidrome's NATSORT collation, registered here too)
    let natural = world_with(LibraryOptions { enable_natural_sorting: true, ..LibraryOptions::default() }, true).await;
    let (_, list) = natural.here(&format!("/rest/getAlbumList2?{ALICE}&type=alphabeticalByName")).await;
    assert_eq!(names(&list["albumList2"]["album"]), ["<Cyan> & \"Co\"", "Album 2", "Album 10", "Blue"]);

    // PreferSortTags: the sort tag orders the list and is the sortName
    let sort_tags = world_with(LibraryOptions { prefer_sort_tags: true, ..LibraryOptions::default() }, true).await;
    sort_tags.db().execute("UPDATE album SET sort_album_name = 'Zzz' WHERE id = 'al-c'", []).unwrap();
    let (_, list) = sort_tags.here(&format!("/rest/getAlbumList2?{ALICE}&type=alphabeticalByName")).await;
    assert_eq!(names(&list["albumList2"]["album"]), ["Album 10", "Album 2", "Blue", "<Cyan> & \"Co\""]);
    assert_eq!(list["albumList2"]["album"][3]["sortName"], "Zzz");

    // RecentlyAddedByModTime: newest by the files' change time, which is also "created"
    let by_mod_time = world_with(LibraryOptions { recently_added_by_mod_time: true, ..LibraryOptions::default() }, true).await;
    by_mod_time.db().execute("UPDATE album SET updated_at = '2026-06-01 00:00:00+01:00' WHERE id = 'al-10'", []).unwrap();
    let (_, list) = by_mod_time.here(&format!("/rest/getAlbumList2?{ALICE}&type=newest&size=1")).await;
    assert_eq!(list["albumList2"]["album"][0]["name"], "Album 10");
    assert_eq!(list["albumList2"]["album"][0]["created"], "2026-06-01T00:00:00+01:00");

    // AlbumPlayCountMode normalized: plays divided by the album's songs (4 plays of 2 songs)
    let normalized = world_with(LibraryOptions { normalized_album_play_count: true, enable_average_rating: false, ..LibraryOptions::default() }, true).await;
    normalized.db().execute("UPDATE album SET average_rating = 4.5 WHERE id = 'al-b'", []).unwrap();
    let (_, album) = normalized.here(&format!("/rest/getAlbum?{ALICE}&id=al-b")).await;
    assert_eq!(album["album"]["playCount"], 2);
    assert!(album["album"].get("averageRating").is_none(), "Subsonic.EnableAverageRating off");
    let (_, album) = world().await.here(&format!("/rest/getAlbum?{ALICE}&id=al-b")).await;
    assert_eq!(album["album"]["playCount"], 4);
}

#[tokio::test]
async fn a_players_settings_change_a_song() {
    let w = world().await;
    w.here(&format!("/rest/ping?{ALICE}")).await;
    // ReportRealPath, read from the player's row at every request
    w.db().execute("UPDATE player SET report_real_path = TRUE", []).unwrap();
    if library::entities::REAL_PATHS {
        let (_, song) = w.here(&format!("/rest/getSong?{ALICE}&id=s-1")).await;
        assert_eq!(song["song"]["path"], "/music/a/One.flac");
    } else {
        // where Go joins paths by other rules (Windows), such a player's songs are Navidrome's
        w.navidromes(&format!("/rest/getSong?{ALICE}&id=s-1")).await;
    }
    w.db().execute("UPDATE player SET report_real_path = FALSE", []).unwrap();
    let (_, song) = w.here(&format!("/rest/getSong?{ALICE}&id=s-1")).await;
    assert_eq!(song["song"]["path"], "Abe/Blue/01-01 - One.flac");
    // Subsonic.LegacyClients and MinimalClients go by the client's name
    let (_, song) = w.here("/rest/getSong?u=alice&p=sesame&v=1.16.1&c=DSub&f=json&id=s-1").await;
    assert!(song["song"].get("mediaType").is_none() && song["song"].get("albumId").is_some());
    let (_, song) = w.here("/rest/getSong?u=alice&p=sesame&v=1.16.1&c=SubMusic&f=json&id=s-1").await;
    assert_eq!(song["song"], serde_json::json!({"id": "s-1", "isDir": false, "title": "One"}));
}

#[tokio::test]
async fn answers_are_compressed_for_clients_that_take_gzip() {
    let w = world().await;
    let request = Request::get(format!("/rest/getAlbumList2?{ALICE}&type=newest")).header(header::ACCEPT_ENCODING, "gzip, deflate, br").body(empty()).unwrap();
    let (status, headers, body) = w.request(request).await;
    assert_eq!((status, headers["content-encoding"].as_bytes()), (StatusCode::OK, &b"gzip"[..]));
    assert_eq!(values(&headers, "vary"), ["Origin", "Accept-Encoding"]);
    let mut text = String::new();
    flate2::read::GzDecoder::new(&body[..]).read_to_string(&mut text).unwrap();
    assert!(text.starts_with(&format!("{OK},\"albumList2\":{{\"album\":[{{\"id\":\"al-c\"")), "{text}");
}

#[tokio::test]
async fn a_sign_in_is_checked_before_anything_is_read() {
    let w = world().await;
    assert_eq!(w.get("/rest/getSong?u=alice&p=wrong&v=1.16.1&c=test&f=json&id=s-1").await.1, failed(40, "Wrong username or password"));
    assert_eq!(w.get("/rest/getAlbumList2?u=alice&p=sesame&c=test&f=json&type=newest").await.1, failed(10, "missing parameter: 'v'"));
    assert!(w.reached().is_empty(), "nothing reached Navidrome, not even a registration");
}

/// More of the library for the lists: the two artists (known to have no picture), a starred artist, three playlists
/// (alice's own, root's public one, root's smart one) and one of root's that is private, and alice's play queue.
fn add_lists(conn: &Connection) {
    for (artist, albums) in [("Abe", 2), ("Zed", 2)] {
        conn.execute("INSERT INTO artist (id, name, order_artist_name) VALUES ('ar-' || ?1, ?1, lower(?1))", [artist]).unwrap();
        let stats = format!(
            r#"{{"albumartist":{{"a":{albums},"m":3,"s":10}},"maincredit":{{"a":{},"m":3,"s":10}},"total":{{"a":{albums},"m":3,"s":10}}}}"#,
            albums + 1
        );
        conn.execute("INSERT INTO library_artist (library_id, artist_id, stats) VALUES (1, 'ar-' || ?1, ?2)", (artist, stats)).unwrap();
        conn.execute("INSERT INTO item_artwork (item_kind, item_id, hash) VALUES ('ar', 'ar-' || ?1, '')", [artist]).unwrap();
    }
    annotate(conn, "id-alice", "ar-Abe", "artist", 0, 0, true);
    let playlist = |id: &str, name: &str, owner: &str, public: bool, rules: Option<&str>| {
        conn.execute(
            "INSERT INTO playlist (id, name, comment, duration, song_count, public, created_at, updated_at, owner_id, rules, evaluated_at) \
             VALUES (?1, ?2, 'a comment', 123.9, 2, ?3, '2026-11-24 23:42:33.9+01:00', '2026-11-24 23:42:34+01:00', ?4, ?5, \
             CASE WHEN ?5 IS NOT NULL THEN '2026-11-24 23:42:33.5+01:00' END)",
            (id, name, public, owner, rules),
        )
        .unwrap();
    };
    playlist("pl-own", "Road Trip", "id-alice", false, None);
    playlist("pl-shared", "Shared Picks", "id-root", true, None);
    playlist("pl-smart", "All FLAC", "id-root", true, Some(r#"{"all":[{"is":{"filetype":"flac"}}],"sort":"title"}"#));
    playlist("pl-secret", "Secret", "id-root", false, None);
    for (playlist, position, song) in [("pl-own", 1, "s-2"), ("pl-own", 2, "s-gone"), ("pl-own", 3, "s-1"), ("pl-shared", 1, "s-3"), ("pl-smart", 1, "s-1")] {
        conn.execute("INSERT INTO playlist_tracks (id, playlist_id, media_file_id) VALUES (?1, ?2, ?3)", (position, playlist, song)).unwrap();
    }
    conn.execute("INSERT INTO item_artwork (item_kind, item_id, hash) VALUES ('pl', 'pl-own', '560ad02e92edcc95')", []).unwrap();
    conn.execute(
        "INSERT INTO playqueue (id, user_id, current, changed_by, items, created_at, updated_at, position) \
         VALUES ('pq-1', 'id-alice', 1, 'Sonus', 's-2,s-gone,s-1', '2026-11-24 23:00:00+01:00', '2026-11-24 23:42:33.9263+01:00', 5000)",
        [],
    )
    .unwrap();
}

async fn world_with_lists() -> World {
    let w = world().await;
    add_lists(&w.db());
    w
}

fn ids(list: &Value) -> Vec<&str> {
    list.as_array().map(|items| items.iter().map(|item| item["id"].as_str().unwrap_or("?")).collect()).unwrap_or_default()
}

fn nothing() -> Value {
    serde_json::json!({})
}

#[tokio::test]
async fn a_search_for_nothing_pages_the_library_in_the_tables_order() {
    let w = world_with_lists().await;
    let sync = |count: i64, offset: i64| format!("/rest/search3?{ALICE}&query=&songCount={count}&songOffset={offset}&albumCount=0&artistCount=0");
    let (_, page) = w.here(&sync(2, 0)).await;
    assert_eq!(ids(&page["searchResult3"]["song"]), ["s-1", "s-2"]);
    assert!(page["searchResult3"].get("album").is_none() && page["searchResult3"].get("artist").is_none(), "a count of 0 asks for none");
    assert_eq!(page["searchResult3"]["song"][0]["starred"], "2026-11-24T23:42:33.88+01:00", "with the user's own annotations");
    assert_eq!(ids(&w.here(&sync(1, 2)).await.1["searchResult3"]["song"]), ["s-3"]);
    assert_eq!(w.here(&sync(2, 4)).await.1["searchResult3"], nothing(), "past the end: nothing, and no error");
    // no query at all, two quotes, a star: everything, 20 of each kind
    for query in ["", "&query=%22%22", "&query=*"] {
        let (_, all) = w.here(&format!("/rest/search3?{ALICE}{query}&songCount=3")).await;
        assert_eq!(ids(&all["searchResult3"]["song"]), ["s-1", "s-2", "s-3"], "{query}");
        assert_eq!(ids(&all["searchResult3"]["album"]), ["al-10", "al-2", "al-b", "al-c"]);
        assert_eq!(ids(&all["searchResult3"]["artist"]), ["ar-Abe", "ar-Zed"]);
    }
    // an offset without a count is not SQL for Navidrome either: no rows
    assert_eq!(w.here(&sync(-1, 1)).await.1["searchResult3"], nothing());
    // the page that would show the song with a content type of the system's: Navidrome's
    w.navidromes(&sync(500, 0)).await;
    // what a user may see: bob has no library, an admin every one
    assert_eq!(w.here(&format!("/rest/search3?{BOB}&query=")).await.1["searchResult3"], nothing());
    let (_, admin) = w.here(&format!("/rest/search3?{ADMIN}&query=&songCount=3")).await;
    assert_eq!(ids(&admin["searchResult3"]["artist"]), ["ar-Abe", "ar-Zed"]);
    assert!(admin["searchResult3"]["song"][0].get("starred").is_none(), "the admin's own annotations, not alice's");
}

#[tokio::test]
async fn a_search_for_words_goes_through_fts5_like_or_musicbrainz_ids() {
    let w = world_with_lists().await;
    let search =
        async |query: &str| w.here(&format!("/rest/search3?{ALICE}&query={query}&songCount=20&albumCount=20&artistCount=20")).await.1["searchResult3"].clone();
    // words: FTS5, any case, prefixes
    let blue = search("BLU").await;
    assert_eq!(ids(&blue["album"]), ["al-b"]);
    assert_eq!(ids(&blue["song"]), ["s-1", "s-2"], "songs of the album, by title");
    assert!(blue.get("artist").is_none());
    assert_eq!(ids(&search("album+2").await["album"]), ["al-2"]);
    let (_, phrase) = w.here(&format!("/rest/search3?{ALICE}&query=%22album+10%22&songCount=0")).await;
    assert_eq!(ids(&phrase["searchResult3"]["album"]), ["al-10"], "a phrase");
    assert_eq!(search("o").await, nothing(), "one character is too broad");
    assert_eq!(search("nothing+like+it").await, nothing());
    assert_eq!(ids(&search("co+cyan").await["album"]), ["al-c"], "every word, in any order");
    assert_eq!(search("cyan+AND+co").await, nothing(), "FTS5's operators are words like any other: nothing here has an 'and'");
    // an artist: Navidrome's ArtistID3
    let abe = search("abe").await;
    assert_eq!(
        abe["artist"],
        serde_json::json!([{"id": "ar-Abe", "name": "Abe", "albumCount": 2, "starred": "2026-11-24T23:42:33.88+01:00", "musicBrainzId": "", "sortName": "abe",
            "roles": ["albumartist", "maincredit"]}])
    );
    assert_eq!(ids(&abe["album"]).len(), 2, "the albums of this album artist");
    // Chinese, Japanese, Korean: LIKE, a single character too
    w.db().execute("UPDATE media_file SET title = '夜の歌' WHERE id = 's-3'", []).unwrap();
    assert_eq!(ids(&search("%E5%A4%9C").await["song"]), ["s-3"]);
    assert_eq!(ids(&search("%E5%A4%9C+%E6%AD%8C").await["song"]), ["s-3"], "every word, anywhere");
    assert_eq!(search("%E5%A4%9C+%E6%9C%9D").await, nothing());
    // punctuation: the word through FTS5; what FTS5 would lose, with LIKE
    assert_eq!(ids(&search("%3CCyan%3E").await["album"]), ["al-c"]);
    assert_eq!(ids(&search("%26+%22").await["album"]), ["al-c"]);
    // a MusicBrainz id, in any case
    w.db().execute("UPDATE media_file SET mbz_recording_id = '0f3d6a8e-5c1b-4d2a-9e7f-1a2b3c4d5f01' WHERE id = 's-2'", []).unwrap();
    let by_id = search("0F3D6A8E-5C1B-4D2A-9E7F-1A2B3C4D5F01").await;
    assert_eq!((ids(&by_id["song"]), by_id.get("album").is_none()), (vec!["s-2"], true));
    // paging
    let page = w.here(&format!("/rest/search3?{ALICE}&query=album&albumCount=1&albumOffset=1&songCount=0&artistCount=0")).await.1;
    assert_eq!(ids(&page["searchResult3"]["album"]).len(), 1);
    // legacy clients get no OpenSubsonic fields; Subsonic.ArtistParticipations counts the albums an artist is only on
    let (_, legacy) = w.here("/rest/search3?u=alice&p=sesame&v=1.16.1&c=DSub&f=json&query=abe").await;
    assert!(legacy["searchResult3"]["artist"][0].get("roles").is_none() && legacy["searchResult3"]["album"][0].get("userRating").is_none());
    let participations = world_with(LibraryOptions { artist_participations: true, ..LibraryOptions::default() }, true).await;
    add_lists(&participations.db());
    assert_eq!(participations.here(&format!("/rest/search3?{ALICE}&query=zed&songCount=0")).await.1["searchResult3"]["artist"][0]["albumCount"], 3);
}

#[tokio::test]
async fn searches_that_stay_navidromes() {
    let w = world_with_lists().await;
    w.navidromes(&format!("/rest/search3?{ALICE}&query=blue&musicFolderId=1")).await;
    w.navidromes(&format!("/rest/search3?{ALICE}&query=%ff")).await;
    w.navidromes(&format!("/rest/search2?{ALICE}&query=blue")).await;
    // an artist with a picture (or one not looked for yet) carries a link Navidrome signs
    w.db().execute("UPDATE item_artwork SET hash = '00ff00ff00ff00ff' WHERE item_kind = 'ar' AND item_id = 'ar-Zed'", []).unwrap();
    w.navidromes(&format!("/rest/search3?{ALICE}&query=zed")).await;
    w.navidromes(&format!("/rest/search3?{ALICE}&query=&songCount=1")).await;
    w.here(&format!("/rest/search3?{ALICE}&query=zed&artistCount=0&songCount=0")).await;
    w.here(&format!("/rest/search3?{ALICE}&query=abe")).await;
    w.db().execute("DELETE FROM item_artwork WHERE item_kind = 'ar'", []).unwrap();
    w.navidromes(&format!("/rest/search3?{ALICE}&query=abe")).await;
    w.navidromes(&format!("/rest/getStarred2?{ALICE}")).await;
    // Navidrome's older search (Search.Backend = legacy, Search.FullString)
    for options in
        [LibraryOptions { legacy_search: true, ..LibraryOptions::default() }, LibraryOptions { search_full_string: true, ..LibraryOptions::default() }]
    {
        let legacy = world_with(options, true).await;
        legacy.navidromes(&format!("/rest/search3?{ALICE}&query=blue")).await;
    }
}

#[tokio::test]
async fn what_a_user_starred() {
    let w = world_with_lists().await;
    let (_, starred) = w.here(&format!("/rest/getStarred2?{ALICE}")).await;
    let starred = &starred["starred2"];
    assert_eq!((ids(&starred["artist"]), ids(&starred["album"]), ids(&starred["song"])), (vec!["ar-Abe"], vec!["al-b"], vec!["s-1"]));
    assert_eq!(starred["artist"][0]["albumCount"], 2);
    assert_eq!(starred["album"][0]["starred"], "2026-11-24T23:42:33.88+01:00");
    // nothing starred: an empty object, as Navidrome writes it
    assert_eq!(w.get(&format!("/rest/getStarred2?{ADMIN}")).await.1, format!("{OK},\"starred2\":{{}}}}}}"));
    assert_eq!(w.here(&format!("/rest/getStarred2?{BOB}")).await.1["starred2"], nothing());
    // the latest first
    annotate(&w.db(), "id-alice", "s-2", "media_file", 0, 0, true);
    w.db().execute("UPDATE annotation SET starred_at = '2026-11-25 08:00:00+01:00' WHERE item_id = 's-2'", []).unwrap();
    assert_eq!(ids(&w.here(&format!("/rest/getStarred2.view?{ALICE}")).await.1["starred2"]["song"]), ["s-2", "s-1"]);
    w.navidromes(&format!("/rest/getStarred2?{ALICE}&musicFolderId=1")).await;
    w.navidromes(&format!("/rest/getStarred?{ALICE}")).await;
}

#[tokio::test]
async fn playlists_a_user_may_see() {
    let w = world_with_lists().await;
    let (_, body) = w.get(&format!("/rest/getPlaylists?{ALICE}")).await;
    // Navidrome's bytes: by name; `public` left out when false; someone else's and a smart one read-only; a smart
    // one good until Navidrome's refresh delay after it was filled
    let expected = concat!(
        r#""playlists":{"playlist":[{"id":"pl-smart","name":"All FLAC","comment":"a comment","songCount":2,"duration":123,"public":true,"owner":"root","#,
        r#""created":"2026-11-24T23:42:33.9+01:00","changed":"2026-11-24T23:42:34+01:00","coverArt":"pl-pl-smart","readonly":true,"#,
        r#""validUntil":"2026-11-24T23:42:38.5+01:00"},"#,
        r#"{"id":"pl-own","name":"Road Trip","comment":"a comment","songCount":2,"duration":123,"owner":"alice","created":"2026-11-24T23:42:33.9+01:00","#,
        r#""changed":"2026-11-24T23:42:34+01:00","coverArt":"pl-pl-own_560ad02e92edcc95","readonly":false},"#,
        r#"{"id":"pl-shared","name":"Shared Picks","comment":"a comment","songCount":2,"duration":123,"public":true,"owner":"root","#,
        r#""created":"2026-11-24T23:42:33.9+01:00","changed":"2026-11-24T23:42:34+01:00","coverArt":"pl-pl-shared","readonly":true}]}"#
    );
    assert_eq!(body, format!("{OK},{expected}}}}}"));
    // an admin sees every playlist; someone with none of their own the public ones
    assert_eq!(ids(&w.here(&format!("/rest/getPlaylists?{ADMIN}")).await.1["playlists"]["playlist"]), ["pl-smart", "pl-own", "pl-secret", "pl-shared"]);
    assert_eq!(ids(&w.here(&format!("/rest/getPlaylists?{BOB}")).await.1["playlists"]["playlist"]), ["pl-smart", "pl-shared"]);
    // minimal and legacy clients
    let (_, minimal) = w.here("/rest/getPlaylists?u=alice&p=sesame&v=1.16.1&c=SubMusic&f=json").await;
    assert_eq!(
        minimal["playlists"]["playlist"][1],
        serde_json::json!({"id": "pl-own", "name": "Road Trip", "songCount": 2, "duration": 123, "created": "2026-11-24T23:42:33.9+01:00",
            "changed": "2026-11-24T23:42:34+01:00"})
    );
    let (_, legacy) = w.here("/rest/getPlaylists?u=alice&p=sesame&v=1.16.1&c=DSub&f=json").await;
    assert!(legacy["playlists"]["playlist"][0].get("readonly").is_none() && legacy["playlists"]["playlist"][0].get("coverArt").is_some());
    // SmartPlaylistRefreshDelay
    let slow = world_with(LibraryOptions { smart_playlist_refresh_delay: Duration::from_secs(3600), ..LibraryOptions::default() }, true).await;
    add_lists(&slow.db());
    assert_eq!(slow.here(&format!("/rest/getPlaylists?{ALICE}")).await.1["playlists"]["playlist"][0]["validUntil"], "2026-11-25T00:42:33.5+01:00");
    // rules nobody can read: Navidrome's error
    w.db().execute("UPDATE playlist SET rules = '{\"all\":[]}' WHERE id = 'pl-smart'", []).unwrap();
    w.navidromes(&format!("/rest/getPlaylists?{ALICE}")).await;
}

#[tokio::test]
async fn a_playlist_with_its_songs() {
    let w = world_with_lists().await;
    let (_, own) = w.here(&format!("/rest/getPlaylist?{ALICE}&id=pl-own")).await;
    let own = &own["playlist"];
    // in the playlist's order, without the song that is gone; counted and timed from the songs that are there
    assert_eq!(ids(&own["entry"]), ["s-2", "s-1"]);
    assert_eq!((own["songCount"].as_i64(), own["duration"].as_i64(), own["readonly"].as_bool()), (Some(2), Some(123), Some(false)));
    assert_eq!(own["entry"][1]["starred"], "2026-11-24T23:42:33.88+01:00");
    assert_eq!(own["entry"][1]["userRating"], 4);
    assert!(own.get("public").is_none());
    // someone else's public playlist: read-only; a private one is not there for them; an admin reads any
    let (_, shared) = w.here(&format!("/rest/getPlaylist?{ALICE}&id=pl-shared")).await;
    let shared = &shared["playlist"];
    assert_eq!((ids(&shared["entry"]), shared["readonly"].as_bool(), shared["songCount"].as_i64()), (vec!["s-3"], Some(true), Some(1)));
    assert_eq!(w.get(&format!("/rest/getPlaylist?{ALICE}&id=pl-secret")).await.1, failed(70, "playlist not found"));
    assert_eq!(w.get(&format!("/rest/getPlaylist?{BOB}&id=pl-own")).await.1, failed(70, "playlist not found"));
    assert_eq!(w.here(&format!("/rest/getPlaylist?{ADMIN}&id=pl-own")).await.1["playlist"]["readonly"], true, "not the owner");
    assert_eq!(w.get(&format!("/rest/getPlaylist?{ALICE}&id=nope")).await.1, failed(70, "playlist not found"));
    assert_eq!(w.get(&format!("/rest/getPlaylist?{ALICE}")).await.1, failed(10, "missing parameter: 'id'"));
    // a user without the library sees a public playlist without its songs
    let (_, empty) = w.here(&format!("/rest/getPlaylist?{BOB}&id=pl-shared")).await;
    assert!(empty["playlist"].get("entry").is_none());
    assert_eq!(empty["playlist"]["songCount"], 0);
    // a playlist Navidrome keeps in step with a file is read-only for its owner too
    w.db().execute("UPDATE playlist SET sync = TRUE WHERE id = 'pl-own'", []).unwrap();
    assert_eq!(w.here(&format!("/rest/getPlaylist?{ALICE}&id=pl-own")).await.1["playlist"]["readonly"], true);
    // a smart playlist somebody else fills: as it was last filled
    assert_eq!(ids(&w.here(&format!("/rest/getPlaylist?{ALICE}&id=pl-smart")).await.1["playlist"]["entry"]), ["s-1"]);
}

#[tokio::test]
async fn the_saved_play_queue() {
    let w = world_with_lists().await;
    let (_, queue) = w.here(&format!("/rest/getPlayQueue?{ALICE}")).await;
    let queue = &queue["playQueue"];
    // the queue's order, without the song that is gone; `current` is the song at the saved index of what is left
    assert_eq!(ids(&queue["entry"]), ["s-2", "s-1"]);
    assert_eq!(
        (queue["current"].as_str(), queue["position"].as_i64(), queue["username"].as_str(), queue["changedBy"].as_str(), queue["changed"].as_str()),
        (Some("s-1"), Some(5000), Some("alice"), Some("Sonus"), Some("2026-11-24T23:42:33.9263+01:00"))
    );
    // none saved: the user's name and Go's zero time
    let none = format!("{OK},\"playQueue\":{{\"username\":\"bob\",\"changed\":\"0001-01-01T00:00:00Z\",\"changedBy\":\"\"}}}}}}");
    assert_eq!(w.get(&format!("/rest/getPlayQueue?{BOB}")).await.1, none);
    // an index past the end: no current song; position 0 is left out
    w.db().execute("UPDATE playqueue SET current = 2, position = 0", []).unwrap();
    let (_, queue) = w.here(&format!("/rest/getPlayQueue?{ALICE}")).await;
    assert!(queue["playQueue"].get("current").is_none() && queue["playQueue"].get("position").is_none());
    // a queue of songs that are all gone answers as none saved
    w.db().execute("UPDATE playqueue SET items = 's-gone,s-gone2'", []).unwrap();
    let (_, queue) = w.here(&format!("/rest/getPlayQueue?{ALICE}")).await;
    assert_eq!(queue["playQueue"], serde_json::json!({"username": "alice", "changed": "0001-01-01T00:00:00Z", "changedBy": ""}));
    w.navidromes(&format!("/rest/getPlayQueueByIndex?{ALICE}")).await;
}

const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x02, 0x03, 0x04, 0x05];
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR resized";
const FOLDER_HASH: &str = "9046b47ac73f2574";
const STORE_HASH: &str = "33401af5b95c979a";

fn mtime_nanos(path: &Path) -> i64 {
    std::fs::metadata(path).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as i64
}

/// The world with pictures: album Blue's cover is a file in its folder, album 2's is in Navidrome's image store
/// (taken out of a song's file), album Cyan has none, album 10 has no state yet.
async fn world_with_pictures() -> (World, PathBuf, PathBuf) {
    world_with_pictures_and(None).await
}

async fn world_with_pictures_and(mirror: Option<Arc<Mirror>>) -> (World, PathBuf, PathBuf) {
    let (music, data) = {
        let base = std::env::temp_dir().join(format!("sonus-library-disk-{}-{}", std::process::id(), WORLDS.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&base);
        (base.join("music"), base.join("data"))
    };
    std::fs::create_dir_all(music.join("a")).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let options = LibraryOptions { data_folder: data.to_string_lossy().into_owned(), ..LibraryOptions::default() };
    let w = world_with_mirror(options, true, mirror).await;
    let db = w.db();
    db.execute("UPDATE library SET path = ?1", [music.to_string_lossy()]).unwrap();
    // a cover in the album's folder
    let cover = music.join("a").join("cover.jpg");
    std::fs::write(&cover, JPEG).unwrap();
    db.execute("DELETE FROM item_artwork", []).unwrap();
    let state = "INSERT INTO item_artwork (item_kind, item_id, hash, source, source_path, ref_mtime, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, '2026-11-24 23:42:38.07+01:00')";
    db.execute(state, ("al", "al-b", FOLDER_HASH, "folder", cover.to_string_lossy(), mtime_nanos(&cover))).unwrap();
    // a cover taken out of a song's file, kept in Navidrome's image store
    let song = music.join("a").join("One.flac");
    std::fs::write(&song, b"not really audio").unwrap();
    let stored = data.join("artwork").join("hashed").join("33").join("40");
    std::fs::create_dir_all(&stored).unwrap();
    std::fs::write(stored.join(format!("{STORE_HASH}.jpg")), [JPEG, b" from the store"].concat()).unwrap();
    db.execute(state, ("al", "al-2", STORE_HASH, "embedded", song.to_string_lossy(), mtime_nanos(&song))).unwrap();
    db.execute(state, ("al", "al-c", "", "", "", 0)).unwrap();
    for (hash, mime) in [(FOLDER_HASH, "image/jpeg"), (STORE_HASH, "image/jpeg")] {
        db.execute("INSERT INTO artwork (hash, mime, width, height, size_bytes) VALUES (?1, ?2, 600, 600, 16)", (hash, mime)).unwrap();
    }
    (w, music, data)
}

/// Puts an entry into Navidrome's cache of resized pictures, as Navidrome writes it: the bytes under the SHA-1 of
/// the key, and a marker beside them once they are whole.
fn cache_resized(data: &Path, key: &str, bytes: &[u8], complete: bool) {
    use sha1::{Digest, Sha1};
    let digest: String = Sha1::digest(key.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let folder = data.join("cache").join("images").join(&digest[0..2]).join(&digest[2..4]);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(&digest), bytes).unwrap();
    if complete {
        std::fs::write(folder.join(format!("{digest}.complete")), b"").unwrap();
    }
}

impl World {
    async fn cover(&self, query: &str, if_none_match: Option<&str>) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut request = Request::get(format!("/rest/getCoverArt?{ALICE}&{query}"));
        if let Some(validator) = if_none_match {
            request = request.header(header::IF_NONE_MATCH, validator);
        }
        self.request(request.body(empty()).unwrap()).await
    }
}

#[tokio::test]
async fn a_cover_navidrome_has_settled_is_served_from_where_it_is() {
    let (w, _music, _data) = world_with_pictures().await;
    // the picture's own file, as it is: Navidrome's headers, no length (it streams), no cookie (no player here)
    let (status, headers, body) = w.cover("id=al-al-b", None).await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, JPEG));
    assert_eq!(headers["content-type"], "image/jpeg");
    assert_eq!(headers["etag"], format!("\"{FOLDER_HASH}\""));
    assert_eq!(headers["last-modified"], "Tue, 24 Nov 2026 22:42:38 GMT");
    assert_eq!(headers["cache-control"], "public, no-cache");
    assert_eq!(headers[library::ANSWERED_HEADER], "rust");
    // within Go's 2048-byte buffer a picture goes out with its length, as Go's server sends it; no cookie
    assert_eq!(headers["content-length"], JPEG.len().to_string().as_str());
    assert!(headers.get("set-cookie").is_none() && headers.get("content-encoding").is_none());
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert!(w.reached().is_empty(), "Navidrome saw nothing, not even a registration");
    // asked for by its hash: the client may keep it for good; by another hash, or an old id's time stamp: it revalidates
    assert_eq!(w.cover(&format!("id=al-al-b_{FOLDER_HASH}"), None).await.1["cache-control"], "public, max-age=31536000, immutable");
    assert_eq!(w.cover(&format!("id=al-al-b_{STORE_HASH}"), None).await.1["cache-control"], "public, no-cache");
    assert_eq!(w.cover("id=al-al-b_66f1a2b3&size=-1", None).await.0, StatusCode::OK);
    // what the client has already: 304, with the validator and no body
    for validator in [format!("\"{FOLDER_HASH}\""), format!("W/\"{FOLDER_HASH}\""), "*".to_string(), format!("\"x\", \"{FOLDER_HASH}\"")] {
        let (status, headers, body) = w.cover("id=al-al-b", Some(&validator)).await;
        assert_eq!((status, body.len()), (StatusCode::NOT_MODIFIED, 0), "{validator}");
        assert_eq!(headers["etag"], format!("\"{FOLDER_HASH}\""));
        assert!(headers.get("content-type").is_none());
    }
    assert_eq!(w.cover("id=al-al-b", Some("\"something else\"")).await.0, StatusCode::OK);
    // a picture from Navidrome's image store
    let (status, headers, body) = w.cover("id=al-al-2&f=xml", None).await;
    assert_eq!((status, body), (StatusCode::OK, [JPEG, b" from the store"].concat()), "a picture whatever format is named");
    assert_eq!(headers["etag"], format!("\"{STORE_HASH}\""));
    assert!(w.reached().is_empty());
    // an admin, who sees every library
    let admin = Request::get(format!("/rest/getCoverArt.view?{ADMIN}&id=al-al-b")).body(empty()).unwrap();
    assert_eq!(w.request(admin).await.0, StatusCode::OK);
    // the user's last access is written, as Navidrome writes it for every request
    let last_access: Option<String> = w.db().query_row("SELECT last_access_at FROM user WHERE user_name = 'alice'", [], |r| r.get(0)).unwrap();
    assert!(last_access.is_some());
}

/// A real 800 × 600 JPEG as album Blue's cover.
fn real_cover(music: &Path, w: &World) {
    let picture = image::RgbImage::from_fn(800, 600, |x, y| image::Rgb([(x % 251) as u8, (y % 241) as u8, 120]));
    let cover = music.join("a").join("cover.jpg");
    picture.save_with_format(&cover, image::ImageFormat::Jpeg).unwrap();
    w.db().execute("UPDATE item_artwork SET ref_mtime = ?1 WHERE item_id = 'al-b'", [mtime_nanos(&cover)]).unwrap();
}

fn dimensions(bytes: &[u8]) -> (u32, u32) {
    image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().unwrap().into_dimensions().unwrap()
}

#[tokio::test]
async fn a_cover_is_resized_here_unless_navidrome_has_made_it() {
    let (w, music, data) = world_with_pictures().await;
    real_cover(&music, &w);
    // not resized yet: resized here, under Navidrome's validator, as Navidrome would answer it
    let (status, headers, body) = w.cover("id=al-al-b&size=300", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[library::ANSWERED_HEADER], "rust");
    assert_eq!(headers["content-type"], "image/jpeg");
    assert_eq!(dimensions(&body), (300, 225), "fitted, the aspect kept");
    assert_eq!(headers["etag"], format!("\"{FOLDER_HASH}.300.false.q75\""));
    assert_eq!(headers["cache-control"], "public, no-cache");
    assert_eq!(headers["last-modified"], "Tue, 24 Nov 2026 22:42:38 GMT");
    assert!(w.reached().is_empty(), "Navidrome saw nothing");
    // square: a PNG with the picture centered
    let (_, headers, body) = w.cover("id=al-al-b&size=300&square=true", None).await;
    assert_eq!((headers["content-type"].to_str().unwrap(), dimensions(&body)), ("image/png", (300, 300)));
    // never enlarged
    let (_, headers, body) = w.cover("id=al-al-b&size=2000", None).await;
    assert_eq!((dimensions(&body), headers["etag"].to_str().unwrap()), ((800, 600), format!("\"{FOLDER_HASH}.2000.false.q75\"").as_str()));
    // what the client has: 304, before anything is resized
    assert_eq!(w.cover("id=al-al-b&size=301", Some(&format!("\"{FOLDER_HASH}.301.false.q75\""))).await.0, StatusCode::NOT_MODIFIED);
    // kept in this server's cache: served even once the source is gone
    let first = w.cover("id=al-al-b&size=300", None).await.2;
    std::fs::remove_file(music.join("a").join("cover.jpg")).unwrap();
    assert_eq!(w.cover("id=al-al-b&size=300", None).await.2, first);
    // Navidrome's own cache comes first: an entry it finished is served as it is
    cache_resized(&data, &format!("h-{FOLDER_HASH}.64.false.q75"), PNG, false);
    w.placeholder("id=al-al-b&size=64").await;
    cache_resized(&data, &format!("h-{FOLDER_HASH}.64.false.q75"), PNG, true);
    let (_, headers, body) = w.cover("id=al-al-b&size=64", None).await;
    assert_eq!((body.as_slice(), headers["content-type"].to_str().unwrap()), (PNG, "image/png"));
    assert_eq!(w.cover(&format!("id=al-al-b_{FOLDER_HASH}&size=64"), None).await.1["cache-control"], "public, max-age=31536000, immutable");
}

#[tokio::test]
async fn pictures_that_cannot_be_read_are_served_as_they_are() {
    let (w, _music, _data) = world_with_pictures().await;
    // the folder's cover is no picture a decoder reads: Navidrome serves the original under the resized validator
    let (status, headers, body) = w.cover("id=al-al-b&size=300", None).await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, JPEG));
    assert_eq!(headers["etag"], format!("\"{FOLDER_HASH}.300.false.q75\""));
}

#[tokio::test]
async fn other_settings_other_cache_entries() {
    // CoverArtQuality and EnableWebPEncoding are part of what a resized picture is cached under; ImageCacheSize 0
    // means Navidrome keeps no cache, so nothing is read from one
    for (options, key, served) in [
        (LibraryOptions { cover_art_quality: 90, ..LibraryOptions::default() }, "q90", true),
        (LibraryOptions { enable_webp_encoding: true, ..LibraryOptions::default() }, "webp75", true),
        (LibraryOptions { image_cache_size: "0".into(), ..LibraryOptions::default() }, "q75", false),
    ] {
        let dir = std::env::temp_dir().join(format!("sonus-library-cache-{}-{}", std::process::id(), WORLDS.fetch_add(1, Ordering::Relaxed)));
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let w = world_with(LibraryOptions { data_folder: data.to_string_lossy().into_owned(), ..options }, true).await;
        w.db().execute("INSERT INTO artwork (hash, mime) VALUES (?1, 'image/jpeg')", [FOLDER_HASH]).unwrap();
        w.db()
            .execute("UPDATE item_artwork SET hash = ?1, source = 'embedded', updated_at = '2026-11-24 23:42:38+01:00' WHERE item_id = 'al-b'", [FOLDER_HASH])
            .unwrap();
        // the original in Navidrome's image store
        let stored = data.join("artwork").join("hashed").join("90").join("46");
        std::fs::create_dir_all(&stored).unwrap();
        std::fs::write(stored.join(format!("{FOLDER_HASH}.jpg")), JPEG).unwrap();
        cache_resized(&data, &format!("h-{FOLDER_HASH}.64.false.q75"), JPEG, true);
        cache_resized(&data, &format!("h-{FOLDER_HASH}.64.false.{key}"), PNG, true);
        let (_, headers, body) = w.cover("id=al-al-b&size=64", None).await;
        match served {
            true => assert_eq!((body.as_slice(), headers["etag"].to_str().unwrap()), (PNG, format!("\"{FOLDER_HASH}.64.false.{key}\"").as_str())),
            false => assert_eq!(body, JPEG, "nothing read from Navidrome's cache: resized here (the stand-in, as it is)"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

impl World {
    /// A cover that is answered here with the placeholder.
    async fn placeholder(&self, query: &str) {
        let (status, headers, body) = self.cover(query, None).await;
        assert_eq!((status, &body[8..12]), (StatusCode::OK, &b"WEBP"[..]), "{query}");
        assert_eq!((headers["cache-control"].to_str().unwrap(), headers[library::ANSWERED_HEADER].to_str().unwrap()), ("no-store", "rust"), "{query}");
        assert!(headers.get("etag").is_none(), "{query}");
    }

    /// The priority the item is queued with, once what was asked for has been written; 0: it is not queued.
    async fn wanted(&self, kind: &str, id: &str) -> i64 {
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        let sql = "SELECT coalesce(max(priority), 0) FROM artwork_queue WHERE item_kind = ?1 AND item_id = ?2 AND image_type = 'primary' AND attempts = 0";
        self.db().query_row(sql, [kind, id], |r| r.get(0)).unwrap()
    }
}

/// A FLAC without sound: STREAMINFO, then a front cover.
fn flac_with_picture(picture: &[u8]) -> Vec<u8> {
    let info = [&[0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0, 0x0a, 0xc4, 0x42, 0xf0][..], &[0; 20]].concat();
    let mut block = [3u32.to_be_bytes(), 10u32.to_be_bytes()].concat();
    block.extend_from_slice(b"image/jpeg");
    for number in [0, 1, 1, 24, 0, picture.len() as u32] {
        block.extend_from_slice(&number.to_be_bytes());
    }
    block.extend_from_slice(picture);
    [&b"fLaC\0\0\0\x22"[..], &info, &[0x86], &(block.len() as u32).to_be_bytes()[1..], &block].concat()
}

#[tokio::test]
async fn a_cover_nothing_is_noted_of_is_looked_for_now_and_queued() {
    let (w, music, _data) = world_with_pictures().await;
    add_folders(&w, r#"["cover.jpg"]"#);
    w.db().execute("DELETE FROM item_artwork", []).unwrap();
    // an album's: the file in its folder, under its own hash
    let hash = sonus_server::artwork::hash(JPEG);
    let (status, headers, body) = w.cover("id=al-al-b", None).await;
    assert_eq!((status, body.as_slice(), headers[library::ANSWERED_HEADER].to_str().unwrap()), (StatusCode::OK, JPEG, "rust"));
    assert_eq!((headers["etag"].to_str().unwrap(), headers["cache-control"].to_str().unwrap()), (format!("\"{hash}\"").as_str(), "public, no-cache"));
    assert!(headers.contains_key("last-modified"), "the file's time");
    assert_eq!(w.wanted("al", "al-b").await, 100);
    assert_eq!(w.cover(&format!("id=al-al-b_{hash}"), None).await.1["cache-control"], "public, max-age=31536000, immutable");
    assert_eq!(w.cover("id=al-al-b", Some(&format!("\"{hash}\""))).await.0, StatusCode::NOT_MODIFIED);
    assert_eq!(w.cover("id=al-al-b&size=300", None).await.1["etag"], format!("\"{hash}.300.false.q75\""));
    // nothing in the files: the placeholder, and it is queued all the same
    w.placeholder("id=al-al-10").await;
    assert_eq!(w.wanted("al", "al-10").await, 100);
    // a song's own picture, out of its file, also by the song's own id without the kind
    let own = [JPEG, b" of the song"].concat();
    std::fs::write(music.join("a").join("One.flac"), flac_with_picture(&own)).unwrap();
    w.db().execute("UPDATE media_file SET has_cover_art = (id = 's-1')", []).unwrap();
    assert_eq!(w.cover("id=mf-s-1", None).await.2, own);
    assert_eq!(w.cover("id=s-1", None).await.2, own);
    assert_eq!(w.wanted("mf", "s-1").await, 100);
    // a file without one after all: its disc's
    std::fs::write(music.join("a").join("One.flac"), b"not really audio").unwrap();
    assert_eq!(w.cover("id=mf-s-1", None).await.2, JPEG);
    // a song that has none
    assert_eq!(w.cover("id=s-2", None).await.2, JPEG);
    assert_eq!(w.wanted("mf", "s-2").await, 0);
    // what is not there, or not for this user, is not queued
    for id in ["al-nope", "nope", "mf-nope", "ar-nope", "pl-nope", "%ff"] {
        assert_eq!(String::from_utf8(w.cover(&format!("id={id}"), None).await.2).unwrap(), failed(70, "Artwork not found"), "{id}");
    }
    let bob = w.request(Request::get(format!("/rest/getCoverArt?{BOB}&id=al-al-b")).body(empty()).unwrap()).await;
    assert_eq!(String::from_utf8(bob.2).unwrap(), failed(70, "Artwork not found"));
    for (kind, id) in [("al", "nope"), ("mf", "nope")] {
        assert_eq!(w.wanted(kind, id).await, 0, "{id}");
    }
    w.placeholder("id=al-").await;
    // the library's folder is away, or the empty place of a disk that is not mounted: nothing is known, and nothing is queued
    w.db().execute("UPDATE library SET path = path || '-away'", []).unwrap();
    w.placeholder("id=al-al-2").await;
    std::fs::create_dir(music.with_file_name("music-away")).unwrap();
    w.placeholder("id=al-al-2").await;
    assert_eq!(w.wanted("al", "al-2").await, 0);
    assert!(w.reached().is_empty(), "Navidrome saw nothing");
}

#[tokio::test]
async fn covers_take_turns_at_reading_pictures_only() {
    let (w, music, _data) = world_with_pictures().await;
    real_cover(&music, &w);
    let (_, _, made) = w.cover("id=al-al-b&size=300", None).await;
    // every turn is taken: what needs no picture read is answered all the same
    let all = w.turns.available_permits() as u32;
    let taken = w.turns.clone().acquire_many_owned(all).await.unwrap();
    assert_eq!(w.cover("id=al-al-b&size=300", None).await.2, made, "made before");
    w.placeholder("id=al-al-c").await;
    assert_eq!(String::from_utf8(w.cover("id=al-nope", None).await.2).unwrap(), failed(70, "Artwork not found"));
    // a picture that has to be read waits, a minute at most (the clock runs ahead while nothing else happens)
    let request = Request::get(format!("/rest/getCoverArt?{ALICE}&id=al-al-b&size=301")).body(empty()).unwrap();
    let mut client = connect(w.gateway).await;
    let (response, ()) = tokio::join!(client.send_request(request), async {
        // once the request has arrived
        tokio::time::sleep(Duration::from_millis(200)).await;
        tokio::time::pause();
    });
    let response = response.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    assert_eq!((status, headers["cache-control"].to_str().unwrap()), (StatusCode::SERVICE_UNAVAILABLE, "no-store"), "not the placeholder");
    assert!(headers.contains_key("retry-after"));
    tokio::time::resume();
    // and is answered as soon as one is free, which it then gives back
    let waiting = w.cover("id=al-al-b&size=301", None);
    let (answer, ()) = tokio::join!(waiting, async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(taken);
    });
    assert_eq!((answer.0, dimensions(&answer.2)), (StatusCode::OK, (301, 225)));
    assert_eq!(w.turns.available_permits() as u32, all);
    assert!(w.reached().is_empty(), "Navidrome saw nothing");
}

#[tokio::test]
async fn a_noted_cover_that_cannot_be_shown_is_queued() {
    let (w, music, data) = world_with_pictures().await;
    let cover = music.join("a").join("cover.jpg");
    let state = |sql: &str, value: &dyn rusqlite::ToSql| {
        w.db().execute("DELETE FROM artwork_queue", []).unwrap();
        w.db().execute(&format!("UPDATE item_artwork SET {sql}"), [value]).unwrap();
    };
    // its hash is in no row
    state("hash = ?1 WHERE item_id = 'al-b'", &"ffffffffffffffff");
    w.placeholder("id=al-al-b").await;
    assert_eq!(w.wanted("al", "al-b").await, 50);
    // the file changed since
    state("hash = ?1, ref_mtime = ref_mtime + 1 WHERE item_id = 'al-b'", &FOLDER_HASH);
    w.placeholder("id=al-al-b").await;
    assert_eq!(w.wanted("al", "al-b").await, 50);
    state("ref_mtime = ?1 WHERE item_id = 'al-b'", &mtime_nanos(&cover));
    assert_eq!(w.cover("id=al-al-b", None).await.2, JPEG);
    assert_eq!(w.wanted("al", "al-b").await, 0);
    // a source that is no picture's file
    state("source_path = ?1 WHERE item_id = 'al-b'", &music.join("a").join("One.flac").to_string_lossy());
    w.placeholder("id=al-al-b").await;
    assert_eq!(w.wanted("al", "al-b").await, 50);
    // every kind of file the scanner lists as an image is one
    let jfif = music.join("a").join("cover.jfif");
    std::fs::write(&jfif, JPEG).unwrap();
    state("ref_mtime = ?1 WHERE item_id = 'al-b'", &mtime_nanos(&jfif));
    state("source_path = ?1 WHERE item_id = 'al-b'", &jfif.to_string_lossy());
    assert_eq!(w.cover("id=al-al-b", None).await.2, JPEG);
    // bytes that are no picture go out as bytes; the store's file is gone
    let stored = data.join("artwork").join("hashed").join("33").join("40").join(format!("{STORE_HASH}.jpg"));
    std::fs::write(&stored, b"<html>").unwrap();
    assert_eq!(w.cover("id=al-al-2", None).await.1["content-type"], "application/octet-stream");
    std::fs::remove_file(stored).unwrap();
    w.placeholder("id=al-al-2").await;
    assert_eq!(w.wanted("al", "al-2").await, 50);
    // an item that is gone is not looked for
    w.db().execute("INSERT INTO item_artwork (item_kind, item_id, hash, source) VALUES ('al', 'al-gone', ?1, 'embedded')", [STORE_HASH]).unwrap();
    w.placeholder("id=al-al-gone").await;
    assert_eq!(w.wanted("al", "al-gone").await, 0);
    assert!(w.reached().is_empty(), "Navidrome saw nothing");
}

#[tokio::test]
async fn covers_that_stay_navidromes() {
    let (w, music, _data) = world_with_pictures().await;
    w.navidromes(&format!("/rest/getCoverArt?{ALICE}&id=ra-1")).await;
    // new sizes in WebP
    let webp = world_with(LibraryOptions { enable_webp_encoding: true, ..LibraryOptions::default() }, true).await;
    webp.db().execute("UPDATE library SET path = ?1", [music.to_string_lossy()]).unwrap();
    add_folders(&webp, r#"["cover.jpg"]"#);
    webp.db().execute("DELETE FROM item_artwork", []).unwrap();
    webp.navidromes(&format!("/rest/getCoverArt?{ALICE}&id=al-al-b&size=64")).await;
    assert_eq!(webp.wanted("al", "al-b").await, 0, "Navidrome queues it itself");
    // EnableMediaFileCoverArt off: a song's own cover is not served as such, but its disc's or album's
    let off = world_with(LibraryOptions { enable_media_file_cover_art: false, ..LibraryOptions::default() }, true).await;
    off.db().execute("UPDATE library SET path = ?1", [music.to_string_lossy()]).unwrap();
    add_folders(&off, r#"["cover.jpg"]"#);
    off.db().execute("UPDATE media_file SET has_cover_art = 1", []).unwrap();
    for id in ["mf-s-1", "s-1"] {
        assert_eq!(off.cover(&format!("id={id}"), None).await.2, JPEG);
    }
}

#[tokio::test]
async fn lyrics_from_the_songs_row() {
    let (w, music, _data) = world_with_pictures().await;
    let stored = r#"[{"lang":"eng","line":[{"start":500,"value":"One <one>"},{"start":1500,"value":"Two"}],"offset":-250,"synced":true},{"kind":"translation","lang":"deu","line":[{"value":"Eins"}],"synced":false}]"#;
    w.db().execute("UPDATE media_file SET lyrics = ?1 WHERE id = 's-1'", [stored]).unwrap();
    let (headers, body) = w.get(&format!("/rest/getLyricsBySongId?{ALICE}&id=s-1")).await;
    // Navidrome's bytes: the main lyrics only, the song's artist and title where the lyrics name none
    let u = "\\u";
    let expected = format!(
        r#""lyricsList":{{"structuredLyrics":[{{"displayArtist":"Abe","displayTitle":"One","lang":"eng","line":[{{"start":500,"value":"One {u}003cone{u}003e"}},{{"start":1500,"value":"Two"}}],"offset":-250,"synced":true}}]}}"#
    );
    assert_eq!(body, format!("{OK},{expected}}}}}"));
    assert_eq!(headers[library::ANSWERED_HEADER], "rust");
    assert!(headers["set-cookie"].to_str().unwrap().starts_with("nd-player-"), "a player is registered, as for any method but covers");
    // unsynced lines have no time; a song without lyrics has an empty list
    w.db().execute(r#"UPDATE media_file SET lyrics = '[{"displayArtist":"X","displayTitle":"Y","lang":"xxx","line":[{"value":"la"}],"synced":false}]' WHERE id = 's-2'"#, []).unwrap();
    assert_eq!(
        w.here(&format!("/rest/getLyricsBySongId.view?{ALICE}&id=s-2")).await.1["lyricsList"]["structuredLyrics"],
        serde_json::json!([{"displayArtist": "X", "displayTitle": "Y", "lang": "xxx", "line": [{"value": "la"}], "synced": false}])
    );
    assert_eq!(w.get(&format!("/rest/getLyricsBySongId?{ALICE}&id=s-3")).await.1, format!("{OK},\"lyricsList\":{{}}}}}}"));
    // errors, in Navidrome's words
    assert_eq!(w.get(&format!("/rest/getLyricsBySongId?{ALICE}")).await.1, failed(10, "missing parameter: 'id'"));
    assert_eq!(w.get(&format!("/rest/getLyricsBySongId?{ALICE}&id=nope")).await.1, failed(70, "data not found"));
    assert_eq!(w.get(&format!("/rest/getLyricsBySongId?{BOB}&id=s-1")).await.1, failed(70, "data not found"), "not a song bob may see");
    // a lyrics file beside the song comes first in LyricsPriority
    std::fs::write(music.join("a").join("One.lrc"), "[00:01.00]From the file").unwrap();
    assert_eq!(
        w.here(&format!("/rest/getLyricsBySongId?{ALICE}&id=s-1")).await.1["lyricsList"]["structuredLyrics"],
        serde_json::json!([{"displayArtist": "Abe", "displayTitle": "One", "lang": "xxx", "line": [{"start": 1000, "value": "From the file"}], "synced": true}])
    );
    std::fs::write(music.join("a").join("Three.txt"), "words\nand more").unwrap();
    assert_eq!(
        w.here(&format!("/rest/getLyricsBySongId?{ALICE}&id=s-3")).await.1["lyricsList"]["structuredLyrics"][0]["line"],
        serde_json::json!([{"value": "words"}, {"value": "and more"}])
    );
    // one in a format only Navidrome reads
    std::fs::write(music.join("a").join("Three.ttml"), "<tt/>").unwrap();
    w.navidromes(&format!("/rest/getLyricsBySongId?{ALICE}&id=s-3")).await;
    std::fs::remove_file(music.join("a").join("Three.ttml")).unwrap();
    // enhanced lyrics (other kinds, word timings)
    w.navidromes(&format!("/rest/getLyricsBySongId?{ALICE}&id=s-2&enhanced=true")).await;
    w.here(&format!("/rest/getLyricsBySongId?{ALICE}&id=s-2&enhanced=false")).await;
    // the older method finds the song by its artist and title, and answers one text
    let by_name = |artist: &str, title: &str| format!("/rest/getLyrics?{ALICE}&artist={artist}&title={title}");
    assert_eq!(w.get(&by_name("Abe", "One")).await.1, format!("{OK},\"lyrics\":{{\"artist\":\"Abe\",\"title\":\"One\",\"value\":\"From the file\\n\"}}}}}}"));
    assert_eq!(w.here(&by_name("Abe", "Two")).await.1["lyrics"]["value"], "la\n");
    for (artist, title) in [("Zed", "One"), ("Abe", "one"), ("", "One"), ("Abe", ""), ("Abe", "Nothing")] {
        assert_eq!(w.get(&by_name(artist, title)).await.1, format!("{OK},\"lyrics\":{{\"value\":\"\"}}}}}}"), "{artist}, {title}");
    }
    assert_eq!(w.here(&format!("/rest/getLyrics?{BOB}&artist=Abe&title=One")).await.1["lyrics"]["value"], "", "not a song bob may see");
    // a row Go's decoder refuses is passed over, as Navidrome passes over it
    w.db().execute("UPDATE media_file SET lyrics = '{' WHERE id = 's-2'", []).unwrap();
    assert_eq!(w.get(&format!("/rest/getLyricsBySongId?{ALICE}&id=s-2")).await.1, format!("{OK},\"lyricsList\":{{}}}}}}"));
    // with "embedded" first, the row wins over the file
    let embedded_first = world_with(LibraryOptions { lyrics_priority: "embedded,.lrc".into(), ..LibraryOptions::default() }, true).await;
    embedded_first.db().execute("UPDATE library SET path = ?1", [music.to_string_lossy()]).unwrap();
    embedded_first.db().execute("UPDATE media_file SET lyrics = ?1 WHERE id = 's-1'", [stored]).unwrap();
    assert_eq!(embedded_first.here(&format!("/rest/getLyricsBySongId?{ALICE}&id=s-1")).await.1["lyricsList"]["structuredLyrics"][0]["lang"], "eng");
    // the scan's status is Navidrome's: its state is in Navidrome's memory
    w.navidromes(&format!("/rest/getScanStatus?{ALICE}")).await;
}

// ---------------------------------------------------------------- phase 4: writes (src/library/writes.rs)

/// Whether a stored time has the shape go-sqlite3 gives a Go `time.Time`.
fn go_time(text: &str) -> bool {
    let re = regex::Regex::new(r"^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d(\.\d{1,9})?[+-]\d\d:\d\d$").unwrap();
    re.is_match(text)
}

/// A user's annotation of an item: (starred, starred_at, rating, rated_at), None without a row.
fn annotation(conn: &Connection, user: &str, item: &str, kind: &str) -> Option<(i64, Option<String>, i64, Option<String>)> {
    conn.query_row(
        "SELECT starred, starred_at, rating, rated_at FROM annotation a JOIN user u ON u.id = a.user_id WHERE u.user_name = ?1 AND item_id = ?2 AND item_type = ?3",
        (user, item, kind),
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
    .ok()
}

#[tokio::test]
async fn a_star_is_written_as_navidrome_writes_it() {
    let w = world().await;
    // a new row for a song never annotated; the row there is for one that was
    let (_, ok) = w.here(&format!("/rest/star?{ALICE}&id=s-2&id=not-an-id&albumId=al-c")).await;
    assert_eq!(ok["status"], "ok");
    let (starred, at, rating, rated) = annotation(&w.db(), "alice", "s-2", "media_file").expect("a row for s-2");
    assert_eq!((starred, rating, rated), (1, 0, None));
    assert!(go_time(at.as_deref().unwrap()), "{at:?}");
    assert_eq!(annotation(&w.db(), "alice", "al-c", "album").map(|a| a.0), Some(1));
    assert_eq!(
        w.db().query_row("SELECT count(*) FROM annotation WHERE item_id = 'not-an-id'", [], |r| r.get::<_, i64>(0)).unwrap(),
        0,
        "an unknown id is skipped"
    );
    // unstar keeps the row, and sets starred_at again
    let (_, _) = w.here(&format!("/rest/unstar.view?{ALICE}&id=s-1")).await;
    let (starred, at, rating, _) = annotation(&w.db(), "alice", "s-1", "media_file").unwrap();
    assert_eq!((starred, rating), (0, 4), "the rating stays");
    assert!(at.as_deref().is_some_and(|t| go_time(t) && t != "2026-11-24 23:42:33.88+01:00"), "starred_at set again: {at:?}");
    // a form post, every kind of id
    let form = Request::post("/rest/star")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(full(format!("{ALICE}&id=s-3&albumId=al-b&artistId=ar-Abe")))
        .unwrap();
    let (_, headers, _) = w.request(form).await;
    assert_eq!(headers[library::ANSWERED_HEADER], "rust");
    assert_eq!(annotation(&w.db(), "alice", "s-3", "media_file").map(|a| a.0), Some(1));
    // bob is granted no library: he sees no song, so his star is skipped (and answered ok, as Navidrome answers)
    let (_, ok) = w.here(&format!("/rest/star?{BOB}&id=s-2")).await;
    assert_eq!(ok["status"], "ok");
    assert_eq!(annotation(&w.db(), "bob", "s-2", "media_file"), None);
    // without any id: error 10 in Navidrome's words
    assert_eq!(w.get(&format!("/rest/star?{ALICE}")).await.1, failed(10, "Required id parameter is missing"));
    assert_eq!(w.get(&format!("/rest/unstar?{ALICE}&albumId=")).await.1, format!("{OK}}}}}"), "an empty id is an id, unknown: skipped");
}

#[tokio::test]
async fn what_was_marked_since_is_told_as_it_is_now() {
    let w = world_with_lists().await;
    w.db()
        .execute_batch(
            "CREATE TABLE media_file_artists (media_file_id varchar not null, artist_id varchar not null, role varchar default '' not null, sub_role varchar default '' not null);
             INSERT INTO media_file_artists (media_file_id, artist_id, role) VALUES ('s-3', 'ar-Zed', 'artist');
             INSERT INTO annotation (user_id, item_type, item_id, play_count, play_date) VALUES ('id-alice', 'artist', 'ar-Zed', 1, '2026-01-04 22:15:00+01:00');",
        )
        .unwrap();
    let ids = |marks: &Value, kind: &str| -> Vec<String> { marks[kind].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_string()).collect() };
    let marks = async |who: &str, since: &str| w.here(&format!("/rest/getSonusMarks?{who}{since}")).await.1["sonusMarks"].clone();
    // everything the user ever marked: s-1 was, a month ago
    let all = marks(ALICE, "").await;
    assert!(ids(&all, "song").contains(&"s-1".to_string()), "{all}");
    let next = all["next"].as_str().unwrap().to_string();
    let now: i64 = next.split('.').next().unwrap().parse().unwrap();
    assert!((now - chrono::Utc::now().timestamp_millis()).abs() < 60_000);
    // since now: nothing; then what changes, whichever kind, each as it is
    let none = marks(ALICE, &format!("&since={next}")).await;
    assert_eq!((ids(&none, "song").len(), ids(&none, "album").len(), ids(&none, "artist").len()), (0, 0, 0), "{none}");
    w.here(&format!("/rest/star?{ALICE}&id=s-2&albumId=al-c&artistId=ar-Abe")).await;
    w.here(&format!("/rest/setRating?{ALICE}&id=s-2&rating=3")).await;
    w.here(&format!("/rest/unstar?{ALICE}&id=s-1")).await;
    w.here(&format!("/rest/scrobble?{ALICE}&id=s-3&time={}", now - 5 * 86_400_000)).await;
    // a song that plays now, or an id nobody knows, is no change
    w.here(&format!("/rest/scrobble?{ALICE}&id=s-1&submission=False")).await;
    w.here(&format!("/rest/star?{ALICE}&id=not-an-id")).await;
    assert_eq!(w.marked.lock().unwrap().as_slice(), ["id-alice"; 4], "told of each change, once");
    let some = marks(ALICE, &format!("&since={next}")).await;
    assert_eq!(ids(&some, "song"), ["s-1", "s-2", "s-3"], "a play that began days ago, too");
    let song = |id: &str| some["song"].as_array().unwrap().iter().find(|m| m["id"] == id).unwrap().clone();
    assert!(song("s-1").get("starred").is_none(), "no longer liked: {}", song("s-1"));
    assert_eq!((&song("s-2")["userRating"], song("s-2")["starred"].is_string(), song("s-2").get("playCount")), (&json!(3), true, None));
    assert!(song("s-3")["playCount"].as_i64().unwrap() >= 1 && song("s-3")["played"].is_string(), "{}", song("s-3"));
    assert_eq!((ids(&some, "album").contains(&"al-c".to_string()), ids(&some, "artist")), (true, vec!["ar-Abe".to_string(), "ar-Zed".to_string()]), "{some}");
    // asked with a time alone, a play is found by the time it began
    assert_eq!(ids(&marks(ALICE, &format!("&since={now}")).await, "song"), ["s-1", "s-2"]);
    // in the words of the other methods
    for id in ["s-2", "s-3"] {
        let (_, known) = w.here(&format!("/rest/getSong?{ALICE}&id={id}")).await;
        for field in ["starred", "played", "playCount", "userRating"] {
            assert_eq!(song(id).get(field), known["song"].get(field), "{id}: {field}");
        }
    }
    // nobody else's, and nothing of a library that is not the user's
    assert!(ids(&marks(ADMIN, &format!("&since={next}")).await, "song").is_empty());
    w.db().execute("INSERT INTO annotation (user_id, item_type, item_id, starred, starred_at) SELECT id, 'media_file', 's-2', 1, '2026-12-23 10:00:00+01:00' FROM user WHERE user_name = 'bob'", []).unwrap();
    assert_eq!(marks(BOB, "").await["song"], json!([]));
}

#[tokio::test]
async fn a_rating_and_its_average_are_written_as_navidrome_writes_them() {
    let w = world().await;
    w.here(&format!("/rest/setRating?{ALICE}&id=s-2&rating=3")).await;
    w.here(&format!("/rest/setRating?{ADMIN}&id=s-2&rating=4")).await;
    let (_, _, rating, rated) = annotation(&w.db(), "alice", "s-2", "media_file").unwrap();
    assert_eq!(rating, 3);
    assert!(go_time(rated.as_deref().unwrap()));
    let average = |id: &str| w.db().query_row("SELECT average_rating FROM media_file WHERE id = ?1", [id], |r| r.get::<_, f64>(0)).unwrap();
    assert_eq!(average("s-2"), 3.5);
    // a rating of 0 is no rating in the average
    w.here(&format!("/rest/setRating?{ADMIN}&id=s-2&rating=0")).await;
    assert_eq!(average("s-2"), 3.0);
    // an album's average is the album's
    w.here(&format!("/rest/setRating?{ALICE}&id=al-c&rating=1")).await;
    assert_eq!(w.db().query_row("SELECT average_rating FROM album WHERE id = 'al-c'", [], |r| r.get::<_, f64>(0)).unwrap(), 1.0);
    // Navidrome's errors, in its words
    assert_eq!(w.get(&format!("/rest/setRating?{ALICE}&rating=3")).await.1, failed(10, "missing parameter: 'id'"));
    assert_eq!(w.get(&format!("/rest/setRating?{ALICE}&id=s-2")).await.1, failed(10, "missing parameter: 'rating'"));
    assert_eq!(w.get(&format!("/rest/setRating?{ALICE}&id=s-2&rating=x")).await.1, failed(0, "invalid parameter 'rating': expected integer, got 'x'"));
    assert_eq!(w.get(&format!("/rest/setRating?{BOB}&id=s-2&rating=3")).await.1, failed(70, "data not found"), "a song bob does not see");
}

#[tokio::test]
async fn the_play_queue_is_stored_as_navidrome_stores_it() {
    let w = world().await;
    let queue = |w: &World| {
        w.db()
            .query_row(
                "SELECT q.id, q.current, q.position, q.changed_by, q.items, q.created_at, q.updated_at FROM playqueue q JOIN user u ON u.id = q.user_id WHERE u.user_name = 'alice'",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?)),
            )
            .ok()
    };
    w.here(&format!("/rest/savePlayQueue?{ALICE}&id=s-1&id=s-2&id=s-3&current=s-2&position=2500")).await;
    let (id, current, position, by, items, created, updated) = queue(&w).expect("a queue");
    assert_eq!((current, position, by.as_str(), items.as_str()), (1, 2500, "test", "s-1,s-2,s-3"));
    assert!(go_time(&created) && created == updated, "{created} {updated}");
    // saved again: the same id; Navidrome's model then has no creation time, and writes Go's zero time
    w.here(&format!("/rest/savePlayQueue?{ALICE}&id=s-3&id=nope&current=s-9&position=soon")).await;
    let (again, current, position, _, items, created, updated) = queue(&w).unwrap();
    assert_eq!((again.as_str(), current, position, items.as_str()), (id.as_str(), 0, 0, "s-3,nope"));
    assert_eq!(created, "0001-01-01 00:00:00+00:00");
    assert!(go_time(&updated));
    // nothing: no queue
    w.here(&format!("/rest/savePlayQueue?{ALICE}")).await;
    assert_eq!(queue(&w), None);
    // and the next one is new
    w.here(&format!("/rest/savePlayQueue?{ALICE}&id=s-1")).await;
    assert_ne!(queue(&w).unwrap().0, id);
}

/// A playlist's tracks in order: (position, song).
fn tracks(conn: &Connection, playlist: &str) -> Vec<(i64, String)> {
    let mut statement = conn.prepare("SELECT id, media_file_id FROM playlist_tracks WHERE playlist_id = ?1 ORDER BY id").unwrap();
    statement.query_map([playlist], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
}

/// A playlist's counters: (song_count, duration, size).
fn counters(conn: &Connection, playlist: &str) -> (i64, f64, i64) {
    conn.query_row("SELECT song_count, duration, size FROM playlist WHERE id = ?1", [playlist], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap()
}

fn queued(conn: &Connection, playlist: &str) -> bool {
    conn.query_row("SELECT count(*) FROM artwork_queue WHERE item_kind = 'pl' AND item_id = ?1 AND priority = 50 AND image_type = 'primary'", [playlist], |r| {
        r.get::<_, i64>(0)
    })
    .unwrap()
        == 1
}

#[tokio::test]
async fn a_playlist_is_made_and_replaced_as_navidrome_does_it() {
    let w = world_with_lists().await;
    // new, with songs: answered with the playlist, as getPlaylist answers
    let (_, made) = w.here(&format!("/rest/createPlaylist?{ALICE}&name=Mine&songId=s-3&songId=s-1&songId=s-3&songId=not-a-song")).await;
    let id = made["playlist"]["id"].as_str().unwrap().to_string();
    assert_eq!(made["playlist"]["name"], "Mine");
    assert_eq!(names(&made["playlist"]["entry"]), ["Three", "One", "Three"], "the unknown id is kept, unseen (alice sees every library)");
    assert_eq!(tracks(&w.db(), &id), [(1, "s-3".into()), (2, "s-1".into()), (3, "s-3".into()), (4, "not-a-song".into())]);
    // the counters count the songs that are there, as float32s
    assert_eq!(counters(&w.db(), &id), (3, f64::from((61.9f64 * 3.0) as f32), 3000));
    assert!(queued(&w.db(), &id), "its cover is queued for Navidrome's artwork worker");
    let (created, updated, owner): (String, String, String) =
        w.db().query_row("SELECT created_at, updated_at, owner_id FROM playlist WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    assert!(go_time(&created) && go_time(&updated));
    assert_eq!(owner, "id-alice");
    // its songs replaced (playlistId); without songs the old ones stay
    w.here(&format!("/rest/createPlaylist?{ALICE}&playlistId={id}&songId=s-2")).await;
    assert_eq!(tracks(&w.db(), &id), [(1, "s-2".into())]);
    w.here(&format!("/rest/createPlaylist?{ALICE}&playlistId={id}")).await;
    assert_eq!(tracks(&w.db(), &id), [(1, "s-2".into())]);
    // Navidrome's errors, in its words
    assert_eq!(w.get(&format!("/rest/createPlaylist?{ALICE}&songId=s-1")).await.1, failed(0, "Internal Server Error: required parameter name is missing"));
    assert_eq!(
        w.get(&format!("/rest/createPlaylist?{ALICE}&playlistId=pl-shared&songId=s-1")).await.1,
        failed(50, "User is not authorized for the given operation")
    );
    assert_eq!(
        w.get(&format!("/rest/createPlaylist?{ALICE}&playlistId=pl-secret&songId=s-1")).await.1,
        failed(70, "data not found"),
        "a private one alice does not see"
    );
    // the admin may change anyone's; a smart playlist's songs are nobody's to change
    w.here(&format!("/rest/createPlaylist?{ADMIN}&playlistId={id}&songId=s-1")).await;
    assert_eq!(tracks(&w.db(), &id), [(1, "s-1".into())]);
    assert_eq!(
        w.get(&format!("/rest/createPlaylist?{ADMIN}&playlistId=pl-smart&songId=s-1")).await.1,
        failed(50, "User is not authorized for the given operation")
    );
}

#[tokio::test]
async fn a_playlist_is_changed_and_deleted_as_navidrome_does_it() {
    let w = world_with_lists().await;
    // pl-own: s-2, s-gone, s-1. The file of s-2 is missing for a day (s-gone is no song at all): the first one shown is s-1
    let missing = |now: bool| w.db().execute("UPDATE media_file SET missing = ?1 WHERE id = 's-2'", [now]).unwrap();
    missing(true);
    w.here(&format!("/rest/updatePlaylist?{ALICE}&playlistId=pl-own&songIndexToRemove=0")).await;
    assert_eq!(tracks(&w.db(), "pl-own"), [(1, "s-2".into()), (2, "s-gone".into())], "a place counts what is shown (Navidrome: s-2 goes)");
    // other songs, or a new order: what the client could not see stays where it was (Navidrome drops it)
    let set = |songs: &str| format!("/rest/createPlaylist?{ALICE}&playlistId=pl-own&songId={}", songs.replace(',', "&songId="));
    w.here(&set("s-1,s-3,s-1")).await;
    assert_eq!(tracks(&w.db(), "pl-own"), [(1, "s-2".into()), (2, "s-1".into()), (3, "s-3".into()), (4, "s-1".into())]);
    // named all the same: once, where the client has it
    w.here(&set("s-1,s-2")).await;
    assert_eq!(tracks(&w.db(), "pl-own"), [(1, "s-1".into()), (2, "s-2".into())]);
    w.here(&set("s-3")).await;
    assert_eq!(tracks(&w.db(), "pl-own"), [(1, "s-3".into()), (2, "s-2".into())]);
    missing(false);
    // the same for a song of a library that alice does not see (she sees one of two)
    w.here(&set("s-3,s-2,s-1")).await;
    w.db().execute_batch("INSERT INTO library (id, name, path) VALUES (2, 'Others', '/others'); DELETE FROM user_library WHERE library_id = 2; UPDATE media_file SET library_id = 2 WHERE id = 's-3';").unwrap();
    w.here(&format!("/rest/updatePlaylist?{ALICE}&playlistId=pl-own&songIndexToRemove=0")).await;
    assert_eq!(tracks(&w.db(), "pl-own"), [(1, "s-3".into()), (2, "s-1".into())]);
    w.here(&set("s-2,s-1,s-3")).await;
    assert_eq!(tracks(&w.db(), "pl-own"), [(1, "s-3".into()), (2, "s-2".into()), (3, "s-1".into())]);
    w.db().execute_batch("UPDATE media_file SET library_id = 1 WHERE id = 's-3'; DELETE FROM library WHERE id = 2;").unwrap();
    w.here(&set("s-2,s-gone,s-1")).await;
    // Remove the first (0-based), out of range ones and not numbers left alone, then add
    w.here(&format!(
        "/rest/updatePlaylist?{ALICE}&playlistId=pl-own&songIndexToRemove=0&songIndexToRemove=9&songIndexToRemove=-1&songIndexToRemove=x&songIdToAdd=s-3"
    ))
    .await;
    assert_eq!(tracks(&w.db(), "pl-own"), [(1, "s-gone".into()), (2, "s-1".into()), (3, "s-3".into())], "renumbered, then appended");
    assert_eq!(counters(&w.db(), "pl-own").0, 2, "a song that is gone is not counted");
    assert!(queued(&w.db(), "pl-own"));
    // the name, the comment (empty: set), public as Navidrome reads a bool
    w.here(&format!("/rest/updatePlaylist?{ALICE}&playlistId=pl-own&name=Renamed&comment=&public=ON")).await;
    let (name, comment, public): (String, String, bool) =
        w.db().query_row("SELECT name, comment, public FROM playlist WHERE id = 'pl-own'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    assert_eq!((name.as_str(), comment.as_str(), public), ("Renamed", "", true));
    w.here(&format!("/rest/updatePlaylist?{ALICE}&playlistId=pl-own&name=&public=yes")).await;
    let (name, public): (String, bool) = w.db().query_row("SELECT name, public FROM playlist WHERE id = 'pl-own'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((name.as_str(), public), ("Renamed", false), "an empty name is no name; yes is not true");
    // bob sees no library: the songs he adds to his own playlist are left out
    w.db().execute("INSERT INTO playlist (id, name, owner_id, created_at, updated_at) VALUES ('pl-bob', 'Bob''s', (SELECT id FROM user WHERE user_name = 'bob'), '', '')", []).unwrap();
    w.here(&format!("/rest/updatePlaylist?{BOB}&playlistId=pl-bob&songIdToAdd=s-1")).await;
    assert_eq!(tracks(&w.db(), "pl-bob"), []);
    // errors
    assert_eq!(w.get(&format!("/rest/updatePlaylist?{ALICE}&name=x")).await.1, failed(10, "missing parameter: 'playlistId'"));
    assert_eq!(
        w.get(&format!("/rest/updatePlaylist?{ALICE}&playlistId=pl-shared&name=x")).await.1,
        failed(50, "User is not authorized for the given operation")
    );
    assert_eq!(w.get(&format!("/rest/updatePlaylist?{ALICE}&playlistId=nope&name=x")).await.1, failed(70, "data not found"));
    // a smart playlist: its name, not its songs; its counters and rules stay as they are
    let smart = || -> (String, i64, String) {
        w.db().query_row("SELECT name, song_count, rules FROM playlist WHERE id = 'pl-smart'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap()
    };
    let (_, count, rules) = smart();
    w.here(&format!("/rest/updatePlaylist?{ADMIN}&playlistId=pl-smart&name=x")).await;
    assert_eq!(smart(), ("x".into(), count, rules));
    for change in ["songIdToAdd=s-1", "songIndexToRemove=0"] {
        assert_eq!(
            w.get(&format!("/rest/updatePlaylist?{ADMIN}&playlistId=pl-smart&{change}")).await.1,
            failed(50, "User is not authorized for the given operation")
        );
    }
    w.here(&format!("/rest/deletePlaylist?{ADMIN}&id=pl-smart")).await;
    assert_eq!(tracks(&w.db(), "pl-smart"), []);
    w.db().execute("INSERT INTO playlist (id, name, owner_id, rules) VALUES ('pl-odd', 'Odd', 'id-alice', '{}')", []).unwrap();
    w.navidromes(&format!("/rest/updatePlaylist?{ALICE}&playlistId=pl-odd&name=x")).await;
    // delete: its tracks go with it
    assert_eq!(w.get(&format!("/rest/deletePlaylist?{ALICE}&id=pl-shared")).await.1, failed(50, "User is not authorized for the given operation"));
    assert_eq!(w.get(&format!("/rest/deletePlaylist?{ALICE}")).await.1, failed(10, "missing parameter: 'id'"));
    w.here(&format!("/rest/deletePlaylist?{ALICE}&id=pl-own")).await;
    assert_eq!(w.db().query_row("SELECT count(*) FROM playlist WHERE id = 'pl-own'", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    assert_eq!(tracks(&w.db(), "pl-own"), []);
    assert_eq!(w.get(&format!("/rest/deletePlaylist?{ALICE}&id=pl-own")).await.1, failed(70, "data not found"));
    // one with an uploaded cover is Navidrome's: it removes the file too
    w.db().execute("UPDATE playlist SET uploaded_image = 'pl-shared.jpg' WHERE id = 'pl-shared'", []).unwrap();
    w.navidromes(&format!("/rest/deletePlaylist?{ADMIN}&id=pl-shared")).await;
}

/// A user's play count and last play of an item: (play_count, play_date).
fn plays(conn: &Connection, user: &str, item: &str, kind: &str) -> Option<(i64, Option<String>)> {
    conn.query_row(
        "SELECT play_count, play_date FROM annotation a JOIN user u ON u.id = a.user_id WHERE u.user_name = ?1 AND item_id = ?2 AND item_type = ?3",
        (user, item, kind),
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .ok()
}

#[tokio::test]
async fn a_play_is_counted_as_navidrome_counts_it() {
    let w = world().await;
    // s-2 has two artists (its `artist` role); its album is al-b
    w.db().execute(r#"UPDATE media_file SET participants = '{"artist":[{"id":"ar-x","name":"X"},{"id":"ar-y","name":"Y"}],"albumartist":[{"id":"ar-Abe","name":"Abe"}]}' WHERE id = 's-2'"#, []).unwrap();
    w.here(&format!("/rest/scrobble?{ALICE}&id=s-2&time=1767484800123&id=not-a-song&time=1767484800000")).await;
    let at = plays(&w.db(), "alice", "s-2", "media_file").unwrap();
    assert_eq!(at.0, 1);
    assert!(go_time(at.1.as_deref().unwrap()) && at.1.as_deref().unwrap().contains(".123"), "the time, with its milliseconds: {at:?}");
    assert_eq!(plays(&w.db(), "alice", "al-b", "album").map(|p| p.0), Some(5), "the album's count goes on from 4");
    assert_eq!(plays(&w.db(), "alice", "ar-x", "artist").map(|p| p.0), Some(1));
    assert_eq!(plays(&w.db(), "alice", "ar-y", "artist").map(|p| p.0), Some(1));
    assert_eq!(plays(&w.db(), "alice", "ar-Abe", "artist"), None, "the album artist is not the song's artist");
    let history: Vec<(String, i64)> = {
        let conn = w.db();
        let mut s = conn.prepare("SELECT media_file_id, submission_time FROM scrobbles ORDER BY id").unwrap();
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
    };
    assert_eq!(history, [("s-2".to_string(), 1767484800)], "one history row, in whole seconds; the unknown id skipped");
    // an earlier play: counted, the last play stays the later one
    w.here(&format!("/rest/scrobble?{ALICE}&id=s-2&time=1735689600000")).await;
    let later = plays(&w.db(), "alice", "s-2", "media_file").unwrap();
    assert_eq!((later.0, later.1), (2, at.1));
    // bob sees no song: nothing is counted, and he is answered ok
    w.here(&format!("/rest/scrobble?{BOB}&id=s-2")).await;
    assert_eq!(plays(&w.db(), "bob", "s-2", "media_file"), None);
    // Navidrome's errors
    assert_eq!(w.get(&format!("/rest/scrobble?{ALICE}")).await.1, failed(10, "missing parameter: 'id'"));
    assert_eq!(w.get(&format!("/rest/scrobble?{ALICE}&id=s-1&id=s-2&time=1")).await.1, failed(0, "Wrong number of timestamps: 1, should be 2"));
}

#[tokio::test]
async fn what_is_playing_now_is_kept_here_until_its_time_is_up() {
    let w = world().await;
    let (_, none) = w.here(&format!("/rest/getNowPlaying?{ALICE}")).await;
    assert_eq!(none["nowPlaying"], serde_json::json!({}));
    // near the end of a 61.9 s song: 1 s left (whole seconds), plus 5 s
    w.here(&format!("/rest/scrobble?{ALICE}&id=s-1&submission=false&position=60")).await;
    assert_eq!(plays(&w.db(), "alice", "s-1", "media_file").map(|p| p.0), Some(3), "now playing counts no play");
    let (_, playing) = w.here(&format!("/rest/getNowPlaying?{ADMIN}")).await;
    let entry = &playing["nowPlaying"]["entry"][0];
    assert_eq!(
        (entry["id"].as_str(), entry["username"].as_str(), entry["playerName"].as_str(), entry["state"].as_str()),
        (Some("s-1"), Some("alice"), Some("test"), Some("playing"))
    );
    // it began 60 s ago (now less the position, as Navidrome reckons it): a minute ago
    assert_eq!((entry["playerId"].as_i64(), entry["minutesAgo"].as_i64(), entry["playbackRate"].as_f64()), (Some(1), Some(1), Some(1.0)));
    assert!(entry["positionMs"].as_i64().unwrap() >= 60_000);
    // bob is granted no library: he sees none of it
    let (_, bobs) = w.here(&format!("/rest/getNowPlaying?{BOB}")).await;
    assert_eq!(bobs["nowPlaying"], serde_json::json!({}));
    tokio::time::sleep(Duration::from_millis(6_500)).await;
    let (_, gone) = w.here(&format!("/rest/getNowPlaying?{ALICE}")).await;
    assert_eq!(gone["nowPlaying"], serde_json::json!({}), "its time is up");
}

#[tokio::test]
async fn playback_reports_follow_navidromes_rules() {
    let w = world().await;
    let report = |query: &str| format!("/rest/reportPlayback?{ALICE}&mediaType=song&{query}");
    // paused on one web UI tab, starting on another: two sessions of one user
    let tab = |id: &str, target: &str| Request::get(target).header("X-ND-Client-Unique-Id", id).body(empty()).unwrap();
    let (_, headers, _) = w.request(tab("tab-1", &report("mediaId=s-1&positionMs=1500&state=paused"))).await;
    assert_eq!(headers[library::ANSWERED_HEADER], "rust");
    w.request(tab("tab-2", &report("mediaId=s-2&positionMs=0&state=starting"))).await;
    let (_, playing) = w.here(&format!("/rest/getNowPlaying?{ALICE}")).await;
    let states: Vec<(&str, &str, i64)> = playing["nowPlaying"]["entry"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["id"].as_str().unwrap(), e["state"].as_str().unwrap(), e["positionMs"].as_i64().unwrap()))
        .collect();
    assert_eq!(states, [("s-2", "starting", 0), ("s-1", "paused", 1500)], "the latest started first; positions as reported");
    // stopped: a play only past half the song (61.9 s: 30.95 s), when the player sends plays on and it is not ignored
    w.request(tab("tab-2", &report("mediaId=s-2&positionMs=30000&state=stopped"))).await;
    assert_eq!(plays(&w.db(), "alice", "s-2", "media_file"), None, "not past half");
    w.request(tab("tab-1", &report("mediaId=s-1&positionMs=31000&state=stopped&ignoreScrobble=true"))).await;
    assert_eq!(plays(&w.db(), "alice", "s-1", "media_file").map(|p| p.0), Some(3), "ignored");
    w.db().execute("UPDATE player SET scrobble_enabled = 0", []).unwrap();
    w.here(&report("mediaId=s-3&positionMs=60000&state=stopped")).await;
    assert_eq!(plays(&w.db(), "alice", "s-3", "media_file"), None, "a player that sends no plays on");
    w.db().execute("UPDATE player SET scrobble_enabled = 1", []).unwrap();
    w.here(&report("mediaId=s-3&positionMs=31000&state=stopped")).await;
    assert_eq!(plays(&w.db(), "alice", "s-3", "media_file").map(|p| p.0), Some(1), "past half");
    let (_, after) = w.here(&format!("/rest/getNowPlaying?{ALICE}")).await;
    assert_eq!(after["nowPlaying"], serde_json::json!({}), "the stops ended both sessions");
    // Navidrome's errors, in its words
    for (query, code, message) in [
        ("positionMs=0&state=playing", 10, "missing parameter: 'mediaId'"),
        ("mediaId=s-1&positionMs=x&state=playing", 0, "invalid parameter 'positionMs': expected integer, got 'x'"),
        ("mediaId=s-1&positionMs=-1&state=playing", 0, "positionMs must be non-negative"),
        ("mediaId=s-1&positionMs=0&state=rewinding", 0, "Invalid state: rewinding"),
        ("mediaId=s-1&positionMs=0&state=playing&playbackRate=0", 0, "playbackRate must be a finite positive number"),
        ("mediaId=nope&positionMs=0&state=starting", 70, "data not found"),
    ] {
        assert_eq!(w.get(&report(query)).await.1, failed(code, message), "{query}");
    }
    assert_eq!(w.get(&format!("/rest/reportPlayback?{ALICE}&mediaId=s-1&positionMs=0&state=playing")).await.1, failed(10, "missing parameter: 'mediaType'"));
}

// ---------------------------------------------------------------- streams (phase 5)

/// A world whose library is a folder of this test's: `a/One.flac` (s-1) holds 1000 known bytes; the other songs have
/// no file.
async fn world_with_files() -> (World, Vec<u8>) {
    let w = world().await;
    let music = w.dir.join("music");
    std::fs::create_dir_all(music.join("a")).unwrap();
    let bytes: Vec<u8> = (0..1000u32).map(|i| (i * 7 % 251) as u8).collect();
    std::fs::write(music.join("a").join("One.flac"), &bytes).unwrap();
    w.db().execute("UPDATE library SET path = ?1", [music.to_string_lossy()]).unwrap();
    (w, bytes)
}

impl World {
    async fn stream(&self, method: &str, query: &str, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut request = Request::builder().method(method).uri(format!("/rest/stream?{ALICE}&{query}"));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let before = self.seen.lock().unwrap().len();
        let answer = self.request(request.body(empty()).unwrap()).await;
        if answer.1.contains_key(library::ANSWERED_HEADER) {
            for seen in &self.seen.lock().unwrap()[before..] {
                assert!(seen.target.starts_with("/rest/ping?"), "only a registration reaches Navidrome, not {}", seen.target);
            }
        }
        answer
    }
}

#[tokio::test]
async fn a_songs_file_is_streamed_here_as_go_serves_it() {
    let (w, bytes) = world_with_files().await;
    let (status, headers, body) = w.stream("GET", "id=s-1", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[library::ANSWERED_HEADER], "rust");
    assert_eq!(body, bytes);
    assert_eq!(headers[header::CONTENT_TYPE], "audio/flac");
    assert_eq!(headers[header::CONTENT_LENGTH], "1000");
    assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
    assert_eq!(headers[header::LAST_MODIFIED], "Thu, 01 Jan 2026 12:00:00 GMT", "the song's updated_at, in GMT");
    assert_eq!(headers["x-content-duration"], "61.9");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert!(headers[header::SET_COOKIE].to_str().unwrap().starts_with("nd-player-"), "the player's cookie, as for every request Navidrome registers");
    assert!(headers.get(header::CONTENT_ENCODING).is_none(), "never compressed");

    // a part of it
    let (status, headers, body) = w.stream("GET", "id=s-1", &[("Range", "bytes=10-19")]).await;
    assert_eq!((status, &body[..]), (StatusCode::PARTIAL_CONTENT, &bytes[10..20]));
    assert_eq!(headers[header::CONTENT_RANGE], "bytes 10-19/1000");
    assert_eq!(headers[header::CONTENT_LENGTH], "10");
    let (status, _, body) = w.stream("GET", "id=s-1", &[("Range", "bytes=-5")]).await;
    assert_eq!((status, &body[..]), (StatusCode::PARTIAL_CONTENT, &bytes[995..]));
    // the headers only
    let (status, headers, body) = w.stream("HEAD", "id=s-1", &[]).await;
    assert_eq!((status, body.len()), (StatusCode::OK, 0));
    assert_eq!(headers[header::CONTENT_LENGTH], "1000");
    // past the end: Go's error text
    let (status, headers, body) = w.stream("GET", "id=s-1", &[("Range", "bytes=5000-")]).await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(String::from_utf8(body).unwrap(), "invalid range: failed to overlap\n");
    assert_eq!(headers[header::CONTENT_RANGE], "bytes */1000");
    assert_eq!(headers[header::CONTENT_TYPE], "text/plain; charset=utf-8");
    assert!(headers.get(header::LAST_MODIFIED).is_none());
    // unchanged since
    let (status, headers, body) = w.stream("GET", "id=s-1", &[("If-Modified-Since", "Thu, 01 Jan 2026 12:00:00 GMT")]).await;
    assert_eq!((status, body.len()), (StatusCode::NOT_MODIFIED, 0));
    assert!(headers.get(header::CONTENT_TYPE).is_none());
    let (status, _, _) = w.stream("GET", "id=s-1", &[("If-Unmodified-Since", "Thu, 01 Jan 2026 11:59:59 GMT")]).await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    // a range for another version of the file: the whole file
    let (status, _, body) = w.stream("GET", "id=s-1", &[("Range", "bytes=0-1"), ("If-Range", "\"abc\"")]).await;
    assert_eq!((status, body.len()), (StatusCode::OK, 1000));
    // asked for as it is, whatever the player's settings; a bit rate the song is not above
    w.stream("GET", "id=s-1&format=raw", &[]).await;
    let (_, headers, _) = w.stream("GET", "id=s-1&maxBitRate=320", &[]).await;
    assert_eq!(headers[library::ANSWERED_HEADER], "rust");
    // in another format than JSON: the file is the same
    let (status, headers, _) = w.request(Request::get("/rest/stream.view?u=alice&p=sesame&v=1.16.1&c=test&id=s-1").body(empty()).unwrap()).await;
    assert_eq!((status, &headers[library::ANSWERED_HEADER]), (StatusCode::OK, &hyper::header::HeaderValue::from_static("rust")));

    // Navidrome's errors, in its words
    assert_eq!(String::from_utf8(w.stream("GET", "id=nope", &[]).await.2).unwrap(), failed(70, "data not found"));
    assert_eq!(String::from_utf8(w.stream("GET", "", &[]).await.2).unwrap(), failed(10, "missing parameter: 'id'"));
    let bob = w.request(Request::get(format!("/rest/stream?{BOB}&id=s-1")).body(empty()).unwrap()).await;
    assert_eq!(String::from_utf8(bob.2).unwrap(), failed(70, "data not found"), "a song in a library bob may not read");
}

#[tokio::test]
async fn streams_that_stay_navidromes() {
    let (w, _) = world_with_files().await;
    let navidromes = |answer: (StatusCode, HeaderMap, Vec<u8>)| {
        assert_eq!(answer.2, b"from navidrome", "{:?}", answer.1);
        assert!(answer.1.get(library::ANSWERED_HEADER).is_none());
    };
    // transcoding: a format, a bit rate below the song's (320)
    navidromes(w.stream("GET", "id=s-1&format=mp3", &[]).await);
    navidromes(w.stream("GET", "id=s-1&maxBitRate=128", &[]).await);
    // several ranges: Navidrome's multipart answer
    navidromes(w.stream("GET", "id=s-1", &[("Range", "bytes=0-1,5-6")]).await);
    // a song without its file, a suffix Go finds no type for
    navidromes(w.stream("GET", "id=s-2", &[]).await);
    navidromes(w.stream("GET", "id=s-x", &[]).await);
    // a stored path that leaves the library's folder is not opened here
    w.db().execute("UPDATE media_file SET path = '../navidrome.db' WHERE id = 's-1'", []).unwrap();
    navidromes(w.stream("GET", "id=s-1", &[]).await);
    w.db().execute("UPDATE media_file SET path = 'a/One.flac' WHERE id = 's-1'", []).unwrap();
    // an error in XML
    navidromes(w.request(Request::get("/rest/stream?u=alice&p=sesame&v=1.16.1&c=test&id=nope").body(empty()).unwrap()).await);
    // the player's settings: a lower bit rate, a transcoding
    w.db().execute("UPDATE player SET max_bit_rate = 128", []).unwrap();
    navidromes(w.stream("GET", "id=s-1", &[]).await);
    // (a transcoding id without its row makes Navidrome register no player: no cookie, so all of it is Navidrome's)
    w.db().execute("INSERT INTO transcoding (id, name, target_format, default_bit_rate) VALUES ('t-mp3', 'mp3 audio', 'mp3', 192)", []).unwrap();
    w.db().execute("UPDATE player SET max_bit_rate = 0, transcoding_id = 't-mp3'", []).unwrap();
    navidromes(w.stream("GET", "id=s-1", &[]).await);
    let (status, headers, _) = w.stream("GET", "id=s-1&format=raw", &[]).await;
    assert_eq!((status, &headers[library::ANSWERED_HEADER]), (StatusCode::OK, &hyper::header::HeaderValue::from_static("rust")), "raw is raw for any player");
}

// ---------------------------------------------------------------- the R2 mirror's redirects (R2-b)

/// The mirror on a fake S3 (`common/fake_s3.rs`), its bucket answering, with these home networks (the tests' client
/// is 127.0.0.1), and the queue resized covers are offered on.
fn test_mirror(fake: &common::fake_s3::FakeS3, home: &str) -> (Arc<Mirror>, tokio::sync::mpsc::Receiver<sonus_server::mirror::Resized>) {
    use common::fake_s3::{BUCKET, KEY_ID, SECRET};
    use sonus_server::mirror::{Health, ledger::Ledger, links::Redirects, s3, sigv4::Signer};
    let s3 = Arc::new(s3::S3::new(s3::Endpoint { https: false, authority: fake.addr.to_string() }, BUCKET, Signer::new(KEY_ID, SECRET, "auto")));
    let health = Arc::new(Health::default());
    health.up();
    let home = home.to_string();
    let redirects = Redirects::from_env(&|name| (name == "SONUS_R2_HOME_NETWORKS").then(|| home.clone())).unwrap();
    let (queue, offered) = tokio::sync::mpsc::channel(8);
    (Arc::new(Mirror { health, ledger: Arc::new(Ledger::in_memory()), s3, redirects, home: Default::default(), resized: Some(queue) }), offered)
}

/// A request to a presigned link, as a client following the redirect makes it.
async fn follow(link: &str, method: &str, range: Option<&str>) -> (StatusCode, HeaderMap, Vec<u8>) {
    use hyper_util::client::legacy::Client;
    let client: Client<_, TestBody> = Client::builder(hyper_util::rt::TokioExecutor::new()).build_http();
    let mut request = Request::builder().method(method).uri(link);
    if let Some(range) = range {
        request = request.header(header::RANGE, range);
    }
    let answer = within("the mirror's answer", client.request(request.body(empty()).unwrap())).await.unwrap();
    let (status, headers) = (answer.status(), answer.headers().clone());
    (status, headers, body_bytes(answer.into_body()).await.to_vec())
}

fn transport_failure() -> sonus_server::mirror::s3::Error {
    sonus_server::mirror::s3::Error::Transport("the test's".into())
}

#[tokio::test]
async fn a_client_that_asks_is_sent_to_the_mirror_for_a_file_it_has() {
    use sonus_server::mirror::{ledger::Kind, s3::Stamp};
    common::logs::capture();
    let fake = common::fake_s3::FakeS3::start().await;
    // the tests' client (127.0.0.1) is away from this home
    let (mirror, _) = test_mirror(&fake, "192.168.0.0/16");
    let w = world_with_mirror(LibraryOptions::default(), true, Some(mirror.clone())).await;
    let music = w.dir.join("music");
    std::fs::create_dir_all(music.join("a")).unwrap();
    let bytes: Vec<u8> = (0..1000u32).map(|i| (i * 7 % 251) as u8).collect();
    std::fs::write(music.join("a").join("One.flac"), &bytes).unwrap();
    w.db().execute("UPDATE library SET path = ?1", [music.to_string_lossy()]).unwrap();
    let stamp = Stamp::of(&music.join("a").join("One.flac")).unwrap();
    let key = format!("m/s-1/{}", stamp.version());

    // not in the bucket yet: served here
    let (status, headers, body) = w.stream("GET", "id=s-1&sonusMirror=1", &[]).await;
    assert_eq!((status, body.len(), &headers[library::ANSWERED_HEADER]), (StatusCode::OK, 1000, &hyper::header::HeaderValue::from_static("rust")));

    // in the bucket: a 302 to a presigned link, which nobody between may keep
    mirror.s3.put_bytes(&key, bytes.clone().into(), "audio/flac").await.unwrap();
    mirror.ledger.record_uploaded(&key, Kind::Song, "s-1", 1000, 0).unwrap();
    let (status, headers, body) = w.stream("GET", "id=s-1&sonusMirror=1", &[]).await;
    assert_eq!((status, body.len()), (StatusCode::FOUND, 0));
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(headers[library::ANSWERED_HEADER], "rust");
    assert!(headers[header::SET_COOKIE].to_str().unwrap().starts_with("nd-player-"), "the player's cookie, as for any stream");
    let link = headers[header::LOCATION].to_str().unwrap().to_string();
    assert!(link.starts_with(&format!("http://{}/music/m/s-1/{}?", fake.addr, stamp.version())), "{link}");
    assert!(link.contains("X-Amz-Signature=") && !link.contains(common::fake_s3::SECRET));
    // the link gives the file, whole and in part, and is the same for the hour
    assert_eq!(follow(&link, "GET", None).await.2, bytes);
    let (status, _, part) = follow(&link, "GET", Some("bytes=10-19")).await;
    assert_eq!((status, &part[..]), (StatusCode::PARTIAL_CONTENT, &bytes[10..20]));
    assert_eq!(w.stream("GET", "id=s-1&sonusMirror=1", &[("Range", "bytes=10-19")]).await.1[header::LOCATION], link.as_str());
    // a HEAD gets a link for a HEAD
    let (status, headers, _) = w.stream("HEAD", "id=s-1&sonusMirror=1", &[]).await;
    assert_eq!(status, StatusCode::FOUND);
    let head = headers[header::LOCATION].to_str().unwrap().to_string();
    assert_ne!(head, link);
    let (status, headers, _) = follow(&head, "HEAD", None).await;
    assert_eq!((status, &headers[header::CONTENT_LENGTH]), (StatusCode::OK, &hyper::header::HeaderValue::from_static("1000")));
    assert_eq!(follow(&head, "GET", None).await.0, StatusCode::FORBIDDEN, "a link is for its method only");
    assert_eq!(fake.state.lock().unwrap().bad_signatures, 1);

    // not asked for, or asked not to (the client's fallback): served here, as before
    for query in ["id=s-1", "id=s-1&sonusMirror=0"] {
        let (status, _, body) = w.stream("GET", query, &[]).await;
        assert_eq!((status, body.len()), (StatusCode::OK, 1000), "{query}");
    }
    // a transcode is never sent there: Navidrome's, as before
    assert_eq!(w.stream("GET", "id=s-1&sonusMirror=1&format=mp3", &[]).await.2, b"from navidrome");
    // a user who may not read the song learns nothing of the mirror
    let bob = w.request(Request::get(format!("/rest/stream?{BOB}&id=s-1&sonusMirror=1")).body(empty()).unwrap()).await;
    assert_eq!((bob.0, String::from_utf8(bob.2).unwrap()), (StatusCode::OK, failed(70, "data not found")));
    // the bucket not answering: served here
    mirror.health.down(&transport_failure());
    assert_eq!(w.stream("GET", "id=s-1&sonusMirror=1", &[]).await.0, StatusCode::OK);
    mirror.health.up();
    // the file changed since its upload: its new version is not in the bucket, so it is served here
    std::fs::write(music.join("a").join("One.flac"), b"a new version").unwrap();
    let (status, _, body) = w.stream("GET", "id=s-1&sonusMirror=1", &[]).await;
    assert_eq!((status, &body[..]), (StatusCode::OK, &b"a new version"[..]));

    // nothing of the links reached the log, at any level (the requests' own lines included)
    let signature = link.split("X-Amz-Signature=").nth(1).unwrap();
    common::logs::assert_none_of(&[common::fake_s3::SECRET, signature, "X-Amz-Signature", "X-Amz-Credential", "sonusMirror", &link, &head]);
}

#[tokio::test]
async fn only_an_explicit_ready_current_high_request_goes_to_the_playback_copy() {
    use sonus_server::mirror::{
        ledger::{Change, Kind},
        links::DEFAULT_HOME_NETWORKS,
        s3::Stamp,
    };
    use sonus_server::renditions::{Tier, ledger, rendition_path};
    common::logs::capture();
    let fake = common::fake_s3::FakeS3::start().await;
    let query = "id=s-1&sonusQuality=high&sonusMirror=1";
    let original = b"the original";
    let high = b"OggS-Opus-high";
    for home in [DEFAULT_HOME_NETWORKS, "192.168.0.0/16"] {
        let (mirror, _) = test_mirror(&fake, home);
        let ledger = Arc::new(ledger::Ledger::in_memory());
        let options = LibraryOptions { ffmpeg_path: "nonexistent-sonus-test-ffmpeg".into(), ..LibraryOptions::default() };
        let w = world_with_playback(options, true, Some(mirror.clone()), Some(ledger.clone())).await;
        let music = w.dir.join("music");
        let source = music.join("a/One.flac");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, original).unwrap();
        w.db().execute("UPDATE library SET path = ?1", [music.to_string_lossy()]).unwrap();
        let version = Stamp::of(&source).unwrap().version();
        let backup = format!("m/s-1/{version}");
        mirror.ledger.record_uploaded(&backup, Kind::Song, "s-1", original.len() as u64, 1).unwrap();
        let path = rendition_path(&w.dir.join("playback"), "s-1", &version, Tier::High).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, high).unwrap();
        let key = format!("high/s-1/{version}/{}", Stamp::of(&path).unwrap().version());
        ledger.apply(&[ledger::Change::Add { song_id: "s-1".into(), version: version.clone(), tier: Tier::High, album_id: "al".into() }]).unwrap();
        let size = high.len() as u64;
        ledger.mark_ready("s-1", &version, Tier::High, 48000, 0, 2, 480000, size, 1).unwrap();
        assert_eq!(w.stream("GET", query, &[]).await.2, high);
        mirror.s3.put_bytes(&key, high.as_slice().into(), "audio/ogg").await.unwrap();
        let add = |size| Change::Add { key: key.clone(), kind: Kind::Copy(Tier::High), item: "s-1".into(), version: version.clone(), size };
        mirror.ledger.apply(&[add(size + 1)]).unwrap();
        mirror.ledger.mark_uploaded(&key, 1).unwrap();
        assert_eq!(w.stream("GET", query, &[]).await.2, high, "wrong size");
        mirror.ledger.apply(&[Change::Forget { key: key.clone() }, add(size)]).unwrap();
        assert_eq!(w.stream("GET", query, &[]).await.2, high, "pending");
        mirror.ledger.mark_uploaded(&key, 1).unwrap();
        mirror.ledger.apply(&[Change::Gone { key: key.clone(), since: 2 }]).unwrap();
        assert_eq!(w.stream("GET", query, &[]).await.2, high, "deleting");
        mirror.ledger.apply(&[Change::Keep { key: key.clone() }]).unwrap();
        if home == DEFAULT_HOME_NETWORKS {
            assert_eq!(w.stream("GET", query, &[]).await.2, high);
            continue;
        }

        let (status, headers, _) = w.stream("GET", query, &[("Range", "bytes=1-4")]).await;
        assert_eq!(status, StatusCode::FOUND);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!((headers["x-sonus-quality"].to_str().unwrap(), headers["x-sonus-format"].to_str().unwrap()), ("high", "opus"));
        let link = headers[header::LOCATION].to_str().unwrap();
        assert!(link.contains(&key));
        let (status, headers, part) = follow(link, "GET", Some("bytes=1-4")).await;
        assert_eq!(status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(part, &high[1..5]);
        assert_eq!(headers[header::CONTENT_TYPE], "audio/ogg");
        let (_, headers, _) = w.stream("HEAD", query, &[]).await;
        let head = headers[header::LOCATION].to_str().unwrap();
        assert_ne!(head, link);
        assert_eq!(follow(head, "HEAD", None).await.0, StatusCode::OK);
        common::logs::assert_none_of(&[common::fake_s3::SECRET, "X-Amz-Signature", link, head]);
        let bob = w.request(Request::get(format!("/rest/stream?{BOB}&{query}")).body(empty()).unwrap()).await;
        assert!(!bob.1.contains_key(header::LOCATION));
        assert_eq!(String::from_utf8(bob.2).unwrap(), failed(70, "data not found"));
        for q in ["id=s-1&sonusQuality=high", "id=s-1&sonusQuality=high&sonusMirror=0", &format!("{query}&timeOffset=12")] {
            let (_, local, body) = w.stream("GET", q, &[]).await;
            assert_eq!(local["x-sonus-quality"], "high");
            assert_eq!(body, high);
        }
        assert_eq!(w.stream("GET", query, &[("If-None-Match", "*")]).await.0, StatusCode::NOT_MODIFIED);
        assert_eq!(w.stream("GET", query, &[("If-Range", "\"old\""), ("Range", "bytes=1-4")]).await.2, high);
        for q in ["id=s-1&sonusMirror=1", "id=s-1&sonusQuality=original&sonusMirror=1"] {
            assert!(w.stream("GET", q, &[]).await.1[header::LOCATION].to_str().unwrap().contains(&backup));
        }
        mirror.health.down(&transport_failure());
        assert_eq!(w.stream("GET", query, &[]).await.2, high);
        mirror.health.up();
        w.db().execute("UPDATE media_file SET missing = 1 WHERE id = 's-1'", []).unwrap();
        assert!(!w.stream("GET", query, &[]).await.1.contains_key(header::LOCATION));
        w.db().execute("UPDATE media_file SET missing = 0, suffix = 'wma', codec = 'wmav2' WHERE id = 's-1'", []).unwrap();
        let (status, headers, _) = w.stream("GET", "id=s-1&sonusQuality=veryHigh&sonusMirror=1", &[]).await;
        assert_eq!((status, headers["x-sonus-quality"].to_str().unwrap()), (StatusCode::FOUND, "high"), "what stands in for a WMA's very high");
        assert!(headers[header::LOCATION].to_str().unwrap().contains(&key));
        w.db().execute("UPDATE media_file SET suffix = 'flac', codec = 'flac' WHERE id = 's-1'", []).unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(modified + Duration::from_secs(10)).unwrap();
        assert_eq!(w.stream("GET", query, &[]).await.2, high, "regenerated at the same size");
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        ledger.apply(&[ledger::Change::KeepPending { song_id: "s-1".into(), version: version.clone(), tier: Tier::High }]).unwrap();
        assert_eq!(w.stream("GET", query, &[]).await.2, original, "not ready: no redirect to either object");
        ledger.mark_ready("s-1", &version, Tier::High, 48000, 0, 2, 480000, size, 2).unwrap();
        std::fs::write(&source, b"changed").unwrap();
        assert_eq!(w.stream("GET", query, &[]).await.2, b"changed");
    }
}

#[tokio::test]
async fn lossless_comes_from_the_mirror_too_a_flac_as_its_original() {
    use sonus_server::mirror::{ledger::Kind, s3::Stamp};
    use sonus_server::renditions::{Tier, ledger, rendition_path};
    let fake = common::fake_s3::FakeS3::start().await;
    let (mirror, _) = test_mirror(&fake, "192.168.0.0/16");
    let playback = Arc::new(ledger::Ledger::in_memory());
    let options = LibraryOptions { ffmpeg_path: "nonexistent-sonus-test-ffmpeg".into(), ..LibraryOptions::default() };
    let w = world_with_playback(options, true, Some(mirror.clone()), Some(playback.clone())).await;
    let music = w.dir.join("music");
    let source = music.join("a/One.flac");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, b"the original").unwrap();
    w.db().execute("UPDATE library SET path = ?1", [music.to_string_lossy()]).unwrap();
    let version = Stamp::of(&source).unwrap().version();
    let mut keys = std::collections::HashMap::new();
    for tier in Tier::ALL {
        let path = rendition_path(&w.dir.join("playback"), "s-1", &version, tier).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("copy {}", tier.as_str())).unwrap();
        let size = std::fs::metadata(&path).unwrap().len();
        playback.apply(&[ledger::Change::Add { song_id: "s-1".into(), version: version.clone(), tier, album_id: "al".into() }]).unwrap();
        playback.mark_ready("s-1", &version, tier, 96000, 24, 2, 960000, size, 1).unwrap();
        keys.insert(tier, (format!("{}/s-1/{version}/{}", tier.as_str(), Stamp::of(&path).unwrap().version()), size));
    }
    let backup = format!("m/s-1/{version}");
    let query = |quality: &str| format!("id=s-1&sonusQuality={quality}&sonusMirror=1");

    // not up yet: from here, but already the file the bucket will give (a client may go on reading there later)
    let (status, headers, body) = w.stream("GET", &query("lossless"), &[]).await;
    assert_eq!((status, &body[..], headers["x-sonus-quality"].to_str().unwrap()), (StatusCode::OK, &b"the original"[..], "original"));
    mirror.ledger.record_uploaded(&backup, Kind::Song, "s-1", 12, 1).unwrap();
    let (status, headers, _) = w.stream("GET", &query("lossless"), &[]).await;
    assert_eq!((status, headers["x-sonus-quality"].to_str().unwrap(), headers["x-sonus-format"].to_str().unwrap()), (StatusCode::FOUND, "original", "flac"));
    assert!(headers[header::LOCATION].to_str().unwrap().contains(&backup));
    // the bucket not answering, or a validator of this server's: the same file from here
    mirror.health.down(&transport_failure());
    assert_eq!(w.stream("GET", &query("lossless"), &[("Range", "bytes=4-")]).await.2, b"original");
    mirror.health.up();
    let (_, headers, _) = w.stream("GET", "id=s-1&sonusQuality=original&sonusMirror=0", &[]).await;
    let etag = headers[header::ETAG].to_str().unwrap().to_string();
    let (status, _, body) = w.stream("GET", &query("lossless"), &[("Range", "bytes=4-"), ("If-Range", &etag)]).await;
    assert_eq!((status, &body[..]), (StatusCode::PARTIAL_CONTENT, &b"original"[..]));
    // begun with the original from here, and gone on with as Android does, not asking for the bucket any more: the same file
    let (status, headers, body) = w.stream("GET", "id=s-1&sonusQuality=lossless&sonusMirror=0", &[("Range", "bytes=4-"), ("If-Range", &etag)]).await;
    assert_eq!((status, &body[..], headers[header::ETAG].to_str().unwrap()), (StatusCode::PARTIAL_CONTENT, &b"original"[..], etag.as_str()));
    // begun in the bucket by a browser that says so with the bucket's own validator: back to the bucket, which compares it
    for tag in ["\"d41d8cd98f00b204e9800998ecf8427e\"", "\"d41d8cd98f00b204e9800998ecf8427e-12\""] {
        let (status, headers, _) = w.stream("GET", &query("lossless"), &[("Range", "bytes=4-"), ("If-Range", tag)]).await;
        assert_eq!(status, StatusCode::FOUND, "{tag}");
        assert!(headers[header::LOCATION].to_str().unwrap().contains(&backup));
    }
    // a client that does not ask, or gave up on the bucket, has the playback copy as before
    let mut copy = String::new();
    for q in ["id=s-1&sonusQuality=lossless", "id=s-1&sonusQuality=lossless&sonusMirror=0"] {
        let (_, headers, body) = w.stream("GET", q, &[]).await;
        assert_eq!((&body[..], headers["x-sonus-quality"].to_str().unwrap()), (&b"copy lossless"[..], "lossless"), "{q}");
        copy = headers[header::ETAG].to_str().unwrap().to_string();
    }
    // a song begun at home and gone on with outside: the file it began with
    let (status, _, body) = w.stream("GET", &query("lossless"), &[("Range", "bytes=5-"), ("If-Range", &copy)]).await;
    assert_eq!((status, &body[..]), (StatusCode::PARTIAL_CONTENT, &b"lossless"[..]));

    // the other tiers: their copies, once they are up
    for tier in [Tier::VeryHigh, Tier::Normal] {
        let name = tier.as_str();
        assert_eq!(w.stream("GET", &query(name), &[]).await.2, format!("copy {name}").as_bytes());
        let (key, size) = &keys[&tier];
        mirror
            .ledger
            .apply(&[sonus_server::mirror::ledger::Change::Add {
                key: key.clone(),
                kind: Kind::Copy(tier),
                item: "s-1".into(),
                version: version.clone(),
                size: *size,
            }])
            .unwrap();
        mirror.ledger.mark_uploaded(key, 1).unwrap();
        let (status, headers, _) = w.stream("GET", &query(name), &[]).await;
        assert_eq!((status, headers["x-sonus-quality"].to_str().unwrap()), (StatusCode::FOUND, name));
        assert!(headers[header::LOCATION].to_str().unwrap().contains(key.as_str()));
    }

    // a WAV's lossless is its FLAC copy, never the WAV itself (its original is a backup)
    w.db().execute("UPDATE media_file SET suffix = 'wav', codec = 'pcm' WHERE id = 's-1'", []).unwrap();
    assert_eq!(w.stream("GET", &query("lossless"), &[]).await.2, b"copy lossless", "not up yet");
    let (key, size) = &keys[&Tier::Lossless];
    mirror
        .ledger
        .apply(&[sonus_server::mirror::ledger::Change::Add {
            key: key.clone(),
            kind: Kind::Copy(Tier::Lossless),
            item: "s-1".into(),
            version: version.clone(),
            size: *size,
        }])
        .unwrap();
    mirror.ledger.mark_uploaded(key, 1).unwrap();
    let (status, headers, _) = w.stream("GET", &query("lossless"), &[]).await;
    assert_eq!(status, StatusCode::FOUND);
    assert!(headers[header::LOCATION].to_str().unwrap().contains(key.as_str()));
    for (name, value) in [("x-sonus-quality", "lossless"), ("x-sonus-format", "flac"), ("x-sonus-sample-rate", "96000"), ("x-sonus-bit-depth", "24")] {
        assert_eq!(headers[name], value, "{name}");
    }

    // at home by the home's own name (the tests' client is 127.0.0.1): nothing of it from the bucket
    assert!(mirror.home.set(["127.0.0.1".parse().unwrap()]));
    for quality in ["lossless", "veryHigh", "normal"] {
        assert_eq!(w.stream("GET", &query(quality), &[]).await.0, StatusCode::OK, "{quality}");
    }
}

#[tokio::test]
async fn a_client_at_home_is_served_from_home() {
    use sonus_server::mirror::ledger::Kind;
    let fake = common::fake_s3::FakeS3::start().await;
    // the default home networks: the LAN's ranges and this machine (the tests' client)
    let (mirror, _) = test_mirror(&fake, sonus_server::mirror::links::DEFAULT_HOME_NETWORKS);
    let w = world_with_mirror(LibraryOptions::default(), true, Some(mirror.clone())).await;
    let music = w.dir.join("music");
    std::fs::create_dir_all(music.join("a")).unwrap();
    std::fs::write(music.join("a").join("One.flac"), b"bytes").unwrap();
    w.db().execute("UPDATE library SET path = ?1", [music.to_string_lossy()]).unwrap();
    let key = format!("m/s-1/{}", sonus_server::mirror::s3::Stamp::of(&music.join("a").join("One.flac")).unwrap().version());
    mirror.ledger.record_uploaded(&key, Kind::Song, "s-1", 5, 0).unwrap();
    let (status, _, body) = w.stream("GET", "id=s-1&sonusMirror=1", &[]).await;
    assert_eq!((status, &body[..]), (StatusCode::OK, &b"bytes"[..]));
}

#[tokio::test]
async fn covers_are_sent_to_the_mirror_too_and_their_sizes_go_up_as_clients_ask() {
    use sonus_server::mirror::{ledger::Kind, resized_key};
    let fake = common::fake_s3::FakeS3::start().await;
    let (mirror, mut offered) = test_mirror(&fake, "192.168.0.0/16");
    let (w, _music, _data) = world_with_pictures_and(Some(mirror.clone())).await;
    // the original, not in the bucket: served here
    let (status, _, body) = w.cover("id=al-al-b&sonusMirror=1", None).await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, JPEG));
    // in the bucket: sent there; what the client has already is still a 304 from here
    let original = format!("a/{FOLDER_HASH}");
    mirror.s3.put_bytes(&original, JPEG.to_vec().into(), "image/jpeg").await.unwrap();
    mirror.ledger.record_uploaded(&original, Kind::Cover, FOLDER_HASH, JPEG.len() as u64, 0).unwrap();
    let (status, headers, _) = w.cover("id=al-al-b&sonusMirror=1", None).await;
    assert_eq!(status, StatusCode::FOUND);
    let link = headers[header::LOCATION].to_str().unwrap().to_string();
    assert!(link.starts_with(&format!("http://{}/music/{original}?", fake.addr)), "{link}");
    assert_eq!(follow(&link, "GET", None).await.2, JPEG);
    assert_eq!(w.cover("id=al-al-b&sonusMirror=1", Some(&format!("\"{FOLDER_HASH}\""))).await.0, StatusCode::NOT_MODIFIED);
    assert_eq!(w.cover("id=al-al-b", None).await.0, StatusCode::OK, "not asked: served here");

    // a size not in the bucket: made here, and offered to it under the key of its representation
    let etag = format!("{FOLDER_HASH}.300.false.q75");
    let (status, _, made) = w.cover("id=al-al-b&size=300&sonusMirror=1", None).await;
    assert_eq!(status, StatusCode::OK);
    let resized = within("the offer", offered.recv()).await.unwrap();
    assert_eq!((resized.key.as_str(), resized.cover.as_str(), resized.content_type), (resized_key(&etag).as_str(), FOLDER_HASH, "image/jpeg"));
    assert_eq!(resized.bytes, made);
    // once it is up, clients that ask are sent there for it
    mirror.ledger.record_uploaded(&resized_key(&etag), Kind::Resized, FOLDER_HASH, made.len() as u64, 0).unwrap();
    let (status, headers, _) = w.cover("id=al-al-b&size=300&sonusMirror=1", None).await;
    assert_eq!(status, StatusCode::FOUND);
    assert!(headers[header::LOCATION].to_str().unwrap().contains(&resized_key(&etag)));
    // and it is offered once only
    w.cover("id=al-al-b&size=300", None).await;
    assert!(offered.try_recv().is_err());
}

// ---------------------------------------------------------------- transcoding (phase 5, part 2)

/// A stand-in for ffmpeg: it writes down its arguments, then does what `mode.txt` says (`ok`: writes `payload.bin`;
/// `fail`: exits 1 without a byte; `slow`: waits two seconds first).
fn fake_ffmpeg(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("mode.txt"), "ok").unwrap();
    std::fs::write(dir.join("payload.bin"), "ID3 transcoded audio, as ffmpeg would write it ".repeat(50)).unwrap();
    if cfg!(windows) {
        let script = dir.join("ffmpeg.cmd");
        std::fs::write(
            &script,
            "@echo off\r\necho %*>\"%~dp0args.txt\"\r\nset /p MODE=<\"%~dp0mode.txt\"\r\nif \"%MODE%\"==\"fail\" exit /b 1\r\n\
             if \"%MODE%\"==\"slow\" ping -n 3 127.0.0.1 >nul\r\ntype \"%~dp0payload.bin\"\r\n",
        )
        .unwrap();
        script
    } else {
        let script = dir.join("ffmpeg");
        std::fs::write(
            &script,
            "#!/bin/sh\nhere=$(dirname \"$0\")\necho \"$*\" > \"$here/args.txt\"\nmode=$(cat \"$here/mode.txt\")\n\
             [ \"$mode\" = fail ] && exit 1\n[ \"$mode\" = slow ] && sleep 2\ncat \"$here/payload.bin\"\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        script
    }
}

async fn world_with_ffmpeg(max_concurrent: i64) -> (World, PathBuf) {
    let tools = std::env::temp_dir().join(format!("sonus-fake-ffmpeg-{}-{}", std::process::id(), WORLDS.fetch_add(1, Ordering::Relaxed)));
    let program = fake_ffmpeg(&tools);
    let options = LibraryOptions {
        ffmpeg_path: program.to_string_lossy().into_owned(),
        cache_folder: tools.join("cache").to_string_lossy().into_owned(),
        transcode_max_concurrent: max_concurrent,
        ..LibraryOptions::default()
    };
    let w = world_with(options, true).await;
    let music = w.dir.join("music");
    std::fs::create_dir_all(music.join("a")).unwrap();
    std::fs::write(music.join("a").join("One.flac"), b"fLaC and then the song").unwrap();
    w.db().execute("UPDATE library SET path = ?1", [music.to_string_lossy()]).unwrap();
    (w, tools)
}

#[tokio::test]
async fn a_transcode_is_run_here_then_served_from_the_cache() {
    let (w, tools) = world_with_ffmpeg(0).await;
    let payload = std::fs::read(tools.join("payload.bin")).unwrap();
    // flac at 320 asked for as mp3 at 128: lossless to lossy at the client's bit rate, Navidrome's arguments
    let (status, headers, body) = w.stream("GET", "id=s-1&format=mp3&maxBitRate=128", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[library::ANSWERED_HEADER], "rust");
    assert_eq!(body, payload);
    assert_eq!(headers[header::CONTENT_TYPE], "audio/mpeg");
    assert_eq!(headers[header::ACCEPT_RANGES], "none", "not seekable while it is made");
    assert!(headers.get(header::CONTENT_LENGTH).is_none());
    assert_eq!(headers["x-content-duration"], "61.9");
    let args = std::fs::read_to_string(tools.join("args.txt")).unwrap();
    assert!(args.starts_with("-nostdin -protocol_whitelist file -i file:"), "{args}");
    assert!(args.contains("One.flac -map 0:a:0 -map_metadata 0 -map_metadata 0:s:a:0 -c:a libmp3lame -b:a 128k -ar 44100 -ac 2 -v 0 -f mp3 -"), "{args}");
    // once finished it is a file in the cache: a length, ranges, the song's time
    let mut cached = None;
    for _ in 0..50 {
        let answer = w.stream("GET", "id=s-1&format=mp3&maxBitRate=128", &[]).await;
        if answer.1.get(header::CONTENT_LENGTH).is_some() {
            cached = Some(answer);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (status, headers, body) = cached.expect("the transcode is cached");
    assert_eq!((status, body), (StatusCode::OK, payload.clone()));
    assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
    assert_eq!(headers[header::LAST_MODIFIED], "Thu, 01 Jan 2026 12:00:00 GMT");
    std::fs::write(tools.join("mode.txt"), "fail").unwrap();
    let (status, headers, body) = w.stream("GET", "id=s-1&format=mp3&maxBitRate=128", &[("Range", "bytes=4-9")]).await;
    assert_eq!((status, &body[..]), (StatusCode::PARTIAL_CONTENT, &payload[4..10]), "from the cache: ffmpeg is not run again");
    assert_eq!(headers[header::CONTENT_TYPE], "audio/mpeg");
    // another bit rate is another entry: ffmpeg fails before its first byte, so Navidrome answers (in its words)
    let (_, headers, body) = w.stream("GET", "id=s-1&format=mp3&maxBitRate=96", &[]).await;
    assert_eq!(body, b"from navidrome");
    assert!(headers.get(library::ANSWERED_HEADER).is_none());
    let _ = std::fs::remove_dir_all(&tools);
}

#[tokio::test]
async fn transcodes_over_navidromes_cap_are_refused_as_navidrome_refuses_them() {
    let (w, tools) = world_with_ffmpeg(1).await;
    std::fs::write(tools.join("mode.txt"), "slow").unwrap();
    let first = w.stream("GET", "id=s-1&format=opus", &[]);
    let second = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        w.stream("GET", "id=s-1&format=mp3", &[]).await
    };
    let ((status, _, body), (busy, headers, refusal)) = tokio::join!(first, second);
    assert_eq!((status, body.len() as u64), (StatusCode::OK, std::fs::metadata(tools.join("payload.bin")).unwrap().len()), "the first runs");
    assert_eq!(busy, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(headers[header::RETRY_AFTER], "5");
    assert_eq!(String::from_utf8(refusal).unwrap(), failed(0, "too many concurrent transcodes, please retry shortly"));
    let _ = std::fs::remove_dir_all(&tools);
}

#[tokio::test]
async fn placeholders_as_navidrome_sends_them() {
    let (w, _music, _data) = world_with_pictures().await;
    let album = include_bytes!("../src/assets/album-placeholder.webp");
    let artist = include_bytes!("../src/assets/artist-placeholder.webp");
    // no id, a settled absence (album Cyan), a picture of an item this user does not see (bob), or that is gone
    w.db()
        .execute(
            "INSERT INTO item_artwork (item_kind, item_id, hash, source, updated_at) VALUES ('al', 'al-gone', ?1, 'embedded', '2026-11-24 23:42:38+01:00')",
            [STORE_HASH],
        )
        .unwrap();
    w.db().execute("INSERT INTO item_artwork (item_kind, item_id, hash, updated_at) VALUES ('ar', 'ar-Zed', '', '2026-11-24 23:42:38+01:00')", []).unwrap();
    for request in [
        format!("/rest/getCoverArt?{ALICE}"),
        format!("/rest/getCoverArt?{ALICE}&id="),
        format!("/rest/getCoverArt?{ALICE}&id=al-al-c&size=300"),
        format!("/rest/getCoverArt?{BOB}&id=al-al-b"),
        format!("/rest/getCoverArt?{ALICE}&id=al-al-gone"),
    ] {
        let (status, headers, body) = w.request(Request::get(&request).body(empty()).unwrap()).await;
        assert_eq!((status, body.as_slice()), (StatusCode::OK, &album[..]), "{request}");
        assert_eq!(headers[library::ANSWERED_HEADER], "rust");
        assert_eq!((headers["content-type"].to_str().unwrap(), headers["cache-control"].to_str().unwrap()), ("image/webp", "no-store"));
        assert!(headers.get("etag").is_none() && headers.get("last-modified").is_none(), "no validators");
    }
    // an artist's: small enough to go out with its length, as Go's server sends it
    let (_, headers, body) = w.cover("id=ar-ar-Zed", None).await;
    assert_eq!(body.as_slice(), &artist[..]);
    assert_eq!(headers["content-length"], artist.len().to_string().as_str());
    assert!(w.reached().is_empty(), "Navidrome saw nothing");
}

/// Album Blue in folder `a` (its cover.jpg, and disc2.png numbered for disc 2), under the library's root folder.
fn add_folders(w: &World, images: &str) {
    let db = w.db();
    db.execute("INSERT INTO folder (id, library_id, path, name, parent_id, num_audio_files) VALUES ('f-root', 1, '', '.', '', 0)", []).unwrap();
    db.execute(
        "INSERT INTO folder (id, library_id, path, name, parent_id, num_audio_files, image_files, images_updated_at) VALUES ('f-a', 1, '', 'a', 'f-root', 2, ?1, '2026-11-25 10:00:00+01:00')",
        [images],
    )
    .unwrap();
    db.execute("UPDATE album SET folder_ids = '[\"f-a\"]' WHERE id = 'al-b'", []).unwrap();
    db.execute("UPDATE media_file SET folder_id = 'f-a' WHERE album_id = 'al-b'", []).unwrap();
}

#[tokio::test]
async fn a_discs_cover_is_looked_for_as_navidrome_looks_for_it() {
    let (w, music, _data) = world_with_pictures().await;
    add_folders(&w, r#"["cover.jpg","disc2.png"]"#);
    std::fs::write(music.join("a").join("disc2.png"), PNG).unwrap();
    // disc 1: no file numbered for it, so the first match further down the priority: cover.jpg
    let (status, headers, body) = w.cover("id=dc-al-b:1", None).await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, JPEG));
    assert_eq!(headers[library::ANSWERED_HEADER], "rust");
    // validated by the newest of the album's times and its folders' image times, and by the priority
    let newest = chrono::DateTime::parse_from_rfc3339("2026-11-25T10:00:00+01:00").unwrap().timestamp_nanos_opt().unwrap();
    let key = format!("al-b:1|{newest}|disc*.*, cd*.*, cover.*, folder.*, front.*, discsubtitle, embedded");
    assert_eq!(headers["etag"], format!("\"{key}.0.false.q75\""));
    assert_eq!(headers["last-modified"], "Wed, 25 Nov 2026 09:00:00 GMT");
    assert_eq!(headers["cache-control"], "public, no-cache");
    // disc 2: its own numbered file
    let (_, headers, body) = w.cover("id=dc-al-b:2", None).await;
    assert_eq!((body.as_slice(), headers["content-type"].to_str().unwrap()), (PNG, "image/png"));
    // a song without a picture of its own shows its disc's
    assert_eq!(w.cover("id=mf-s-2", None).await.2, JPEG);
    // an album bob may not read: Navidrome's error
    let bob = w.request(Request::get(format!("/rest/getCoverArt?{BOB}&id=dc-al-b:1")).body(empty()).unwrap()).await;
    assert_eq!(String::from_utf8(bob.2).unwrap(), failed(70, "Artwork not found"));
    // an id without a disc's number
    let refused = failed(0, "Internal Server Error: invalid disc artwork id 'al-b': invalid disc artwork id");
    assert_eq!(String::from_utf8(w.cover("id=dc-al-b", None).await.2).unwrap(), refused);
    // an image that cannot be read: the next one
    std::fs::remove_file(music.join("a").join("disc2.png")).unwrap();
    assert_eq!(w.cover("id=dc-al-b:2", None).await.2, JPEG);
    assert!(w.reached().is_empty(), "Navidrome saw nothing");
}

#[tokio::test]
async fn a_disc_without_a_picture_shows_its_albums() {
    let options =
        |data: &Path| LibraryOptions { data_folder: data.to_string_lossy().into_owned(), disc_art_priority: "disc*.*".into(), ..LibraryOptions::default() };
    let data = std::env::temp_dir().join(format!("sonus-library-disc-{}-{}", std::process::id(), WORLDS.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&data).unwrap();
    let w = world_with(options(&data), true).await;
    // nothing matches the priority: the album's settled cover, under its own validator
    w.db().execute("UPDATE item_artwork SET source = 'embedded' WHERE item_id = 'al-b'", []).unwrap();
    let stored = data.join("artwork").join("hashed").join("90").join("46");
    std::fs::create_dir_all(&stored).unwrap();
    std::fs::write(stored.join(format!("{FOLDER_HASH}.jpg")), JPEG).unwrap();
    w.db().execute("INSERT OR IGNORE INTO artwork (hash, mime) VALUES (?1, 'image/jpeg')", [FOLDER_HASH]).unwrap();
    w.db().execute("INSERT OR REPLACE INTO item_artwork (item_kind, item_id, hash, source, updated_at) VALUES ('al', 'al-b', ?1, 'embedded', '2026-11-24 23:42:38.07+01:00')", [FOLDER_HASH]).unwrap();
    add_folders(&w, r#"["cover.jpg"]"#);
    let (status, headers, body) = w.cover(&format!("id=dc-al-b:1_{FOLDER_HASH}"), None).await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, JPEG));
    assert_eq!(headers["etag"], format!("\"{FOLDER_HASH}\""), "the album's picture, as it is");
    assert_eq!(headers["cache-control"], "public, max-age=31536000, immutable", "the hash the client asked for is the album picture's");
}

// ---------------------------------------------------------------- the Rust scanner's scan control (step 7e)

/// Scan control as the tests need it: a fixed status, the requests it was given.
#[derive(Default)]
struct StubScan {
    requests: Mutex<Vec<ScanRequest>>,
    scanning: std::sync::atomic::AtomicBool,
    events: std::sync::OnceLock<tokio::sync::broadcast::Sender<ScanEvent>>,
}

impl StubScan {
    fn now(&self) -> ScanStatus {
        ScanStatus {
            scanning: self.scanning.load(Ordering::Relaxed),
            count: 7,
            folder_count: 2,
            last_scan: Some("2026-12-01T10:00:00.5+01:00".into()),
            scan_type: Some(ScanKind::Quick),
            elapsed_ms: 1500,
            exact_elapsed_nanos: None,
            ..ScanStatus::default()
        }
    }
}

impl ScanController for StubScan {
    fn status(&self) -> BoxFuture<'_, Result<ScanStatus, ScanError>> {
        Box::pin(async move { Ok(self.now()) })
    }

    fn start(&self, request: ScanRequest) -> BoxFuture<'_, Result<ScanStatus, ScanError>> {
        Box::pin(async move {
            if request.targets.iter().any(|t| t.folder_path == "bad") {
                return Err(ScanError::InvalidTarget("not a clean folder".into()));
            }
            if self.scanning.swap(true, Ordering::Relaxed) {
                return Err(ScanError::AlreadyRunning);
            }
            self.requests.lock().unwrap().push(request);
            Ok(self.now())
        })
    }

    fn subscribe(&self) -> tokio::sync::broadcast::Receiver<ScanEvent> {
        self.events.get_or_init(|| tokio::sync::broadcast::channel(4).0).subscribe()
    }
}

async fn world_with_scan() -> (World, Arc<StubScan>) {
    let stub = Arc::new(StubScan::default());
    let w = world_full(LibraryOptions::default(), true, None, None, Some(stub.clone() as Arc<dyn ScanController>), "127.0.0.1/32", None).await;
    (w, stub)
}

/// A web session's token, as Navidrome signs it for its web UI's Subsonic calls.
fn session_token(w: &World, user_name: &str, audience: &str) -> String {
    let (id, epoch): (String, i64) =
        w.db().query_row("SELECT id, token_epoch FROM user WHERE user_name = ?1", [user_name], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    let now = chrono::Utc::now().timestamp();
    Signer::new(SESSION_SECRET.as_bytes()).sign(&Claims {
        issuer: "ND".into(),
        subject: user_name.into(),
        audience: vec![audience.into()],
        issued_at: now,
        expires_at: now + 3600,
        user_id: id,
        epoch,
        ..Claims::default()
    })
}

/// The scan methods signed with a web session (`jwt`, as Navidrome's own web UI signs them) or in a trusted proxy's
/// name: the Subsonic check leaves those to Navidrome, whose scanner would then run; with the Rust scanner they are
/// checked and answered here.
#[tokio::test]
async fn with_the_rust_scanner_a_web_sessions_or_a_proxys_scan_call_is_answered_here() {
    let (w, stub) = world_with_scan().await;
    let root: String = w.db().query_row("SELECT id FROM user WHERE user_name = 'root'", [], |r| r.get(0)).unwrap();
    database::grant_library(&w.db(), &root);
    let token = session_token(&w, "root", "subsonic");
    let (_, answer) = w.here(&format!("/rest/startScan?u=root&jwt={token}&v=1.16.1&c=test&f=json&target=1:Rock")).await;
    assert_eq!(answer["scanStatus"]["scanning"], true, "{answer}");
    assert_eq!(stub.requests.lock().unwrap().len(), 1);
    let (headers, body) = w.get(&format!("/rest/getScanStatus?u=root&jwt={token}&v=1.16.1&c=test")).await;
    assert_eq!(headers.get(library::ANSWERED_HEADER).map(|v| v.as_bytes()), Some(&b"rust"[..]), "XML too: {body}");
    assert!(body.contains("<scanStatus scanning=\"true\""), "{body}");
    // a token for another use, another user's, or none at all: Go's "wrong username or password"
    for query in [format!("u=root&jwt={}", session_token(&w, "root", "native")), format!("u=alice&jwt={token}"), "u=root&jwt=not.a.token".to_string()] {
        let (_, answer) = w.here(&format!("/rest/startScan?{query}&v=1.16.1&c=test&f=json")).await;
        assert_eq!(answer["error"]["code"], 40, "{query}: {answer}");
    }
    // a trusted proxy's user: answered here as that user (alice is no admin)
    let request = Request::get("/rest/startScan?v=1.16.1&c=test&f=json").header("Remote-User", "alice").body(empty()).unwrap();
    let (status, headers, body) = w.request(request).await;
    assert_eq!((status, headers.get(library::ANSWERED_HEADER).map(|v| v.as_bytes())), (StatusCode::OK, Some(&b"rust"[..])));
    assert!(String::from_utf8_lossy(&body).contains(r#""code":50"#), "{}", String::from_utf8_lossy(&body));
    assert_eq!(stub.requests.lock().unwrap().len(), 1);
    assert!(!w.reached().iter().any(|t| t.contains("Scan")), "nothing of it reached Navidrome: {:?}", w.reached());
}

/// The web session's and the proxy's scan calls as Navidrome's middlewares read them: a form post's parameters, `v`
/// and `c` required of a proxy's request (error 10), the player registered under the name as the request gives it.
#[tokio::test]
async fn a_web_sessions_or_a_proxys_scan_call_is_read_as_navidromes_middlewares_read_it() {
    let (w, stub) = world_with_scan().await;
    let root: String = w.db().query_row("SELECT id FROM user WHERE user_name = 'root'", [], |r| r.get(0)).unwrap();
    database::grant_library(&w.db(), &root);
    let token = session_token(&w, "root", "subsonic");
    let form = |body: String, user: Option<&str>| {
        let mut request = Request::post("/rest/startScan.view?f=json").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(user) = user {
            request = request.header("Remote-User", user);
        }
        request.body(full(body)).unwrap()
    };
    let json = |body: &[u8]| -> Value { serde_json::from_slice::<Value>(body).unwrap()["subsonic-response"].clone() };

    // a web session's sign-in in a form post, the name as typed (`ROOT`): the scan, and the player cookie under that name
    let (status, headers, body) = w.request(form(format!("u=ROOT&jwt={token}&v=1.16.1&c=test&fullScan=on"), None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["scanStatus"]["scanning"], true, "{}", String::from_utf8_lossy(&body));
    let cookies: Vec<_> = headers.get_all(header::SET_COOKIE).iter().map(|v| v.to_str().unwrap().to_string()).collect();
    assert!(cookies.iter().any(|c| c.starts_with("nd-player-524f4f54=")), "named after ROOT: {cookies:?}");
    assert_eq!(stub.requests.lock().unwrap()[0].kind, ScanKind::Full, "fullScan=on is true to Go's BoolOr");
    stub.scanning.store(false, Ordering::Relaxed);

    // a proxy's request without `c`: Navidrome's checkRequiredParameters
    let (_, _, body) = w.request(form("v=1.16.1".into(), Some("root"))).await;
    assert_eq!((json(&body)["error"]["code"].as_i64(), json(&body)["error"]["message"].as_str()), (Some(10), Some("missing parameter: 'c'")));
    // ...and with them, in the form: the one library's root alone is the whole library (startScan's special case)
    let (_, _, body) = w.request(form("v=1.16.1&c=test&target=1:".into(), Some("root"))).await;
    assert_eq!(json(&body)["scanStatus"]["scanning"], true, "{}", String::from_utf8_lossy(&body));
    {
        let requests = stub.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!((requests[1].kind, requests[1].targets.as_slice()), (ScanKind::Quick, &[][..]));
    }
    assert!(!w.reached().iter().any(|t| t.contains("Scan")), "nothing of it reached Navidrome: {:?}", w.reached());
}

#[tokio::test]
async fn a_scan_call_go_cannot_read_gets_gos_own_words() {
    let (w, stub) = world_with_scan().await;
    let answer = |status: StatusCode, body: &[u8]| -> (StatusCode, Option<i64>, String) {
        let json: Value = serde_json::from_slice::<Value>(body).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(body)));
        let error = &json["subsonic-response"]["error"];
        (status, error["code"].as_i64(), error["message"].as_str().unwrap_or_default().to_string())
    };
    let post = |target: &str, form: &str, user: Option<&str>| {
        let mut request = Request::post(target).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(user) = user {
            request = request.header("Remote-User", user);
        }
        request.body(full(form.to_string())).unwrap()
    };

    // the query: the bad pair is left out of what `f` is read from (JSON here), and ParseQuery's error is the answer
    let (headers, body) = w.get(&format!("/rest/startScan?{ADMIN}&x=%zz")).await;
    assert_eq!(answer(StatusCode::OK, body.as_bytes()), (StatusCode::OK, Some(0), r#"invalid URL escape "%zz""#.to_string()));
    assert!(headers.get(header::CONTENT_TYPE).unwrap().to_str().unwrap().contains("json"));
    let (_, body) = w.get(&format!("/rest/getScanStatus?{ADMIN}&a;b")).await;
    assert_eq!(answer(StatusCode::OK, body.as_bytes()).2, "invalid semicolon separator in query");
    // ...XML when `f` is in the bad pair itself
    let (_, body) = w.get("/rest/startScan?u=root&p=toor&v=1.16.1&c=test&f=json%zz").await;
    assert!(body.contains(r#"<error code="0" message="invalid URL escape &#34;%zz&#34;">"#), "{body}");

    // the form's error before the query's
    let (status, _, body) = w.request(post("/rest/startScan.view?f=json&y=%zz", &format!("{ADMIN}&x=%qq"), None)).await;
    assert_eq!(answer(status, &body), (StatusCode::OK, Some(0), r#"invalid URL escape "%qq""#.to_string()));
    let (status, _, body) = w.request(post("/rest/startScan.view?f=json&y=%zz", ADMIN, None)).await;
    assert_eq!(answer(status, &body).2, r#"invalid URL escape "%zz""#, "a good form, a bad query");
    // a trusted proxy's call, as read for it
    let (status, _, body) = w.request(post("/rest/startScan.view?f=json", "v=1.16.1&c=test&x=%4", Some("root"))).await;
    assert_eq!(answer(status, &body).2, r#"invalid URL escape "%4""#);

    assert!(stub.requests.lock().unwrap().is_empty(), "no scan started");
    assert!(!w.reached().iter().any(|t| t.contains("Scan")), "nothing of it reached Navidrome: {:?}", w.reached());
}

#[tokio::test]
async fn with_the_rust_scanner_the_scan_methods_are_answered_here_in_every_format() {
    let (w, stub) = world_with_scan().await;
    let (_, answer) = w.here(&format!("/rest/getScanStatus?{ALICE}")).await;
    assert_eq!(
        answer["scanStatus"],
        serde_json::json!({ "scanning": false, "count": 7, "folderCount": 2, "lastScan": "2026-12-01T10:00:00.5+01:00", "scanType": "quick", "elapsedTime": 1_500_000_000i64 })
    );
    // XML (no `f`): answered here too, never by Navidrome, whose scanner must not run beside this one
    let (headers, body) = w.get("/rest/getScanStatus?u=alice&p=sesame&v=1.16.1&c=test").await;
    assert_eq!(headers.get(library::ANSWERED_HEADER).map(|v| v.as_bytes()), Some(&b"rust"[..]), "{body}");
    assert!(body.starts_with("<subsonic-response xmlns=\"http://subsonic.org/restapi\" status=\"ok\""), "{body}");
    assert!(body.contains(r#"<scanStatus scanning="false" count="7" folderCount="2" lastScan="2026-12-01T10:00:00.5+01:00" scanType="quick" elapsedTime="1500000000"></scanStatus>"#), "{body}");

    // startScan: admins only
    let (_, answer) = w.here(&format!("/rest/startScan?{ALICE}")).await;
    assert_eq!(answer["error"]["code"], 50);
    assert!(stub.requests.lock().unwrap().is_empty());
    // a target in a library the admin may not see
    let (_, answer) = w.here(&format!("/rest/startScan?{ADMIN}&target=1:Rock")).await;
    assert_eq!((answer["error"]["code"].as_i64(), answer["error"]["message"].as_str()), (Some(70), Some("Library with ID 1 not found")));
    let root: String = w.db().query_row("SELECT id FROM user WHERE user_name = 'root'", [], |r| r.get(0)).unwrap();
    database::grant_library(&w.db(), &root);
    let (_, answer) = w.here(&format!("/rest/startScan?{ADMIN}&target=1:bad")).await;
    assert_eq!((answer["error"]["code"].as_i64(), answer["error"]["message"].as_str()), (Some(0), Some("Invalid target parameter: not a clean folder")));
    let (_, answer) = w.here(&format!("/rest/startScan?{ADMIN}&target=x")).await;
    assert_eq!(answer["error"]["code"], 0, "Go's ParseTargets refuses it: {answer}");
    let (_, answer) = w.here(&format!("/rest/startScan?{ADMIN}&fullScan=true&target=1:Rock&target=1:Jazz")).await;
    assert_eq!(answer["scanStatus"]["scanning"], true);
    {
        let requests = stub.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].kind, ScanKind::Full);
        assert_eq!(
            requests[0].targets,
            vec![ScanTarget { library_id: 1, folder_path: "Rock".into() }, ScanTarget { library_id: 1, folder_path: "Jazz".into() }]
        );
        assert_eq!(requests[0].requested_by.as_deref(), Some("root"));
    }
    // a scan already running: its status, no error (Go starts its scan in the background and only logs that it ran)
    let (_, answer) = w.here(&format!("/rest/startScan?{ADMIN}")).await;
    assert_eq!(answer["scanStatus"]["scanning"], true);
    assert_eq!(stub.requests.lock().unwrap().len(), 1);
    assert!(!w.reached().iter().any(|t| t.contains("Scan")), "{:?}", w.reached());
}

#[tokio::test]
async fn with_the_rust_scanner_navidromes_own_scan_triggers_are_refused() {
    let (w, _stub) = world_with_scan().await;
    for (method, target) in
        [("POST", "/api/library"), ("PUT", "/api/library/1"), ("DELETE", "/api/library/1"), ("DELETE", "/api/missing"), ("DELETE", "/api/missing?id=x")]
    {
        let request = Request::builder().method(method).uri(target).body(full("{}")).unwrap();
        let (status, _, body) = w.request(request).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {target}");
        assert!(String::from_utf8_lossy(&body).contains("Sonus scanner"));
    }
    assert!(w.reached().is_empty(), "nothing reached Navidrome: {:?}", w.reached());
    // reading them is Navidrome's, as before
    let (status, _, body) = w.request(Request::get("/api/library").body(empty()).unwrap()).await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, &b"from navidrome"[..]));
}

#[tokio::test]
async fn with_navidromes_scanner_its_scan_methods_stay_its_own() {
    let w = world().await;
    w.navidromes(&format!("/rest/getScanStatus?{ALICE}")).await;
    w.navidromes(&format!("/rest/startScan?{ADMIN}")).await;
    let request = Request::builder().method("POST").uri("/api/library").body(full("{}")).unwrap();
    let (status, _, _) = w.request(request).await;
    assert_eq!(status, StatusCode::OK, "Navidrome's to answer");
}

#[tokio::test]
async fn a_user_is_told_about_themself() {
    let w = world().await;
    let roles = |admin: bool, cover: bool| {
        format!(
            "\"scrobblingEnabled\":true,\"adminRole\":{admin},\"settingsRole\":false,\"downloadRole\":true,\"uploadRole\":false,\"playlistRole\":false,\"coverArtRole\":{cover},\
             \"commentRole\":false,\"podcastRole\":false,\"streamRole\":true,\"jukeboxRole\":false,\"shareRole\":true,\"videoConversionRole\":false"
        )
    };
    w.db().execute("UPDATE user SET email = 'alice@example.org' WHERE user_name = 'alice'", []).unwrap();
    assert_eq!(
        w.get(&format!("/rest/getUser?{ALICE}&username=ALICE")).await.1,
        format!("{OK},\"user\":{{\"username\":\"alice\",\"email\":\"alice@example.org\",{},\"folder\":[1]}}}}}}", roles(false, true))
    );
    w.db().execute("UPDATE user SET email = '' WHERE user_name = 'root'", []).unwrap();
    assert_eq!(w.get(&format!("/rest/getUser?{ADMIN}&username=root")).await.1, format!("{OK},\"user\":{{\"username\":\"root\",{}}}}}}}", roles(true, true)));
    assert_eq!(w.get(&format!("/rest/getUser?{ADMIN}&username=alice")).await.1, failed(50, "User is not authorized for the given operation"));
    assert_eq!(w.get(&format!("/rest/getUser?{ALICE}")).await.1, failed(10, "missing parameter: 'username'"));
}

/// The links between songs and artists the scanner writes, two artists, and playlists (`add_lists`).
async fn world_with_likeness() -> World {
    let w = world_with_lists().await;
    w.db()
        .execute_batch(
            "CREATE TABLE media_file_artists (media_file_id varchar not null, artist_id varchar not null, role varchar default '' not null,
               sub_role varchar default '' not null, unique (artist_id, media_file_id, role, sub_role));
             INSERT INTO media_file_artists (media_file_id, artist_id, role) SELECT id, artist_id, 'artist' FROM media_file;
             INSERT INTO media_file_artists (media_file_id, artist_id, role) SELECT id, album_artist_id, 'albumartist' FROM media_file;
             DELETE FROM media_file WHERE id = 's-x';",
        )
        .unwrap();
    // Zed's songs: one in a playlist with s-1, one that shares nothing with anything
    for (id, title) in [("z-1", "Near"), ("z-2", "Far"), ("z-3", "Gone")] {
        add_song(&w.db(), id, title, "al-2", 1, "mp3");
    }
    w.db()
        .execute_batch(
            "INSERT INTO playlist_tracks (id, playlist_id, media_file_id) VALUES (4, 'pl-own', 'z-1'), (1, 'pl-secret', 's-1'), (2, 'pl-secret', 'z-2');
             INSERT INTO media_file_artists (media_file_id, artist_id, role) SELECT id, artist_id, 'artist' FROM media_file WHERE id LIKE 'z-%';
             INSERT INTO playlist_tracks (id, playlist_id, media_file_id) VALUES (5, 'pl-own', 'z-3');
             UPDATE media_file SET missing = 1 WHERE id = 'z-3';",
        )
        .unwrap();
    w
}

#[tokio::test]
async fn songs_like_a_song_come_from_the_library() {
    let w = world_with_likeness().await;
    let like = async |who: &str, rest: &str| {
        let answer = w.here(&format!("/rest/getSimilarSongs2?{who}&{rest}")).await.1;
        let mut found: Vec<String> = ids(&answer["similarSongs2"]["song"]).into_iter().map(str::to_string).collect();
        found.sort();
        found
    };
    // s-1: Abe's other songs, and what shares a playlist alice may see with it; not itself, not a missing song, not
    // what only a playlist she may not see has
    for _ in 0..5 {
        assert_eq!(like(ALICE, "id=s-1&count=50").await, ["s-2", "s-3", "z-1"]);
    }
    // an admin sees every playlist
    assert_eq!(like(ADMIN, "id=s-1").await, ["s-2", "s-3", "z-1", "z-2"]);
    assert_eq!(like(ALICE, "id=s-1&count=2").await.len(), 2);
    assert!(like(ALICE, "id=s-1&count=0").await.is_empty());
    assert!(like(ALICE, "id=s-1&count=-1").await.is_empty());
    // a genre alone
    w.db()
        .execute_batch(
            "DELETE FROM playlist_tracks; INSERT OR IGNORE INTO media_file_tags (media_file_id, tag_id) VALUES ('s-1', 'g-rock'), ('z-2', 'g-rock');",
        )
        .unwrap();
    assert_eq!(like(ALICE, "id=s-1").await, ["s-2", "s-3", "z-2"]);
    // an album, an artist, a playlist: by their songs, which are left out
    assert_eq!(like(ALICE, "id=al-b").await, ["s-3", "z-2"]);
    assert_eq!(like(ALICE, "id=ar-Zed").await, ["s-1"], "z-1 and z-2 stand for Zed; z-2 shares a genre with s-1");
    // a song that shares nothing: songs from the whole library
    w.db().execute_batch("DELETE FROM media_file_tags; DELETE FROM media_file_artists;").unwrap();
    assert_eq!(like(ALICE, "id=z-1").await, ["s-1", "s-2", "s-3", "z-2"]);
    // whose it is not
    assert_eq!(w.get(&format!("/rest/getSimilarSongs2?{ALICE}&id=nope")).await.1, failed(70, "data not found"));
    assert_eq!(w.get(&format!("/rest/getSimilarSongs2?{BOB}&id=s-1")).await.1, failed(70, "data not found"), "not a song bob may see");
    assert_eq!(w.get(&format!("/rest/getSimilarSongs2?{ALICE}&id=pl-secret")).await.1, failed(70, "data not found"), "not a playlist alice may see");
    assert_eq!(w.get(&format!("/rest/getSimilarSongs2?{ALICE}")).await.1, failed(10, "missing parameter: 'id'"));
}

/// A stand-in for Deezer's three addresses: what was asked, and whether it is over its quota.
struct FakeDeezer {
    asked: Arc<Mutex<Vec<String>>>,
    broken: Arc<std::sync::atomic::AtomicBool>,
    at: Hosts,
}

async fn fake_deezer() -> FakeDeezer {
    use base64::Engine;
    let (asked, broken) = (Arc::new(Mutex::new(Vec::new())), Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let (record, over) = (asked.clone(), broken.clone());
    let server = upstream(move |req: Request<Incoming>| {
        let (record, over) = (record.clone(), over.clone());
        async move {
            let (parts, body) = req.into_parts();
            let target = parts.uri.path_and_query().map(|p| p.to_string()).unwrap_or_default();
            let header = |name: header::HeaderName| parts.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            let body = body_bytes(body).await;
            record.lock().unwrap().push(format!("{target} {} {}", header(header::ACCEPT_LANGUAGE), header(header::AUTHORIZATION)));
            if target.starts_with("/search/artist?q=Slow&") {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            let answer = if over.load(Ordering::Relaxed) {
                r#"{"error":{"type":"Exception","message":"Quota limit exceeded","code":4}}"#.to_string()
            } else if target.starts_with("/search/artist?q=Zed&") {
                r#"{"data":[{"id":7,"name":"Zed Tribute","nb_fan":900},{"id":42,"name":"ZED","nb_fan":3}],"total":2}"#.to_string()
            } else if target.starts_with("/search/artist?q=Odd&") {
                r#"{"data":[{"id":13,"name":"Odd","nb_fan":1}],"total":1}"#.to_string()
            } else if target.starts_with("/search/artist?q=Bad&") {
                r#"{"error":{"type":"ParameterException","message":"Wrong parameter","code":500}}"#.to_string()
            } else if target.starts_with("/search/artist") {
                r#"{"data":[],"total":0}"#.to_string()
            } else if target.starts_with("/login/anonymous") {
                let claims = format!(r#"{{"exp":{}}}"#, chrono::Utc::now().timestamp() + 600);
                format!(r#"{{"jwt":"h.{}.s"}}"#, base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims))
            } else {
                let asked: Value = serde_json::from_slice(&body).unwrap();
                if asked["variables"]["artistId"] == "13" {
                    return Response::new(full(r#"{"data":{"artist":null},"errors":[{"message":"Artist not found"}]}"#));
                }
                assert_eq!(asked["variables"]["artistId"], "42", "the artist of that name");
                let full = if header(header::ACCEPT_LANGUAGE) == "en" { "<p>Zed is a <b>band</b> &amp; more.</p>" } else { "" };
                serde_json::json!({ "data": { "artist": { "bio": { "full": full } } } }).to_string()
            };
            Response::new(full(answer))
        }
    })
    .await;
    let at = format!("http://{server}");
    FakeDeezer { asked, broken, at: Hosts { api: at.clone(), auth: at.clone(), pipe: at, pictures: None } }
}

#[tokio::test]
async fn an_artists_biography_is_asked_for_once_and_kept() {
    let fake = fake_deezer().await;
    let deezer = Deezer::new(fake.at.clone(), vec!["zh".into(), "en".into()]).with_pace(Duration::ZERO);
    let w = world_full(LibraryOptions::default(), true, None, None, None, "", Some(deezer)).await;
    add_lists(&w.db());
    let asked = || std::mem::take(&mut *fake.asked.lock().unwrap());
    let info = async |id: &str| w.here(&format!("/rest/getArtistInfo2?{ALICE}&id={id}")).await.1["artistInfo2"].clone();
    let column = |what: &str| -> Option<String> { w.db().query_row(&format!("SELECT {what} FROM artist WHERE id = 'ar-Zed'"), [], |r| r.get(0)).unwrap() };

    // the first look waits for the answer: the name searched for, a token, the languages in order
    assert_eq!(info("ar-Zed").await, serde_json::json!({ "biography": "Zed is a band & more." }));
    let first = asked();
    assert_eq!(first.len(), 4, "{first:?}");
    assert!(first[0].starts_with("/search/artist?q=Zed&order=RANKING&limit=50 "), "{first:?}");
    assert!(first[1].starts_with("/login/anonymous?"));
    assert!(first[2].starts_with("/api zh Bearer h.") && first[3].starts_with("/api en Bearer h."), "{first:?}");
    // kept: nothing more is asked, whether by the artist, an album or a song of theirs
    for id in ["ar-Zed", "al-2", "s-x"] {
        assert_eq!(info(id).await["biography"], "Zed is a band & more.", "{id}");
    }
    assert!(asked().is_empty());
    // a day later the stored one is answered, and Deezer asked again behind it (the token is still good)
    w.db().execute("UPDATE artist SET biography = 'Old.', external_info_updated_at = '2026-01-01 10:00:00+01:00' WHERE id = 'ar-Zed'", []).unwrap();
    assert_eq!(info("ar-Zed").await["biography"], "Old.");
    within("the new biography", async {
        while column("biography").as_deref() != Some("Zed is a band & more.") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert_eq!(asked().len(), 3);
    // an artist Deezer does not know: noted, so it is not asked at every look
    assert_eq!(info("ar-Abe").await, nothing());
    assert_eq!(info("ar-Abe").await, nothing());
    assert_eq!(asked().len(), 1);
    // one Deezer answers about with an error of its own: noted like one it does not know, and others are still asked about
    for name in ["Odd", "Bad", "Slow"] {
        w.db().execute("INSERT INTO artist (id, name, order_artist_name) VALUES ('ar-' || ?1, ?1, lower(?1))", [name]).unwrap();
        w.db().execute("INSERT INTO library_artist (library_id, artist_id, stats) VALUES (1, 'ar-' || ?1, '{}')", [name]).unwrap();
    }
    assert_eq!(info("ar-Odd").await, nothing());
    assert_eq!(asked().len(), 3, "the search and both languages");
    assert_eq!(info("ar-Bad").await, nothing());
    assert_eq!(asked().len(), 1);
    for id in ["ar-Odd", "ar-Bad"] {
        assert_eq!(info(id).await, nothing());
    }
    assert!(asked().is_empty());
    // two who look at the same new artist wait for the same answer
    let started = std::time::Instant::now();
    let (_, late) = tokio::join!(info("ar-Slow"), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        info("ar-Slow").await;
        started.elapsed()
    });
    assert!(late >= Duration::from_millis(300), "the second waited too: {late:?}");
    assert_eq!(asked().len(), 1);
    // over the quota: what is stored stays, its time too, and Deezer is left alone for a while
    fake.broken.store(true, Ordering::Relaxed);
    w.db().execute("UPDATE artist SET external_info_updated_at = NULL WHERE id IN ('ar-Zed', 'ar-Abe')", []).unwrap();
    assert_eq!(info("ar-Zed").await["biography"], "Zed is a band & more.");
    assert_eq!(column("external_info_updated_at"), None);
    assert_eq!(info("ar-Abe").await, nothing());
    assert_eq!(asked().len(), 1);
}

#[tokio::test]
async fn an_artists_page_shows_what_is_stored() {
    // without outside services nothing is asked
    let w = world_with_lists().await;
    w.db()
        .execute_batch(
            "UPDATE artist SET biography = 'A <b>band</b>.', external_url = 'https://example.org/abe', mbz_artist_id = 'mbz-1',
               similar_artists = '[{\"name\":\"Nobody here\"},{\"id\":\"ar-gone\",\"name\":\"Gone\"},{\"id\":\"ar-Zed\",\"name\":\"Zed\"}]' WHERE id = 'ar-Abe';
             INSERT INTO artist (id, name) VALUES ('ar-va', 'Various Artists');",
        )
        .unwrap();
    let info = w.here(&format!("/rest/getArtistInfo2?{ALICE}&id=ar-Abe")).await.1["artistInfo2"].clone();
    assert_eq!(
        (&info["biography"], &info["musicBrainzId"], &info["lastFmUrl"]),
        (&"A <b>band</b>.".into(), &"mbz-1".into(), &"https://example.org/abe".into())
    );
    assert_eq!(ids(&info["similarArtist"]), ["ar-Zed"], "those in the library");
    assert_eq!(info["similarArtist"][0]["albumCount"], 2);
    assert!(info.get("largeImageUrl").is_none(), "no links to pictures nobody opens");
    assert!(w.here(&format!("/rest/getArtistInfo2?{ALICE}&id=ar-Abe&count=0")).await.1["artistInfo2"].get("similarArtist").is_none());
    assert_eq!(w.get(&format!("/rest/getArtistInfo2?{ALICE}&id=nope")).await.1, failed(70, "data not found"));
    assert_eq!(w.get(&format!("/rest/getArtistInfo2?{ALICE}")).await.1, failed(10, "missing parameter: 'id'"));
    let asked_at: Option<String> = w.db().query_row("SELECT external_info_updated_at FROM artist WHERE id = 'ar-Zed'", [], |r| r.get(0)).unwrap();
    assert_eq!(asked_at, None);
}

#[tokio::test]
async fn a_smart_playlist_is_filled_anew_when_its_owner_reads_it() {
    let w = world_with_likeness().await;
    let rules = |id: &str, rules: &str| {
        w.db().execute("UPDATE playlist SET rules = ?2, evaluated_at = NULL WHERE id = ?1", (id, rules)).unwrap();
    };
    let songs = async |who: &str, id: &str| {
        let playlist = w.here(&format!("/rest/getPlaylist?{who}&id={id}")).await.1["playlist"].clone();
        ids(&playlist["entry"]).into_iter().map(str::to_string).collect::<Vec<_>>()
    };
    let stored = |id: &str| -> Vec<String> {
        let db = w.db();
        let mut statement = db.prepare("SELECT media_file_id FROM playlist_tracks WHERE playlist_id = ?1 ORDER BY id").unwrap();
        statement.query_map([id], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };

    // the owner's read writes the songs, the counters and the time; for anybody else it stays as it was
    rules("pl-smart", r#"{"all":[{"is":{"filetype":"mp3"}}],"sort":"title","order":"desc"}"#);
    assert_eq!(songs(ALICE, "pl-smart").await, ["s-1"], "alice does not fill root's");
    assert_eq!(songs(ADMIN, "pl-smart").await, ["s-2", "z-1", "z-2"]);
    assert_eq!(stored("pl-smart"), ["s-2", "z-1", "z-3", "z-2"], "a missing song is one of them, and not shown");
    let (count, same): (i64, bool) =
        w.db().query_row("SELECT song_count, evaluated_at = updated_at FROM playlist WHERE id = 'pl-smart'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((count, same), (4, true));
    assert_eq!(songs(ALICE, "pl-smart").await, ["s-2", "z-1", "z-2"]);

    // not again before the delay is over (5 s, or the playlist's own)
    w.db().execute_batch("UPDATE media_file SET suffix = 'flac' WHERE id = 'z-1'").unwrap();
    assert_eq!(songs(ADMIN, "pl-smart").await, ["s-2", "z-1", "z-2"]);
    w.db().execute_batch("UPDATE playlist SET evaluated_at = '2026-01-01 10:00:00+01:00' WHERE id = 'pl-smart'").unwrap();
    assert_eq!(songs(ADMIN, "pl-smart").await, ["s-2", "z-2"]);
    let hour = format!("{}", (chrono::Utc::now() - chrono::TimeDelta::minutes(30)).format("%Y-%m-%d %H:%M:%S+00:00"));
    w.db()
        .execute(r#"UPDATE playlist SET rules = '{"all":[{"is":{"filetype":"flac"}}],"refreshDelay":"1h"}', evaluated_at = ?1 WHERE id = 'pl-smart'"#, [&hour])
        .unwrap();
    assert_eq!(songs(ADMIN, "pl-smart").await, ["s-2", "z-2"], "half an hour old, good for an hour");
    let until = w.here(&format!("/rest/getPlaylists?{ADMIN}")).await.1["playlists"]["playlist"][0]["validUntil"].clone();
    assert!(until.as_str().unwrap() > chrono::Utc::now().format("%Y-%m-%dT%H").to_string().as_str(), "{until}");

    // rules that cannot be followed: the songs it had, not none
    for wrong in [
        r#"{"all":[{"is":{"nonsense":1}}]}"#,
        r#"{"all":[{"gt":{"title":null}}]}"#,
        r#"{"all":[{"inTheRange":{"year":[1]}}]}"#,
        r#"{"all":[{"is":{"filetype":{"a":1}}}]}"#,
        r#"{"all":[{"inTheLast":{"dateadded":"' OR 1=1"}}]}"#,
    ] {
        rules("pl-smart", wrong);
        assert_eq!(songs(ADMIN, "pl-smart").await, ["s-2", "z-2"], "{wrong}");
    }
    // values are values, whatever they look like
    for harmless in [
        r#"{"all":[{"is":{"title":"x' OR '1'='1"}}]}"#,
        r#"{"any":[{"contains":{"artist":"%' OR 1=1 --"}}]}"#,
        r#"{"all":[{"inPlaylist":{"id":"') OR 1=1 --"}}]}"#,
    ] {
        rules("pl-smart", harmless);
        assert!(songs(ADMIN, "pl-smart").await.is_empty(), "{harmless}");
    }

    // one that names others: a smart one is filled first, and only playlists the user may see count
    w.db()
        .execute_batch(
            "INSERT INTO playlist (id, name, owner_id, rules) VALUES ('pl-child', 'Child', 'id-alice', '{\"all\":[{\"is\":{\"title\":\"Near\"}}]}'),
               ('pl-parent', 'Parent', 'id-alice', '{\"any\":[{\"inPlaylist\":{\"id\":\"pl-child\"}},{\"inPlaylist\":{\"id\":\"pl-shared\"}},{\"inPlaylist\":{\"id\":\"pl-secret\"}}],\"sort\":\"title\"}'),
               ('pl-round', 'Round', 'id-alice', '{\"any\":[{\"inPlaylist\":{\"id\":\"pl-round\"}},{\"is\":{\"loved\":true}}]}');",
        )
        .unwrap();
    assert_eq!(songs(ALICE, "pl-parent").await, ["z-1", "s-3"], "root's private playlist is not alice's to look into");
    assert_eq!(stored("pl-child"), ["z-1"]);
    assert_eq!(songs(ALICE, "pl-round").await, ["s-1"], "one that names itself ends");
    // tags, roles, limits
    w.db().execute_batch("UPDATE playlist SET owner_id = 'id-alice', evaluated_at = NULL WHERE id = 'pl-smart'").unwrap();
    for (what, expected) in [
        (r#"{"all":[{"is":{"genre":"Rock"}},{"isNot":{"artist":"Zed"}}],"sort":"title"}"#, vec!["s-1", "s-3", "s-2"]),
        (r#"{"all":[{"is":{"artist":"Zed"}}],"sort":"title","limit":1,"offset":2}"#, vec!["z-1"]),
        (r#"{"all":[{"gt":{"duration":0}}],"sort":"-title","limitPercent":34}"#, vec!["s-2", "s-3"]),
        (r#"{"all":[{"gt":{"playcount":2}}]}"#, vec!["s-1"]),
        (r#"{"all":[{"lt":{"playcount":2}},{"is":{"loved":false}}],"sort":"title"}"#, vec!["z-2", "z-1", "s-3", "s-2"]),
    ] {
        rules("pl-smart", what);
        assert_eq!(songs(ALICE, "pl-smart").await, expected, "{what}");
    }
}

#[tokio::test]
async fn a_smart_playlist_is_made_tried_out_and_changed_by_its_owner() {
    let w = world_with_likeness().await;
    let q = |text: &str| text.bytes().map(|b| format!("%{b:02x}")).collect::<String>();
    let raw = async |who: &str, method: &str, rest: &str| w.get(&format!("/rest/{method}?{who}&{rest}")).await.1;
    let ask = async |who: &str, method: &str, rest: &str| w.here(&format!("/rest/{method}?{who}&{rest}")).await.1;
    let songs = |id: &str| tracks(&w.db(), id).into_iter().map(|(_, song)| song).collect::<Vec<_>>();
    let mp3 = r#"{"all":[{"is":{"filetype":"mp3"}}],"sort":"title","order":"desc"}"#;

    // tried out: nothing is written; a missing song is not counted
    let before: i64 = w.db().query_row("SELECT count(*) FROM playlist", [], |r| r.get(0)).unwrap();
    let tried = ask(ALICE, "previewSonusSmartPlaylist", &format!("rules={}", q(mp3))).await["sonusSmartPreview"].clone();
    assert_eq!((&tried["songCount"], &tried["songId"]), (&3.into(), &serde_json::json!(["s-2", "z-1", "z-2"])));
    assert!(tried["duration"].as_i64().unwrap() > 0);
    assert_eq!(w.db().query_row("SELECT count(*) FROM playlist", [], |r| r.get::<_, i64>(0)).unwrap(), before);

    // made: the rules as Go writes them, the songs at once
    let made =
        ask(ALICE, "saveSonusSmartPlaylist", &format!("name={}&comment=c&rules={}", q(" A & B "), q(&mp3.replace(':', " : ")))).await["sonusSmartPlaylist"]
            .clone();
    let id = made["id"].as_str().unwrap().to_string();
    assert_eq!((&made["name"], &made["comment"], &made["public"], &made["owner"]), (&"A & B".into(), &"c".into(), &false.into(), &"alice".into()));
    assert_eq!((&made["rules"], &made["editable"], made.get("readOnly"), made.get("problem")), (&mp3.into(), &true.into(), None, None));
    assert_eq!(songs(&id), ["s-2", "z-1", "z-3", "z-2"]);
    let (count, filled): (i64, bool) =
        w.db().query_row("SELECT song_count, evaluated_at = updated_at FROM playlist WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((count, filled), (4, true));
    assert!(queued(&w.db(), &id), "a cover is asked for");
    let list = w.here(&format!("/rest/getPlaylist?{ALICE}&id={id}")).await.1["playlist"].clone();
    assert_eq!(ids(&list["entry"]), ["s-2", "z-1", "z-2"]);

    // changed: what is not given stays; the songs follow
    let flac = r#"{"any":[{"is":{"filetype":"flac"}}],"sort":"title"}"#;
    let changed = ask(ALICE, "saveSonusSmartPlaylist", &format!("id={id}&public=true&rules={}", q(flac))).await["sonusSmartPlaylist"].clone();
    assert_eq!((&changed["id"], &changed["name"], &changed["public"], &changed["rules"]), (&id.as_str().into(), &"A & B".into(), &true.into(), &flac.into()));
    let now = songs(&id);
    assert!(!now.is_empty() && !now.contains(&"s-2".to_string()), "{now:?}");
    // a playlist holds nothing while it is filled: one that names itself
    let itself = format!(r#"{{"any":[{{"inPlaylist":{{"id":"{id}"}}}},{{"is":{{"title":"Near"}}}}]}}"#);
    assert_eq!(
        ask(ALICE, "previewSonusSmartPlaylist", &format!("id={id}&rules={}", q(&itself))).await["sonusSmartPreview"]["songId"],
        serde_json::json!(["z-1"])
    );

    // refused, with nothing changed: rules nobody can follow, and too long ones
    for (rules, why) in [
        (r#"{"all":[{"is":{"nonsense":1}}]}"#, r#"the rules cannot be followed: there is no field \"nonsense\""#),
        (r#"{"all":[]}"#, "the rules cannot be followed: invalid criteria json. missing rules (key 'all' or 'any')"),
    ] {
        for method in ["previewSonusSmartPlaylist", "saveSonusSmartPlaylist"] {
            assert_eq!(raw(ALICE, method, &format!("id={id}&name=x&rules={}", q(rules))).await, failed(0, why));
        }
    }
    let long = format!(r#"{{"all":[{{"is":{{"title":"{}"}}}}]}}"#, "x".repeat(110_000));
    let form = |body: String| {
        Request::post(format!("/rest/saveSonusSmartPlaylist?{ALICE}"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(full(body))
            .unwrap()
    };
    let (_, _, body) = w.request(form(format!("id={id}&rules={}", q(&long)))).await;
    assert_eq!(String::from_utf8(body).unwrap(), failed(0, "'rules' is longer than 102400 bytes"));
    assert_eq!(songs(&id), now);
    let kept: (String, String) = w
        .db()
        .query_row("SELECT name, cast(rules AS TEXT) FROM playlist WHERE id = ?1 AND typeof(rules) = 'blob'", [&id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(kept, ("A & B".into(), flac.into()));
    assert_eq!(raw(ALICE, "saveSonusSmartPlaylist", &format!("rules={}", q(flac))).await, failed(10, "missing parameter: 'name'"));
    assert_eq!(raw(ALICE, "saveSonusSmartPlaylist", "name=x").await, failed(10, "missing parameter: 'rules'"));
    assert_eq!(raw(ALICE, "getSonusSmartPlaylist", "").await, failed(10, "missing parameter: 'id'"));

    // nobody else's: alice's public one is read-only for the admin too, a private one is not there, a list is no rules
    let seen = ask(ADMIN, "getSonusSmartPlaylist", &format!("id={id}")).await["sonusSmartPlaylist"].clone();
    assert_eq!((&seen["editable"], &seen["readOnly"], &seen["rules"]), (&false.into(), &"owner".into(), &flac.into()));
    for (who, playlist, error) in [
        (ADMIN, id.as_str(), failed(50, "User is not authorized for the given operation")),
        (ALICE, "pl-smart", failed(50, "User is not authorized for the given operation")),
        (ALICE, "pl-own", failed(0, "not a smart playlist")),
        (ALICE, "pl-secret", failed(70, "data not found")),
        (ALICE, "nope", failed(70, "data not found")),
    ] {
        assert_eq!(raw(who, "saveSonusSmartPlaylist", &format!("id={playlist}&name=x&rules={}", q(mp3))).await, error, "{playlist}");
    }
    assert_eq!(raw(ALICE, "getSonusSmartPlaylist", "id=pl-secret").await, failed(70, "data not found"));
    assert_eq!(raw(ALICE, "getSonusSmartPlaylist", "id=pl-own").await, failed(0, "not a smart playlist"));

    // one that follows a file is the file's
    w.db().execute("UPDATE playlist SET sync = 1, path = '/music/a.nsp' WHERE id = ?1", [&id]).unwrap();
    let seen = ask(ALICE, "getSonusSmartPlaylist", &format!("id={id}")).await["sonusSmartPlaylist"].clone();
    assert_eq!((&seen["editable"], &seen["readOnly"]), (&false.into(), &"file".into()));
    assert_eq!(raw(ALICE, "saveSonusSmartPlaylist", &format!("id={id}&rules={}", q(mp3))).await, failed(50, "this smart playlist follows a file"));
    // rules that went bad say why, and can be put right
    w.db().execute("UPDATE playlist SET sync = 0, rules = '{\"all\":[{\"is\":{\"nonsense\":1}}]}' WHERE id = ?1", [&id]).unwrap();
    let seen = ask(ALICE, "getSonusSmartPlaylist", &format!("id={id}")).await["sonusSmartPlaylist"].clone();
    assert_eq!((&seen["editable"], &seen["problem"]), (&true.into(), &"there is no field \"nonsense\"".into()));
    assert_eq!(ask(ALICE, "saveSonusSmartPlaylist", &format!("id={id}&rules={}", q(mp3))).await["sonusSmartPlaylist"]["rules"], mp3);
    // bob sees no library: his rules pick nothing
    assert_eq!(ask(BOB, "previewSonusSmartPlaylist", &format!("rules={}", q(mp3))).await["sonusSmartPreview"]["songCount"], 0);
    // without a sign-in: nothing
    let refused = w.get(&format!("/rest/previewSonusSmartPlaylist?u=alice&p=wrong&v=1&c=t&f=json&rules={}", q(mp3))).await.1;
    assert_eq!(refused, failed(40, "Wrong username or password"));
}

// ---------------------------------------------------------------- without Navidrome (SONUS_NAVIDROME=off, step 8c)

/// Two libraries on a world's database: one with a Navidrome behind it, one without.
struct Both {
    on: Library,
    off: Library,
}

type Answered = (StatusCode, HeaderMap, Vec<u8>);

impl Both {
    fn of(w: &World, options: LibraryOptions) -> Both {
        let library = |alone: bool| {
            let options = LibraryOptions { alone, ..options.clone() };
            let envelope = Envelope::from_json(ENVELOPE.as_bytes()).unwrap();
            let db = Db::open(&w.database).unwrap();
            Library::new(library::Setup { db, options, envelope, frame_options: "DENY".into(), base_path: String::new(), public_signer: None })
        };
        Both { on: library(false), off: library(true) }
    }

    /// What one of them makes of a request: its answer, or why it is Navidrome's.
    async fn ask(library: &Library, user: &str, method: &'static str, query: &str, headers: &[(&str, &[u8])]) -> Result<Answered, &'static str> {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.insert(header::HeaderName::from_bytes(name.as_bytes()).unwrap(), header::HeaderValue::from_bytes(value).unwrap());
        }
        let request = library::Request {
            client: "127.0.0.1".parse().unwrap(),
            method,
            http_method: "GET",
            params: &Params::parse(query.as_bytes(), None).unwrap(),
            user: &SignedIn { user_id: format!("id-{user}"), user_name: user.into() },
            user_header: user.as_bytes(),
            headers: &map,
        };
        match library.handle(request).await {
            library::Answer::Here(response) => {
                let (status, headers) = (response.status(), response.headers().clone());
                Ok((status, headers, body_bytes(response.into_body()).await.to_vec()))
            }
            library::Answer::Navidrome(why) => Err(why),
        }
    }

    /// A request that is Navidrome's for this reason, while there is one: what is answered without.
    async fn left_with(&self, why: &str, method: &'static str, query: &str, headers: &[(&str, &[u8])]) -> Answered {
        match Both::ask(&self.on, "alice", method, query, headers).await {
            Err(reason) => assert_eq!(reason, why, "{method}?{query}"),
            Ok((_, _, body)) => panic!("{method}?{query} is Navidrome's, not {}", String::from_utf8_lossy(&body)),
        }
        Both::ask(&self.off, "alice", method, query, headers).await.expect("always answered")
    }

    async fn left(&self, why: &str, method: &'static str, query: &str) -> String {
        let (status, _, body) = self.left_with(why, method, &format!("c=test&f=json&{query}"), &[]).await;
        assert_eq!(status, StatusCode::OK, "{method}?{query}");
        String::from_utf8(body).unwrap()
    }

    /// ...a successful answer: its `subsonic-response`.
    async fn left_ok(&self, why: &str, method: &'static str, query: &str) -> Value {
        let body = self.left(why, method, query).await;
        let json: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json["subsonic-response"]["status"], "ok", "{method}?{query}: {body}");
        json["subsonic-response"].clone()
    }
}

fn xml_failed(code: i32, message: &str) -> String {
    format!(
        r#"<subsonic-response xmlns="http://subsonic.org/restapi" status="failed" version="1.16.1" type="navidrome" serverVersion="0.64.2-test" openSubsonic="true"><error code="{code}" message="{message}"></error></subsonic-response>"#
    )
}

const NOT_TEXT: &str = "a parameter that is not text";
const SYSTEM_TYPE: &str = "a song whose content type Go takes from the system";
const ONLY_JSON: &str = "this server answers in JSON only (f=json)";

#[tokio::test]
async fn without_navidrome_a_player_with_a_transcoding_reads_the_library() {
    let w = world_with(LibraryOptions { alone: true, ..LibraryOptions::default() }, true).await;
    add_lists(&w.db());
    let w = &w;
    let plain = |target: &'static str| async move { w.get(&format!("/rest/{target}&{ALICE}")).await.1 };
    let targets = [
        "ping?",
        "getSong?id=s-1",
        "getAlbum?id=al-b",
        "getAlbumList2?type=newest",
        "getPlaylists?",
        "getPlaylist?id=pl-own",
        "search3?query=blue",
        "getStarred2?",
        "getPlayQueue?",
        "getLyricsBySongId?id=s-1",
        "getUser?username=alice",
        "getArtistInfo2?id=al-b",
    ];
    let mut before = Vec::new();
    for target in targets {
        before.push(plain(target).await);
    }
    w.db().execute("INSERT INTO transcoding (id, name, target_format, default_bit_rate) VALUES ('t-mp3', 'mp3 audio', 'mp3', 192)", []).unwrap();
    // one that is set, and one that is gone since
    for transcoding in ["t-mp3", "gone"] {
        w.db().execute("UPDATE player SET transcoding_id = ?1", [transcoding]).unwrap();
        for (target, before) in targets.iter().zip(&before) {
            assert_eq!(&plain(target).await, before, "{target}: the same, whatever is set for playing ({transcoding})");
        }
    }
    assert!(before[2].contains(r#""id":"s-1""#) && before[5].contains(r#""id":"s-2""#) && before[6].contains(r#""id":"al-b""#));
    // the setting itself is left as it is
    assert_eq!(w.db().query_row("SELECT transcoding_id FROM player", [], |r| r.get::<_, String>(0)).unwrap(), "gone");
    assert!(w.reached().is_empty(), "nothing goes on");
}

#[tokio::test]
async fn a_player_navidrome_would_answer_for_is_answered_without_it() {
    let w = world().await;
    let both = Both::of(&w, LibraryOptions::default());
    // names that are not text: made readable
    let odd = both.left_with("a client name that is not text", "getSong", "c=a%ffb&f=json&id=s-1", &[]).await;
    assert!(String::from_utf8(odd.2).unwrap().contains(r#""title":"One""#) && odd.1.contains_key("set-cookie"));
    let agent: &[u8] = "Müsik\u{fffd}/1.0".as_bytes();
    let odd = both.left_with("no player registered here: Navidrome's", "getSong", "c=test&f=json&id=s-1", &[("user-agent", agent)]).await;
    assert!(String::from_utf8(odd.2).unwrap().contains(r#""title":"One""#) && odd.1.contains_key("set-cookie"));
    let players = |w: &World| -> Vec<(String, String)> {
        let db = w.db();
        let mut rows = db.prepare("SELECT client, name FROM player ORDER BY client").unwrap();
        rows.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
    };
    assert_eq!(players(&w), [("a\u{fffd}b".to_string(), "a\u{fffd}b []".to_string()), ("test".into(), "test [Müsik\u{fffd}]".into())]);
    // a transcoding: set, and gone
    let plain = Both::ask(&both.off, "alice", "getSong", "c=test&f=json&id=s-1", &[]).await.unwrap().2;
    let plain = String::from_utf8(plain).unwrap();
    w.db().execute("INSERT INTO transcoding (id, name, target_format) VALUES ('t-mp3', 'mp3 audio', 'mp3')", []).unwrap();
    w.db().execute("UPDATE player SET transcoding_id = 't-mp3'", []).unwrap();
    assert_eq!(both.left("the player has a transcoding set", "getSong", "id=s-1").await, plain);
    w.db().execute("UPDATE player SET transcoding_id = 'gone'", []).unwrap();
    assert_eq!(both.left("no player registered here: Navidrome's", "getSong", "id=s-1").await, plain);
    // real paths, where Go builds them by other rules
    w.db().execute("UPDATE player SET transcoding_id = '', report_real_path = TRUE", []).unwrap();
    if !library::entities::REAL_PATHS {
        let song = both.left_ok("the player reports real paths, which Go builds by this system's rules", "getSong", "id=s-1").await;
        assert_eq!(song["song"]["path"], "/music/a/One.flac");
    }
    // no players at all: answered without one
    w.db().execute_batch("DROP TABLE player").unwrap();
    let (_, headers, body) = both.left_with("no player registered here: Navidrome's", "getSong", "c=test&f=json&id=s-1", &[]).await;
    assert!(headers.get("set-cookie").is_none());
    assert_eq!(String::from_utf8(body).unwrap(), plain);
}

#[tokio::test]
async fn a_name_no_header_can_carry_names_the_players_cookie_too() {
    let w = world().await;
    let both = Both::of(&w, LibraryOptions::default());
    let name = "al\nice";
    database::add_user(&w.db(), &Keys::new(KEY), name, "sesame");
    let query = format!("c=test&f=json&u={}", "al%0Aice");
    let params = Params::parse(query.as_bytes(), None).unwrap();
    let who = || SignedIn { user_id: format!("id-{name}"), user_name: name.into() };
    let cookie = |headers: &HeaderMap| headers["set-cookie"].to_str().unwrap().split('=').next().unwrap().to_string();
    let (_, headers, body) = Both::ask(&both.off, name, "ping", &query, &[]).await.unwrap();
    assert_eq!((cookie(&headers), String::from_utf8(body).unwrap()), (format!("nd-player-{}", hex(name.as_bytes())), format!("{OK}}}}}")));
    // the scan methods, too; beside Navidrome they keep their stand-in
    for (library, named) in [(&both.off, hex(name.as_bytes())), (&both.on, hex(b"-"))] {
        library.set_scan(Arc::new(StubScan::default()), None);
        let answer = library.scan_signed_in(who(), "127.0.0.1".parse().unwrap(), "getScanStatus", "GET", &params, &HeaderMap::new()).await;
        assert_eq!(cookie(answer.headers()), format!("nd-player-{named}"));
    }
}

#[tokio::test]
async fn reads_navidrome_would_answer_are_answered_without_it() {
    let w = world_with_lists().await;
    let both = Both::of(&w, LibraryOptions::default());
    // songs of a kind Go knows no type of: without one
    let song = both.left_ok(SYSTEM_TYPE, "getSong", "id=s-x").await;
    assert_eq!((song["song"]["suffix"].as_str(), song["song"].get("contentType")), (Some("xyz"), None));
    assert_eq!(ids(&both.left_ok(SYSTEM_TYPE, "getAlbum", "id=al-10").await["album"]["song"]), ["s-x"]);
    // a list of one library, or of every one: all the user has
    let folder = "musicFolderId, which Sonus clients do not send";
    assert_eq!(both.left_ok(folder, "getAlbumList2", "type=newest&musicFolderId=1").await["albumList2"]["album"].as_array().unwrap().len(), 4);
    assert_eq!(ids(&both.left_ok(folder, "search3", "query=blue&musicFolderId=1").await["searchResult3"]["album"]), ["al-b"]);
    assert_eq!(ids(&both.left_ok(folder, "getStarred2", "musicFolderId=1").await["starred2"]["album"]), ["al-b"]);
    // Go's words for a query that fails there
    let offset = "an offset without a size, which Navidrome's query cannot have";
    assert_eq!(both.left(offset, "getAlbumList2", "type=newest&size=0&offset=2").await, failed(0, "internal error"));
    // what is not text names nothing
    assert_eq!(both.left(NOT_TEXT, "getSong", "id=%ff").await, failed(0, "invalid parameter 'id': not text"));
    assert_eq!(both.left(NOT_TEXT, "search3", "query=%ff").await, failed(0, "invalid parameter 'query': not text"));
    // an artist with a picture (or one not looked for yet): no link to it (they led to Navidrome's own pages)
    w.db().execute("DELETE FROM item_artwork WHERE item_kind = 'ar'", []).unwrap();
    let artist = both.left_ok("an artist with a picture, whose link Navidrome signs", "search3", "query=abe").await;
    assert!(artist["searchResult3"]["artist"][0]["name"] == "Abe" && artist["searchResult3"]["artist"][0].get("artistImageUrl").is_none());
    // the older search is Navidrome's: this server's own instead
    let older = Both::of(&w, LibraryOptions { legacy_search: true, ..LibraryOptions::default() });
    let found = older.left_ok("Search.Backend is legacy or Search.FullString is on: Navidrome's older search", "search3", "query=blue").await;
    assert_eq!(ids(&found["searchResult3"]["album"]), ["al-b"]);
    // a smart playlist with rules nobody can read hides neither the others nor its songs, and nobody changes those
    w.db().execute("UPDATE playlist SET rules = '{\"all\":[]}' WHERE id = 'pl-smart'", []).unwrap();
    let rules = "a smart playlist whose rules cannot be read: Navidrome's error";
    assert_eq!(ids(&both.left_ok(rules, "getPlaylists", "").await["playlists"]["playlist"]), ["pl-smart", "pl-own", "pl-shared"]);
    let playlist = both.left_ok(rules, "getPlaylist", "id=pl-smart").await;
    assert_eq!((ids(&playlist["playlist"]["entry"]), &playlist["playlist"]["readonly"]), (vec!["s-1"], &Value::Bool(true)));
    // lyrics from what only Navidrome has: the plain ones, and those of the sources this server has
    let lyrics = both.left_ok("enhanced lyrics, which Sonus clients do not ask for", "getLyricsBySongId", "id=s-1&enhanced=true").await;
    assert_eq!(lyrics["lyricsList"], nothing());
    w.db().execute(r#"UPDATE media_file SET lyrics = '[{"lang":"eng","line":[{"value":"la"}],"synced":false}]' WHERE id = 's-1'"#, []).unwrap();
    let plugin = Both::of(&w, LibraryOptions { lyrics_priority: "lrclib,embedded".into(), ..LibraryOptions::default() });
    for (method, query) in [("getLyricsBySongId", "id=s-1"), ("getLyrics", "artist=Abe&title=One")] {
        let body = plugin.left("a lyrics source that is a plugin", method, query).await;
        assert!(body.contains("la"), "{body}");
    }
    // the user was deleted a moment ago
    let gone = |library| Both::ask(library, "nobody", "getSong", "c=test&f=json&id=s-1", &[]);
    assert_eq!(gone(&both.on).await.unwrap_err(), "the user is gone");
    assert_eq!(String::from_utf8(gone(&both.off).await.unwrap().2).unwrap(), failed(40, "Wrong username or password"));
}

#[tokio::test]
async fn a_database_that_cannot_be_read_says_no_more_than_that() {
    let w = world().await;
    let both = Both::of(&w, LibraryOptions::default());
    let said = failed(0, "the library could not be read");
    w.db().execute("UPDATE media_file SET tags = '[1]' WHERE id = 's-1'", []).unwrap();
    assert_eq!(both.left("a row this server does not read as Navidrome does", "getSong", "id=s-1").await, said);
    w.db().execute_batch("DROP TABLE album").unwrap();
    assert_eq!(both.left("the database could not be read", "getAlbumList2", "type=newest").await, said);
    // in the format asked for, a picture's too, with a status no client keeps a cover from
    let (status, _, cover) = both.left_with("the database could not be read", "getCoverArt", "c=test&id=al-al-b", &[]).await;
    assert_eq!((status, String::from_utf8(cover).unwrap()), (StatusCode::SERVICE_UNAVAILABLE, xml_failed(0, "too busy, please retry shortly")));
}

#[tokio::test]
async fn without_navidrome_only_json_has_answers_and_ping_answers_all() {
    let w = world().await;
    let both = Both::of(&w, LibraryOptions::default());
    for (format, answer) in
        [("", xml_failed(0, ONLY_JSON)), ("f=xml", xml_failed(0, ONLY_JSON)), ("f=jsonp&callback=cb", format!("cb({})", failed(0, ONLY_JSON)))]
    {
        for (method, query) in [("getSong", "id=s-1"), ("getAlbumList2", "type=newest"), ("getUser", "username=alice")] {
            let (status, _, body) = both.left_with("not JSON", method, &format!("c=test&{format}&{query}"), &[]).await;
            assert_eq!((status, String::from_utf8(body).unwrap()), (StatusCode::OK, answer.clone()), "{method} {format}");
        }
    }
    // errors as they are, in the format asked for
    let (_, headers, body) = both.left_with("not JSON", "getSong", "c=test&id=nope", &[]).await;
    assert_eq!((headers["content-type"].to_str().unwrap(), String::from_utf8(body).unwrap()), ("application/xml", xml_failed(70, "Song not found")));
    let (_, headers, body) = both.left_with("not JSON", "getAlbum", "c=test&f=jsonp&callback=cb&id=nope", &[]).await;
    assert_eq!(
        (headers["content-type"].to_str().unwrap(), String::from_utf8(body).unwrap()),
        ("application/javascript", format!("cb({})", failed(70, "Album not found")))
    );
    let xml = "an error answer in a format other than JSON";
    assert_eq!(String::from_utf8(both.left_with(xml, "stream", "c=test&id=nope", &[]).await.2).unwrap(), xml_failed(70, "data not found"));
    assert_eq!(String::from_utf8(both.left_with(xml, "getCoverArt", "c=test&id=nope", &[]).await.2).unwrap(), xml_failed(70, "Artwork not found"));
    // ping, so that an app can connect and then say what is wrong
    let ok = r#"<subsonic-response xmlns="http://subsonic.org/restapi" status="ok" version="1.16.1" type="navidrome" serverVersion="0.64.2-test" openSubsonic="true"></subsonic-response>"#;
    assert_eq!(String::from_utf8(both.left_with("not JSON", "ping", "c=test", &[]).await.2).unwrap(), ok);
    assert_eq!(String::from_utf8(both.left_with("not JSON", "ping", "c=test&f=jsonp&callback=cb", &[]).await.2).unwrap(), format!("cb({OK}}}}})"));
    // Sonus's own methods are JSON whatever is asked for
    let own = Both::ask(&both.off, "alice", "getSonusRenditions", "c=test&f=xml&id=s-1", &[]).await.unwrap();
    assert!(String::from_utf8(own.2).unwrap().starts_with(OK));
}

#[tokio::test]
async fn methods_this_server_does_not_have_say_so() {
    let w = world().await;
    let both = Both::of(&w, LibraryOptions::default());
    let said = "getShares is not supported by this server";
    assert_eq!(both.left("not a method answered here", "getShares", "").await, failed(0, said));
    for (query, answer) in [("f=json", failed(0, said)), ("", xml_failed(0, said)), ("f=jsonp&callback=cb", format!("cb({})", failed(0, said)))] {
        let response = both.off.unsupported("getShares", &Params::parse(query.as_bytes(), None).unwrap(), &HeaderMap::new());
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(String::from_utf8(body_bytes(response.into_body()).await.to_vec()).unwrap(), answer);
    }
}

/// Everything the writes answered here can change, as text.
fn written(conn: &Connection) -> String {
    let mut out = String::new();
    for table in ["annotation", "playlist", "playlist_tracks", "playqueue", "scrobbles", "artwork_queue", "player"] {
        let mut rows = conn.prepare(&format!("SELECT * FROM {table} ORDER BY 1, 2, 3")).unwrap();
        let columns = rows.column_count();
        let mut rows = rows.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let values: Vec<String> = (0..columns).map(|i| format!("{:?}", row.get::<_, rusqlite::types::Value>(i).unwrap())).collect();
            out.push_str(&format!("{table}: {}\n", values.join(", ")));
        }
    }
    out
}

#[tokio::test]
async fn a_write_that_is_refused_without_navidrome_writes_nothing() {
    let w = world_with_lists().await;
    let both = Both::of(&w, LibraryOptions { enable_scrobble_history: true, ..LibraryOptions::default() });
    let writes = [
        ("star", "id=s-2"),
        ("unstar", "id=s-1"),
        ("setRating", "id=s-2&rating=3"),
        ("savePlayQueue", "id=s-1"),
        ("createPlaylist", "name=New&songId=s-1"),
        ("updatePlaylist", "playlistId=pl-own&name=New"),
        ("deletePlaylist", "id=pl-own"),
        ("scrobble", "id=s-1"),
        ("reportPlayback", "mediaId=s-1&mediaType=song&positionMs=60000&state=stopped"),
    ];
    // in a format that has no answer: refused before anything is done, the player's registration too
    let before = written(&w.db());
    for (method, query) in writes {
        for (format, answer) in [("f=xml", xml_failed(0, ONLY_JSON)), ("f=jsonp&callback=cb", format!("cb({})", failed(0, ONLY_JSON)))] {
            let (_, _, body) = both.left_with("not JSON", method, &format!("c=test&{format}&{query}"), &[]).await;
            assert_eq!(String::from_utf8(body).unwrap(), answer, "{method}");
        }
    }
    assert_eq!(written(&w.db()), before);
}

#[tokio::test]
async fn writes_navidrome_would_do_are_done_without_it() {
    let (w, _music, data) = world_with_pictures().await;
    add_lists(&w.db());
    let both = Both::of(&w, LibraryOptions { data_folder: data.to_string_lossy().into_owned(), ..LibraryOptions::default() });
    // (the player is there, and was just seen, before what is compared)
    for library in [&both.on, &both.off] {
        Both::ask(library, "alice", "ping", "c=test&f=json", &[]).await.unwrap();
    }
    let before = written(&w.db());
    for (method, query, name) in [
        ("star", "id=s-2&albumId=%ff", "albumId"),
        ("savePlayQueue", "id=s-1&id=%ff", "id"),
        ("savePlayQueue", "id=s-1&current=%ff", "current"),
        ("createPlaylist", "name=New&songId=s-1&songId=%ff", "songId"),
        ("createPlaylist", "name=%ff&songId=s-1", "name"),
        ("updatePlaylist", "playlistId=pl-own&songIdToAdd=s-1&songIdToAdd=%ff", "songIdToAdd"),
        ("updatePlaylist", "playlistId=pl-own&songIdToAdd=s-1&comment=%ff", "comment"),
        ("scrobble", "id=s-1&id=%ff", "id"),
    ] {
        assert_eq!(both.left(NOT_TEXT, method, query).await, failed(0, &format!("invalid parameter '{name}': not text")), "{method}?{query}");
    }
    // written, and then the answer cannot be made
    let tags: String = w.db().query_row("SELECT tags FROM media_file WHERE id = 's-1'", [], |r| r.get(0)).unwrap();
    w.db().execute("UPDATE media_file SET tags = '[1]' WHERE id = 's-1'", []).unwrap();
    for query in ["name=New&songId=s-1", "playlistId=pl-own&songId=s-1"] {
        let body = both.left("a row this server does not read as Navidrome does", "createPlaylist", query).await;
        assert_eq!(body, failed(0, "the library could not be read"));
    }
    w.db().execute("UPDATE media_file SET tags = ?1 WHERE id = 's-1'", [tags]).unwrap();
    assert_eq!(written(&w.db()), before, "all or nothing");
    // a playback rate only Go reads is none
    both.left_ok("a playback rate written as Go alone reads it", "reportPlayback", "mediaId=s-1&mediaType=song&positionMs=0&state=playing&playbackRate=0x1p1")
        .await;
    let (_, _, playing) = Both::ask(&both.off, "alice", "getNowPlaying", "c=test&f=json", &[]).await.unwrap();
    assert!(String::from_utf8(playing).unwrap().contains(r#""playbackRate":1}"#));
    // a playlist whose rules nobody can read: its owner renames and deletes it; its songs and rules are left alone
    let rules = "a smart playlist whose rules cannot be read: Navidrome's error";
    w.db().execute("INSERT INTO playlist (id, name, owner_id, rules, created_at, updated_at) VALUES ('pl-odd', 'Odd', 'id-alice', '{}', '', '')", []).unwrap();
    assert_eq!(both.left(rules, "updatePlaylist", "playlistId=pl-odd&songIdToAdd=s-1").await, failed(50, "User is not authorized for the given operation"));
    both.left_ok(rules, "updatePlaylist", "playlistId=pl-odd&name=Renamed").await;
    let odd: (String, String) = w.db().query_row("SELECT name, rules FROM playlist WHERE id = 'pl-odd'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(odd, ("Renamed".into(), "{}".into()));
    both.left_ok(rules, "deletePlaylist", "id=pl-odd").await;
    // a playlist with an uploaded cover: the file goes with it, and nothing beside it
    let covers = data.join("artwork").join("playlist");
    std::fs::create_dir_all(&covers).unwrap();
    for name in ["pl-own.jpg", "pl-other.jpg"] {
        std::fs::write(covers.join(name), JPEG).unwrap();
    }
    w.db().execute("UPDATE playlist SET uploaded_image = 'pl-own.jpg' WHERE id = 'pl-own'", []).unwrap();
    both.left_ok("a playlist with an uploaded cover: Navidrome removes its file", "deletePlaylist", "id=pl-own").await;
    assert_eq!((covers.join("pl-own.jpg").exists(), covers.join("pl-other.jpg").exists()), (false, true));
    let left: i64 = w.db().query_row("SELECT count(*) FROM playlist WHERE id IN ('pl-own', 'pl-odd')", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn streams_navidrome_would_answer_are_answered_without_it() {
    let (w, bytes) = world_with_files().await;
    let both = Both::of(&w, LibraryOptions { ffmpeg_path: w.dir.join("no-ffmpeg").to_string_lossy().into_owned(), ..LibraryOptions::default() });
    let get = |why: &'static str, query: &'static str, headers: &'static [(&'static str, &'static [u8])]| {
        let both = &both;
        async move {
            let (status, headers, body) = both.left_with(why, "stream", &format!("c=test&f=json&{query}"), headers).await;
            (status, headers, body)
        }
    };
    let error = |answer: Answered| (answer.0, String::from_utf8(answer.2).unwrap());
    // several ranges: the whole file
    let (status, headers, body) =
        get("several ranges: Navidrome's multipart answer, with a boundary of its own", "id=s-1", &[("range", b"bytes=0-1,5-6")]).await;
    assert_eq!((status, body == bytes), (StatusCode::OK, true));
    assert_eq!((headers["content-length"].to_str().unwrap(), headers.get("content-range")), ("1000", None));
    // a time in a condition only Go reads: no condition
    let unsure = "a time in a condition this server does not read as Go does";
    let since: &[(&str, &[u8])] = &[("if-modified-since", b"Sunday, 06-Nov-94 08:49:37 CET")];
    assert_eq!(get(unsure, "id=s-1", since).await.0, StatusCode::OK);
    let range: &[(&str, &[u8])] = &[("range", b"bytes=0-1"), ("if-range", b"Sunday, 06-Nov-94 08:49:37 CET")];
    assert_eq!(get(unsure, "id=s-1", range).await.2.len(), 1000, "the whole file");
    // a file that is not there, not a file, or outside its library: not found, and nothing about where
    let no_file = || (StatusCode::OK, failed(70, "data not found"));
    assert_eq!(error(get("the song's file cannot be opened: Navidrome's error", "id=s-2", &[]).await), no_file());
    w.db().execute("UPDATE media_file SET path = '../navidrome.db' WHERE id = 's-2'", []).unwrap();
    assert_eq!(error(get("a song whose stored path leaves its library's folder", "id=s-2", &[]).await), no_file());
    // no ffmpeg
    assert_eq!(
        error(get("no ffmpeg found: Navidrome's error", "id=s-1&format=mp3", &[]).await),
        (StatusCode::OK, failed(0, "the song could not be transcoded: there is no ffmpeg"))
    );
    // a suffix nobody has a type for: the bytes all the same
    w.db().execute("UPDATE media_file SET path = 'a/One.flac' WHERE id = 's-x'", []).unwrap();
    let (status, headers, body) = get("a song whose content type Go would take from the operating system's tables", "id=s-x", &[]).await;
    assert_eq!((status, headers["content-type"].to_str().unwrap(), body == bytes), (StatusCode::OK, "application/octet-stream", true));
    w.db().execute("UPDATE media_file SET suffix = '' WHERE id = 's-x'", []).unwrap();
    assert_eq!(get("a suffix Go would not find the content type by", "id=s-x", &[]).await.2.len(), 1000);
    // without a player nothing is set for it
    w.db().execute_batch("DROP TABLE player").unwrap();
    assert_eq!(get("no player registered here: Navidrome's", "id=s-1", &[]).await.2.len(), 1000);
}

#[tokio::test]
async fn transcodes_navidrome_would_run_are_run_or_refused_without_it() {
    let (w, tools) = world_with_ffmpeg(1).await;
    let options = LibraryOptions {
        ffmpeg_path: tools.join(if cfg!(windows) { "ffmpeg.cmd" } else { "ffmpeg" }).to_string_lossy().into_owned(),
        ..LibraryOptions::default()
    };
    let both = Both::of(&w, LibraryOptions { transcoding_cache_size: "0".into(), transcode_max_concurrent: 1, ..options });
    let payload = std::fs::read(tools.join("payload.bin")).unwrap();
    let get = |why: &'static str, query: &'static str| {
        let both = &both;
        async move { both.left_with(why, "stream", &format!("c=test&{query}"), &[]).await }
    };
    // a command of the owner's: the built-in one for its format; a format that has none is passed over for the default
    let theirs = "a transcoding with a command of its own, which only Navidrome runs";
    w.db().execute("INSERT INTO transcoding (id, name, target_format, default_bit_rate, command) VALUES ('t-1', 'mine', 'mp3', 160, 'lame %s -'), ('t-2', 'ogg', 'ogg', 160, 'oggenc %s -')", []).unwrap();
    let (_, headers, body) = get(theirs, "f=json&id=s-1&format=mp3").await;
    assert_eq!((headers["content-type"].to_str().unwrap(), body == payload), ("audio/mpeg", true));
    let args = std::fs::read_to_string(tools.join("args.txt")).unwrap();
    assert!(args.contains("-c:a libmp3lame -b:a 160k") && !args.contains("lame %s"), "{args}");
    get(theirs, "f=json&id=s-1&format=ogg").await;
    assert!(std::fs::read_to_string(tools.join("args.txt")).unwrap().contains("-c:a libopus"), "DefaultDownsamplingFormat");
    // ffmpeg fails before its first byte
    std::fs::write(tools.join("mode.txt"), "fail").unwrap();
    let (status, _, body) = get("ffmpeg failed before its first byte: Navidrome's error", "f=json&id=s-1&format=opus").await;
    assert_eq!((status, String::from_utf8(body).unwrap()), (StatusCode::OK, failed(0, "the song could not be transcoded")));
    // asked for in a quality, and in no format: the file as it is, which is what Navidrome, knowing no quality, plays
    for query in ["f=json&id=s-1&sonusQuality=high", "f=json&id=s-1&sonusQuality=normal&timeOffset=5", "id=s-1&sonusQuality=high&format=raw"] {
        let (status, headers, body) = get("ffmpeg failed before its first byte: Navidrome's error", query).await;
        assert_eq!((status, headers["content-type"].to_str().unwrap()), (StatusCode::OK, "audio/flac"), "{query}");
        assert_eq!(headers["x-sonus-quality"].to_str().unwrap(), "original", "{query}");
        assert_eq!(body, b"fLaC and then the song", "{query}");
    }
    let (_, _, body) = get("ffmpeg failed before its first byte: Navidrome's error", "f=json&id=s-1&sonusQuality=high&format=opus").await;
    assert_eq!(String::from_utf8(body).unwrap(), failed(0, "the song could not be transcoded"), "a format asked for is the format, or nothing");
    // the song's file is not there
    let (_, _, body) = get("the song's file is not there: Navidrome's error", "f=json&id=s-2&format=opus").await;
    assert_eq!(String::from_utf8(body).unwrap(), failed(70, "data not found"));
    // over the cap: 429 in the format asked for
    std::fs::write(tools.join("mode.txt"), "slow").unwrap();
    let first = Both::ask(&both.off, "alice", "stream", "c=test&id=s-1&format=opus", &[]);
    let second = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        Both::ask(&both.off, "alice", "stream", "c=test&id=s-1&format=aac", &[]).await.unwrap()
    };
    let (first, (busy, headers, refusal)) = tokio::join!(first, second);
    assert_eq!(first.unwrap().0, StatusCode::OK);
    assert_eq!((busy, headers[header::RETRY_AFTER].to_str().unwrap()), (StatusCode::TOO_MANY_REQUESTS, "5"));
    assert_eq!(String::from_utf8(refusal).unwrap(), xml_failed(0, "too many concurrent transcodes, please retry shortly"));
    let _ = std::fs::remove_dir_all(&tools);
}

#[tokio::test]
async fn covers_navidrome_would_make_are_made_without_it() {
    let (w, music, data) = world_with_pictures().await;
    real_cover(&music, &w);
    let options = LibraryOptions { data_folder: data.to_string_lossy().into_owned(), enable_webp_encoding: true, ..LibraryOptions::default() };
    let both = Both::of(&w, options);
    // a new size: JPEG, under a tag that does not say WebP
    let (status, headers, body) = both.left_with("WebP encoding is on: Navidrome's encoder", "getCoverArt", "id=al-al-b&size=64", &[]).await;
    assert_eq!((status, headers["content-type"].to_str().unwrap()), (StatusCode::OK, "image/jpeg"));
    assert_eq!(image::load_from_memory(&body).unwrap().to_rgb8().dimensions(), (64, 48));
    assert!(headers["etag"].to_str().unwrap().ends_with(".64.false.q75\""), "{:?}", headers["etag"]);
    // radios are gone: the placeholder
    let (status, headers, body) = both.left_with("a radio's cover", "getCoverArt", "id=ra-1", &[]).await;
    assert_eq!((status, headers["cache-control"].to_str().unwrap()), (StatusCode::OK, "no-store"));
    assert_eq!(body, include_bytes!("../src/assets/album-placeholder.webp"));
    // the database cannot be read now: no 200, which a client would keep as the cover
    w.db().execute_batch("ALTER TABLE album RENAME TO gone").unwrap();
    let (status, headers, _) = both.left_with("the database could not be read", "getCoverArt", "id=al-al-b&size=64", &[]).await;
    assert_eq!((status, headers["cache-control"].to_str().unwrap()), (StatusCode::SERVICE_UNAVAILABLE, "no-store"));
}
