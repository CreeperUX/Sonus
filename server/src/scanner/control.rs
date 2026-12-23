//! Step 7e (`docs/scanner.md` §4.12, §5.3): phase 6's `ScanController` with the Rust scanner behind it, which the
//! server uses instead of `GoScanController` when `SONUS_SCANNER=rust` (off by default). `/sonus/v1/scan`, the admin
//! event stream, Subsonic's `startScan`/`getScanStatus` and the folder watcher all go through one instance.
//!
//! As Go's scan control (`scanner/controller.go`):
//! - one scan at a time: a second `start` is refused (`AlreadyRunning`, Go's `ErrAlreadyScanning`);
//! - `start` returns once the scan runs (Go's `startScan` waits until its status says so);
//! - the status while scanning counts the files and folders processed so far; when idle, the library's totals
//!   (`total_songs`, `total_folders`), the last scan's time (`library.last_scan_at`), type (`LastScanType`), duration
//!   (from `LastScanStartTime`) and error (`LastScanError`);
//! - `ANALYZE` marked pending before an effective full scan or a scan of a library never scanned
//!   (`write::AnalyzeMarks::Controller`).
//!
//! Beyond Go: a target that does not name a clean folder, or that Go's `LIKE` match would stretch to folders not under
//! it, is refused (`live::clean_target`, `live::check_targets`); a batch of the folder watcher that cannot start because
//! another scan began is kept for the next try.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::{Duration, Instant};

use rusqlite::OptionalExtension;
use tokio::sync::broadcast;
use tracing::{debug, error, info, warn};

use super::live::{self, Live, Refusal};
use super::watcher::{self, Handler, Seen, WatchOptions};
use super::write::{Progress, ScanReport};
use crate::db::Db;
use crate::scan::{BoxFuture, ScanController, ScanError, ScanEvent, ScanKind, ScanRequest, ScanStatus};

/// How often a running scan's status is sent to listeners.
const TICK: Duration = Duration::from_secs(1);

/// How long after the server has its scan control no scan starts: Navidrome's start-up reads whether a scan is in
/// progress (`runInitialScan`, whatever `Scanner.Enabled` says) as it starts, and a Rust scan begun before it did
/// would make it scan too.
pub const START_HOLD: Duration = Duration::from_secs(10);

/// The Rust scanner as scan control.
#[derive(Clone)]
pub struct RustScanController {
    inner: Arc<Inner>,
}

struct Inner {
    live: Live,
    /// The server's own connections, for the status.
    db: Arc<Db>,
    events: broadcast::Sender<ScanEvent>,
    running: AtomicBool,
    progress: Progress,
    current: Mutex<Option<Current>>,
    /// Warnings of the scan running, else of the last one.
    warnings: AtomicU64,
    /// Stops the folder watcher.
    stop: AtomicBool,
    /// No scan starts before this (`hold`).
    not_before: Mutex<Option<Instant>>,
    /// Go's `scanMaintenanceMux`: held by a scan while it runs, and by work on the database that must not meet one.
    maintenance: Mutex<()>,
    /// Why scans are refused, as the status says it now (`Live::refusal`).
    refused: Mutex<Option<String>>,
}

/// The scan running.
#[derive(Debug, Clone, Copy)]
struct Current {
    kind: ScanKind,
    selective: bool,
    started: Instant,
}

/// What the database says of the last scan.
struct Stored {
    songs: u64,
    folders: u64,
    /// `library.last_scan_at` as stored (Go's text), the most recent of the libraries; None: never scanned.
    last_scan: Option<String>,
    scan_type: String,
    started: String,
    error: String,
}

impl RustScanController {
    pub fn new(live: Live, db: Arc<Db>) -> RustScanController {
        let (events, _) = broadcast::channel(32);
        RustScanController {
            inner: Arc::new(Inner {
                live,
                db,
                events,
                running: AtomicBool::new(false),
                progress: Progress::default(),
                current: Mutex::new(None),
                warnings: AtomicU64::new(0),
                stop: AtomicBool::new(false),
                not_before: Mutex::new(None),
                maintenance: Mutex::new(()),
                refused: Mutex::new(None),
            }),
        }
    }

