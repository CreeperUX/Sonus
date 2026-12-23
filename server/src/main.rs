use std::io::IsTerminal;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hyper::Uri;
use sonus_server::config::Config;
use sonus_server::gateway::{self, Gateway, Settings};
use sonus_server::startup;
use sonus_server::supervisor::Navidrome;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> ExitCode {
    // `sonus-server scan-compare …`, `sonus-server inspect-tags …`: read-only scanner tools (scanner/cli.rs)
    let mut scan_args = std::env::args_os().skip(1);
    if let Some(command) = scan_args.next().filter(sonus_server::scanner::cli::is_command) {
        return match sonus_server::scanner::cli::run(&command, scan_args.collect(), &|name| std::env::var(name).ok()) {
            Ok((said, code)) => {
                println!("{said}");
                ExitCode::from(code)
            }
            Err(why) => {
                eprintln!("{why}");
                ExitCode::from(2)
            }
        };
    }
    // `sonus-server enrolment-code <user>`: not the server, a word to its database (enrol.rs)
    // `sonus-server r2-restore …`, `sonus-server r2-allow-deletions`: the R2 mirror's (mirror/cli.rs)
    // `sonus-server renditions-allow-deletions`, `renditions-retry-failed`: the playback library's (renditions/mod.rs)
    let mut mirror_args = std::env::args_os().skip(1);
    if let Some(command) = mirror_args.next().filter(sonus_server::mirror::cli::is_command) {
        return match sonus_server::mirror::cli::run(&command, mirror_args.collect(), &|name| std::env::var(name).ok()).await {
            Ok(said) => {
                println!("{said}");
                ExitCode::SUCCESS
            }
            Err(why) => {
                eprintln!("{why}");
                ExitCode::from(1)
            }
        };
    }
    let mut renditions_args = std::env::args_os().skip(1);
    if let Some(command) = renditions_args.next().filter(sonus_server::renditions::is_cli_command) {
        return match sonus_server::renditions::run_cli(&command, renditions_args.collect(), &|name| std::env::var(name).ok()) {
            Ok(said) => {
                println!("{said}");
                ExitCode::SUCCESS
            }
            Err(why) => {
                eprintln!("{why}");
                ExitCode::from(1)
            }
        };
    }
    // `sonus-server schema-check`: is the library's database as the frozen Navidrome makes it (schema/mod.rs)
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|first| first == sonus_server::schema::COMMAND) {
        return match sonus_server::schema::run_check(args.collect(), &|name| std::env::var(name).ok()) {
            Ok((said, code)) => {
                println!("{said}");
                ExitCode::from(code)
            }
            Err(why) => {
                eprintln!("{why}");
                ExitCode::from(2)
            }
        };
    }
    // `sonus-server artwork-check`: would the covers found here be Navidrome's (artwork/check.rs)
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|first| first == sonus_server::artwork::check::COMMAND) {
        return match sonus_server::artwork::check::run(args.collect(), &|name| std::env::var(name).ok()) {
            Ok((said, code)) => {
                println!("{said}");
                ExitCode::from(code)
            }
            Err(why) => {
                eprintln!("{why}");
                ExitCode::from(2)
            }
        };
    }
    // `sonus-server artwork-refresh`: have covers looked for again (artwork/refresh.rs); `artwork-settle`: a copy's covers
    // looked for by this server alone, for the comparisons (artwork/settle.rs)
    let mut args = std::env::args_os().skip(1);
    let first = args.next().unwrap_or_default();
    if first == sonus_server::artwork::refresh::COMMAND || first == sonus_server::artwork::settle::COMMAND {
        let var = |name: &str| std::env::var(name).ok();
        let said = if first == sonus_server::artwork::refresh::COMMAND {
            sonus_server::artwork::refresh::run(args.collect(), &var)
        } else {
            sonus_server::artwork::settle::run(args.collect(), &var).await
        };
        return match said {
            Ok(said) => {
                println!("{said}");
                ExitCode::SUCCESS
            }
            Err(why) => {
                eprintln!("{why}");
                ExitCode::from(1)
            }
        };
    }
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|first| first == sonus_server::enrol::COMMAND) {
        return match sonus_server::enrol::run(args.collect(), &|name| std::env::var(name).ok()) {
            Ok(said) => {
                println!("{said}");
                ExitCode::SUCCESS
            }
            Err(why) => {
                eprintln!("{why}");
                ExitCode::from(1)
            }
        };
    }
    // `sonus-server reset-password <user>`: a new password for someone who is locked out (password.rs)
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|first| first == sonus_server::password::COMMAND) {
        return match sonus_server::password::run(args.collect(), &|name| std::env::var(name).ok()) {
            Ok(said) => {
                println!("{said}");
                ExitCode::SUCCESS
            }
            Err(why) => {
                eprintln!("{why}");
                ExitCode::from(1)
            }
        };
    }
    // SONUS_LOG=debug: one line per request; the HTTP library's own debug lines (its connection pool) only when named
    let filter = std::env::var("SONUS_LOG").ok().filter(|f| !f.trim().is_empty()).unwrap_or_else(|| "info".into());
    let filter = if filter.contains("hyper") { filter } else { format!("{filter},hyper=info,hyper_util=info") };
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_new(&filter).unwrap_or_else(|_| EnvFilter::new("info")))
        .with_target(false)
        .with_ansi(std::io::stdout().is_terminal())
        .init();

    let mut config = match Config::from_env() {
        Ok(config) => config,
        Err(e) => {
            error!("{e}");
            return ExitCode::from(2);
        }
    };
    info!(version = %sonus_server::version(), listen = %config.listen, navidrome = %config.upstream, "Sonus server starting");
    if let Some(file) = &config.config_file {
        info!(file = %file.display(), "read Navidrome's config file");
    }
    for note in &config.notes {
        warn!("{note}");
    }
    if !config.trusted.is_empty() {
        let user_header = config.user_header.as_ref().map(|h| h.as_str()).unwrap_or("none");
        info!(user_header, "forwarding headers believed from ExtAuth.TrustedSources");
    }

    // the port first: when it is taken, Navidrome is not started for nothing
    let listener = match TcpListener::bind(config.listen).await {
        Ok(listener) => listener,
        Err(e) => {
            error!("cannot listen on {}: {e}", config.listen);
            return ExitCode::from(1);
        }
    };

    // A database whose structure a newer server changed is not for this server's Navidrome: refused before it is started
    // (the other checks of the database wait until Navidrome has migrated it).
    if config.navidrome.is_some() {
        if let Err(e) = sonus_server::db::locate(&config.shared.data_folder, &config.shared.db_path).and_then(|path| sonus_server::schema::check_file(&path)) {
            error!("{e}");
            return ExitCode::from(1);
        }
    }

    // Navidrome's scanner settings as its config file and environment set them (which tags are an album's, and the
    // Rust scanner's own settings). With the Rust scanner they must be Navidrome's own: other ones (its PIDs) would
    // write ids Navidrome then rescans for at its start.
    let scanner_config = match sonus_server::scanner::config::ScannerConfig::load(config.config_file.as_deref(), &|name| std::env::var(name).ok()) {
        Ok(cfg) => cfg,
        Err(e) if config.rust_scanner.is_some() => {
            error!("SONUS_SCANNER=rust: Navidrome's scanner settings cannot be read: {e}");
            return ExitCode::from(1);
        }
        Err(e) => {
            warn!("{e}: Navidrome's default scanner settings are used");
            sonus_server::scanner::config::ScannerConfig::default()
        }
    };

    // the web client (docs/sonus-admin.md 7): SONUS_WEB_DIR, else the image's /app/web when it holds one; none, and the
    // server answers its APIs only. A SONUS_WEB_DIR that cannot be served is logged and the server runs on without it
    // (the owner's decision, 2026-12-02): its paths say so, everything else works. Retiring Navidrome's own interface
    // needs the web client served (it is where `/app/` sends): without it the server does not start. Before Navidrome
    // starts, as the port: a server that cannot start does not start Navidrome for nothing.
    let web = match sonus_server::web::from_settings(config.web_dir.clone(), &config.base_path, &config.shared.frame_options, config.retire_legacy_ui) {
        Ok((web, problem)) => {
            match (&web, problem) {
                (_, Some(e)) => error!("{e}: the web client is not served (the APIs, Sonus Connect, the playback library and /app/ go on)"),
                (Some(web), None) => info!(dir = ?web.root(), retired = web.retired(), "the web client is served here"),
                (None, None) => info!("no web client to serve (SONUS_WEB_DIR): the APIs only"),
            }
            web
        }
        Err(e) => {
            error!("{e}");
            return ExitCode::from(1);
        }
    };
    let web_serving = web.as_ref().is_some_and(|web| web.available());

    let ready = Arc::new(AtomicBool::new(config.navidrome.is_none()));
    // Sign-ins are checked here only in front of the Navidrome this server runs itself: that one is told to believe
    // the gateway's user header and nobody else's, and shares its settings and its database.
    let checks_sign_ins = config.navidrome.is_some();
    if !checks_sign_ins {
        info!("in front of a Navidrome that runs on its own (SONUS_NAVIDROME_URL): everything passes through, sign-ins are Navidrome's to check");
    }
    let settings = Settings {
        upstream: config.upstream.clone(),
        trusted: config.trusted,
        user_header: config.user_header,
        upstream_user_header: config.upstream_user_header.clone(),
        base_path: config.base_path.clone(),
        checks_sign_ins,
        alone: config.alone,
        rust_scanner: config.rust_scanner.is_some(),
    };
    let gateway = Gateway::new(settings, ready.clone());
    if let Some(web) = web {
        gateway.set_web(web);
    }
    // the gateway answers from now on: 503 ("starting") until Navidrome is up and the database checked
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let connect_owner = gateway.clone();
    let server = tokio::spawn(gateway::serve(listener, gateway.clone(), async move {
        let _ = stop_rx.wait_for(|stop| *stop).await;
    }));

    // what still goes to Navidrome, once a day (docs/navidrome-retirement.md 3.5)
    if checks_sign_ins {
        let counting = connect_owner.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(sonus_server::leftovers::EVERY).await;
                counting.leftovers().report();
            }
        });
    }

    // the Rust scanner scans (SONUS_SCANNER=rust): what Navidrome's start-up would scan for whatever its settings say
    // is scanned here first, before Navidrome starts and could. Clients are answered 503 meanwhile; while it cannot be
    // done (the music not mounted yet, a setting it refuses), it is tried again, never skipped: Navidrome would scan.
    // and whether that scan ran: Go's start-up scans once, so `ScanOnStartup` adds none after it
    let mut startup_scanned = false;
    let live = match config.rust_scanner.clone() {
        Some(rust) => {
            let mut wait = Duration::from_secs(5);
            loop {
                match prepare_rust_scanner(&config.shared, &scanner_config, &rust).await {
                    Ok((live, scanned)) => {
                        startup_scanned = scanned;
                        break Some(live);
                    }
                    Err(e) => {
                        error!(
                            "{e}; trying again in {} s (the server answers 503 until then; to start with Navidrome's scanner instead, set SONUS_SCANNER=go)",
                            wait.as_secs()
                        );
                        tokio::select! {
                            () = tokio::time::sleep(wait) => {}
                            () = shutdown_signal() => {
                                info!("stopping");
                                let _ = stop_tx.send(true);
                                return ExitCode::SUCCESS;
                            }
                        }
                        wait = (wait * 2).min(Duration::from_secs(300));
                    }
                }
            }
        }
        None => None,
    };
    // and Navidrome computes ids with the very PIDs the Rust scanner resolved (an empty one is its default, for both)
    if let (Some(_), Some(process)) = (&config.rust_scanner, config.navidrome.as_mut()) {
        process.pin_pids(&scanner_config.pid_track, &scanner_config.pid_album);
    }
    let mut navidrome = match &config.navidrome {
        Some(process) => match Navidrome::start(process) {
            Ok(child) => Some(child),
            Err(e) => {
                error!("{e}");
                let _ = stop_tx.send(true);
                return ExitCode::from(1);
            }
        },
        None => None,
    };
    // SIGUSR1 (`docker kill -s USR1`): Navidrome's "scan now" when it was the container; the Rust scanner's quick
    // scan when it scans, else passed on to Navidrome as before
    let scan_signal: Arc<std::sync::OnceLock<sonus_server::scanner::control::RustScanController>> = Arc::default();
    // Navidrome's pid while it runs (0 once it stops or is being stopped: no signal for a pid reused since)
    let navidrome_pid = Arc::new(std::sync::atomic::AtomicU32::new(navidrome.as_ref().and_then(Navidrome::pid).unwrap_or(0)));
    spawn_scan_signal(scan_signal.clone(), config.rust_scanner.is_some(), navidrome_pid.clone());
    let (failed_tx, mut failed_rx) = tokio::sync::mpsc::channel::<String>(1);
    if navidrome.is_some() {
        let (gateway, upstream, base_path, shared) = (gateway.clone(), config.upstream.clone(), config.base_path.clone(), config.shared.clone());
        let mirror = config.mirror;
        let renditions_cfg = config.renditions;
        let rust_scanner = config.rust_scanner.clone();
        let ignore_dot_folders = scanner_config.ignore_dot_folders;
        // what the management API needs beyond the shared settings: scan control asks Navidrome with the gateway's
        // header, or is the Rust scanner's
        let extras = startup::Extras {
            rust_scanner: live,
            tag_mappings: Some(Arc::new(sonus_server::scanner::mappings::TagMappings::from_config(&scanner_config))),
            upstream_user_header: Some(config.upstream_user_header.clone()),
            seen: config.seen,
            mirror_enabled: mirror.is_some(),
            renditions_enabled: renditions_cfg.is_some(),
            legacy_retired: config.retire_legacy_ui,
            web_serving,
        };
        tokio::spawn(async move {
            watch_until_ready(upstream.clone(), ready).await;
            match startup::local_with(&shared, &upstream, &base_path, extras).await {
                Ok(local) => {
                    gateway.set_connect(local.connect);
                    gateway.set_library(local.library);
                    gateway.set_subsonic(local.subsonic);
                    gateway.set_auth(local.auth);
                    gateway.set_admin(local.admin);
                    info!("Subsonic sign-ins are checked here; /auth, /sonus/v1, Sonus Connect version 2 and the library reads are answered here");
                    if let (Some(scanner), Some(settings)) = (local.scanner, rust_scanner) {
                        let _ = scan_signal.set(scanner.clone());
                        start_rust_scanner(scanner, &settings, startup_scanned);
                    }
                    let data_folder = std::path::PathBuf::from(&shared.data_folder);
                    // Share the running playback library (including its configured directory) with the mirror. If it
                    // is disabled or cannot start, the mirror still backs up originals and leaves playback copies alone.
                    let mut renditions = None;
                    if let (Some(settings), Some(library)) = (renditions_cfg, gateway.library()) {
                        match sonus_server::renditions::start(settings, local.db.clone(), data_folder.clone(), library.transcoder(), ignore_dot_folders) {
                            Ok(active) => {
                                library.set_renditions(active.clone());
                                renditions = Some(active);
                            }
                            Err(e) => error!("playback library: {e}; the server runs without it"),
                        }
                    }
                    // off without the owner's bucket and keys (SONUS_R2_*): then nothing of it runs
                    if let Some(settings) = mirror {
                        match sonus_server::mirror::start(settings, local.db, data_folder, renditions) {
                            Ok(mirror) => {
                                if let Some(library) = gateway.library() {
                                    library.set_mirror(mirror);
                                }
                            }
                            Err(e) => error!("R2 mirror: {e}; the server runs without it"),
                        }
                    }
                }
                Err(e) => {
                    let _ = failed_tx.send(e).await;
                }
            }
        });
    }

    let code = tokio::select! {
        () = shutdown_signal() => {
            info!("stopping");
            navidrome_pid.store(0, Ordering::Relaxed);
            // Connect's sessions are written before anything else stops
            stop_connect(&connect_owner).await;
            if let Some(navidrome) = navidrome.as_mut() {
                navidrome.stop(Duration::from_secs(30)).await;
            }
            ExitCode::SUCCESS
        }
        Some(reason) = failed_rx.recv() => {
            error!("{reason}");
            error!("cannot run on this database: stopping");
            navidrome_pid.store(0, Ordering::Relaxed);
            stop_connect(&connect_owner).await;
            if let Some(navidrome) = navidrome.as_mut() {
                navidrome.stop(Duration::from_secs(30)).await;
            }
            ExitCode::from(1)
        }
        status = wait(navidrome.as_mut()) => {
            navidrome_pid.store(0, Ordering::Relaxed);
            stop_connect(&connect_owner).await;
            match status {
                Ok(status) => {
                    error!(%status, "Navidrome stopped: stopping too");
                    ExitCode::from(sonus_server::supervisor::exit_code(status))
                }
                Err(e) => {
                    error!("lost Navidrome: {e}");
                    ExitCode::from(1)
                }
            }
        }
    };
    // the admin event streams never end on their own: ended here, so the graceful shutdown need not wait for them
    connect_owner.close_admin_streams();
    if checks_sign_ins {
        connect_owner.leftovers().report();
    }
    let _ = stop_tx.send(true);
    if tokio::time::timeout(Duration::from_secs(12), server).await.is_err() {
        warn!("connections still open: leaving them");
    }
    code
}

