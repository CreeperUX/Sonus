//! A server without Navidrome (`SONUS_NAVIDROME=off`), from its database to its end: main.rs has read the settings and taken
//! the port. Nothing is served before the database is ready (mod.rs), and everything is answered from the first request on.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{info, warn};

use super::work::{self, Work};
use crate::config::Config;
use crate::gateway::{self, Gateway};
use crate::scanner::config::ScannerConfig;
use crate::scanner::control::RustScanController;
use crate::scanner::mappings::TagMappings;
use crate::startup;

pub struct Start {
    pub config: Config,
    pub scanner_config: ScannerConfig,
    pub listener: TcpListener,
    pub gateway: Gateway,
    /// Set once everything is answered.
    pub ready: Arc<AtomicBool>,
    pub web_serving: bool,
    /// Given the scan control once it is there, for SIGUSR1.
    pub scan_signal: Arc<OnceLock<RustScanController>>,
}

/// Runs until `stop` is done, also when that is before it serves. Err: why it does not start.
pub async fn run(start: Start, stop: impl Future<Output = ()>) -> Result<(), String> {
    let Start { config, scanner_config, listener, gateway, ready, web_serving, scan_signal } = start;
    let shared = config.shared;
    let scans = config.rust_scanner.ok_or("without Navidrome the Rust scanner scans: it is off")?;
    let mut mirror = config.mirror;

    let mut stop = std::pin::pin!(stop);
    let starting = async {
        let settings = super::Settings {
            data_folder: shared.data_folder.clone(),
            db_path: shared.db_path.clone(),
            music_folder: shared.music_folder.clone(),
            password_encryption_key: shared.password_encryption_key.clone(),
            purges_missing: scanner_config.purge_missing != "never",
        };
        let prepared = tokio::task::spawn_blocking(move || super::prepare(&settings)).await.map_err(|_| "the database's preparation did not finish")??;
        // a new server has nothing to mirror yet, and what is in the bucket may be all that is left of the one before it
        if prepared.made && mirror.take().is_some() {
            warn!(
                "R2 mirror: the database is new, so nothing is mirrored until the next start. If this server was to go on with an old one, stop it now \
                 and put the old data folder back: the bucket was not touched"
            );
        }
        let live = startup::live_scanner(&shared, &scanner_config, &scans, prepared.database);
        let extras = startup::Extras {
            rust_scanner: Some(live.clone()),
            tag_mappings: Some(Arc::new(TagMappings::from_config(&scanner_config))),
            upstream_user_header: None,
            seen: config.seen,
            mirror_enabled: mirror.is_some(),
            renditions_enabled: config.renditions.is_some(),
            legacy_retired: config.retire_legacy_ui,
            web_serving,
        };
        let local = startup::local_with(&shared, &config.upstream, &config.base_path, extras).await?;
        Ok::<_, String>((live, local))
    };
    let (live, local) = tokio::select! {
        started = starting => started?,
        () = &mut stop => {
            // (a change of the database that has begun is finished before the process ends)
            info!("stopping, before anything was served");
            return Ok(());
        }
    };
    let scanner = local.scanner.ok_or("there is no scan control")?;
    gateway.set_connect(local.connect);
    gateway.set_library(local.library);
    gateway.set_auth(local.auth);
    gateway.set_admin(local.admin);
    // the last: with it the gateway is open
    gateway.set_subsonic(local.subsonic);
    // `checkFFmpegInstallation`
    if gateway.library().is_some_and(|library| library.transcoder().ffmpeg_path().is_none()) {
        warn!("no ffmpeg found (FFmpegPath): songs are played as they are, and none in a lower quality");
    }

    // Before the first answer: a client asks once what the server can do, and would do without the playback library until its
    // next sign-in.
    startup::start_renditions_and_mirror(&gateway, local.db.clone(), &shared.data_folder, config.renditions, mirror, scanner_config.ignore_dot_folders);

    ready.store(true, Ordering::Relaxed);
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let server = tokio::spawn(gateway::serve(listener, gateway.clone(), async move {
        let _ = stop_rx.wait_for(|stop| *stop).await;
    }));
    info!("no Navidrome runs (SONUS_NAVIDROME=off): everything is answered here");

    let _ = scan_signal.set(scanner.clone());
    let work = Work::start(work::Setup {
        db: local.db.clone(),
        live,
        scanner,
        settings: scans,
        options: shared.library,
        deezer: local.deezer,
        analyzes: shared.scheduled_analyze,
    });

    stop.await;
    info!("stopping");
    // Connect's sessions are written before anything else stops
    startup::stop_connect(&gateway).await;
    work.stop().await;
    // the admin event streams never end on their own: ended here, so the graceful shutdown need not wait for them
    gateway.close_admin_streams();
    let _ = stop_tx.send(true);
    if tokio::time::timeout(Duration::from_secs(12), server).await.is_err() {
        warn!("connections still open: leaving them");
    }
    // The last connection folds the -wal file back into the database, for whoever copies the file now. (What the playback
    // library, the mirror and the covers' worker have begun ends with the process, as with Navidrome.)
    local.db.renew();
    Ok(())
}