    /// Starts the folder watcher on the library (decision 3: on unless `Scanner.WatcherWait` is 0), in a thread of its
    /// own; it runs until `stop_watcher`.
    pub fn start_watcher(&self) -> Result<(), String> {
        let cfg = self.inner.live.cfg().clone();
        if cfg.watcher_wait().is_zero() {
            info!("the folder watcher is off (Scanner.WatcherWait is 0)");
            return Ok(());
        }
        let inner = self.inner.clone();
        std::thread::Builder::new()
            .name("folder watcher".into())
            .spawn(move || {
                let library = match inner.live.open() {
                    Ok((_, library)) => library,
                    Err(e) => return error!("the folder watcher could not start: {e}"),
                };
                let mut hook = Hook { inner: inner.clone(), library_id: library.id };
                let opts = WatchOptions { root: &library.music, cfg: &cfg, stop: &inner.stop, until: None };
                match watcher::watch(&opts, &mut hook) {
                    Ok(report) => info!(batches = report.batches, changes = report.changes, "the folder watcher stopped"),
                    Err(e) => error!("the folder watcher stopped: {e}"),
                }
            })
            .map_err(|e| format!("start the folder watcher: {e}"))?;
        Ok(())
    }

    /// No scan starts for `how_long` (`START_HOLD` once Navidrome is up): one asked for meanwhile is refused as
    /// unavailable, a watcher's batch waits.
    pub fn hold(&self, how_long: Duration) {
        *self.inner.not_before.lock().expect("the hold's lock") = Some(Instant::now() + how_long);
    }

    /// Stops the folder watcher (within a quarter of a second).
    pub fn stop_watcher(&self) {
        self.inner.stop.store(true, Ordering::Relaxed);
    }

    /// Starts a scan from a thread that is not the runtime's (the watcher's, start-up's): `start` without the future.
    pub fn start_blocking(&self, request: ScanRequest) -> Result<ScanStatus, ScanError> {
        self.inner.begin(request)
    }

    /// Why no scan may begin now, if there is a reason (`Live::refusal`). Blocking.
    pub fn refusal(&self) -> Result<Option<Refusal>, ScanError> {
        self.inner.refusal()
    }

    /// Whether a scan runs now.
    pub fn scanning(&self) -> bool {
        self.inner.running.load(Ordering::Relaxed)
    }

    /// Go's `LockForMaintenance`: does `work` when no scan runs; one asked for meanwhile begins after it. None: a scan runs.
    pub fn outside_scan<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
        let _alone = match self.inner.maintenance.try_lock() {
            Ok(alone) => alone,
            Err(TryLockError::Poisoned(alone)) => alone.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        (!self.inner.running.load(Ordering::Acquire)).then(work)
    }
}

impl ScanController for RustScanController {
    fn status(&self) -> BoxFuture<'_, Result<ScanStatus, ScanError>> {
        let inner = self.inner.clone();
        Box::pin(
            async move { tokio::task::spawn_blocking(move || inner.status()).await.map_err(|_| ScanError::Internal("the status task did not finish".into()))? },
        )
    }

    fn start(&self, request: ScanRequest) -> BoxFuture<'_, Result<ScanStatus, ScanError>> {
        let inner = self.inner.clone();
        Box::pin(
            async move { tokio::task::spawn_blocking(move || inner.begin(request)).await.map_err(|_| ScanError::Internal("the scan did not start".into()))? },
        )
    }

    fn subscribe(&self) -> broadcast::Receiver<ScanEvent> {
        self.inner.events.subscribe()
    }
}

