//! Settings. The container keeps Navidrome's, and the gateway reads them as Navidrome does: its config file
//! (`ND_CONFIGFILE`, `navidrome.toml`), its `ND_*` environment variables and its command line, with the same names and
//! precedence (the environment over the file over the defaults). The gateway listens where Navidrome used to, believes
//! the proxies Navidrome believed, and starts Navidrome with its own decisions as environment variables, which win
//! over Navidrome's file. The gateway's own settings start with `SONUS_` and come from the environment only.

mod file;
pub(crate) mod flags;
pub mod settings;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use hyper::Uri;
use hyper::header::HeaderName;

/// Where Navidrome finds its config file (also what the scanner reads, `scanner::config`).
pub use file::locate as locate_config_file;
pub use file::{ConfigFile, Files, Kind, RealFiles, Value};

use crate::trust::TrustList;

/// Where Navidrome listens inside the container when the gateway runs it.
pub const DEFAULT_NAVIDROME_PORT: u16 = 4534;

#[derive(Debug)]
pub struct Config {
    /// Where clients connect.
    pub listen: SocketAddr,
    /// Navidrome's address, `http://127.0.0.1:4534` when the gateway runs it.
    pub upstream: Uri,
    /// How to run Navidrome; none when `SONUS_NAVIDROME_URL` points at one that runs on its own, and when there is none.
    pub navidrome: Option<NavidromeProcess>,
    /// `SONUS_NAVIDROME=off` (phase 8, step 8c; default `on`): there is no Navidrome, everything is answered here. The Rust
    /// scanner scans, and Navidrome's own interface is retired with it. `upstream` is nobody's then.
    pub alone: bool,
    /// The proxies in front of the gateway whose forwarding headers are believed (see `trust`).
    pub trusted: TrustList,
    /// Navidrome's external-auth user header, believed from trusted proxies only. None unless the setting names one:
    /// no user header is believed.
    pub user_header: Option<HeaderName>,
    /// The header Navidrome takes the signed-in user from. The gateway alone sets it, from `user_header` of a trusted
    /// proxy, and removes it from every other request. When no proxy is trusted it is a random name, so nothing that
    /// reaches Navidrome without the gateway (on 127.0.0.1) can sign in with a header either.
    pub upstream_user_header: HeaderName,
    /// `BaseURL`'s path (`/music`), empty when none. Requests pass through as they came (Navidrome serves under it);
    /// kept for the routes the gateway will answer itself.
    pub base_path: String,
    /// The config file read, if any.
    pub config_file: Option<PathBuf>,
    /// Navidrome's settings the server shares with it, for the parts it answers itself.
    pub shared: Shared,
    /// The R2 mirror (SONUS_R2_*); none: off, the default.
    pub mirror: Option<crate::mirror::Settings>,
    /// The playback library (SONUS_RENDITIONS_*); none: off, the default.
    pub renditions: Option<crate::renditions::Settings>,
    /// The Rust scanner scans instead of Navidrome's (`SONUS_SCANNER=rust`, step 7e); none: Navidrome's, the default.
    pub rust_scanner: Option<RustScanner>,
    /// The settings the admin settings page shows (`SHOWN_SETTINGS`, `SHOWN_SONUS_SETTINGS`), with where each came
    /// from; secrets are never kept here.
    pub seen: Vec<Seen>,
    /// The web client's folder (`SONUS_WEB_DIR`); none: the image's `/app/web` when it holds one (web.rs).
    pub web_dir: Option<PathBuf>,
    /// `SONUS_RETIRE_LEGACY_UI` (default off): Navidrome's own interface and its `/api` are no longer reached.
    pub retire_legacy_ui: bool,
    /// `EnforceNonRootUser`, when there is no Navidrome to heed it: the server does not run as root (`from_env`).
    pub never_root: bool,
    /// What the owner is to be told at the start, a line each: the settings that do nothing without Navidrome. Nothing
    /// while there is one.
    pub notes: Vec<String>,
}

/// What the Rust scanner does on its own (`SONUS_SCANNER=rust`): Navidrome's scanner settings as the owner set them,
/// before the gateway turned Navidrome's scanner off in its environment (`docs/scanner.md` §5.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustScanner {
    /// `Scanner.Enabled`: off, nothing scans by itself (no start-up scan, no folder watcher), as with Navidrome.
    pub enabled: bool,
    /// `Scanner.ScanOnStartup`: a quick scan once the server is up.
    pub scan_on_startup: bool,
    /// `Scanner.Schedule` as written: the Rust scanner has no schedule (decision 2), so one set is only warned of. Empty
    /// without Navidrome: `Config::notes` tells of it then.
    pub schedule: String,
}

/// Where a setting's value came from, as the admin settings page shows it (read only: `docs/sonus-admin.md` §10,
/// decision 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Not set anywhere: the default.
    Default,
    /// Navidrome's config file.
    File,
    /// The command line (`--baseurl`, `--datafolder`, `--sessiontimeout`).
    CommandLine,
    /// An environment variable.
    Environment,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Default => "default",
            Source::File => "file",
            Source::CommandLine => "commandLine",
            Source::Environment => "environment",
        }
    }
}

/// One setting as the server read it, for the admin settings page: Navidrome's by its lowercase dotted name, the
/// server's own by its variable. `value` is the text as written; None when unset, and always for a secret.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    pub name: &'static str,
    pub value: Option<String>,
    pub source: Source,
}

/// Navidrome's settings the admin settings page shows (lowercase dotted names, as `Navidrome::get` takes them), without
/// Navidrome those still in force (`settings::in_force`). No secret is among them but `passwordencryptionkey`, whose
/// value is never kept (`SECRET_SETTINGS`).
pub const SHOWN_SETTINGS: &[&str] = &[
    "baseurl",
    "address",
    "port",
    "datafolder",
    "musicfolder",
    "cachefolder",
    "dbpath",
    "loglevel",
    "scanner.enabled",
    "scanner.schedule",
    "scanner.watcherwait",
    "scanner.scanonstartup",
    "sonus.twofactor",
    "sessiontimeout",
    "authrequestlimit",
    "authwindowlength",
    "enableuserediting",
    "extauth.trustedsources",
    "extauth.userheader",
    "passwordencryptionkey",
    "devautologinusername",
    "httpheaders.frameoptions",
    "defaultdownsamplingformat",
    "transcodingcachesize",
    "imagecachesize",
    "ffmpegpath",
    "transcoding.maxconcurrent",
    "enablescrobblehistory",
    "search.backend",
    "subsonic.defaultreportrealpath",
];

/// The server's own settings the admin settings page shows (environment only).
pub const SHOWN_SONUS_SETTINGS: &[&str] = &[
    "SONUS_LOG",
    "SONUS_NAVIDROME",
    "SONUS_SCANNER",
    "SONUS_WEB_DIR",
    "SONUS_RETIRE_LEGACY_UI",
    "SONUS_RENDITIONS_ENABLED",
    "SONUS_RENDITIONS_DIR",
    "SONUS_RENDITIONS_CONCURRENCY",
    "SONUS_RENDITIONS_HOURS",
    "SONUS_RENDITIONS_DELETE_BRAKE",
    "SONUS_RENDITIONS_MIN_FREE",
    "SONUS_R2_ACCOUNT_ID",
    "SONUS_R2_BUCKET",
    "SONUS_R2_ACCESS_KEY_ID",
    "SONUS_R2_SECRET_ACCESS_KEY",
    "SONUS_R2_UPLOAD_RATE",
    "SONUS_R2_UPLOAD_HOURS",
    "SONUS_R2_DAILY_UPLOAD",
    "SONUS_R2_REDIRECT",
    "SONUS_R2_DELETE_BRAKE",
];

/// Settings whose value is never kept nor shown: only whether they are set.
pub const SECRET_SETTINGS: &[&str] =
    &["passwordencryptionkey", "SONUS_R2_ACCOUNT_ID", "SONUS_R2_BUCKET", "SONUS_R2_ACCESS_KEY_ID", "SONUS_R2_SECRET_ACCESS_KEY"];

/// Navidrome's settings that the parts of the server answered here need too, read as Navidrome reads them.
#[derive(Clone, PartialEq)]
pub struct Shared {
    /// `DataFolder` (default: the working directory).
    pub data_folder: String,
    /// `DbPath`, empty when unset: `navidrome.db` in the data folder (see `db::locate`).
    pub db_path: String,
    /// `MusicFolder` (default `music` in the working directory), which every start writes into the library's row, and
    /// `EnableScheduledDBAnalyze` (default on): read, and heeded, only without Navidrome, which does both.
    pub music_folder: String,
    pub scheduled_analyze: bool,
    /// `PasswordEncryptionKey`, empty when unset (see `secrets`). Never logged.
    pub password_encryption_key: String,
    /// `AuthRequestLimit` (default 5): failed sign-ins allowed per window; 0 or less turns the limit off.
    pub auth_request_limit: i64,
    /// `AuthWindowLength` (default 20 s).
    pub auth_window: Duration,
    /// `Sonus.TwoFactor` (default required).
    pub two_factor: TwoFactor,
    /// `HTTPHeaders.FrameOptions` (default DENY): the `X-Frame-Options` Navidrome answers with.
    pub frame_options: String,
    /// `SessionTimeout` (default 48 h): how long a web session's token is valid; Navidrome renews it at every use.
    pub session_timeout: Duration,
    /// `EnableGravatar` (default off): a sign-in's answer carries the user's Gravatar address.
    pub enable_gravatar: bool,
    /// `EnableUserEditing` (default on): whether non-admin users may edit their own profile and password.
    pub enable_user_editing: bool,
    /// `DevAutoLoginUsername`, empty when unset: Navidrome's development setting that signs everyone in as this user.
    pub dev_auto_login_username: String,
    /// The settings that change what the library's answers look like (`library`).
    pub library: LibraryOptions,
}

