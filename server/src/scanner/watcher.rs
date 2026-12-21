//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! Step 7d's folder watcher (decision 3: on by default; `docs/scanner.md` §4.11): Navidrome's `scanner/watcher.go`
//! and its local storage's `Start` (`core/storage/local/watcher.go`), so that the Rust scanner learns of new music the
//! way the frozen Go does now.
//!
//! - **Events**: the whole library, recursively (`notify`: inotify on Linux, one watch per folder, a folder created or
//!   moved in watched as it appears). Go asks for `All | InModify | InAttrib`: creates, removes, writes, renames and
//!   attribute changes. `notify` also reports opens and closes (`Access`), which Go does not ask for: they are dropped
//!   here, or every track played and every file a scan reads would start another scan. Symbolic links are not followed
//!   (Go's `notify` does not follow them either).
//! - **Each changed path** ([`decide`]): made library-relative; ignored when Go's `isIgnoredPath` ignores it (inside
//!   an ignored or hidden folder, a hidden media file, `.DS_Store`, an ignored name) or a `.ndignore` on the way does;
//!   else the folder to scan is the path itself when it is a folder, else the nearest folder above it that exists
//!   (`resolveFolderPath`; `""` the library's root), unless a `.ndignore` ignores that folder.
//! - **Batches** ([`Debouncer`]): each change starts the wait (`Scanner.WatcherWait`, 5 s) again; when it ends with no
//!   new change, the folders gathered so far are scanned together (Go's `ScanFolders(ctx, false, targets)`: a quick,
//!   selective scan; the whole library when `DevSelectiveWatcher` is off). When a scan is running then, the batch
//!   waits three times the wait and asks again; so does a batch whose scan could not start because another began
//!   meanwhile (Go drops that one). The `.ndignore` files are read once per batch, never through a link.
//! - **One thing Go does not do**: when the kernel's queue overflowed (inotify's `IN_Q_OVERFLOW`, `notify`'s rescan
//!   flag), changes were lost, so the whole library is queued (a quick scan, which reads again only the folders that
//!   changed), and the library is watched again (the folders made meanwhile have no watch yet). Go drops that notice:
//!   those changes wait for the next start or a manual scan. The opens and closes `notify` asks for pass through that
//!   queue too before they are dropped; a scan that is running when changes were lost puts the batch off as usual, so
//!   a scan's own reads cannot start scan after scan.
//!
//! Nothing in the server runs this yet: step 7e starts it with the Rust scanner (its `ScanController`). Until then
//! `sonus-server watch` (`watchcmd`) runs it on its own.

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime};

use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use super::config::ScannerConfig;
use super::walk;

/// How often the watcher looks at its stop flag while nothing happens.
const POLL: Duration = Duration::from_millis(250);
/// Events waiting for the loop at most; more are lost, and taken as lost changes.
const QUEUE: usize = 4096;

/// What one changed path asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Scan this folder: library-relative, `/`-separated, `""` the library's root (Go's `ScanTarget.FolderPath`).
    Scan(String),
    /// Nothing; why.
    Ignore(&'static str),
}

/// Go's `processLibraryEvents` for one changed path (absolute, under `root`, the watched library folder); `ndignore`
/// holds the `.ndignore` files read in this batch.
pub fn decide(root: &Path, changed: &Path, cfg: &ScannerConfig, ndignore: &mut walk::NdignoreCache) -> Decision {
    let Some(rel) = library_relative(root, changed) else {
        return Decision::Ignore("outside the library");
    };
    if is_ignored_path(&rel, cfg.ignore_dot_folders) {
        return Decision::Ignore("an ignored name");
    }
    // before the path is resolved: a deleted folder that a .ndignore names must not become a scan of its parent
    if ndignore.ignores(root, &rel) {
        return Decision::Ignore("a .ndignore");
    }
    let folder = resolve_folder_path(root, &rel);
    if folder != rel && ndignore.ignores(root, &folder) {
        return Decision::Ignore("a .ndignore (of its folder)");
    }
    Decision::Scan(folder)
}

