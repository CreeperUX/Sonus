//! The Sonus management API (`/sonus/v1`, `docs/sonus-admin.md`, phase 6): skeleton (routing, header-only JWT auth
//! with live database privilege checks, sliding token renewal, local CORS preflight, 64 KiB body limit, tiered rate
//! limits, uniform error & pagination envelopes) plus bootstrap, self-profile/password, and admin user management
//! (step 1); the library and its rename, scan control (`scan.rs`), missing files and Go's clean-up after deleting
//! them (`maintenance.rs`), players, the admin's playlist view and M3U8 export, now playing, the system overview, the
//! settings in force (read only, secrets never shown) and the admin event stream (`events.rs`) (step 2).
//!
//! Security boundary:
//! - The caller is who the session token in `X-ND-Authorization: Bearer <token>` says, and nobody else: `Cookie: jwt=…`
//!   and `?jwt=…` are ignored, and so are a trusted proxy's user header (ExtAuth) and `DevAutoLoginUsername`, which a
//!   cross-site `text/plain` form would carry along (the web client gets its token from `/auth/login`, which honours
//!   both). Bodies must be `application/json`. So cross-site requests cannot ride ambient credentials (CSRF), and tokens
//!   never leak into URLs.
//! - A session is renewed only for a request that carried a verified token, with that token's audience.
//! - Deleting a user, resetting someone else's password, making someone admin, creating an admin and issuing an
//!   enrolment code at creation take the acting admin's own two-step verification code (`Auth::check_own_code`).
//! - Every authenticated request re-reads the caller's row from SQLite (`id`, `token_epoch`, live `is_admin`); a
//!   demoted or deleted admin loses access immediately rather than waiting for the JWT to expire.
//! - Setup-only tokens (`sonus-2fa-setup`, `sonus-2fa-first-admin`) are rejected (`aud` must allow `native`).
//! - Everything under `/sonus/v1` (including `OPTIONS` preflights and unknown paths) is answered locally and never
//!   forwarded to Navidrome.
//!
//! Ported in part from Navidrome (GPL-3.0), © the Navidrome authors (`server/auth.go`: the authenticator and the
//! `JWTRefresher`, by way of `auth/mod.rs`).

pub mod events;
pub mod library;
pub mod maintenance;
pub mod players;
pub mod playlists;
pub mod query;
pub mod system;
pub mod users;

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use chrono::Utc;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Method, Response, StatusCode};
use serde_json::{Map, Value, json};
use tracing::{error, info, warn};

use crate::auth::ratelimit::{RateLimiter, Verdict};
use crate::auth::store::{self, User};
use crate::auth::{Auth, OwnCodeRefusal};
use crate::config::TwoFactor;
use crate::connect::Connect;
use crate::db::{Db, DbError};
use crate::gateway::Body;
use crate::jwt::{self, Claims, Signer};
use crate::library::playing::NowPlaying;
use crate::scan::{ScanController, ScanError, ScanKind, ScanRequest, ScanTarget};
use crate::secrets::Keys;
use events::{AdminEvent, Hub};
use query::{Order, QueryError, page_json, param_str, parse_order, parse_page, parse_params, parse_search, parse_sort};
use users::{CreateUserInput, DEFAULT_USER_SORT, USER_SORTS, UpdateUserInput, UserError};

/// Maximum JSON request body size accepted under `/sonus/v1` (64 KiB).
pub const MAX_BODY_BYTES: usize = 64 << 10;

/// Maximum time allowed for a request body to arrive.
const BODY_WITHIN: Duration = Duration::from_secs(10);

/// Default per-IP rate limits for `/sonus/v1` read and write routes (per minute).
pub const DEFAULT_READ_LIMIT: i64 = 240;
pub const DEFAULT_WRITE_LIMIT: i64 = 60;
pub const DEFAULT_RATE_WINDOW: Duration = Duration::from_secs(60);

const ALLOW_METHODS: &str = "GET, POST, PUT, PATCH, DELETE, OPTIONS";
const ALLOW_HEADERS: &str = "X-ND-Authorization, Content-Type, X-Sonus-OTP";
const EXPOSE_HEADERS: &str = "X-ND-Authorization";

pub struct Setup {
    /// The `/auth` routes' service: the acting admin's two-step verification codes are checked by it, so wrong
    /// codes sent here and there count together.
    pub auth: Arc<Auth>,
    pub db: Arc<Db>,
    pub keys: Keys,
    pub two_factor: TwoFactor,
    pub signer: Signer,
    pub session_timeout: Duration,
    /// `AuthRequestLimit` and `AuthWindowLength`, applied to `PUT /sonus/v1/me/password`.
    pub auth_limit: i64,
    pub auth_window: Duration,
    /// Per-IP rate limits for `/sonus/v1` reads and writes (0 disables).
    pub read_limit: i64,
    pub write_limit: i64,
    pub rate_window: Duration,
    pub frame_options: String,
    pub enable_user_editing: bool,
    /// When present, deleted users' active Connect v2 connections are closed immediately.
    pub connect: Option<Connect>,
    /// Scan control (`scan.rs`): Navidrome's scanner in phase 6. None: the scan routes answer 503.
    pub scan: Option<Arc<dyn ScanController>>,
    /// What is playing now (the library's memory). None: nothing plays.
    pub now_playing: Option<Arc<NowPlaying>>,
    /// Navidrome's `DataFolder`: uploaded images live under it (`artwork/…`).
    pub data_folder: PathBuf,
    /// What the overview and the settings page say beyond the database.
    pub facts: system::Facts,
    /// Navidrome's tag mappings as its config has them (`Tags.*`): which tags are an album's, for the stats refresh
    /// after missing files are deleted. None: Navidrome's defaults.
    pub tag_mappings: Option<Arc<crate::scanner::mappings::TagMappings>>,
}

pub struct Admin {
    auth: Arc<Auth>,
    db: Arc<Db>,
    keys: Keys,
    policy: TwoFactor,
    signer: Signer,
    session_timeout: Duration,
    read_limiter: Option<RateLimiter>,
    write_limiter: Option<RateLimiter>,
    password_limiter: Option<RateLimiter>,
    frame_options: HeaderValue,
    enable_user_editing: bool,
    connect: Option<Connect>,
    scan: Option<Arc<dyn ScanController>>,
    now_playing: Option<Arc<NowPlaying>>,
    data_folder: PathBuf,
    facts: system::Facts,
    hub: Arc<Hub>,
    refreshes: Arc<Refreshes>,
    tag_mappings: Arc<crate::scanner::mappings::TagMappings>,
}

/// Navidrome's stats refresh after missing files are deleted (`maintenance::refresh_stats`), in the background and one
/// at a time: the albums of deletes made while one runs wait for the next, which runs once it ends. (Go starts one per
/// delete; a page deleting files one by one would otherwise stack full artist refreshes.)
#[derive(Default)]
struct Refreshes {
    state: std::sync::Mutex<RefreshState>,
}

#[derive(Default)]
struct RefreshState {
    running: bool,
    /// A refresh is owed (its albums may be none: the artists are always refreshed).
    owed: bool,
    albums: Vec<String>,
}

/// A request under `/sonus/v1`.
pub struct Request<'a> {
    pub method: &'a Method,
    /// The path after `/sonus/v1`: empty, or starting with `/`.
    pub path: &'a str,
    pub query: Option<&'a str>,
    pub headers: &'a HeaderMap,
    /// The address decided by `trust.rs`.
    pub client: IpAddr,
}

#[derive(Debug, PartialEq, Eq)]
enum Access {
    Public,
    SignedIn,
    Admin,
}

#[derive(Debug, PartialEq, Eq)]
enum RateKind {
    Read,
    Write,
    Password,
}

#[derive(Debug, PartialEq, Eq)]
enum Route {
    Bootstrap,
    MeGet,
    MePatch,
    MePassword,
    UsersList,
    UsersCreate,
    UserGet(String),
    UserPatch(String),
    UserPassword(String),
    UserDelete(String),
    LibraryGet,
    LibraryPatch,
    ScanGet,
    ScanStart,
    MissingList,
    MissingDelete(String),
    MissingDeleteMany,
    PlayersList,
    PlayerPatch(String),
    PlayerDelete(String),
    PlaylistsList,
    PlaylistPatch(String),
    PlaylistDelete(String),
    PlaylistExport(String),
    NowPlaying,
    System,
    Config,
    Events,
}

impl Route {
    fn access(&self) -> Access {
        match self {
            Route::Bootstrap => Access::Public,
            Route::MeGet | Route::MePatch | Route::MePassword => Access::SignedIn,
            // anyone's own players; an admin's every player
            Route::PlayersList | Route::PlayerPatch(_) | Route::PlayerDelete(_) => Access::SignedIn,
            _ => Access::Admin,
        }
    }

    fn rate_kind(&self) -> RateKind {
        match self {
            Route::Bootstrap
            | Route::MeGet
            | Route::UsersList
            | Route::UserGet(_)
            | Route::LibraryGet
            | Route::ScanGet
            | Route::MissingList
            | Route::PlayersList
            | Route::PlaylistsList
            | Route::PlaylistExport(_)
            | Route::NowPlaying
            | Route::System
            | Route::Config
            | Route::Events => RateKind::Read,
            Route::MePassword => RateKind::Password,
            _ => RateKind::Write,
        }
    }

    /// Routes whose body is read: all but `DELETE` need one; a user's or a missing file's `DELETE` may carry `{ code }`;
    /// a scan's body is optional.
    fn reads_body(&self) -> bool {
        matches!(
            self,
            Route::MePatch
                | Route::MePassword
                | Route::UsersCreate
                | Route::UserPatch(_)
                | Route::UserPassword(_)
                | Route::UserDelete(_)
                | Route::MissingDelete(_)
                | Route::LibraryPatch
                | Route::ScanStart
                | Route::MissingDeleteMany
                | Route::PlayerPatch(_)
                | Route::PlaylistPatch(_)
        )
    }

