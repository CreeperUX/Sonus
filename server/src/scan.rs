//! Scan control (`docs/sonus-admin.md` §4): the contract phases 6 and 7 share, and phase 6's implementation, which
//! asks the frozen Navidrome.
//!
//! - `ScanController` is the shape both phases code against (`docs/sonus-admin.md` §4.1, `docs/scanner.md` §5.3):
//!   `/sonus/v1/scan`, the admin event stream and, from phase 7 on, Subsonic's `startScan`/`getScanStatus` use one
//!   instance. Its shape does not change without both documents changing with it.
//! - `GoScanController` (§4.2) drives Navidrome's scanner through its own Subsonic methods on the loopback
//!   (`/rest/startScan`, `/rest/getScanStatus`): the old web UI's scan button calls `startScan` too, and `/rest` stays
//!   when the old UI's `/api` is retired. It signs in with the gateway's secret user header, which only the gateway
//!   sets. It polls only while someone listens (an admin page is open) or a scan it started still runs: every second
//!   during a scan, every 15 s otherwise, never when nobody listens and nothing runs.
//!
//! Ported in part from Navidrome (GPL-3.0), © the Navidrome authors (`model/scanner.go` `ParseTargets`,
//! `server/subsonic/library_scanning.go`, `scanner/scanner.go` for the scan type's words).

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Limited};
use hyper::header::{HeaderName, HeaderValue};
use hyper::{Request, Uri};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Notify, broadcast, watch};
use tracing::{debug, info, warn};

use crate::db::Db;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// How a scan goes: quick (the default) or full.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanKind {
    Quick,
    Full,
}

/// One library folder to scan: Navidrome's `model.ScanTarget`, Subsonic `startScan`'s
/// `target=<libraryId>:<folderPath>`; an empty `folder_path` is the whole library.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanTarget {
    pub library_id: i64,
    pub folder_path: String,
}

/// One scan request; no `targets` is every library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanRequest {
    pub kind: ScanKind,
    pub targets: Vec<ScanTarget>,
    /// Who asked: the signed-in caller's user name (an admin: Subsonic `startScan` is for admins), None when the
    /// server itself starts it (the folder watcher, a schedule). The caller checks before `start` that this user may
    /// see each target's library; GoScanController gives the name to Go as the user, and Go checks again.
    pub requested_by: Option<String>,
}

/// What a scan is doing, for `/sonus/v1/scan`, the `scanStatus` event and phase 7.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScanStatus {
    pub scanning: bool,
    /// Songs scanned by this scan (or the last one).
    pub count: u64,
    /// Folders scanned by this scan (or the last one).
    pub folder_count: u64,
    /// When the last scan finished (RFC 3339); None when none ever did.
    pub last_scan: Option<String>,
    /// How this (or the last) scan went; None when Go does not know (a scan someone else started).
    pub scan_type: Option<ScanKind>,
    /// This (or the last) scan covered chosen folders only (Go's "quick-selective" / "full-selective").
    pub selective: bool,
    /// Time taken (ms): so far while scanning, the last scan's when idle, else 0. Go reports nanoseconds; kept here
    /// in milliseconds (the shape §4.1 fixed), so `getScanStatus` answered from this (phase 7) says whole milliseconds
    /// in nanoseconds (`elapsed_nanos`).
    pub elapsed_ms: u64,
    /// The Rust scanner's own measure for `getScanStatus`'s `elapsedTime`, in nanoseconds and signed as Go's
    /// `time.Duration` (idle: the last scan time less the last start, which can be negative). Not part of the shape
    /// §4.1 fixed; None from Go, where `elapsed_ms` is all there is.
    #[serde(skip)]
    pub exact_elapsed_nanos: Option<i64>,
    /// Phase 7's finer stage ("folders", "missing", "albums", "playlists"); None from Go.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    /// Phase 7's count of files that could not be read or were skipped; 0 from Go.
    pub warnings: u64,
    /// Why the last scan failed, briefly; None when it did not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ScanStatus {
    /// Go's words for the scan type (`getScanStatus`'s `scanType`): `quick` / `full`, with `-selective` for chosen
    /// folders; empty when unknown.
    pub fn go_scan_type(&self) -> String {
        let kind = match self.scan_type {
            Some(ScanKind::Quick) => "quick",
            Some(ScanKind::Full) => "full",
            None => return String::new(),
        };
        if self.selective { format!("{kind}-selective") } else { kind.to_string() }
    }

    /// `getScanStatus`'s `elapsedTime`: nanoseconds, as Go sends `int64(time.Duration)`.
    pub fn elapsed_nanos(&self) -> i64 {
        self.exact_elapsed_nanos.unwrap_or_else(|| (self.elapsed_ms as i64).saturating_mul(1_000_000))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanError {
    /// A scan runs already (HTTP 409).
    AlreadyRunning,
    /// The scanner cannot be reached now (phase 6: Navidrome is not up; HTTP 503).
    Unavailable(String),
    /// A scan would do harm now, and why (HTTP 409): the music is not there (`scanner::live::Live::refusal`).
    Refused(String),
    /// Something else went wrong (HTTP 500).
    Internal(String),
    /// A target that does not parse (HTTP 400; Subsonic error 0 "Invalid target parameter").
    InvalidTarget(String),
    /// No such library, or not the caller's (HTTP 404; Subsonic error 70 "Library with ID n not found").
    UnknownLibrary(i64),
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScanError::AlreadyRunning => write!(f, "a scan is already running"),
            ScanError::Unavailable(why) => write!(f, "the scanner is not available: {why}"),
            ScanError::Refused(why) => write!(f, "{why}"),
            ScanError::Internal(why) => write!(f, "scan error: {why}"),
            ScanError::InvalidTarget(why) => write!(f, "Invalid target parameter: {why}"),
            ScanError::UnknownLibrary(id) => write!(f, "Library with ID {id} not found"),
        }
    }
}