/// Before Navidrome starts, with the Rust scanner: its database must be there at the schema this server knows (a first
/// start, or a Navidrome upgrade, is Navidrome's own: `SONUS_SCANNER=go`), and what Navidrome's start-up would scan
/// for whatever `Scanner.Enabled` says (`runInitialScan`: a migration's request, a PID change, an interrupted scan) is
/// scanned by the Rust scanner now. A scan that fails stops the server: Navidrome would otherwise run it.
async fn prepare_rust_scanner(
    shared: &sonus_server::config::Shared,
    cfg: &sonus_server::scanner::config::ScannerConfig,
    settings: &sonus_server::config::RustScanner,
) -> Result<(sonus_server::scanner::live::Live, bool), String> {
    use sonus_server::scanner::live;
    let path = sonus_server::db::locate(&shared.data_folder, &shared.db_path)?;
    if !path.is_file() {
        return Err(format!(
            "SONUS_SCANNER=rust: Navidrome's database {} is not there yet; start once with SONUS_SCANNER=go (Navidrome makes it), then switch",
            path.display()
        ));
    }
    if !settings.schedule.trim().is_empty() && settings.schedule.trim() != "0" {
        warn!(schedule = %settings.schedule, "Scanner.Schedule is set, but the Sonus scanner has no schedule (decision 2): new music comes in through the folder watcher and the start-up scan");
    }
    let data_folder = std::path::PathBuf::from(&shared.data_folder);
    let renditions = sonus_server::renditions::folder(&|name| std::env::var(name).ok(), &data_folder);
    let live = live::Live::new(path.clone(), data_folder, cfg.clone()).with_renditions(renditions);
    let prepared = live.clone();
    let scanned = tokio::task::spawn_blocking(move || -> Result<bool, String> {
        let conn = live::open_live(&path)
            .map_err(|e| format!("SONUS_SCANNER=rust: {e}; a Navidrome upgrade's migration is Navidrome's own: start once with SONUS_SCANNER=go"))?;
        let Some(reason) = live::startup_scan(&conn, prepared.cfg())? else { return Ok(false) };
        warn!(why = reason.why(), full = reason.full(), "Navidrome's start-up would scan: the Sonus scanner scans first");
        if reason == live::StartupScan::AfterMigration {
            live::clear_after_migration(&conn)?;
        }
        drop(conn);
        let progress = sonus_server::scanner::write::Progress::default();
        let report = prepared
            .scan(reason.full(), &[], &progress)
            .map_err(|e| format!("the start-up scan ({}) failed: {e}; Navidrome would run it, so the server does not start", reason.why()))?;
        info!(scan_type = %report.scan_type, changes = report.changes_detected, "start-up scan done");
        Ok(true)
    })
    .await
    .map_err(|_| "the start-up scan did not finish".to_string())??;
    Ok((live, scanned))
}