    /// Routes answered with async work (scan control, the event stream; missing-file deletes, which ask scan control
    /// first) rather than on a blocking thread.
    fn is_async(&self) -> bool {
        matches!(self, Route::ScanGet | Route::ScanStart | Route::System | Route::Events | Route::MissingDelete(_) | Route::MissingDeleteMany)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Miss {
    NotFound,
    MethodNotAllowed(Vec<&'static str>),
}

/// Decodes a single percent-encoded path segment, rejecting empty segments, `/`, and NUL.
fn decode_segment(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            let b = crate::secrets::unhex(hex)?[0];
            if b == b'/' || b == 0 {
                return None;
            }
            out.push(b);
            i += 3;
        } else {
            if bytes[i] == 0 {
                return None;
            }
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok().filter(|s| !s.is_empty())
}

fn route(method: &Method, path: &str) -> Result<Route, Miss> {
    type Literal = (&'static str, &'static str, fn() -> Route);
    const LITERAL: [Literal; 18] = [
        ("GET", "/bootstrap", || Route::Bootstrap),
        ("GET", "/me", || Route::MeGet),
        ("PATCH", "/me", || Route::MePatch),
        ("PUT", "/me/password", || Route::MePassword),
        ("GET", "/users", || Route::UsersList),
        ("POST", "/users", || Route::UsersCreate),
        ("GET", "/library", || Route::LibraryGet),
        ("PATCH", "/library", || Route::LibraryPatch),
        ("GET", "/scan", || Route::ScanGet),
        ("POST", "/scan", || Route::ScanStart),
        ("GET", "/missing", || Route::MissingList),
        ("POST", "/missing/delete", || Route::MissingDeleteMany),
        ("GET", "/players", || Route::PlayersList),
        ("GET", "/playlists", || Route::PlaylistsList),
        ("GET", "/now-playing", || Route::NowPlaying),
        ("GET", "/system", || Route::System),
        ("GET", "/config", || Route::Config),
        ("GET", "/events", || Route::Events),
    ];
    if let Some((_, _, make)) = LITERAL.iter().find(|(m, p, _)| *m == method.as_str() && *p == path) {
        return Ok(make());
    }
    let mut allowed: Vec<&'static str> = LITERAL.iter().filter(|(_, p, _)| *p == path).map(|(m, _, _)| *m).collect();

    let segments: Vec<&str> = path.strip_prefix('/').map(|rest| rest.split('/').collect()).unwrap_or_default();
    let param_routes: Vec<(&'static str, Route)> = match segments.as_slice() {
        ["users", raw_id] => match decode_segment(raw_id) {
            Some(id) => vec![("GET", Route::UserGet(id.clone())), ("PATCH", Route::UserPatch(id.clone())), ("DELETE", Route::UserDelete(id))],
            None => Vec::new(),
        },
        ["users", raw_id, "password"] => match decode_segment(raw_id) {
            Some(id) => vec![("PUT", Route::UserPassword(id))],
            None => Vec::new(),
        },
        // `/missing/delete` is the literal above (POST); another method there is a 405, not a file's id
        ["missing", "delete"] => Vec::new(),
        ["missing", raw_id] => match decode_segment(raw_id) {
            Some(id) => vec![("DELETE", Route::MissingDelete(id))],
            None => Vec::new(),
        },
        ["players", raw_id] => match decode_segment(raw_id) {
            Some(id) => vec![("PATCH", Route::PlayerPatch(id.clone())), ("DELETE", Route::PlayerDelete(id))],
            None => Vec::new(),
        },
        ["playlists", raw_id] => match decode_segment(raw_id) {
            Some(id) => vec![("PATCH", Route::PlaylistPatch(id.clone())), ("DELETE", Route::PlaylistDelete(id))],
            None => Vec::new(),
        },
        ["playlists", raw_id, "export"] => match decode_segment(raw_id) {
            Some(id) => vec![("GET", Route::PlaylistExport(id))],
            None => Vec::new(),
        },
        _ => Vec::new(),
    };
    for (m, found) in param_routes {
        if m == method.as_str() {
            return Ok(found);
        }
        allowed.push(m);
    }
    if allowed.is_empty() { Err(Miss::NotFound) } else { Err(Miss::MethodNotAllowed(allowed)) }
}

/// Whether a request body is JSON: `Content-Type: application/json`, with no parameter or `charset=utf-8` only. A
/// cross-site form can only send `text/plain`, `application/x-www-form-urlencoded` or `multipart/form-data`.
fn json_content_type(headers: &HeaderMap) -> bool {
    let Some(value) = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()) else { return false };
    let mut parts = value.split(';').map(str::trim);
    if !parts.next().is_some_and(|media| media.eq_ignore_ascii_case("application/json")) {
        return false;
    }
    parts.all(|param| param.is_empty() || param.replace(' ', "").eq_ignore_ascii_case("charset=utf-8"))
}

/// The acting admin's two-step verification code: `X-Sonus-OTP`, or the body's `code`.
fn sent_code<'a>(headers_code: &'a str, body: Option<&'a Map<String, Value>>) -> Result<&'a str, Reply> {
    if !headers_code.trim().is_empty() {
        return Ok(headers_code);
    }
    match body.and_then(|map| map.get("code")) {
        None | Some(Value::Null) => Ok(""),
        Some(Value::String(code)) => Ok(code),
        Some(_) => Err(field_err(StatusCode::BAD_REQUEST, "validation_failed", "code", "code must be a string")),
    }
}

/// Extracts `Bearer <token>` strictly from `X-ND-Authorization` (never Cookie or query).
fn bearer(headers: &HeaderMap) -> String {
    let value = headers.get("x-nd-authorization").map(|v| v.as_bytes()).unwrap_or_default();
    if value.len() > 7 && value[..6].eq_ignore_ascii_case(b"BEARER") && value[6] == b' ' {
        String::from_utf8_lossy(&value[7..]).trim().to_string()
    } else {
        String::new()
    }
}

enum BodyRead {
    Bytes(Bytes),
    TooLarge,
    Timeout,
    ReadError,
}

async fn read_body(headers: &HeaderMap, body: Incoming) -> BodyRead {
    let declared = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > MAX_BODY_BYTES as u64) {
        return BodyRead::TooLarge;
    }
    match tokio::time::timeout(BODY_WITHIN, Limited::new(body, MAX_BODY_BYTES).collect()).await {
        Err(_) => BodyRead::Timeout,
        Ok(Ok(collected)) => BodyRead::Bytes(collected.to_bytes()),
        Ok(Err(e)) => {
            if e.is::<http_body_util::LengthLimitError>() {
                BodyRead::TooLarge
            } else {
                BodyRead::ReadError
            }
        }
    }
}

struct Reply {
    status: StatusCode,
    body: Option<Value>,
    /// A body that is not JSON (a playlist's M3U8), boxed: most replies have none.
    raw: Option<Box<Raw>>,
    renewed_token: Option<String>,
    allow: Option<Vec<&'static str>>,
}

struct Raw {
    bytes: Bytes,
    content_type: &'static str,
    /// `Content-Disposition`.
    disposition: Option<String>,
}

fn ok(body: Value) -> Reply {
    Reply { status: StatusCode::OK, body: Some(body), raw: None, renewed_token: None, allow: None }
}

fn created(body: Value) -> Reply {
    Reply { status: StatusCode::CREATED, body: Some(body), raw: None, renewed_token: None, allow: None }
}

fn accepted(body: Value) -> Reply {
    Reply { status: StatusCode::ACCEPTED, body: Some(body), raw: None, renewed_token: None, allow: None }
}

fn no_content() -> Reply {
    Reply { status: StatusCode::NO_CONTENT, body: None, raw: None, renewed_token: None, allow: None }
}

fn err(status: StatusCode, code: &'static str, message: impl Into<String>) -> Reply {
    Reply { status, body: Some(json!({ "error": message.into(), "code": code })), raw: None, renewed_token: None, allow: None }
}

fn field_err(status: StatusCode, code: &'static str, field: &'static str, message: impl Into<String>) -> Reply {
    Reply { status, body: Some(json!({ "error": message.into(), "code": code, "field": field })), raw: None, renewed_token: None, allow: None }
}

/// A refused code: 403 with `twoFactor` (where `/auth` answers 401: the web client takes a 401 from `/sonus/v1` for a
/// lost session), 429 when too many wrong ones were sent, 403 `two_factor_setup_required` for an admin without
/// two-step verification where the policy is `required`.
fn code_err(refusal: OwnCodeRefusal) -> Reply {
    let two_factor = |code: &'static str, message: &str| Reply {
        status: StatusCode::FORBIDDEN,
        body: Some(json!({ "error": message, "code": code, "twoFactor": "code" })),
        raw: None,
        renewed_token: None,
        allow: None,
    };
    match refusal {
        OwnCodeRefusal::Required => two_factor("code_required", "Verification code required"),
        OwnCodeRefusal::Invalid => two_factor("invalid_code", "Invalid verification code"),
        OwnCodeRefusal::TooMany => err(StatusCode::TOO_MANY_REQUESTS, "too_many_codes", "Too many wrong verification codes; try again later"),
        OwnCodeRefusal::Failed => err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Internal server error"),
        OwnCodeRefusal::SetUpFirst => err(StatusCode::FORBIDDEN, "two_factor_setup_required", "Two-step verification must be set up"),
    }
}

fn query_err(e: QueryError) -> Reply {
    field_err(StatusCode::BAD_REQUEST, "invalid_request", e.field, e.message)
}

fn user_err(e: UserError) -> Reply {
    match e {
        UserError::Validation(field, msg) => field_err(StatusCode::BAD_REQUEST, "validation_failed", field, msg),
        UserError::UsernameTaken => field_err(StatusCode::CONFLICT, "username_taken", "userName", "Username is already taken"),
        UserError::NotFound => err(StatusCode::NOT_FOUND, "not_found", "User not found"),
        UserError::EditingDisabled => err(StatusCode::FORBIDDEN, "user_editing_disabled", "Profile editing is disabled on this server"),
        UserError::InvalidPassword => field_err(StatusCode::FORBIDDEN, "invalid_password", "currentPassword", "Current password is incorrect"),
        UserError::CannotDeleteSelf => err(StatusCode::FORBIDDEN, "cannot_delete_self", "You cannot delete your own account"),
        UserError::CannotDemoteSelf => err(StatusCode::FORBIDDEN, "cannot_demote_self", "You cannot remove your own admin privileges"),
        UserError::LastAdmin => err(StatusCode::FORBIDDEN, "last_admin", "Cannot remove or demote the last admin user"),
        UserError::NotAdmin => err(StatusCode::FORBIDDEN, "forbidden", "Admin privileges required"),
        UserError::CodeRequired => code_err(OwnCodeRefusal::Required),
        UserError::UnreadableSecret => err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Stored credentials cannot be opened"),
        UserError::Random => err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Could not generate random data"),
        UserError::Db(e) => {
            error!(error = %e, "/sonus/v1 database error");
            err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Internal server error")
        }
    }
}

