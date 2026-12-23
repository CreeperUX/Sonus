//! Integration and security tests for `/sonus/v1` (phase 6 step 1: skeleton + bootstrap + me + user management; step
//! 2: library, scan control, missing files, players, playlists, now playing, the overview, the settings, events).
//!
//! Runs the real gateway with `/auth` and `/sonus/v1` against a SQLite database shaped as the frozen Navidrome
//! leaves it, and a fake upstream Navidrome that must NEVER receive any `/sonus/v1` request.

mod common;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::database;
use common::*;
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap, HeaderName};
use hyper::{Method, Request, Response, StatusCode};
use rusqlite::Connection;
use serde_json::{Value, json};
use sonus_server::admin::system::Facts;
use sonus_server::admin::{self, Admin, MAX_BODY_BYTES};
use sonus_server::auth::{self, Auth, totp};
use sonus_server::config::{Seen, Source, TwoFactor};
use sonus_server::db::Db;
use sonus_server::jwt::{Claims, Signer};
use sonus_server::library::playing::NowPlaying;
use sonus_server::scan::{GoScanController, ScanController};
use sonus_server::secrets::Keys;

const KEY: &str = "admin-test-encryption-key";
const SECRET: &str = "admin-test-session-secret";

struct Options {
    policy: TwoFactor,
    enable_user_editing: bool,
    auth_limit: i64,
    read_limit: i64,
    write_limit: i64,
    window: Duration,
    base_path: &'static str,
    empty: bool,
    /// A trusted proxy on 127.0.0.1 that names its user in `Remote-User` (ExtAuth).
    trusted_proxy: bool,
    /// `DevAutoLoginUsername` for `/auth`.
    auto_login: &'static str,
    /// No scan control (as `startup::local` without its extras).
    no_scan_control: bool,
    /// `SONUS_RETIRE_LEGACY_UI` on, and the web client served (what the pages are told).
    retired_and_serving: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            policy: TwoFactor::Off,
            enable_user_editing: true,
            auth_limit: 0,
            read_limit: 0,
            write_limit: 0,
            window: Duration::from_secs(60),
            base_path: "",
            empty: false,
            trusted_proxy: false,
            auto_login: "",
            no_scan_control: false,
            retired_and_serving: false,
        }
    }
}

struct World {
    gateway: SocketAddr,
    reached: Arc<AtomicUsize>,
    database: PathBuf,
    dir: PathBuf,
    base: &'static str,
    keys: Keys,
    signer: Signer,
    scanner: Arc<FakeScanner>,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

static WORLDS: AtomicUsize = AtomicUsize::new(0);

/// The gateway's secret header Navidrome takes the user from, as `GatewaySetup` names it.
const USER_HEADER: &str = "x-sonus-user-0123456789abcdef";

/// Navidrome's scanner as the fake Navidrome plays it: what `getScanStatus` answers, what was asked of it.
#[derive(Default)]
struct FakeScanner {
    scanning: AtomicBool,
    count: AtomicU64,
    last_scan: Mutex<String>,
    /// The running (or last) scan's type, as Go words it; "quick" before any.
    scan_type: Mutex<String>,
    /// Each `/rest` request: its path and query, and the user header the gateway sent with it.
    calls: Mutex<Vec<(String, Option<String>)>>,
}

impl FakeScanner {
    fn answer(&self) -> String {
        json!({ "subsonic-response": { "status": "ok", "version": "1.16.1", "type": "navidrome", "serverVersion": "0.64.2", "openSubsonic": true,
            "scanStatus": { "scanning": self.scanning.load(Ordering::SeqCst), "count": self.count.load(Ordering::SeqCst), "folderCount": 2,
                "lastScan": self.last_scan.lock().unwrap().clone(), "scanType": self.scan_type.lock().unwrap().clone(), "elapsedTime": 1_500_000_000i64 } } })
        .to_string()
    }

    fn calls_to(&self, method: &str) -> Vec<(String, Option<String>)> {
        self.calls.lock().unwrap().iter().filter(|(path, _)| path.contains(&format!("/rest/{method}?"))).cloned().collect()
    }
}

/// The songs, albums, playlists and players of the step 2 tests: album `al-1` has two songs that are there and a
/// missing one (`m-1`); album `al-2` only a missing one (`m-2`); alice's `pl-file` comes from an m3u file and syncs;
/// root's `pl-mine` is made by hand; `pl-smart` has rules; alice and root each have a player, and root the one the
/// gateway's scan requests register (`sonus-admin`, hidden).
fn seed(conn: &Connection) {
    conn.execute_batch(
        "INSERT INTO album (id, name, album_artist, song_count, duration, size, library_id, updated_at, created_at)
            VALUES ('al-1', 'First', 'The Artist', 3, 600, 3000, 1, '2026-11-01 10:00:00+01:00', '2026-11-01 10:00:00+01:00'),
                   ('al-2', 'Second', 'The Artist', 1, 200, 1000, 1, '2026-11-01 10:00:00+01:00', '2026-11-01 10:00:00+01:00');
         INSERT INTO media_file (id, path, title, album, artist, album_id, size, duration, suffix, bit_rate, missing, library_id, updated_at, created_at)
            VALUES ('s-1', 'The Artist/First/01.flac', 'One', 'First', 'The Artist', 'al-1', 1000, 200.4, 'flac', 900, 0, 1, '2026-11-01 10:00:00+01:00', '2026-11-01 10:00:00+01:00'),
                   ('s-2', 'The Artist/First/02.flac', 'Two', 'First', 'The Artist', 'al-1', 1000, 199.5, 'flac', 900, 0, 1, '2026-11-01 10:00:00+01:00', '2026-11-01 10:00:00+01:00'),
                   ('m-1', 'The Artist/First/03.flac', 'Three', 'First', 'The Artist', 'al-1', 1000, 200, 'flac', 900, 1, 1, '2026-11-02 10:00:00+01:00', '2026-11-01 10:00:00+01:00'),
                   ('m-2', 'The Artist/Second/01.mp3', 'Alone', 'Second', 'The Artist', 'al-2', 1000, 200, 'mp3', 320, 1, 1, '2026-11-03 10:00:00+01:00', '2026-11-01 10:00:00+01:00');
         INSERT INTO playlist (id, name, comment, duration, song_count, public, created_at, updated_at, path, sync, size, owner_id, imported_hash)
            VALUES ('pl-file', 'Road Trip', 'from a file', 399.9, 2, 0, '2026-11-01 10:00:00+01:00', '2026-11-01 10:00:00+01:00', '/music/Road Trip.m3u', 1, 2000, 'id-alice', 'h1'),
                   ('pl-mine', 'Mine', '', 0, 0, 1, '2026-11-01 10:00:00+01:00', '2026-11-01 10:00:00+01:00', '', 0, 0, 'id-root', '');
         INSERT INTO playlist (id, name, comment, owner_id, created_at, updated_at, rules) VALUES ('pl-smart', 'Smart', '', 'id-root', '2026-11-01 10:00:00+01:00', '2026-11-01 10:00:00+01:00', CAST('{\"all\":[{\"is\":{\"loved\":true}}]}' AS BLOB));
         INSERT INTO playlist_tracks (id, playlist_id, media_file_id) VALUES (1, 'pl-file', 's-2'), (2, 'pl-file', 'm-1'), (3, 'pl-file', 's-1');
         INSERT INTO player (id, name, user_agent, user_id, client, ip, last_seen, max_bit_rate, transcoding_id, report_real_path, scrobble_enabled)
            VALUES ('p-alice', 'DSub [Phone]', 'DSub/5', 'id-alice', 'DSub', '10.0.0.2', '2026-11-30 10:00:00+01:00', 128, 'tc-mp3', 0, 1),
                   ('p-root', 'Sonus [Windows]', 'Sonus/1', 'id-root', 'Sonus', '10.0.0.3', '2026-11-30 11:00:00+01:00', 0, '', 0, 1),
                   ('p-scan', 'sonus-admin', '', 'id-root', 'sonus-admin', '127.0.0.1', '2026-11-30 12:00:00+01:00', 0, '', 0, 1);",
    )
    .unwrap();
}

async fn world(options: Options) -> World {
    let dir = std::env::temp_dir().join(format!("sonus-admin-test-{}-{}", std::process::id(), WORLDS.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("navidrome.db");
    let keys = Keys::new(KEY);
    let signer = Signer::new(SECRET.as_bytes());
    let conn = database::create(&file);
    conn.execute_batch("DROP TABLE media_file;").unwrap();
    conn.execute_batch(include_str!("common/library.sql")).unwrap();
    conn.execute_batch(include_str!("common/admin.sql")).unwrap();
    database::set_session_secret(&conn, &keys, SECRET);
    if !options.empty {
        let alice = database::add_user(&conn, &keys, "alice", "sesame");
        database::grant_library(&conn, &alice);
        let root = database::add_user(&conn, &keys, "root", "toor");
        database::make_admin(&conn, &root);
        database::grant_library(&conn, &root);
        seed(&conn);
    }
    drop(conn);
    let db = Db::open(&file).unwrap();
    sonus_server::auth::store::prepare(&db).unwrap();

    let reached = Arc::new(AtomicUsize::new(0));
    let scanner = Arc::new(FakeScanner::default());
    *scanner.last_scan.lock().unwrap() = "2026-11-30T09:00:00.5+01:00".into();
    *scanner.scan_type.lock().unwrap() = "quick".into();
    let (counter, fake) = (reached.clone(), scanner.clone());
    let navidrome = upstream(move |req: Request<Incoming>| {
        let (counter, fake) = (counter.clone(), fake.clone());
        async move {
            let path = req.uri().path().to_string();
            let scan_method = ["getScanStatus", "startScan"].into_iter().find(|m| path.ends_with(&format!("/rest/{m}")));
            let Some(method) = scan_method else {
                // anything else reaching Navidrome is counted: no `/sonus/v1` request ever should
                counter.fetch_add(1, Ordering::SeqCst);
                return Response::new(full("from navidrome"));
            };
            let user = req.headers().get(USER_HEADER).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
            let path_and_query = req.uri().path_and_query().map(|p| p.to_string()).unwrap_or_default();
            fake.calls.lock().unwrap().push((path_and_query.clone(), user));
            if method == "startScan" {
                if path_and_query.contains("target=99%3A") {
                    let refused = json!({ "subsonic-response": { "status": "failed", "version": "1.16.1", "error": { "code": 70, "message": "Library with ID 99 not found" } } });
                    return Response::new(full(refused.to_string()));
                }
                let kind = if path_and_query.contains("fullScan=true") { "full" } else { "quick" };
                let asked = if path_and_query.contains("target=") { format!("{kind}-selective") } else { kind.to_string() };
                *fake.scan_type.lock().unwrap() = asked;
                fake.scanning.store(true, Ordering::SeqCst);
            }
            Response::new(full(fake.answer()))
        }
    })
    .await;

    let auth = Arc::new(Auth::new(auth::Setup {
        db: db.clone(),
        keys: keys.clone(),
        two_factor: options.policy,
        signer: signer.clone(),
        session_timeout: Duration::from_secs(3600),
        limit: options.auth_limit,
        window: options.window,
        base_path: options.base_path.into(),
        web_client: true,
        alone: false,
        frame_options: "DENY".into(),
        enable_gravatar: false,
        auto_login: options.auto_login.into(),
    }));
    let upstream_uri: hyper::Uri = format!("http://{navidrome}").parse().unwrap();
    let scan: Arc<dyn ScanController> = Arc::new(GoScanController::new(&upstream_uri, options.base_path, HeaderName::from_static(USER_HEADER), db.clone()));
    let now_playing = Arc::new(NowPlaying::default());
    let admin = Admin::new(admin::Setup {
        auth: auth.clone(),
        db: db.clone(),
        keys: keys.clone(),
        two_factor: options.policy,
        signer: signer.clone(),
        session_timeout: Duration::from_secs(3600),
        auth_limit: options.auth_limit,
        auth_window: options.window,
        read_limit: options.read_limit,
        write_limit: options.write_limit,
        rate_window: options.window,
        frame_options: "DENY".into(),
        enable_user_editing: options.enable_user_editing,
        connect: None,
        scan: (!options.no_scan_control).then_some(scan),
        now_playing: Some(now_playing),
        data_folder: dir.clone(),
        facts: Facts {
            two_factor: options.policy,
            seen: vec![
                Seen { name: "sessiontimeout", value: Some("24h".into()), source: Source::File },
                Seen { name: "passwordencryptionkey", value: None, source: Source::Environment },
                Seen { name: "SONUS_R2_SECRET_ACCESS_KEY", value: None, source: Source::Environment },
                Seen { name: "scanner.schedule", value: None, source: Source::Default },
            ],
            legacy_retired: options.retired_and_serving,
            web_serving: options.retired_and_serving,
            ..Facts::default()
        },
        tag_mappings: None,
    });
    let setup = GatewaySetup {
        base_path: options.base_path,
        checks_sign_ins: true,
        trusted: if options.trusted_proxy { "127.0.0.1/32" } else { "" },
        user_header: options.trusted_proxy.then_some("Remote-User"),
        auth: Some(auth),
        admin: Some(admin),
        ..GatewaySetup::default()
    };
    let (gateway, _) = gateway(navidrome, setup).await;
    World { gateway, reached, database: file, dir, base: options.base_path, keys, signer, scanner }
}

type Answer = (StatusCode, HeaderMap, Value);

fn now_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

impl World {
    async fn send(&self, request: Request<TestBody>) -> Answer {
        let response = send(self.gateway, request).await;
        let (status, headers) = (response.status(), response.headers().clone());
        let bytes = body_bytes(response.into_body()).await;
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        (status, headers, body)
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>, token: &str) -> Answer {
        let mut req = Request::builder().method(method).uri(format!("{}/sonus/v1{path}", self.base));
        if !token.is_empty() {
            req = req.header("X-ND-Authorization", format!("Bearer {token}"));
        }
        let payload = match body {
            Some(v) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                full(v.to_string())
            }
            None => empty(),
        };
        self.send(req.body(payload).unwrap()).await
    }

    /// A request that declares a body over 64 KiB and holds all its bytes back. The server refuses it on the declared
    /// length without reading it, rightly, and closes the connection: any byte already sent would be left unread, and
    /// the close would then reset the connection before the 413 is read (Windows). hyper's client hands over the
    /// answer's head while the body is still pending.
    async fn send_oversized(&self, method: Method, path: &str, token: &str, otp: Option<&str>) -> Answer {
        use http_body_util::BodyExt;
        let (tx, body) = channel_body();
        let mut req = Request::builder()
            .method(method)
            .uri(format!("{}/sonus/v1{path}", self.base))
            .header("X-ND-Authorization", format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_LENGTH, MAX_BODY_BYTES + 1024);
        if let Some(otp) = otp {
            req = req.header("X-Sonus-OTP", otp);
        }
        let answer = self.send(req.body(body.boxed()).unwrap()).await;
        drop(tx);
        answer
    }

    async fn auth_login(&self, user: &str, password: &str) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("{}/auth/login", self.base))
            .header(header::CONTENT_TYPE, "application/json")
            .body(full(json!({ "username": user, "password": password }).to_string()))
            .unwrap();
        let (status, _, body) = self.send(req).await;
        (status, body)
    }