/// Navidrome's settings that change the answers of the library methods answered here (`library`), with Navidrome's
/// defaults (`conf/configuration.go`).
#[derive(Clone, Debug, PartialEq)]
pub struct LibraryOptions {
    /// `Subsonic.AppendSubtitle` (default on): a song's title is followed by its subtitle tag.
    pub append_subtitle: bool,
    /// `Subsonic.AppendAlbumVersion` (default on): an album's name is followed by its version tag.
    pub append_album_version: bool,
    /// `Subsonic.EnableAverageRating` (default on): `averageRating` is part of the answers.
    pub enable_average_rating: bool,
    /// `EnableScrobbleHistory`: a play also writes a row in `scrobbles`.
    pub enable_scrobble_history: bool,
    /// `Subsonic.ArtistParticipations` (default off): an artist's albums include those they only appear on.
    pub artist_participations: bool,
    /// `Subsonic.LegacyClients` (default `DSub`): clients that get no OpenSubsonic fields.
    pub legacy_clients: String,
    /// `Subsonic.MinimalClients` (default `SubMusic`): clients that get a song's id and title only.
    pub minimal_clients: String,
    /// `PreferSortTags` (default off): sort tags come before the names made for ordering, in `sortName` and in lists.
    pub prefer_sort_tags: bool,
    /// `EnableNaturalSorting` (default off): numbers inside names sort by their value.
    pub enable_natural_sorting: bool,
    /// `RecentlyAddedByModTime` (default off): "created" and the newest list go by a file's change time.
    pub recently_added_by_mod_time: bool,
    /// `AlbumPlayCountMode` is `normalized` (default `absolute`): an album's play count is divided by its songs.
    pub normalized_album_play_count: bool,
    /// `EnableMediaFileCoverArt` (default on): a song with a picture of its own shows it.
    pub enable_media_file_cover_art: bool,
    /// `IgnoredArticles` (default `The El La Los Las Le Les Os As O A`).
    pub ignored_articles: String,
    /// `Search.Backend` is `legacy` (default `fts`), and `Search.FullString` (default off).
    pub legacy_search: bool,
    pub search_full_string: bool,
    /// `SmartPlaylistRefreshDelay` (default 5 s): how long a smart playlist's songs are good (`validUntil`).
    pub smart_playlist_refresh_delay: Duration,
    /// `LyricsPriority` (default `.ttml,.yaml,.yml,.elrc,.lrc,.srt,.txt,embedded`): where lyrics are looked for, in order.
    pub lyrics_priority: String,
    /// `CoverArtQuality` (default 75) and `EnableWebPEncoding` (default off): how resized covers are encoded, which
    /// is part of what Navidrome caches them under.
    pub cover_art_quality: i64,
    pub enable_webp_encoding: bool,
    /// `ImageCacheSize` (default `100MB`; `0`: no cache of resized covers).
    pub image_cache_size: String,
    /// `DataFolder`, and `CacheFolder` (empty: `cache` in the data folder): where Navidrome keeps its image store and
    /// its cache of resized covers.
    pub data_folder: String,
    pub cache_folder: String,
    /// `DefaultDownsamplingFormat` (default `opus`): what a stream asked for at a lower bit rate is transcoded to.
    pub default_downsampling_format: String,
    /// `FFmpegPath` (empty: `ffmpeg` on the `PATH`) and `TranscodingCacheSize` (default `100MB`; `0`: no cache).
    pub ffmpeg_path: String,
    pub transcoding_cache_size: String,
    /// `Transcoding.MaxConcurrent`, `Transcoding.MaxConcurrentPerUser` (0: no cap; over one, Navidrome answers 429)
    /// and `Transcoding.EnableCancellation` (a transcode ends when its client goes).
    pub transcode_max_concurrent: i64,
    pub transcode_max_per_user: i64,
    pub transcode_enable_cancellation: bool,
    /// `MaxImageSize` (default `20MB`): the most a picture may be, to be taken as a cover or to be resized.
    pub max_image_size: String,
    /// `MaxImageUploadSize` (default `10MB`), which `MaxImageSize` is at least.
    pub max_image_upload_size: String,
    /// `CoverArtPriority`, `ArtistArtPriority` and `ArtistImageFolder`: where an album's cover and an artist's picture are
    /// looked for, in order (artwork/find.rs).
    pub cover_art_priority: String,
    pub artist_art_priority: String,
    pub artist_image_folder: String,
    /// `DiscArtPriority`: where a disc's cover is looked for, in order.
    pub disc_art_priority: String,
    /// `ShareURL` and `BaseURL`: the address of the public links Navidrome writes (`artistImageUrl`).
    pub share_url: String,
    pub base_url: String,
    /// `Subsonic.DefaultReportRealPath` (default off): a new player's `ReportRealPath`.
    pub default_report_real_path: bool,
    /// `EnableDownloads`, `EnableSharing`, `EnableArtworkUpload` (all on by default), and who may use the jukebox
    /// (`Jukebox.Enabled`, off; `Jukebox.AdminOnly`, on): only what `getUser` says the user may do.
    pub enable_downloads: bool,
    pub enable_sharing: bool,
    pub enable_artwork_upload: bool,
    pub jukebox: Jukebox,
    /// Whether Deezer may be asked about artists: `EnableExternalServices`, `Deezer.Enabled` and `Agents` naming it
    /// (all so by default); and `Deezer.Language`, the languages to ask for in order (default `en`).
    pub deezer: bool,
    pub deezer_languages: Vec<String>,
    /// There is no Navidrome a request could be left to (`Config::alone`).
    pub alone: bool,
    /// What the settings about covers come to (`ConfigFingerprint`): others mean that covers were found by other rules.
    pub artwork_settings: String,
}

/// Who may use Navidrome's jukebox.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Jukebox {
    Off,
    Admins,
    Everyone,
}

impl Default for LibraryOptions {
    fn default() -> Self {
        LibraryOptions {
            append_subtitle: true,
            append_album_version: true,
            enable_average_rating: true,
            enable_scrobble_history: true,
            artist_participations: false,
            legacy_clients: "DSub".into(),
            minimal_clients: "SubMusic".into(),
            prefer_sort_tags: false,
            enable_natural_sorting: false,
            recently_added_by_mod_time: false,
            normalized_album_play_count: false,
            enable_media_file_cover_art: true,
            ignored_articles: "The El La Los Las Le Les Os As O A".into(),
            legacy_search: false,
            search_full_string: false,
            smart_playlist_refresh_delay: Duration::from_secs(5),
            lyrics_priority: ".ttml,.yaml,.yml,.elrc,.lrc,.srt,.txt,embedded".into(),
            cover_art_quality: 75,
            enable_webp_encoding: false,
            image_cache_size: "100MB".into(),
            data_folder: ".".into(),
            cache_folder: String::new(),
            default_downsampling_format: "opus".into(),
            ffmpeg_path: String::new(),
            transcoding_cache_size: "100MB".into(),
            transcode_max_concurrent: 0,
            transcode_max_per_user: 0,
            transcode_enable_cancellation: false,
            max_image_size: "20MB".into(),
            max_image_upload_size: "10MB".into(),
            cover_art_priority: "cover.*, folder.*, front.*, embedded, external".into(),
            artist_art_priority: "artist.*, album/artist.*, external".into(),
            artist_image_folder: String::new(),
            disc_art_priority: "disc*.*, cd*.*, cover.*, folder.*, front.*, discsubtitle, embedded".into(),
            share_url: String::new(),
            base_url: String::new(),
            default_report_real_path: false,
            enable_downloads: true,
            enable_sharing: true,
            enable_artwork_upload: true,
            jukebox: Jukebox::Off,
            deezer: true,
            deezer_languages: vec!["en".into()],
            // (of the settings above; config.rs's tests hold it to them)
            artwork_settings: "84abfd76cc3c3d5d".into(),
            alone: false,
        }
    }
}

/// Navidrome's `parseLanguages`: comma-separated, `en` when none is named.
fn languages(text: &str) -> Vec<String> {
    let named: Vec<String> = text.split(',').map(str::trim).filter(|name| !name.is_empty()).map(str::to_string).collect();
    if named.is_empty() { vec!["en".into()] } else { named }
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // the key stays out of logs and test output
        f.debug_struct("Shared")
            .field("data_folder", &self.data_folder)
            .field("db_path", &self.db_path)
            .field("music_folder", &self.music_folder)
            .field("scheduled_analyze", &self.scheduled_analyze)
            .field("password_encryption_key", &if self.password_encryption_key.is_empty() { "(unset)" } else { "(set)" })
            .field("auth_request_limit", &self.auth_request_limit)
            .field("auth_window", &self.auth_window)
            .field("two_factor", &self.two_factor)
            .field("frame_options", &self.frame_options)
            .field("session_timeout", &self.session_timeout)
            .field("enable_gravatar", &self.enable_gravatar)
            .field("enable_user_editing", &self.enable_user_editing)
            .field("dev_auto_login_username", &self.dev_auto_login_username)
            .field("library", &self.library)
            .finish()
    }
}

impl Default for Shared {
    fn default() -> Self {
        Shared {
            data_folder: ".".into(),
            db_path: String::new(),
            music_folder: "music".into(),
            scheduled_analyze: true,
            password_encryption_key: String::new(),
            auth_request_limit: 5,
            auth_window: DEFAULT_AUTH_WINDOW,
            two_factor: TwoFactor::Required,
            frame_options: "DENY".into(),
            session_timeout: DEFAULT_SESSION_TIMEOUT,
            enable_gravatar: false,
            enable_user_editing: true,
            dev_auto_login_username: String::new(),
            library: LibraryOptions::default(),
        }
    }
}

/// Navidrome's `consts.DefaultSessionTimeout`.
pub const DEFAULT_SESSION_TIMEOUT: Duration = Duration::from_secs(48 * 3600);

/// Navidrome's `consts.DefaultAuthWindowLength`.
pub const DEFAULT_AUTH_WINDOW: Duration = Duration::from_secs(20);

/// The fork's two-step verification policy (`Sonus.TwoFactor`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TwoFactor {
    /// Everyone: a user without it sets it up at the next web sign-in.
    Required,
    /// Each user decides.
    Optional,
    /// Neither asked nor checked.
    Off,
}

impl TwoFactor {
    /// As the fork's `twofactor.CurrentMode`: anything unknown is Required.
    pub fn parse(value: &str) -> TwoFactor {
        match value.trim().to_lowercase().as_str() {
            "optional" => TwoFactor::Optional,
            "off" => TwoFactor::Off,
            _ => TwoFactor::Required,
        }
    }
}

#[derive(Debug, Clone)]
pub struct NavidromeProcess {
    pub bin: PathBuf,
    pub port: u16,
    /// The container's own arguments, passed on to Navidrome.
    pub args: Vec<OsString>,
    /// Set in Navidrome's environment over the container's: the gateway's decisions, which outrank its config file.
    pub env: Vec<(String, String)>,
    /// Removed from Navidrome's environment.
    pub env_remove: Vec<String>,
}

impl NavidromeProcess {
    /// With the Rust scanner: Navidrome gets the very PIDs the Rust scanner resolved (`ND_PID_TRACK`, `ND_PID_ALBUM`,
    /// over its config file), so that the two never compute ids differently and Navidrome's start-up never sees a PID
    /// change the Rust scanner did not (`pidHashChanged`, which scans whatever `Scanner.Enabled` says).
    pub fn pin_pids(&mut self, track: &str, album: &str) {
        self.env.retain(|(name, _)| name != "ND_PID_TRACK" && name != "ND_PID_ALBUM");
        self.env.push(("ND_PID_TRACK".into(), track.into()));
        self.env.push(("ND_PID_ALBUM".into(), album.into()));
    }
}

/// Where the settings come from: the environment (or a stand-in, in tests), the arguments, the filesystem.
pub struct Sources<'a> {
    pub var: &'a dyn Fn(&str) -> Option<String>,
    pub args: Vec<OsString>,
    pub files: &'a dyn Files,
}

impl Config {
    pub fn from_env() -> Result<Config, String> {
        let config = Self::load(Sources { var: &|name| std::env::var(name).ok(), args: std::env::args_os().skip(1).collect(), files: &RealFiles })?;
        // (the server only: `docker exec` runs its commands as root, whoever the server is)
        if config.never_root && as_root() {
            return Err("EnforceNonRootUser is on, but this server runs as root".into());
        }
        Ok(config)
    }

