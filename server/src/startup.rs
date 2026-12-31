//! What must hold before the gateway answers anything itself: Navidrome is up (so its migrations are done), its
//! database is the schema this server knows, Navidrome has said how it starts its Subsonic answers, and the secret
//! both servers sign sessions with is read. Without Navidrome (`SONUS_NAVIDROME=off`) the database was made ready before
//! (`alone::prepare`), and nothing is asked of anybody.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Limited};
use hyper::{Request, Uri};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use rusqlite::OptionalExtension;
use tracing::{error, info, warn};

use crate::admin::{self, Admin};
use crate::alone::{PUBLIC_SECRET, SESSION_SECRET};
use crate::auth::{self, Auth};
use crate::config::Shared;
use crate::connect::{self, Connect};
use crate::db::{self, Db};
use crate::deezer::{self, Deezer};
use crate::gateway::Gateway;
use crate::jwt::Signer;
use crate::library::{self, Library};
use crate::scan::{GoScanController, ScanController};
use crate::secrets::Keys;
use crate::subsonic::credentials;
use crate::subsonic::respond::Envelope;
use crate::subsonic::{Setup, Subsonic};

/// What the gateway answers its own routes with.
pub struct Local {
    pub subsonic: Subsonic,
    pub auth: Arc<Auth>,
    pub admin: Admin,
    pub connect: Connect,
    pub library: Library,
    /// Navidrome's database, for the parts that run beside the answers (the R2 mirror).
    pub db: Arc<Db>,
    /// Scan control when it is the Rust scanner's (`SONUS_SCANNER=rust`): `main` starts its start-up scan and folder
    /// watcher.
    pub scanner: Option<crate::scanner::control::RustScanController>,
    /// Whom the library asks about artists, when the settings allow it: the covers' worker asks the same one.
    pub deezer: Option<Arc<Deezer>>,
}

/// The secret Navidrome signs session tokens with. Navidrome makes it at its first start, before it listens.
fn session_secret(db: &Db, keys: &Keys) -> Result<Signer, String> {
    let sealed: Option<String> = db
        .read_blocking(|conn| conn.query_row("SELECT value FROM property WHERE id = ?1", [SESSION_SECRET], |r| r.get(0)).optional())
        .map_err(|e| format!("cannot read the session secret: {e}"))?;
    let sealed = sealed.filter(|s| !s.is_empty()).ok_or("Navidrome's database has no session secret (JWTSecret): Navidrome has not finished starting")?;
    let secret = keys.open(&sealed).map_err(|_| "the session secret cannot be opened: was PasswordEncryptionKey changed?".to_string())?;
    Ok(Signer::new(&secret))
}

/// The secret Navidrome signs its public links with; none (not made yet, or not to be opened): those answers stay
/// Navidrome's.
fn public_secret(db: &Db, keys: &Keys) -> Option<Signer> {
    let sealed: Option<String> =
        db.read_blocking(|conn| conn.query_row("SELECT value FROM property WHERE id = ?1", [PUBLIC_SECRET], |r| r.get(0)).optional()).ok()?;
    let secret = keys.open(&sealed.filter(|s| !s.is_empty())?).ok()?;
    Some(Signer::new(&secret))
}

/// What the management API needs beyond Navidrome's shared settings (`main.rs` gives it; tests may leave it empty).
#[derive(Default)]
pub struct Extras {
    /// The header Navidrome takes the user from, which only the gateway sets: scan control asks Navidrome's scanner
    /// with it (`scan.rs`). None: no scan control.
    pub upstream_user_header: Option<hyper::header::HeaderName>,
    /// The settings the admin settings page shows (`config::Config::seen`).
    pub seen: Vec<crate::config::Seen>,
    pub mirror_enabled: bool,
    pub renditions_enabled: bool,
    /// `SONUS_RETIRE_LEGACY_UI`, and whether the web client is served here (web.rs): what the admin pages are told.
    pub legacy_retired: bool,
    pub web_serving: bool,
    /// Navidrome's tag mappings as its config has them (`Tags.*`); None: its defaults.
    pub tag_mappings: Option<Arc<crate::scanner::mappings::TagMappings>>,
    /// The Rust scanner, when it scans (`SONUS_SCANNER=rust`): scan control is its, not Navidrome's.
    pub rust_scanner: Option<crate::scanner::live::Live>,
}

/// Opens Navidrome's database and checks it; call when Navidrome answers (it migrates before it listens). The error
/// says why the server cannot run.
pub async fn local(shared: &Shared, upstream: &Uri, base_path: &str) -> Result<Local, String> {
    local_with(shared, upstream, base_path, Extras::default()).await
}