    async fn token_for(&self, user: &str, password: &str) -> String {
        let (status, body) = self.auth_login(user, password).await;
        assert_eq!(status, StatusCode::OK, "login {user}: {body}");
        body["token"].as_str().unwrap().to_string()
    }

    fn conn(&self) -> Connection {
        let c = Connection::open(&self.database).unwrap();
        c.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        c
    }
}

#[tokio::test]
async fn every_admin_endpoint_refuses_non_admins_and_demoted_admins() {
    let w = world(Options::default()).await;
    let alice = w.token_for("alice", "sesame").await;
    let root = w.token_for("root", "toor").await;

    let admin_calls = |token: &str| {
        vec![
            (Method::GET, "/users", None, token.to_string()),
            (Method::POST, "/users", Some(json!({ "userName": "bob", "password": "pw" })), token.to_string()),
            (Method::GET, "/users/id-alice", None, token.to_string()),
            (Method::PATCH, "/users/id-alice", Some(json!({ "name": "Hacked" })), token.to_string()),
            (Method::PUT, "/users/id-alice/password", Some(json!({ "newPassword": "pw2" })), token.to_string()),
            (Method::DELETE, "/users/id-alice", None, token.to_string()),
        ]
    };

    // 1. Plain user refused on every admin endpoint (403 forbidden)
    for (method, path, body, tok) in admin_calls(&alice) {
        let (status, _, res) = w.call(method.clone(), path, body, &tok).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "plain user {method} {path}: {res}");
        assert_eq!(res["code"], "forbidden");
    }

    // 2. Unauthenticated refused on every protected endpoint (401 unauthenticated)
    for (method, path, body) in [
        (Method::GET, "/me", None),
        (Method::PATCH, "/me", Some(json!({ "name": "x" }))),
        (Method::PUT, "/me/password", Some(json!({ "currentPassword": "a", "newPassword": "b" }))),
        (Method::GET, "/users", None),
        (Method::POST, "/users", Some(json!({ "userName": "bob", "password": "pw" }))),
        (Method::GET, "/users/id-alice", None),
        (Method::PATCH, "/users/id-alice", Some(json!({ "name": "x" }))),
        (Method::PUT, "/users/id-alice/password", Some(json!({ "newPassword": "x" }))),
        (Method::DELETE, "/users/id-alice", None),
    ] {
        let (status, _, res) = w.call(method.clone(), path, body, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "anon {method} {path}: {res}");
        assert_eq!(res["code"], "unauthenticated");
    }

    // 3. Admin JWT carries adm=true, but once demoted in SQLite every admin endpoint immediately returns 403
    let claims = w.signer.verify(&root, now_unix()).unwrap();
    assert!(claims.is_admin, "root JWT had adm=true when issued");
    w.conn().execute("UPDATE user SET is_admin = 0 WHERE id = 'id-root'", []).unwrap();

    for (method, path, body, tok) in admin_calls(&root) {
        let (status, _, res) = w.call(method.clone(), path, body, &tok).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "demoted admin {method} {path}: {res}");
        assert_eq!(res["code"], "forbidden");
    }

    // 4. Once deleted from SQLite, even /me immediately returns 401
    w.conn().execute("DELETE FROM user WHERE id = 'id-root'", []).unwrap();
    let (status, _, res) = w.call(Method::GET, "/me", None, &root).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{res}");

    assert_eq!(w.reached.load(Ordering::SeqCst), 0, "no /sonus/v1 request ever reaches Navidrome");
}

