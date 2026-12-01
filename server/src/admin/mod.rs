//! The Sonus management API (`/sonus/v1`, `docs/sonus-admin.md`, phase 6): skeleton (routing, header-only JWT auth
//! with live database privilege checks, sliding token renewal, local CORS preflight, 64 KiB body limit, tiered rate
//! limits, uniform error & pagination envelopes) plus bootstrap, self-profile/password, and admin user management.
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

pub mod maintenance;
pub mod query;
pub mod users;

use std::net::IpAddr;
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
use crate::db::Db;
use crate::gateway::Body;
use crate::jwt::{self, Claims, Signer};
use crate::secrets::Keys;
use query::{Order, QueryError, page_json, parse_order, parse_page, parse_params, parse_search, parse_sort};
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
}

impl Route {
    fn access(&self) -> Access {
        match self {
            Route::Bootstrap => Access::Public,
            Route::MeGet | Route::MePatch | Route::MePassword => Access::SignedIn,
            Route::UsersList | Route::UsersCreate | Route::UserGet(_) | Route::UserPatch(_) | Route::UserPassword(_) | Route::UserDelete(_) => Access::Admin,
        }
    }

    fn rate_kind(&self) -> RateKind {
        match self {
            Route::Bootstrap | Route::MeGet | Route::UsersList | Route::UserGet(_) => RateKind::Read,
            Route::MePassword => RateKind::Password,
            Route::MePatch | Route::UsersCreate | Route::UserPatch(_) | Route::UserPassword(_) | Route::UserDelete(_) => RateKind::Write,
        }
    }

    /// Routes whose body is read: all but `DELETE` need one; a `DELETE` may carry `{ code }`.
    fn reads_body(&self) -> bool {
        matches!(self, Route::MePatch | Route::MePassword | Route::UsersCreate | Route::UserPatch(_) | Route::UserPassword(_) | Route::UserDelete(_))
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
    const LITERAL: [Literal; 6] = [
        ("GET", "/bootstrap", || Route::Bootstrap),
        ("GET", "/me", || Route::MeGet),
        ("PATCH", "/me", || Route::MePatch),
        ("PUT", "/me/password", || Route::MePassword),
        ("GET", "/users", || Route::UsersList),
        ("POST", "/users", || Route::UsersCreate),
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
    renewed_token: Option<String>,
    allow: Option<Vec<&'static str>>,
}

fn ok(body: Value) -> Reply {
    Reply { status: StatusCode::OK, body: Some(body), renewed_token: None, allow: None }
}

fn created(body: Value) -> Reply {
    Reply { status: StatusCode::CREATED, body: Some(body), renewed_token: None, allow: None }
}

fn no_content() -> Reply {
    Reply { status: StatusCode::NO_CONTENT, body: None, renewed_token: None, allow: None }
}

fn err(status: StatusCode, code: &'static str, message: impl Into<String>) -> Reply {
    Reply { status, body: Some(json!({ "error": message.into(), "code": code })), renewed_token: None, allow: None }
}

fn field_err(status: StatusCode, code: &'static str, field: &'static str, message: impl Into<String>) -> Reply {
    Reply { status, body: Some(json!({ "error": message.into(), "code": code, "field": field })), renewed_token: None, allow: None }
}

/// A refused code: 403 with `twoFactor` (where `/auth` answers 401: the web client takes a 401 from `/sonus/v1` for a
/// lost session), 429 when too many wrong ones were sent, 403 `two_factor_setup_required` for an admin without
/// two-step verification where the policy is `required`.
fn code_err(refusal: OwnCodeRefusal) -> Reply {
    let two_factor = |code: &'static str, message: &str| Reply {
        status: StatusCode::FORBIDDEN,
        body: Some(json!({ "error": message, "code": code, "twoFactor": "code" })),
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
        let admin = self.clone();
        let (reply, rate) = match tokio::task::spawn_blocking(move || admin.answer(found, &sent)).await {
            Ok(answered) => answered,
            Err(_) => (err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", "Internal server error"), None),
        };
        self.respond(reply, rate, request.headers)
    }

    fn answer(&self, found: Route, sent: &Sent) -> (Reply, Option<Verdict>) {
        // 1. Authentication (the session token alone, live SQLite lookup, setup tokens rejected)
        let (actor, audience) = match found.access() {
            Access::Public => (None, Vec::new()),
            Access::SignedIn | Access::Admin => match self.authenticate(sent) {
                Ok((user, claims)) => (Some(user), claims.audience),
                Err(reply) => return (reply, None),
            },
        };

        // 2. Authorization (live `is_admin` from SQLite, never the JWT's stale `adm` claim)
        if found.access() == Access::Admin {
            let Some(user) = &actor else {
                return (err(StatusCode::UNAUTHORIZED, "unauthenticated", "Authentication required"), None);
            };
            if !user.is_admin {
                return (err(StatusCode::FORBIDDEN, "forbidden", "Admin privileges required"), None);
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
                return (err(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "Too many requests; try again later"), Some(verdict));
            }
            rate = Some(verdict);
        }

        // 4. Route dispatch
        let mut actor_for_renewal = actor.as_ref().map(|u| (u.id.clone(), u.user_name.clone(), u.is_admin, u.token_epoch));
        let mut reply = match found {
            Route::Bootstrap => match users::bootstrap(&self.db, self.policy, self.enable_user_editing) {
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
        // making someone admin takes the acting admin's code (decision 5); an admin edited as an admin does not
        let mut code_checked = false;
        if input.is_admin == Some(true) {
            let target_is_admin = users::check_update(&self.db, target_id, &actor.id, &input).map_err(user_err)?;
            if !target_is_admin {
                self.require_code(actor, sent, Some(&map))?;
                code_checked = true;
            }
        }
        let changed: Vec<&str> =
            [("userName", input.user_name.is_some()), ("name", input.name.is_some()), ("email", input.email.is_some()), ("isAdmin", input.is_admin.is_some())]
                .into_iter()
                .filter_map(|(field, sent)| sent.then_some(field))
                .collect();
        let res = match users::update_user(&self.db, target_id, &actor.id, input.clone(), code_checked) {
            // demoted between the check and the write: the code after all
            Err(UserError::CodeRequired) => {
                self.require_code(actor, sent, Some(&map))?;
                users::update_user(&self.db, target_id, &actor.id, input, true)
            }
            other => other,
        }
        .map_err(user_err)?;
        info!(actor = %actor.user_name, target_id, fields = ?changed, "admin updated user");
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
                no_content()
            }
            Err(e) => user_err(e),
        }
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
        let (bytes, is_json) = match &reply.body {
            Some(body) => (Bytes::from(body.to_string()), true),
            None => (Bytes::new(), false),
        };
        let mut response = Response::new(full(bytes));
        *response.status_mut() = reply.status;
        let h = response.headers_mut();
        if is_json {
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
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
