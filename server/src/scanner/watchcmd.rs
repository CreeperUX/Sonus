//! `sonus-server watch` (step 7d, `docs/scanner.md` §4.11): the folder watcher ([`super::watcher`]) on its own.
//! Without `--db` it only reports and writes nothing anywhere: each change, what it asks for, each batch (the
//! measurement on the NAS, `tools/scanner/nas-watch-measure.sh`). With `--db <copy>` each batch is scanned into that
//! copy as Go's watcher has it scanned (a quick, selective scan), behind `scan`'s checks.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use serde_json::json;

use super::config::ScannerConfig;
use super::copydb::take_folder_hashes_from_go;
use super::criteria::duration_string;
use super::scancmd::{Checks, Prepared, exit_code, prepare, report_json, report_text, value};
use super::watcher::{Decision, Handler, Seen, WatchOptions, WatchReport, watch};
use super::write::{self, AnalyzeMarks, ScanOptions};

pub const CMD_WATCH: &str = "watch";

const USAGE: &str = "Usage: sonus-server watch --music <music-dir> [--db <copy>] [--for <duration>] [options]\n\
    Watches the music folder as the frozen Navidrome's folder watcher does (step 7d) and prints each change (opens and\n\
    closes aside), what it asks for (a folder to scan, or why it is ignored) and each batch: the folders changed since\n\
    the last one, once Scanner.WatcherWait (5s) has passed without a change. Without --db nothing is scanned or written.\n\
    Options:\n\
      --db <copy>         Scan each batch into this copy (made by `sonus-server scan-copy`) as `scan --target` would:\n\
                          a quick, selective scan (the whole library with DevSelectiveWatcher off); the checks of `scan`\n\
      --wait <duration>   Scanner.WatcherWait for this run, in Go's form (500ms, 2s, 1m); default: the config's\n\
      --for <duration>    Stop after this long; default: until stopped (Ctrl+C, which skips the closing summary)\n\
      --config <toml>     Navidrome's config file; ND_* variables apply on top (as for `scan`)\n\
      --go-reads-dff      With --db: as for `scan`\n\
      --allow-other-music With --db: as for `scan`\n\
      --allow-pid-change  With --db: as for `scan`\n\
      --threads <n>       With --db: threads reading tags (default: CPU count)\n\
      --json              One JSON object per line\n\
    Exit codes: 0 = stopped as asked; 1 = a batch's scan may not be Go's (as `scan`'s 1); 2 = refused or failed (the\n\
    watch could not start, or a batch's scan failed: the watch then stops).";