/// Why a step 2 route refused or failed.
#[derive(Debug)]
pub enum Fault {
    Validation(&'static str, String),
    NotFound(&'static str),
    Forbidden(&'static str, String),
    Conflict(&'static str, String),
    Db(DbError),
}

impl From<DbError> for Fault {
    fn from(e: DbError) -> Self {
        Fault::Db(e)
    }
}

fn fault_err(f: Fault) -> Reply {
    match f {
        Fault::Validation(field, message) => field_err(StatusCode::BAD_REQUEST, "validation_failed", field, message),
        Fault::NotFound(message) => err(StatusCode::NOT_FOUND, "not_found", message),
        Fault::Forbidden(code, message) => err(StatusCode::FORBIDDEN, code, message),
        Fault::Conflict(code, message) => err(StatusCode::CONFLICT, code, message),
        Fault::Db(e) => {
            error!(error = %e, "/sonus/v1 database error");
            err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Internal server error")
        }
    }
}

fn scan_err(e: ScanError) -> Reply {
    match e {
        ScanError::AlreadyRunning => err(StatusCode::CONFLICT, "scan_in_progress", "A scan is already running"),
        ScanError::Unavailable(why) => {
            warn!(why, "/sonus/v1 scan control unavailable");
            err(StatusCode::SERVICE_UNAVAILABLE, "upstream_unavailable", "The scanner is not available now; try again shortly")
        }
        // (the page has no words of its own for this code, and shows the reason)
        ScanError::Refused(why) => err(StatusCode::CONFLICT, "scan_refused", why),
        ScanError::Internal(why) => {
            error!(why, "/sonus/v1 scan control failed");
            err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Internal server error")
        }
        // the code this server's own target checks answer with too
        ScanError::InvalidTarget(why) => field_err(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "targets",
            if why.starts_with("Invalid target parameter") { why } else { format!("Invalid target parameter: {why}") },
        ),
        ScanError::UnknownLibrary(id) => err(StatusCode::NOT_FOUND, "not_found", format!("Library with ID {id} not found")),
    }
}

/// Refuses a body field the route does not take (an id, a path, a transcoding: never written from here).
fn only_keys(map: &Map<String, Value>, allowed: &[&str]) -> Result<(), Reply> {
    match map.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => Err(err(StatusCode::BAD_REQUEST, "validation_failed", format!("Unknown or read-only field '{key}'"))),
        None => Ok(()),
    }
}

/// Most missing files one `POST /missing/delete` may name.
const MAX_MISSING_IDS: usize = 500;

/// Most targets one scan request may name.
const MAX_SCAN_TARGETS: usize = 100;

/// A scan request's `targets`: `[{ libraryId, folderPath }]`, as Subsonic's `target=<libraryId>:<folderPath>`; the
/// path relative to the library (no leading separator, no `..`, no control characters).
fn scan_targets(map: &Map<String, Value>) -> Result<Vec<ScanTarget>, Reply> {
    let bad = |message: String| field_err(StatusCode::BAD_REQUEST, "validation_failed", "targets", message);
    let list = match map.get("targets") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(list)) => list,
        Some(_) => return Err(bad("targets must be a list".into())),
    };
    if list.len() > MAX_SCAN_TARGETS {
        return Err(bad(format!("At most {MAX_SCAN_TARGETS} targets")));
    }
    let mut targets = Vec::with_capacity(list.len());
    for item in list {
        let Value::Object(target) = item else { return Err(bad("Each target is an object { libraryId, folderPath }".into())) };
        if target.keys().any(|k| k != "libraryId" && k != "folderPath") {
            return Err(bad("A target has libraryId and folderPath only".into()));
        }
        let library_id =
            target.get("libraryId").and_then(Value::as_i64).filter(|id| *id > 0).ok_or_else(|| bad("libraryId must be a whole number above 0".into()))?;
        let folder_path = match target.get("folderPath") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(path)) => path.clone(),
            Some(_) => return Err(bad("folderPath must be a string".into())),
        };
        let escapes = folder_path.split(['/', '\\']).any(|part| part == "..");
        // an absolute path (`/x`, `\x`, a Windows drive `C:`) or one that climbs out of the library
        if folder_path.starts_with(['/', '\\']) || folder_path.as_bytes().get(1) == Some(&b':') || escapes {
            return Err(bad("folderPath is a folder inside the library: no leading separator, no '..'".into()));
        }
        if folder_path.chars().any(char::is_control) || folder_path.chars().count() > 4096 {
            return Err(bad("folderPath must have no control characters and at most 4096 characters".into()));
        }
        targets.push(ScanTarget { library_id, folder_path });
    }
    Ok(targets)
}

/// The admin a route is for (the router lets only signed-in admins through to these).
fn admin_of(actor: &Option<User>) -> &User {
    actor.as_ref().expect("an authenticated caller")
}

/// What the checks every route goes through found: who calls, the token's audience, the rate limit's verdict.
struct Admitted {
    actor: Option<User>,
    audience: Vec<String>,
    rate: Option<Verdict>,
}

struct Sent {
    bearer: String,
    /// `X-Sonus-OTP`: the acting admin's two-step verification code, empty when none.
    otp: String,
    query: Option<String>,
    address: String,
    body: Bytes,
}

impl Sent {
    /// The body of a `DELETE`, which may carry `{ code }` or nothing.
    fn optional_json_object(&self) -> Result<Option<Map<String, Value>>, Reply> {
        if self.body.iter().all(u8::is_ascii_whitespace) { Ok(None) } else { self.json_object().map(Some) }
    }

    fn json_object(&self) -> Result<Map<String, Value>, Reply> {
        let value: Value =
            serde_json::from_slice(&self.body).map_err(|_| err(StatusCode::BAD_REQUEST, "invalid_request", "Request body must be valid JSON"))?;
        match value {
            Value::Object(map) => Ok(map),
            _ => Err(err(StatusCode::BAD_REQUEST, "invalid_request", "Request body must be a JSON object")),
        }
    }
}

fn req_str(map: &Map<String, Value>, key: &'static str) -> Result<String, Reply> {
    match map.get(key) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(field_err(StatusCode::BAD_REQUEST, "validation_failed", key, format!("{key} must be a string"))),
        None => Err(field_err(StatusCode::BAD_REQUEST, "validation_failed", key, format!("{key} is required"))),
    }
}

fn opt_str(map: &Map<String, Value>, key: &'static str) -> Result<Option<String>, Reply> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(field_err(StatusCode::BAD_REQUEST, "validation_failed", key, format!("{key} must be a string"))),
    }
}

fn opt_bool(map: &Map<String, Value>, key: &'static str) -> Result<Option<bool>, Reply> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(field_err(StatusCode::BAD_REQUEST, "validation_failed", key, format!("{key} must be a boolean"))),
    }
}

impl Admin {
    pub fn new(setup: Setup) -> Admin {
        Admin {
            auth: setup.auth,
            db: setup.db,
            keys: setup.keys,
            policy: setup.two_factor,
            signer: setup.signer,
            session_timeout: setup.session_timeout,
            read_limiter: RateLimiter::new(setup.read_limit, setup.rate_window),
            write_limiter: RateLimiter::new(setup.write_limit, setup.rate_window),
            password_limiter: RateLimiter::new(setup.auth_limit, setup.auth_window),
            frame_options: HeaderValue::from_str(&setup.frame_options).unwrap_or(HeaderValue::from_static("DENY")),
            enable_user_editing: setup.enable_user_editing,
            connect: setup.connect,
            scan: setup.scan,
            now_playing: setup.now_playing,
            data_folder: setup.data_folder,
            facts: setup.facts,
            hub: Arc::new(Hub::default()),
            refreshes: Arc::new(Refreshes::default()),
            tag_mappings: setup.tag_mappings.unwrap_or_else(|| Arc::new(maintenance::default_mappings())),
        }
    }

