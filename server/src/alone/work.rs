//! Ported in part from Navidrome (GPL-3.0), © the Navidrome authors (`cmd/root.go`).
//!
//! What goes on beside the answers of a server without Navidrome (`SONUS_NAVIDROME=off`): the scan at the start and the
//! folder watcher, the covers (`artwork::worker`), the database's statistics (`analyze`). Not here: the playback library and
//! the R2 mirror, which never were Navidrome's.
//!
//! Beyond Navidrome: while the music is not there (a disk that is mounted later) neither scan nor watcher is started, and it
//! is looked for again; and so it is while the folder is empty but the library is not. Navidrome would mark every song
//! missing then.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::Utc;
use tokio::sync::broadcast::{Receiver, error::RecvError};
use tracing::{debug, error, info, warn};

use crate::analyze;
use crate::artwork::find;
use crate::artwork::store::Store;
use crate::artwork::worker::{self, Worker};
use crate::config::{LibraryOptions, RustScanner};
use crate::db::Db;
use crate::deezer::Deezer;
use crate::scan::{ScanController, ScanError, ScanEvent, ScanKind, ScanRequest};
use crate::scanner::control::RustScanController;
use crate::scanner::live::{self, Live, StartupScan};

/// `runInitialScan` waits this long before its scan.
const BEFORE_THE_SCAN: Duration = Duration::from_secs(2);
/// How long the music, or a scan that failed, waits to be tried again: twice as long each time, up to these.
const FIRST_WAIT: Duration = Duration::from_secs(5);
const LONGEST_FOR_MUSIC: Duration = Duration::from_secs(300);
const LONGEST_AFTER_FAILURE: Duration = Duration::from_secs(3600);
/// How long a stopping server waits for the scan that runs. One that is cut off goes on at the next start.
const FOR_THE_SCAN: Duration = Duration::from_secs(5);

pub struct Setup {
    pub db: Arc<Db>,
    /// The scanner, and the scan control in front of it.
    pub live: Live,
    pub scanner: RustScanController,
    /// `Scanner.Enabled`, `Scanner.ScanOnStartup`.
    pub settings: RustScanner,
    pub options: LibraryOptions,
    /// Whom to ask for artists' pictures: the one asked about their lives, so that both together keep its pace. None: nobody.
    pub deezer: Option<Arc<Deezer>>,
    /// `EnableScheduledDBAnalyze`.
    pub analyzes: bool,
}

pub struct Work {
    setup: Setup,
    stopping: AtomicBool,
}

impl Work {
    /// Starts all of it, on the runtime it is called in. It goes on until `stop`.
    pub fn start(setup: Setup) -> Arc<Work> {
        let work = Arc::new(Work { setup, stopping: AtomicBool::new(false) });

        let stands_back = work.clone();
        Worker::new(worker::Setup {
            db: work.setup.db.clone(),
            options: Arc::new(work.setup.options.clone()),
            store: Store::of(Path::new(&work.setup.options.data_folder)),
            deezer: work.setup.deezer.clone(),
            paused: Box::new(move || stands_back.setup.scanner.scanning() || stands_back.stopping()),
        })
        .start();

        let scans = work.clone();
        if let Err(e) = std::thread::Builder::new().name("start-up scan".into()).spawn(move || scans.scan_first()) {
            error!("the start-up scan and the folder watcher could not start: {e}");
        }

        if work.setup.analyzes {
            tokio::spawn(work.clone().keep_statistics());
        } else {
            info!("the database's statistics are not made anew (EnableScheduledDBAnalyze is off)");
        }
        work
    }

    /// Stops what can be stopped: no scan begins any more, no cover is looked for, and a scan that runs gets a few seconds to
    /// end.
    pub async fn stop(&self) {
        self.stopping.store(true, Ordering::Relaxed);
        self.setup.scanner.stop_watcher();
        self.setup.scanner.hold(Duration::from_secs(3600));
        let since = Instant::now();
        while self.setup.scanner.scanning() {
            if since.elapsed() > FOR_THE_SCAN {
                warn!("a scan still runs: it is cut off, and goes on at the next start");
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Relaxed)
    }

    /// Sleeps, but not through the server's end.
    fn nap(&self, how_long: Duration) {
        let until = Instant::now() + how_long;
        while !self.stopping() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            std::thread::sleep(left.min(Duration::from_millis(250)));
        }
    }

    // ------------------------------------------------------------ the first scan

    /// `runInitialScan` and `startScanWatcher`: what is due is scanned, whatever `Scanner.Enabled` says; without anything
    /// due a quick scan (`Scanner.ScanOnStartup`); and the folder watcher watches.
    fn scan_first(&self) {
        if !self.setup.settings.enabled {
            warn!("automatic scanning is off (Scanner.Enabled): the server scans only when asked");
        }
        self.nap(BEFORE_THE_SCAN);
        let (mut watching, mut wait) = (false, FIRST_WAIT);
        while !self.stopping() {
            let (why, longest) = match self.due() {
                Ok(None) if !self.setup.settings.enabled => return,
                Ok(due) => match self.music_is_away() {
                    Some(why) => (why, LONGEST_FOR_MUSIC),
                    None => match self.scan_and_watch(due, &mut watching) {
                        Ok(()) => return,
                        Err(why) => (format!("the start-up scan: {why}"), LONGEST_AFTER_FAILURE),
                    },
                },
                Err(why) => (why, LONGEST_FOR_MUSIC),
            };
            if self.stopping() {
                return;
            }
            error!("{why}; trying again in {} s", wait.as_secs());
            self.nap(wait);
            wait = (wait * 2).min(longest);
        }
    }