/// `filepath.Rel(library, changed)` for a path inside the library, `/`-separated (`"."` the library itself). A part
/// that is not UTF-8 ends the path there: the change is then taken as one in the folder above it (a scan target is
/// text, and Go's would not name that file either).
fn library_relative(root: &Path, changed: &Path) -> Option<String> {
    let rest = changed.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for c in rest.components() {
        match c {
            Component::Normal(p) => match p.to_str() {
                Some(p) => parts.push(p),
                None => break,
            },
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(if parts.is_empty() { ".".to_string() } else { parts.join("/") })
}

/// Go's `isIgnoredPath`.
fn is_ignored_path(rel: &str, ignore_dot_folders: bool) -> bool {
    let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
    // anything inside an ignored folder (a hidden one, or a system folder such as `@eaDir`): the scan skips it
    if dir.split('/').any(|part| !part.is_empty() && walk::is_ignored_entry(part, true, ignore_dot_folders)) {
        return true;
    }
    if walk::is_audio_file(name) || walk::is_valid_playlist(name) || walk::is_image_file(name) {
        // a media file is not ignored, unless it is hidden (".x.mp3"): the scan skips those
        return walk::is_dot_entry(name);
    }
    if name == ".DS_Store" {
        return true;
    }
    // a deletion cannot be told from a change, so the path is taken as a folder (a file of another kind the scan
    // ignores anyway)
    walk::is_ignored_entry(name, true, ignore_dot_folders)
}

/// Go's `resolveFolderPath`: the path when it is a folder, else the nearest folder above it that exists (`""` the
/// library's root).
fn resolve_folder_path(root: &Path, rel: &str) -> String {
    let mut folder = rel;
    loop {
        if folder.is_empty() || folder == "." {
            return String::new();
        }
        if fs::metadata(root.join(folder)).is_ok_and(|m| m.is_dir()) {
            return folder.to_string();
        }
        match folder.rfind('/') {
            Some(i) => folder = &folder[..i],
            None => return String::new(),
        }
    }
}

/// Go's scan trigger (`watcher.Run`): the folders gathered since the last batch, and when to scan them.
#[derive(Debug)]
pub struct Debouncer {
    wait: Duration,
    due: Option<Instant>,
    /// In the order they first changed.
    folders: Vec<String>,
    queued: HashSet<String>,
}

impl Debouncer {
    pub fn new(wait: Duration) -> Self {
        Self { wait, due: None, folders: Vec::new(), queued: HashSet::new() }
    }

    /// A change asks for `folder`: the wait starts again (each change restarts it, one for a folder already in the
    /// batch too). Returns whether the folder is new to the batch.
    pub fn add(&mut self, folder: String, now: Instant) -> bool {
        self.due = Some(now + self.wait);
        if !self.queued.insert(folder.clone()) {
            return false;
        }
        self.folders.push(folder);
        true
    }

    /// A batch that could not be scanned (a scan began meanwhile) comes back: it waits three times the wait, with the
    /// folders changed since.
    pub fn put_back(&mut self, folders: Vec<String>, now: Instant) {
        for folder in folders {
            if self.queued.insert(folder.clone()) {
                self.folders.push(folder);
            }
        }
        self.due = Some(now + self.wait * 3);
    }

    /// When the batch is due (none while nothing waits).
    pub fn due(&self) -> Option<Instant> {
        self.due
    }

    /// The wait ended: the folders to scan, in the order they first changed; or `None` when a scan is running, and
    /// the batch then waits three times the wait (changes meanwhile restart the usual wait).
    pub fn fire(&mut self, now: Instant, scanning: bool) -> Option<Vec<String>> {
        if scanning {
            self.due = Some(now + self.wait * 3);
            return None;
        }
        self.due = None;
        self.queued.clear();
        Some(std::mem::take(&mut self.folders))
    }
}

/// One change as the watcher saw it.
#[derive(Debug, Clone)]
pub struct Seen {
    pub at: SystemTime,
    /// The kind of event (`notify`'s, e.g. `Create(File)`, `Modify(Name(To))`; `Rescan` for changes the kernel lost).
    pub kind: String,
    /// The path as the kernel reported it (absolute).
    pub path: PathBuf,
    pub decision: Decision,
}

/// What the watcher hands on.
pub trait Handler {
    /// The library is watched: changes from now on are seen.
    fn started(&mut self) {}
    /// A change (every one but opens and closes).
    fn seen(&mut self, _seen: &Seen) {}
    /// An error from the watch (e.g. inotify's limit of watches reached, `fs.inotify.max_user_watches`).
    fn error(&mut self, _message: &str) {}
    /// Whether a scan is running now (Go's `scanner.Status().Scanning`).
    fn scanning(&mut self) -> bool;
    /// A batch is due: scan these folders (library-relative, `""` the root), or the whole library when `folders` is
    /// empty (`DevSelectiveWatcher` off). The watcher waits for this to return: a server starts the scan and returns.
    /// `Err` gives the folders back when the scan could not start because another one began since `scanning` said
    /// none ran: they wait for the next try (Go drops them, `ErrAlreadyScanning`).
    fn scan(&mut self, folders: Vec<String>) -> Result<(), Vec<String>>;
    /// A batch was due while a scan was running: it waits `retry_in`.
    fn deferred(&mut self, _retry_in: Duration) {}
}

/// Where and how long to watch.
pub struct WatchOptions<'a> {
    /// The library's folder, as the events are to name it.
    pub root: &'a Path,
    pub cfg: &'a ScannerConfig,
    /// Set to stop the watcher (looked at every quarter of a second at the latest).
    pub stop: &'a AtomicBool,
    /// Stop at this time.
    pub until: Option<Instant>,
}

/// What a watch saw.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WatchReport {
    /// Changed paths seen (a rename counts its paths).
    pub changes: u64,
    /// Of those, the ignored ones.
    pub ignored: u64,
    /// Opens and closes dropped (Go does not ask for them).
    pub access_dropped: u64,
    /// Times the kernel lost changes (the whole library queued).
    pub rescans: u64,
    pub batches: u64,
    /// Batches put off because a scan was running.
    pub deferred: u64,
}