    pub fn load(sources: Sources) -> Result<Config, String> {
        let var = sources.var;
        let alone = match get(var, "SONUS_NAVIDROME").as_deref().map(str::trim) {
            None | Some("") | Some("on") => false,
            Some("off") => true,
            Some(other) => return Err(format!("SONUS_NAVIDROME={other}: on (Navidrome runs behind this server, the default) or off")),
        };
        let flags = flags::scan(&sources.args, alone)?;
        let file = match file::locate(flags.config_file.as_deref(), var("ND_CONFIGFILE"), sources.files) {
            Some(path) => Some(ConfigFile::read(&path, sources.files)?),
            None => None,
        };
        let nd = Navidrome { var, flags: flags.settings, alone, file: file.as_ref() };
        if let Some(file) = &file {
            // these would outrank the environment the gateway gives Navidrome (see Navidrome::get); with the Rust scanner,
            // so would the scanner settings that keep Navidrome's scanner off. Without Navidrome too: what this server
            // took one way in front of Navidrome it must not take another way now (other PIDs are other ids).
            let rust_scanner = alone || get(var, "SONUS_SCANNER").as_deref().map(str::trim) == Some("rust");
            let scanner_keys: &[&str] =
                if rust_scanner { &["scanner.enabled", "scanner.schedule", "scanner.scanonstartup", "pid.track", "pid.album"] } else { &[] };
            for name in ["address", "port", "extauth.trustedsources", "extauth.userheader"].iter().chain(scanner_keys) {
                if file.get_env_named(name).is_some() {
                    let env = env_name(name);
                    if alone {
                        return Err(format!("{}: {env} is a variable's name, not a setting's: write it as {name} in the file", file.path.display()));
                    }
                    return Err(format!(
                        "{}: {env} is set in the file, where Navidrome takes it over its environment; the Sonus server sets \
                         it for Navidrome, so write it as {name} instead",
                        file.path.display()
                    ));
                }
            }
        }

        let tls = [nd.get("tlscert")?, nd.get("tlskey")?];
        if tls.iter().flatten().any(|v| !v.trim().is_empty()) {
            return Err("TLSCert/TLSKey are set, but the Sonus server serves plain HTTP: put TLS in a proxy in front of it, \
                        or unset them"
                .into());
        }
        let address = nd.get("address")?.map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).unwrap_or_else(|| "0.0.0.0".into());
        if address.starts_with("unix:") {
            return Err(format!("Address={address}: the Sonus server listens on TCP only"));
        }
        let ip: IpAddr = address.trim_start_matches('[').trim_end_matches(']').parse().map_err(|_| format!("Address={address} is not an IP address"))?;
        let port = parse_port(nd.get("port")?, "Port", 4533)?;
        let listen = SocketAddr::new(ip, port);

        // not trimmed: Navidrome checks the peer against the entries as they are written (trust.rs)
        let trusted = TrustList::parse(&nd.get_renamed("extauth.trustedsources", "reverseproxywhitelist")?.unwrap_or_default());
        // Unlike Navidrome, no default: naming the proxy (so that clients have their own addresses) must not also
        // let a header sign users in, which a proxy passes on from the client unless it was told not to. An empty
        // environment value reads as not set, so "none" says it there.
        let user_header = nd.get_renamed("extauth.userheader", "reverseproxyuserheader")?.unwrap_or_default();
        let user_header = match user_header.trim() {
            "" => None,
            none if none.eq_ignore_ascii_case("none") => None,
            name => Some(HeaderName::try_from(name).map_err(|_| format!("ExtAuth.UserHeader={name} is not a header name"))?),
        };
        if let Some(name) = &user_header {
            if crate::gateway::is_managed_header(name) {
                return Err(format!("ExtAuth.UserHeader={name}: a header the gateway sets or removes itself, so it cannot carry the user"));
            }
        }
        let base_path = nd.get("baseurl")?.map(|url| base_path(&url)).unwrap_or_default();
        let defaults = Shared::default();
        let shared = Shared {
            data_folder: nd.get("datafolder")?.unwrap_or(defaults.data_folder),
            db_path: nd.get("dbpath")?.unwrap_or_default(),
            music_folder: nd.get_alone("musicfolder")?.unwrap_or(defaults.music_folder),
            scheduled_analyze: !alone || nd.get_bool("enablescheduleddbanalyze")?.unwrap_or(true),
            password_encryption_key: nd.get("passwordencryptionkey")?.unwrap_or_default(),
            auth_request_limit: match nd.get("authrequestlimit")? {
                Some(v) => v.trim().parse().map_err(|_| format!("AuthRequestLimit={v} is not a number"))?,
                None => defaults.auth_request_limit,
            },
            auth_window: match nd.get("authwindowlength")? {
                // Navidrome: a negative length falls back to the default, and so does none at all
                Some(v) => match parse_go_duration(&v).ok_or_else(|| format!("AuthWindowLength={v} is not a duration (20s, 1m30s)"))? {
                    Some(window) if !window.is_zero() => window,
                    _ => DEFAULT_AUTH_WINDOW,
                },
                None => defaults.auth_window,
            },
            two_factor: nd.get("sonus.twofactor")?.map(|v| TwoFactor::parse(&v)).unwrap_or(defaults.two_factor),
            frame_options: match nd.get("httpheaders.frameoptions")? {
                None => nd.get_alone(OLD_FRAME_OPTIONS)?,
                set => set,
            }
            .filter(|v| !v.is_empty())
            .unwrap_or(defaults.frame_options),
            session_timeout: match nd.get("sessiontimeout")? {
                // Navidrome: a negative timeout falls back to the default
                Some(v) => parse_go_duration(&v).ok_or_else(|| format!("SessionTimeout={v} is not a duration (48h, 30m)"))?.unwrap_or(DEFAULT_SESSION_TIMEOUT),
                None => defaults.session_timeout,
            },
            enable_gravatar: match nd.get_bool("enablegravatar")? {
                Some(v) => v,
                None => defaults.enable_gravatar,
            },
            enable_user_editing: nd.get_bool("enableuserediting")?.unwrap_or(defaults.enable_user_editing),
            dev_auto_login_username: nd.get("devautologinusername")?.unwrap_or_default(),
            library: {
                let d = defaults.library;
                let options = LibraryOptions {
                    append_subtitle: nd.get_bool("subsonic.appendsubtitle")?.unwrap_or(d.append_subtitle),
                    append_album_version: nd.get_bool("subsonic.appendalbumversion")?.unwrap_or(d.append_album_version),
                    enable_average_rating: nd.get_bool("subsonic.enableaveragerating")?.unwrap_or(d.enable_average_rating),
                    enable_scrobble_history: nd.get_bool("enablescrobblehistory")?.unwrap_or(d.enable_scrobble_history),
                    artist_participations: nd.get_bool("subsonic.artistparticipations")?.unwrap_or(d.artist_participations),
                    legacy_clients: nd.get("subsonic.legacyclients")?.unwrap_or(d.legacy_clients),
                    minimal_clients: nd.get("subsonic.minimalclients")?.unwrap_or(d.minimal_clients),
                    prefer_sort_tags: nd.get_bool("prefersorttags")?.unwrap_or(d.prefer_sort_tags),
                    enable_natural_sorting: nd.get_bool("enablenaturalsorting")?.unwrap_or(d.enable_natural_sorting),
                    recently_added_by_mod_time: nd.get_bool("recentlyaddedbymodtime")?.unwrap_or(d.recently_added_by_mod_time),
                    // Navidrome compares the value as written: anything but "normalized" counts plays as they are
                    normalized_album_play_count: nd.get("albumplaycountmode")?.is_some_and(|mode| mode == "normalized"),
                    enable_media_file_cover_art: nd.get_bool("enablemediafilecoverart")?.unwrap_or(d.enable_media_file_cover_art),
                    ignored_articles: nd.get("ignoredarticles")?.unwrap_or(d.ignored_articles),
                    // Navidrome: trimmed and lowercased; anything but "legacy" is the FTS5 search
                    legacy_search: nd.get("search.backend")?.is_some_and(|backend| backend.trim().eq_ignore_ascii_case("legacy")),
                    search_full_string: match nd.get_bool("search.fullstring")? {
                        Some(v) => v,
                        // the option's old name, which Navidrome still reads when the new one is set nowhere
                        None => nd.get_bool("searchfullstring")?.unwrap_or(d.search_full_string),
                    },
                    smart_playlist_refresh_delay: match nd.get("smartplaylistrefreshdelay")? {
                        // Navidrome: a negative delay falls back to the default
                        Some(v) => parse_go_duration(&v)
                            .ok_or_else(|| format!("SmartPlaylistRefreshDelay={v} is not a duration (5s, 1m)"))?
                            .unwrap_or(d.smart_playlist_refresh_delay),
                        None => d.smart_playlist_refresh_delay,
                    },
                    lyrics_priority: nd.get("lyricspriority")?.unwrap_or(d.lyrics_priority),
                    cover_art_quality: match nd.get_renamed("coverartquality", "coverjpegquality")? {
                        Some(v) => v.trim().parse().map_err(|_| format!("CoverArtQuality={v} is not a number"))?,
                        None => d.cover_art_quality,
                    },
                    enable_webp_encoding: nd.get_bool("enablewebpencoding")?.unwrap_or(d.enable_webp_encoding),
                    image_cache_size: nd.get("imagecachesize")?.unwrap_or(d.image_cache_size),
                    data_folder: nd.get("datafolder")?.unwrap_or(d.data_folder),
                    cache_folder: nd.get("cachefolder")?.unwrap_or_default(),
                    default_downsampling_format: nd.get("defaultdownsamplingformat")?.unwrap_or(d.default_downsampling_format),
                    ffmpeg_path: nd.get("ffmpegpath")?.unwrap_or_default(),
                    transcoding_cache_size: nd.get("transcodingcachesize")?.unwrap_or(d.transcoding_cache_size),
                    transcode_max_concurrent: match nd.get("transcoding.maxconcurrent")? {
                        Some(v) => v.trim().parse().map_err(|_| format!("Transcoding.MaxConcurrent={v} is not a number"))?,
                        None => 0,
                    },
                    transcode_max_per_user: match nd.get("transcoding.maxconcurrentperuser")? {
                        Some(v) => v.trim().parse().map_err(|_| format!("Transcoding.MaxConcurrentPerUser={v} is not a number"))?,
                        None => 0,
                    },
                    transcode_enable_cancellation: match nd.get_bool("transcoding.enablecancellation")? {
                        Some(v) => v,
                        None => nd.get_bool("enabletranscodingcancellation")?.unwrap_or(false),
                    },
                    max_image_size: nd.get("maximagesize")?.unwrap_or(d.max_image_size),
                    max_image_upload_size: nd.get("maximageuploadsize")?.unwrap_or(d.max_image_upload_size),
                    cover_art_priority: nd.get("coverartpriority")?.unwrap_or(d.cover_art_priority),
                    artist_art_priority: nd.get("artistartpriority")?.unwrap_or(d.artist_art_priority),
                    artist_image_folder: nd.get("artistimagefolder")?.unwrap_or_default(),
                    disc_art_priority: nd.get("discartpriority")?.unwrap_or(d.disc_art_priority),
                    share_url: nd.get("shareurl")?.unwrap_or_default(),
                    base_url: nd.get("baseurl")?.unwrap_or_default(),
                    default_report_real_path: nd.get_bool("subsonic.defaultreportrealpath")?.unwrap_or(false),
                    enable_downloads: nd.get_bool("enabledownloads")?.unwrap_or(d.enable_downloads),
                    enable_sharing: nd.get_bool("enablesharing")?.unwrap_or(d.enable_sharing),
                    enable_artwork_upload: nd.get_bool("enableartworkupload")?.unwrap_or(d.enable_artwork_upload),
                    jukebox: match (nd.get_bool("jukebox.enabled")?.unwrap_or(false), nd.get_bool("jukebox.adminonly")?.unwrap_or(true)) {
                        (false, _) => Jukebox::Off,
                        (true, true) => Jukebox::Admins,
                        (true, false) => Jukebox::Everyone,
                    },
                    // Navidrome splits `Agents` at its commas and takes each name as it is, spaces included
                    deezer: nd.get_bool("enableexternalservices")?.unwrap_or(true)
                        && nd.get_bool("deezer.enabled")?.unwrap_or(true)
                        && nd.get("agents")?.is_none_or(|agents| agents.split(',').any(|name| name == "deezer")),
                    deezer_languages: languages(&nd.get("deezer.language")?.unwrap_or_default()),
                    alone,
                    artwork_settings: {
                        // the values as Navidrome has them, whether this server heeds them or not
                        let on = |name: &str, or: bool| Ok::<_, String>(nd.get_bool(name)?.unwrap_or(or).to_string());
                        let priority = |name: &str, or: &str| Ok::<_, String>(nd.get(name)?.unwrap_or(or.into()));
                        // (without outside services Navidrome clears these two)
                        let outside = nd.get_bool("enableexternalservices")?.unwrap_or(true);
                        crate::artwork::settings_fingerprint([
                            &priority("coverartpriority", "cover.*, folder.*, front.*, embedded, external")?,
                            &priority("artistartpriority", "artist.*, album/artist.*, external")?,
                            &priority("artistimagefolder", "")?,
                            &if outside { priority("agents", "deezer,lastfm,listenbrainz")? } else { String::new() },
                            &outside.to_string(),
                            &if outside { on("enablem3uexternalalbumart", false)? } else { "false".into() },
                        ])
                    },
                };
                // what only Navidrome did is not to be waited for, nor told to clients as if it were there
                if alone {
                    LibraryOptions {
                        legacy_search: false,
                        search_full_string: false,
                        enable_webp_encoding: false,
                        share_url: String::new(),
                        jukebox: Jukebox::Off,
                        ..options
                    }
                } else {
                    options
                }
            },
        };