/// What scan control tells its listeners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanEvent {
    /// A scan started, went on, ended or failed (sent on changes only, never while idle).
    Status(ScanStatus),
    /// A scan ended having added, changed or removed songs; admin pages refresh their numbers (`libraryUpdated`).
    LibraryChanged { library_ids: Vec<i64> },
}

/// Go's `startScan` special case: one target, the root of a library (an empty folder), is the whole library
/// (`ScanAll`: a scan that is not selective) when the database has only that library (`libraries`, every library
/// there is: `len(allLibs) == 1`). Navidrome applies it to its Subsonic `startScan`, which the admin API's scans also
/// went through, so both apply it before scan control, which takes an empty folder as `"."` (a selective scan, as
/// `ScanFolders` does). With more libraries the root stays a target of its own (`quick-selective`, that library only).
pub fn whole_library_when_root(targets: Vec<ScanTarget>, libraries: i64) -> Vec<ScanTarget> {
    if libraries == 1 && targets.len() == 1 && targets[0].folder_path.is_empty() { Vec::new() } else { targets }
}

/// Scan control: phase 6's `GoScanController`, phase 7's Rust scanner.
pub trait ScanController: Send + Sync {
    /// What scanning is doing now.
    fn status(&self) -> BoxFuture<'_, Result<ScanStatus, ScanError>>;

    /// Starts a scan and returns at once (it does not wait for the scan), as Subsonic `startScan` does: the status
    /// after starting it.
    fn start(&self, request: ScanRequest) -> BoxFuture<'_, Result<ScanStatus, ScanError>>;

    /// Scan events (for `/sonus/v1/events` and the Subsonic side).
    fn subscribe(&self) -> broadcast::Receiver<ScanEvent>;
}

