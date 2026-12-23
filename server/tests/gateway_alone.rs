//! The gateway where there is no Navidrome (`SONUS_NAVIDROME=off`, `src/gateway/alone.rs`): every way a request used to
//! leave for Navidrome has an answer here. Where Navidrome would be there is a port that takes connections and that
//! nobody may connect to: each test fails when anybody did (`World::drop`).

mod common;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use common::database;
use common::*;
use futures_util::StreamExt;
use hyper::header::{self, HeaderMap};
use hyper::{Method, Request, StatusCode};
use rusqlite::Connection;
use serde_json::{Value, json};
use sonus_server::admin::system::Facts;
use sonus_server::admin::{self, Admin};
use sonus_server::auth::{self, Auth};
use sonus_server::config::{LibraryOptions, Seen, Source, TwoFactor};
use sonus_server::connect::{self, Connect};
use sonus_server::db::Db;
use sonus_server::gateway::Gateway;
use sonus_server::jwt::Signer;
use sonus_server::library::{self, Library};
use sonus_server::scan::{BoxFuture, ScanController, ScanError, ScanEvent, ScanRequest, ScanStatus};
use sonus_server::secrets::{Keys, subsonic_token};
use sonus_server::subsonic::respond::Envelope;
use sonus_server::subsonic::{self, Subsonic};
use sonus_server::web::Web;
use sonus_server::{schema, version};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const KEY: &str = "the test's encryption key";
const SECRET: &str = "the test's session secret";
const ALICE: &str = "u=alice&p=sesame&v=1.16.1&c=test";
/// A name with a control character, which no header can carry.
const ODD: &str = "o\u{1}dd";
const ODD_KEY: &str = "nmkj-hgfe-dcba-9876-5432-zyxw-vuts-rqpn";
const WRONG: &str = "Wrong username or password";

fn envelope(status: &str) -> String {
    format!(r#"{{"subsonic-response":{{"status":"{status}","version":"1.16.1","type":"sonus","serverVersion":"{}","openSubsonic":true"#, version())
}

fn error(code: i32, message: &str) -> String {
    format!(r#"{},"error":{{"code":{code},"message":"{message}"}}}}}}"#, envelope("failed"))
}

/// A scanner that has never scanned.
struct NoScan;

impl ScanController for NoScan {
    fn status(&self) -> BoxFuture<'_, Result<ScanStatus, ScanError>> {
        Box::pin(async { Ok(ScanStatus::default()) })
    }

    fn start(&self, _: ScanRequest) -> BoxFuture<'_, Result<ScanStatus, ScanError>> {
        self.status()
    }

    fn subscribe(&self) -> tokio::sync::broadcast::Receiver<ScanEvent> {
        tokio::sync::broadcast::channel(1).0.subscribe()
    }
}

struct Options {
    /// The gateway has what it answers with (false: still starting).
    started: bool,
    base_path: &'static str,
    /// The web client is served, the old interface retired with it.
    web: bool,
    /// Failed sign-ins per window (0: no limit).
    limit: i64,
    /// A database just made, nobody in it.
    fresh: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { started: true, base_path: "", web: false, limit: 0, fresh: false }
    }
}

struct World {
    addr: SocketAddr,
    gateway: Gateway,
    /// Where Navidrome would be.
    nobody: std::net::TcpListener,
    database: PathBuf,
    dir: PathBuf,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        // (a connection made is there to be accepted, whether anything was sent on it or not)
        let connected = self.nobody.accept().is_ok();
        if !std::thread::panicking() {
            assert!(!connected, "something connected to where Navidrome would be");
        }
    }
}

static WORLDS: AtomicUsize = AtomicUsize::new(0);

fn web_client(dir: &Path) -> PathBuf {
    let web = dir.join("web");
    std::fs::create_dir_all(web.join("src")).unwrap();
    std::fs::write(web.join("index.html"), "<!doctype html><title>Sonus</title>").unwrap();
    web
}