/// Runs `watch`.
pub fn run(args: Vec<OsString>, env: &dyn Fn(&str) -> Option<String>) -> Result<(String, u8), String> {
    let (mut music, mut db, mut config, mut wait, mut for_) = (None, None, None, None, None);
    let mut checks = Checks::default();
    let mut json_mode = false;
    let mut threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let mut i = 0;
    while i < args.len() {
        match args[i].to_string_lossy().as_ref() {
            "--help" | "-h" => return Ok((USAGE.to_string(), 0)),
            "--music" => music = Some(PathBuf::from(value(&args, &mut i, "--music")?)),
            "--db" => db = Some(PathBuf::from(value(&args, &mut i, "--db")?)),
            "--config" => config = Some(PathBuf::from(value(&args, &mut i, "--config")?)),
            "--wait" => wait = Some(duration_arg(&value(&args, &mut i, "--wait")?, "--wait")?),
            "--for" => for_ = Some(duration_arg(&value(&args, &mut i, "--for")?, "--for")?),
            "--threads" => {
                let v = value(&args, &mut i, "--threads")?.to_string_lossy().into_owned();
                threads = v.parse::<usize>().map_err(|_| format!("invalid --threads: {v}"))?.max(1);
            }
            "--go-reads-dff" => checks.go_reads_dff = true,
            "--allow-other-music" => checks.allow_other_music = true,
            "--allow-pid-change" => checks.allow_pid_change = true,
            "--json" => json_mode = true,
            other => return Err(format!("unknown argument: {other}\n\n{USAGE}")),
        }
        i += 1;
    }
    let music = music.ok_or_else(|| format!("missing --music\n\n{USAGE}"))?;
    if db.is_none() && (checks.go_reads_dff || checks.allow_other_music || checks.allow_pid_change) {
        return Err(format!("--go-reads-dff, --allow-other-music and --allow-pid-change go with --db\n\n{USAGE}"));
    }
    let (root, mut cfg, conn) = match &db {
        Some(db) => {
            let Prepared { conn, cfg, music, .. } = prepare(db, &music, config, checks, env)?;
            (music, cfg, Some(conn))
        }
        None => {
            let root = std::fs::canonicalize(&music).map_err(|e| format!("--music {}: {e}", music.display()))?;
            if !root.is_dir() {
                return Err(format!("--music {} is not a folder", music.display()));
            }
            let config = config.or_else(|| ScannerConfig::navidrome_file(env));
            (root, ScannerConfig::load(config.as_deref(), env)?, None)
        }
    };
    if let Some(w) = wait {
        cfg.watcher_wait_ns = w;
    }
    let stop = AtomicBool::new(false);
    let until = for_.map(|f| Instant::now() + Duration::from_nanos(f.unsigned_abs()));
    let mut cmd = Cmd {
        json: json_mode,
        root: &root,
        cfg: &cfg,
        copy: conn.map(|conn| CopyScan { conn, threads, go_reads_dff: checks.go_reads_dff }),
        batches: 0,
        code: 0,
        stop: &stop,
    };
    let report = watch(&WatchOptions { root: &root, cfg: &cfg, stop: &stop, until }, &mut cmd)?;
    let code = cmd.code;
    let summary = summary(&report);
    let out = if json_mode {
        json!({"at": stamp(SystemTime::now()), "type": "stopped", "summary": summary, "changes": report.changes, "ignored": report.ignored,
               "accessDropped": report.access_dropped, "rescans": report.rescans, "batches": report.batches, "deferred": report.deferred})
        .to_string()
    } else {
        format!("{} stopped: {summary}", stamp(SystemTime::now()))
    };
    Ok((out, code))
}

/// A duration as Go writes one (`time.ParseDuration`), in nanoseconds; not negative.
fn duration_arg(v: &OsString, flag: &str) -> Result<i64, String> {
    let text = v.to_string_lossy();
    let d = super::criteria::go_parse_duration(&text).map_err(|e| format!("{flag}: {e}"))?;
    if d < 0 {
        return Err(format!("{flag} {text}: a duration that is not negative"));
    }
    Ok(d)
}

fn summary(r: &WatchReport) -> String {
    format!(
        "{} changes seen ({} ignored), {} opens and closes dropped, {} times the kernel lost changes, {} batches ({} put off while a scan ran)",
        r.changes, r.ignored, r.access_dropped, r.rescans, r.batches, r.deferred
    )
}

fn stamp(at: SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(at).format("%Y-%m-%dT%H:%M:%S%.3f%:z").to_string()
}

/// The copy each batch is scanned into.
struct CopyScan {
    conn: rusqlite::Connection,
    threads: usize,
    go_reads_dff: bool,
}

struct Cmd<'a> {
    json: bool,
    root: &'a Path,
    cfg: &'a ScannerConfig,
    copy: Option<CopyScan>,
    batches: u64,
    code: u8,
    stop: &'a AtomicBool,
}

impl Cmd<'_> {
    fn line(&self, at: SystemTime, text: String, value: serde_json::Value) {
        if self.json {
            let mut value = value;
            value["at"] = json!(stamp(at));
            println!("{value}");
        } else {
            println!("{} {text}", stamp(at));
        }
    }

    /// A changed path as the library names it (`/`-separated), or as reported when it is not inside.
    fn shown(&self, path: &Path) -> String {
        match path.strip_prefix(self.root) {
            Ok(rel) if rel.as_os_str().is_empty() => ".".to_string(),
            Ok(rel) => {
                let s = rel.to_string_lossy().into_owned();
                if cfg!(windows) { s.replace('\\', "/") } else { s }
            }
            Err(_) => path.display().to_string(),
        }
    }
}