    /// Why nothing can be scanned now. An empty folder is the place of a disk that is not mounted, unless the library is
    /// empty too.
    fn music_is_away(&self) -> Option<String> {
        if let Err(why) = self.setup.live.open() {
            return Some(why);
        }
        let songs = "SELECT path FROM library WHERE EXISTS (SELECT 1 FROM media_file WHERE library_id = library.id AND missing = 0)";
        let folders = self.setup.db.read_blocking(|conn| conn.prepare(songs)?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>());
        match folders {
            Ok(folders) => folders.iter().find_map(|folder| find::away(folder)).map(|why| format!("{why}, but the library is not: nothing is scanned")),
            Err(e) => Some(format!("read the libraries: {e}")),
        }
    }

    fn due(&self) -> Result<Option<StartupScan>, String> {
        self.setup.db.read_blocking(|conn| Ok(live::startup_scan(conn, self.setup.live.cfg()))).map_err(|e| format!("read what is to be scanned: {e}"))?
    }

    fn scan_and_watch(&self, due: Option<StartupScan>, watching: &mut bool) -> Result<(), String> {
        let full = due.is_some_and(StartupScan::full);
        match due {
            Some(due) => warn!(why = due.why(), full, "a scan is due"),
            None if self.setup.settings.scan_on_startup => {}
            None => {
                self.watch(watching);
                return Ok(());
            }
        }
        let kind = if full { ScanKind::Full } else { ScanKind::Quick };
        loop {
            match self.setup.scanner.start_blocking(ScanRequest { kind, targets: Vec::new(), requested_by: None }) {
                Ok(_) => break,
                Err(ScanError::AlreadyRunning) if due.is_none() => {
                    self.watch(watching);
                    return Ok(());
                }
                // somebody asked for one already: what is due comes after it
                Err(ScanError::AlreadyRunning) if !self.stopping() => self.until_the_scan_is_over(),
                Err(e) => return Err(e.to_string()),
            }
        }
        // (what it sees change meanwhile waits until the scan is over)
        self.watch(watching);
        self.until_the_scan_is_over();
        if self.stopping() {
            return Ok(());
        }
        let failed: Option<String> = self
            .setup
            .db
            .read_blocking(|conn| conn.query_row("SELECT max(value) FROM property WHERE id = 'LastScanError'", [], |r| r.get(0)))
            .map_err(|e| e.to_string())?;
        if let Some(why) = failed.filter(|why| !why.is_empty()) {
            return Err(why);
        }
        // Navidrome forgets the mark before the scan it asks for; here one that failed is still asked for
        if due == Some(StartupScan::AfterMigration) {
            self.setup.db.write_blocking(|tx| Ok(live::clear_after_migration(tx))).map_err(|e| e.to_string())??;
        }
        Ok(())
    }

    fn until_the_scan_is_over(&self) {
        while self.setup.scanner.scanning() && !self.stopping() {
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn watch(&self, watching: &mut bool) {
        if *watching || !self.setup.settings.enabled {
            return;
        }
        *watching = true;
        if let Err(e) = self.setup.scanner.start_watcher() {
            error!("the folder watcher could not start: {e}");
        }
    }

    // ------------------------------------------------------------ the statistics

    /// `scheduleDBAnalyzer`, and the end of `ScanFolders`.
    async fn keep_statistics(self: Arc<Self>) {
        let mut scans = self.setup.scanner.subscribe();
        loop {
            tokio::select! {
                () = tokio::time::sleep(analyze::EVERY) => {}
                // (its last word comes a moment before a scan is over)
                () = full_scan(&mut scans) => tokio::time::sleep(Duration::from_secs(1)).await,
            }
            if self.stopping() {
                return;
            }
            let work = self.clone();
            let done = tokio::task::spawn_blocking(move || {
                let scanner = &work.setup.scanner;
                scanner.outside_scan(|| analyze::if_due(&work.setup.db, Utc::now(), &|| work.stopping()))
            });
            match done.await {
                Ok(Some(Ok(_))) => {}
                Ok(None) => debug!("the statistics are not looked at while a scan runs"),
                Ok(Some(Err(why))) => error!("the database's statistics could not be made anew: {why}"),
                Err(_) => error!("the work on the database's statistics did not finish"),
            }
        }
    }
}

/// Returns when a full scan is over, and it did not fail.
async fn full_scan(scans: &mut Receiver<ScanEvent>) {
    loop {
        match scans.recv().await {
            Ok(ScanEvent::Status(status)) if !status.scanning && status.scan_type == Some(ScanKind::Full) && status.error.is_none() => return,
            Ok(_) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => std::future::pending().await,
        }
    }
}