/// Watches the library until `stop` is set or `until` passes, handing each batch to `handler`. Refused when
/// `Scanner.WatcherWait` is 0 (Go's watcher is off then).
pub fn watch(opts: &WatchOptions<'_>, handler: &mut dyn Handler) -> Result<WatchReport, String> {
    let wait = opts.cfg.watcher_wait();
    if wait.is_zero() {
        return Err("Scanner.WatcherWait is 0: the folder watcher is off".to_string());
    }
    // a bounded queue: while a long batch keeps the loop away, events do not pile up; when it is full, they are lost as
    // the kernel's overflowing queue loses them, and so treated: the whole library queued, watched again
    let (tx, rx) = mpsc::sync_channel::<notify::Result<Event>>(QUEUE);
    let overflowed = Arc::new(AtomicBool::new(false));
    let lost = overflowed.clone();
    let access = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let accessed = access.clone();
    let handle_event = move |event: notify::Result<Event>| {
        // opens and closes (a scan's own reads, a track played) never take a place in the queue
        if let Ok(e) = &event {
            if matches!(e.kind, EventKind::Access(_)) && !e.need_rescan() {
                accessed.fetch_add(1, Ordering::Relaxed);
                return;
            }
        }
        if tx.try_send(event).is_err() {
            lost.store(true, Ordering::Relaxed);
        }
    };
    let mut watcher = RecommendedWatcher::new(handle_event, Config::default().with_follow_symlinks(false)).map_err(|e| format!("starting the watcher: {e}"))?;
    watcher.watch(opts.root, RecursiveMode::Recursive).map_err(|e| format!("watching {}: {e}", opts.root.display()))?;
    handler.started();
    let mut debouncer = Debouncer::new(wait);
    let mut report = WatchReport::default();
    let mut ndignore = walk::NdignoreCache::default();
    loop {
        let now = Instant::now();
        if opts.stop.load(Ordering::Relaxed) || opts.until.is_some_and(|u| now >= u) {
            break;
        }
        if overflowed.swap(false, Ordering::Relaxed) {
            lost_changes(opts, &mut debouncer, &mut report, handler);
            if let Err(e) = watcher.watch(opts.root, RecursiveMode::Recursive) {
                handler.error(&format!("watching {} again after lost changes: {e}", opts.root.display()));
            }
        }
        if debouncer.due().is_some_and(|d| now >= d) {
            match debouncer.fire(now, handler.scanning()) {
                Some(folders) => {
                    report.batches += 1;
                    // the next batch reads the .ndignore files again
                    ndignore.clear();
                    let selective = opts.cfg.dev_selective_watcher;
                    if let Err(back) = handler.scan(if selective { folders } else { Vec::new() }) {
                        report.deferred += 1;
                        debouncer.put_back(back, now);
                        if !selective {
                            // the whole library: kept waiting as the root
                            debouncer.put_back(vec![String::new()], now);
                        }
                        handler.deferred(wait * 3);
                    }
                }
                None => {
                    report.deferred += 1;
                    handler.deferred(wait * 3);
                }
            }
            continue;
        }
        let timeout = [debouncer.due(), opts.until].into_iter().flatten().fold(POLL, |t, at| t.min(at.saturating_duration_since(now)));
        match rx.recv_timeout(timeout) {
            Ok(Ok(event)) => {
                // changes were lost: so were the folders made meanwhile, which have no watch yet; watching the library
                // again adds them (inotify keeps the watches it has)
                if take(event, opts, &mut debouncer, &mut report, &mut ndignore, handler) {
                    if let Err(e) = watcher.watch(opts.root, RecursiveMode::Recursive) {
                        handler.error(&format!("watching {} again after lost changes: {e}", opts.root.display()));
                    }
                }
            }
            Ok(Err(e)) => handler.error(&e.to_string()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err("the watch ended on its own".to_string()),
        }
    }
    drop(watcher);
    report.access_dropped += access.load(Ordering::Relaxed);
    Ok(report)
}

/// Changes were lost (the kernel's queue, or this watcher's): the whole library is queued.
fn lost_changes(opts: &WatchOptions<'_>, debouncer: &mut Debouncer, report: &mut WatchReport, handler: &mut dyn Handler) {
    report.rescans += 1;
    debouncer.add(String::new(), Instant::now());
    let seen = Seen { at: SystemTime::now(), kind: "Rescan".to_string(), path: opts.root.to_path_buf(), decision: Decision::Scan(String::new()) };
    handler.seen(&seen);
}

/// One event into the batch. Returns whether the kernel lost changes.
fn take(
    event: Event,
    opts: &WatchOptions<'_>,
    debouncer: &mut Debouncer,
    report: &mut WatchReport,
    ndignore: &mut walk::NdignoreCache,
    handler: &mut dyn Handler,
) -> bool {
    if event.need_rescan() {
        lost_changes(opts, debouncer, report, handler);
        return true;
    }
    if matches!(event.kind, EventKind::Access(_)) {
        report.access_dropped += 1;
        return false;
    }
    let kind = format!("{:?}", event.kind);
    for path in event.paths {
        report.changes += 1;
        let decision = decide(opts.root, &path, opts.cfg, ndignore);
        match &decision {
            Decision::Scan(folder) => {
                debouncer.add(folder.clone(), Instant::now());
            }
            Decision::Ignore(_) => report.ignored += 1,
        }
        handler.seen(&Seen { at: SystemTime::now(), kind: kind.clone(), path, decision });
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_paths_as_go_ignores_them() {
        // a media file, a playlist, an image: only a hidden one is ignored
        for (p, ignored) in [
            ("A/01.mp3", false),
            ("A/.01.mp3", true),
            ("A/list.M3U8", false),
            ("A/.list.nsp", true),
            ("A/cover.jpg", false),
            ("A/.cover.jpg", true),
            ("A/x.dff", false),
            // anything inside an ignored or hidden folder
            ("A/@eaDir/01.mp3", true),
            ("A/.hidden/01.mp3", true),
            ("lost+found/x", true),
            ("A/@EADIR/x", true),
            // other names are taken as folders
            ("A/.DS_Store", true),
            ("A/.hidden", true),
            ("A/@eaDir", true),
            ("A/notes.txt", false),
            ("A/...Album", false),
            ("A/..x.mp3", false),
            (".", false),
        ] {
            assert_eq!(is_ignored_path(p, true), ignored, "{p}");
        }
        // Scanner.IgnoreDotFolders off: hidden folders count, hidden files still do not
        assert!(!is_ignored_path("A/.hidden/01.mp3", false));
        assert!(!is_ignored_path("A/.hidden", false));
        assert!(is_ignored_path("A/.01.mp3", false));
        assert!(is_ignored_path("A/.DS_Store", false));
    }

    #[test]
    fn a_batch_waits_for_quiet_and_for_the_running_scan() {
        let t0 = Instant::now();
        let wait = Duration::from_secs(5);
        let mut d = Debouncer::new(wait);
        assert_eq!(d.due(), None);
        assert!(d.add("A".into(), t0));
        assert!(d.add("B".into(), t0 + Duration::from_secs(3)));
        // a folder already in the batch restarts the wait too
        assert!(!d.add("A".into(), t0 + Duration::from_secs(4)));
        assert_eq!(d.due(), Some(t0 + Duration::from_secs(9)));
        // a scan is running: three times the wait
        assert_eq!(d.fire(t0 + Duration::from_secs(9), true), None);
        assert_eq!(d.due(), Some(t0 + Duration::from_secs(24)));
        assert_eq!(d.fire(t0 + Duration::from_secs(24), false), Some(vec!["A".to_string(), "B".to_string()]));
        assert_eq!(d.due(), None);
        // the next batch starts empty
        assert!(d.add("A".into(), t0 + Duration::from_secs(30)));
        assert_eq!(d.fire(t0 + Duration::from_secs(35), false), Some(vec!["A".to_string()]));
    }

    #[test]
    fn paths_relative_to_the_library() {
        let root = Path::new("/music");
        assert_eq!(library_relative(root, Path::new("/music/A/B/x.mp3")).as_deref(), Some("A/B/x.mp3"));
        assert_eq!(library_relative(root, Path::new("/music")).as_deref(), Some("."));
        assert_eq!(library_relative(root, Path::new("/other/x.mp3")), None);
        assert_eq!(library_relative(root, Path::new("/musicals/x.mp3")), None);
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let odd = Path::new("/music/A").join(std::ffi::OsStr::from_bytes(b"\xff.mp3"));
            assert_eq!(library_relative(root, &odd).as_deref(), Some("A"));
        }
    }
}