/// `local`, with what the management API needs beyond the shared settings.
pub async fn local_with(shared: &Shared, upstream: &Uri, base_path: &str, extras: Extras) -> Result<Local, String> {
    let alone = shared.library.alone;
    if alone && extras.rust_scanner.is_none() {
        return Err("without Navidrome the Rust scanner scans: it was not given".into());
    }
    let path = db::locate(&shared.data_folder, &shared.db_path)?;
    let keys = Keys::new(&shared.password_encryption_key);
    let opened = {
        let keys = keys.clone();
        let history = shared.library.enable_scrobble_history;
        tokio::task::spawn_blocking(move || -> Result<(Arc<Db>, Signer, Option<Signer>, Connect), String> {
            let db = Db::open(&path)?;
            db.read_blocking(|conn| Ok(db::check_sqlite(conn).and_then(|()| db::check_schema(conn)))).map_err(|e| e.to_string())??;
            let hashed = credentials::fill_key_hashes(&db, &keys).map_err(|e| format!("cannot prepare app passwords as API keys: {e}"))?;
            if hashed > 0 {
                info!(hashed, "app passwords made before API keys now work as API keys");
            }
            let signer = session_secret(&db, &keys)?;
            let public_signer = public_secret(&db, &keys);
            if public_signer.is_none() && alone {
                return Err("the database has no public secret (JWTPublicSecret), or one that cannot be opened".into());
            }
            if public_signer.is_none() {
                warn!("Navidrome's public secret (JWTPublicSecret) cannot be read: artists with pictures are left to Navidrome");
            }
            auth::store::prepare(&db)?;
            // the server's own tables (additive: Navidrome's are never altered), made at the first start
            let connect = Connect::new(connect::Setup { history, ..connect::Setup::new(db.clone()) })?;
            Ok((db, signer, public_signer, connect))
        })
        .await
        .map_err(|_| "the database check did not finish".to_string())??
    };
    let (opened, signer, public_signer, connect) = opened;
    info!(database = %opened.path().display(), schema = db::SCHEMA_VERSION, "Navidrome's database is the schema this server knows");
    let envelope = if alone { Envelope::own() } else { envelope(upstream, base_path).await? };
    let subsonic = Subsonic::new(Setup {
        db: opened.clone(),
        keys: keys.clone(),
        two_factor: shared.two_factor,
        limit: shared.auth_request_limit,
        window: shared.auth_window,
        envelope: envelope.clone(),
        frame_options: shared.frame_options.clone(),
    });
    let library = Library::new(library::Setup {
        db: opened.clone(),
        options: shared.library.clone(),
        envelope,
        frame_options: shared.frame_options.clone(),
        base_path: base_path.to_string(),
        public_signer,
    });
    let deezer = (shared.library.deezer && deezer::AVAILABLE).then(|| Arc::new(Deezer::new(deezer::Hosts::default(), shared.library.deezer_languages.clone())));
    if let Some(deezer) = &deezer {
        library.set_deezer(deezer.clone());
    }
    // the user's other devices hear of a like at once
    let devices = connect.clone();
    library.set_marked(move |user| devices.marks_changed(user));
    if let Some(tags) = &extras.tag_mappings {
        library.set_tags(tags);
    }
    let auth = Arc::new(Auth::new(auth::Setup {
        db: opened.clone(),
        keys: keys.clone(),
        two_factor: shared.two_factor,
        signer: signer.clone(),
        session_timeout: shared.session_timeout,
        limit: shared.auth_request_limit,
        window: shared.auth_window,
        base_path: base_path.to_string(),
        web_client: extras.web_serving,
        alone: shared.library.alone,
        frame_options: shared.frame_options.clone(),
        enable_gravatar: shared.enable_gravatar,
        auto_login: shared.dev_auto_login_username.clone(),
    }));
    let rust = extras.rust_scanner.map(|live| {
        let rust = crate::scanner::control::RustScanController::new(live, opened.clone());
        // Navidrome answers by now; its start-up reads whether a scan is in progress as it starts
        if !alone {
            rust.hold(crate::scanner::control::START_HOLD);
        }
        rust
    });
    let scan: Option<Arc<dyn ScanController>> = match &rust {
        Some(rust) => {
            let scan: Arc<dyn ScanController> = Arc::new(rust.clone());
            // Subsonic's scan methods are answered here then, whatever their format: never by Navidrome
            library.set_scan(scan.clone(), Some(signer.clone()));
            Some(scan)
        }
        None => {
            extras.upstream_user_header.map(|header| Arc::new(GoScanController::new(upstream, base_path, header, opened.clone())) as Arc<dyn ScanController>)
        }
    };
    let admin = Admin::new(admin::Setup {
        auth: auth.clone(),
        db: opened.clone(),
        keys,
        two_factor: shared.two_factor,
        signer,
        session_timeout: shared.session_timeout,
        auth_limit: shared.auth_request_limit,
        auth_window: shared.auth_window,
        read_limit: admin::DEFAULT_READ_LIMIT,
        write_limit: admin::DEFAULT_WRITE_LIMIT,
        rate_window: admin::DEFAULT_RATE_WINDOW,
        frame_options: shared.frame_options.clone(),
        enable_user_editing: shared.enable_user_editing,
        connect: Some(connect.clone()),
        scan,
        now_playing: Some(library.now_playing()),
        data_folder: std::path::PathBuf::from(&shared.data_folder),
        facts: admin::system::Facts {
            started: std::time::Instant::now(),
            two_factor: shared.two_factor,
            mirror_enabled: extras.mirror_enabled,
            renditions_enabled: extras.renditions_enabled,
            seen: extras.seen,
            legacy_retired: extras.legacy_retired,
            web_serving: extras.web_serving,
        },
        tag_mappings: extras.tag_mappings,
    });
    Ok(Local { subsonic, auth, admin, connect, library, db: opened, scanner: rust, deezer })
}