async fn world(options: Options) -> World {
    let dir = std::env::temp_dir().join(format!("sonus-alone-test-{}-{}", std::process::id(), WORLDS.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("navidrome.db");
    let keys = Keys::new(KEY);
    schema::create(&file, &dir.join("music").to_string_lossy()).unwrap();
    let conn = Connection::open(&file).unwrap();
    database::set_session_secret(&conn, &keys, SECRET);
    if !options.fresh {
        let alice = database::add_user(&conn, &keys, "alice", "sesame");
        database::make_admin(&conn, &alice);
        database::grant_library(&conn, &alice);
        let odd = database::add_user(&conn, &keys, ODD, "odd-word");
        database::grant_library(&conn, &odd);
        database::add_app_password(&conn, &keys, &odd, "key-odd", ODD_KEY);
        database::add_user(&conn, &keys, " blank", "blank-word");
    }
    drop(conn);

    let nobody = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    nobody.set_nonblocking(true).unwrap();
    let mut setup = GatewaySetup { alone: true, rust_scanner: true, checks_sign_ins: true, base_path: options.base_path, ..GatewaySetup::default() };
    // even a user header believed from this very address signs nobody in
    setup.trusted = "127.0.0.1/32";
    if options.started {
        let (db, signer) = (Db::open(&file).unwrap(), Signer::new(SECRET.as_bytes()));
        auth::store::prepare(&db).unwrap();
        let window = Duration::from_secs(20);
        setup.subsonic = Some(Subsonic::new(subsonic::Setup {
            db: db.clone(),
            keys: keys.clone(),
            two_factor: TwoFactor::Optional,
            limit: options.limit,
            window,
            envelope: Envelope::own(),
            frame_options: "SAMEORIGIN".into(),
        }));
        let library = Library::new(library::Setup {
            db: db.clone(),
            options: LibraryOptions { alone: true, data_folder: dir.to_string_lossy().into_owned(), ..LibraryOptions::default() },
            envelope: Envelope::own(),
            frame_options: "SAMEORIGIN".into(),
            base_path: options.base_path.into(),
            public_signer: None,
        });
        library.set_scan(Arc::new(NoScan), Some(signer.clone()));
        setup.library = Some(library);
        let connect = Connect::new(connect::Setup::new(db.clone())).unwrap();
        setup.connect = Some(connect.clone());
        let auth = Arc::new(Auth::new(auth::Setup {
            db: db.clone(),
            keys: keys.clone(),
            two_factor: TwoFactor::Optional,
            signer: signer.clone(),
            session_timeout: Duration::from_secs(3600),
            limit: options.limit,
            window,
            base_path: options.base_path.into(),
            web_client: options.web,
            alone: true,
            frame_options: "SAMEORIGIN".into(),
            enable_gravatar: false,
            auto_login: String::new(),
        }));
        setup.auth = Some(auth.clone());
        setup.admin = Some(Admin::new(admin::Setup {
            auth,
            db,
            keys,
            two_factor: TwoFactor::Optional,
            signer,
            session_timeout: Duration::from_secs(3600),
            auth_limit: 0,
            auth_window: window,
            read_limit: 0,
            write_limit: 0,
            rate_window: window,
            frame_options: "SAMEORIGIN".into(),
            enable_user_editing: true,
            connect: Some(connect),
            scan: Some(Arc::new(NoScan)),
            now_playing: None,
            data_folder: dir.clone(),
            facts: Facts {
                seen: vec![Seen { name: "SONUS_NAVIDROME", value: Some("off".into()), source: Source::Environment }],
                legacy_retired: true,
                web_serving: options.web,
                ..Facts::default()
            },
            tag_mappings: None,
        }));
    }
    let web = options.web.then(|| Web::open(&web_client(&dir), options.base_path, "SAMEORIGIN", true).unwrap());
    let mut kept = None;
    let (addr, _) = gateway_with(nobody.local_addr().unwrap(), setup, |gateway| {
        if let Some(web) = web {
            gateway.set_web(web);
        }
        kept = Some(gateway.clone());
    })
    .await;
    World { addr, gateway: kept.unwrap(), nobody, database: file, dir }
}

type Answer = (StatusCode, HeaderMap, String);

impl World {
    async fn request(&self, request: Request<TestBody>) -> Answer {
        let response = send(self.addr, request).await;
        let (status, headers) = (response.status(), response.headers().clone());
        let body = String::from_utf8(body_bytes(response.into_body()).await.to_vec()).unwrap();
        assert!(!body.to_lowercase().contains("navidrome"), "an answer that names Navidrome: {body}");
        (status, headers, body)
    }

    async fn get(&self, target: &str) -> Answer {
        self.request(Request::get(target).body(empty()).unwrap()).await
    }

    async fn ask(&self, method: Method, target: &str) -> Answer {
        self.request(Request::builder().method(method).uri(target).body(empty()).unwrap()).await
    }

    async fn form(&self, target: &str, form: impl Into<Bytes>) -> Answer {
        self.request(Request::post(target).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(full(form)).unwrap()).await
    }

    async fn json(&self, method: Method, target: &str, body: Value, token: &str) -> (StatusCode, Value) {
        let request = Request::builder().method(method).uri(target).header(header::CONTENT_TYPE, "application/json");
        let request = request.header("X-ND-Authorization", format!("Bearer {token}"));
        let body = if body.is_null() { empty() } else { full(body.to_string()) };
        let (status, _, text) = self.request(request.body(body).unwrap()).await;
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    fn read<T: rusqlite::types::FromSql>(&self, sql: &str) -> T {
        Connection::open(&self.database).unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
    }
}

/// The headers Navidrome's middlewares gave every answer.
fn assert_navidromes_headers(headers: &HeaderMap, what: &str) {
    for (name, value) in [
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "SAMEORIGIN"),
        ("referrer-policy", "same-origin"),
        ("permissions-policy", "autoplay=(), camera=(), microphone=(), usb=()"),
    ] {
        assert_eq!(headers.get(name).map(|v| v.to_str().unwrap()), Some(value), "{what}: {name}");
    }
    assert_eq!(values(headers, "vary")[0], "Origin", "{what}");
}

#[tokio::test]
#[should_panic(expected = "something connected to where Navidrome would be")]
async fn a_connection_to_where_navidrome_would_be_fails_its_test() {
    let w = world(Options { started: false, ..Options::default() }).await;
    TcpStream::connect(w.nobody.local_addr().unwrap()).await.unwrap();
}

// ---------------------------------------------------------------- the Subsonic API

#[tokio::test]
async fn a_method_of_the_library_is_answered_under_this_servers_name() {
    let w = world(Options::default()).await;
    let (status, headers, body) = w.get(&format!("/rest/ping?{ALICE}&f=json")).await;
    assert_eq!((status, body), (StatusCode::OK, format!("{}}}}}", envelope("ok"))));
    assert_navidromes_headers(&headers, "ping");
    let (_, _, body) = w.get(&format!("/rest/tokenInfo.view?{ALICE}&f=json")).await;
    assert!(body.ends_with(r#""tokenInfo":{"username":"alice"}}}"#), "{body}");
    let (_, _, body) = w.get(&format!("/rest/getScanStatus?{ALICE}&f=json")).await;
    assert!(body.contains(r#""scanStatus":{"scanning":false"#), "{body}");
    assert_ne!(w.read::<Option<String>>("SELECT last_access_at FROM user WHERE id = 'id-alice'"), None, "the last access is noted");
    // refused sign-ins as ever
    assert_eq!(w.get("/rest/ping?u=alice&p=wrong&v=1.16.1&c=test&f=json").await.2, error(40, WRONG));
    assert_eq!(w.get("/rest/ping?u=alice&p=sesame&c=test&f=json").await.2, error(10, "missing parameter: 'v'"));
}

#[tokio::test]
async fn a_query_or_a_form_go_cannot_read_is_its_error_0() {
    let w = world(Options::default()).await;
    let semicolon = "invalid semicolon separator in query";
    for method in ["ping", "getAlbumList2", "getPodcasts", "startScan", "tokenInfo", "connect", "getOpenSubsonicExtensions"] {
        let (status, headers, body) = w.get(&format!("/rest/{method}?{ALICE}&f=json&x=1;y")).await;
        assert_eq!((status, body), (StatusCode::OK, error(0, semicolon)), "{method}");
        assert_navidromes_headers(&headers, method);
        assert_eq!(w.form(&format!("/rest/{method}?f=json"), format!("{ALICE}&x=1;y")).await.2, error(0, semicolon), "{method}: in its form");
    }
    // in the format asked for
    let (_, headers, body) = w.get(&format!("/rest/ping?{ALICE}&x=%zz")).await;
    assert_eq!(headers["content-type"], "application/xml");
    assert!(body.contains(r#"<error code="0" message="invalid URL escape &#34;%zz&#34;"></error>"#), "{body}");
    let (_, headers, body) = w.get(&format!("/rest/ping?{ALICE}&f=jsonp&callback=cb&x=1;y")).await;
    assert_eq!((headers["content-type"].to_str().unwrap(), body), ("application/javascript", format!("cb({})", error(0, semicolon))));
}

#[tokio::test]
async fn a_web_sessions_token_opens_the_subsonic_api_no_more() {
    let w = world(Options { limit: 2, ..Options::default() }).await;
    let (_, session) = w.json(Method::POST, "/auth/login", json!({ "username": "alice", "password": "sesame" }), "").await;
    let token = session["token"].as_str().unwrap().to_string();
    // far more of them than the limit of failed sign-ins: an old page left open
    for method in ["ping", "startScan", "getScanStatus", "getAlbumList2", "getPodcasts", "connect", "stream"] {
        let (status, _, body) = w.get(&format!("/rest/{method}?u=alice&jwt={token}&v=1.16.1&c=test&f=json")).await;
        assert_eq!((status, body), (StatusCode::OK, error(40, WRONG)), "{method}");
    }
    let (_, headers, body) = w.get(&format!("/rest/ping?u=alice&jwt={token}&v=1.16.1&c=test")).await;
    assert_eq!(headers["content-type"], "application/xml");
    assert!(body.contains(r#"<error code="40" message="Wrong username or password">"#), "{body}");
    assert_eq!(w.get(&format!("/rest/ping?{ALICE}&f=json")).await.2, format!("{}}}}}", envelope("ok")), "alice's other clients are not locked out");
}

#[tokio::test]
async fn a_name_no_header_can_carry_is_a_user_like_any_other() {
    let w = world(Options::default()).await;
    for (credentials, cookie) in [
        ("u=o%01dd&p=odd-word".to_string(), "nd-player-"),
        (format!("apiKey={ODD_KEY}"), "nd-player-"),
        // a blank at the start: a header's value, but not one that is read back as it was
        ("u=%20blank&p=blank-word".to_string(), "nd-player-20626c616e6b="),
    ] {
        for method in ["ping", "getPlaylists", "getAlbumList2", "getScanStatus"] {
            let (status, headers, body) = w.get(&format!("/rest/{method}?{credentials}&type=newest&v=1.16.1&c=test&f=json")).await;
            assert_eq!(status, StatusCode::OK);
            assert!(body.starts_with(&envelope("ok")), "{credentials} {method}: {body}");
            assert!(headers[header::SET_COOKIE].to_str().unwrap().starts_with(cookie), "{credentials} {method}: {headers:?}");
        }
        assert!(w.get(&format!("/rest/getPodcasts?{credentials}&v=1.16.1&c=test&f=json")).await.2.contains("not supported"), "{credentials}");
    }
    assert_eq!(w.read::<i64>("SELECT count(*) FROM player WHERE user_id LIKE 'id-o%'"), 1, "one player, whichever way they sign in");
}

#[tokio::test]
async fn a_method_this_server_does_not_have_says_so_in_the_format_asked_for() {
    let w = world(Options::default()).await;
    for method in ["getIndexes", "getTopSongs", "getShares", "getBookmarks", "download", "getAvatar", "jukeboxControl", "getPodcasts", "search", "getVideos"] {
        let (status, headers, body) = w.get(&format!("/rest/{method}.view?{ALICE}&f=json")).await;
        assert_eq!((status, body), (StatusCode::OK, error(0, &format!("{method} is not supported by this server"))));
        assert_navidromes_headers(&headers, method);
    }
    let (_, headers, body) = w.get(&format!("/rest/getIndexes?{ALICE}")).await;
    assert_eq!(headers["content-type"], "application/xml");
    assert!(body.contains(r#"<error code="0" message="getIndexes is not supported by this server"></error>"#), "{body}");
    let (_, _, body) = w.form("/rest/getIndexes", format!("{ALICE}&f=jsonp&callback=cb")).await;
    assert_eq!(body, format!("cb({})", error(0, "getIndexes is not supported by this server")));
    // signed in first
    assert_eq!(w.get("/rest/getIndexes?u=alice&p=wrong&v=1.16.1&c=test&f=json").await.2, error(40, WRONG));
}

/// The library's normal answers are JSON only: in the other formats it leaves a request, or refuses it itself; the
/// client gets a Subsonic error either way.
#[tokio::test]
async fn what_the_library_does_not_answer_is_an_error_in_the_format_asked_for() {
    let w = world(Options::default()).await;
    let (status, headers, body) = w.get(&format!("/rest/getAlbumList2?{ALICE}&type=newest")).await;
    assert_eq!((status, headers["content-type"].to_str().unwrap()), (StatusCode::OK, "application/xml"));
    assert!(body.contains(r#"status="failed""#) && body.contains(r#"type="sonus""#) && body.contains(r#"<error code="0""#), "{body}");
    assert_navidromes_headers(&headers, "getAlbumList2");
    let (_, _, body) = w.get(&format!("/rest/getAlbumList2?{ALICE}&type=newest&f=jsonp&callback=cb")).await;
    assert!(body.starts_with(&format!("cb({}", envelope("failed"))) && body.contains(r#""error":{"code":0,"#), "{body}");
}

#[tokio::test]
async fn sonus_connect_version_1_is_gone_and_version_2_opens() {
    let w = world(Options::default()).await;
    let upgrade = |query: String| {
        Request::get(format!("/rest/connect?{query}"))
            .header(header::HOST, "music.example")
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
            .body(empty())
            .unwrap()
    };
    // refused before the WebSocket is one: a version 1 client that got one would be back a second after each close
    let gone = error(0, "Sonus Connect version 1 is not supported by this server: protocol=2 is");
    for query in [format!("{ALICE}&f=json"), format!("{ALICE}&f=json&protocol=1")] {
        let (status, headers, body) = w.request(upgrade(query)).await;
        assert_eq!((status, body.as_str()), (StatusCode::GONE, gone.as_str()));
        assert!(headers.get(header::UPGRADE).is_none());
    }
    assert_eq!(w.get(&format!("/rest/connect?{ALICE}&f=json")).await.0, StatusCode::GONE, "without a WebSocket too");
    assert_eq!(w.request(upgrade("u=alice&p=wrong&v=1.16.1&c=test&f=json".into())).await.2, error(40, WRONG));

    let (mut socket, response) =
        within("the WebSocket", tokio_tungstenite::connect_async(format!("ws://{}/rest/connect?{ALICE}&protocol=2", w.addr))).await.expect("version 2 opens");
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    use futures_util::SinkExt;
    let hello = json!({ "type": "hello", "deviceId": "pc-study-01", "name": "PC", "kind": "desktop", "canPlay": true, "client": "test" });
    socket.send(tokio_tungstenite::tungstenite::Message::text(hello.to_string())).await.unwrap();
    let welcome = within("the welcome", socket.next()).await.unwrap().unwrap().into_text().unwrap();
    assert!(welcome.contains(r#""type":"welcome""#), "{welcome}");
}

#[tokio::test]
async fn the_extensions_are_this_servers_own_list() {
    let w = world(Options { web: true, ..Options::default() }).await;
    let list = concat!(
        r#"{"name":"formPost","versions":[1]},{"name":"songLyrics","versions":[1]},{"name":"transcodeOffset","versions":[1]},"#,
        r#"{"name":"playbackReport","versions":[1]},{"name":"apiKeyAuthentication","versions":[1]},{"name":"sonusDeviceLogin","versions":[1]},"#,
        r#"{"name":"sonusConnect","versions":[2]},{"name":"sonusAdmin","versions":[1]},{"name":"sonusSmartPlaylists","versions":[1]}"#
    );
    let answer = format!(r#"{},"openSubsonicExtensions":[{list}]}}}}"#, envelope("ok"));
    // no sign-in, whatever comes along
    for target in ["/rest/getOpenSubsonicExtensions?f=json", "/rest/getOpenSubsonicExtensions.view?u=alice&p=wrong&f=json"] {
        let (status, headers, body) = w.get(target).await;
        assert_eq!((status, headers["content-type"].to_str().unwrap(), &body), (StatusCode::OK, "application/json", &answer), "{target}");
        assert_navidromes_headers(&headers, target);
    }
    assert_eq!(w.form("/rest/getOpenSubsonicExtensions", "f=json").await.2, answer, "the format named in a form");
    assert_eq!(w.get("/rest/getOpenSubsonicExtensions?f=jsonp&callback=cb").await.2, format!("cb({answer})"));
    let (_, headers, body) = w.get("/rest/getOpenSubsonicExtensions").await;
    assert_eq!(headers["content-type"], "application/xml");
    let start = format!(
        r#"<subsonic-response xmlns="http://subsonic.org/restapi" status="ok" version="1.16.1" type="sonus" serverVersion="{}" openSubsonic="true"><openSubsonicExtensions name="formPost"><versions>1</versions></openSubsonicExtensions>"#,
        version()
    );
    assert!(body.starts_with(&start) && body.contains(r#"name="sonusConnect"><versions>2</versions><"#) && body.ends_with("</subsonic-response>"), "{body}");
    let (status, _, body) = w.ask(Method::HEAD, "/rest/getOpenSubsonicExtensions?f=json").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, ""));

    // with the playback library
    let ledger = Arc::new(sonus_server::renditions::ledger::Ledger::in_memory());
    w.gateway.library().unwrap().set_renditions(Arc::new(sonus_server::renditions::Renditions::new(ledger, w.dir.join("playback"))));
    let with = answer.replace(
        r#"{"name":"sonusSmartPlaylists","versions":[1]}"#,
        r#"{"name":"sonusSmartPlaylists","versions":[1]},{"name":"sonusRenditions","versions":[1]}"#,
    );
    assert_eq!(w.get("/rest/getOpenSubsonicExtensions?f=json").await.2, with);
}

#[tokio::test]
async fn without_a_web_client_no_app_is_sent_to_its_page() {
    for web in [true, false] {
        let w = world(Options { web, ..Options::default() }).await;
        let list = w.get("/rest/getOpenSubsonicExtensions?f=json").await.2;
        assert_eq!((list.contains("sonusDeviceLogin"), list.contains("apiKeyAuthentication")), (web, true));
        let start = Request::post("/auth/device/start").header("content-type", "application/json");
        let (status, _, body) = w.request(start.body(full(r#"{"client":"Sonus","device":"a phone"}"#)).unwrap()).await;
        assert_eq!((status == StatusCode::OK, body.contains("/#/device?code=")), (web, web), "{status} {body}");
    }
}

#[tokio::test]
async fn a_sign_in_that_could_not_be_checked_is_no_wrong_password() {
    let w = world(Options { limit: 1, ..Options::default() }).await;
    let signed = format!("/rest/ping?{ALICE}&f=json");
    let conn = Connection::open(&w.database).unwrap();
    conn.execute_batch("ALTER TABLE user RENAME TO away").unwrap();
    // (a client takes 40 for a password that is no longer right, and forgets it)
    for _ in 0..3 {
        assert_eq!(w.get(&signed).await.2, error(0, "Internal error"));
    }
    conn.execute_batch("ALTER TABLE away RENAME TO user").unwrap();
    assert!(w.get(&signed).await.2.contains(r#""status":"ok""#), "and none of it counted against the user");
}

// ---------------------------------------------------------------- everything else

#[tokio::test]
async fn paths_nobody_answers_are_404_without_naming_navidrome() {
    for web in [false, true] {
        let w = world(Options { web, ..Options::default() }).await;
        for path in ["/rest/nothing", "/rest/nothing.view?f=json", "/rest", "/rest/", "/rest/Ping", "/nothing", "/jellyfin/Items", "/sonus", "//rest/ping"] {
            for method in [Method::GET, Method::POST, Method::HEAD, Method::DELETE, Method::OPTIONS] {
                let (status, headers, body) = w.ask(method.clone(), path).await;
                let expected = if method == Method::HEAD { "" } else { "404 page not found\n" };
                assert_eq!((status, body.as_str()), (StatusCode::NOT_FOUND, expected), "{method} {path}, web: {web}");
                assert_eq!(headers["content-type"], "text/plain; charset=utf-8");
                assert_navidromes_headers(&headers, path);
            }
        }
        // the old interface and what belonged to it; no refusal in the name of a scanner either
        for path in ["/api", "/api/song/1", "/api/library", "/api/missing", "/share/abc", "/share/img/x", "/app/index.html"] {
            for method in [Method::GET, Method::POST, Method::DELETE] {
                assert_eq!(w.ask(method.clone(), path).await.0, StatusCode::NOT_FOUND, "{method} {path}, web: {web}");
            }
        }
        for (path, status) in [("/", StatusCode::OK), ("/app/", StatusCode::FOUND)] {
            assert_eq!(w.get(path).await.0, if web { status } else { StatusCode::NOT_FOUND }, "{path}, web: {web}");
        }
        assert_eq!(w.ask(Method::GET, "/auth/no/such/route").await.0, StatusCode::NOT_FOUND);
        assert_eq!(w.ask(Method::GET, "/sonus/v1/nothing").await.0, StatusCode::NOT_FOUND);
        assert!(w.gateway.leftovers().take().1.is_empty(), "nothing is left to anyone");
    }
}

#[tokio::test]
async fn ping_and_robots_are_answered_as_navidrome_did() {
    let w = world(Options { base_path: "/music", ..Options::default() }).await;
    for path in ["/ping", "/PING"] {
        let (status, headers, body) = w.get(path).await;
        assert_eq!((status, headers["content-type"].to_str().unwrap(), body.as_str()), (StatusCode::OK, "text/plain", "."), "{path}");
        assert_navidromes_headers(&headers, path);
    }
    let (status, headers, body) = w.ask(Method::HEAD, "/ping").await;
    assert_eq!((status, headers["content-length"].to_str().unwrap(), body.as_str()), (StatusCode::OK, "1", ""));
    for path in ["/robots.txt", "/music/robots.txt"] {
        let (status, _, body) = w.get(path).await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, "User-agent: *\nDisallow: /"), "{path}");
    }
    for (method, path) in [(Method::GET, "/music/ping"), (Method::POST, "/ping"), (Method::POST, "/robots.txt"), (Method::GET, "/pings")] {
        assert_eq!(w.ask(method, path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
    // under the base path everything is as at the root; beside it there is nothing
    assert_eq!(w.get(&format!("/music/rest/ping?{ALICE}&f=json")).await.2, format!("{}}}}}", envelope("ok")));
    assert_eq!(w.get(&format!("/rest/ping?{ALICE}&f=json")).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_cors_preflight_is_answered_as_navidromes_middleware_did() {
    let w = world(Options::default()).await;
    let preflight = |path: &str, headers: &[(&str, &str)]| {
        let request = headers.iter().fold(Request::builder().method(Method::OPTIONS).uri(path), |request, (name, value)| request.header(*name, *value));
        request.body(empty()).unwrap()
    };
    let asked =
        [("Origin", "https://app.example"), ("Access-Control-Request-Method", "POST"), ("Access-Control-Request-Headers", "content-type,x-nd-authorization")];
    for path in ["/rest/ping", "/rest/stream.view", "/rest/getOpenSubsonicExtensions", "/rest/nothing", "/auth/login", "/auth/device/start"] {
        let (status, headers, body) = w.request(preflight(path, &asked)).await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, ""), "{path}");
        assert_eq!(headers["access-control-allow-origin"], "*");
        assert_eq!(headers["access-control-allow-methods"], "POST");
        assert_eq!(headers["access-control-allow-headers"], "Content-Type, X-Nd-Authorization");
        assert_eq!(headers["content-length"], "0");
        assert_eq!(values(&headers, "vary"), ["Origin", "Access-Control-Request-Method", "Access-Control-Request-Headers"]);
        assert_navidromes_headers(&headers, path);
    }
    // the management API answers its own; the rest has none
    assert_eq!(w.request(preflight("/sonus/v1/users", &asked)).await.0, StatusCode::NO_CONTENT);
    assert_eq!(w.request(preflight("/nothing", &asked)).await.0, StatusCode::NOT_FOUND);
    // one without an origin is a request like any other
    assert_eq!(w.request(preflight("/rest/ping?f=json", &asked[1..])).await.2, error(10, "missing parameter: 'u'"));
    // and what a page then sends is answered with what lets it read the answer
    let page = Request::get("/rest/nothing").header("Origin", "https://app.example").body(empty()).unwrap();
    let (_, headers, _) = w.request(page).await;
    assert_eq!(headers["access-control-allow-origin"], "*");
    assert_eq!(headers["access-control-expose-headers"], "X-Content-Duration, X-Total-Count, X-Nd-Authorization");
}

#[tokio::test]
async fn until_start_up_is_done_everything_but_the_web_client_waits() {
    let w = world(Options { started: false, web: true, ..Options::default() }).await;
    let signed = format!("/rest/ping?{ALICE}&f=json");
    for path in [signed.as_str(), "/rest/getOpenSubsonicExtensions", "/rest/nothing", "/auth/login", "/sonus/v1/bootstrap", "/ping", "/nothing"] {
        let (status, headers, body) = w.get(path).await;
        assert_eq!((status, body.as_str()), (StatusCode::SERVICE_UNAVAILABLE, "The music server is starting"), "{path}");
        assert_eq!(headers["retry-after"], "5", "{path}");
    }
    assert_eq!(w.get("/").await.0, StatusCode::OK, "the page is there, and says that the server is starting");
}

#[tokio::test]
async fn nobody_is_signed_in_by_a_header() {
    let w = world(Options::default()).await;
    for name in ["Remote-User", "x-sonus-user-0123456789abcdef"] {
        for path in ["/rest/ping?v=1.16.1&c=test&f=json", "/rest/startScan?v=1.16.1&c=test&f=json", "/rest/getPodcasts?v=1.16.1&c=test&f=json"] {
            let request = Request::get(path).header(name, "alice").body(empty()).unwrap();
            assert_eq!(w.request(request).await.2, error(10, "missing parameter: 'u'"), "{name} {path}");
        }
        let request = Request::get("/auth/2fa").header(name, "alice").body(empty()).unwrap();
        assert_eq!(w.request(request).await.0, StatusCode::UNAUTHORIZED, "{name}");
    }
}

// ---------------------------------------------------------------- bodies

/// A refusal reads the body it does not need, so its answer arrives and the next request goes over the same connection.
#[tokio::test]
async fn a_body_nobody_needs_does_not_cost_the_connection() {
    const LONG: usize = 3 << 20;
    let w = world(Options { web: true, ..Options::default() }).await;
    let form = "application/x-www-form-urlencoded";
    let signed = format!("/rest/getPodcasts?{ALICE}&f=json");
    let session = "/rest/ping?u=alice&jwt=x&v=1.16.1&c=test&f=json";
    for (path, content_type, length, status) in [
        ("/nothing", "application/json", LONG, StatusCode::NOT_FOUND),
        ("/rest/nothing", form, LONG, StatusCode::NOT_FOUND),
        ("/api/playlist", "application/json", LONG, StatusCode::NOT_FOUND), // the web client's refusal of the old interface
        (signed.as_str(), "application/json", LONG, StatusCode::OK),
        (session, "application/octet-stream", LONG, StatusCode::OK),
        ("/rest/ping?x=1;y", "text/plain", LONG, StatusCode::OK),
        ("/rest/getOpenSubsonicExtensions", "text/plain", LONG, StatusCode::OK),
        // a form longer than Go reads one
        ("/rest/ping?f=json", form, 11 << 20, StatusCode::OK),
    ] {
        let mut connection = connect(w.addr).await;
        let request = Request::post(path).header(header::CONTENT_TYPE, content_type).body(full(vec![b'x'; length])).unwrap();
        let response = within("the answer", connection.send_request(request)).await.unwrap_or_else(|e| panic!("{path}: {e}"));
        assert_eq!(response.status(), status, "{path}");
        let body = body_bytes(response.into_body()).await;
        if length > 10 << 20 {
            assert_eq!(body, error(0, "http: request body too large"));
        }
        within("the connection to be free", connection.ready()).await.unwrap_or_else(|e| panic!("{path}: {e}"));
        let next = within("the next answer", connection.send_request(Request::get("/ping").body(empty()).unwrap())).await;
        assert_eq!(next.unwrap_or_else(|e| panic!("{path}: {e}")).status(), StatusCode::OK, "{path}: the next request");
    }
}

#[tokio::test]
async fn a_client_that_waits_to_be_told_to_send_gets_its_answer() {
    let w = world(Options::default()).await;
    let mut stream = TcpStream::connect(w.addr).await.unwrap();
    stream.write_all(b"POST /rest/nothing HTTP/1.1\r\nHost: h\r\nExpect: 100-continue\r\nContent-Length: 5\r\n\r\n").await.unwrap();
    let mut read = [0u8; 1024];
    let n = within("the go-ahead", stream.read(&mut read)).await.unwrap();
    assert_eq!(std::str::from_utf8(&read[..n]).unwrap(), "HTTP/1.1 100 Continue\r\n\r\n");
    stream.write_all(b"12345GET /ping HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n").await.unwrap();
    let mut rest = String::new();
    within("both answers", stream.read_to_string(&mut rest)).await.unwrap();
    assert!(
        rest.starts_with("HTTP/1.1 404 Not Found\r\n") && rest.contains("404 page not found\nHTTP/1.1 200 OK\r\n") && rest.ends_with("\r\n\r\n."),
        "{rest}"
    );
}

// ---------------------------------------------------------------- accounts and the admin pages

#[tokio::test]
async fn the_first_admin_of_a_new_server_is_made_here_and_has_the_library() {
    let w = world(Options { fresh: true, ..Options::default() }).await;
    let (status, boot) = w.json(Method::GET, "/sonus/v1/bootstrap", Value::Null, "").await;
    assert_eq!((status, &boot["firstTime"], &boot["legacyRetired"]), (StatusCode::OK, &json!(true), &json!(true)), "{boot}");
    let account = json!({ "username": "owner", "password": "a long password" });
    let (status, made) = w.json(Method::POST, "/auth/createAdmin", account.clone(), "").await;
    assert_eq!((status, &made["isAdmin"]), (StatusCode::OK, &json!(true)), "{made}");
    assert_eq!(w.json(Method::POST, "/auth/createAdmin", account, "").await.0, StatusCode::FORBIDDEN, "one, and no second");
    assert_eq!(w.json(Method::GET, "/sonus/v1/bootstrap", Value::Null, "").await.1["firstTime"], false);
    // what Navidrome's user repository wrote with the user: every library, the times, a sealed password
    assert_eq!(w.read::<i64>("SELECT count(*) FROM user_library JOIN user ON user.id = user_id WHERE user_name = 'owner' AND library_id = 1"), 1);
    assert_eq!(w.read::<String>("SELECT name FROM user"), "Owner");
    assert_ne!(w.read::<Option<String>>("SELECT last_login_at FROM user"), None);
    assert_ne!(w.read::<String>("SELECT password FROM user"), "a long password");
    let token = subsonic_token(b"a long password", b"c0ffee");
    let (_, _, body) = w.get(&format!("/rest/ping?u=owner&t={token}&s=c0ffee&v=1.16.1&c=test&f=json")).await;
    assert!(body.starts_with(&envelope("ok")), "{body}");

    // a second user, made by the first: the libraries new users get
    let session = made["token"].as_str().unwrap();
    let (status, second) = w.json(Method::POST, "/sonus/v1/users", json!({ "userName": "guest", "password": "another password" }), session).await;
    assert_eq!(status, StatusCode::CREATED, "{second}");
    assert_eq!(w.read::<i64>("SELECT count(*) FROM user_library JOIN user ON user.id = user_id WHERE user_name = 'guest'"), 1);
}

#[tokio::test]
async fn the_admin_pages_are_told_there_is_no_navidrome() {
    let w = world(Options { web: true, ..Options::default() }).await;
    let (_, session) = w.json(Method::POST, "/auth/login", json!({ "username": "alice", "password": "sesame" }), "").await;
    let token = session["token"].as_str().unwrap();
    let (status, system) = w.json(Method::GET, "/sonus/v1/system", Value::Null, token).await;
    assert_eq!((status, &system["mode"], &system["legacyRetired"]), (StatusCode::OK, &json!("standalone"), &json!(true)), "{system}");
    assert_eq!(system["version"], version());
    // a playlist whose rules cannot be read is still not changed; the words name nobody
    let conn = Connection::open(&w.database).unwrap();
    conn.execute(
        "INSERT INTO playlist (id, name, owner_id, rules, created_at, updated_at) VALUES ('pl', 'Odd', 'id-alice', 'no rules', '2026-01-01', '2026-01-01')",
        [],
    )
    .unwrap();
    let (status, refused) = w.json(Method::PATCH, "/sonus/v1/playlists/pl", json!({ "name": "New" }), token).await;
    assert_eq!((status, &refused["code"]), (StatusCode::CONFLICT, &json!("unreadable_rules")), "{refused}");
}