impl Inner {
    /// `ScanFolders` up to the scan's start: the request checked, the scan started in a thread of its own.
    fn begin(self: &Arc<Self>, request: ScanRequest) -> Result<ScanStatus, ScanError> {
        if self.not_before.lock().expect("the hold's lock").is_some_and(|at| Instant::now() < at) {
            return Err(ScanError::Unavailable("the server is starting: scans begin a few seconds after Navidrome".into()));
        }
        let library_id = self.library_id()?;
        if let Some(other) = request.targets.iter().find(|t| t.library_id != library_id) {
            return Err(ScanError::UnknownLibrary(other.library_id));
        }
        // Go's `scanFolders`: an absolute folder inside the library is made relative to it (`libraryRelativePath`), and
        // an empty one is the root, `"."` (a selective scan still: the Subsonic special case that makes the one
        // library's root a whole scan is `startScan`'s alone, `library::scanning::start`)
        let mut targets: Vec<String> = Vec::new();
        if !request.targets.is_empty() {
            let library_path: String = self
                .db
                .read_blocking(move |conn| conn.query_row("SELECT path FROM library WHERE id = ?1", [library_id], |r| r.get(0)))
                .map_err(|e| ScanError::Internal(e.to_string()))?;
            for t in &request.targets {
                let relative = live::library_relative_path(&library_path, &t.folder_path);
                let folder = if relative.is_empty() { ".".to_string() } else { live::clean_target(&relative).map_err(ScanError::InvalidTarget)? };
                if !targets.contains(&folder) {
                    targets.push(folder);
                }
            }
            let checked = targets.clone();
            self.db
                .read_blocking(move |conn| Ok(live::check_targets(conn, library_id, &checked)))
                .map_err(|e| ScanError::Internal(e.to_string()))?
                .map_err(ScanError::InvalidTarget)?;
        }
        // a quick scan resumes an interrupted full one as full (EffectiveFullScan): its status says so from the start
        let resumes_full: bool = self
            .db
            .read_blocking(|conn| conn.query_row("SELECT coalesce(max(full_scan_in_progress), 0) FROM library", [], |r| r.get::<_, i64>(0)))
            .map_err(|e| ScanError::Internal(e.to_string()))?
            != 0;
        // (a scan that runs has its own answer, below)
        if !self.running.load(Ordering::Relaxed) {
            if let Some(refusal) = self.refusal()? {
                return Err(ScanError::Refused(refusal.why));
            }
        }
        if self.running.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return Err(ScanError::AlreadyRunning);
        }
        let full = request.kind == ScanKind::Full;
        let kind = if resumes_full { ScanKind::Full } else { request.kind };
        self.progress.reset();
        self.warnings.store(0, Ordering::Relaxed);
        *self.current.lock().expect("the scan's lock") = Some(Current { kind, selective: !targets.is_empty(), started: Instant::now() });
        info!(by = request.requested_by.as_deref().unwrap_or("the server"), full, targets = targets.len(), "scan started");
        let inner = self.clone();
        let spawned = std::thread::Builder::new().name("scan".into()).spawn(move || inner.run(full, targets, library_id));
        if let Err(e) = spawned {
            self.finish();
            return Err(ScanError::Internal(format!("start the scan: {e}")));
        }
        let status = self.status()?;
        let _ = self.events.send(ScanEvent::Status(status.clone()));
        Ok(status)
    }

    /// The scan, then what follows it: the error recorded, the final status and the library's change sent, the log;
    /// and only then is scan control free again (Go releases its lock after its last status), whatever happens.
    fn run(self: Arc<Self>, full: bool, targets: Vec<String>, library_id: i64) {
        let release = Release(self.clone());
        // (waits for maintenance that began just before this scan was asked for; dropped before `release`)
        let alone = self.maintenance.lock().unwrap_or_else(|e| e.into_inner());
        // this scan's own ticker: it stops with this scan, not with whichever runs next
        let stop_ticker = Arc::new(AtomicBool::new(false));
        let ticker = {
            let (inner, stop) = (self.clone(), stop_ticker.clone());
            std::thread::Builder::new()
                .name("scan status".into())
                .spawn(move || {
                    let mut last: Option<ScanStatus> = None;
                    loop {
                        std::thread::sleep(TICK);
                        if stop.load(Ordering::Relaxed) {
                            return;
                        }
                        if let Ok(status) = inner.status() {
                            if last.as_ref().is_none_or(|l| l.count != status.count || l.folder_count != status.folder_count || l.phase != status.phase) {
                                let _ = inner.events.send(ScanEvent::Status(status.clone()));
                                last = Some(status);
                            }
                        }
                    }
                })
                .ok()
        };
        let started = Instant::now();
        // a panic in the scan ends it as an error
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.live.scan(full, &targets, &self.progress)))
            .unwrap_or_else(|_| Err("the scan stopped on an internal error (a panic)".to_string()));
        stop_ticker.store(true, Ordering::Relaxed);
        if let Some(ticker) = ticker {
            let _ = ticker.join();
        }
        let changed = match &result {
            Ok(report) => {
                self.warnings.store(report.warnings.len() as u64, Ordering::Relaxed);
                log_report(report, started.elapsed());
                report.changes_detected
            }
            Err(e) => {
                error!("scan failed: {e}");
                // Go stores every scan error for the status (`LastScanError`); one before the scan's own steps too
                let message = e.clone();
                let stored = self.db.write_blocking(move |tx| {
                    tx.execute("INSERT INTO property (id, value) VALUES ('LastScanError', ?1) ON CONFLICT(id) DO UPDATE SET value = excluded.value", [&message])
                        .map(|_| ())
                });
                if let Err(e) = stored {
                    warn!("the scan's error could not be stored: {e}");
                }
                false
            }
        };
        // Go's order: the refresh first (`RefreshResource`), then the final status with the totals
        if changed {
            let _ = self.events.send(ScanEvent::LibraryChanged { library_ids: vec![library_id] });
        }
        match self.status_of(false) {
            Ok(status) => {
                let _ = self.events.send(ScanEvent::Status(status));
            }
            Err(e) => warn!("the status after a scan: {e}"),
        }
        drop(alone);
        drop(release);
    }

    /// `Live::refusal`. Whoever asked, the status says it from then on, as the last scan's error, until the reason is gone:
    /// a folder watcher's or a signal's scan has nobody else to tell. Said once, not at every try.
    fn refusal(&self) -> Result<Option<Refusal>, ScanError> {
        let refusal =
            self.db.read_blocking(|conn| Ok(self.live.refusal(conn))).map_err(|e| ScanError::Internal(e.to_string()))?.map_err(ScanError::Internal)?;
        let why = refusal.as_ref().map(|refusal| refusal.why.clone());
        let before = {
            let mut refused = self.refused.lock().unwrap_or_else(|e| e.into_inner());
            if *refused == why {
                return Ok(refusal);
            }
            std::mem::replace(&mut *refused, why.clone())
        };
        let noted = self.db.write_blocking(|tx| match &why {
            Some(why) => {
                tx.execute("INSERT INTO property (id, value) VALUES ('LastScanError', ?1) ON CONFLICT(id) DO UPDATE SET value = excluded.value", [why])
            }
            // (not another error, of a scan since)
            None => tx.execute("UPDATE property SET value = '' WHERE id = 'LastScanError' AND value = ?1", [&before]),
        });
        match &why {
            Some(why) => error!("{why}"),
            None => info!("the music is there again: scans may begin"),
        }
        if let Err(e) = noted {
            warn!("why nothing is scanned could not be stored for the status: {e}");
        }
        if let Ok(status) = self.status() {
            let _ = self.events.send(ScanEvent::Status(status));
        }
        Ok(refusal)
    }

    fn finish(&self) {
        *self.current.lock().expect("the scan's lock") = None;
        self.running.store(false, Ordering::Release);
    }
}

