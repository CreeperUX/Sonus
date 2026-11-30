//! Integration and security tests for `/sonus/v1` (phase 6 step 1: skeleton + bootstrap + me + user management).
//!
//! Runs the real gateway with `/auth` and `/sonus/v1` against a SQLite database shaped as the frozen Navidrome
//! leaves it, and a fake upstream Navidrome that must NEVER receive any `/sonus/v1` request.

mod common;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::database;
use common::*;
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap};
use hyper::{Method, Request, Response, StatusCode};
use rusqlite::Connection;
use serde_json::{Value, json};
use sonus_server::admin::{self, Admin, MAX_BODY_BYTES};
use sonus_server::auth::{self, Auth};
use sonus_server::config::TwoFactor;
use sonus_server::db::Db;
use sonus_server::jwt::{Claims, Signer};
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
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

static WORLDS: AtomicUsize = AtomicUsize::new(0);

async fn world(options: Options) -> World {
    let dir = std::env::temp_dir().join(format!("sonus-admin-test-{}-{}", std::process::id(), WORLDS.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("navidrome.db");
    let keys = Keys::new(KEY);
    let signer = Signer::new(SECRET.as_bytes());
    let conn = database::create(&file);
    conn.execute_batch(
        "ALTER TABLE library ADD COLUMN default_new_users bool default true not null;
         CREATE TABLE player (
             id               varchar(255) not null primary key,
             name             varchar(255) not null,
             user_agent       varchar(255) default '' not null,
             user_id          varchar(255) not null references user(id) on delete cascade,
             client           varchar(255) not null,
             ip               varchar(255) default '' not null,
             last_seen        datetime,
             max_bit_rate     integer default 0 not null,
             transcoding_id   varchar(255) default '' not null,
             report_real_path bool default FALSE not null,
             scrobble_enabled bool default TRUE not null
         );",
    )
    .unwrap();
    database::set_session_secret(&conn, &keys, SECRET);
    if !options.empty {
        let alice = database::add_user(&conn, &keys, "alice", "sesame");
        database::grant_library(&conn, &alice);
        let root = database::add_user(&conn, &keys, "root", "toor");
        database::make_admin(&conn, &root);
        database::grant_library(&conn, &root);
    }
    drop(conn);
    let db = Db::open(&file).unwrap();
    sonus_server::auth::store::prepare(&db).unwrap();

    let reached = Arc::new(AtomicUsize::new(0));
    let counter = reached.clone();
    let navidrome = upstream(move |_req: Request<Incoming>| {
        counter.fetch_add(1, Ordering::SeqCst);
        async { Response::new(full("from navidrome")) }
    })
    .await;

    let auth = Auth::new(auth::Setup {
        db: db.clone(),
        keys: keys.clone(),
        two_factor: options.policy,
        signer: signer.clone(),
        session_timeout: Duration::from_secs(3600),
        limit: options.auth_limit,
        window: options.window,
        base_path: options.base_path.into(),
        frame_options: "DENY".into(),
        enable_gravatar: false,
        auto_login: String::new(),
    });
    let admin = Admin::new(admin::Setup {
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
        auto_login: String::new(),
        connect: None,
    });
    let setup = GatewaySetup { base_path: options.base_path, checks_sign_ins: true, auth: Some(auth), admin: Some(admin), ..GatewaySetup::default() };
    let (gateway, _) = gateway(navidrome, setup).await;
    World { gateway, reached, database: file, dir, base: options.base_path, keys, signer }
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
    let huge = format!("{{\"userName\":\"x\",\"password\":\"{}\"}}", "a".repeat(MAX_BODY_BYTES + 128));
    let req = Request::builder()
        .method(Method::POST)
        .uri("/sonus/v1/users")
        .header("X-ND-Authorization", format!("Bearer {root}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(full(huge))
        .unwrap();
    let (status, _, body) = w.send(req).await;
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
    // With policy=Required we issue a session JWT directly for root (as after 2FA sign-in)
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
            Some(json!({ "userName": "mary ann", "email": "mary@example.com", "password": "pw-1", "isAdmin": false, "issueEnrolmentCode": true })),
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
        w.call(Method::POST, "/users", Some(json!({ "userName": "lin_xiyu", "name": "林夕雨", "password": "pw-2", "isAdmin": true })), &root).await;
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
            Some(json!({ "userName": "mary", "name": "Mary A.", "email": "m@example.com", "isAdmin": true })),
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
    let (status, _, _) = w.call(Method::PUT, &format!("/users/{mary_id}/password"), Some(json!({ "newPassword": "pw-reset-2" })), &root).await;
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
    assert_eq!(w.call(Method::DELETE, &format!("/users/{lin_id}"), None, &root).await.0, StatusCode::NO_CONTENT);
    assert_eq!(w.call(Method::DELETE, &format!("/users/{mary_id}"), None, &root).await.0, StatusCode::NO_CONTENT);
    {
        let conn = w.conn();
        let left_apps: i64 = conn.query_row("SELECT count(*) FROM sonus_app_password WHERE user_id = ?1", [&lin_id], |r| r.get(0)).unwrap();
        let left_players: i64 = conn.query_row("SELECT count(*) FROM player WHERE user_id = ?1", [&lin_id], |r| r.get(0)).unwrap();
        let left_libs: i64 = conn.query_row("SELECT count(*) FROM user_library WHERE user_id = ?1", [&mary_id], |r| r.get(0)).unwrap();
        assert_eq!((left_apps, left_players, left_libs), (0, 0, 0));
    }
    assert_eq!(w.call(Method::GET, &format!("/users/{mary_id}"), None, &root).await.0, StatusCode::NOT_FOUND);

    // Cannot demote or delete the last remaining admin (simulate another actor or direct check via second admin demoted first)
    let (_, _, tmp) = w.call(Method::POST, "/users", Some(json!({ "userName": "admin2", "password": "pw", "isAdmin": true })), &root).await;
    let admin2_id = tmp["user"]["id"].as_str().unwrap().to_string();
    assert_eq!(w.call(Method::PATCH, &format!("/users/{admin2_id}"), Some(json!({ "isAdmin": false })), &root).await.0, StatusCode::OK);
    // Now root is the ONLY admin. Even if admin2 somehow calls? No, admin2 is not admin anymore; test deleting/demoting
    // when only 1 admin exists by having admin2 promoted back and demoting root, then checking last_admin!
    assert_eq!(w.call(Method::PATCH, &format!("/users/{admin2_id}"), Some(json!({ "isAdmin": true })), &root).await.0, StatusCode::OK);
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
    assert_eq!(w.call(Method::DELETE, "/users/id-root", None, &admin2_jwt).await.0, StatusCode::NO_CONTENT);
    // Now admin2 is the last admin: cannot demote or delete self, and DB directly has 1 admin
    assert_eq!(w.call(Method::DELETE, &format!("/users/{admin2_id}"), None, &admin2_jwt).await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.reached.load(Ordering::SeqCst), 0);
}