/// The playback library and the R2 mirror, when they are on. They run until the process ends.
pub fn start_renditions_and_mirror(
    gateway: &Gateway,
    db: Arc<Db>,
    data_folder: &str,
    renditions: Option<crate::renditions::Settings>,
    mirror: Option<crate::mirror::Settings>,
    ignore_dot_folders: bool,
) {
    let data_folder = std::path::PathBuf::from(data_folder);
    // Share the running playback library (including its configured directory) with the mirror. If it
    // is disabled or cannot start, the mirror still backs up originals and leaves playback copies alone.
    let mut running = None;
    if let (Some(settings), Some(library)) = (renditions, gateway.library()) {
        match crate::renditions::start(settings, db.clone(), data_folder.clone(), library.transcoder(), ignore_dot_folders) {
            Ok(active) => {
                library.set_renditions(active.clone());
                running = Some(active);
            }
            Err(e) => error!("playback library: {e}; the server runs without it"),
        }
    }
    // off without the owner's bucket and keys (SONUS_R2_*): then nothing of it runs
    if let Some(settings) = mirror {
        match crate::mirror::start(settings, db, data_folder, running, gateway.library().map(|library| library.cover_sizes())) {
            Ok(mirror) => {
                if let Some(library) = gateway.library() {
                    library.set_mirror(mirror);
                }
            }
            Err(e) => error!("R2 mirror: {e}; the server runs without it"),
        }
    }
}

/// The Rust scanner on the live database.
pub fn live_scanner(
    shared: &Shared,
    cfg: &crate::scanner::config::ScannerConfig,
    settings: &crate::config::RustScanner,
    database: std::path::PathBuf,
) -> crate::scanner::live::Live {
    if !settings.schedule.trim().is_empty() && settings.schedule.trim() != "0" {
        warn!(schedule = %settings.schedule, "Scanner.Schedule is set, but the Sonus scanner has no schedule (decision 2): new music comes in through the folder watcher and the start-up scan");
    }
    let data_folder = std::path::PathBuf::from(&shared.data_folder);
    let renditions = crate::renditions::folder(&|name| std::env::var(name).ok(), &data_folder);
    let live = crate::scanner::live::Live::new(database, data_folder, cfg.clone()).with_renditions(renditions);
    if shared.library.alone { live.alone() } else { live }
}

/// Closes Sonus Connect's connections and writes its sessions, when the gateway answers it.
pub async fn stop_connect(gateway: &Gateway) {
    if let Some(connect) = gateway.connect() {
        if tokio::time::timeout(Duration::from_secs(10), connect.stop()).await.is_err() {
            warn!("Sonus Connect's sessions were not written in 10 s");
        }
    }
}

/// The user name of the sign-in the server tries at Navidrome when it starts: nobody's.
pub const START_PROBE_USER: &str = "sonus-server-start-probe";

/// How Navidrome starts its Subsonic answers (version, type, its own version), so the answers given here carry the
/// very same. Asked with a sign-in that is nobody's, on purpose: checking it makes Navidrome open its user store, and
/// with that settle its password encryption (on a new database, or after `PasswordEncryptionKey` was set, it
/// re-encrypts the passwords it finds and notes the key, which it otherwise does at its first sign-in). After this
/// the server may write passwords itself (the first admin) without Navidrome mistaking them for old ones.
async fn envelope(upstream: &Uri, base_path: &str) -> Result<Envelope, String> {
    let authority = upstream.authority().ok_or("no upstream address")?;
    let nothing = crate::id::random_hex(16).map_err(|e| e.to_string())?;
    let target = format!("http://{authority}{}/rest/ping?u={START_PROBE_USER}&p={nothing}&v=1.16.1&c=sonus-server&f=json", base_path.trim_end_matches('/'));
    let client: Client<_, Empty<Bytes>> = Client::builder(TokioExecutor::new()).build_http();
    let mut last = String::new();
    for _ in 0..20 {
        let request = Request::get(&target).body(Empty::new()).map_err(|e| e.to_string())?;
        match tokio::time::timeout(Duration::from_secs(10), client.request(request)).await {
            Ok(Ok(response)) => {
                let status = response.status();
                match Limited::new(response.into_body(), 1 << 20).collect().await {
                    Ok(body) => match Envelope::from_json(&body.to_bytes()) {
                        Some(envelope) => return Ok(envelope),
                        None => last = format!("HTTP {status}, not a Subsonic answer"),
                    },
                    Err(e) => last = e.to_string(),
                }
            }
            Ok(Err(e)) => last = e.to_string(),
            Err(_) => last = "no answer in 10 s".into(),
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Err(format!("Navidrome did not answer a Subsonic request (http://{authority}/rest/ping): {last}"))
}