    pub async fn handle(self: &Arc<Self>, request: Request<'_>, body: Incoming) -> Response<Body> {
        // CORS preflight is answered locally so `/sonus/v1` never depends on Navidrome's CORS middleware.
        if request.method == Method::OPTIONS && request.headers.contains_key(header::ACCESS_CONTROL_REQUEST_METHOD) {
            return self.preflight(request.headers);
        }
        let found = match route(request.method, request.path) {
            Ok(found) => found,
            Err(Miss::NotFound) => return self.respond(err(StatusCode::NOT_FOUND, "not_found", "Endpoint not found"), None, request.headers),
            Err(Miss::MethodNotAllowed(allowed)) => {
                let mut reply = err(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed", "Method not allowed");
                reply.allow = Some(allowed);
                return self.respond(reply, None, request.headers);
            }
        };

        // Cheap refusals before a body is read: a signed-in route without a token whose signature and expiry check out
        // (`answer` then looks its user up), a body that is not JSON.
        if found.access() != Access::Public && self.signer.verify(&bearer(request.headers), Utc::now().timestamp()).is_err() {
            return self.respond(err(StatusCode::UNAUTHORIZED, "unauthenticated", "Authentication required"), None, request.headers);
        }
        let declares_body =
            request.headers.get(header::CONTENT_LENGTH).is_some_and(|v| v.as_bytes() != b"0") || request.headers.contains_key(header::TRANSFER_ENCODING);
        if found.reads_body() && declares_body && !json_content_type(request.headers) {
            return self.respond(
                err(StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type", "Request body must be application/json"),
                None,
                request.headers,
            );
        }
        let body_bytes = if found.reads_body() {
            match read_body(request.headers, body).await {
                BodyRead::Bytes(bytes) => bytes,
                BodyRead::TooLarge => {
                    return self.respond(
                        err(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large", format!("Request body must not exceed {MAX_BODY_BYTES} bytes")),
                        None,
                        request.headers,
                    );
                }
                BodyRead::Timeout => return self.respond(err(StatusCode::REQUEST_TIMEOUT, "request_timeout", "Request body timed out"), None, request.headers),
                BodyRead::ReadError => {
                    return self.respond(err(StatusCode::BAD_REQUEST, "invalid_request", "Could not read request body"), None, request.headers);
                }
            }
        } else {
            Bytes::new()
        };

        if !body_bytes.is_empty() && !json_content_type(request.headers) {
            return self.respond(
                err(StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type", "Request body must be application/json"),
                None,
                request.headers,
            );
        }

        let sent = Sent {
            bearer: bearer(request.headers),
            otp: request.headers.get("x-sonus-otp").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string(),
            query: request.query.map(str::to_string),
            address: crate::subsonic::limiter_address(request.client),
            body: body_bytes,
        };
        if found.is_async() {
            return self.answer_async(found, sent, request.headers).await;
        }
        let admin = self.clone();
        let (reply, rate) = match tokio::task::spawn_blocking(move || admin.answer(found, &sent)).await {
            Ok(answered) => answered,
            Err(_) => (err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Internal server error"), None),
        };
        self.respond(reply, rate, request.headers)
    }

    /// Steps 1 to 3 for every route: who calls, whether they may, the rate limit.
    // (a refusal is answered at once, not passed along: its size does not matter)
    #[allow(clippy::result_large_err)]
    fn admit(&self, found: &Route, sent: &Sent) -> Result<Admitted, (Reply, Option<Verdict>)> {
        // 1. Authentication (the session token alone, live SQLite lookup, setup tokens rejected)
        let (actor, audience) = match found.access() {
            Access::Public => (None, Vec::new()),
            Access::SignedIn | Access::Admin => match self.authenticate(sent) {
                Ok((user, claims)) => (Some(user), claims.audience),
                Err(reply) => return Err((reply, None)),
            },
        };

        // 2. Authorization (live `is_admin` from SQLite, never the JWT's stale `adm` claim)
        if found.access() == Access::Admin {
            let Some(user) = &actor else {
                return Err((err(StatusCode::UNAUTHORIZED, "unauthenticated", "Authentication required"), None));
            };
            if !user.is_admin {
                return Err((err(StatusCode::FORBIDDEN, "forbidden", "Admin privileges required"), None));
            }
        }

        // 3. Rate limiting (after auth so unauthenticated noise doesn't count against password budgets)
        let limiter = match found.rate_kind() {
            RateKind::Read => self.read_limiter.as_ref(),
            RateKind::Write => self.write_limiter.as_ref(),
            RateKind::Password => self.password_limiter.as_ref(),
        };
        let mut rate = None;
        if let Some(limiter) = limiter {
            let verdict = limiter.hit(&sent.address);
            if verdict.limited {
                return Err((err(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "Too many requests; try again later"), Some(verdict)));
            }
            rate = Some(verdict);
        }
        Ok(Admitted { actor, audience, rate })
    }

    fn answer(&self, found: Route, sent: &Sent) -> (Reply, Option<Verdict>) {
        let Admitted { actor, audience, rate } = match self.admit(&found, sent) {
            Ok(admitted) => admitted,
            Err(refused) => return refused,
        };

        // 4. Route dispatch
        let mut actor_for_renewal = actor.as_ref().map(|u| (u.id.clone(), u.user_name.clone(), u.is_admin, u.token_epoch));
        let mut reply = match found {
            Route::Bootstrap => match users::bootstrap(&self.db, self.policy, self.enable_user_editing, self.facts.legacy_retired) {
                Ok(info) => ok(info.to_json()),
                Err(e) => user_err(e),
            },
            Route::MeGet => {
                let user = actor.as_ref().expect("signed in");
                match users::get_me(&self.db, &user.id, self.enable_user_editing) {
                    Ok(me) => ok(me.to_json()),
                    Err(e) => user_err(e),
                }
            }
            Route::MePatch => {
                let user = actor.as_ref().expect("signed in");
                self.me_patch(user, sent)
            }
            Route::MePassword => {
                let user = actor.as_ref().expect("signed in");
                match self.me_password(user, sent) {
                    Ok(new_epoch) => {
                        // the user's admin streams were opened with a token this change revoked
                        self.hub.send(AdminEvent::SessionRevoked { user_id: user.id.clone(), reason: "password_changed" });
                        if let Some(a) = &mut actor_for_renewal {
                            a.3 = new_epoch;
                        }
                        let token = self.sign_session(&user.id, &user.user_name, user.is_admin, new_epoch, &audience);
                        ok(json!({ "token": token }))
                    }
                    Err(reply) => reply,
                }
            }
            Route::UsersList => self.users_list(sent),
            Route::UsersCreate => {
                let admin = actor.as_ref().expect("admin");
                self.users_create(admin, sent)
            }
            Route::UserGet(id) => match users::get_user(&self.db, &id) {
                Ok(detail) => ok(detail.to_json()),
                Err(e) => user_err(e),
            },
            Route::UserPatch(id) => {
                let admin = actor.as_ref().expect("admin");
                match self.user_patch(admin, &id, sent) {
                    Ok((detail, updated_actor)) => {
                        if let (Some(updated), Some(a)) = (updated_actor, &mut actor_for_renewal) {
                            a.1 = updated.user_name;
                            a.2 = updated.is_admin;
                            a.3 = updated.token_epoch;
                        }
                        ok(detail.to_json())
                    }
                    Err(reply) => reply,
                }
            }
            Route::UserPassword(id) => {
                let admin = actor.as_ref().expect("admin");
                match self.user_password(admin, &id, sent) {
                    Ok(()) => no_content(),
                    Err(reply) => reply,
                }
            }
            Route::UserDelete(id) => {
                let admin = actor.as_ref().expect("admin");
                self.user_delete(admin, &id, sent)
            }
            Route::LibraryGet => library::get_library(&self.db).map_or_else(fault_err, ok),
            Route::LibraryPatch => self.library_patch(admin_of(&actor), sent),
            Route::MissingList => self.missing_list(sent),
            Route::PlayersList => self.players_list(admin_of(&actor), sent),
            Route::PlayerPatch(id) => self.player_patch(admin_of(&actor), &id, sent),
            Route::PlayerDelete(id) => self.player_delete(admin_of(&actor), &id),
            Route::PlaylistsList => self.playlists_list(sent),
            Route::PlaylistPatch(id) => self.playlist_patch(admin_of(&actor), &id, sent),
            Route::PlaylistDelete(id) => self.playlist_delete(admin_of(&actor), &id),
            Route::PlaylistExport(id) => self.playlist_export(&id),
            Route::NowPlaying => self.now_playing_list(),
            Route::Config => ok(system::config(&self.facts)),
            // answered by `answer_async`
            Route::ScanGet | Route::ScanStart | Route::System | Route::Events | Route::MissingDelete(_) | Route::MissingDeleteMany => {
                err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Internal server error")
            }
        };

        // 5. Sliding session renewal, for the session token the request came with (step 1 took none other): its
        //    audience kept, the live name, admin flag and epoch.
        if let Some((uid, user_name, is_admin, epoch)) = actor_for_renewal {
            reply.renewed_token = Some(self.sign_session(&uid, &user_name, is_admin, epoch, &audience));
        }

        (reply, rate)
    }

    // ------------------------------------------------------------ auth & renewal

    /// The caller, by the session token alone (no proxy user, no auto-login: see the module's comment), and the
    /// token's claims (its audience is kept on renewal).
    fn authenticate(&self, sent: &Sent) -> Result<(User, Claims), Reply> {
        let unauthenticated = || err(StatusCode::UNAUTHORIZED, "unauthenticated", "Authentication required");
        if sent.bearer.is_empty() {
            return Err(unauthenticated());
        }
        let claims = self.signer.verify(&sent.bearer, Utc::now().timestamp()).map_err(|_| unauthenticated())?;
        if claims.subject.is_empty() {
            return Err(unauthenticated());
        }
        // by the token's user id where it has one (`jwt::check` then holds it to this user and epoch): a token made
        // before the user renamed themself, still on its way back from a slow request, keeps working
        let found = if claims.user_id.is_empty() {
            store::find_user(&self.db, &self.keys, &claims.subject)
        } else {
            store::find_user_by_id(&self.db, &self.keys, &claims.user_id)
        };
        let user = match found {
            Ok(Some(user)) => user,
            Ok(None) => return Err(unauthenticated()),
            Err(e) => {
                error!(error = %e, "/sonus/v1 could not look up user");
                return Err(err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Internal server error"));
            }
        };
        if let Err(reason) = jwt::check(&claims, &user.id, user.token_epoch, jwt::AUDIENCE_NATIVE) {
            warn!(user = %claims.subject, ?reason, "/sonus/v1 session token refused");
            let code = match reason {
                jwt::ClaimError::Revoked => "session_revoked",
                _ => "unauthenticated",
            };
            return Err(err(StatusCode::UNAUTHORIZED, code, "Session is no longer valid"));
        }
        Ok((user, claims))
    }

    /// A renewed session: Navidrome's `JWTRefresher` keeps the token's claims and moves its expiry; here the name,
    /// admin flag and epoch are the live ones, and the audience is the token's own.
    fn sign_session(&self, user_id: &str, user_name: &str, is_admin: bool, token_epoch: i64, audience: &[String]) -> String {
        let now = Utc::now().timestamp();
        self.signer.sign(&Claims {
            issuer: jwt::ISSUER.into(),
            subject: user_name.to_string(),
            audience: audience.to_vec(),
            issued_at: now,
            expires_at: now + self.session_timeout.as_secs() as i64,
            user_id: user_id.to_string(),
            is_admin,
            epoch: token_epoch,
            id: String::new(),
        })
    }

    // ------------------------------------------------------------ handlers

    fn me_patch(&self, user: &User, sent: &Sent) -> Reply {
        let map = match sent.json_object() {
            Ok(m) => m,
            Err(r) => return r,
        };
        let name = match opt_str(&map, "name") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let email = match opt_str(&map, "email") {
            Ok(v) => v,
            Err(r) => return r,
        };
        match users::update_me(&self.db, &user.id, user.is_admin, self.enable_user_editing, name, email) {
            Ok(me) => ok(me.to_json()),
            Err(e) => user_err(e),
        }
    }

    fn me_password(&self, user: &User, sent: &Sent) -> Result<i64, Reply> {
        let map = sent.json_object()?;
        let current = opt_str(&map, "currentPassword")?.unwrap_or_default();
        let new_pw = req_str(&map, "newPassword")?;
        users::change_own_password(&self.db, &self.keys, &user.id, user.is_admin, self.enable_user_editing, &current, &new_pw).map_err(user_err)
    }

    fn users_list(&self, sent: &Sent) -> Reply {
        let params = match parse_params(sent.query.as_deref()) {
            Ok(p) => p,
            Err(e) => return query_err(e),
        };
        let page = match parse_page(&params) {
            Ok(p) => p,
            Err(e) => return query_err(e),
        };
        let sort = match parse_sort(&params, USER_SORTS, DEFAULT_USER_SORT) {
            Ok(s) => s,
            Err(e) => return query_err(e),
        };
        let order = match parse_order(&params, Order::Asc) {
            Ok(o) => o,
            Err(e) => return query_err(e),
        };
        let q = match parse_search(&params) {
            Ok(q) => q,
            Err(e) => return query_err(e),
        };
        match users::list_users(&self.db, page, sort, order, q.as_deref()) {
            Ok((rows, total)) => ok(page_json(rows.iter().map(users::UserSummary::to_json).collect(), total, page)),
            Err(e) => user_err(e),
        }
    }

    /// The acting admin's own two-step verification code, for the operations decision 5 names. A code is good once,
    /// so each caller first runs the read-only checks of `users::check_*`: a request refused for another reason does
    /// not spend it.
    fn require_code(&self, actor: &User, sent: &Sent, body: Option<&Map<String, Value>>) -> Result<(), Reply> {
        let code = sent_code(&sent.otp, body)?;
        self.auth.check_own_code(actor, code).map_err(code_err)
    }

    fn users_create(&self, actor: &User, sent: &Sent) -> Reply {
        let map = match sent.json_object() {
            Ok(m) => m,
            Err(r) => return r,
        };
        let user_name = match req_str(&map, "userName") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let password = match req_str(&map, "password") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let name = match opt_str(&map, "name") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let email = match opt_str(&map, "email") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let is_admin = match opt_bool(&map, "isAdmin") {
            Ok(v) => v.unwrap_or(false),
            Err(r) => return r,
        };
        let issue_enrolment_code = match opt_bool(&map, "issueEnrolmentCode") {
            Ok(v) => v.unwrap_or(false),
            Err(r) => return r,
        };
        let input = CreateUserInput { user_name, name, email, password, is_admin, issue_enrolment_code };
        // making an admin, or an enrolment code, takes the acting admin's code (decision 5)
        if is_admin || issue_enrolment_code {
            if let Err(e) = users::check_create(&self.db, &input) {
                return user_err(e);
            }
            if let Err(reply) = self.require_code(actor, sent, Some(&map)) {
                return reply;
            }
        }
        match users::create_user(&self.db, &self.keys, input, &actor.id, self.policy) {
            Ok(made) => {
                info!(actor = %actor.user_name, created = %made.user.summary.user_name, admin = made.user.summary.is_admin, "admin created user");
                self.hub.send(AdminEvent::Resource { resource: "users", action: "created", id: Some(made.user.summary.id.clone()) });
                let mut body = Map::new();
                body.insert("user".into(), made.user.to_json());
                if let Some((code, expires_at)) = made.enrolment_code {
                    body.insert("enrolmentCode".into(), json!(code));
                    body.insert("enrolmentExpiresAt".into(), json!(expires_at));
                }
                created(Value::Object(body))
            }
            Err(e) => user_err(e),
        }
    }

    fn user_patch(&self, actor: &User, target_id: &str, sent: &Sent) -> Result<(users::UserDetail, Option<users::ActorUpdate>), Reply> {
        let map = sent.json_object()?;
        let input = UpdateUserInput {
            user_name: opt_str(&map, "userName")?,
            name: opt_str(&map, "name")?,
            email: opt_str(&map, "email")?,
            is_admin: opt_bool(&map, "isAdmin")?,
        };
        // making someone an admin, taking another admin's role away and renaming an admin take the acting admin's
        // code (users::update_takes_code); other edits do not
        let mut code_checked = false;
        if input.is_admin.is_some() || input.user_name.is_some() {
            let (target_is_admin, target_name) = users::check_update(&self.db, target_id, &actor.id, &input).map_err(user_err)?;
            if users::update_takes_code(&input, target_is_admin, &target_name) {
                self.require_code(actor, sent, Some(&map))?;
                code_checked = true;
            }
        }
        let demoting = input.is_admin == Some(false);
        let changed: Vec<&str> =
            [("userName", input.user_name.is_some()), ("name", input.name.is_some()), ("email", input.email.is_some()), ("isAdmin", input.is_admin.is_some())]
                .into_iter()
                .filter_map(|(field, sent)| sent.then_some(field))
                .collect();
        let res = match users::update_user(&self.db, target_id, &actor.id, input.clone(), code_checked) {
            // changed between the check and the write (promoted, demoted, renamed): the code after all
            Err(UserError::CodeRequired) => {
                self.require_code(actor, sent, Some(&map))?;
                users::update_user(&self.db, target_id, &actor.id, input, true)
            }
            other => other,
        }
        .map_err(user_err)?;
        info!(actor = %actor.user_name, target_id, fields = ?changed, "admin updated user");
        self.hub.send(AdminEvent::Resource { resource: "users", action: "updated", id: Some(target_id.to_string()) });
        if demoting {
            self.hub.send(AdminEvent::SessionRevoked { user_id: target_id.to_string(), reason: "demoted" });
        }
        Ok(res)
    }

    /// Someone else's password, with the acting admin's code (decision 5); an admin's own goes through
    /// `/me/password`, with the current one, as Go's `validatePasswordChange` asks.
    fn user_password(&self, actor: &User, target_id: &str, sent: &Sent) -> Result<(), Reply> {
        if target_id == actor.id {
            return Err(err(StatusCode::FORBIDDEN, "use_me_password", "Change your own password with PUT /sonus/v1/me/password"));
        }
        let map = sent.json_object()?;
        let new_pw = req_str(&map, "newPassword")?;
        users::check_reset(&self.db, target_id, &new_pw).map_err(user_err)?;
        self.require_code(actor, sent, Some(&map))?;
        users::reset_user_password(&self.db, &self.keys, target_id, &actor.id, &new_pw).map_err(user_err)?;
        info!(actor = %actor.user_name, target_id, "admin reset user password");
        self.hub.send(AdminEvent::Resource { resource: "users", action: "updated", id: Some(target_id.to_string()) });
        self.hub.send(AdminEvent::SessionRevoked { user_id: target_id.to_string(), reason: "password_changed" });
        Ok(())
    }

    /// Deletes a user, with the acting admin's code (decision 5), and closes their Connect connections.
    fn user_delete(&self, actor: &User, target_id: &str, sent: &Sent) -> Reply {
        let map = match sent.optional_json_object() {
            Ok(map) => map,
            Err(reply) => return reply,
        };
        if let Err(e) = users::check_delete(&self.db, target_id, &actor.id) {
            return user_err(e);
        }
        if let Err(reply) = self.require_code(actor, sent, map.as_ref()) {
            return reply;
        }
        match users::delete_user(&self.db, target_id, &actor.id) {
            Ok(()) => {
                if let Some(connect) = &self.connect {
                    connect.disconnect_user(target_id);
                }
                info!(actor = %actor.user_name, target_id, "admin deleted user");
                self.hub.send(AdminEvent::Resource { resource: "users", action: "deleted", id: Some(target_id.to_string()) });
                self.hub.send(AdminEvent::SessionRevoked { user_id: target_id.to_string(), reason: "deleted" });
                no_content()
            }
            Err(e) => user_err(e),
        }
    }

    // ------------------------------------------------------------ step 2: async routes

    /// The routes with async work: scan control (it asks Navidrome), the overview (it says how scanning goes) and the
    /// event stream. The checks are the same as every route's, on a blocking thread.
    async fn answer_async(self: &Arc<Self>, found: Route, sent: Sent, headers: &HeaderMap) -> Response<Body> {
        let admin = self.clone();
        let checked = tokio::task::spawn_blocking(move || {
            let admitted = admin.admit(&found, &sent);
            (found, sent, admitted)
        })
        .await;
        let (found, sent, admitted) = match checked {
            Ok(checked) => checked,
            Err(_) => return self.respond(err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Internal server error"), None, headers),
        };
        let admitted = match admitted {
            Ok(admitted) => admitted,
            Err((reply, rate)) => return self.respond(reply, rate, headers),
        };
        let mut reply = match found {
            Route::Events => return self.events(admitted, headers),
            Route::ScanGet => self.scan_get().await,
            Route::ScanStart => self.scan_start(admin_of(&admitted.actor), &sent).await,
            Route::System => self.system().await,
            Route::MissingDelete(id) => self.missing_delete_one(admin_of(&admitted.actor).clone(), id, sent).await,
            Route::MissingDeleteMany => self.missing_delete_many(admin_of(&admitted.actor).clone(), sent).await,
            _ => err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Internal server error"),
        };
        reply.renewed_token = admitted.actor.as_ref().map(|u| self.sign_session(&u.id, &u.user_name, u.is_admin, u.token_epoch, &admitted.audience));
        self.respond(reply, admitted.rate, headers)
    }

    async fn scan_get(&self) -> Reply {
        let Some(scan) = &self.scan else { return err(StatusCode::SERVICE_UNAVAILABLE, "upstream_unavailable", "Scan control is not available") };
        match scan.status().await {
            Ok(status) => ok(serde_json::to_value(status).unwrap_or(Value::Null)),
            Err(e) => scan_err(e),
        }
    }

    /// `POST /scan`: `{ full?, targets? }`, quick and everything by default; 202 with the status once started.
    async fn scan_start(&self, actor: &User, sent: &Sent) -> Reply {
        let Some(scan) = &self.scan else { return err(StatusCode::SERVICE_UNAVAILABLE, "upstream_unavailable", "Scan control is not available") };
        let map = match sent.optional_json_object() {
            Ok(map) => map.unwrap_or_default(),
            Err(reply) => return reply,
        };
        if let Err(reply) = only_keys(&map, &["full", "targets"]) {
            return reply;
        }
        let full = match opt_bool(&map, "full") {
            Ok(full) => full.unwrap_or(false),
            Err(reply) => return reply,
        };
        let targets = match scan_targets(&map) {
            Ok(targets) => targets,
            Err(reply) => return reply,
        };
        // the caller must see each target's library before `start` (the contract): an admin sees every library there is
        let mut ids: Vec<i64> = targets.iter().map(|t| t.library_id).collect();
        ids.dedup();
        // and how many libraries there are, for the special case below
        let mut libraries = 0;
        if !ids.is_empty() {
            let db = self.db.clone();
            let known = tokio::task::spawn_blocking(move || {
                db.read_blocking(|conn| {
                    let mut statement = conn.prepare("SELECT EXISTS(SELECT 1 FROM library WHERE id = ?1)")?;
                    let known = ids
                        .iter()
                        .map(|id| statement.query_row([id], |r| r.get::<_, bool>(0)).map(|there| (*id, there)))
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    let all: i64 = conn.query_row("SELECT count(*) FROM library", [], |r| r.get(0))?;
                    Ok((known, all))
                })
            })
            .await;
            match known {
                Ok(Ok((known, all))) => {
                    if let Some((id, _)) = known.into_iter().find(|(_, there)| !there) {
                        return scan_err(ScanError::UnknownLibrary(id));
                    }
                    libraries = all;
                }
                _ => return err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Internal server error"),
            }
        }
        // the only library's root alone is the whole library, as when this went through Navidrome's startScan
        let targets = crate::scan::whole_library_when_root(targets, libraries);
        let count = targets.len();
        let request = ScanRequest { kind: if full { ScanKind::Full } else { ScanKind::Quick }, targets, requested_by: Some(actor.user_name.clone()) };
        match scan.start(request).await {
            Ok(status) => {
                info!(actor = %actor.user_name, full, targets = count, "admin started a scan");
                accepted(serde_json::to_value(status).unwrap_or(Value::Null))
            }
            Err(e) => scan_err(e),
        }
    }

    /// `GET /system`: the overview.
    async fn system(&self) -> Reply {
        let scan = match &self.scan {
            Some(scan) => scan.status().await.ok().and_then(|s| serde_json::to_value(s).ok()).unwrap_or(Value::Null),
            None => Value::Null,
        };
        let db = self.db.clone();
        let counted = tokio::task::spawn_blocking(move || Ok::<_, Fault>((system::stats(&db)?, system::transcodings(&db)?))).await;
        let (stats, transcodings) = match counted {
            Ok(Ok(counted)) => counted,
            Ok(Err(fault)) => return fault_err(fault),
            Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Internal server error"),
        };
        ok(json!({
            "version": crate::version(),
            "uptimeSeconds": self.facts.started.elapsed().as_secs(),
            // the Rust gateway in front of the frozen Navidrome (phase 6), or this server alone (phase 8)
            "mode": if self.facts.alone() { "standalone" } else { "gateway" },
            "legacyRetired": self.facts.legacy_retired,
            "webServing": self.facts.web_serving,
            "stats": stats,
            "scan": scan,
            "transcodings": transcodings,
            "mirror": { "enabled": self.facts.mirror_enabled },
            "renditions": { "enabled": self.facts.renditions_enabled },
            "twoFactorMode": system::two_factor_str(self.facts.two_factor),
        }))
    }

    /// `GET /events`: the admin event stream, when the user and the server have room for one more.
    fn events(&self, admitted: Admitted, headers: &HeaderMap) -> Response<Body> {
        let actor = admin_of(&admitted.actor);
        let Some(slot) = self.hub.open(&actor.id) else {
            return self.respond(err(StatusCode::TOO_MANY_REQUESTS, "too_many_streams", "Too many open event streams"), admitted.rate, headers);
        };
        let sources = events::Sources {
            hub: self.hub.clone(),
            db: self.db.clone(),
            scan: self.scan.clone(),
            now_playing: self.now_playing.clone(),
            version: crate::version(),
            legacy_retired: self.facts.legacy_retired,
        };
        // the stream lives as long as the session its answer renews (`SessionTimeout` from now), no longer
        let watcher = events::Watcher {
            user_id: actor.id.clone(),
            token_epoch: actor.token_epoch,
            expires_at: Utc::now().timestamp() + self.session_timeout.as_secs() as i64,
        };
        let body = events::stream(sources, watcher, slot);
        let mut response = Response::new(body.boxed());
        let h = response.headers_mut();
        self.common_headers(h, headers);
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream; charset=utf-8"));
        // no-store (every `/sonus/v1` answer) and no-transform (no proxy compresses or buffers the stream)
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store, no-transform"));
        h.insert("x-accel-buffering", HeaderValue::from_static("no"));
        let renewed = self.sign_session(&actor.id, &actor.user_name, actor.is_admin, actor.token_epoch, &admitted.audience);
        if let Ok(value) = HeaderValue::from_str(&renewed) {
            h.insert("x-nd-authorization", value);
        }
        info!(user = %actor.user_name, "admin event stream opened");
        response
    }

    // ------------------------------------------------------------ step 2: library, missing files

    fn library_patch(&self, actor: &User, sent: &Sent) -> Reply {
        let map = match sent.json_object() {
            Ok(map) => map,
            Err(reply) => return reply,
        };
        if let Err(reply) = only_keys(&map, &["name"]) {
            return reply;
        }
        let name = match req_str(&map, "name") {
            Ok(name) => name,
            Err(reply) => return reply,
        };
        match library::rename_library(&self.db, &actor.id, &name) {
            Ok(library) => {
                info!(actor = %actor.user_name, fields = ?["name"], "admin renamed the library");
                self.hub.send(AdminEvent::Resource { resource: "library", action: "updated", id: library["id"].as_i64().map(|id| id.to_string()) });
                self.hub.send(AdminEvent::LibraryUpdated);
                ok(library)
            }
            Err(fault) => fault_err(fault),
        }
    }

    fn missing_list(&self, sent: &Sent) -> Reply {
        let listed = (|| {
            let params = parse_params(sent.query.as_deref())?;
            Ok::<_, QueryError>((
                parse_page(&params)?,
                parse_sort(&params, library::MISSING_SORTS, library::DEFAULT_MISSING_SORT)?,
                parse_order(&params, Order::Asc)?,
                parse_search(&params)?,
            ))
        })();
        let (page, sort, order, q) = match listed {
            Ok(listed) => listed,
            Err(e) => return query_err(e),
        };
        match library::list_missing(&self.db, page, sort, order, q.as_deref()) {
            Ok((items, total)) => ok(page_json(items, total, page)),
            Err(fault) => fault_err(fault),
        }
    }

    /// Deletes missing files (`ids`, or every one when None), then Go's GC; the stats are refreshed in the
    /// background, as Go does (`core/maintenance.go` `deleteMissing`). Ok: how many were deleted.
    fn delete_missing(&self, actor: &User, ids: Option<Vec<String>>) -> Result<u64, Reply> {
        let deleted = match maintenance::delete_missing(&self.db, ids.as_deref(), &self.data_folder, Some(&actor.id)) {
            Ok(deleted) => deleted,
            Err(maintenance::DeleteError::NotAdmin) => return Err(err(StatusCode::FORBIDDEN, "forbidden", "Admin privileges required")),
            Err(maintenance::DeleteError::ScanInProgress) => {
                return Err(err(StatusCode::CONFLICT, "scan_in_progress", "A scan began after the check: delete missing files once it has ended"));
            }
            Err(maintenance::DeleteError::Db(e)) => return Err(fault_err(Fault::Db(e))),
        };
        // as Go (`core/maintenance.go` deleteMissing): the stats are refreshed after every delete that went through,
        // whatever it deleted
        self.refresh_in_background(deleted.album_ids);
        if deleted.deleted > 0 {
            info!(actor = %actor.user_name, deleted = deleted.deleted, all = ids.is_none(), "admin deleted missing files");
            let id = ids.filter(|ids| ids.len() == 1).and_then(|mut ids| ids.pop());
            self.hub.send(AdminEvent::Resource { resource: "missing", action: "deleted", id });
            self.hub.send(AdminEvent::LibraryUpdated);
        }
        Ok(deleted.deleted)
    }

    /// Ends every admin event stream (the server is stopping).
    pub fn close_streams(&self) {
        self.hub.close();
    }

    /// Asks for Navidrome's stats refresh, run by the one background refresh there is (`Refreshes`).
    fn refresh_in_background(&self, albums: Vec<String>) {
        {
            let mut state = self.refreshes.state.lock().expect("the refresh lock");
            state.albums.extend(albums);
            state.owed = true;
            if state.running {
                return;
            }
            state.running = true;
        }
        let (db, refreshes, mappings) = (self.db.clone(), self.refreshes.clone(), self.tag_mappings.clone());
        let work = move || {
            loop {
                let albums = {
                    let mut state = refreshes.state.lock().expect("the refresh lock");
                    if !state.owed {
                        state.running = false;
                        return;
                    }
                    state.owed = false;
                    let mut albums = std::mem::take(&mut state.albums);
                    albums.sort();
                    albums.dedup();
                    albums
                };
                // a refresh that panicked must not leave the next ones waiting for good
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| maintenance::refresh_stats(&db, &albums, &mappings))).is_err() {
                    error!("the stats refresh after deleting missing files failed");
                }
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(work)),
            Err(_) => drop(std::thread::spawn(work)),
        }
    }

    /// Missing files are not deleted while a scan runs (the owner's decision, 2026-12-01): the scan marks files missing
    /// in one phase and brings moved ones back under their old ids in the next, so a delete in between loses their
    /// history. Asked of scan control (503 when it cannot say, or there is none), and of the library rows: a scan Go
    /// began and did not end (interrupted by a restart or a failure; Go resumes it at its next start) shows there only
    /// (Go's `ScanInProgress`). The delete's transaction looks at the rows once more (`maintenance::delete_missing`).
    async fn no_scan_running(&self) -> Result<(), Reply> {
        let scanning =
            || err(StatusCode::CONFLICT, "scan_in_progress", "A scan is running, or was interrupted and not finished: delete missing files once it has ended");
        let Some(scan) = &self.scan else {
            return Err(err(StatusCode::SERVICE_UNAVAILABLE, "upstream_unavailable", "Scan control is not available: missing files are not deleted"));
        };
        match scan.status().await {
            Ok(status) if status.scanning => return Err(scanning()),
            Ok(_) => {}
            Err(e) => return Err(scan_err(e)),
        }
        let db = self.db.clone();
        match tokio::task::spawn_blocking(move || db.read_blocking(maintenance::scan_in_progress)).await {
            Ok(Ok(false)) => Ok(()),
            Ok(Ok(true)) => Err(scanning()),
            Ok(Err(e)) => Err(fault_err(Fault::Db(e))),
            Err(_) => Err(err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Internal server error")),
        }
    }

    /// `DELETE /missing/{id}`: 404 when it is not a missing file; the acting admin's own code (`X-Sonus-OTP`, or a
    /// body `{ code }`), as every missing-file delete takes (the owner's decision, 2026-12-01, as decision 5), checked
    /// last: after the body, the scan and the target.
    async fn missing_delete_one(self: &Arc<Self>, actor: User, id: String, sent: Sent) -> Reply {
        let map = match sent.optional_json_object() {
            Ok(map) => map,
            Err(reply) => return reply,
        };
        if let Some(map) = &map {
            if let Err(reply) = only_keys(map, &["code"]) {
                return reply;
            }
        }
        if let Err(reply) = self.no_scan_running().await {
            return reply;
        }
        let admin = self.clone();
        blocking(move || {
            // the target, looked at right before the code (not before the scan check's round trip to Navidrome)
            let is_missing = admin
                .db
                .read_blocking(|conn| conn.query_row("SELECT EXISTS(SELECT 1 FROM media_file WHERE id = ?1 AND missing = 1)", [&id], |r| r.get::<_, bool>(0)));
            match is_missing {
                Ok(true) => {}
                Ok(false) => return err(StatusCode::NOT_FOUND, "not_found", "Missing file not found"),
                Err(e) => return fault_err(Fault::Db(e)),
            }
            if let Err(reply) = admin.require_code(&actor, &sent, map.as_ref()) {
                return reply;
            }
            match admin.delete_missing(&actor, Some(vec![id.clone()])) {
                Ok(0) => {
                    // found again since the check (a scan brought it back): nothing deleted, the clean-up run
                    info!(actor = %actor.user_name, id, "a file no longer missing: nothing deleted, the clean-up run");
                    err(StatusCode::NOT_FOUND, "not_found", "Missing file not found")
                }
                Ok(_) => no_content(),
                Err(reply) => reply,
            }
        })
        .await
    }

    /// `POST /missing/delete`: `{ all: true }` or `{ ids: [...] }` (at most 500), answered with how many went. Every
    /// missing-file delete takes the acting admin's own code (`code`, or `X-Sonus-OTP`; the owner's decision, 2026-12-01,
    /// as decision 5), checked last: after the body and the scan. Ids that name no missing file are not refused: the
    /// code is taken and the clean-up runs, answered `{ deleted: 0 }` (as Navidrome's `DELETE /api/missing?id=`).
    async fn missing_delete_many(self: &Arc<Self>, actor: User, sent: Sent) -> Reply {
        let map = match sent.json_object() {
            Ok(map) => map,
            Err(reply) => return reply,
        };
        if let Err(reply) = only_keys(&map, &["all", "ids", "code"]) {
            return reply;
        }
        let all = match opt_bool(&map, "all") {
            Ok(all) => all.unwrap_or(false),
            Err(reply) => return reply,
        };
        let ids = match map.get("ids") {
            None | Some(Value::Null) => None,
            Some(Value::Array(list)) => {
                if list.len() > MAX_MISSING_IDS {
                    return field_err(StatusCode::BAD_REQUEST, "validation_failed", "ids", format!("At most {MAX_MISSING_IDS} ids at a time"));
                }
                let mut ids = Vec::with_capacity(list.len());
                for item in list {
                    match item {
                        Value::String(id) if !id.is_empty() && id.len() <= 255 => ids.push(id.clone()),
                        _ => return field_err(StatusCode::BAD_REQUEST, "validation_failed", "ids", "ids are non-empty strings"),
                    }
                }
                ids.sort();
                ids.dedup();
                Some(ids)
            }
            Some(_) => return field_err(StatusCode::BAD_REQUEST, "validation_failed", "ids", "ids must be a list"),
        };
        let which = match (all, ids) {
            (true, None) => None,
            (false, Some(ids)) if !ids.is_empty() => Some(ids),
            _ => return err(StatusCode::BAD_REQUEST, "validation_failed", "Send { \"all\": true } or { \"ids\": [...] }"),
        };
        if let Err(reply) = self.no_scan_running().await {
            return reply;
        }
        let admin = self.clone();
        blocking(move || {
            if let Err(reply) = admin.require_code(&actor, &sent, Some(&map)) {
                return reply;
            }
            let asked = which.as_ref().map(Vec::len);
            match admin.delete_missing(&actor, which) {
                Ok(deleted) => {
                    if deleted == 0 {
                        info!(actor = %actor.user_name, asked, "no missing file among those named: nothing deleted, the clean-up run");
                    }
                    ok(json!({ "deleted": deleted }))
                }
                Err(reply) => reply,
            }
        })
        .await
    }

    // ------------------------------------------------------------ step 2: players

    fn players_list(&self, actor: &User, sent: &Sent) -> Reply {
        let listed = (|| {
            let params = parse_params(sent.query.as_deref())?;
            let sorted = param_str(&params, "sort")?.is_some();
            let user_id = param_str(&params, "userId")?.filter(|id| !id.is_empty()).map(str::to_string);
            Ok::<_, QueryError>((
                parse_page(&params)?,
                parse_sort(&params, players::PLAYER_SORTS, players::DEFAULT_PLAYER_SORT)?,
                // without `sort`, the most recently seen first
                parse_order(&params, if sorted { Order::Asc } else { Order::Desc })?,
                parse_search(&params)?,
                user_id,
            ))
        })();
        let (page, sort, order, q, user_id) = match listed {
            Ok(listed) => listed,
            Err(e) => return query_err(e),
        };
        let viewer = players::Viewer { user_id: &actor.id, is_admin: actor.is_admin };
        match players::list_players(&self.db, &viewer, user_id.as_deref(), page, sort, order, q.as_deref()) {
            Ok((items, total)) => ok(page_json(items, total, page)),
            Err(fault) => fault_err(fault),
        }
    }

    /// `PATCH /players/{id}`: `{ reportRealPath?, clearTranscoding? }` (decision 4: a transcoding is cleared, never
    /// set).
    fn player_patch(&self, actor: &User, id: &str, sent: &Sent) -> Reply {
        let map = match sent.json_object() {
            Ok(map) => map,
            Err(reply) => return reply,
        };
        // no `name`: Navidrome (and this server's own registration, `library/player.rs`) writes a player's name anew from
        // its client and browser at its next request, so a new one would not stay (the owner's decision, 2026-12-01)
        if let Err(reply) = only_keys(&map, &["reportRealPath", "clearTranscoding"]) {
            return reply;
        }
        let change = (|| {
            Ok::<_, Reply>(players::PlayerChange {
                report_real_path: opt_bool(&map, "reportRealPath")?,
                clear_transcoding: opt_bool(&map, "clearTranscoding")?.unwrap_or(false),
            })
        })();
        let change = match change {
            Ok(change) => change,
            Err(reply) => return reply,
        };
        let fields = change.fields();
        let viewer = players::Viewer { user_id: &actor.id, is_admin: actor.is_admin };
        match players::update_player(&self.db, &viewer, id, change) {
            Ok(player) => {
                info!(actor = %actor.user_name, player_id = id, fields = ?fields, "player updated");
                self.hub.send(AdminEvent::Resource { resource: "players", action: "updated", id: Some(id.to_string()) });
                ok(player)
            }
            Err(fault) => fault_err(fault),
        }
    }

    fn player_delete(&self, actor: &User, id: &str) -> Reply {
        let viewer = players::Viewer { user_id: &actor.id, is_admin: actor.is_admin };
        match players::delete_player(&self.db, &viewer, id) {
            Ok(()) => {
                info!(actor = %actor.user_name, player_id = id, "player deleted");
                self.hub.send(AdminEvent::Resource { resource: "players", action: "deleted", id: Some(id.to_string()) });
                no_content()
            }
            Err(fault) => fault_err(fault),
        }
    }

    // ------------------------------------------------------------ step 2: playlists

    fn playlists_list(&self, sent: &Sent) -> Reply {
        let listed = (|| {
            let params = parse_params(sent.query.as_deref())?;
            let owner_id = param_str(&params, "ownerId")?.filter(|id| !id.is_empty()).map(str::to_string);
            let synced = match param_str(&params, "synced")? {
                None | Some("") => None,
                Some(text) if text.eq_ignore_ascii_case("true") => Some(true),
                Some(text) if text.eq_ignore_ascii_case("false") => Some(false),
                Some(_) => return Err(QueryError { field: "synced", message: "synced must be true or false".into() }),
            };
            Ok::<_, QueryError>((
                parse_page(&params)?,
                parse_sort(&params, playlists::PLAYLIST_SORTS, playlists::DEFAULT_PLAYLIST_SORT)?,
                parse_order(&params, Order::Asc)?,
                parse_search(&params)?,
                playlists::PlaylistFilter { owner_id, synced },
            ))
        })();
        let (page, sort, order, q, filter) = match listed {
            Ok(listed) => listed,
            Err(e) => return query_err(e),
        };
        match playlists::list_playlists(&self.db, &filter, page, sort, order, q.as_deref()) {
            Ok((items, total)) => ok(page_json(items, total, page)),
            Err(fault) => fault_err(fault),
        }
    }

    /// `PATCH /playlists/{id}`: `{ name?, comment?, public?, sync?, ownerId? }`.
    fn playlist_patch(&self, actor: &User, id: &str, sent: &Sent) -> Reply {
        let map = match sent.json_object() {
            Ok(map) => map,
            Err(reply) => return reply,
        };
        if let Err(reply) = only_keys(&map, &["name", "comment", "public", "sync", "ownerId"]) {
            return reply;
        }
        let change = (|| {
            Ok::<_, Reply>(playlists::PlaylistChange {
                name: opt_str(&map, "name")?,
                comment: opt_str(&map, "comment")?,
                public: opt_bool(&map, "public")?,
                sync: opt_bool(&map, "sync")?,
                owner_id: opt_str(&map, "ownerId")?,
            })
        })();
        let change = match change {
            Ok(change) => change,
            Err(reply) => return reply,
        };
        let fields = change.fields();
        match playlists::update_playlist(&self.db, &actor.id, id, change) {
            Ok(playlist) => {
                info!(actor = %actor.user_name, playlist_id = id, fields = ?fields, "admin updated playlist");
                self.hub.send(AdminEvent::Resource { resource: "playlists", action: "updated", id: Some(id.to_string()) });
                ok(playlist)
            }
            // (its words name Navidrome)
            Err(Fault::Conflict(code @ "unreadable_rules", _)) if self.facts.alone() => err(StatusCode::CONFLICT, code, "This playlist's rules cannot be read"),
            Err(fault) => fault_err(fault),
        }
    }

    fn playlist_delete(&self, actor: &User, id: &str) -> Reply {
        match playlists::delete_playlist(&self.db, &actor.id, id, &self.data_folder) {
            Ok(name) => {
                info!(actor = %actor.user_name, playlist_id = id, playlist = %name, "admin deleted playlist");
                self.hub.send(AdminEvent::Resource { resource: "playlists", action: "deleted", id: Some(id.to_string()) });
                no_content()
            }
            Err(fault) => fault_err(fault),
        }
    }

    fn playlist_export(&self, id: &str) -> Reply {
        match playlists::export_playlist(&self.db, id) {
            Ok(export) => Reply {
                status: StatusCode::OK,
                body: None,
                raw: Some(Box::new(Raw {
                    bytes: Bytes::from(export.text),
                    content_type: "audio/x-mpegurl; charset=utf-8",
                    disposition: Some(export.content_disposition),
                })),
                renewed_token: None,
                allow: None,
            },
            Err(fault) => fault_err(fault),
        }
    }

    // ------------------------------------------------------------ step 2: now playing

    fn now_playing_list(&self) -> Reply {
        let Some(playing) = &self.now_playing else { return ok(json!({ "items": [] })) };
        system::now_playing(&self.db, playing).map_or_else(fault_err, ok)
    }

    // ------------------------------------------------------------ HTTP responses

    fn preflight(&self, request: &HeaderMap) -> Response<Body> {
        let mut response = Response::new(full(Bytes::new()));
        *response.status_mut() = StatusCode::NO_CONTENT;
        let h = response.headers_mut();
        self.common_headers(h, request);
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
        h.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static(ALLOW_METHODS));
        h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static(ALLOW_HEADERS));
        h.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, HeaderValue::from_static(EXPOSE_HEADERS));
        h.insert(header::ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("300"));
        response
    }

    fn respond(&self, reply: Reply, rate: Option<Verdict>, request: &HeaderMap) -> Response<Body> {
        let (bytes, content_type, disposition) = match (reply.raw, &reply.body) {
            (Some(raw), _) => (raw.bytes, Some(raw.content_type), raw.disposition),
            (None, Some(body)) => (Bytes::from(body.to_string()), Some("application/json"), None),
            (None, None) => (Bytes::new(), None, None),
        };
        let mut response = Response::new(full(bytes));
        *response.status_mut() = reply.status;
        let h = response.headers_mut();
        if let Some(content_type) = content_type {
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        }
        if let Some(value) = disposition.and_then(|d| HeaderValue::from_str(&d).ok()) {
            h.insert(header::CONTENT_DISPOSITION, value);
        }
        if let Some(allowed) = reply.allow {
            for method in allowed {
                h.append(header::ALLOW, HeaderValue::from_static(method));
            }
        }
        self.common_headers(h, request);
        if let Some(token) = reply.renewed_token {
            if let Ok(value) = HeaderValue::from_str(&token) {
                h.insert("x-nd-authorization", value);
            }
        }
        if let Some(rate) = rate {
            h.insert("x-ratelimit-limit", HeaderValue::from(rate.limit));
            h.insert("x-ratelimit-remaining", HeaderValue::from(rate.remaining));
            h.insert("x-ratelimit-reset", HeaderValue::from(rate.reset));
            if rate.limited {
                h.insert(header::RETRY_AFTER, HeaderValue::from(rate.retry_after));
            }
        }
        response
    }

    fn common_headers(&self, h: &mut HeaderMap, request: &HeaderMap) {
        h.insert(header::VARY, HeaderValue::from_static("Origin"));
        if request.get(header::ORIGIN).is_some_and(|origin| !origin.is_empty()) {
            h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
            h.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, HeaderValue::from_static(EXPOSE_HEADERS));
        }
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        h.insert(header::X_FRAME_OPTIONS, self.frame_options.clone());
        h.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    }
}

/// Runs a request's database work on a blocking thread.
async fn blocking(work: impl FnOnce() -> Reply + Send + 'static) -> Reply {
    tokio::task::spawn_blocking(work).await.unwrap_or_else(|_| err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Internal server error"))
}

fn full(bytes: Bytes) -> Body {
    Full::new(bytes).map_err(|never| match never {}).boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(method: &str, path: &str) -> Result<Route, Miss> {
        route(&Method::from_bytes(method.as_bytes()).unwrap(), path)
    }

    #[test]
    fn a_refused_scan_says_why() {
        let reply = scan_err(ScanError::Refused("the library's folder /music is empty".into()));
        let body = reply.body.unwrap();
        assert_eq!(
            (reply.status, body["code"].as_str(), body["error"].as_str()),
            (StatusCode::CONFLICT, Some("scan_refused"), Some("the library's folder /music is empty"))
        );
    }

    #[test]
    fn routes_match_expected_methods_and_paths() {
        assert_eq!(found("GET", "/bootstrap"), Ok(Route::Bootstrap));
        assert_eq!(found("GET", "/me"), Ok(Route::MeGet));
        assert_eq!(found("PATCH", "/me"), Ok(Route::MePatch));
        assert_eq!(found("PUT", "/me/password"), Ok(Route::MePassword));
        assert_eq!(found("GET", "/users"), Ok(Route::UsersList));
        assert_eq!(found("POST", "/users"), Ok(Route::UsersCreate));
        assert_eq!(found("GET", "/users/u1"), Ok(Route::UserGet("u1".into())));
        assert_eq!(found("PATCH", "/users/u1"), Ok(Route::UserPatch("u1".into())));
        assert_eq!(found("PUT", "/users/u1/password"), Ok(Route::UserPassword("u1".into())));
        assert_eq!(found("DELETE", "/users/u1"), Ok(Route::UserDelete("u1".into())));
        assert_eq!(found("GET", "/users/u%201"), Ok(Route::UserGet("u 1".into())));
        // step 2
        assert_eq!(found("GET", "/library"), Ok(Route::LibraryGet));
        assert_eq!(found("PATCH", "/library"), Ok(Route::LibraryPatch));
        assert_eq!(found("GET", "/scan"), Ok(Route::ScanGet));
        assert_eq!(found("POST", "/scan"), Ok(Route::ScanStart));
        assert_eq!(found("GET", "/missing"), Ok(Route::MissingList));
        assert_eq!(found("DELETE", "/missing/m1"), Ok(Route::MissingDelete("m1".into())));
        assert_eq!(found("POST", "/missing/delete"), Ok(Route::MissingDeleteMany));
        assert_eq!(found("GET", "/players"), Ok(Route::PlayersList));
        assert_eq!(found("PATCH", "/players/p1"), Ok(Route::PlayerPatch("p1".into())));
        assert_eq!(found("DELETE", "/players/p1"), Ok(Route::PlayerDelete("p1".into())));
        assert_eq!(found("GET", "/playlists"), Ok(Route::PlaylistsList));
        assert_eq!(found("PATCH", "/playlists/pl1"), Ok(Route::PlaylistPatch("pl1".into())));
        assert_eq!(found("DELETE", "/playlists/pl1"), Ok(Route::PlaylistDelete("pl1".into())));
        assert_eq!(found("GET", "/playlists/pl1/export"), Ok(Route::PlaylistExport("pl1".into())));
        assert_eq!(found("GET", "/now-playing"), Ok(Route::NowPlaying));
        assert_eq!(found("GET", "/system"), Ok(Route::System));
        assert_eq!(found("GET", "/config"), Ok(Route::Config));
        assert_eq!(found("GET", "/events"), Ok(Route::Events));
    }

    #[test]
    fn step_2_routes_have_their_access_limits_and_bodies() {
        let admin_only = [
            Route::LibraryGet,
            Route::LibraryPatch,
            Route::ScanGet,
            Route::ScanStart,
            Route::MissingList,
            Route::MissingDelete("x".into()),
            Route::MissingDeleteMany,
            Route::PlaylistsList,
            Route::PlaylistPatch("x".into()),
            Route::PlaylistDelete("x".into()),
            Route::PlaylistExport("x".into()),
            Route::NowPlaying,
            Route::System,
            Route::Config,
            Route::Events,
        ];
        for route in &admin_only {
            assert_eq!(route.access(), Access::Admin, "{route:?}");
        }
        for route in [Route::PlayersList, Route::PlayerPatch("x".into()), Route::PlayerDelete("x".into())] {
            assert_eq!(route.access(), Access::SignedIn, "{route:?}");
        }
        for route in [Route::LibraryPatch, Route::ScanStart, Route::MissingDelete("x".into()), Route::MissingDeleteMany, Route::PlayerDelete("x".into())] {
            assert_eq!(route.rate_kind(), RateKind::Write, "{route:?}");
        }
        for route in [Route::Events, Route::System, Route::PlaylistExport("x".into())] {
            assert_eq!(route.rate_kind(), RateKind::Read, "{route:?}");
        }
        assert!(Route::MissingDelete("x".into()).reads_body(), "a code may come in the body");
        assert!(!Route::PlayerDelete("x".into()).reads_body());
    }

    #[test]
    fn unknown_paths_are_404_and_wrong_methods_are_405() {
        for path in ["", "/", "/unknown", "/users/", "/users/a/b", "/users/a%2Fb", "/users/a%00b", "/Bootstrap", "/Users"] {
            assert_eq!(found("GET", path), Err(Miss::NotFound), "{path}");
        }
        assert_eq!(found("POST", "/bootstrap"), Err(Miss::MethodNotAllowed(vec!["GET"])));
        assert_eq!(found("DELETE", "/me"), Err(Miss::MethodNotAllowed(vec!["GET", "PATCH"])));
        assert_eq!(found("POST", "/me/password"), Err(Miss::MethodNotAllowed(vec!["PUT"])));
        assert_eq!(found("DELETE", "/users"), Err(Miss::MethodNotAllowed(vec!["GET", "POST"])));
        assert_eq!(found("POST", "/users/u1"), Err(Miss::MethodNotAllowed(vec!["GET", "PATCH", "DELETE"])));
        assert_eq!(found("POST", "/users/u1/password"), Err(Miss::MethodNotAllowed(vec!["PUT"])));
        assert_eq!(found("DELETE", "/missing/delete"), Err(Miss::MethodNotAllowed(vec!["POST"])), "not a file's id");
        assert_eq!(found("GET", "/missing/m1"), Err(Miss::MethodNotAllowed(vec!["DELETE"])));
        assert_eq!(found("POST", "/playlists/pl1/export"), Err(Miss::MethodNotAllowed(vec!["GET"])));
        assert_eq!(found("GET", "/players/p1"), Err(Miss::MethodNotAllowed(vec!["PATCH", "DELETE"])));
        for path in ["/missing/", "/playlists/a/b", "/playlists/a%2Fb/export", "/Library", "/scan/x", "/events/1"] {
            assert_eq!(found("GET", path), Err(Miss::NotFound), "{path}");
        }
    }

    #[test]
    fn a_body_is_json_or_refused() {
        let with = |value: &'static str| {
            let mut h = HeaderMap::new();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static(value));
            json_content_type(&h)
        };
        for ok in
            ["application/json", "Application/JSON", "application/json; charset=utf-8", "application/json;charset=UTF-8", "application/json; charset = utf-8"]
        {
            assert!(with(ok), "{ok}");
        }
        // what a cross-site form can send, and near misses
        for refused in [
            "text/plain",
            "application/x-www-form-urlencoded",
            "multipart/form-data; boundary=x",
            "application/json; charset=latin1",
            "application/jsonx",
            "application/json+evil",
            "text/json",
            "",
        ] {
            assert!(!with(refused), "{refused}");
        }
        assert!(!json_content_type(&HeaderMap::new()), "no content type");
    }

    #[test]
    fn the_code_comes_from_the_header_or_the_body() {
        let body: Map<String, Value> = serde_json::from_str(r#"{"code":"from-body"}"#).unwrap();
        assert_eq!(sent_code("from-header", Some(&body)).ok(), Some("from-header"), "the header first");
        assert_eq!(sent_code("", Some(&body)).ok(), Some("from-body"));
        assert_eq!(sent_code("  ", None).ok(), Some(""), "none: empty, asked for by check_own_code");
        let wrong: Map<String, Value> = serde_json::from_str(r#"{"code":123456}"#).unwrap();
        assert!(sent_code("", Some(&wrong)).is_err(), "a code is a string");
    }

    #[test]
    fn bearer_reads_only_x_nd_authorization_header() {
        let mut h = HeaderMap::new();
        h.insert("x-nd-authorization", HeaderValue::from_static("Bearer tok.123"));
        assert_eq!(bearer(&h), "tok.123");
        h.insert("x-nd-authorization", HeaderValue::from_static("bearer tok.123"));
        assert_eq!(bearer(&h), "tok.123");
        for bad in ["Bearer", "Bearer ", "BearerX tok", "Basic tok", "tok"] {
            h.insert("x-nd-authorization", HeaderValue::from_static(bad));
            assert_eq!(bearer(&h), "", "{bad}");
        }
        // cookies are never consulted
        let mut cookie_only = HeaderMap::new();
        cookie_only.insert(header::COOKIE, HeaderValue::from_static("jwt=tok.123"));
        assert_eq!(bearer(&cookie_only), "");
    }
}