        let rust_scanner = match get(var, "SONUS_SCANNER").as_deref().map(str::trim) {
            Some("go") if alone => {
                return Err("SONUS_NAVIDROME=off needs SONUS_SCANNER=rust: without Navidrome there is no scanner of Navidrome's".into());
            }
            None | Some("") | Some("go") if !alone => None,
            None | Some("" | "rust") => Some(RustScanner {
                enabled: nd.get_bool("scanner.enabled")?.unwrap_or(true),
                scan_on_startup: nd.get_bool("scanner.scanonstartup")?.unwrap_or(true),
                schedule: if alone { String::new() } else { nd.get("scanner.schedule")?.unwrap_or_default() },
            }),
            Some(other) => return Err(format!("SONUS_SCANNER={other}: go (Navidrome's scanner, the default) or rust")),
        };
        if alone {
            if get(var, "SONUS_NAVIDROME_URL").is_some() {
                return Err("SONUS_NAVIDROME=off and SONUS_NAVIDROME_URL are both set: is there a Navidrome or not?".into());
            }
            if user_header.is_some() {
                return Err(format!("SONUS_NAVIDROME=off: {}", settings::refusal("ExtAuth.UserHeader")));
            }
        }
        let notes = if alone { settings::without_navidrome(&nd)? } else { Vec::new() };
        let never_root = alone && nd.get_bool("enforcenonrootuser")?.unwrap_or(false);
        let (upstream, navidrome, upstream_user_header) = match get(var, "SONUS_NAVIDROME_URL") {
            // an address nobody listens at: nothing is asked of it
            _ if alone => ("http://127.0.0.1:1".parse().expect("a valid URI"), None, unguessable_header()),
            Some(_) if rust_scanner.is_some() => {
                return Err("SONUS_SCANNER=rust needs the Navidrome this server runs (not SONUS_NAVIDROME_URL): only then is its scanner kept off".into());
            }
            Some(url) => {
                let uri: Uri = url.trim_end_matches('/').parse().map_err(|_| format!("SONUS_NAVIDROME_URL={url} is not a URL"))?;
                if uri.scheme_str() != Some("http") || uri.authority().is_none() {
                    return Err(format!("SONUS_NAVIDROME_URL={url}: an http:// address is needed"));
                }
                // a Navidrome with its own settings: it believes the header it was told to
                let upstream_user_header = user_header.clone().unwrap_or(HeaderName::from_static("remote-user"));
                (uri, None, upstream_user_header)
            }
            None => {
                let internal = parse_port(get(var, "SONUS_NAVIDROME_PORT"), "SONUS_NAVIDROME_PORT", DEFAULT_NAVIDROME_PORT)?;
                if internal == port {
                    return Err(format!("Navidrome's port ({internal}) is the gateway's own: set SONUS_NAVIDROME_PORT to another"));
                }
                let bin = get(var, "SONUS_NAVIDROME_BIN").map(PathBuf::from).unwrap_or_else(default_navidrome_bin);
                let uri = format!("http://127.0.0.1:{internal}").parse().expect("a valid URI");
                let upstream_user_header = match &user_header {
                    Some(name) if !trusted.is_empty() => name.clone(),
                    _ => unguessable_header(),
                };
                let env = vec![
                    ("ND_ADDRESS".into(), "127.0.0.1".into()),
                    ("ND_PORT".into(), internal.to_string()),
                    // Only the gateway reaches it, and the gateway has already decided who the client is (trust.rs): its
                    // X-Real-IP is the client's address, and the user header it sets came from a trusted proxy.
                    ("ND_EXTAUTH_TRUSTEDSOURCES".into(), "127.0.0.1/32".into()),
                    ("ND_EXTAUTH_USERHEADER".into(), upstream_user_header.as_str().into()),
                ];
                let mut env = env;
                if rust_scanner.is_some() {
                    // the Rust scanner scans: Navidrome's never does (its watcher and schedule start only when enabled;
                    // its start-up scan also has conditions it does not check, which the gateway clears first)
                    env.push(("ND_SCANNER_ENABLED".into(), "false".into()));
                    env.push(("ND_SCANNER_SCHEDULE".into(), "0".into()));
                    env.push(("ND_SCANNER_SCANONSTARTUP".into(), "false".into()));
                }
                let env_remove = vec!["ND_REVERSEPROXYWHITELIST".into(), "ND_REVERSEPROXYUSERHEADER".into()];
                (uri, Some(NavidromeProcess { bin, port: internal, args: sources.args, env, env_remove }), upstream_user_header)
            }
        };
        let mirror = crate::mirror::Settings::from_env(var)?;
        let renditions = crate::renditions::Settings::from_env(var)?;
        let web_dir = get(var, "SONUS_WEB_DIR").map(PathBuf::from);
        let retire_legacy_ui = match get(var, "SONUS_RETIRE_LEGACY_UI") {
            None => false,
            Some(text) => parse_bool(&text).ok_or_else(|| format!("SONUS_RETIRE_LEGACY_UI={text} is not true or false"))?,
        };
        // (Navidrome's own interface goes with it)
        let retire_legacy_ui = retire_legacy_ui || alone;
        // (the settings page shows what the server goes by)
        let mut seen: Vec<Seen> = SHOWN_SETTINGS
            .iter()
            .filter(|name| !alone || settings::in_force(name))
            .map(|name| match *name {
                // shown under the current name, read as `get_renamed` reads it (the old name when only it is set)
                "extauth.trustedsources" => nd.seen_renamed(name, "reverseproxywhitelist"),
                "extauth.userheader" => nd.seen_renamed(name, "reverseproxyuserheader"),
                "httpheaders.frameoptions" if alone => nd.seen_renamed(name, OLD_FRAME_OPTIONS),
                _ => nd.seen(name),
            })
            .collect();
        seen.extend(SHOWN_SONUS_SETTINGS.iter().filter(|name| !(alone && **name == "SONUS_RETIRE_LEGACY_UI")).map(|name| match get(var, name) {
            Some(value) => Seen { name, value: (!SECRET_SETTINGS.contains(name)).then_some(value), source: Source::Environment },
            // the R2 secret may come from a file instead (`SONUS_R2_SECRET_ACCESS_KEY_FILE`): set all the same
            None if *name == "SONUS_R2_SECRET_ACCESS_KEY" && get(var, "SONUS_R2_SECRET_ACCESS_KEY_FILE").is_some() => {
                Seen { name, value: None, source: Source::Environment }
            }
            // (Navidrome's is the default only where there is one)
            None if alone && *name == "SONUS_SCANNER" => Seen { name, value: Some("rust".into()), source: Source::Default },
            None => Seen { name, value: None, source: Source::Default },
        }));
        Ok(Config {
            listen,
            upstream,
            navidrome,
            alone,
            trusted,
            user_header,
            upstream_user_header,
            base_path,
            config_file: file.map(|f| f.path),
            shared,
            mirror,
            renditions,
            rust_scanner,
            seen,
            web_dir,
            retire_legacy_ui,
            never_root,
            notes,
        })
    }
}

/// The old name of `HTTPHeaders.FrameOptions`, which only Navidrome reads while there is one.
const OLD_FRAME_OPTIONS: &str = "httpsecurityheaders.customframeoptionsvalue";

/// Navidrome's settings, looked up as Navidrome (viper) looks them up.
struct Navidrome<'a> {
    var: &'a dyn Fn(&str) -> Option<String>,
    flags: BTreeMap<&'static str, String>,
    /// There is no Navidrome (`Config::alone`): every flag is this server's to read.
    alone: bool,
    file: Option<&'a ConfigFile>,
}

impl Navidrome<'_> {
    /// A setting's flag, if it counts here: beside Navidrome only these three do.
    fn flag(&self, name: &str) -> Option<&String> {
        self.flags.get(name).filter(|_| self.alone || ["baseurl", "datafolder", "sessiontimeout"].contains(&name))
    }

    /// A setting by its lowercase dotted name: from the file's `ND_`-named key, else the command line, else the `ND_`
    /// variable (an empty one counts as unset), else (the port only) `PORT`, else the file. None: the default.
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        if let Some(value) = self.file.and_then(|f| f.get_env_named(name)) {
            return self.text(name, value).map(Some);
        }
        if let Some(flag) = self.flag(name) {
            return Ok(Some(flag.clone()));
        }
        if let Some(value) = (self.var)(&env_name(name)).filter(|v| !v.is_empty()) {
            return Ok(Some(value));
        }
        if name == "port" {
            // Navidrome binds "port" to PORT as well (viper.BindEnv before its ND_ prefix is set)
            if let Some(value) = (self.var)("PORT").filter(|v| !v.is_empty()) {
                return Ok(Some(value));
            }
        }
        match self.file.and_then(|f| f.get(name)) {
            Some(value) => self.text(name, value).map(Some),
            None => Ok(None),
        }
    }

    /// `get`, for what is Navidrome's to read while there is one: None then.
    fn get_alone(&self, name: &str) -> Result<Option<String>, String> {
        if self.alone { self.get(name) } else { Ok(None) }
    }

    /// Where `get` finds a setting, and its text as written there (None for a value that is not text, which `get` refuses
    /// anyway).
    fn find(&self, name: &str) -> Option<(Option<String>, Source)> {
        let shown = |value: &Value| match value {
            Value::Text(text) => Some(text.clone()),
            Value::Bool(b) => Some(b.to_string()),
            Value::Other(_) => None,
        };
        if let Some(value) = self.file.and_then(|f| f.get_env_named(name)) {
            Some((shown(value), Source::File))
        } else if let Some(flag) = self.flag(name) {
            Some((Some(flag.clone()), Source::CommandLine))
        } else if let Some(value) = (self.var)(&env_name(name)).filter(|v| !v.is_empty()) {
            Some((Some(value), Source::Environment))
        } else if let Some(value) = (name == "port").then(|| (self.var)("PORT").filter(|v| !v.is_empty())).flatten() {
            Some((Some(value), Source::Environment))
        } else {
            self.file.and_then(|f| f.get(name)).map(|value| (shown(value), Source::File))
        }
    }

    /// What `find` finds, for the admin settings page: a secret's text is left out.
    fn seen(&self, name: &'static str) -> Seen {
        let (value, source) = self.find(name).unwrap_or((None, Source::Default));
        let value = if SECRET_SETTINGS.contains(&name) { None } else { value };
        Seen { name, value, source }
    }

    /// `seen` of a renamed setting, as `get_renamed` finds it: the old name's when the current one is set nowhere and
    /// the old one is, under the current name.
    fn seen_renamed(&self, name: &'static str, old: &'static str) -> Seen {
        let current = self.seen(name);
        if current.source != Source::Default {
            return current;
        }
        let before = self.seen(old);
        if before.source == Source::Default { current } else { Seen { name, ..before } }
    }

    /// A yes-or-no setting, as Go's `strconv.ParseBool` reads the environment's text; in the file, a TOML boolean.
    fn get_bool(&self, name: &str) -> Result<Option<bool>, String> {
        let from_file = |value: &Value| match value {
            Value::Bool(b) => Ok(*b),
            Value::Text(text) => parse_bool(text).ok_or_else(|| format!("{name}={text} is not true or false")),
            Value::Other(kind) => Err(format!("{name} in the config file is a TOML {kind}: Navidrome needs true or false here")),
        };
        if let Some(value) = self.file.and_then(|f| f.get_env_named(name)) {
            return from_file(value).map(Some);
        }
        if let Some(text) = self.flag(name) {
            return parse_bool(text).map(Some).ok_or_else(|| format!("--{name}={text} is not true or false"));
        }
        if let Some(text) = (self.var)(&env_name(name)).filter(|v| !v.is_empty()) {
            return parse_bool(&text).map(Some).ok_or_else(|| format!("{}={text} is not true or false", env_name(name)));
        }
        self.file.and_then(|f| f.get(name)).map(from_file).transpose()
    }

    /// A renamed setting: the current name when it is set anywhere, else the old one, else the current name's default.
    fn get_renamed(&self, name: &str, old: &str) -> Result<Option<String>, String> {
        let explicit =
            self.file.is_some_and(|f| f.get(name).is_some() || f.get_env_named(name).is_some()) || (self.var)(&env_name(name)).is_some_and(|v| !v.is_empty());
        if !explicit {
            if let Some(value) = self.get(old)? {
                return Ok(Some(value));
            }
        }
        self.get(name)
    }

    fn text(&self, name: &str, value: &Value) -> Result<String, String> {
        match value {
            Value::Text(text) => Ok(text.clone()),
            Value::Bool(_) => Err(format!("{name} in the config file is a TOML boolean: Navidrome needs a string here")),
            Value::Other(kind) => Err(format!("{name} in the config file is a TOML {kind}: Navidrome needs a string here")),
        }
    }
}