/// SIGUSR1, which Navidrome takes as "scan now" (`cmd/signaller_unix.go`, whatever its settings say): with the Rust
/// scanner, its quick scan (none before its scan control is up: never Navidrome's); else passed on to Navidrome, as
/// when Navidrome was the container. Unix only.
fn spawn_scan_signal(
    scanner: Arc<std::sync::OnceLock<sonus_server::scanner::control::RustScanController>>,
    rust_scanner: bool,
    navidrome: Arc<std::sync::atomic::AtomicU32>,
) {
    #[cfg(unix)]
    tokio::spawn(async move {
        use tokio::signal::unix::{SignalKind, signal};
        let Ok(mut usr1) = signal(SignalKind::user_defined1()) else { return };
        while usr1.recv().await.is_some() {
            if let Some(scanner) = scanner.get().cloned() {
                info!("SIGUSR1: a quick scan");
                let request = sonus_server::scan::ScanRequest { kind: sonus_server::scan::ScanKind::Quick, targets: Vec::new(), requested_by: None };
                match tokio::task::spawn_blocking(move || scanner.start_blocking(request)).await {
                    Ok(Ok(_)) | Ok(Err(sonus_server::scan::ScanError::AlreadyRunning)) => {}
                    Ok(Err(e)) => error!("SIGUSR1: the scan did not start: {e}"),
                    Err(_) => {}
                }
            } else if rust_scanner {
                warn!("SIGUSR1: the scanner is not ready yet (the server is starting): no scan");
            } else if let Some(pid) = Some(navidrome.load(Ordering::Relaxed)).filter(|pid| *pid != 0) {
                // SAFETY: kill(2) on our own child's pid, which has not been reaped while the server runs.
                #[allow(unsafe_code)]
                unsafe {
                    libc::kill(pid as libc::pid_t, libc::SIGUSR1);
                }
            }
        }
    });
    #[cfg(not(unix))]
    let _ = (scanner, rust_scanner, navidrome);
}