#[tokio::test]
async fn anti_csrf_ignores_cookie_and_query_jwt_and_rejects_setup_tokens() {
    let w = world(Options::default()).await;
    let root = w.token_for("root", "toor").await;

    // Cookie alone must be rejected
    let cookie_req = Request::builder().method(Method::GET).uri("/sonus/v1/users").header(header::COOKIE, format!("jwt={root}")).body(empty()).unwrap();
    let (status, _, body) = w.send(cookie_req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "cookie must not authenticate: {body}");

    // Query ?jwt= alone must be rejected
    let query_req = Request::builder().method(Method::GET).uri(format!("/sonus/v1/users?jwt={root}")).body(empty()).unwrap();
    let (status, _, body) = w.send(query_req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "query jwt must not authenticate: {body}");

    // Setup tokens must be rejected on both /me and /users
    for aud in ["sonus-2fa-setup", "sonus-2fa-first-admin"] {
        let now = now_unix();
        let setup_tok = w.signer.sign(&Claims {
            issuer: "ND".into(),
            subject: "root".into(),
            audience: vec![aud.into()],
            issued_at: now,
            expires_at: now + 600,
            user_id: "id-root".into(),
            is_admin: true,
            epoch: 0,
            id: String::new(),
        });
        let (status, _, body) = w.call(Method::GET, "/users", None, &setup_tok).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{aud} on /users: {body}");
        let (status, _, body) = w.call(Method::GET, "/me", None, &setup_tok).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{aud} on /me: {body}");
    }

    // CORS preflight answered locally, without Allow-Credentials
    let preflight = Request::builder()
        .method(Method::OPTIONS)
        .uri("/sonus/v1/users/id-alice")
        .header(header::ORIGIN, "https://app.example")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "DELETE")
        .body(empty())
        .unwrap();
    let (status, headers, _) = w.send(preflight).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).unwrap(), "*");
    assert!(headers.get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS).is_none(), "never allow credentials");
    assert!(headers.get(header::ACCESS_CONTROL_ALLOW_HEADERS).unwrap().to_str().unwrap().contains("X-ND-Authorization"));
    assert_eq!(headers.get(header::ACCESS_CONTROL_EXPOSE_HEADERS).unwrap(), "X-ND-Authorization");
    assert_eq!(headers.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
    assert_eq!(headers.get(header::X_FRAME_OPTIONS).unwrap(), "DENY");

    // Normal request with Origin carries security headers + sliding renewal token
    let req = Request::builder()
        .method(Method::GET)
        .uri("/sonus/v1/users")
        .header(header::ORIGIN, "https://app.example")
        .header("X-ND-Authorization", format!("Bearer {root}"))
        .body(empty())
        .unwrap();
    let (status, headers, _) = w.send(req).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).unwrap(), "*");
    assert!(headers.get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS).is_none());
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
    let renewed = headers.get("x-nd-authorization").expect("sliding session renewal").to_str().unwrap();
    let renewed_claims = w.signer.verify(renewed, now_unix()).unwrap();
    assert_eq!((renewed_claims.subject.as_str(), renewed_claims.user_id.as_str(), renewed_claims.is_admin), ("root", "id-root", true));

    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn body_limit_rate_limits_and_routing_errors() {
    let w = world(Options { auth_limit: 2, read_limit: 3, write_limit: 2, window: Duration::from_secs(60), ..Options::default() }).await;
    let root = w.token_for("root", "toor").await;

    // 404 & 405 never hit upstream
    let (status, _, body) = w.call(Method::GET, "/no-such-route", None, &root).await;
    assert_eq!((status, body["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
    let (status, headers, body) = w.call(Method::DELETE, "/users", None, &root).await;
    assert_eq!((status, body["code"].as_str()), (StatusCode::METHOD_NOT_ALLOWED, Some("method_not_allowed")));
    assert!(headers.get(header::ALLOW).is_some());

    // > 64 KiB body returns 413 payload_too_large (does not burn write limiter)
    let (status, _, body) = w.send_oversized(Method::POST, "/users", &root, None).await;
    assert_eq!((status, body["code"].as_str()), (StatusCode::PAYLOAD_TOO_LARGE, Some("payload_too_large")));

    // Read rate limit (3 per window)
    for _ in 0..3 {
        let (status, headers, _) = w.call(Method::GET, "/users", None, &root).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get("x-ratelimit-limit").unwrap(), "3");
    }
    let (status, headers, body) = w.call(Method::GET, "/users", None, &root).await;
    assert_eq!((status, body["code"].as_str()), (StatusCode::TOO_MANY_REQUESTS, Some("rate_limited")));
    assert!(headers.get(header::RETRY_AFTER).is_some());

    // Write rate limit (2 per window)
    for name in ["w1", "w2"] {
        let (status, _, _) = w.call(Method::POST, "/users", Some(json!({ "userName": name, "password": "pw" })), &root).await;
        assert_eq!(status, StatusCode::CREATED);
    }
    let (status, _, body) = w.call(Method::POST, "/users", Some(json!({ "userName": "w3", "password": "pw" })), &root).await;
    assert_eq!((status, body["code"].as_str()), (StatusCode::TOO_MANY_REQUESTS, Some("rate_limited")));

    // Password change rate limit (auth_limit = 2)
    for _ in 0..2 {
        let (status, _, _) = w.call(Method::PUT, "/me/password", Some(json!({ "currentPassword": "wrong", "newPassword": "new" })), &root).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let (status, _, body) = w.call(Method::PUT, "/me/password", Some(json!({ "currentPassword": "toor", "newPassword": "new" })), &root).await;
    assert_eq!((status, body["code"].as_str()), (StatusCode::TOO_MANY_REQUESTS, Some("rate_limited")));

    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn bootstrap_and_self_profile_and_password_change() {
    // Empty DB reports firstTime=true publicly
    let empty_world = world(Options { empty: true, policy: TwoFactor::Required, enable_user_editing: false, ..Options::default() }).await;
    let (status, _, boot) = empty_world.call(Method::GET, "/bootstrap", None, "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(boot["firstTime"], true);
    assert_eq!(boot["twoFactorMode"], "required");
    assert_eq!(boot["allowUserEditing"], false);
    assert_eq!(boot["legacyRetired"], false);

    // Populated DB with EnableUserEditing=false
    let locked = world(Options { enable_user_editing: false, ..Options::default() }).await;
    let (_, _, boot) = locked.call(Method::GET, "/bootstrap", None, "").await;
    assert_eq!(boot["firstTime"], false);
    let alice = locked.token_for("alice", "sesame").await;
    let root = locked.token_for("root", "toor").await;

    let (status, _, me) = locked.call(Method::GET, "/me", None, &alice).await;
    assert_eq!((status, me["userName"].as_str(), me["canEditProfile"].as_bool()), (StatusCode::OK, Some("alice"), Some(false)));
    let (status, _, res) = locked.call(Method::PATCH, "/me", Some(json!({ "name": "Alice B" })), &alice).await;
    assert_eq!((status, res["code"].as_str()), (StatusCode::FORBIDDEN, Some("user_editing_disabled")));
    let (status, _, res) = locked.call(Method::PUT, "/me/password", Some(json!({ "currentPassword": "sesame", "newPassword": "new" })), &alice).await;
    assert_eq!((status, res["code"].as_str()), (StatusCode::FORBIDDEN, Some("user_editing_disabled")));

    // Admin can still edit their own profile even when EnableUserEditing=false
    let (status, _, me) = locked.call(Method::PATCH, "/me", Some(json!({ "name": "Root Admin", "email": "root@example.com" })), &root).await;
    assert_eq!((status, me["name"].as_str(), me["email"].as_str()), (StatusCode::OK, Some("Root Admin"), Some("root@example.com")));

    // Populated DB with EnableUserEditing=true
    let w = world(Options { enable_user_editing: true, ..Options::default() }).await;
    let alice_old = w.token_for("alice", "sesame").await;
    let (status, _, me) = w.call(Method::PATCH, "/me", Some(json!({ "name": "Alice Music", "email": "alice@example.com" })), &alice_old).await;
    assert_eq!(
        (status, me["name"].as_str(), me["email"].as_str(), me["isAdmin"].as_bool()),
        (StatusCode::OK, Some("Alice Music"), Some("alice@example.com"), Some(false))
    );

    // Wrong current password rejected without bumping token_epoch
    let (status, _, res) = w.call(Method::PUT, "/me/password", Some(json!({ "currentPassword": "wrong", "newPassword": "newpw" })), &alice_old).await;
    assert_eq!((status, res["code"].as_str(), res["field"].as_str()), (StatusCode::FORBIDDEN, Some("invalid_password"), Some("currentPassword")));
    let (status, _, _) = w.call(Method::GET, "/me", None, &alice_old).await;
    assert_eq!(status, StatusCode::OK, "failed password change left session valid");

    // Correct current password bumps epoch, revokes old JWT, issues fresh JWT, and seals password compatibly
    let (status, headers, res) =
        w.call(Method::PUT, "/me/password", Some(json!({ "currentPassword": "sesame", "newPassword": "new-secret-pw" })), &alice_old).await;
    assert_eq!(status, StatusCode::OK);
    let new_token = res["token"].as_str().unwrap();
    assert_eq!(headers.get("x-nd-authorization").unwrap().to_str().unwrap(), new_token);

    let (status, _, revoked) = w.call(Method::GET, "/me", None, &alice_old).await;
    assert_eq!((status, revoked["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("session_revoked")));
    let (status, _, _) = w.call(Method::GET, "/me", None, new_token).await;
    assert_eq!(status, StatusCode::OK);

    // Old password no longer logs in; new password logs in via /auth/login
    assert_eq!(w.auth_login("alice", "sesame").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(w.auth_login("alice", "new-secret-pw").await.0, StatusCode::OK);
}

#[tokio::test]
async fn user_crud_pagination_sorting_safety_guards_and_go_db_layout() {
    let w = world(Options { policy: TwoFactor::Required, base_path: "/music", ..Options::default() }).await;
    // With policy=Required root has two-step verification and a session JWT issued directly (as after a 2FA sign-in);
    // the operations that take the acting admin's code get one of root's recovery codes
    database::add_two_factor(&w.conn(), "id-root", true);
    let db = Db::open(&w.database).unwrap();
    let codes = std::cell::RefCell::new(auth::store::new_recovery_codes(&db, "id-root").unwrap());
    let coded = |mut body: Value| {
        body["code"] = json!(codes.borrow_mut().pop().expect("a recovery code left"));
        body
    };
    let now = now_unix();
    let root = w.signer.sign(&Claims {
        issuer: "ND".into(),
        subject: "root".into(),
        audience: Vec::new(),
        issued_at: now,
        expires_at: now + 3600,
        user_id: "id-root".into(),
        is_admin: true,
        epoch: 0,
        id: String::new(),
    });

    // Create regular user with enrolment code and omitted name (auto-titled like Go)
    let (status, _, created) = w
        .call(
            Method::POST,
            "/users",
            Some(coded(json!({ "userName": "mary ann", "email": "mary@example.com", "password": "pw-1", "isAdmin": false, "issueEnrolmentCode": true }))),
            &root,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let mary_id = created["user"]["id"].as_str().unwrap().to_string();
    assert_eq!(created["user"]["userName"], "mary ann");
    assert_eq!(created["user"]["name"], "Mary Ann", "auto-titled like Go cases.Title");
    assert_eq!(created["user"]["isAdmin"], false);
    assert_eq!(created["user"]["hasPendingEnrolment"], true);
    assert!(created["user"].get("password").is_none(), "never expose password");
    let enrol_code = created["enrolmentCode"].as_str().expect("enrolment code issued");
    assert_eq!(enrol_code.len(), 14, "xxxx-xxxx-xxxx");
    assert!(created["enrolmentExpiresAt"].is_string());

    // Verify Go-compatible columns directly in SQLite
    {
        let conn = w.conn();
        let (sealed, scrobble_filter, epoch, last_login, created_at): (String, String, i64, Option<String>, String) = conn
            .query_row("SELECT password, scrobble_filter, token_epoch, last_login_at, created_at FROM user WHERE id = ?1", [&mary_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap();
        assert_eq!(w.keys.open(&sealed).unwrap(), b"pw-1", "password decrypts with Navidrome AES-256-GCM key");
        assert_eq!(scrobble_filter, "");
        assert_eq!(epoch, 0);
        assert!(last_login.is_none());
        assert!(!created_at.is_empty());
        let libs: Vec<i64> = conn
            .prepare("SELECT library_id FROM user_library WHERE user_id = ?1")
            .unwrap()
            .query_map([&mary_id], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(libs, vec![1], "regular user auto-granted default library");
    }

    // Case-insensitive duplicate username rejected with 409 username_taken
    let (status, _, dup) = w.call(Method::POST, "/users", Some(json!({ "userName": "MARY ANN", "password": "pw" })), &root).await;
    assert_eq!((status, dup["code"].as_str(), dup["field"].as_str()), (StatusCode::CONFLICT, Some("username_taken"), Some("userName")));

    // Add a CJK user + a player + an app password to verify search, pagination, sorting, and counts
    let (status, _, cjk) =
        w.call(Method::POST, "/users", Some(coded(json!({ "userName": "lin_xiyu", "name": "林夕雨", "password": "pw-2", "isAdmin": true }))), &root).await;
    assert_eq!(status, StatusCode::CREATED);
    let lin_id = cjk["user"]["id"].as_str().unwrap().to_string();
    {
        let conn = w.conn();
        database::add_app_password(&conn, &w.keys, &lin_id, "ap-1", "secret-app-pw");
        conn.execute("INSERT INTO player (id, name, user_id, client) VALUES ('pl-1', 'Web', ?1, 'Sonus')", [&lin_id]).unwrap();
    }

    // List with search (escaping '_' literally!), sorting, pagination
    let (status, _, list) = w.call(Method::GET, "/users?limit=2&offset=0&sort=userName&order=asc", None, &root).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((list["total"].as_i64(), list["limit"].as_i64(), list["offset"].as_i64()), (Some(4), Some(2), Some(0)));
    assert_eq!(list["items"].as_array().unwrap().len(), 2);

    let (status, _, found_under) = w.call(Method::GET, "/users?q=lin_x", None, &root).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found_under["total"], 1);
    assert_eq!(found_under["items"][0]["appPasswordCount"], 1);
    assert_eq!(found_under["items"][0]["playerCount"], 1);

    let (status, _, not_wildcard) = w.call(Method::GET, "/users?q=lin%25", None, &root).await;
    assert_eq!((status, not_wildcard["total"].as_i64()), (StatusCode::OK, Some(0)), "% must be matched literally, not as wildcard");

    // Invalid pagination / sort returns 400
    assert_eq!(w.call(Method::GET, "/users?limit=0", None, &root).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(w.call(Method::GET, "/users?sort=password", None, &root).await.0, StatusCode::BAD_REQUEST);

    // Get detail
    let (status, _, detail) = w.call(Method::GET, &format!("/users/{mary_id}"), None, &root).await;
    assert_eq!((status, detail["hasPendingEnrolment"].as_bool()), (StatusCode::OK, Some(true)));
    assert!(detail["enrolmentExpiresAt"].is_string());

    // Patch user preserves created_at, password, scrobble_filter, token_epoch
    let created_before: String = w.conn().query_row("SELECT created_at FROM user WHERE id = ?1", [&mary_id], |r| r.get(0)).unwrap();
    let (status, _, updated) = w
        .call(
            Method::PATCH,
            &format!("/users/{mary_id}"),
            Some(coded(json!({ "userName": "mary", "name": "Mary A.", "email": "m@example.com", "isAdmin": true }))),
            &root,
        )
        .await;
    assert_eq!(
        (status, updated["userName"].as_str(), updated["name"].as_str(), updated["isAdmin"].as_bool()),
        (StatusCode::OK, Some("mary"), Some("Mary A."), Some(true))
    );
    let created_after: String = w.conn().query_row("SELECT created_at FROM user WHERE id = ?1", [&mary_id], |r| r.get(0)).unwrap();
    assert_eq!(created_after, created_before, "created_at must never be overwritten on update");

    // Reset target user password: bumps target epoch, leaves admin epoch at 0
    let mary_jwt_before = w.signer.sign(&Claims {
        issuer: "ND".into(),
        subject: "mary".into(),
        audience: Vec::new(),
        issued_at: now,
        expires_at: now + 3600,
        user_id: mary_id.clone(),
        is_admin: true,
        epoch: 0,
        id: String::new(),
    });
    let (status, _, _) = w.call(Method::PUT, &format!("/users/{mary_id}/password"), Some(coded(json!({ "newPassword": "pw-reset-2" }))), &root).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(w.call(Method::GET, "/me", None, &mary_jwt_before).await.0, StatusCode::UNAUTHORIZED, "target session revoked");
    assert_eq!(w.call(Method::GET, "/me", None, &root).await.0, StatusCode::OK, "admin session stays valid");
    let sealed_after: String = w.conn().query_row("SELECT password FROM user WHERE id = ?1", [&mary_id], |r| r.get(0)).unwrap();
    assert_eq!(w.keys.open(&sealed_after).unwrap(), b"pw-reset-2");

    // Admin cannot demote or delete self
    let (status, _, res) = w.call(Method::PATCH, "/users/id-root", Some(json!({ "isAdmin": false })), &root).await;
    assert_eq!((status, res["code"].as_str()), (StatusCode::FORBIDDEN, Some("cannot_demote_self")));
    let (status, _, res) = w.call(Method::DELETE, "/users/id-root", None, &root).await;
    assert_eq!((status, res["code"].as_str()), (StatusCode::FORBIDDEN, Some("cannot_delete_self")));

    // Delete lin_xiyu & mary (cascades app passwords, players, enrolment codes, user_library)
    assert_eq!(w.call(Method::DELETE, &format!("/users/{lin_id}"), Some(coded(json!({}))), &root).await.0, StatusCode::NO_CONTENT);
    assert_eq!(w.call(Method::DELETE, &format!("/users/{mary_id}"), Some(coded(json!({}))), &root).await.0, StatusCode::NO_CONTENT);
    {
        let conn = w.conn();
        let left_apps: i64 = conn.query_row("SELECT count(*) FROM sonus_app_password WHERE user_id = ?1", [&lin_id], |r| r.get(0)).unwrap();
        let left_players: i64 = conn.query_row("SELECT count(*) FROM player WHERE user_id = ?1", [&lin_id], |r| r.get(0)).unwrap();
        let left_libs: i64 = conn.query_row("SELECT count(*) FROM user_library WHERE user_id = ?1", [&mary_id], |r| r.get(0)).unwrap();
        let left_codes: i64 = conn.query_row("SELECT count(*) FROM sonus_enrolment_code WHERE user_id = ?1", [&mary_id], |r| r.get(0)).unwrap();
        assert_eq!((left_apps, left_players, left_libs, left_codes), (0, 0, 0, 0));
    }
    assert_eq!(w.call(Method::GET, &format!("/users/{mary_id}"), None, &root).await.0, StatusCode::NOT_FOUND);

    // Cannot demote or delete the last remaining admin (simulate another actor or direct check via second admin demoted first)
    let (_, _, tmp) = w.call(Method::POST, "/users", Some(coded(json!({ "userName": "admin2", "password": "pw", "isAdmin": true }))), &root).await;
    let admin2_id = tmp["user"]["id"].as_str().unwrap().to_string();
    // taking another admin's role away, and renaming an admin, take the code too (the /auth review of 2026-12-21)
    let (status, _, res) = w.call(Method::PATCH, &format!("/users/{admin2_id}"), Some(json!({ "isAdmin": false })), &root).await;
    assert_eq!((status, res["twoFactor"].as_str()), (StatusCode::FORBIDDEN, Some("code")), "{res}");
    let (status, _, res) = w.call(Method::PATCH, &format!("/users/{admin2_id}"), Some(json!({ "userName": "admin3" })), &root).await;
    assert_eq!((status, res["twoFactor"].as_str()), (StatusCode::FORBIDDEN, Some("code")), "{res}");
    let (status, _, res) = w.call(Method::PATCH, "/users/id-root", Some(json!({ "userName": "rooty" })), &root).await;
    assert_eq!((status, res["twoFactor"].as_str()), (StatusCode::FORBIDDEN, Some("code")), "one's own name too: {res}");
    // the form sends every field: one sent as it is changes nothing that takes the code
    let same = json!({ "userName": "admin2", "name": "Admin Two", "email": "", "isAdmin": true });
    assert_eq!(w.call(Method::PATCH, &format!("/users/{admin2_id}"), Some(same), &root).await.0, StatusCode::OK);
    assert_eq!(w.call(Method::PATCH, &format!("/users/{admin2_id}"), Some(coded(json!({ "isAdmin": false }))), &root).await.0, StatusCode::OK);
    // Now root is the ONLY admin. Even if admin2 somehow calls? No, admin2 is not admin anymore; test deleting/demoting
    // when only 1 admin exists by having admin2 promoted back and demoting root, then checking last_admin!
    assert_eq!(w.call(Method::PATCH, &format!("/users/{admin2_id}"), Some(coded(json!({ "isAdmin": true }))), &root).await.0, StatusCode::OK);
    let admin2_jwt = w.signer.sign(&Claims {
        issuer: "ND".into(),
        subject: "admin2".into(),
        audience: Vec::new(),
        issued_at: now,
        expires_at: now + 3600,
        user_id: admin2_id.clone(),
        is_admin: true,
        epoch: 0,
        id: String::new(),
    });
    database::add_two_factor(&w.conn(), &admin2_id, true);
    let admin2_code = auth::store::new_recovery_codes(&db, &admin2_id).unwrap().remove(0);
    assert_eq!(w.call(Method::DELETE, "/users/id-root", Some(json!({ "code": admin2_code })), &admin2_jwt).await.0, StatusCode::NO_CONTENT);
    // Now admin2 is the last admin. Through the API that is guarded by "not yourself": the acting admin is read again
    // inside the write (they must still be an admin) and cannot target themselves, so there is always another admin
    // and `last_admin` is only a second guard against a race; what answers here is `cannot_delete_self`.
    let (status, _, res) = w.call(Method::DELETE, &format!("/users/{admin2_id}"), None, &admin2_jwt).await;
    assert_eq!((status, res["code"].as_str()), (StatusCode::FORBIDDEN, Some("cannot_delete_self")));
    let admins: i64 = w.conn().query_row("SELECT count(*) FROM user WHERE is_admin = 1", [], |r| r.get(0)).unwrap();
    assert_eq!(admins, 1);
    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}

/// A request to `/sonus/v1` with a body of the given content type, as a cross-site form would send it.
fn form_post(path: &str, content_type: &str, body: &str, token: &str, proxy_user: &str) -> Request<TestBody> {
    let mut req = Request::builder().method(Method::POST).uri(format!("/sonus/v1{path}")).header(header::CONTENT_TYPE, content_type);
    if !token.is_empty() {
        req = req.header("X-ND-Authorization", format!("Bearer {token}"));
    }
    if !proxy_user.is_empty() {
        req = req.header("Remote-User", proxy_user);
    }
    req.body(full(body.to_string())).unwrap()
}

#[tokio::test]
async fn the_identity_is_the_session_token_alone_and_bodies_are_json() {
    // a trusted proxy that names root in Remote-User, and /auth signing anyone in as root (DevAutoLoginUsername): /auth
    // takes each of them (the control), /sonus/v1 neither
    for (options, proxy_user) in [(Options { trusted_proxy: true, ..Options::default() }, "root"), (Options { auto_login: "root", ..Options::default() }, "")] {
        let w = world(options).await;
        let with_proxy_user = |path: &str| {
            let req = Request::builder().method(Method::GET).uri(path);
            let req = if proxy_user.is_empty() { req } else { req.header("Remote-User", proxy_user) };
            req.body(empty()).unwrap()
        };
        let (status, _, body) = w.send(with_proxy_user("/auth/2fa")).await;
        assert_eq!(status, StatusCode::OK, "the control: /auth knows the caller ({proxy_user:?}): {body}");
        let users_before: i64 = w.conn().query_row("SELECT count(*) FROM user", [], |r| r.get(0)).unwrap();

        let (status, headers, body) = w.send(with_proxy_user("/sonus/v1/users")).await;
        assert_eq!((status, body["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("unauthenticated")), "{proxy_user:?}: {body}");
        assert!(headers.get("x-nd-authorization").is_none(), "no session is made up for a request without a token");
        // the cross-site form: `<input name='{"userName":"x","password":"p","isAdmin":true,"a":"' value='"}'>` sent as
        // text/plain is this body, which is JSON
        let csrf = r#"{"userName":"x","password":"p","isAdmin":true,"a":"="}"#;
        assert!(serde_json::from_str::<Value>(csrf).is_ok(), "the form's body is JSON");
        let (status, _, body) = w.send(form_post("/users", "text/plain", csrf, "", proxy_user)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{proxy_user:?}: {body}");
        let users_after: i64 = w.conn().query_row("SELECT count(*) FROM user", [], |r| r.get(0)).unwrap();
        assert_eq!(users_before, users_after);
        assert_eq!(w.reached.load(Ordering::SeqCst), 0);
    }

    let w = world(Options::default()).await;
    let users_before: i64 = w.conn().query_row("SELECT count(*) FROM user", [], |r| r.get(0)).unwrap();
    // a token that does not verify is refused before its body is read: a body that never comes is not waited for
    let now = now_unix();
    let forged = Signer::new(b"not-the-servers-secret").sign(&Claims {
        issuer: "ND".into(),
        subject: "root".into(),
        issued_at: now,
        expires_at: now + 600,
        user_id: "id-root".into(),
        is_admin: true,
        ..Claims::default()
    });
    let root = w.token_for("root", "toor").await;
    let never_ending = |token: &str| {
        let (chunks, body) = channel_body();
        let req = Request::builder()
            .method(Method::POST)
            .uri("/sonus/v1/users")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_LENGTH, "100")
            .header("X-ND-Authorization", format!("Bearer {token}"))
            .body(body)
            .unwrap();
        (chunks, send(w.gateway, req))
    };
    for token in ["x", forged.as_str()] {
        let (_chunks, sent) = never_ending(token);
        let response = tokio::time::timeout(Duration::from_secs(5), sent).await.expect("answered without the body");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    // the control: with a real token the body is waited for
    let (_chunks, sent) = never_ending(&root);
    assert!(tokio::time::timeout(Duration::from_secs(1), sent).await.is_err(), "a real token's body is read");

    // with a real token, a body that is not JSON is refused: 415, nothing written
    for content_type in
        ["text/plain", "application/x-www-form-urlencoded", "multipart/form-data; boundary=x", "application/json; charset=latin1", "application/jsonx"]
    {
        let (status, _, body) = w.send(form_post("/users", content_type, r#"{"userName":"x","password":"p"}"#, &root, "")).await;
        assert_eq!((status, body["code"].as_str()), (StatusCode::UNSUPPORTED_MEDIA_TYPE, Some("unsupported_media_type")), "{content_type}: {body}");
    }
    for content_type in ["application/json", "application/json; charset=utf-8", "Application/JSON;charset=UTF-8"] {
        let (status, _, body) = w.send(form_post("/users", content_type, r#"{"userName":"ok-json","password":"p"}"#, &root, "")).await;
        assert_eq!(status, StatusCode::CREATED, "{content_type}: {body}");
        let id = body["user"]["id"].as_str().unwrap().to_string();
        assert_eq!(w.call(Method::DELETE, &format!("/users/{id}"), None, &root).await.0, StatusCode::NO_CONTENT);
    }
    let users_after: i64 = w.conn().query_row("SELECT count(*) FROM user", [], |r| r.get(0)).unwrap();
    assert_eq!(users_before, users_after);
    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn renewal_keeps_the_tokens_audience() {
    let w = world(Options::default()).await;
    let now = now_unix();
    let scoped = w.signer.sign(&Claims {
        issuer: "ND".into(),
        subject: "root".into(),
        audience: vec!["other".into(), "native".into()],
        issued_at: now,
        expires_at: now + 600,
        user_id: "id-root".into(),
        is_admin: true,
        epoch: 0,
        id: String::new(),
    });
    let (status, headers, _) = w.call(Method::GET, "/me", None, &scoped).await;
    assert_eq!(status, StatusCode::OK);
    let renewed = headers["x-nd-authorization"].to_str().unwrap().to_string();
    let claims = w.signer.verify(&renewed, now_unix()).unwrap();
    assert_eq!(claims.audience, vec!["other".to_string(), "native".to_string()], "the audience is kept, not widened");
    assert!(claims.expires_at > now + 600, "the expiry moves");
    // a session from /auth/login keeps its own (empty) audience
    let root = w.token_for("root", "toor").await;
    let before = w.signer.verify(&root, now_unix()).unwrap().audience;
    let (_, headers, _) = w.call(Method::GET, "/users", None, &root).await;
    let after = w.signer.verify(headers["x-nd-authorization"].to_str().unwrap(), now_unix()).unwrap().audience;
    assert_eq!(before, after);
}

#[tokio::test]
async fn the_five_dangerous_operations_take_the_acting_admins_code() {
    let w = world(Options { policy: TwoFactor::Optional, ..Options::default() }).await;
    // root turns two-step verification on (optional policy: the session is the setup token, with the password)
    let session = w.token_for("root", "toor").await;
    let auth_post = |path: &str, body: Value, token: &str| {
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/auth{path}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("X-ND-Authorization", format!("Bearer {token}"))
            .body(full(body.to_string()))
            .unwrap();
        w.send(req)
    };
    let (status, _, body) = auth_post("/2fa/setup", json!({ "password": "toor" }), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let secret = body["secret"].as_str().unwrap().to_string();
    let (status, _, body) = auth_post("/2fa/confirm", json!({ "code": totp::code(&secret, now_unix()).unwrap() }), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let root = body["token"].as_str().unwrap().to_string();
    let mut codes: Vec<String> = body["recoveryCodes"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect();
    let mut code = move || codes.remove(0);

    let refused = |answer: Answer, what: &str, expected: &str| {
        let (status, _, body) = answer;
        assert_eq!((status, body["code"].as_str(), body["twoFactor"].as_str()), (StatusCode::FORBIDDEN, Some(expected), Some("code")), "{what}: {body}");
    };

    // 1. creating an admin
    let admin = json!({ "userName": "boss", "password": "pw", "isAdmin": true });
    refused(w.call(Method::POST, "/users", Some(admin.clone()), &root).await, "admin, no code", "code_required");
    let mut wrong = admin.clone();
    wrong["code"] = json!("000000");
    refused(w.call(Method::POST, "/users", Some(wrong), &root).await, "admin, wrong code", "invalid_code");
    assert_eq!(w.conn().query_row("SELECT count(*) FROM user WHERE user_name = 'boss'", [], |r| r.get::<_, i64>(0)).unwrap(), 0, "nothing made");
    let mut right = admin.clone();
    right["code"] = json!(code());
    let (status, _, made) = w.call(Method::POST, "/users", Some(right), &root).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    // a plain user takes none
    let (status, _, plain) = w.call(Method::POST, "/users", Some(json!({ "userName": "plain", "password": "pw" })), &root).await;
    assert_eq!(status, StatusCode::CREATED, "{plain}");
    let plain_id = plain["user"]["id"].as_str().unwrap().to_string();

    // the code is checked after everything else: a request refused for another reason does not spend it (one recovery
    // code, sent with each of these, then makes plain an admin below)
    let kept = code();
    for (method, path, body, expected) in [
        (Method::POST, "/users".to_string(), json!({ "userName": "ALICE", "password": "pw", "isAdmin": true, "code": kept }), "username_taken"),
        (Method::POST, "/users".to_string(), json!({ "userName": "ok\u{200B}", "password": "pw", "isAdmin": true, "code": kept }), "validation_failed"),
        (Method::POST, "/users".to_string(), json!({ "userName": "nopw", "password": "", "issueEnrolmentCode": true, "code": kept }), "validation_failed"),
        (Method::PATCH, format!("/users/{plain_id}"), json!({ "isAdmin": true, "userName": "alice", "code": kept }), "username_taken"),
        (Method::PATCH, "/users/nobody".to_string(), json!({ "isAdmin": true, "code": kept }), "not_found"),
        (Method::PUT, "/users/id-alice/password".to_string(), json!({ "newPassword": "", "code": kept }), "validation_failed"),
        (Method::PUT, "/users/nobody/password".to_string(), json!({ "newPassword": "pw", "code": kept }), "not_found"),
        (Method::DELETE, "/users/nobody".to_string(), json!({ "code": kept }), "not_found"),
    ] {
        let (status, _, body) = w.call(method.clone(), &path, Some(body), &root).await;
        assert_eq!(body["code"].as_str(), Some(expected), "{method} {path}: {status} {body}");
    }

    // 2. issuing an enrolment code at creation (asked for even where the policy issues none)
    refused(
        w.call(Method::POST, "/users", Some(json!({ "userName": "enrol", "password": "pw", "issueEnrolmentCode": true })), &root).await,
        "enrolment, no code",
        "code_required",
    );

    // 3. making someone admin: the code; editing a name, or an admin as an admin, none
    refused(w.call(Method::PATCH, &format!("/users/{plain_id}"), Some(json!({ "isAdmin": true })), &root).await, "promote", "code_required");
    assert_eq!(w.call(Method::PATCH, &format!("/users/{plain_id}"), Some(json!({ "name": "Plain Jane" })), &root).await.0, StatusCode::OK);
    let (status, _, body) = w.call(Method::PATCH, &format!("/users/{plain_id}"), Some(json!({ "isAdmin": true, "code": kept })), &root).await;
    assert_eq!((status, &body["isAdmin"]), (StatusCode::OK, &json!(true)), "the code kept above: {body}");
    assert_eq!(w.call(Method::PATCH, &format!("/users/{plain_id}"), Some(json!({ "isAdmin": true, "name": "Jane" })), &root).await.0, StatusCode::OK);

    // 4. someone else's password: the code; one's own: not this route
    refused(w.call(Method::PUT, "/users/id-alice/password", Some(json!({ "newPassword": "new-pw" })), &root).await, "reset", "code_required");
    assert_eq!(w.auth_login("alice", "sesame").await.0, StatusCode::OK, "alice's password is unchanged");
    let (status, _, body) = w.call(Method::PUT, "/users/id-root/password", Some(json!({ "newPassword": "x", "code": code() })), &root).await;
    assert_eq!((status, body["code"].as_str()), (StatusCode::FORBIDDEN, Some("use_me_password")), "{body}");
    assert_eq!(
        w.call(Method::PUT, "/users/id-alice/password", Some(json!({ "newPassword": "new-pw", "code": code() })), &root).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(w.auth_login("alice", "new-pw").await.0, StatusCode::OK);

    // 5. deleting a user: the code, in X-Sonus-OTP (a DELETE body may be dropped by a proxy) or in the body
    refused(w.call(Method::DELETE, &format!("/users/{plain_id}"), None, &root).await, "delete", "code_required");
    let delete_with_header = Request::builder()
        .method(Method::DELETE)
        .uri(format!("/sonus/v1/users/{plain_id}"))
        .header("X-ND-Authorization", format!("Bearer {root}"))
        .header("X-Sonus-OTP", code())
        .body(empty())
        .unwrap();
    assert_eq!(w.send(delete_with_header).await.0, StatusCode::NO_CONTENT);
    let boss_id = made["user"]["id"].as_str().unwrap().to_string();
    assert_eq!(w.call(Method::DELETE, &format!("/users/{boss_id}"), Some(json!({ "code": code() })), &root).await.0, StatusCode::NO_CONTENT);

    // an admin without two-step verification (optional, not set up) is asked for none
    let (status, _, body) =
        w.call(Method::POST, "/users", Some(json!({ "userName": "admin3", "password": "pw3", "isAdmin": true, "code": code() })), &root).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let admin3 = w.token_for("admin3", "pw3").await;
    let (status, _, body) = w.call(Method::POST, "/users", Some(json!({ "userName": "admin4", "password": "pw", "isAdmin": true })), &admin3).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // wrong codes count with /auth's, per account: ten in an hour, then none is looked at, here or there
    // (one wrong code was sent above: nine more make ten)
    for _ in 0..9 {
        let (status, _, _) = w.call(Method::DELETE, "/users/id-alice", Some(json!({ "code": "000000" })), &root).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let (status, _, body) = w.call(Method::DELETE, "/users/id-alice", Some(json!({ "code": code() })), &root).await;
    assert_eq!((status, body["code"].as_str()), (StatusCode::TOO_MANY_REQUESTS, Some("too_many_codes")), "{body}");
    let (status, _, _) = auth_post("/2fa/users/id-alice/reset", json!({ "code": code() }), &root).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "the same count at /auth");
    assert_eq!(w.conn().query_row("SELECT count(*) FROM user WHERE id = 'id-alice'", [], |r| r.get::<_, i64>(0)).unwrap(), 1, "alice stays");
    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_promotion_raced_by_a_demotion_still_takes_the_code() {
    // the handler found the target an admin (no code needed); by the write they are not: the write refuses
    let w = world(Options::default()).await;
    let db = Db::open(&w.database).unwrap();
    let promote = || admin::users::UpdateUserInput { user_name: None, name: None, email: None, is_admin: Some(true) };
    let refused = admin::users::update_user(&db, "id-alice", "id-root", promote(), false);
    assert!(matches!(refused, Err(admin::users::UserError::CodeRequired)), "{refused:?}");
    let alice_admin = || w.conn().query_row("SELECT is_admin FROM user WHERE id = 'id-alice'", [], |r| r.get::<_, bool>(0)).unwrap();
    assert!(!alice_admin(), "nothing written");
    let (detail, _) = admin::users::update_user(&db, "id-alice", "id-root", promote(), true).unwrap();
    assert!(detail.summary.is_admin && alice_admin(), "with the code checked");
    // an admin edited as an admin takes none
    admin::users::update_user(&db, "id-alice", "id-root", promote(), false).unwrap();
}

#[tokio::test]
async fn under_required_an_admin_without_two_step_verification_is_refused_the_dangerous_operations() {
    // a session opened before the policy became `required` (sign-ins under it give no session without a setup)
    let w = world(Options { policy: TwoFactor::Required, ..Options::default() }).await;
    let now = now_unix();
    let root = w.signer.sign(&Claims {
        issuer: "ND".into(),
        subject: "root".into(),
        issued_at: now,
        expires_at: now + 600,
        user_id: "id-root".into(),
        is_admin: true,
        ..Claims::default()
    });
    assert_eq!(w.call(Method::GET, "/users", None, &root).await.0, StatusCode::OK, "the session works");
    let (status, _, body) = w.call(Method::DELETE, "/users/id-alice", None, &root).await;
    assert_eq!((status, body["code"].as_str()), (StatusCode::FORBIDDEN, Some("two_factor_setup_required")), "{body}");
    let (status, _, body) = w.call(Method::POST, "/users", Some(json!({ "userName": "boss", "password": "pw", "isAdmin": true })), &root).await;
    assert_eq!((status, body["code"].as_str()), (StatusCode::FORBIDDEN, Some("two_factor_setup_required")), "{body}");
    let users: i64 = w.conn().query_row("SELECT count(*) FROM user", [], |r| r.get(0)).unwrap();
    assert_eq!(users, 2, "nobody made or deleted");
    // the way out: /auth lets them make themself an enrolment code, to set two-step verification up with, with their
    // password (the session alone, which may be a stolen one, is not enough)
    let own_code = |body: &'static str| {
        Request::builder()
            .method(Method::POST)
            .uri("/auth/2fa/users/id-root/enrolment-code")
            .header(header::CONTENT_TYPE, "application/json")
            .header("X-ND-Authorization", format!("Bearer {root}"))
            .body(full(body))
            .unwrap()
    };
    for (body, expected) in [("", "Your password is required for your own two-step verification"), (r#"{"password":"nope"}"#, "Wrong password")] {
        let (status, _, answer) = w.send(own_code(body)).await;
        assert_eq!((status, answer["error"].as_str()), (StatusCode::FORBIDDEN, Some(expected)), "{body}: {answer}");
    }
    assert_eq!(w.send(own_code(r#"{"password":7}"#)).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    // resetting one's own, which also answers an enrolment code, the same
    let own_reset = |body: &'static str| {
        Request::builder()
            .method(Method::POST)
            .uri("/auth/2fa/users/id-root/reset")
            .header(header::CONTENT_TYPE, "application/json")
            .header("X-ND-Authorization", format!("Bearer {root}"))
            .body(full(body))
            .unwrap()
    };
    let (status, _, answer) = w.send(own_reset("")).await;
    assert_eq!((status, answer["error"].as_str()), (StatusCode::FORBIDDEN, Some("Your password is required for your own two-step verification")), "{answer}");
    assert!(answer.get("enrolmentCode").is_none());
    let (status, _, answer) = w.send(own_reset(r#"{"password":"toor"}"#)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["enrolmentCode"].is_string(), "{answer}");
    let (status, _, body) = w.send(own_code(r#"{"password":"toor"}"#)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["enrolmentCode"].is_string(), "{body}");
    // for someone else: refused, as here (the /auth review of 2026-12-21; before, such an admin was asked for no code)
    let req = Request::builder()
        .method(Method::POST)
        .uri("/auth/2fa/users/id-alice/enrolment-code")
        .header(header::CONTENT_TYPE, "application/json")
        .header("X-ND-Authorization", format!("Bearer {root}"))
        .body(full(""))
        .unwrap();
    let (status, _, answer) = w.send(req).await;
    assert_eq!((status, answer["code"].as_str()), (StatusCode::FORBIDDEN, Some("two_factor_setup_required")), "{answer}");
}

#[tokio::test]
async fn a_token_made_before_renaming_oneself_still_works() {
    // a slow request's renewal can bring back a token with the old name: the user is found by the token's id
    let w = world(Options::default()).await;
    let before = w.token_for("root", "toor").await;
    let (status, _, body) = w.call(Method::PATCH, "/users/id-root", Some(json!({ "userName": "rooty" })), &before).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, headers, body) = w.call(Method::GET, "/me", None, &before).await;
    assert_eq!((status, body["userName"].as_str()), (StatusCode::OK, Some("rooty")), "{body}");
    let renewed = w.signer.verify(headers["x-nd-authorization"].to_str().unwrap(), now_unix()).unwrap();
    assert_eq!(renewed.subject, "rooty", "the renewal carries the new name");
    let req = Request::builder().method(Method::GET).uri("/auth/2fa").header("X-ND-Authorization", format!("Bearer {before}")).body(empty()).unwrap();
    assert_eq!(w.send(req).await.0, StatusCode::OK, "/auth too");
    // a new user with the old name does not inherit it
    let (status, _, body) = w.call(Method::POST, "/users", Some(json!({ "userName": "root", "password": "pw2" })), &before).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, _, body) = w.call(Method::GET, "/me", None, &before).await;
    assert_eq!((status, body["userName"].as_str()), (StatusCode::OK, Some("rooty")), "{body}");
}

#[tokio::test]
async fn usernames_with_spaces_at_the_ends_or_invisible_characters_are_refused() {
    let w = world(Options::default()).await;
    let root = w.token_for("root", "toor").await;
    let bad = [
        // spaces at the ends, control and format (Cf) characters
        " bob",
        "bob ",
        "\tbob",
        "root\u{200B}",
        "\u{FEFF}admin",
        "a\u{202E}b",
        "x\u{00AD}y",
        // spaces other than the ordinary one
        "john\u{00A0}smith",
        "john\u{3000}smith",
        "john\u{2009}smith",
        // invisible outside Cf
        "ro\u{034F}ot",
        "root\u{FE0F}",
        "\u{3164}",
        "a\u{115F}",
        "\u{2800}",
        "a\u{2028}b",
    ];
    for name in bad {
        let (status, _, body) = w.call(Method::POST, "/users", Some(json!({ "userName": name, "password": "pw" })), &root).await;
        assert_eq!((status, body["field"].as_str()), (StatusCode::BAD_REQUEST, Some("userName")), "{name:?}: {body}");
        let (status, _, body) = w.call(Method::PATCH, "/users/id-alice", Some(json!({ "userName": name })), &root).await;
        assert_eq!((status, body["field"].as_str()), (StatusCode::BAD_REQUEST, Some("userName")), "PATCH {name:?}: {body}");
    }
    let alice: String = w.conn().query_row("SELECT user_name FROM user WHERE id = 'id-alice'", [], |r| r.get(0)).unwrap();
    assert_eq!(alice, "alice");
    let (status, _, body) = w.call(Method::POST, "/users", Some(json!({ "userName": "john smith", "password": "pw" })), &root).await;
    assert_eq!(status, StatusCode::CREATED, "the ordinary space inside a name: {body}");
    // kept as sent otherwise: no trimming, no normalisation
    let (status, _, body) = w.call(Method::POST, "/users", Some(json!({ "userName": "José", "password": "pw" })), &root).await;
    assert_eq!((status, &body["user"]["userName"]), (StatusCode::CREATED, &json!("José")), "{body}");
}

#[tokio::test]
async fn deleting_a_user_cleans_up_plugins_as_go_does() {
    let w = world(Options::default()).await;
    w.conn()
        .execute_batch(
            // Navidrome's own `plugin` table (common/admin.sql)
            "INSERT INTO plugin (id, path, manifest, enabled, all_users, users, sha256, created_at, updated_at) VALUES
                 ('shared', '/p', '{\"permissions\":{\"users\":{}}}', 1, 0, '[\"id-alice\",\"id-root\"]', '', '2026-11-01', '2026-11-01'),
                 ('alices', '/p', '{\"permissions\":{\"users\":{}}}', 1, 0, '[\"id-alice\"]', '', '2026-11-01', '2026-11-01'),
                 ('everyone', '/p', '{\"permissions\":{\"users\":{}}}', 1, 1, '[\"id-alice\"]', '', '2026-11-01', '2026-11-01'),
                 ('no-users', '/p', '{}', 1, 0, '[\"id-alice\"]', '', '2026-11-01', '2026-11-01');",
        )
        .unwrap();
    let root = w.token_for("root", "toor").await;
    assert_eq!(w.call(Method::DELETE, "/users/id-alice", None, &root).await.0, StatusCode::NO_CONTENT);
    let conn = w.conn();
    let plugin =
        |id: &str| -> (String, bool) { conn.query_row("SELECT users, enabled FROM plugin WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap() };
    assert_eq!(plugin("shared"), ("[\"id-root\"]".to_string(), true), "alice leaves the list");
    assert_eq!(plugin("alices"), ("[]".to_string(), false), "left with nobody: disabled");
    assert_eq!(plugin("everyone"), ("[]".to_string(), true), "for all users: stays on");
    assert_eq!(plugin("no-users"), ("[]".to_string(), true), "needs no users: stays on");
}

// ---------------------------------------------------------------- phase 6 step 2

/// Every step 2 route an admin alone may use, with a body where it takes one.
fn step2_admin_calls() -> Vec<(Method, &'static str, Option<Value>)> {
    vec![
        (Method::GET, "/library", None),
        (Method::PATCH, "/library", Some(json!({ "name": "Hacked" }))),
        (Method::GET, "/scan", None),
        (Method::POST, "/scan", Some(json!({}))),
        (Method::GET, "/missing", None),
        (Method::DELETE, "/missing/m-1", None),
        (Method::POST, "/missing/delete", Some(json!({ "all": true }))),
        (Method::GET, "/playlists", None),
        (Method::PATCH, "/playlists/pl-file", Some(json!({ "public": true }))),
        (Method::DELETE, "/playlists/pl-file", None),
        (Method::GET, "/playlists/pl-file/export", None),
        (Method::GET, "/now-playing", None),
        (Method::GET, "/system", None),
        (Method::GET, "/config", None),
        (Method::GET, "/events", None),
    ]
}

impl World {
    /// An annotation of an album that is not there: Navidrome's clean-up removes it, so it tells whether one ran.
    fn seed_orphan(&self) {
        self.conn()
            .execute("INSERT INTO annotation (user_id, item_id, item_type, play_count, starred) VALUES ('id-root', 'no-such-album', 'album', 1, 1)", [])
            .unwrap();
    }

    fn orphans(&self) -> i64 {
        self.count("SELECT count(*) FROM annotation WHERE item_id = 'no-such-album'")
    }

    /// The `updated_at` text of a row.
    fn updated_at(&self, table: &str, id: &str) -> Option<String> {
        self.conn().query_row(&format!("SELECT updated_at FROM {table} WHERE id = ?1"), [id], |r| r.get(0)).unwrap()
    }

    fn count(&self, sql: &str) -> i64 {
        self.conn().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// Opens the admin event stream: the status and the response, whose body is the stream.
    async fn events(&self, token: &str) -> Response<Incoming> {
        let req = Request::builder()
            .method(Method::GET)
            .uri(format!("{}/sonus/v1/events", self.base))
            .header("X-ND-Authorization", format!("Bearer {token}"))
            .body(empty())
            .unwrap();
        send(self.gateway, req).await
    }
}

/// The next server-sent event (comments skipped): its name and data.
async fn next_event(body: &mut Incoming, pending: &mut String) -> Option<(String, Value)> {
    use http_body_util::BodyExt;
    loop {
        if let Some(end) = pending.find("\n\n") {
            let block: String = pending.drain(..end + 2).collect();
            if block.starts_with(':') {
                continue;
            }
            let mut name = String::new();
            let mut data = String::new();
            for line in block.lines() {
                if let Some(rest) = line.strip_prefix("event: ") {
                    name = rest.to_string();
                } else if let Some(rest) = line.strip_prefix("data: ") {
                    data = rest.to_string();
                }
            }
            return Some((name, serde_json::from_str(&data).unwrap()));
        }
        let frame = tokio::time::timeout(Duration::from_secs(10), body.frame()).await.expect("an event within 10 s")?.ok()?;
        if let Ok(data) = frame.into_data() {
            pending.push_str(&String::from_utf8_lossy(&data));
        }
    }
}

#[tokio::test]
async fn step2_routes_refuse_anonymous_plain_and_demoted_users_and_never_reach_navidrome() {
    let w = world(Options::default()).await;
    let alice = w.token_for("alice", "sesame").await;
    let root = w.token_for("root", "toor").await;
    for (method, path, body) in step2_admin_calls() {
        let (status, _, res) = w.call(method.clone(), path, body.clone(), "").await;
        assert_eq!((status, res["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("unauthenticated")), "anonymous {method} {path}");
        let (status, _, res) = w.call(method.clone(), path, body.clone(), &alice).await;
        assert_eq!((status, res["code"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden")), "plain user {method} {path}");
    }
    // players are anyone's own: signed in is enough, anonymous is not
    for (method, path, body) in
        [(Method::GET, "/players", None), (Method::PATCH, "/players/p-alice", Some(json!({ "name": "x" }))), (Method::DELETE, "/players/p-alice", None)]
    {
        let (status, _, _) = w.call(method.clone(), path, body, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "anonymous {method} {path}");
    }
    // a token for the cookie or the query only is no token
    let cookie = Request::builder().uri("/sonus/v1/library").header(header::COOKIE, format!("jwt={root}")).body(empty()).unwrap();
    assert_eq!(w.send(cookie).await.0, StatusCode::UNAUTHORIZED);
    let query = Request::builder().uri(format!("/sonus/v1/events?jwt={root}")).body(empty()).unwrap();
    assert_eq!(w.send(query).await.0, StatusCode::UNAUTHORIZED);
    // demoted in the database while the token still says admin: refused at once
    w.conn().execute("UPDATE user SET is_admin = 0 WHERE id = 'id-root'", []).unwrap();
    for (method, path, body) in step2_admin_calls() {
        let (status, _, res) = w.call(method.clone(), path, body, &root).await;
        assert_eq!((status, res["code"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden")), "demoted admin {method} {path}");
    }
    // nothing changed
    assert_eq!(w.count("SELECT count(*) FROM media_file WHERE missing = 1"), 2);
    assert_eq!(w.count("SELECT count(*) FROM playlist"), 3);
    assert_eq!(w.conn().query_row("SELECT name FROM library", [], |r| r.get::<_, String>(0)).unwrap(), "Music Library");
    assert!(w.scanner.calls_to("startScan").is_empty(), "no scan was started");
    assert_eq!(w.reached.load(Ordering::SeqCst), 0, "no /sonus/v1 request reaches Navidrome");
}

#[tokio::test]
async fn step2_bodies_are_json_within_64_kib_and_preflights_are_answered_here() {
    let w = world(Options::default()).await;
    let root = w.token_for("root", "toor").await;
    for path in ["/library", "/players/p-root", "/playlists/pl-mine"] {
        let req = Request::builder()
            .method(Method::PATCH)
            .uri(format!("/sonus/v1{path}"))
            .header("X-ND-Authorization", format!("Bearer {root}"))
            .header(header::CONTENT_TYPE, "text/plain")
            .body(full("{\"name\":\"x\"}"))
            .unwrap();
        let (status, _, res) = w.send(req).await;
        assert_eq!((status, res["code"].as_str()), (StatusCode::UNSUPPORTED_MEDIA_TYPE, Some("unsupported_media_type")), "{path}");
    }
    let (status, _, res) = w.send_oversized(Method::POST, "/missing/delete", &root, None).await;
    assert_eq!((status, res["code"].as_str()), (StatusCode::PAYLOAD_TOO_LARGE, Some("payload_too_large")));
    // without a declared length (chunked), the body read is cut off at 64 KiB: exactly that and a byte, all read before
    // the refusal, the body held open until the answer comes
    {
        use http_body_util::BodyExt;
        let (chunks, body) = channel_body();
        let req = Request::builder()
            .method(Method::POST)
            .uri("/sonus/v1/missing/delete")
            .header("X-ND-Authorization", format!("Bearer {root}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.boxed())
            .unwrap();
        let answer = tokio::spawn({
            let gateway = w.gateway;
            async move {
                let response = send(gateway, req).await;
                let status = response.status();
                (status, body_bytes(response.into_body()).await)
            }
        });
        chunks.send(hyper::body::Bytes::from(vec![b' '; admin::MAX_BODY_BYTES])).await.unwrap();
        chunks.send(hyper::body::Bytes::from_static(b" ")).await.unwrap();
        let (status, bytes) = within("the answer to a streamed body over 64 KiB", answer).await.unwrap();
        drop(chunks);
        let res: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!((status, res["code"].as_str()), (StatusCode::PAYLOAD_TOO_LARGE, Some("payload_too_large")), "chunked");
        assert_eq!(w.count("SELECT count(*) FROM media_file WHERE missing = 1"), 2, "nothing deleted");
    }
    let preflight = Request::builder()
        .method(Method::OPTIONS)
        .uri("/sonus/v1/scan")
        .header(header::ORIGIN, "https://app.example")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .body(empty())
        .unwrap();
    let (status, headers, _) = w.send(preflight).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(headers.get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS).is_none());
    // a field that cannot be written is refused, not ignored
    for (path, body) in [
        ("/library", json!({ "name": "x", "path": "/etc" })),
        ("/players/p-root", json!({ "userId": "id-alice" })),
        ("/players/p-root", json!({ "transcodingId": "tc-mp3" })),
        ("/playlists/pl-mine", json!({ "rules": {} })),
    ] {
        let (status, _, res) = w.call(Method::PATCH, path, Some(body), &root).await;
        assert_eq!((status, res["code"].as_str()), (StatusCode::BAD_REQUEST, Some("validation_failed")), "{path}");
    }
    let (status, headers, _) = w.call(Method::DELETE, "/library", None, &root).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(values(&headers, "allow"), vec!["GET", "PATCH"]);
    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_library_is_shown_and_renamed_as_go_writes_it() {
    let w = world(Options { base_path: "/music", ..Options::default() }).await;
    let root = w.token_for("root", "toor").await;
    let (status, headers, library) = w.call(Method::GET, "/library", None, &root).await;
    assert_eq!(status, StatusCode::OK, "{library}");
    assert!(headers.get("x-nd-authorization").is_some(), "the session is renewed");
    assert_eq!(library["id"], 1);
    assert_eq!(library["name"], "Music Library");
    assert_eq!(library["path"], "/music");
    assert_eq!(library["totalSongs"], 3);
    assert_eq!(library["totalMissingFiles"], 2);
    assert_eq!(library["lastScanAt"], "2026-11-30T09:00:00.5+01:00");
    assert_eq!(library["lastScanStartedAt"], Value::Null, "Go's zero time is no time");
    assert_eq!(library["fullScanInProgress"], false);

    let before = w.updated_at("library", "1");
    let (status, _, renamed) = w.call(Method::PATCH, "/library", Some(json!({ "name": " 夜曲 Library " })), &root).await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!(renamed["name"], " 夜曲 Library ", "as sent, as Go stores it");
    let (name, path, updated): (String, String, String) =
        w.conn().query_row("SELECT name, path, updated_at FROM library WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    assert_eq!((name.as_str(), path.as_str()), (" 夜曲 Library ", "/music"), "the path never changes");
    assert_ne!(Some(updated.clone()), before);
    assert!(sonus_server::gotime::parse(&updated).is_some(), "Go's time text: {updated}");
    for bad in [json!({ "name": "" }), json!({ "name": "  " }), json!({ "name": "a\u{0007}b" }), json!({ "name": 3 }), json!({})] {
        let (status, _, res) = w.call(Method::PATCH, "/library", Some(bad.clone()), &root).await;
        assert_eq!((status, res["code"].as_str()), (StatusCode::BAD_REQUEST, Some("validation_failed")), "{bad}");
    }
    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn scans_are_started_and_watched_through_navidromes_subsonic_methods() {
    let w = world(Options::default()).await;
    let root = w.token_for("root", "toor").await;
    let (status, _, scan) = w.call(Method::GET, "/scan", None, &root).await;
    assert_eq!(status, StatusCode::OK, "{scan}");
    assert_eq!(
        scan,
        json!({ "scanning": false, "count": 0, "folderCount": 2, "lastScan": "2026-11-30T09:00:00.5+01:00", "scanType": "quick",
                "selective": false, "elapsedMs": 1500, "warnings": 0 })
    );
    // asked as the admin with the smallest id, in the gateway's own header, with the client name the player list hides
    let (path, user) = w.scanner.calls_to("getScanStatus").last().cloned().unwrap();
    assert_eq!(user.as_deref(), Some("root"));
    assert!(path.contains("c=sonus-admin") && path.contains("f=json"), "{path}");

    // bad targets: refused here, before Navidrome hears of them
    for (body, code) in [
        (json!({ "targets": [{ "libraryId": 1, "folderPath": "../etc" }] }), "validation_failed"),
        (json!({ "targets": [{ "libraryId": 1, "folderPath": "/abs" }] }), "validation_failed"),
        (json!({ "targets": [{ "libraryId": 0, "folderPath": "" }] }), "validation_failed"),
        (json!({ "targets": "1:x" }), "validation_failed"),
        (json!({ "full": "yes" }), "validation_failed"),
        (json!({ "fullScan": true }), "validation_failed"),
    ] {
        let (status, _, res) = w.call(Method::POST, "/scan", Some(body.clone()), &root).await;
        assert_eq!((status, res["code"].as_str()), (StatusCode::BAD_REQUEST, Some(code)), "{body}: {res}");
    }
    let (status, _, res) = w.call(Method::POST, "/scan", Some(json!({ "targets": [{ "libraryId": 7, "folderPath": "" }] })), &root).await;
    assert_eq!((status, res["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")), "a library that is not there: {res}");
    assert!(w.scanner.calls_to("startScan").is_empty());

    // a quick scan of everything, without a body
    let req = Request::builder().method(Method::POST).uri("/sonus/v1/scan").header("X-ND-Authorization", format!("Bearer {root}")).body(empty()).unwrap();
    let (status, _, started) = w.send(req).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    assert_eq!(started["scanning"], true);
    let (path, user) = w.scanner.calls_to("startScan").last().cloned().unwrap();
    assert!(path.contains("fullScan=false") && !path.contains("target="), "{path}");
    assert_eq!(user.as_deref(), Some("root"), "started as the admin who asked");

    // one at a time
    let (status, _, res) = w.call(Method::POST, "/scan", Some(json!({ "full": true })), &root).await;
    assert_eq!((status, res["code"].as_str()), (StatusCode::CONFLICT, Some("scan_in_progress")));
    assert_eq!(w.scanner.calls_to("startScan").len(), 1);

    // a full scan of one folder: Subsonic's target=<libraryId>:<folderPath>
    w.scanner.scanning.store(false, Ordering::SeqCst);
    let (status, _, _) =
        w.call(Method::POST, "/scan", Some(json!({ "full": true, "targets": [{ "libraryId": 1, "folderPath": "The Artist/First & Co" }] })), &root).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let (path, _) = w.scanner.calls_to("startScan").last().cloned().unwrap();
    assert!(path.contains("fullScan=true") && path.contains("target=1%3AThe%20Artist%2FFirst%20%26%20Co"), "{path}");

    // a library's root alone is the whole library (Go's startScan special case, applied before scan control)
    w.scanner.scanning.store(false, Ordering::SeqCst);
    let (status, _, _) = w.call(Method::POST, "/scan", Some(json!({ "targets": [{ "libraryId": 1 }] })), &root).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let (path, _) = w.scanner.calls_to("startScan").last().cloned().unwrap();
    assert!(!path.contains("target="), "a whole scan, not a selective one: {path}");
    // only when it is the only library (Go's `len(allLibs) == 1`): with two, the root of the second is that library's
    // own selective scan, never a scan of every library
    w.conn().execute("INSERT INTO library (name, path) VALUES ('Second', '/music2')", []).unwrap();
    for id in [1, 2] {
        w.scanner.scanning.store(false, Ordering::SeqCst);
        let (status, _, _) = w.call(Method::POST, "/scan", Some(json!({ "targets": [{ "libraryId": id }] })), &root).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let (path, _) = w.scanner.calls_to("startScan").last().cloned().unwrap();
        assert!(path.contains(&format!("target={id}%3A")), "library {id}'s root, selective: {path}");
    }
    w.conn().execute("DELETE FROM library WHERE name = 'Second'", []).unwrap();

    // two at once: one starts, the other is told one runs
    w.scanner.scanning.store(false, Ordering::SeqCst);
    let (a, b) = tokio::join!(w.call(Method::POST, "/scan", Some(json!({})), &root), w.call(Method::POST, "/scan", Some(json!({})), &root));
    let mut statuses = [a.0, b.0];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::ACCEPTED, StatusCode::CONFLICT]);
    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn missing_files_are_listed_and_only_missing_ones_deleted() {
    let w = world(Options::default()).await;
    let root = w.token_for("root", "toor").await;
    let (status, _, page) = w.call(Method::GET, "/missing", None, &root).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!((page["total"].clone(), page["limit"].clone(), page["offset"].clone()), (json!(2), json!(50), json!(0)));
    let ids: Vec<&str> = page["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["m-1", "m-2"], "sorted by path");
    let first = &page["items"][0];
    assert_eq!(
        (first["path"].as_str(), first["title"].as_str(), first["album"].as_str(), first["suffix"].as_str(), first["bitRate"].as_i64()),
        (Some("The Artist/First/03.flac"), Some("Three"), Some("First"), Some("flac"), Some(900))
    );
    assert_eq!(first["updatedAt"], "2026-11-02T10:00:00+01:00");
    let (_, _, page) = w.call(Method::GET, "/missing?sort=updatedAt&order=desc&q=alone", None, &root).await;
    assert_eq!((page["total"].clone(), page["items"][0]["id"].clone()), (json!(1), json!("m-2")));
    for bad in ["/missing?sort=id", "/missing?limit=0", "/missing?order=up"] {
        assert_eq!(w.call(Method::GET, bad, None, &root).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }

    // a song that is there is never deleted, by id or otherwise
    let (status, _, _) = w.call(Method::DELETE, "/missing/s-1", None, &root).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, res) = w.call(Method::POST, "/missing/delete", Some(json!({ "ids": ["s-1", "s-2"] })), &root).await;
    assert_eq!((status, res["deleted"].clone()), (StatusCode::OK, json!(0)));
    assert_eq!(w.count("SELECT count(*) FROM media_file WHERE missing = 0"), 2);
    for bad in
        [json!({}), json!({ "all": false }), json!({ "ids": [] }), json!({ "all": true, "ids": ["m-1"] }), json!({ "ids": [""] }), json!({ "ids": "m-1" })]
    {
        let (status, _, res) = w.call(Method::POST, "/missing/delete", Some(bad.clone()), &root).await;
        assert_eq!((status, res["code"].as_str()), (StatusCode::BAD_REQUEST, Some("validation_failed")), "{bad}");
    }
    let too_many: Vec<String> = (0..501).map(|i| format!("id-{i}")).collect();
    let (status, _, _) = w.call(Method::POST, "/missing/delete", Some(json!({ "ids": too_many })), &root).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // one by id, then all
    let (status, _, _) = w.call(Method::DELETE, "/missing/m-2", None, &root).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(w.count("SELECT count(*) FROM media_file WHERE id = 'm-2'"), 0);
    // Go's GC: the album left without a track is gone
    assert_eq!(w.count("SELECT count(*) FROM album WHERE id = 'al-2'"), 0, "an empty album is purged");
    let (status, _, res) = w.call(Method::POST, "/missing/delete", Some(json!({ "all": true })), &root).await;
    assert_eq!((status, res["deleted"].clone()), (StatusCode::OK, json!(1)));
    assert_eq!(w.count("SELECT count(*) FROM media_file WHERE missing = 1"), 0);
    assert_eq!(w.count("SELECT count(*) FROM media_file"), 2, "the songs that are there stay");
    // the playlist that lost a track: renumbered from 1, recounted, its cover queued anew
    let tracks: Vec<(i64, String)> = {
        let conn = w.conn();
        let mut statement = conn.prepare("SELECT id, media_file_id FROM playlist_tracks WHERE playlist_id = 'pl-file' ORDER BY id").unwrap();
        statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
    };
    assert_eq!(tracks, vec![(1, "s-2".to_string()), (2, "s-1".to_string())]);
    assert_eq!(w.count("SELECT song_count FROM playlist WHERE id = 'pl-file'"), 2);
    assert_eq!(w.count("SELECT count(*) FROM artwork_queue WHERE item_kind = 'pl' AND item_id = 'pl-file'"), 1);
    // and, in the background as in Go, the album that kept tracks is recomputed from them
    let mut waited = 0;
    while w.count("SELECT song_count FROM album WHERE id = 'al-1'") != 2 {
        assert!(waited < 100, "album al-1 refreshed within 10 s");
        tokio::time::sleep(Duration::from_millis(100)).await;
        waited += 1;
    }
    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn players_are_their_users_own_and_an_admins_all_and_transcoding_is_only_cleared() {
    let w = world(Options::default()).await;
    let alice = w.token_for("alice", "sesame").await;
    let root = w.token_for("root", "toor").await;

    let (status, _, mine) = w.call(Method::GET, "/players", None, &alice).await;
    assert_eq!(status, StatusCode::OK, "{mine}");
    assert_eq!(mine["total"], 1);
    let p = &mine["items"][0];
    assert_eq!((p["id"].as_str(), p["userName"].as_str(), p["client"].as_str()), (Some("p-alice"), Some("alice"), Some("DSub")));
    assert_eq!((p["transcodingId"].as_str(), p["maxBitRate"].as_i64(), p["transcodingFormat"].as_str()), (Some("tc-mp3"), Some(128), Some("mp3")));
    assert_eq!(p["lastSeen"], "2026-11-30T10:00:00+01:00");
    let (status, _, res) = w.call(Method::GET, "/players?userId=id-root", None, &alice).await;
    assert_eq!((status, res["code"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden")), "someone else's players");

    let (_, _, all) = w.call(Method::GET, "/players", None, &root).await;
    let ids: Vec<&str> = all["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["p-root", "p-alice"], "the latest seen first; the scan requests' player hidden");
    let (_, _, hers) = w.call(Method::GET, "/players?userId=id-alice&sort=name", None, &root).await;
    assert_eq!(hers["total"], 1);

    // someone else's: 403; nobody's, or the hidden one: 404
    let (status, _, _) = w.call(Method::PATCH, "/players/p-root", Some(json!({ "reportRealPath": true })), &alice).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = w.call(Method::DELETE, "/players/p-root", None, &alice).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for (method, path) in
        [(Method::PATCH, "/players/nope"), (Method::DELETE, "/players/nope"), (Method::DELETE, "/players/p-scan"), (Method::PATCH, "/players/p-scan")]
    {
        let body = (method == Method::PATCH).then(|| json!({ "reportRealPath": true }));
        assert_eq!(w.call(method.clone(), path, body, &root).await.0, StatusCode::NOT_FOUND, "{method} {path}");
    }
    assert!(!w.conn().query_row("SELECT report_real_path FROM player WHERE id = 'p-root'", [], |r| r.get::<_, bool>(0)).unwrap());

    // her own: real paths on, the old limit cleared; nothing else written (a name is not: the device's next request
    // would write its own again, the owner's decision)
    let before: (String, String, String, String, bool) = w
        .conn()
        .query_row("SELECT user_id, client, user_agent, ip, scrobble_enabled FROM player WHERE id = 'p-alice'", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .unwrap();
    let last_seen = w.conn().query_row("SELECT last_seen FROM player WHERE id = 'p-alice'", [], |r| r.get::<_, String>(0)).unwrap();
    let (status, _, p) = w.call(Method::PATCH, "/players/p-alice", Some(json!({ "reportRealPath": true, "clearTranscoding": true })), &alice).await;
    assert_eq!(status, StatusCode::OK, "{p}");
    assert_eq!(
        (p["name"].as_str(), p["reportRealPath"].as_bool(), p["transcodingId"].as_str(), p["maxBitRate"].as_i64()),
        (Some("DSub [Phone]"), Some(true), Some(""), Some(0))
    );
    let after: (String, String, String, String, bool) = w
        .conn()
        .query_row("SELECT user_id, client, user_agent, ip, scrobble_enabled FROM player WHERE id = 'p-alice'", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .unwrap();
    assert_eq!(before, after);
    assert_eq!(w.conn().query_row("SELECT last_seen FROM player WHERE id = 'p-alice'", [], |r| r.get::<_, String>(0)).unwrap(), last_seen);
    let (status, _, res) = w.call(Method::PATCH, "/players/p-alice", Some(json!({ "name": "Phone" })), &alice).await;
    assert_eq!((status, res["code"].as_str()), (StatusCode::BAD_REQUEST, Some("validation_failed")), "no renames");
    let (status, _, _) = w.call(Method::PATCH, "/players/p-alice", Some(json!({ "clearTranscoding": "yes" })), &alice).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // an admin deletes anyone's; a user their own
    assert_eq!(w.call(Method::DELETE, "/players/p-alice", None, &root).await.0, StatusCode::NO_CONTENT);
    assert_eq!(w.call(Method::DELETE, "/players/p-root", None, &root).await.0, StatusCode::NO_CONTENT);
    assert_eq!(w.count("SELECT count(*) FROM player"), 1, "only the scan requests' player is left");
    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn playlists_are_listed_changed_exported_and_deleted_as_go_writes_them() {
    let w = world(Options::default()).await;
    let root = w.token_for("root", "toor").await;
    let (status, _, page) = w.call(Method::GET, "/playlists", None, &root).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["total"], 3);
    let names: Vec<&str> = page["items"].as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["Mine", "Road Trip", "Smart"]);
    let road = page["items"].as_array().unwrap().iter().find(|i| i["id"] == "pl-file").unwrap();
    assert_eq!(
        (road["ownerName"].as_str(), road["path"].as_str(), road["sync"].as_bool(), road["isSmart"].as_bool(), road["songCount"].as_i64()),
        (Some("alice"), Some("/music/Road Trip.m3u"), Some(true), Some(false), Some(2))
    );
    let (_, _, synced) = w.call(Method::GET, "/playlists?synced=true", None, &root).await;
    assert_eq!(synced["total"], 1);
    let (_, _, roots) = w.call(Method::GET, "/playlists?ownerId=id-root&sort=updatedAt&order=desc", None, &root).await;
    assert_eq!(roots["total"], 2);
    assert_eq!(w.call(Method::GET, "/playlists?synced=maybe", None, &root).await.0, StatusCode::BAD_REQUEST);

    // flags only: the columns that change, updated_at left alone (Go's applyFlagsOnly)
    let before = w.updated_at("playlist", "pl-file");
    let (status, _, p) = w.call(Method::PATCH, "/playlists/pl-file", Some(json!({ "public": true, "sync": false })), &root).await;
    assert_eq!(status, StatusCode::OK, "{p}");
    assert_eq!((p["public"].as_bool(), p["sync"].as_bool()), (Some(true), Some(false)));
    assert_eq!(w.updated_at("playlist", "pl-file"), before, "a flag does not move updated_at");
    // a playlist with no file cannot sync
    let (status, _, res) = w.call(Method::PATCH, "/playlists/pl-mine", Some(json!({ "sync": true })), &root).await;
    assert_eq!((status, res["field"].as_str()), (StatusCode::BAD_REQUEST, Some("sync")));
    let (status, _, res) = w.call(Method::PATCH, "/playlists/pl-mine", Some(json!({ "ownerId": "id-nobody" })), &root).await;
    assert_eq!((status, res["field"].as_str()), (StatusCode::BAD_REQUEST, Some("ownerId")));
    // a smart playlist: renamed and given away as Go's Put writes it (its counters and rules left as they are)
    w.conn().execute("UPDATE playlist SET song_count = 7, duration = 70, size = 700 WHERE id = 'pl-smart'", []).unwrap();
    let smart_before = w.updated_at("playlist", "pl-smart");
    let (status, _, p) = w.call(Method::PATCH, "/playlists/pl-smart", Some(json!({ "name": "Clever", "ownerId": "id-alice" })), &root).await;
    assert_eq!(status, StatusCode::OK, "{p}");
    assert_eq!(
        (p["name"].as_str(), p["ownerId"].as_str(), p["isSmart"].as_bool(), p["songCount"].as_i64()),
        (Some("Clever"), Some("id-alice"), Some(true), Some(7))
    );
    assert_ne!(w.updated_at("playlist", "pl-smart"), smart_before);
    let (rules, size): (Vec<u8>, i64) =
        w.conn().query_row("SELECT rules, size FROM playlist WHERE id = 'pl-smart'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((rules.as_slice(), size), (br#"{"all":[{"is":{"loved":true}}]}"#.as_slice(), 700));
    // rules Navidrome cannot read: it cannot load the playlist, nor is it changed here
    w.conn().execute("UPDATE playlist SET rules = 'not json' WHERE id = 'pl-smart'", []).unwrap();
    let (status, _, res) = w.call(Method::PATCH, "/playlists/pl-smart", Some(json!({ "public": true })), &root).await;
    assert_eq!((status, res["code"].as_str()), (StatusCode::CONFLICT, Some("unreadable_rules")));
    assert_eq!(w.call(Method::PATCH, "/playlists/nope", Some(json!({ "public": true })), &root).await.0, StatusCode::NOT_FOUND);

    // a name and an owner: Go's whole Put, updated_at now and the counters from the tracks (missing ones count, as in Go)
    let (status, _, p) =
        w.call(Method::PATCH, "/playlists/pl-file", Some(json!({ "name": "Road Trip 2", "ownerId": "id-root", "comment": "kept" })), &root).await;
    assert_eq!(status, StatusCode::OK, "{p}");
    assert_eq!(
        (p["name"].as_str(), p["ownerId"].as_str(), p["ownerName"].as_str(), p["comment"].as_str()),
        (Some("Road Trip 2"), Some("id-root"), Some("root"), Some("kept"))
    );
    assert_ne!(w.updated_at("playlist", "pl-file"), before);
    let (count, duration, size, path, hash): (i64, f64, i64, String, String) = w
        .conn()
        .query_row("SELECT song_count, duration, size, path, imported_hash FROM playlist WHERE id = 'pl-file'", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .unwrap();
    assert_eq!((count, size, path.as_str(), hash.as_str()), (3, 3000, "/music/Road Trip.m3u", "h1"));
    assert_eq!(duration, f64::from((200.4f64 + 199.5 + 200.0) as f32));

    // the export: the songs that are there, in order, as Extended M3U with absolute paths
    let req = Request::builder().uri("/sonus/v1/playlists/pl-file/export").header("X-ND-Authorization", format!("Bearer {root}")).body(empty()).unwrap();
    let response = send(w.gateway, req).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get(header::CONTENT_TYPE).unwrap(), "audio/x-mpegurl; charset=utf-8");
    assert_eq!(response.headers().get(header::CONTENT_DISPOSITION).unwrap(), "attachment; filename=\"Road Trip 2.m3u\"");
    assert_eq!(response.headers().get(header::CACHE_CONTROL).unwrap(), "no-store");
    let text = String::from_utf8(body_bytes(response.into_body()).await.to_vec()).unwrap();
    let s = std::path::MAIN_SEPARATOR.to_string();
    let path = |p: &str| p.replace('/', &s);
    assert_eq!(
        text,
        format!(
            "#EXTM3U\n#PLAYLIST:Road Trip 2\n#EXTINF:200,The Artist - Two\n{}\n#EXTINF:200,The Artist - One\n{}\n",
            path("/music/The Artist/First/02.flac"),
            path("/music/The Artist/First/01.flac")
        )
    );
    assert_eq!(w.call(Method::GET, "/playlists/nope/export", None, &root).await.0, StatusCode::NOT_FOUND);

    // deleted with its tracks (and its uploaded cover's file, inside Navidrome's folder only)
    let covers = w.dir.join("artwork").join("playlist");
    std::fs::create_dir_all(&covers).unwrap();
    std::fs::write(covers.join("pl-mine.jpg"), b"jpeg").unwrap();
    std::fs::write(w.dir.join("outside.jpg"), b"jpeg").unwrap();
    w.conn().execute("UPDATE playlist SET uploaded_image = 'pl-mine.jpg' WHERE id = 'pl-mine'", []).unwrap();
    w.conn().execute("UPDATE playlist SET uploaded_image = '../../outside.jpg' WHERE id = 'pl-smart'", []).unwrap();
    for id in ["pl-file", "pl-mine", "pl-smart"] {
        assert_eq!(w.call(Method::DELETE, &format!("/playlists/{id}"), None, &root).await.0, StatusCode::NO_CONTENT, "{id}");
    }
    assert_eq!(w.count("SELECT count(*) FROM playlist"), 0);
    assert_eq!(w.count("SELECT count(*) FROM playlist_tracks"), 0, "the tracks go with it");
    assert!(!covers.join("pl-mine.jpg").exists(), "the cover's file is removed");
    assert!(w.dir.join("outside.jpg").exists(), "never a file outside the covers' folder");
    assert_eq!(w.call(Method::DELETE, "/playlists/pl-file", None, &root).await.0, StatusCode::NOT_FOUND);
    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_overview_and_settings_say_what_they_should_and_no_secret() {
    let w = world(Options { policy: TwoFactor::Optional, ..Options::default() }).await;
    let root = w.token_for("root", "toor").await;
    let (status, _, playing) = w.call(Method::GET, "/now-playing", None, &root).await;
    assert_eq!((status, playing), (StatusCode::OK, json!({ "items": [] })));

    let (status, _, system) = w.call(Method::GET, "/system", None, &root).await;
    assert_eq!(status, StatusCode::OK, "{system}");
    assert_eq!(system["version"], sonus_server::version());
    assert_eq!((system["mode"].as_str(), system["legacyRetired"].as_bool(), system["webServing"].as_bool()), (Some("gateway"), Some(false), Some(false)));
    // with the web client served and the old interface retired (web.rs), the pages are told so
    let retired = world(Options { policy: TwoFactor::Optional, retired_and_serving: true, ..Options::default() }).await;
    let token = retired.token_for("root", "toor").await;
    let (_, _, told) = retired.call(Method::GET, "/system", None, &token).await;
    assert_eq!((told["legacyRetired"].as_bool(), told["webServing"].as_bool()), (Some(true), Some(true)), "{told}");
    let (_, _, boot) = retired.call(Method::GET, "/bootstrap", None, "").await;
    assert_eq!(boot["legacyRetired"], true, "the admin area hides its link to the old interface");
    let mut stream = retired.events(&token).await.into_body();
    let mut pending = String::new();
    let (name, info) = next_event(&mut stream, &mut pending).await.unwrap();
    assert_eq!((name.as_str(), info["legacyRetired"].as_bool()), ("serverInfo", Some(true)), "and the stream's first word says so");
    drop(stream);
    assert_eq!(system["stats"], json!({ "users": 2, "songs": 2, "albums": 2, "artists": 0, "playlists": 3, "missingFiles": 2, "players": 2 }));
    assert_eq!(system["scan"]["folderCount"], 2, "from Navidrome");
    assert_eq!(
        system["transcodings"],
        json!([{ "name": "mp3 audio", "targetFormat": "mp3", "defaultBitRate": 192 }, { "name": "opus audio", "targetFormat": "opus", "defaultBitRate": 128 }])
    );
    assert_eq!((system["mirror"]["enabled"].as_bool(), system["twoFactorMode"].as_str()), (Some(false), Some("optional")));
    assert!(system["uptimeSeconds"].is_u64());

    let (status, _, config) = w.call(Method::GET, "/config", None, &root).await;
    assert_eq!(status, StatusCode::OK, "{config}");
    let items: Vec<&Value> = config["groups"].as_array().unwrap().iter().flat_map(|g| g["items"].as_array().unwrap()).collect();
    let item = |key: &str| items.iter().find(|i| i["key"] == key).copied().unwrap_or_else(|| panic!("{key} in {config}"));
    assert_eq!((item("SessionTimeout")["value"].as_str(), item("SessionTimeout")["source"].as_str()), (Some("24h"), Some("file")));
    assert_eq!(item("PasswordEncryptionKey")["value"], Value::Null);
    assert_eq!((item("PasswordEncryptionKey")["sensitive"].as_bool(), item("PasswordEncryptionKey")["configured"].as_bool()), (Some(true), Some(true)));
    assert_eq!(item("SONUS_R2_SECRET_ACCESS_KEY")["value"], Value::Null);
    assert_eq!((item("Scanner.Schedule")["value"].as_str(), item("Scanner.Schedule")["source"].as_str()), (Some("0"), Some("default")));
    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_event_stream_tells_admins_what_changed_and_ends_when_their_session_does() {
    let w = world(Options::default()).await;
    let root = w.token_for("root", "toor").await;
    // a second admin (two-step verification is off: no code)
    let (status, _, made) = w.call(Method::POST, "/users", Some(json!({ "userName": "boss", "password": "pw-boss", "isAdmin": true })), &root).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let boss_id = made["user"]["id"].as_str().unwrap().to_string();
    let boss = w.token_for("boss", "pw-boss").await;

    let response = w.events(&root).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get(header::CONTENT_TYPE).unwrap(), "text/event-stream; charset=utf-8");
    assert_eq!(response.headers().get("x-accel-buffering").unwrap(), "no");
    assert!(response.headers().get("x-nd-authorization").is_some(), "renewed like any answer");
    let mut root_stream = response.into_body();
    let mut root_pending = String::new();
    let (name, info) = next_event(&mut root_stream, &mut root_pending).await.unwrap();
    assert_eq!(name, "serverInfo");
    assert_eq!(
        (info["version"].as_str(), info["legacyRetired"].as_bool(), info["nowPlayingCount"].as_i64()),
        (Some(sonus_server::version().as_str()), Some(false), Some(0))
    );
    assert_eq!(info["scan"]["folderCount"], 2);

    let boss_response = w.events(&boss).await;
    assert_eq!(boss_response.status(), StatusCode::OK);
    let mut boss_stream = boss_response.into_body();
    let mut boss_pending = String::new();
    assert_eq!(next_event(&mut boss_stream, &mut boss_pending).await.unwrap().0, "serverInfo");

    // a write: resourceChanged, and the library's numbers
    let (status, _, _) = w.call(Method::PATCH, "/library", Some(json!({ "name": "Renamed" })), &root).await;
    assert_eq!(status, StatusCode::OK);
    let (name, data) = next_event(&mut root_stream, &mut root_pending).await.unwrap();
    assert_eq!((name.as_str(), data), ("resourceChanged", json!({ "resource": "library", "action": "updated", "id": "1" })));
    let (name, data) = next_event(&mut root_stream, &mut root_pending).await.unwrap();
    assert_eq!(name, "libraryUpdated");
    assert_eq!((data["totalSongs"].as_i64(), data["totalMissingFiles"].as_i64()), (Some(3), Some(2)));

    // a scan: its status, as it starts
    let (status, _, _) = w.call(Method::POST, "/scan", Some(json!({})), &root).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let (name, data) = next_event(&mut root_stream, &mut root_pending).await.unwrap();
    assert_eq!((name.as_str(), data["scanning"].as_bool()), ("scanStatus", Some(true)));

    // boss is demoted: told so, and the stream ends; root's goes on
    let (status, _, _) = w.call(Method::PATCH, &format!("/users/{boss_id}"), Some(json!({ "isAdmin": false })), &root).await;
    assert_eq!(status, StatusCode::OK);
    loop {
        let (name, data) = next_event(&mut boss_stream, &mut boss_pending).await.expect("sessionRevoked before the end");
        if name == "sessionRevoked" {
            assert_eq!(data, json!({ "reason": "demoted" }));
            break;
        }
    }
    assert!(next_event(&mut boss_stream, &mut boss_pending).await.is_none(), "the stream ends");
    let (name, data) = next_event(&mut root_stream, &mut root_pending).await.unwrap();
    assert_eq!((name.as_str(), data["resource"].as_str()), ("resourceChanged", Some("users")));

    // eight streams per user at most
    let mut open = Vec::new();
    for _ in 0..7 {
        let response = w.events(&root).await;
        assert_eq!(response.status(), StatusCode::OK);
        open.push(response);
    }
    let response = w.events(&root).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let res: Value = serde_json::from_slice(&body_bytes(response.into_body()).await).unwrap();
    assert_eq!(res["code"], "too_many_streams");
    drop(open);
    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}

/// Every step 2 route, the players' included.
fn step2_all_calls() -> Vec<(Method, &'static str, Option<Value>)> {
    let mut calls = step2_admin_calls();
    calls.extend([
        (Method::GET, "/players", None),
        (Method::PATCH, "/players/p-alice", Some(json!({ "reportRealPath": true }))),
        (Method::DELETE, "/players/p-alice", None),
    ]);
    calls
}

#[tokio::test]
async fn step2_routes_take_a_live_session_token_in_the_header_and_nothing_else() {
    use base64::Engine;
    let w = world(Options::default()).await;
    let now = now_unix();
    let claims = |audience: &[&str], epoch: i64, issued_at: i64, expires_at: i64, user: &str| Claims {
        issuer: "ND".into(),
        subject: user.into(),
        audience: audience.iter().map(|a| a.to_string()).collect(),
        issued_at,
        expires_at,
        user_id: format!("id-{user}"),
        is_admin: true,
        epoch,
        id: String::new(),
    };
    let valid = w.signer.sign(&claims(&[], 0, now, now + 600, "root"));
    // a token not of this server, or not a session's
    let forged = Signer::new(b"another secret").sign(&claims(&[], 0, now, now + 600, "root"));
    let expired = w.signer.sign(&claims(&[], 0, now - 7200, now - 3600, "root"));
    let setup = w.signer.sign(&claims(&["sonus-2fa-setup"], 0, now, now + 600, "root"));
    let first_admin = w.signer.sign(&claims(&["sonus-2fa-first-admin"], 0, now, now + 600, "root"));
    let parts: Vec<&str> = valid.split('.').collect();
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let hs512 = format!("{}.{}.{}", b64.encode(br#"{"alg":"HS512","typ":"JWT"}"#), parts[1], parts[2]);
    let unsigned = format!("{}.{}.", b64.encode(br#"{"alg":"none","typ":"JWT"}"#), parts[1]);
    // a user deleted since, and a password changed since (an older epoch)
    let (status, _, made) = w.call(Method::POST, "/users", Some(json!({ "userName": "gone", "password": "pw", "isAdmin": true })), &valid).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let gone_id = made["user"]["id"].as_str().unwrap().to_string();
    let gone = w.signer.sign(&Claims { user_id: gone_id.clone(), ..claims(&[], 0, now, now + 600, "gone") });
    w.conn().execute("DELETE FROM user WHERE id = ?1", [&gone_id]).unwrap();
    let old_epoch = w.signer.sign(&claims(&[], 0, now, now + 600, "root"));
    w.conn().execute("UPDATE user SET token_epoch = 1 WHERE id = 'id-root'", []).unwrap();
    for (what, token) in [
        ("forged", &forged),
        ("expired", &expired),
        ("setup", &setup),
        ("first admin", &first_admin),
        ("HS512", &hs512),
        ("unsigned", &unsigned),
        ("deleted user", &gone),
        ("old epoch", &old_epoch),
    ] {
        for (method, path, body) in step2_all_calls() {
            let (status, headers, res) = w.call(method.clone(), path, body, token).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{what}: {method} {path}: {res}");
            assert!(headers.get("x-nd-authorization").is_none(), "{what}: nothing renewed");
        }
    }
    // the same token in a cookie or the query is no token, on every route (in the header it is one: the control)
    let fresh = w.signer.sign(&claims(&[], 1, now, now + 600, "root"));
    assert_eq!(w.call(Method::GET, "/library", None, &fresh).await.0, StatusCode::OK, "the control");
    for (method, path, body) in step2_all_calls() {
        for how in ["cookie", "query"] {
            let uri = if how == "query" { format!("/sonus/v1{path}?jwt={fresh}") } else { format!("/sonus/v1{path}") };
            let mut req = Request::builder().method(method.clone()).uri(uri);
            if how == "cookie" {
                req = req.header(header::COOKIE, format!("jwt={fresh}"));
            }
            let payload = match &body {
                Some(v) => {
                    req = req.header(header::CONTENT_TYPE, "application/json");
                    full(v.to_string())
                }
                None => empty(),
            };
            let (status, _, res) = w.send(req.body(payload).unwrap()).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{how}: {method} {path}: {res}");
        }
    }
    assert_eq!(w.count("SELECT count(*) FROM media_file WHERE missing = 1"), 2, "nothing was deleted");
    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn step2_routes_take_no_proxy_user_and_no_auto_login() {
    for (options, proxy_user) in [(Options { trusted_proxy: true, ..Options::default() }, "root"), (Options { auto_login: "root", ..Options::default() }, "")] {
        let w = world(options).await;
        // the control: /auth takes this caller
        let control = Request::builder().uri("/auth/2fa");
        let control = if proxy_user.is_empty() { control } else { control.header("Remote-User", proxy_user) };
        let (status, _, body) = w.send(control.body(empty()).unwrap()).await;
        assert_eq!(status, StatusCode::OK, "the control: /auth knows the caller ({proxy_user:?}): {body}");
        for (method, path, body) in step2_all_calls() {
            let mut req = Request::builder().method(method.clone()).uri(format!("/sonus/v1{path}"));
            if !proxy_user.is_empty() {
                req = req.header("Remote-User", proxy_user);
            }
            let payload = match &body {
                Some(v) => {
                    req = req.header(header::CONTENT_TYPE, "application/json");
                    full(v.to_string())
                }
                None => empty(),
            };
            let (status, _, res) = w.send(req.body(payload).unwrap()).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "proxy {proxy_user:?}: {method} {path}: {res}");
        }
        assert_eq!(w.reached.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn the_event_streams_renewal_keeps_the_tokens_audience() {
    let w = world(Options::default()).await;
    let now = now_unix();
    let scoped = w.signer.sign(&Claims {
        issuer: "ND".into(),
        subject: "root".into(),
        audience: vec!["other".into(), "native".into()],
        issued_at: now,
        expires_at: now + 600,
        user_id: "id-root".into(),
        is_admin: true,
        epoch: 0,
        id: String::new(),
    });
    let response = w.events(&scoped).await;
    assert_eq!(response.status(), StatusCode::OK);
    let renewed = response.headers()["x-nd-authorization"].to_str().unwrap().to_string();
    let claims = w.signer.verify(&renewed, now_unix()).unwrap();
    assert_eq!(claims.audience, vec!["other".to_string(), "native".to_string()]);
    assert!(claims.expires_at > now + 600);
}

#[tokio::test]
async fn every_missing_file_delete_waits_for_a_scan_and_takes_the_admins_code() {
    let w = world(Options { policy: TwoFactor::Optional, ..Options::default() }).await;
    let root = w.token_for("root", "toor").await;
    // what the clean-up removes: it must survive every refused request, and go with the first that is not
    w.seed_orphan();
    // root with two-step verification (an admin without it under `optional` is asked for none: the other tests)
    database::add_two_factor(&w.conn(), "id-root", true);
    let db = Db::open(&w.database).unwrap();
    let mut codes = auth::store::new_recovery_codes(&db, "id-root").unwrap();
    let delete_one = |id: &'static str, code: Option<String>| {
        let mut req = Request::builder().method(Method::DELETE).uri(format!("/sonus/v1/missing/{id}")).header("X-ND-Authorization", format!("Bearer {root}"));
        if let Some(code) = code {
            req = req.header("X-Sonus-OTP", code);
        }
        req.body(empty()).unwrap()
    };

    // while a scan runs: every delete refused before the code is looked at, which is not spent
    let early = codes.pop().unwrap();
    w.scanner.scanning.store(true, Ordering::SeqCst);
    for (method, path, body) in [
        (Method::POST, "/missing/delete", Some(json!({ "ids": ["m-1"], "code": early }))),
        (Method::POST, "/missing/delete", Some(json!({ "all": true, "code": early }))),
    ] {
        let (status, _, res) = w.call(method.clone(), path, body, &root).await;
        assert_eq!((status, res["code"].as_str()), (StatusCode::CONFLICT, Some("scan_in_progress")), "{method} {path}");
    }
    for id in ["m-1", "nope"] {
        let (status, _, res) = w.send(delete_one(id, Some(early.clone()))).await;
        assert_eq!((status, res["code"].as_str()), (StatusCode::CONFLICT, Some("scan_in_progress")), "{id}: the scan is checked before the target");
    }
    assert_eq!(w.count("SELECT count(*) FROM media_file WHERE missing = 1"), 2);
    w.scanner.scanning.store(false, Ordering::SeqCst);

    // a scan Go began and did not end (interrupted: its memory says idle, its library row does not): refused alike
    w.conn().execute("UPDATE library SET last_scan_started_at = '2026-12-01 10:00:00+01:00'", []).unwrap();
    for body in [json!({ "ids": ["m-2"], "code": early }), json!({ "all": true, "code": early })] {
        let (status, _, res) = w.call(Method::POST, "/missing/delete", Some(body.clone()), &root).await;
        assert_eq!((status, res["code"].as_str()), (StatusCode::CONFLICT, Some("scan_in_progress")), "{body}");
    }
    let (status, _, res) = w.send(delete_one("m-1", Some(early.clone()))).await;
    assert_eq!((status, res["code"].as_str()), (StatusCode::CONFLICT, Some("scan_in_progress")), "an interrupted scan");
    assert_eq!(w.count("SELECT count(*) FROM media_file WHERE missing = 1"), 2);
    w.conn().execute("UPDATE library SET last_scan_started_at = '0001-01-01 00:00:00+00:00'", []).unwrap();
    assert_eq!(w.orphans(), 1, "no clean-up ran for a refused delete");

    // every kind of delete takes the code: none, or a wrong one, is refused
    for body in [json!({ "ids": ["m-2"] }), json!({ "all": true })] {
        let (status, _, res) = w.call(Method::POST, "/missing/delete", Some(body.clone()), &root).await;
        assert_eq!((status, res["code"].as_str(), res["twoFactor"].as_str()), (StatusCode::FORBIDDEN, Some("code_required"), Some("code")), "{body}");
        let mut wrong = body.clone();
        wrong["code"] = json!("000000");
        let (status, _, res) = w.call(Method::POST, "/missing/delete", Some(wrong), &root).await;
        assert_eq!((status, res["code"].as_str()), (StatusCode::FORBIDDEN, Some("invalid_code")), "{body}");
    }
    let (status, _, res) = w.send(delete_one("m-1", None)).await;
    assert_eq!((status, res["code"].as_str()), (StatusCode::FORBIDDEN, Some("code_required")));
    assert_eq!(w.count("SELECT count(*) FROM media_file WHERE missing = 1"), 2);
    assert_eq!(w.orphans(), 1);

    // refused for something else before the code is looked at: a bad body, a song that is not missing
    let code = codes.pop().unwrap();
    let (status, _, _) = w.call(Method::POST, "/missing/delete", Some(json!({ "all": true, "ids": ["m-1"], "code": code })), &root).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = w.send(delete_one("s-1", Some(code.clone()))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a song that is there");
    let (status, _, _) = w.send(delete_one("nope", Some(code.clone()))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "no such song");
    assert_eq!(w.orphans(), 1);

    // a DELETE's body refused (a field it does not take, not JSON, too large): the code in it is not spent
    let delete_with_body = |content_type: &str, body: String, header_code: Option<&str>| {
        let mut req = Request::builder()
            .method(Method::DELETE)
            .uri("/sonus/v1/missing/m-1")
            .header("X-ND-Authorization", format!("Bearer {root}"))
            .header(header::CONTENT_TYPE, content_type);
        if let Some(code) = header_code {
            req = req.header("X-Sonus-OTP", code);
        }
        req.body(full(body)).unwrap()
    };
    for (request, want) in [
        (delete_with_body("application/json", json!({ "code": early, "force": true }).to_string(), None), StatusCode::BAD_REQUEST),
        (delete_with_body("text/plain", json!({ "code": early }).to_string(), Some(&early)), StatusCode::UNSUPPORTED_MEDIA_TYPE),
    ] {
        assert_eq!(w.send(request).await.0, want);
    }
    let (status, _, res) = w.send_oversized(Method::DELETE, "/missing/m-1", &root, Some(&early)).await;
    assert_eq!((status, res["code"].as_str()), (StatusCode::PAYLOAD_TOO_LARGE, Some("payload_too_large")), "the code in the header");
    assert_eq!(w.count("SELECT count(*) FROM media_file WHERE missing = 1"), 2);
    assert_eq!(w.orphans(), 1, "still: no refused request ran the clean-up");

    // with the code: in a DELETE's body, and the ones the refusals above did not spend; in X-Sonus-OTP for a POST
    let (status, _, _) = w.send(delete_with_body("application/json", json!({ "code": early }).to_string(), None)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "the code the scan's and the bodies' refusals did not spend, in the body");
    let (status, _, res) = w.call(Method::POST, "/missing/delete", Some(json!({ "ids": ["m-2"], "code": code })), &root).await;
    assert_eq!((status, res["deleted"].clone()), (StatusCode::OK, json!(1)), "the code the bad requests did not spend: {res}");
    // ids that name no missing file: not refused, the code taken (it is no good a second time)
    let spent = codes.pop().unwrap();
    let (status, _, res) = w.call(Method::POST, "/missing/delete", Some(json!({ "ids": ["s-1"], "code": spent })), &root).await;
    assert_eq!((status, res["deleted"].clone()), (StatusCode::OK, json!(0)));
    assert_eq!(w.orphans(), 0, "the clean-up ran though nothing was deleted");
    let (status, _, res) = w.call(Method::POST, "/missing/delete", Some(json!({ "ids": ["s-1"], "code": spent })), &root).await;
    assert_eq!((status, res["code"].as_str()), (StatusCode::FORBIDDEN, Some("invalid_code")), "the code was spent");
    // a single delete with the code in X-Sonus-OTP
    w.conn().execute("UPDATE media_file SET missing = 1 WHERE id = 's-2'", []).unwrap();
    let (status, _, _) = w.send(delete_one("s-2", Some(codes.pop().unwrap()))).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "the code in X-Sonus-OTP");
    let last = codes.pop().unwrap();
    let all = Request::builder()
        .method(Method::POST)
        .uri("/sonus/v1/missing/delete")
        .header("X-ND-Authorization", format!("Bearer {root}"))
        .header("X-Sonus-OTP", last)
        .header(header::CONTENT_TYPE, "application/json")
        .body(full(json!({ "all": true }).to_string()))
        .unwrap();
    let (status, _, res) = w.send(all).await;
    assert_eq!((status, res["deleted"].clone()), (StatusCode::OK, json!(0)), "{res}");
    assert_eq!(w.count("SELECT count(*) FROM media_file WHERE missing = 1"), 0);
    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn without_scan_control_missing_files_are_not_deleted() {
    let w = world(Options { no_scan_control: true, ..Options::default() }).await;
    let root = w.token_for("root", "toor").await;
    w.seed_orphan();
    for (method, path, body) in [
        (Method::DELETE, "/missing/m-1", None),
        (Method::DELETE, "/missing/nope", None),
        (Method::POST, "/missing/delete", Some(json!({ "ids": ["m-1"] }))),
        (Method::POST, "/missing/delete", Some(json!({ "all": true }))),
    ] {
        let (status, _, res) = w.call(method.clone(), path, body, &root).await;
        assert_eq!((status, res["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("upstream_unavailable")), "{method} {path}");
    }
    assert_eq!(w.count("SELECT count(*) FROM media_file WHERE missing = 1"), 2);
    assert_eq!(w.orphans(), 1, "no clean-up ran");
}

#[tokio::test]
async fn under_required_an_admin_without_two_step_verification_cannot_delete_missing_files() {
    let w = world(Options { policy: TwoFactor::Required, ..Options::default() }).await;
    w.seed_orphan();
    let now = now_unix();
    let root = w.signer.sign(&Claims {
        issuer: "ND".into(),
        subject: "root".into(),
        audience: Vec::new(),
        issued_at: now,
        expires_at: now + 600,
        user_id: "id-root".into(),
        is_admin: true,
        epoch: 0,
        id: String::new(),
    });
    for (method, path, body) in [
        (Method::DELETE, "/missing/m-1", None),
        (Method::POST, "/missing/delete", Some(json!({ "ids": ["m-1"] }))),
        (Method::POST, "/missing/delete", Some(json!({ "all": true }))),
    ] {
        let (status, _, res) = w.call(method.clone(), path, body, &root).await;
        assert_eq!((status, res["code"].as_str()), (StatusCode::FORBIDDEN, Some("two_factor_setup_required")), "{method} {path}");
    }
    assert_eq!(w.orphans(), 1, "no clean-up ran");
    assert_eq!(w.count("SELECT count(*) FROM media_file WHERE missing = 1"), 2);
}
