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
    // SONUS_LOG=debug: one line per request; the HTTP library's own debug lines (its connection pool) only when named
    let filter = std::env::var("SONUS_LOG").ok().filter(|f| !f.trim().is_empty()).unwrap_or_else(|| "info".into());
    let filter = if filter.contains("hyper") { filter } else { format!("{filter},hyper=info,hyper_util=info") };
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_new(&filter).unwrap_or_else(|_| EnvFilter::new("info")))
        .with_target(false)
        .with_ansi(std::io::stdout().is_terminal())
        .init();

    let config = match Config::from_env() {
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
    let mut navidrome = match &config.navidrome {
        Some(process) => match Navidrome::start(process) {
            Ok(child) => Some(child),
            Err(e) => {
                error!("{e}");
                return ExitCode::from(1);
            }
        },
        None => None,
    };
    // Sign-ins are checked here only in front of the Navidrome this server runs itself: that one is told to believe
    // the gateway's user header and nobody else's, and shares its settings and its database.
    let checks_sign_ins = navidrome.is_some();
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
    };
    let gateway = Gateway::new(settings, ready.clone());
    if let Some(web) = web {
        gateway.set_web(web);
    }
    let (failed_tx, mut failed_rx) = tokio::sync::mpsc::channel::<String>(1);
    if navidrome.is_some() {
        let (gateway, upstream, base_path, shared) = (gateway.clone(), config.upstream.clone(), config.base_path.clone(), config.shared.clone());
        let mirror = config.mirror;
        let renditions_cfg = config.renditions;
        // what the management API needs beyond the shared settings: scan control asks Navidrome with the gateway's header
        // Navidrome's tag mappings as its config file and environment set them (which tags are an album's)
        let scanner_config = sonus_server::scanner::config::ScannerConfig::load(config.config_file.as_deref(), &|name| std::env::var(name).ok())
            .unwrap_or_else(|e| {
                warn!("{e}: Navidrome's default tag mappings are used");
                sonus_server::scanner::config::ScannerConfig::default()
            });
        let extras = startup::Extras {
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
                    let data_folder = std::path::PathBuf::from(&shared.data_folder);
                    // Share the running playback library (including its configured directory) with the mirror. If it
                    // is disabled or cannot start, the mirror still backs up originals and leaves playback copies alone.
                    let mut renditions = None;
                    if let (Some(settings), Some(library)) = (renditions_cfg, gateway.library()) {
                        match sonus_server::renditions::start(settings, local.db.clone(), data_folder.clone(), library.transcoder()) {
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
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let connect_owner = gateway.clone();
    let server = tokio::spawn(gateway::serve(listener, gateway, async move {
        let _ = stop_rx.wait_for(|stop| *stop).await;
    }));

    let code = tokio::select! {
        () = shutdown_signal() => {
            info!("stopping");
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
            stop_connect(&connect_owner).await;
            if let Some(navidrome) = navidrome.as_mut() {
                navidrome.stop(Duration::from_secs(30)).await;
            }
            ExitCode::from(1)
        }
        status = wait(navidrome.as_mut()) => {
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
    let _ = stop_tx.send(true);
    if tokio::time::timeout(Duration::from_secs(12), server).await.is_err() {
        warn!("connections still open: leaving them");
    }
    code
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
