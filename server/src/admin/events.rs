//! The admin event stream (`GET /sonus/v1/events`, `docs/sonus-admin.md` §5): server-sent events for the admin pages,
//! read with `fetch()` and the session token in `X-ND-Authorization` (never `?jwt=`: `EventSource` cannot send the
//! header, which is the point).
//!
//! - First `serverInfo`, then `scanStatus` and `libraryUpdated` from scan control (`scan.rs`; `libraryUpdated` carries
//!   the library row's totals, which Navidrome's scans refresh: after missing files are deleted they are the last
//!   scan's, as `GET /library` shows them; `GET /system` counts live), `nowPlaying` when the
//!   number of things playing changes (looked at once a second, so at most one a second), `resourceChanged` after
//!   each admin write, `sessionRevoked` (then the stream ends) when the stream's user is deleted, demoted or has their
//!   password changed, `resync` when the stream fell behind and events were lost; a `: keepalive` comment after 20 s
//!   without anything else.
//! - Every 60 s the user is looked up again (there, still an admin, same `token_epoch`), and the session's time checked
//!   (a stream lives no longer than the session it opened with, renewed by its answer: `SessionTimeout`); otherwise
//!   `sessionRevoked` (`deleted`, `demoted`, `password_changed`, `expired`) and the end.
//! - At most 8 streams per user and 64 in all (429 `too_many_streams`). A client that does not read for 30 s is
//!   dropped; one that reads slowly loses events (bounded queues) and is told to `resync`.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use hyper::body::Frame;
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};
use tracing::debug;

use crate::db::Db;
use crate::library::playing::NowPlaying;
use crate::scan::{ScanController, ScanEvent};

pub const PER_USER_STREAMS: usize = 8;
pub const ALL_STREAMS: usize = 64;
const KEEPALIVE: Duration = Duration::from_secs(20);
const RECHECK: Duration = Duration::from_secs(60);
const NOW_PLAYING_EVERY: Duration = Duration::from_secs(1);
const SEND_WITHIN: Duration = Duration::from_secs(30);

/// What admin writes tell the streams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminEvent {
    /// `resourceChanged`.
    Resource { resource: &'static str, action: &'static str, id: Option<String> },
    /// `libraryUpdated` (a rename, missing files deleted).
    LibraryUpdated,
    /// `sessionRevoked` for this user's streams, which then end.
    SessionRevoked { user_id: String, reason: &'static str },
}

/// The admin events and the count of open streams.
pub struct Hub {
    events: broadcast::Sender<AdminEvent>,
    streams: Mutex<HashMap<String, usize>>,
    /// True once the server stops: every stream ends.
    closing: tokio::sync::watch::Sender<bool>,
}

impl Default for Hub {
    fn default() -> Self {
        Hub { events: broadcast::channel(64).0, streams: Mutex::new(HashMap::new()), closing: tokio::sync::watch::channel(false).0 }
    }
}

/// An open stream, counted until it is dropped.
pub struct Slot {
    hub: Arc<Hub>,
    user_id: String,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut streams = self.hub.streams.lock().expect("the streams lock");
        if let Some(n) = streams.get_mut(&self.user_id) {
            *n -= 1;
            if *n == 0 {
                streams.remove(&self.user_id);
            }
        }
    }
}

impl Hub {
    pub fn send(&self, event: AdminEvent) {
        let _ = self.events.send(event);
    }

    /// Ends every stream (the server is stopping).
    pub fn close(&self) {
        self.closing.send_replace(true);
    }

    /// A place for one more stream of the user's, None when the user or the server has as many as allowed.
    pub fn open(self: &Arc<Self>, user_id: &str) -> Option<Slot> {
        let mut streams = self.streams.lock().expect("the streams lock");
        let all: usize = streams.values().sum();
        let mine = streams.get(user_id).copied().unwrap_or(0);
        if all >= ALL_STREAMS || mine >= PER_USER_STREAMS {
            return None;
        }
        *streams.entry(user_id.to_string()).or_default() += 1;
        Some(Slot { hub: self.clone(), user_id: user_id.to_string() })
    }

    #[cfg(test)]
    fn open_count(&self) -> usize {
        self.streams.lock().unwrap().values().sum()
    }
}

/// Who the stream is for, as checked when it opened.
pub struct Watcher {
    pub user_id: String,
    pub token_epoch: i64,
    /// When the session the stream opened with (renewed by its answer) runs out (Unix seconds): the stream ends then.
    pub expires_at: i64,
}