/// `ExtAuth.TrustedSources` → `ND_EXTAUTH_TRUSTEDSOURCES`.
fn env_name(name: &str) -> String {
    format!("ND_{}", name.replace('.', "_").to_uppercase())
}

fn get(var: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    var(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn parse_port(value: Option<String>, name: &str, default: u16) -> Result<u16, String> {
    match value {
        None => Ok(default),
        Some(v) => v.trim().parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(|| format!("{name}={v} is not a port")),
    }
}

/// Go's `strconv.ParseBool`.
fn parse_bool(text: &str) -> Option<bool> {
    match text {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

/// A duration as Navidrome (viper) reads one: Go's `time.ParseDuration` (`20s`, `1m30s`, `1.5h`, `300ms`), or a bare
/// number, which is nanoseconds. Some(None): a negative one. None: not a duration.
fn parse_go_duration(text: &str) -> Option<Option<Duration>> {
    let text = text.trim();
    let (negative, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    if rest.is_empty() {
        return None;
    }
    let mut nanos = 0f64;
    if !rest.contains(['n', 's', 'u', 'µ', 'm', 'h']) {
        nanos = rest.parse::<u64>().ok()? as f64;
    } else {
        let mut rest = rest;
        while !rest.is_empty() {
            let digits = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
            let number: f64 = rest[..digits].parse().ok()?;
            rest = &rest[digits..];
            let (unit, scale) = [("ns", 1e0), ("us", 1e3), ("µs", 1e3), ("μs", 1e3), ("ms", 1e6), ("s", 1e9), ("m", 6e10), ("h", 3.6e12)]
                .into_iter()
                .find(|(unit, _)| rest.starts_with(unit))?;
            rest = &rest[unit.len()..];
            nanos += number * scale;
        }
    }
    if negative && nanos > 0.0 {
        return Some(None);
    }
    Some(Some(Duration::from_nanos(nanos as u64)))
}

/// `BaseURL`'s path, as Navidrome takes it: `/music` from `/music` or from `https://example.com/music?x`.
fn base_path(url: &str) -> String {
    let url = url.trim();
    let rest = match url.split_once("://") {
        Some((_, rest)) => rest.find('/').map(|at| &rest[at..]).unwrap_or(""),
        None => url,
    };
    rest.split(['?', '#']).next().unwrap_or("").to_string()
}

/// `/app/navidrome` in the image; elsewhere whatever `navidrome` is on the PATH.
fn default_navidrome_bin() -> PathBuf {
    let image = PathBuf::from("/app/navidrome");
    if image.exists() { image } else { PathBuf::from("navidrome") }
}

/// Whether this process is root's.
fn as_root() -> bool {
    #[cfg(unix)]
    {
        // SAFETY: geteuid(2) takes nothing and cannot fail.
        #[allow(unsafe_code)]
        unsafe {
            libc::geteuid() == 0
        }
    }
    #[cfg(not(unix))]
    false
}

/// `x-sonus-user-<32 hex digits>`, new at every start.
fn unguessable_header() -> HeaderName {
    let mut bytes = [0u8; 16];
    random_bytes(&mut bytes);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    HeaderName::try_from(format!("x-sonus-user-{hex}")).expect("a valid header name")
}

/// From the kernel where there is one to ask (the image); elsewhere from the keys std draws from the OS for hashing.
fn random_bytes(out: &mut [u8; 16]) {
    #[cfg(unix)]
    {
        use std::io::Read;
        if std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(out)).is_ok() {
            return;
        }
    }
    use std::hash::{BuildHasher, Hasher};
    let keys = std::collections::hash_map::RandomState::new();
    for (i, chunk) in out.chunks_mut(8).enumerate() {
        let mut hasher = keys.build_hasher();
        hasher.write_usize(i);
        chunk.copy_from_slice(&hasher.finish().to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io;
    use std::path::Path;

    struct OneFile(Option<(&'static str, &'static str)>);

    impl Files for OneFile {
        fn kind(&self, path: &Path) -> Option<Kind> {
            self.0.filter(|(p, _)| Path::new(p) == path).map(|_| Kind::File)
        }
        fn read(&self, path: &Path) -> io::Result<String> {
            self.0.filter(|(p, _)| Path::new(p) == path).map(|(_, text)| text.to_string()).ok_or(io::ErrorKind::NotFound.into())
        }
    }

    fn load(vars: &[(&str, &str)], args: &[&str], file: Option<&'static str>) -> Result<Config, String> {
        let vars: HashMap<String, String> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let files = OneFile(file.map(|text| ("/data/navidrome.toml", text)));
        let var = |name: &str| vars.get(name).cloned().or_else(|| (name == "ND_CONFIGFILE").then(|| "/data/navidrome.toml".into()));
        Config::load(Sources { var: &var, args: args.iter().map(OsString::from).collect(), files: &files })
    }

    fn env(c: &Config) -> HashMap<String, String> {
        c.navidrome.as_ref().unwrap().env.iter().cloned().collect()
    }

    #[test]
    fn with_the_rust_scanner_navidromes_never_scans() {
        let c = load(&[("SONUS_SCANNER", "rust")], &[], None).unwrap();
        let e = env(&c);
        for (k, v) in [("ND_SCANNER_ENABLED", "false"), ("ND_SCANNER_SCHEDULE", "0"), ("ND_SCANNER_SCANONSTARTUP", "false")] {
            assert_eq!(e.get(k).map(String::as_str), Some(v), "{k}");
        }
        assert_eq!(c.rust_scanner, Some(RustScanner { enabled: true, scan_on_startup: true, schedule: String::new() }));
        // the owner's own settings are read before Navidrome's are turned off
        let c = load(&[("SONUS_SCANNER", "rust"), ("ND_SCANNER_ENABLED", "false"), ("ND_SCANNER_SCHEDULE", "1h")], &[], None).unwrap();
        assert_eq!(c.rust_scanner, Some(RustScanner { enabled: false, scan_on_startup: true, schedule: "1h".into() }));
        assert_eq!(env(&c).get("ND_SCANNER_ENABLED").map(String::as_str), Some("false"));
        let c = load(&[("SONUS_SCANNER", "rust")], &[], Some("[Scanner]\nScanOnStartup = false\n")).unwrap();
        assert!(!c.rust_scanner.unwrap().scan_on_startup);
        // Navidrome's scanner, the default: its settings are left alone
        for vars in [&[][..], &[("SONUS_SCANNER", "go")][..]] {
            let c = load(vars, &[], None).unwrap();
            assert!(c.rust_scanner.is_none());
            assert!(!env(&c).keys().any(|k| k.starts_with("ND_SCANNER")));
        }
        assert!(load(&[("SONUS_SCANNER", "rust"), ("SONUS_NAVIDROME_URL", "http://127.0.0.1:4799")], &[], None).unwrap_err().contains("SONUS_NAVIDROME_URL"));
        assert!(load(&[("SONUS_SCANNER", "yes")], &[], None).unwrap_err().contains("go"));
        // a file key Navidrome takes over its environment would turn its scanner back on: refused
        let err = load(&[("SONUS_SCANNER", "rust")], &[], Some("ND_SCANNER_ENABLED = true\n")).unwrap_err();
        assert!(err.contains("ND_SCANNER_ENABLED") && err.contains("scanner.enabled"), "{err}");
        assert!(load(&[("SONUS_SCANNER", "rust")], &[], Some("ND_SCANNER_SCHEDULE = \"1h\"\n")).is_err());
        assert!(load(&[], &[], Some("ND_SCANNER_ENABLED = true\n")).is_ok(), "Navidrome's own scanner: its file is its own");
        assert!(load(&[("SONUS_SCANNER", "rust")], &[], Some("ND_PID_ALBUM = \"x\"\n")).unwrap_err().contains("pid.album"));
        // the PIDs the Rust scanner resolved are Navidrome's too
        let mut nd = load(&[("SONUS_SCANNER", "rust"), ("ND_PID_TRACK", "other")], &[], None).unwrap().navidrome.unwrap();
        nd.pin_pids("trackpid", "albumpid");
        nd.pin_pids("musicbrainz_trackid|albumid,discnumber,tracknumber,title", "musicbrainz_albumid|albumartistid,album,albumversion,releasedate");
        let pids: Vec<_> = nd.env.iter().filter(|(k, _)| k.starts_with("ND_PID_")).cloned().collect();
        assert_eq!(
            pids,
            vec![
                ("ND_PID_TRACK".to_string(), "musicbrainz_trackid|albumid,discnumber,tracknumber,title".to_string()),
                ("ND_PID_ALBUM".to_string(), "musicbrainz_albumid|albumartistid,album,albumversion,releasedate".to_string())
            ]
        );
    }

    #[test]
    fn the_web_client_and_the_switch_that_retires_the_old_interface() {
        let c = load(&[], &[], None).unwrap();
        assert_eq!((c.web_dir, c.retire_legacy_ui), (None, false), "the image's folder when there is one, the old interface kept");
        let c = load(&[("SONUS_WEB_DIR", "/srv/web"), ("SONUS_RETIRE_LEGACY_UI", "true")], &[], None).unwrap();
        assert_eq!((c.web_dir, c.retire_legacy_ui), (Some(PathBuf::from("/srv/web")), true));
        assert!(load(&[("SONUS_RETIRE_LEGACY_UI", "yes")], &[], None).unwrap_err().contains("SONUS_RETIRE_LEGACY_UI"), "not a yes or no Go knows");
        let seen = load(&[("SONUS_RETIRE_LEGACY_UI", "1")], &[], None).unwrap().seen;
        let retire = seen.iter().find(|s| s.name == "SONUS_RETIRE_LEGACY_UI").unwrap();
        assert_eq!((retire.value.as_deref(), retire.source), (Some("1"), Source::Environment), "shown on the settings page");
        assert!(seen.iter().any(|s| s.name == "SONUS_WEB_DIR" && s.source == Source::Default));
    }

    #[test]
    fn the_settings_page_sees_each_value_and_its_source_and_never_a_secret() {
        let c = load(
            &[
                ("ND_PASSWORDENCRYPTIONKEY", "the-key-itself"),
                ("SONUS_R2_SECRET_ACCESS_KEY", "r2-secret-itself"),
                ("SONUS_R2_BUCKET", "bucket-name"),
                ("SONUS_R2_ENDPOINT", "http://127.0.0.1:9000"),
                ("SONUS_R2_ACCESS_KEY_ID", "key-id-itself"),
                ("ND_SESSIONTIMEOUT", "24h"),
                ("ND_REVERSEPROXYUSERHEADER", "X-Old-User"),
                ("SONUS_RENDITIONS_CONCURRENCY", "4"),
            ],
            &["--datafolder", "/flag/data"],
            Some(
                "AuthRequestLimit = 9
Scanner.Schedule = \"@every 1h\"
EnableUserEditing = false
",
            ),
        )
        .unwrap();
        let seen = |name: &str| c.seen.iter().find(|s| s.name == name).cloned().unwrap_or_else(|| panic!("{name}"));
        let all = format!("{:?}", c.seen);
        for secret in ["the-key-itself", "r2-secret-itself", "bucket-name", "key-id-itself"] {
            assert!(!all.contains(secret), "{secret} in {all}");
        }
        assert_eq!(seen("passwordencryptionkey"), Seen { name: "passwordencryptionkey", value: None, source: Source::Environment });
        assert_eq!(seen("SONUS_R2_SECRET_ACCESS_KEY").source, Source::Environment);
        assert_eq!(seen("SONUS_R2_ACCESS_KEY_ID"), Seen { name: "SONUS_R2_ACCESS_KEY_ID", value: None, source: Source::Environment });
        assert_eq!(seen("SONUS_R2_UPLOAD_RATE"), Seen { name: "SONUS_R2_UPLOAD_RATE", value: None, source: Source::Default });
        assert_eq!((seen("sessiontimeout").value.as_deref(), seen("sessiontimeout").source), (Some("24h"), Source::Environment));
        assert_eq!((seen("authrequestlimit").value.as_deref(), seen("authrequestlimit").source), (Some("9"), Source::File));
        assert_eq!((seen("scanner.schedule").value.as_deref(), seen("scanner.schedule").source), (Some("@every 1h"), Source::File));
        assert_eq!((seen("enableuserediting").value.as_deref(), seen("enableuserediting").source), (Some("false"), Source::File));
        assert_eq!((seen("datafolder").value.as_deref(), seen("datafolder").source), (Some("/flag/data"), Source::CommandLine));
        assert_eq!(
            (seen("extauth.userheader").value.as_deref(), seen("extauth.userheader").source),
            (Some("X-Old-User"), Source::Environment),
            "the old name, as read"
        );
        assert_eq!((seen("SONUS_RENDITIONS_CONCURRENCY").value.as_deref(), seen("SONUS_RENDITIONS_CONCURRENCY").source), (Some("4"), Source::Environment));
        assert_eq!((seen("loglevel").value, seen("loglevel").source), (None, Source::Default));

        // the R2 secret from a file: set, and still not kept
        let file = std::env::temp_dir().join(format!("sonus-config-test-r2-{}", std::process::id()));
        std::fs::write(&file, "secret-from-file").unwrap();
        let path = file.to_string_lossy().into_owned();
        let c = load(
            &[
                ("SONUS_R2_SECRET_ACCESS_KEY_FILE", path.as_str()),
                ("SONUS_R2_BUCKET", "bucket-name"),
                ("SONUS_R2_ENDPOINT", "http://127.0.0.1:9000"),
                ("SONUS_R2_ACCESS_KEY_ID", "key-id-itself"),
            ],
            &[],
            None,
        )
        .unwrap();
        let _ = std::fs::remove_file(&file);
        let secret = c.seen.iter().find(|s| s.name == "SONUS_R2_SECRET_ACCESS_KEY").unwrap();
        assert_eq!((secret.value.clone(), secret.source), (None, Source::Environment));
        assert!(!format!("{:?}", c.seen).contains("secret-from-file"));
    }

    #[test]
    fn the_librarys_settings_are_navidromes() {
        let defaults = load(&[], &[], None).unwrap().shared.library;
        assert_eq!(defaults, LibraryOptions::default());
        assert!(defaults.append_subtitle && defaults.append_album_version && defaults.enable_average_rating && defaults.enable_media_file_cover_art);
        assert!(
            !defaults.prefer_sort_tags && !defaults.enable_natural_sorting && !defaults.recently_added_by_mod_time && !defaults.normalized_album_play_count
        );
        assert_eq!((defaults.legacy_clients.as_str(), defaults.minimal_clients.as_str()), ("DSub", "SubMusic"));
        // from the file (a table, or dotted), and the environment over it
        let file = "PreferSortTags = true\nAlbumPlayCountMode = 'normalized'\nSearchFullString = true\n[Subsonic]\nAppendSubtitle = false\n\
                    LegacyClients = 'A,B'\n[Search]\nBackend = ' Legacy '";
        let env = [
            ("ND_SUBSONIC_APPENDALBUMVERSION", "false"),
            ("ND_ENABLENATURALSORTING", "1"),
            ("ND_RECENTLYADDEDBYMODTIME", "true"),
            ("ND_SUBSONIC_LEGACYCLIENTS", "C"),
        ];
        let set = load(&env, &[], Some(file)).unwrap().shared.library;
        assert!(set.prefer_sort_tags && set.normalized_album_play_count && set.enable_natural_sorting && set.recently_added_by_mod_time);
        assert!(!set.append_subtitle && !set.append_album_version);
        assert_eq!(set.legacy_clients, "C", "the environment outranks the file");
        assert!(set.legacy_search, "trimmed and in any case, as Navidrome reads it");
        assert!(set.search_full_string, "the option's old name still counts");
        // anything but "normalized" counts plays as they are; a yes-or-no setting must be one
        assert!(!load(&[("ND_ALBUMPLAYCOUNTMODE", "Normalized")], &[], None).unwrap().shared.library.normalized_album_play_count);
        assert!(load(&[("ND_PREFERSORTTAGS", "maybe")], &[], None).is_err());
        // who may ask outside, and in which languages
        let outside = |env: &[(&str, &str)], file: Option<&'static str>| load(env, &[], file).unwrap().shared.library;
        assert!(outside(&[], None).deezer);
        // (what a Navidrome with these settings has written into its database)
        assert_eq!(outside(&[], None).artwork_settings, "84abfd76cc3c3d5d");
        assert_ne!(outside(&[("ND_AGENTS", "deezer")], None).artwork_settings, "84abfd76cc3c3d5d");
        assert_eq!(outside(&[], None).deezer_languages, ["en"]);
        assert!(!outside(&[("ND_ENABLEEXTERNALSERVICES", "false")], None).deezer);
        assert!(!outside(&[("ND_DEEZER_ENABLED", "false")], None).deezer);
        assert!(!outside(&[("ND_AGENTS", "lastfm,listenbrainz")], None).deezer);
        assert!(outside(&[("ND_AGENTS", "lastfm,deezer")], None).deezer);
        assert!(!outside(&[], Some("Agents = ''")).deezer, "no agent at all");
        assert_eq!(outside(&[("ND_DEEZER_LANGUAGE", " zh, ,en ")], None).deezer_languages, ["zh", "en"]);
        assert_eq!(outside(&[("ND_JUKEBOX_ENABLED", "true"), ("ND_JUKEBOX_ADMINONLY", "false")], None).jukebox, Jukebox::Everyone);
        assert_eq!(outside(&[("ND_JUKEBOX_ENABLED", "true")], None).jukebox, Jukebox::Admins);
        assert!(!load(&[("ND_SEARCH_FULLSTRING", "false")], &[], Some("SearchFullString = true")).unwrap().shared.library.search_full_string);
    }

    #[test]
    fn defaults_take_navidromes_place() {
        let c = load(&[], &["--nobanner"], None).unwrap();
        assert_eq!(c.listen, "0.0.0.0:4533".parse().unwrap());
        assert_eq!(c.upstream, "http://127.0.0.1:4534");
        assert!(c.trusted.is_empty());
        assert_eq!(c.user_header, None, "no header signs anyone in unless one is named");
        assert_eq!(c.base_path, "");
        assert_eq!(c.config_file, None);
        let nd = c.navidrome.as_ref().unwrap();
        assert_eq!(nd.port, 4534);
        assert_eq!(nd.args, vec![OsString::from("--nobanner")]);
        let env = env(&c);
        assert_eq!(env["ND_ADDRESS"], "127.0.0.1");
        assert_eq!(env["ND_PORT"], "4534");
        assert_eq!(env["ND_EXTAUTH_TRUSTEDSOURCES"], "127.0.0.1/32");
        assert!(nd.env_remove.contains(&"ND_REVERSEPROXYWHITELIST".to_string()));
    }

    #[test]
    fn without_trusted_proxies_navidromes_user_header_is_unguessable() {
        let a = load(&[], &[], None).unwrap();
        let b = load(&[], &[], None).unwrap();
        assert!(a.upstream_user_header.as_str().starts_with("x-sonus-user-"));
        assert_eq!(a.upstream_user_header.as_str().len(), "x-sonus-user-".len() + 32);
        assert_ne!(a.upstream_user_header, b.upstream_user_header);
        assert_eq!(env(&a)["ND_EXTAUTH_USERHEADER"], a.upstream_user_header.as_str());
        let trusted = load(&[("ND_EXTAUTH_TRUSTEDSOURCES", "10.0.0.0/8"), ("ND_EXTAUTH_USERHEADER", "Remote-User")], &[], None).unwrap();
        assert_eq!(trusted.upstream_user_header, "remote-user");
        assert_eq!(env(&trusted)["ND_EXTAUTH_USERHEADER"], "remote-user");
        // naming the proxy alone signs nobody in by a header: Navidrome is told a name nobody can guess
        for (variables, file) in [
            (vec![], None),
            (vec![("ND_EXTAUTH_USERHEADER", "")], None),
            (vec![("ND_EXTAUTH_USERHEADER", "None")], None),
            (vec![], Some("[ExtAuth]\nUserHeader = ''")),
        ] {
            let mut all = vec![("ND_EXTAUTH_TRUSTEDSOURCES", "10.0.0.0/8")];
            all.extend(variables);
            let off = load(&all, &[], file).unwrap();
            assert_eq!(off.user_header, None, "{all:?} {file:?}");
            assert!(off.upstream_user_header.as_str().starts_with("x-sonus-user-"), "{all:?} {file:?}");
        }
    }

    #[test]
    fn navidromes_settings_are_read_as_navidrome_reads_them() {
        let c = load(
            &[("ND_ADDRESS", "127.0.0.1"), ("ND_PORT", "8080"), ("ND_REVERSEPROXYWHITELIST", "10.0.0.0/8"), ("ND_REVERSEPROXYUSERHEADER", "X-User")],
            &[],
            None,
        )
        .unwrap();
        assert_eq!(c.listen, "127.0.0.1:8080".parse().unwrap());
        assert!(c.trusted.contains("10.1.1.1".parse().unwrap()));
        assert_eq!(c.user_header, Some(HeaderName::from_static("x-user")));
        let c = load(&[("ND_EXTAUTH_TRUSTEDSOURCES", "172.16.0.0/12"), ("ND_REVERSEPROXYWHITELIST", "10.0.0.0/8")], &[], None).unwrap();
        assert!(c.trusted.contains("172.16.0.1".parse().unwrap()), "the current name wins over the old one");
        assert!(!c.trusted.contains("10.1.1.1".parse().unwrap()));
        assert!(load(&[("ND_ADDRESS", "[::]")], &[], None).unwrap().listen.is_ipv6());
        assert_eq!(load(&[("PORT", "4600")], &[], None).unwrap().listen.port(), 4600, "Navidrome reads PORT too");
        assert_eq!(load(&[("PORT", "4600"), ("ND_PORT", "4700")], &[], None).unwrap().listen.port(), 4700);
        assert_eq!(load(&[("ND_PORT", "")], &[], Some("Port = 4600")).unwrap().listen.port(), 4600, "an empty variable is unset");
    }

    #[test]
    fn the_file_counts_under_the_environment() {
        let toml =
            "Address = '127.0.0.1'\nPort = 4600\nBaseURL = 'https://example.com/music'\n[ExtAuth]\nTrustedSources = '10.0.0.0/8'\nUserHeader = 'X-Auth-User'";
        let c = load(&[], &[], Some(toml)).unwrap();
        assert_eq!(c.listen, "127.0.0.1:4600".parse().unwrap());
        assert!(c.trusted.contains("10.2.3.4".parse().unwrap()));
        assert_eq!(c.user_header, Some(HeaderName::from_static("x-auth-user")));
        assert_eq!(c.base_path, "/music");
        assert_eq!(c.config_file, Some(PathBuf::from("/data/navidrome.toml")));
        assert_eq!(env(&c)["ND_EXTAUTH_USERHEADER"], "x-auth-user", "Navidrome is told the header the gateway decided on");
        assert_eq!(env(&c)["ND_PORT"], "4534");

        let c = load(&[("ND_PORT", "4700"), ("ND_EXTAUTH_TRUSTEDSOURCES", "172.16.0.0/12")], &[], Some(toml)).unwrap();
        assert_eq!(c.listen.port(), 4700);
        assert!(!c.trusted.contains("10.2.3.4".parse().unwrap()));
        assert_eq!(load(&[], &["--baseurl", "/flag"], Some(toml)).unwrap().base_path, "/flag", "a flag over the file");
    }

    #[test]
    fn old_names_count_only_when_the_new_one_is_set_nowhere() {
        let c = load(&[("ND_REVERSEPROXYWHITELIST", "10.0.0.0/8")], &[], Some("[ExtAuth]\nTrustedSources = '172.16.0.0/12'")).unwrap();
        assert!(c.trusted.contains("172.16.0.1".parse().unwrap()), "the new name in the file wins over the old one in the environment");
        assert!(!c.trusted.contains("10.0.0.1".parse().unwrap()));
        let c = load(&[("ND_REVERSEPROXYWHITELIST", "10.0.0.0/8")], &[], Some("ReverseProxyWhitelist = '172.16.0.0/12'")).unwrap();
        assert!(c.trusted.contains("10.0.0.1".parse().unwrap()), "the environment over the file, for the old name too");
        let c = load(&[], &[], Some("ReverseProxyWhitelist = '172.16.0.0/12'\nReverseProxyUserHeader = 'X-Old'")).unwrap();
        assert!(c.trusted.contains("172.16.0.1".parse().unwrap()));
        assert_eq!(c.user_header, Some(HeaderName::from_static("x-old")));
        let c = load(&[("ND_REVERSEPROXYWHITELIST", "10.0.0.0/8")], &[], Some("[ExtAuth]\nTrustedSources = ''")).unwrap();
        assert!(c.trusted.is_empty(), "set to nothing is still set");
    }

    #[test]
    fn trusted_sources_are_not_trimmed() {
        let c = load(&[("ND_EXTAUTH_TRUSTEDSOURCES", "10.0.0.0/8, 172.16.0.0/12")], &[], None).unwrap();
        assert!(c.trusted.contains("10.0.0.1".parse().unwrap()));
        assert!(!c.trusted.contains("172.16.0.1".parse().unwrap()), "Navidrome does not believe \" 172.16.0.0/12\" either");
    }

    #[test]
    fn shared_settings_are_read_as_navidrome_reads_them() {
        let c = load(&[], &[], None).unwrap();
        assert_eq!(c.shared, Shared::default());
        assert_eq!((c.shared.auth_request_limit, c.shared.auth_window, c.shared.two_factor), (5, Duration::from_secs(20), TwoFactor::Required));

        let toml = "DataFolder = '/data'\nPasswordEncryptionKey = 'from the file'\nAuthRequestLimit = 9\nAuthWindowLength = '1m30s'\n\
                    [Sonus]\nTwoFactor = 'Optional'\n[HTTPHeaders]\nFrameOptions = 'SAMEORIGIN'";
        let c = load(&[], &[], Some(toml)).unwrap();
        assert_eq!(c.shared.data_folder, "/data");
        assert_eq!(c.shared.db_path, "");
        assert_eq!(c.shared.password_encryption_key, "from the file");
        assert_eq!(c.shared.auth_request_limit, 9);
        assert_eq!(c.shared.auth_window, Duration::from_secs(90));
        assert_eq!(c.shared.two_factor, TwoFactor::Optional);
        assert_eq!(c.shared.frame_options, "SAMEORIGIN");
        assert!(!format!("{c:?}").contains("from the file"), "the key is not in debug output");

        let env = [
            ("ND_DATAFOLDER", "/env"),
            ("ND_DBPATH", "/db/nd.db?_busy_timeout=1"),
            ("ND_PASSWORDENCRYPTIONKEY", "from the environment"),
            ("ND_AUTHREQUESTLIMIT", "0"),
            ("ND_AUTHWINDOWLENGTH", "5s"),
            ("ND_SONUS_TWOFACTOR", "off"),
        ];
        let c = load(&env, &[], Some(toml)).unwrap();
        assert_eq!(c.shared.data_folder, "/env", "the environment over the file");
        assert_eq!(c.shared.db_path, "/db/nd.db?_busy_timeout=1");
        assert_eq!(c.shared.password_encryption_key, "from the environment");
        assert_eq!((c.shared.auth_request_limit, c.shared.auth_window, c.shared.two_factor), (0, Duration::from_secs(5), TwoFactor::Off));
        assert_eq!(load(&env, &["--datafolder", "/flag"], Some(toml)).unwrap().shared.data_folder, "/flag", "a flag over both");

        assert_eq!(load(&[("ND_SONUS_TWOFACTOR", "sometimes")], &[], None).unwrap().shared.two_factor, TwoFactor::Required, "unknown is required");
        assert_eq!(load(&[("ND_AUTHWINDOWLENGTH", "-5s")], &[], None).unwrap().shared.auth_window, Duration::from_secs(20), "negative: the default");
        assert_eq!(load(&[("ND_AUTHWINDOWLENGTH", "0")], &[], None).unwrap().shared.auth_window, Duration::from_secs(20));
        assert!(load(&[("ND_AUTHREQUESTLIMIT", "many")], &[], None).is_err());

        // what the /auth routes need
        let c = load(&[], &[], None).unwrap();
        assert_eq!(
            (c.shared.session_timeout, c.shared.enable_gravatar, c.shared.dev_auto_login_username.as_str()),
            (Duration::from_secs(48 * 3600), false, "")
        );
        let c = load(&[("ND_SESSIONTIMEOUT", "30m"), ("ND_ENABLEGRAVATAR", "true"), ("ND_DEVAUTOLOGINUSERNAME", "dev")], &[], None).unwrap();
        assert_eq!((c.shared.session_timeout, c.shared.enable_gravatar, c.shared.dev_auto_login_username.as_str()), (Duration::from_secs(1800), true, "dev"));
        let c = load(&[("ND_SESSIONTIMEOUT", "30m")], &["--sessiontimeout", "2h"], Some("EnableGravatar = true\nSessionTimeout = '1h'")).unwrap();
        assert_eq!((c.shared.session_timeout, c.shared.enable_gravatar), (Duration::from_secs(7200), true), "a flag over the environment over the file");
        assert_eq!(load(&[("ND_SESSIONTIMEOUT", "-1h")], &[], None).unwrap().shared.session_timeout, Duration::from_secs(48 * 3600));
        assert!(load(&[("ND_ENABLEGRAVATAR", "maybe")], &[], None).is_err());
        assert!(load(&[], &[], Some("EnableGravatar = 'yes'")).is_err());
        assert!(load(&[("ND_AUTHWINDOWLENGTH", "soon")], &[], None).is_err());
    }

    #[test]
    fn durations_as_go_parses_them() {
        let d = |text| parse_go_duration(text);
        assert_eq!(d("20s"), Some(Some(Duration::from_secs(20))));
        assert_eq!(d("1m30s"), Some(Some(Duration::from_secs(90))));
        assert_eq!(d("1.5h"), Some(Some(Duration::from_secs(5400))));
        assert_eq!(d("300ms"), Some(Some(Duration::from_millis(300))));
        assert_eq!(d("2000000000"), Some(Some(Duration::from_secs(2))), "a bare number is nanoseconds");
        assert_eq!(d("0"), Some(Some(Duration::ZERO)));
        assert_eq!(d("-1s"), Some(None));
        assert_eq!(d(""), None);
        assert_eq!(d("5 s"), None);
        assert_eq!(d("5x"), None);
        assert_eq!(d("s"), None);
    }

    #[test]
    fn base_paths() {
        assert_eq!(base_path("/music"), "/music");
        assert_eq!(base_path("/music/"), "/music/");
        assert_eq!(base_path("https://example.com/music?x=1"), "/music");
        assert_eq!(base_path("http://example.com"), "");
        assert_eq!(base_path(""), "");
    }

    #[test]
    fn without_navidrome_there_is_the_rust_scanner_and_no_old_interface() {
        let off = ("SONUS_NAVIDROME", "off");
        let c = load(&[off], &[], None).unwrap();
        assert!(c.alone && c.shared.library.alone && c.navidrome.is_none() && c.rust_scanner.is_some() && c.retire_legacy_ui);
        assert!(load(&[off, ("SONUS_SCANNER", "rust"), ("ND_EXTAUTH_TRUSTEDSOURCES", "10.0.0.1/32")], &[], None).unwrap().alone);
        for with in [("SONUS_SCANNER", "go"), ("SONUS_NAVIDROME_URL", "http://127.0.0.1:4533"), ("ND_EXTAUTH_USERHEADER", "Remote-User")] {
            assert!(load(&[off, with], &[], None).unwrap_err().contains("SONUS_NAVIDROME=off"), "{with:?}");
        }
        for on in [&[][..], &[("SONUS_NAVIDROME", "on")], &[("SONUS_NAVIDROME", "")]] {
            let c = load(on, &[], None).unwrap();
            assert!(!c.alone && !c.shared.library.alone && c.navidrome.is_some() && c.rust_scanner.is_none() && !c.retire_legacy_ui);
        }
        assert!(load(&[("SONUS_NAVIDROME", "no")], &[], None).is_err());
    }

    const OFF: (&str, &str) = ("SONUS_NAVIDROME", "off");

    #[test]
    fn without_navidrome_the_owner_is_told_what_does_nothing_any_more() {
        // names only, as they were written, and only what asks for something
        let file = "LogLevel = 'debug'\nEnableFavourites = true\nUIWelcomeMessage = ''\nMaxSidebarPlaylists = 7\nMyOwn.Thing = 1\nND_ICON = 'x'\n\
                    [Jukebox]\nEnabled = false\nDevices = [['a', 'b']]\n[DevLogLevels]\n'core/x' = 'trace'\n[Tags.mood]\nAliases = ['mood']\n";
        let vars = [OFF, ("ND_LASTFM_APIKEY", "the-key-itself"), ("ND_PLUGINS_ENABLED", "false"), ("ND_SCANNER_SCHEDULE", "@every 1h"), ("ND_NOTHING", "1")];
        let c = load(&vars, &["--uiloginbackgroundurl", "/backgrounds", "--scaninterval=1h"], Some(file)).unwrap();
        let [gone, unknown] = &c.notes[..] else { panic!("{:?}", c.notes) };
        for told in [
            "LogLevel (SONUS_LOG",
            "MaxSidebarPlaylists",
            "Jukebox.Devices",
            "DevLogLevels",
            "ND_LASTFM_APIKEY (",
            "ND_SCANNER_SCHEDULE (",
            "--uiloginbackgroundurl",
        ] {
            assert!(gone.contains(told), "{told}: {gone}");
        }
        for not in
            ["EnableFavourites", "UIWelcomeMessage", "Jukebox.Enabled", "PLUGINS", "NOTHING", "scaninterval", "Tags", "the-key-itself", "debug", "@every"]
        {
            assert!(!gone.contains(not), "{not}: {gone}");
        }
        assert!(unknown.contains("navidrome.toml") && unknown.ends_with(": icon, myown.thing"), "{unknown}");
        assert_eq!(c.rust_scanner.unwrap().schedule, "", "told of once");
        assert_eq!(load(&[OFF], &[], None).unwrap().notes, Vec::<String>::new());
        // beside Navidrome nobody is told anything: it does it itself
        assert_eq!(load(&vars[1..], &[], Some(file)).unwrap().notes, Vec::<String>::new());
    }

    #[test]
    fn without_navidrome_a_false_sense_of_safety_stops_the_server() {
        let backups = [OFF, ("ND_BACKUP_PATH", "/backup"), ("ND_BACKUP_SCHEDULE", "0 0 * * *"), ("ND_BACKUP_COUNT", "7")];
        assert!(load(&backups, &[], None).unwrap_err().contains("Backup.Schedule"));
        assert!(load(&backups[1..], &[], None).is_ok(), "Navidrome makes them");
        // Navidrome made none with these either
        for none in [&backups[..3], &[OFF, backups[2], backups[3]], &[OFF, backups[1], backups[2], ("ND_BACKUP_COUNT", "0")]] {
            let c = load(none, &[], None).unwrap();
            assert!(c.notes[0].contains("ND_BACKUP_SCHEDULE (this server makes no backups)"), "{none:?} {:?}", c.notes);
        }
        let admin = load(&[OFF], &[], Some("DevAutoCreateAdminPassword = 'the-password-itself'")).unwrap_err();
        assert!(admin.contains("DevAutoCreateAdminPassword") && !admin.contains("the-password-itself"), "{admin}");
        for (vars, file) in [
            (vec![OFF, ("ND_REVERSEPROXYUSERHEADER", "Remote-User")], None),
            (vec![OFF], Some("ExtAuth.UserHeader = 'Remote-User'")),
            (vec![OFF, ("ND_TLSCERT", "/c.pem")], None),
            (vec![OFF, ("ND_ADDRESS", "unix:/run/nd.sock")], None),
        ] {
            assert!(load(&vars, &[], file).is_err(), "{vars:?} {file:?}");
        }
        for no_header in ["none", ""] {
            assert_eq!(load(&[OFF, ("ND_EXTAUTH_USERHEADER", no_header)], &[], None).unwrap().notes, Vec::<String>::new());
        }
        assert!(load(&[OFF, ("ND_ENFORCENONROOTUSER", "true")], &[], None).unwrap().never_root);
        assert!(!load(&[("ND_ENFORCENONROOTUSER", "true")], &[], None).unwrap().never_root, "Navidrome sees to it");
    }

    #[test]
    fn without_navidrome_every_flag_is_this_servers() {
        let args = ["--musicfolder", "/music", "--cachefolder=/cache", "-p4600", "--address", "127.0.0.1", "--enabletranscodingcancellation", "-n"];
        let c = load(&[OFF, ("ND_MUSICFOLDER", "/env")], &args, None).unwrap();
        assert_eq!((c.shared.music_folder.as_str(), c.shared.library.cache_folder.as_str()), ("/music", "/cache"));
        assert_eq!(c.listen, "127.0.0.1:4600".parse().unwrap());
        assert!(c.shared.library.transcode_enable_cancellation);
        assert_eq!(c.notes, Vec::<String>::new());
        assert!(!load(&[OFF], &["--enabletranscodingcancellation=false"], None).unwrap().shared.library.transcode_enable_cancellation);
        assert!(load(&[OFF], &["--enabletranscodingcancellation=maybe"], None).is_err());
        for (bad, why) in [
            (&["--datafoldr", "/data"][..], "no such flag"),
            (&["--version"], "no such flag"),
            (&["-nh"], "no such flag"),
            (&["-x"], "no such flag"),
            (&["scan"], "no such command"),
            (&["--tlskey=/k.pem"], "TLS"),
        ] {
            assert!(load(&[OFF], bad, None).unwrap_err().contains(why), "{bad:?}");
        }
        // beside Navidrome they are its own, as they were
        let c = load(&[], &["--musicfolder", "/music", "--cachefolder=/cache", "--enabletranscodingcancellation", "--unknown"], None).unwrap();
        assert_eq!((c.shared.music_folder.as_str(), c.shared.library.cache_folder.as_str()), ("music", ""));
        assert!(!c.shared.library.transcode_enable_cancellation);
    }

    #[test]
    fn without_navidrome_the_settings_page_shows_what_is_in_force() {
        let vars = [OFF, ("ND_LOGLEVEL", "debug"), ("ND_SCANNER_SCHEDULE", "1h"), ("SONUS_RETIRE_LEGACY_UI", "false"), ("ND_SEARCH_BACKEND", "legacy")];
        let c = load(&vars, &["--cachefolder", "/cache"], None).unwrap();
        let seen = |name: &str| c.seen.iter().find(|s| s.name == name).cloned();
        for gone in ["loglevel", "scanner.schedule", "extauth.userheader", "search.backend", "SONUS_RETIRE_LEGACY_UI"] {
            assert_eq!(seen(gone), None, "{gone}");
        }
        assert_eq!(seen("cachefolder"), Some(Seen { name: "cachefolder", value: Some("/cache".into()), source: Source::CommandLine }));
        assert_eq!(seen("SONUS_SCANNER"), Some(Seen { name: "SONUS_SCANNER", value: Some("rust".into()), source: Source::Default }));
        assert_eq!(c.seen.len() + 5, SHOWN_SETTINGS.len() + SHOWN_SONUS_SETTINGS.len(), "the others are all there");
        assert_eq!(load(&vars[1..], &[], None).unwrap().seen.len(), SHOWN_SETTINGS.len() + SHOWN_SONUS_SETTINGS.len());
    }

    /// What the settings come to, without the random header's name.
    fn comes_to(vars: &[(&str, &str)]) -> String {
        let c = load(vars, &[], None).unwrap_or_else(|e| panic!("{vars:?}: {e}"));
        let scanner = crate::scanner::config::ScannerConfig::load(None, &|name| vars.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string()));
        format!("{:?} {:?} {:?} {:?} {:?} {} {scanner:?}", c.listen, c.trusted, c.base_path, c.shared, c.rust_scanner, c.never_root)
    }

    #[test]
    fn the_table_says_what_is_really_read() {
        use settings::{Kind, SETTINGS, Usual};
        let plain = comes_to(&[OFF]);
        for (name, default) in settings::tests::NAVIDROMES {
            let kind = SETTINGS.iter().find(|(known, _)| known == name).unwrap_or_else(|| panic!("{name} is not in the table")).1;
            // another value than the default, of the setting's own kind
            let other = match (*name, *default) {
                ("Address", _) => "127.0.0.9",
                ("Agents", _) => "lastfm",
                ("AlbumPlayCountMode", _) => "normalized",
                ("ExtAuth.TrustedSources" | "ReverseProxyWhitelist", _) => "10.0.0.0/8",
                ("Sonus.TwoFactor", _) => "optional",
                (_, "true") => "false",
                (_, "false") => "true",
                (_, number) if number.parse::<f64>().is_ok() => "7",
                (_, time) if parse_go_duration(time).is_some() => "7m",
                _ => "x9",
            };
            let variable = env_name(name);
            let vars = [OFF, (variable.as_str(), other)];
            match kind {
                // (a table of the config file's)
                Kind::Here if *name == "Tags" => {
                    let mut scanner = crate::scanner::config::ScannerConfig::default();
                    scanner.apply_toml("[Tags.genre]\nIgnore = true", Path::new("navidrome.toml")).unwrap();
                    assert!(scanner.tags["genre"].ignore);
                }
                Kind::Here => assert_ne!(comes_to(&vars), plain, "{name} is said to be read here"),
                Kind::Old(new) if new == "ExtAuth.UserHeader" => assert!(load(&vars, &[], None).is_err(), "{name}"),
                Kind::Old(new) => {
                    let by_new = env_name(new);
                    assert_eq!(comes_to(&vars), comes_to(&[OFF, (&by_new, other)]), "{name} stands for {new}");
                    assert_ne!(comes_to(&vars), plain, "{name}");
                }
                Kind::Gone(usual, _) => {
                    // read all the same: a web address stays in the library as Navidrome would have kept it, but no picture is fetched
                    if *name != "EnableM3UExternalAlbumArt" {
                        assert_eq!(comes_to(&vars), plain, "{name} is said to do nothing");
                    }
                    let told = |value: &str| load(&[OFF, (&variable, value)], &[], None).unwrap().notes.iter().any(|note| note.contains(&variable));
                    assert_eq!(told(other), !matches!(usual, Usual::Either), "{name}={other}");
                    assert!(matches!(usual, Usual::Unfixed) || !told(default), "{name} is as it always is");
                }
                Kind::Refused(why) => {
                    assert!(!why.is_empty());
                    if *name != "Backup.Schedule" {
                        assert!(load(&vars, &[], None).is_err(), "{name}");
                    }
                }
            }
        }
    }

    #[test]
    fn an_external_navidrome_is_only_proxied() {
        let c = load(&[("SONUS_NAVIDROME_URL", "http://127.0.0.1:4799/")], &[], None).unwrap();
        assert_eq!(c.upstream, "http://127.0.0.1:4799");
        assert!(c.navidrome.is_none());
        assert_eq!(c.upstream_user_header, "remote-user");
        assert!(load(&[("SONUS_NAVIDROME_URL", "https://example.com")], &[], None).is_err());
    }

    #[test]
    fn what_the_gateway_cannot_do_stops_it() {
        assert!(load(&[("ND_TLSCERT", "/data/cert.pem")], &[], None).unwrap_err().contains("TLS"));
        assert!(load(&[], &[], Some("TLSKey = '/data/key.pem'")).unwrap_err().contains("TLS"));
        assert!(load(&[], &[], Some("ND_TLSCERT = '/data/cert.pem'")).unwrap_err().contains("TLS"));
        assert!(load(&[("ND_ADDRESS", "unix:/tmp/nd.sock")], &[], None).is_err());
        assert!(load(&[("ND_PORT", "4534")], &[], None).unwrap_err().contains("SONUS_NAVIDROME_PORT"));
        assert!(load(&[("ND_PORT", "http")], &[], None).is_err());
        assert!(load(&[], &[], Some("Port = 4534.5")).is_err());
        assert!(load(&[], &["--port", "4600"], None).is_err());
        assert!(load(&[], &["scan"], None).is_err());
        assert!(load(&[("ND_EXTAUTH_USERHEADER", "X-Real-IP")], &[], None).is_err());
        assert!(load(&[("ND_EXTAUTH_USERHEADER", "Bad Header")], &[], None).is_err());
        for key in ["ND_ADDRESS = '0.0.0.0'", "ND_PORT = 4533", "ND_EXTAUTH_TRUSTEDSOURCES = '0.0.0.0/0'", "ND_EXTAUTH_USERHEADER = 'X-User'"] {
            assert!(load(&[], &[], Some(key)).unwrap_err().contains("ND_"), "{key}: it would outrank what the gateway tells Navidrome");
        }
        assert!(load(&[], &[], Some("Port = ")).is_err(), "a file Navidrome cannot read");
    }
}