/// A scan target as `scan` takes it: `"."` for the root (Go's watcher names it `""`).
fn target(folder: &str) -> String {
    if folder.is_empty() { ".".to_string() } else { folder.to_string() }
}

impl Handler for Cmd<'_> {
    fn started(&mut self) {
        let wait = duration_string(self.cfg.watcher_wait().as_nanos() as i64);
        let what = if self.copy.is_some() { "each batch scanned into the copy" } else { "nothing scanned" };
        self.line(
            SystemTime::now(),
            format!("watching {} (Scanner.WatcherWait {wait}, DevSelectiveWatcher {}; {what})", self.root.display(), self.cfg.dev_selective_watcher),
            json!({"type": "started", "root": self.root.display().to_string(), "wait": wait, "selective": self.cfg.dev_selective_watcher,
                   "scans": self.copy.is_some()}),
        );
    }

    fn seen(&mut self, seen: &Seen) {
        let path = self.shown(&seen.path);
        match &seen.decision {
            Decision::Scan(folder) => self.line(
                seen.at,
                format!("{} {path:?} -> folder {:?}", seen.kind, target(folder)),
                json!({"type": "change", "kind": seen.kind, "path": path, "folder": target(folder)}),
            ),
            Decision::Ignore(why) => self.line(
                seen.at,
                format!("{} {path:?} -> ignored: {why}", seen.kind),
                json!({"type": "change", "kind": seen.kind, "path": path, "ignored": why}),
            ),
        }
    }

    fn error(&mut self, message: &str) {
        self.line(SystemTime::now(), format!("error: {message}"), json!({"type": "error", "message": message}));
    }

    /// Batches are scanned here one after another, so none is running when the next is due.
    fn scanning(&mut self) -> bool {
        false
    }

    fn scan(&mut self, folders: Vec<String>) -> Result<(), Vec<String>> {
        self.batches += 1;
        let targets: Vec<String> = folders.iter().map(|f| target(f)).collect();
        let what = if targets.is_empty() { "the whole library".to_string() } else { format!("{targets:?}") };
        self.line(SystemTime::now(), format!("batch {}: {what}", self.batches), json!({"type": "batch", "n": self.batches, "folders": targets}));
        let (root, cfg) = (self.root, self.cfg);
        let Some(copy) = self.copy.as_mut() else { return Ok(()) };
        let result = write::check_before_scan(&copy.conn, cfg).and_then(|()| take_folder_hashes_from_go(&copy.conn)).and_then(|folder_hashes_from_go| {
            let opts = ScanOptions {
                music: root,
                full: false,
                targets: &targets,
                cfg,
                threads: copy.threads,
                go_reads_dff: copy.go_reads_dff,
                folder_hashes_from_go,
                analyze: AnalyzeMarks::Command,
                artist_images_in: None,
                progress: None,
            };
            write::scan(&mut copy.conn, &opts)
        });
        match result {
            Ok(report) => {
                let code = exit_code(&report);
                self.code = self.code.max(code);
                let mut v = report_json(&report);
                v["type"] = json!("scanned");
                v["exitCode"] = json!(code);
                self.line(SystemTime::now(), format!("scanned (exit code {code}):\n{}", report_text(&report)), v);
                if code == 2 {
                    self.stop.store(true, Ordering::Relaxed);
                }
            }
            Err(e) => {
                self.code = 2;
                self.line(SystemTime::now(), format!("scan failed: {e}"), json!({"type": "scanFailed", "message": e}));
                self.stop.store(true, Ordering::Relaxed);
            }
        }
        Ok(())
    }

    fn deferred(&mut self, retry_in: Duration) {
        let again = duration_string(retry_in.as_nanos() as i64);
        self.line(SystemTime::now(), format!("batch put off: a scan is running; again in {again}"), json!({"type": "deferred", "retryIn": again}));
    }
}