/// What a stream reads from.
pub struct Sources {
    pub hub: Arc<Hub>,
    pub db: Arc<crate::db::Db>,
    pub scan: Option<Arc<dyn ScanController>>,
    pub now_playing: Option<Arc<NowPlaying>>,
    pub version: String,
    /// `SONUS_RETIRE_LEGACY_UI`, for the first word (`serverInfo`).
    pub legacy_retired: bool,
}

/// One server-sent event.
fn frame(event: &str, data: &Value) -> Bytes {
    Bytes::from(format!("event: {event}\ndata: {data}\n\n"))
}

/// The response body: what the stream's task sends.
pub struct EventBody(mpsc::Receiver<Bytes>);

impl hyper::body::Body for EventBody {
    type Data = Bytes;
    type Error = crate::gateway::BoxError;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        self.0.poll_recv(cx).map(|chunk| chunk.map(|data| Ok(Frame::data(data))))
    }
}

/// Opens a stream for `watcher`, holding `slot` until it ends.
pub fn stream(sources: Sources, watcher: Watcher, slot: Slot) -> EventBody {
    let (tx, rx) = mpsc::channel::<Bytes>(16);
    tokio::spawn(run(sources, watcher, slot, tx));
    EventBody(rx)
}

/// Sends one chunk; false when the client is gone or has not read for 30 s.
async fn put(tx: &mpsc::Sender<Bytes>, chunk: Bytes) -> bool {
    matches!(tokio::time::timeout(SEND_WITHIN, tx.send(chunk)).await, Ok(Ok(())))
}

fn library_updated(db: &Db) -> Option<Value> {
    super::library::library_update_json(db).ok()
}