/// With the Rust scanner, once the server answers: Navidrome's start-up scan (`ScanOnStartup`, a quick one after two
/// seconds) and its folder watcher, both only when `Scanner.Enabled` (as Navidrome's). No start-up scan when one already
/// ran before Navidrome started (`runInitialScan` scans once, whichever of its reasons holds).
fn start_rust_scanner(scanner: sonus_server::scanner::control::RustScanController, settings: &sonus_server::config::RustScanner, startup_scanned: bool) {
    if !settings.enabled {
        warn!("automatic scanning is off (Scanner.Enabled): the Sonus scanner scans only when asked");
        return;
    }
    if let Err(e) = scanner.start_watcher() {
        error!("the folder watcher could not start: {e}");
    }
    if startup_scanned {
        info!("Scanner.ScanOnStartup: the start-up scan already ran before Navidrome started");
    } else if settings.scan_on_startup {
        std::thread::spawn(move || {
            // Navidrome's own start-up scan comes two seconds after it starts; this one after the hold
            std::thread::sleep(sonus_server::scanner::control::START_HOLD + Duration::from_secs(2));
            let request = sonus_server::scan::ScanRequest { kind: sonus_server::scan::ScanKind::Quick, targets: Vec::new(), requested_by: None };
            match scanner.start_blocking(request) {
                Ok(_) | Err(sonus_server::scan::ScanError::AlreadyRunning) => {}
                Err(e) => error!("the start-up scan did not start: {e}"),
            }
        });
    }
}

/// Closes Sonus Connect's connections and writes its sessions, when the gateway answers it.
async fn stop_connect(gateway: &Gateway) {
    if let Some(connect) = gateway.connect() {
        if tokio::time::timeout(Duration::from_secs(10), connect.stop()).await.is_err() {
            warn!("Sonus Connect's sessions were not written in 10 s");
        }
    }
}

async fn wait(navidrome: Option<&mut Navidrome>) -> std::io::Result<std::process::ExitStatus> {
    match navidrome {
        Some(navidrome) => navidrome.wait().await,
        None => std::future::pending().await,
    }
}

/// Waits for Navidrome's port to take connections (it may take minutes: migrations, the first scan's setup).
async fn watch_until_ready(upstream: Uri, ready: Arc<AtomicBool>) {
    let started = Instant::now();
    let address = upstream.authority().map(|a| a.to_string()).unwrap_or_default();
    loop {
        if tokio::net::TcpStream::connect(&address).await.is_ok() {
            ready.store(true, Ordering::Relaxed);
            info!(after_ms = started.elapsed().as_millis() as u64, "Navidrome is up");
            return;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