/// Go's `model.ParseTargets`, for Subsonic's `target` parameters: each one trimmed, empty ones skipped, cut at the
/// first colon, the library id a whole number above 0; none left is an error.
pub fn parse_targets<'a>(values: impl IntoIterator<Item = &'a str>) -> Result<Vec<ScanTarget>, ScanError> {
    let mut targets = Vec::new();
    for part in values {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((library, folder_path)) = part.split_once(':') else {
            return Err(ScanError::InvalidTarget(format!("invalid target format: {part:?} (expected libraryID:folderPath)")));
        };
        // Go's strconv.Atoi: an optional sign and decimal digits, within the int's range
        let library_id = parse_go_int(library).ok_or_else(|| {
            // `fmt.Errorf("invalid library ID %q: %w", …)` around strconv.Atoi's own error
            let why = if library.strip_prefix(['+', '-']).unwrap_or(library).bytes().all(|b| b.is_ascii_digit())
                && !library.trim_start_matches(['+', '-']).is_empty()
            {
                "value out of range"
            } else {
                "invalid syntax"
            };
            ScanError::InvalidTarget(format!("invalid library ID {library:?}: strconv.Atoi: parsing {library:?}: {why}"))
        })?;
        if library_id <= 0 {
            return Err(ScanError::InvalidTarget(format!("invalid library ID {library:?}")));
        }
        targets.push(ScanTarget { library_id, folder_path: folder_path.to_string() });
    }
    if targets.is_empty() {
        return Err(ScanError::InvalidTarget("no valid targets found".into()));
    }
    Ok(targets)
}

/// `strconv.Atoi`: an optional `+` or `-`, then ASCII digits only.
fn parse_go_int(text: &str) -> Option<i64> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

// ---------------------------------------------------------------- phase 6: Navidrome's scanner

/// The client name the gateway's own Subsonic requests to Navidrome carry. Navidrome registers a player for it, one
/// per admin at most (`FindMatch` by user and client); the admin's player list hides it.
pub const ADMIN_CLIENT: &str = "sonus-admin";

/// Navidrome's answer is a few hundred bytes.
const MAX_ANSWER_BYTES: usize = 1 << 20;
const REQUEST_WITHIN: Duration = Duration::from_secs(10);
const POLL_SCANNING: Duration = Duration::from_secs(1);
const POLL_IDLE: Duration = Duration::from_secs(15);

/// Phase 6's scan control: Navidrome's scanner, through its Subsonic methods on the loopback (§4.2).
pub struct GoScanController {
    inner: Arc<GoInner>,
    /// Dropped with the controller: its polling task then ends.
    _alive: watch::Sender<()>,
}

struct GoInner {
    client: Client<HttpConnector, Empty<Bytes>>,
    /// `http://127.0.0.1:4534` and `BaseURL`'s path: where Navidrome's `/rest` is.
    rest: String,
    /// The header Navidrome takes the user from, which only the gateway sets.
    user_header: HeaderName,
    db: Arc<Db>,
    events: broadcast::Sender<ScanEvent>,
    /// The last status seen, to send changes only.
    last: Mutex<Option<ScanStatus>>,
    /// A scan this controller started that has not been seen to end: polled even with nobody listening.
    started: AtomicBool,
    /// Wakes the polling task (a new listener, a scan started).
    wake: Notify,
    /// Held from the status check through `startScan`: two requests here never both see "idle" and both start.
    starting: tokio::sync::Mutex<()>,
}

/// What a scan's end is compared with to tell whether the library changed (§4.2).
#[derive(Debug, Clone, PartialEq, Eq)]
struct LibraryMarks {
    go_last_scan: Option<String>,
    /// Each library's id, `last_scan_at`, `updated_at` and song count.
    libraries: Vec<(i64, String, String, i64)>,
}

impl GoScanController {
    /// `upstream`: Navidrome's address; `base_path`: `BaseURL`'s path; `user_header`: the gateway's secret header.
    /// Spawns the polling task: call within a Tokio runtime.
    pub fn new(upstream: &Uri, base_path: &str, user_header: HeaderName, db: Arc<Db>) -> GoScanController {
        let authority = upstream.authority().map(|a| a.to_string()).unwrap_or_default();
        let rest = format!("http://{authority}{}/rest", base_path.trim_end_matches('/'));
        let mut connector = HttpConnector::new();
        connector.set_connect_timeout(Some(Duration::from_secs(5)));
        let client = Client::builder(TokioExecutor::new()).pool_idle_timeout(Duration::from_secs(30)).build(connector);
        let (events, _) = broadcast::channel(32);
        let inner = Arc::new(GoInner {
            client,
            rest,
            user_header,
            db,
            events,
            last: Mutex::new(None),
            started: AtomicBool::new(false),
            wake: Notify::new(),
            starting: tokio::sync::Mutex::new(()),
        });
        let (alive, gone) = watch::channel(());
        tokio::spawn(poll(inner.clone(), gone));
        GoScanController { inner, _alive: alive }
    }
}