/// Whether the user may still watch: the session not run out, the user there, an admin, the token's epoch.
fn still_admin(db: &Db, watcher: &Watcher) -> Option<&'static str> {
    if chrono::Utc::now().timestamp() >= watcher.expires_at {
        return Some("expired");
    }
    let row: Result<Option<(bool, i64)>, _> = db.read_blocking(|conn| {
        conn.query_row("SELECT is_admin, token_epoch FROM user WHERE id = ?1", [&watcher.user_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()
    });
    match row {
        Ok(None) => Some("deleted"),
        Ok(Some((false, _))) => Some("demoted"),
        Ok(Some((true, epoch))) if epoch != watcher.token_epoch => Some("password_changed"),
        // a database error is not a reason to end the stream: looked at again next time
        _ => None,
    }
}

async fn run(sources: Sources, watcher: Watcher, slot: Slot, tx: mpsc::Sender<Bytes>) {
    let _slot = slot;
    let mut admin_rx = sources.hub.events.subscribe();
    let mut closing = sources.hub.closing.subscribe();
    if *closing.borrow() {
        return;
    }
    let mut scan_rx = sources.scan.as_ref().map(|scan| scan.subscribe());
    let playing = |np: &Option<Arc<NowPlaying>>| np.as_ref().map(|n| n.len()).unwrap_or(0);
    let mut playing_count = playing(&sources.now_playing);

    let scan_status = match &sources.scan {
        Some(scan) => scan.status().await.ok().and_then(|s| serde_json::to_value(s).ok()).unwrap_or(Value::Null),
        None => Value::Null,
    };
    let info = json!({ "version": sources.version, "legacyRetired": sources.legacy_retired, "scan": scan_status, "nowPlayingCount": playing_count });
    if !put(&tx, frame("serverInfo", &info)).await {
        return;
    }

    let mut keepalive = tokio::time::interval_at(tokio::time::Instant::now() + KEEPALIVE, KEEPALIVE);
    let mut recheck = tokio::time::interval_at(tokio::time::Instant::now() + RECHECK, RECHECK);
    let mut playing_tick = tokio::time::interval_at(tokio::time::Instant::now() + NOW_PLAYING_EVERY, NOW_PLAYING_EVERY);
    loop {
        let chunk = tokio::select! {
            () = tx.closed() => return,
            // (the only change it ever makes is to true)
            _ = closing.changed() => return,
            event = admin_rx.recv() => match event {
                Ok(AdminEvent::Resource { resource, action, id }) => {
                    let mut data = json!({ "resource": resource, "action": action });
                    if let Some(id) = id {
                        data["id"] = json!(id);
                    }
                    frame("resourceChanged", &data)
                }
                Ok(AdminEvent::LibraryUpdated) => {
                    let db = sources.db.clone();
                    match tokio::task::spawn_blocking(move || library_updated(&db)).await.ok().flatten() {
                        Some(data) => frame("libraryUpdated", &data),
                        None => continue,
                    }
                }
                Ok(AdminEvent::SessionRevoked { user_id, reason }) => {
                    if user_id != watcher.user_id {
                        continue;
                    }
                    let _ = put(&tx, frame("sessionRevoked", &json!({ "reason": reason }))).await;
                    return;
                }
                Err(broadcast::error::RecvError::Lagged(_)) => frame("resync", &json!({ "reason": "lagged" })),
                Err(broadcast::error::RecvError::Closed) => return,
            },
            event = async { match scan_rx.as_mut() { Some(rx) => rx.recv().await, None => std::future::pending().await } } => match event {
                Ok(ScanEvent::Status(status)) => match serde_json::to_value(&status) {
                    Ok(data) => frame("scanStatus", &data),
                    Err(_) => continue,
                },
                Ok(ScanEvent::LibraryChanged { .. }) => {
                    let db = sources.db.clone();
                    match tokio::task::spawn_blocking(move || library_updated(&db)).await.ok().flatten() {
                        Some(data) => frame("libraryUpdated", &data),
                        None => continue,
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => frame("resync", &json!({ "reason": "lagged" })),
                Err(broadcast::error::RecvError::Closed) => {
                    scan_rx = None;
                    continue;
                }
            },
            _ = playing_tick.tick() => {
                let now = playing(&sources.now_playing);
                if now == playing_count {
                    continue;
                }
                playing_count = now;
                frame("nowPlaying", &json!({ "count": now }))
            }
            _ = recheck.tick() => {
                let db = sources.db.clone();
                let who = Watcher { user_id: watcher.user_id.clone(), token_epoch: watcher.token_epoch, expires_at: watcher.expires_at };
                match tokio::task::spawn_blocking(move || still_admin(&db, &who)).await.ok().flatten() {
                    Some(reason) => {
                        let _ = put(&tx, frame("sessionRevoked", &json!({ "reason": reason }))).await;
                        return;
                    }
                    None => continue,
                }
            }
            _ = keepalive.tick() => Bytes::from_static(b": keepalive\n\n"),
        };
        if !put(&tx, chunk).await {
            debug!(user = %watcher.user_id, "admin event stream closed");
            return;
        }
        // anything sent counts as a sign of life: the next keepalive is 20 s after it
        keepalive.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_are_capped_per_user_and_in_all() {
        let hub = Arc::new(Hub::default());
        let mine: Vec<Slot> = (0..PER_USER_STREAMS).map(|_| hub.open("u1").expect("a slot")).collect();
        assert!(hub.open("u1").is_none(), "a ninth for one user");
        let mut others: Vec<Slot> = Vec::new();
        for i in 0..(ALL_STREAMS - PER_USER_STREAMS) {
            others.push(hub.open(&format!("other-{}", i / PER_USER_STREAMS)).expect("a slot"));
        }
        assert!(hub.open("someone-new").is_none(), "the 65th");
        drop(mine);
        assert_eq!(hub.open_count(), ALL_STREAMS - PER_USER_STREAMS);
        assert!(hub.open("u1").is_some(), "closed streams give their places back");
    }

    #[test]
    fn a_stream_ends_when_its_session_does() {
        let dir = std::env::temp_dir().join(format!("sonus-events-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("navidrome.db");
        let conn = rusqlite::Connection::open(&file).unwrap();
        conn.execute_batch(
            "CREATE TABLE user (id TEXT PRIMARY KEY, is_admin BOOL NOT NULL, token_epoch INTEGER NOT NULL DEFAULT 0);
             INSERT INTO user VALUES ('admin', 1, 3), ('plain', 0, 0);",
        )
        .unwrap();
        drop(conn);
        let db = crate::db::Db::open(&file).unwrap();
        let later = chrono::Utc::now().timestamp() + 3600;
        let watcher = |user: &str, epoch: i64, expires_at: i64| Watcher { user_id: user.into(), token_epoch: epoch, expires_at };
        assert_eq!(still_admin(&db, &watcher("admin", 3, later)), None, "all is well");
        assert_eq!(still_admin(&db, &watcher("admin", 3, chrono::Utc::now().timestamp() - 1)), Some("expired"));
        assert_eq!(still_admin(&db, &watcher("admin", 2, later)), Some("password_changed"), "any newer epoch");
        assert_eq!(still_admin(&db, &watcher("plain", 0, later)), Some("demoted"));
        assert_eq!(still_admin(&db, &watcher("gone", 0, later)), Some("deleted"));
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn events_are_framed_as_server_sent_events() {
        assert_eq!(frame("scanStatus", &json!({ "scanning": true })), Bytes::from("event: scanStatus\ndata: {\"scanning\":true}\n\n"));
    }
}