/// Frees scan control when dropped: at the end of a scan's thread, a panic outside the scan included.
struct Release(Arc<Inner>);

impl Drop for Release {
    fn drop(&mut self) {
        self.0.finish();
    }
}

impl Inner {
    fn library_id(&self) -> Result<i64, ScanError> {
        let ids = self
            .db
            .read_blocking(|conn| {
                let mut statement = conn.prepare("SELECT id FROM library ORDER BY id")?;
                let rows = statement.query_map([], |r| r.get::<_, i64>(0))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(|e| ScanError::Internal(e.to_string()))?;
        match ids.as_slice() {
            [id] => Ok(*id),
            _ => Err(ScanError::Unavailable(format!("the database has {} libraries; the Sonus scanner supports exactly one", ids.len()))),
        }
    }

    /// Go's `controller.Status`.
    fn status(&self) -> Result<ScanStatus, ScanError> {
        self.status_of(self.running.load(Ordering::Relaxed))
    }

    /// The status as of a scan running or not (a scan that has just ended sends its last status as idle, before scan
    /// control is free again).
    fn status_of(&self, running: bool) -> Result<ScanStatus, ScanError> {
        let stored = self.db.read_blocking(read_stored).map_err(|e| ScanError::Internal(e.to_string()))?;
        let current = if running { *self.current.lock().expect("the scan's lock") } else { None };
        let last_scan = stored.last_scan.as_deref().and_then(crate::gotime::stored_to_json);
        let error = Some(stored.error.clone()).filter(|e| !e.is_empty());
        let warnings = self.warnings.load(Ordering::Relaxed);
        if let Some(current) = current {
            let phase = Some(self.progress.phase()).filter(|p| !p.is_empty()).map(str::to_string);
            return Ok(ScanStatus {
                scanning: true,
                count: self.progress.files.load(Ordering::Relaxed),
                folder_count: self.progress.folders.load(Ordering::Relaxed),
                last_scan,
                scan_type: Some(current.kind),
                selective: current.selective,
                elapsed_ms: current.started.elapsed().as_millis() as u64,
                exact_elapsed_nanos: i64::try_from(current.started.elapsed().as_nanos()).ok(),
                phase,
                warnings,
                error,
            });
        }
        let (kind, selective) = match stored.scan_type.strip_suffix("-selective") {
            Some(kind) => (kind, true),
            None => (stored.scan_type.as_str(), false),
        };
        let scan_type = match kind {
            "full" => Some(ScanKind::Full),
            "quick" => Some(ScanKind::Quick),
            _ => None,
        };
        // `getScanInfo`: when idle, from the last scan's start to the library's last scan time, signed and in
        // nanoseconds as Go's `time.Duration` (a start after the last scan time is negative); 0 without either
        let elapsed_nanos = match (crate::gotime::parse(&stored.started), stored.last_scan.as_deref().and_then(crate::gotime::parse)) {
            (Some(start), Some(end)) => (end - start).num_nanoseconds().unwrap_or(0),
            _ => 0,
        };
        let elapsed_ms = elapsed_nanos.max(0) as u64 / 1_000_000;
        Ok(ScanStatus {
            scanning: false,
            count: stored.songs,
            folder_count: stored.folders,
            last_scan,
            scan_type,
            selective,
            elapsed_ms,
            exact_elapsed_nanos: Some(elapsed_nanos),
            phase: None,
            warnings,
            error,
        })
    }
}

fn read_stored(conn: &rusqlite::Connection) -> rusqlite::Result<Stored> {
    let (songs, folders): (i64, i64) =
        conn.query_row("SELECT coalesce(sum(total_songs), 0), coalesce(sum(total_folders), 0) FROM library", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let last: Option<String> = conn.query_row("SELECT last_scan_at FROM library ORDER BY last_scan_at DESC LIMIT 1", [], |r| r.get(0)).optional()?.flatten();
    let property = |key: &str| -> rusqlite::Result<String> {
        conn.query_row("SELECT value FROM property WHERE id = ?1", [key], |r| r.get::<_, String>(0)).optional().map(Option::unwrap_or_default)
    };
    let never = |t: &str| t.is_empty() || t.starts_with("0000-00-00") || t.starts_with("0001-01-01");
    Ok(Stored {
        songs: songs.max(0) as u64,
        folders: folders.max(0) as u64,
        last_scan: last.filter(|t| !never(t)),
        scan_type: property("LastScanType")?,
        started: property("LastScanStartTime")?,
        error: property("LastScanError")?,
    })
}

fn log_report(report: &ScanReport, took: Duration) {
    info!(
        scan_type = %report.scan_type,
        changes = report.changes_detected,
        folders = report.folders_scanned,
        inserted = report.tracks_inserted,
        updated = report.tracks_updated,
        missing = report.tracks_marked_missing,
        failed = report.failed_files.len(),
        playlists = report.playlists.refreshed,
        ms = took.as_millis() as u64,
        "scan finished"
    );
    for (path, why) in report.failed_files.iter().take(20) {
        warn!(path, why, "a file could not be read");
    }
    for w in report.warnings.iter().take(20) {
        debug!(warning = %w, "scan warning");
    }
    for d in report.differs_from_go.iter().take(20) {
        warn!(what = %d, "this scan's result may not be Go's");
    }
}

/// The folder watcher's hook into scan control.
struct Hook {
    inner: Arc<Inner>,
    library_id: i64,
}

impl Handler for Hook {
    fn started(&mut self) {
        info!("the folder watcher started");
    }

    fn seen(&mut self, seen: &Seen) {
        debug!(kind = %seen.kind, path = %seen.path.display(), decision = ?seen.decision, "watcher");
    }

    fn error(&mut self, message: &str) {
        warn!("folder watcher: {message}");
    }

    fn scanning(&mut self) -> bool {
        self.inner.running.load(Ordering::Relaxed)
    }

    fn scan(&mut self, folders: Vec<String>) -> Result<(), Vec<String>> {
        let targets = folders.iter().map(|f| crate::scan::ScanTarget { library_id: self.library_id, folder_path: f.clone() }).collect();
        match self.inner.begin(ScanRequest { kind: ScanKind::Quick, targets, requested_by: None }) {
            Ok(_) => Ok(()),
            Err(ScanError::AlreadyRunning | ScanError::Unavailable(_) | ScanError::Refused(_)) => Err(folders),
            // a folder that cannot be a target as it is written (a name Go's LIKE would stretch, a backslash): the
            // whole library then, whose quick scan matches no folder by name
            Err(ScanError::InvalidTarget(why)) => {
                warn!("the folder watcher scans the whole library: {why}");
                match self.inner.begin(ScanRequest { kind: ScanKind::Quick, targets: Vec::new(), requested_by: None }) {
                    Ok(_) => Ok(()),
                    Err(ScanError::AlreadyRunning | ScanError::Refused(_)) => Err(folders),
                    Err(e) => {
                        warn!("the folder watcher's scan did not start: {e}");
                        Ok(())
                    }
                }
            }
            Err(e) => {
                warn!("the folder watcher's scan did not start: {e}");
                Ok(())
            }
        }
    }

    fn deferred(&mut self, retry_in: Duration) {
        debug!(retry_in_ms = retry_in.as_millis() as u64, "the folder watcher waits for the scan running");
    }
}