impl ScanController for GoScanController {
    fn status(&self) -> BoxFuture<'_, Result<ScanStatus, ScanError>> {
        Box::pin(async move {
            let status = self.inner.fetch_status().await?;
            self.inner.observe(&status);
            Ok(status)
        })
    }

    fn start(&self, request: ScanRequest) -> BoxFuture<'_, Result<ScanStatus, ScanError>> {
        Box::pin(async move {
            // one scan at a time, as Go's scanner (it would refuse the second with ErrAlreadyScanning, in its log only)
            let _one = self.inner.starting.lock().await;
            let user = match &request.requested_by {
                Some(name) => name.clone(),
                None => self.inner.first_admin().await?,
            };
            let now = self.inner.fetch_status_as(&user).await?;
            self.inner.observe(&now);
            if now.scanning {
                return Err(ScanError::AlreadyRunning);
            }
            let mut query = format!("fullScan={}&f=json&v=1.16.1&c={ADMIN_CLIENT}", request.kind == ScanKind::Full);
            for target in &request.targets {
                query.push_str("&target=");
                query.push_str(&percent_encode(&format!("{}:{}", target.library_id, target.folder_path)));
            }
            let answer = self.inner.call("startScan", &query, &user).await?;
            let status = parse_status(&answer)?;
            // (A scan Navidrome's folder watcher begins in the moment between the check and this request makes Go drop
            // this one, in its log only, as for its old UI. Go's answer cannot tell whose scan runs: it records the
            // scan's type only after the scan starts, and turns a quick scan into a full one after an interrupted
            // full scan.)
            info!(user = %user, full = request.kind == ScanKind::Full, targets = request.targets.len(), "scan started (Navidrome)");
            self.inner.started.store(true, Ordering::Relaxed);
            self.inner.observe(&status);
            self.inner.wake.notify_one();
            Ok(status)
        })
    }

    fn subscribe(&self) -> broadcast::Receiver<ScanEvent> {
        let receiver = self.inner.events.subscribe();
        self.inner.wake.notify_one();
        receiver
    }
}

impl GoInner {
    /// The admin the background requests are made as: the one with the smallest id (§4.2) whose name a header can
    /// carry (a name made by `/auth/createAdmin` or Go's `/api` is not held to the name rules).
    async fn first_admin(&self) -> Result<String, ScanError> {
        let names = self
            .db
            .read(|conn| {
                let mut statement = conn.prepare("SELECT user_name FROM user WHERE is_admin = 1 ORDER BY id")?;
                let rows = statement.query_map([], |r| r.get::<_, String>(0))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .await
            .map_err(|e| ScanError::Internal(e.to_string()))?;
        names.into_iter().find(|name| header_value(name).is_some()).ok_or_else(|| ScanError::Unavailable("no admin user to ask Navidrome as".into()))
    }

    async fn fetch_status(&self) -> Result<ScanStatus, ScanError> {
        let user = self.first_admin().await?;
        self.fetch_status_as(&user).await
    }

    async fn fetch_status_as(&self, user: &str) -> Result<ScanStatus, ScanError> {
        let answer = self.call("getScanStatus", &format!("f=json&v=1.16.1&c={ADMIN_CLIENT}"), user).await?;
        parse_status(&answer)
    }

    /// One Subsonic request to Navidrome as `user`: the `subsonic-response` object of its answer.
    async fn call(&self, method: &str, query: &str, user: &str) -> Result<Value, ScanError> {
        let user = header_value(user).ok_or_else(|| ScanError::Internal("the user name cannot be sent to Navidrome in a header".into()))?;
        let request = Request::get(format!("{}/{method}?{query}", self.rest))
            .header(&self.user_header, user)
            .body(Empty::new())
            .map_err(|e| ScanError::Internal(e.to_string()))?;
        let response = match tokio::time::timeout(REQUEST_WITHIN, self.client.request(request)).await {
            Ok(Ok(response)) => response,
            Ok(Err(e)) => return Err(ScanError::Unavailable(format!("Navidrome did not answer: {e}"))),
            Err(_) => return Err(ScanError::Unavailable("Navidrome did not answer in 10 s".into())),
        };
        let status = response.status();
        let body = match tokio::time::timeout(REQUEST_WITHIN, Limited::new(response.into_body(), MAX_ANSWER_BYTES).collect()).await {
            Ok(Ok(body)) => body.to_bytes(),
            _ => return Err(ScanError::Unavailable("Navidrome's answer could not be read".into())),
        };
        let mut json: Value = serde_json::from_slice(&body).map_err(|_| ScanError::Internal(format!("Navidrome answered HTTP {status}, not JSON")))?;
        let answer = json.get_mut("subsonic-response").map(Value::take).ok_or_else(|| ScanError::Internal("not a Subsonic answer".into()))?;
        if answer.get("status").and_then(Value::as_str) == Some("ok") {
            return Ok(answer);
        }
        let code = answer.pointer("/error/code").and_then(Value::as_i64).unwrap_or(-1);
        let message = answer.pointer("/error/message").and_then(Value::as_str).unwrap_or("").to_string();
        Err(match code {
            70 => ScanError::UnknownLibrary(library_in(&message).unwrap_or(0)),
            0 if message.starts_with("Invalid target parameter") => ScanError::InvalidTarget(message),
            _ => ScanError::Internal(format!("Navidrome: error {code} {message}")),
        })
    }

    /// Sends a status when it changed in a way worth telling: scanning began or ended, a running scan moved on, an
    /// error came or went (not while idle and unchanged).
    fn observe(&self, status: &ScanStatus) {
        let mut last = self.last.lock().expect("the scan status lock");
        let changed = match last.as_ref() {
            None => status.scanning || status.error.is_some(),
            Some(before) => {
                before.scanning != status.scanning
                    || (status.scanning && (before.count != status.count || before.folder_count != status.folder_count))
                    || before.error != status.error
            }
        };
        *last = Some(status.clone());
        drop(last);
        if !status.scanning {
            self.started.store(false, Ordering::Relaxed);
        }
        if changed {
            let _ = self.events.send(ScanEvent::Status(status.clone()));
        }
    }

    async fn marks(&self, go_last_scan: Option<String>) -> Result<LibraryMarks, ScanError> {
        let libraries = self
            .db
            .read(|conn| {
                let mut statement = conn.prepare(
                    "SELECT id, coalesce(last_scan_at, ''), coalesce(updated_at, ''), \
                            (SELECT count(*) FROM media_file WHERE media_file.library_id = library.id AND media_file.missing = 0) \
                     FROM library ORDER BY id",
                )?;
                let rows = statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .await
            .map_err(|e| ScanError::Internal(e.to_string()))?;
        Ok(LibraryMarks { go_last_scan, libraries })
    }
}

/// The library changes since the last poll (§4.2): a scan that took a few seconds is over before a poll 15 s later
/// sees it run, so it is told by Go's `lastScan`, the library row's `last_scan_at` or its song count (songs that are
/// there, not missing ones) moving; and the library changed when its song count or `updated_at` moved. So a change of
/// the song count alone is one (a file the folder watcher saw go).
fn library_changes(before: &LibraryMarks, now: &LibraryMarks) -> Vec<i64> {
    let scan_seen = before.go_last_scan != now.go_last_scan;
    now.libraries
        .iter()
        .filter(|(id, scanned_at, updated_at, songs)| match before.libraries.iter().find(|l| l.0 == *id) {
            None => true,
            Some((_, old_scanned, old_updated, old_songs)) => {
                let something = scan_seen || old_scanned != scanned_at || old_songs != songs;
                something && (old_songs != songs || old_updated != updated_at)
            }
        })
        .map(|l| l.0)
        .collect()
}

/// The polling task: while someone listens or a scan this controller started runs, every second during a scan and
/// every 15 s otherwise; asleep until woken when neither.
async fn poll(inner: Arc<GoInner>, mut alive: watch::Receiver<()>) {
    let mut marks: Option<LibraryMarks> = None;
    loop {
        let listened = inner.events.receiver_count() > 0 || inner.started.load(Ordering::Relaxed);
        if !listened {
            // nothing to do: forget the marks (a scan while nobody looked is not reported later), wait to be woken
            marks = None;
            tokio::select! {
                () = inner.wake.notified() => continue,
                gone = alive.changed() => if gone.is_err() { return },
            }
        }
        let status = match inner.fetch_status().await {
            Ok(status) => {
                inner.observe(&status);
                Some(status)
            }
            Err(e) => {
                debug!(error = %e, "scan status from Navidrome");
                None
            }
        };
        // compared once a scan has ended (not at every poll during one: its song count moves all the while)
        if let Some(status) = status.as_ref().filter(|s| !s.scanning) {
            match inner.marks(status.last_scan.clone()).await {
                Ok(now) => {
                    if let Some(before) = &marks {
                        let changed = library_changes(before, &now);
                        if !changed.is_empty() {
                            let _ = inner.events.send(ScanEvent::LibraryChanged { library_ids: changed });
                        }
                    }
                    marks = Some(now);
                }
                Err(e) => warn!(error = %e, "could not read the library after a scan status"),
            }
        }
        let every = if status.as_ref().is_some_and(|s| s.scanning) { POLL_SCANNING } else { POLL_IDLE };
        tokio::select! {
            () = tokio::time::sleep(every) => {}
            () = inner.wake.notified() => {}
            gone = alive.changed() => if gone.is_err() { return },
        }
    }
}

/// A user name as a header value Navidrome reads back unchanged (as `subsonic::header_value`): no control
/// characters, nothing its header parser would trim; UTF-8 passes as it is.
fn header_value(name: &str) -> Option<HeaderValue> {
    let edge = |b: &u8| *b == b' ' || *b == 9;
    let bytes = name.as_bytes();
    // 9: a tab
    if bytes.is_empty() || bytes.first().is_some_and(edge) || bytes.last().is_some_and(edge) || bytes.contains(&9) {
        return None;
    }
    HeaderValue::from_bytes(bytes).ok()
}

/// The library id in Go's "Library with ID 7 not found".
fn library_in(message: &str) -> Option<i64> {
    message.strip_prefix("Library with ID ")?.split_whitespace().next()?.parse().ok()
}

/// Go's `scanStatus` as this contract has it.
fn parse_status(answer: &Value) -> Result<ScanStatus, ScanError> {
    let s = answer.get("scanStatus").ok_or_else(|| ScanError::Internal("Navidrome's answer has no scanStatus".into()))?;
    let number = |key: &str| s.get(key).and_then(Value::as_i64).unwrap_or(0).max(0) as u64;
    let scan_type = s.get("scanType").and_then(Value::as_str).unwrap_or("");
    let (kind, selective) = match scan_type.strip_suffix("-selective") {
        Some(kind) => (kind, true),
        None => (scan_type, false),
    };
    let scan_type = match kind {
        "full" => Some(ScanKind::Full),
        // "incremental": what Go wrote before it said "quick"
        "quick" | "incremental" => Some(ScanKind::Quick),
        _ => None,
    };
    // Go's zero time (never scanned) is no time at all
    let last_scan = s.get("lastScan").and_then(Value::as_str).filter(|t| !t.starts_with("0001-01-01")).map(str::to_string);
    let error = s.get("error").and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_string);
    Ok(ScanStatus {
        scanning: s.get("scanning").and_then(Value::as_bool).unwrap_or(false),
        count: number("count"),
        folder_count: number("folderCount"),
        last_scan,
        scan_type,
        selective,
        elapsed_ms: number("elapsedTime") / 1_000_000,
        exact_elapsed_nanos: None,
        phase: None,
        warnings: 0,
        error,
    })
}

/// Percent-encodes a query value (everything but RFC 3986's unreserved characters).
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn targets_parse_as_go_parses_them() {
        let ok = parse_targets([" 1:Rock/Album ", "", "  ", "2:", "3:a:b", "+4:x"]).unwrap();
        assert_eq!(
            ok,
            vec![
                ScanTarget { library_id: 1, folder_path: "Rock/Album".into() },
                ScanTarget { library_id: 2, folder_path: String::new() },
                ScanTarget { library_id: 3, folder_path: "a:b".into() },
                ScanTarget { library_id: 4, folder_path: "x".into() },
            ]
        );
        for bad in [vec!["nocolon"], vec!["0:x"], vec!["-1:x"], vec!["x:y"], vec![":y"], vec!["1.5:y"], vec![""], vec![]] {
            assert!(matches!(parse_targets(bad.clone()), Err(ScanError::InvalidTarget(_))), "{bad:?}");
        }
    }

    #[test]
    fn go_scan_status_reads_into_the_contract() {
        let answer = json!({ "status": "ok", "scanStatus": {
            "scanning": true, "count": 12, "folderCount": 3, "lastScan": "2026-11-30T10:00:00.5+01:00",
            "scanType": "full-selective", "elapsedTime": 2_500_000_000i64 } });
        let s = parse_status(&answer).unwrap();
        assert_eq!(
            s,
            ScanStatus {
                scanning: true,
                count: 12,
                folder_count: 3,
                last_scan: Some("2026-11-30T10:00:00.5+01:00".into()),
                scan_type: Some(ScanKind::Full),
                selective: true,
                elapsed_ms: 2500,
                exact_elapsed_nanos: None,
                phase: None,
                warnings: 0,
                error: None,
            }
        );
        assert_eq!(s.go_scan_type(), "full-selective");
        assert_eq!(s.elapsed_nanos(), 2_500_000_000);
        let never =
            parse_status(&json!({ "scanStatus": { "scanning": false, "count": 0, "folderCount": 0, "lastScan": "0001-01-01T00:00:00Z", "error": "boom" } }))
                .unwrap();
        assert_eq!((never.last_scan, never.scan_type, never.error.as_deref()), (None, None, Some("boom")));
        assert_eq!(parse_status(&json!({ "scanStatus": { "scanType": "quick" } })).unwrap().go_scan_type(), "quick");
        assert!(parse_status(&json!({ "status": "ok" })).is_err());
    }

    #[test]
    fn the_status_serializes_in_camel_case_without_empty_extras() {
        let s = ScanStatus { scanning: true, folder_count: 2, scan_type: Some(ScanKind::Quick), ..ScanStatus::default() };
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            json!({ "scanning": true, "count": 0, "folderCount": 2, "lastScan": null, "scanType": "quick", "selective": false, "elapsedMs": 0, "warnings": 0 })
        );
        let request: ScanRequest =
            serde_json::from_value(json!({ "kind": "full", "targets": [{ "libraryId": 1, "folderPath": "a" }], "requestedBy": null })).unwrap();
        assert_eq!(request.targets[0], ScanTarget { library_id: 1, folder_path: "a".into() });
    }

    #[test]
    fn a_library_change_needs_a_scan_and_a_moved_count_or_time() {
        let marks = |last: &str, at: &str, updated: &str, songs: i64| LibraryMarks {
            go_last_scan: Some(last.into()),
            libraries: vec![(1, at.into(), updated.into(), songs), (2, "x".into(), "y".into(), 5)],
        };
        let before = marks("t1", "a1", "u1", 10);
        assert!(library_changes(&before, &before).is_empty(), "nothing happened");
        assert!(library_changes(&before, &marks("t2", "a1", "u1", 10)).is_empty(), "a scan that changed nothing");
        assert_eq!(library_changes(&before, &marks("t2", "a2", "u1", 11)), vec![1], "a scan that added a song");
        assert_eq!(library_changes(&before, &marks("t1", "a2", "u2", 10)), vec![1], "seen in the library row alone");
        assert_eq!(library_changes(&before, &marks("t1", "a1", "u1", 9)), vec![1], "the song count alone");
        assert!(library_changes(&before, &marks("t1", "a1", "u2", 10)).is_empty(), "updated_at alone, with no scan: someone else's write");
    }

    #[test]
    fn helpers() {
        assert_eq!(library_in("Library with ID 7 not found"), Some(7));
        assert_eq!(library_in("something else"), None);
        assert_eq!(percent_encode("1:Rock & Roll/é"), "1%3ARock%20%26%20Roll%2F%C3%A9");
    }
}
