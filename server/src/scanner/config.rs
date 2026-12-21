//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! Scanner configuration matching Navidrome's `conf/configuration.go` defaults,
//! TOML config file (`navidrome.toml`), and `ND_*` environment overrides.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Per-tag override from `[Tags.<name>]` in `navidrome.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TagOverride {
    pub aliases: Vec<String>,
    pub tag_type: String,
    pub max_length: usize,
    pub split: Option<Vec<String>>,
    pub album: bool,
    pub ignore: bool,
}

/// Path separator style used by Navidrome's `model.FolderID` (`filepath.Clean`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderIdStyle {
    /// Detect automatically from an existing Navidrome DB when comparing, else OS default.
    Auto,
    /// Forward slash `/` (Linux / macOS).
    Unix,
    /// Backslash `\` (Windows).
    Windows,
}

impl FolderIdStyle {
    pub fn os_default() -> Self {
        if cfg!(windows) { Self::Windows } else { Self::Unix }
    }
}

/// Complete scanner configuration relevant to metadata mapping, ID generation, and directory walking.
#[derive(Debug, Clone)]
pub struct ScannerConfig {
    pub pid_track: String,
    pub pid_album: String,
    pub artist_joiner: String,
    pub ignored_articles: String,
    pub artist_split_exceptions: Vec<String>,
    pub group_album_releases: bool,
    pub follow_symlinks: bool,
    pub ignore_dot_folders: bool,
    pub genre_separators: String,
    pub append_subtitle: bool,
    pub tags: BTreeMap<String, TagOverride>,
    pub folder_id_style: FolderIdStyle,
    /// `Scanner.PurgeMissing`: `never` (the default), `always` or `full`; anything else is refused, as Go refuses it.
    pub purge_missing: String,
    /// `ArtistArtPriority`: which image files are artist images (a scan re-queues artist artwork when one changes).
    pub artist_art_priority: String,
    /// `PlaylistsPath`: where playlists count in a folder (empty: everywhere, the default).
    pub playlists_path: String,
    /// `AutoImportPlaylists`: phase 4 imports the playlist files (the default).
    pub auto_import_playlists: bool,
    /// `DefaultPlaylistPublicVisibility`: an imported playlist is public (off by default).
    pub default_playlist_public: bool,
    /// `EnableM3UExternalAlbumArt`: an `#EXTALBUMARTURL` that is an http(s) URL is kept (off by default; off too when
    /// `EnableExternalServices` is).
    pub m3u_external_album_art: bool,
    /// `EnableExternalServices` (on by default): off turns `EnableM3UExternalAlbumArt` off (`disableExternalServices`).
    pub external_services: bool,
    /// `Scanner.WatcherWait` as written, in nanoseconds: the folder watcher's quiet time before it scans
    /// ([`Self::watcher_wait`]).
    pub watcher_wait_ns: i64,
    /// `DevSelectiveWatcher` (on by default): the watcher scans the folders that changed; off, the whole library.
    pub dev_selective_watcher: bool,
}

/// Go's `consts.DefaultWatcherWait`.
pub const DEFAULT_WATCHER_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

impl Default for ScannerConfig {
    fn default() -> Self {
        Self {
            pid_track: "musicbrainz_trackid|albumid,discnumber,tracknumber,title".to_string(),
            pid_album: "musicbrainz_albumid|albumartistid,album,albumversion,releasedate".to_string(),
            artist_joiner: " • ".to_string(),
            ignored_articles: "The El La Los Las Le Les Os As O A".to_string(),
            artist_split_exceptions: Vec::new(),
            group_album_releases: false,
            follow_symlinks: true,
            ignore_dot_folders: true,
            genre_separators: String::new(),
            append_subtitle: true,
            tags: BTreeMap::new(),
            folder_id_style: FolderIdStyle::Auto,
            purge_missing: "never".to_string(),
            artist_art_priority: "artist.*, album/artist.*, external".to_string(),
            playlists_path: String::new(),
            auto_import_playlists: true,
            default_playlist_public: false,
            m3u_external_album_art: false,
            external_services: true,
            watcher_wait_ns: DEFAULT_WATCHER_WAIT.as_nanos() as i64,
            dev_selective_watcher: true,
        }
    }
}

/// `Scanner.PurgeMissing` as written: Go's `validatePurgeMissingOption` takes `never`, `always` or `full` only, and Go
/// does not start with anything else (`logFatal`), so a scan refuses it (`write::check_before_scan`).
fn purge_missing_value(v: &str) -> String {
    v.to_string()
}

impl ScannerConfig {
    /// Navidrome's config file as Navidrome finds it without `--configfile` (`config::file::locate`): `ND_CONFIGFILE` when
    /// something is there, else the first `navidrome.<ext>` in the working directory, in viper's order (json first).
    pub fn navidrome_file(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
        crate::config::locate_config_file(None, env("ND_CONFIGFILE"), &crate::config::RealFiles)
    }

    /// Loads scanner settings from an optional `navidrome.toml` file plus `ND_*` environment lookup. Another format is
    /// refused (Navidrome decides the format by the extension; the scanner reads TOML only).
    pub fn load(config_path: Option<&Path>, env: &dyn Fn(&str) -> Option<String>) -> Result<Self, String> {
        let mut cfg = Self::default();

        if let Some(path) = config_path {
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                return Err(format!(
                    "Navidrome config {} is not a .toml file: the scanner reads TOML only; pass --config with a TOML file holding the same settings",
                    path.display()
                ));
            }
            let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read Navidrome config {}: {e}", path.display()))?;
            cfg.apply_toml(&text, path)?;
        }

        // Navidrome (viper) takes an empty variable as unset, and the file's value stands; this scanner would take it.
        if let Some(key) = ENV_KEYS.iter().find(|k| env(k).is_some_and(|v| v.is_empty())) {
            return Err(format!(
                "{key} is set but empty: Navidrome takes an empty variable as unset and uses the config file's value; unset it, or give it a value"
            ));
        }
        cfg.apply_env(env)?;
        Ok(cfg)
    }

    /// Parses scanner-relevant keys from a Navidrome TOML config string (case-insensitive, viper-style).
    pub fn apply_toml(&mut self, text: &str, path: &Path) -> Result<(), String> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let table: toml::Table = text.parse().map_err(|e| format!("{}: {e}", path.display()))?;

        let mut flat = BTreeMap::<String, toml::Value>::new();
        flatten_toml(&table, "", &mut flat);

        let get_str = |k: &str| -> Option<String> {
            flat.get(k).and_then(|v| match v {
                toml::Value::String(s) => Some(s.clone()),
                toml::Value::Integer(i) => Some(i.to_string()),
                _ => None,
            })
        };
        let get_bool = |k: &str| -> Option<bool> {
            flat.get(k).and_then(|v| match v {
                toml::Value::Boolean(b) => Some(*b),
                toml::Value::String(s) => parse_bool_loose(s),
                _ => None,
            })
        };
        let get_str_list = |k: &str| -> Option<Vec<String>> {
            flat.get(k).and_then(|v| match v {
                toml::Value::Array(arr) => Some(arr.iter().filter_map(|item| item.as_str().map(str::to_string)).collect()),
                toml::Value::String(s) => Some(s.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()),
                _ => None,
            })
        };

        // an empty PID is Navidrome's default (`cmp.Or(Server.PID.Album, consts.DefaultAlbumPID)` after loading)
        if let Some(v) = get_str("pid.track").or_else(|| get_str("nd_pid_track")).filter(|v| !v.is_empty()) {
            self.pid_track = v;
        }
        if let Some(v) = get_str("pid.album").or_else(|| get_str("nd_pid_album")).filter(|v| !v.is_empty()) {
            self.pid_album = v;
        }
        if let Some(v) = get_str("scanner.artistjoiner").or_else(|| get_str("nd_scanner_artistjoiner")) {
            self.artist_joiner = v;
        }
        if let Some(v) = get_str("ignoredarticles").or_else(|| get_str("nd_ignoredarticles")) {
            self.ignored_articles = v;
        }
        if let Some(v) = get_str_list("scanner.artistsplitexceptions").or_else(|| get_str_list("nd_scanner_artistsplitexceptions")) {
            self.artist_split_exceptions = v;
        }
        if let Some(v) = get_bool("scanner.groupalbumreleases").or_else(|| get_bool("nd_scanner_groupalbumreleases")) {
            self.group_album_releases = v;
        }
        if let Some(v) = get_bool("scanner.followsymlinks").or_else(|| get_bool("nd_scanner_followsymlinks")) {
            self.follow_symlinks = v;
        }
        if let Some(v) = get_bool("scanner.ignoredotfolders").or_else(|| get_bool("nd_scanner_ignoredotfolders")) {
            self.ignore_dot_folders = v;
        }
        if let Some(v) = get_str("scanner.genreseparators").or_else(|| get_str("nd_scanner_genreseparators")) {
            self.genre_separators = v;
        }
        if let Some(v) = get_bool("subsonic.appendsubtitle").or_else(|| get_bool("nd_subsonic_appendsubtitle")) {
            self.append_subtitle = v;
        }
        if let Some(v) = get_str("scanner.purgemissing").or_else(|| get_str("nd_scanner_purgemissing")) {
            self.purge_missing = purge_missing_value(&v);
        }
        if let Some(v) = get_str("artistartpriority").or_else(|| get_str("nd_artistartpriority")) {
            self.artist_art_priority = v;
        }
        if let Some(v) = get_str("playlistspath").or_else(|| get_str("nd_playlistspath")) {
            self.playlists_path = v;
        }
        if let Some(v) = get_bool("autoimportplaylists").or_else(|| get_bool("nd_autoimportplaylists")) {
            self.auto_import_playlists = v;
        }
        if let Some(v) = get_bool("defaultplaylistpublicvisibility").or_else(|| get_bool("nd_defaultplaylistpublicvisibility")) {
            self.default_playlist_public = v;
        }
        if let Some(v) = get_bool("enablem3uexternalalbumart").or_else(|| get_bool("nd_enablem3uexternalalbumart")) {
            self.m3u_external_album_art = v;
        }
        if let Some(v) = get_bool("enableexternalservices").or_else(|| get_bool("nd_enableexternalservices")) {
            self.external_services = v;
        }
        // viper's decode: a string through `time.ParseDuration` (Navidrome stops on an error), a number as nanoseconds
        if let Some(v) = flat.get("scanner.watcherwait").or_else(|| flat.get("nd_scanner_watcherwait")) {
            self.watcher_wait_ns = match v {
                toml::Value::String(s) => go_duration(s).map_err(|e| format!("{}: Scanner.WatcherWait: {e}", path.display()))?,
                toml::Value::Integer(i) => *i,
                toml::Value::Float(f) => *f as i64,
                _ => return Err(format!("{}: Scanner.WatcherWait is not a duration", path.display())),
            };
        }
        if let Some(v) = get_bool("devselectivewatcher").or_else(|| get_bool("nd_devselectivewatcher")) {
            self.dev_selective_watcher = v;
        }

        // `[Tags.<name>]` table overrides
        for (key, val) in &table {
            if key.eq_ignore_ascii_case("tags") {
                if let toml::Value::Table(tags_tbl) = val {
                    for (tag_name, tag_val) in tags_tbl {
                        if let toml::Value::Table(t) = tag_val {
                            let ov = parse_tag_override(t);
                            self.tags.insert(tag_name.to_lowercase(), ov);
                        }
                    }
                }
            }
        }

        Ok(())
    }

    /// The scanner settings as `name=value` pairs (the scan's report prints them, so that a run can be checked against
    /// production's).
    pub fn summary(&self) -> Vec<(&'static str, String)> {
        let tags = self
            .tags
            .iter()
            .map(|(name, t)| {
                format!(
                    "{name}(aliases={}, type={}, maxLength={}, split={}, album={}, ignore={})",
                    t.aliases.join("|"),
                    t.tag_type,
                    t.max_length,
                    t.split.as_ref().map_or_else(|| "-".to_string(), |s| s.join("|")),
                    t.album,
                    t.ignore
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        vec![
            ("PID.Track", format!("{:?}", self.pid_track)),
            ("PID.Album", format!("{:?}", self.pid_album)),
            ("Scanner.PurgeMissing", format!("{:?}", self.purge_missing)),
            ("Scanner.FollowSymlinks", self.follow_symlinks.to_string()),
            ("Scanner.IgnoreDotFolders", self.ignore_dot_folders.to_string()),
            ("Scanner.GroupAlbumReleases", self.group_album_releases.to_string()),
            ("Scanner.ArtistJoiner", format!("{:?}", self.artist_joiner)),
            ("Scanner.ArtistSplitExceptions", format!("{:?}", self.artist_split_exceptions)),
            ("Scanner.GenreSeparators", format!("{:?}", self.genre_separators)),
            ("IgnoredArticles", format!("{:?}", self.ignored_articles)),
            ("Subsonic.AppendSubtitle", self.append_subtitle.to_string()),
            ("ArtistArtPriority", format!("{:?}", self.artist_art_priority)),
            ("PlaylistsPath", format!("{:?}", self.playlists_path)),
            ("AutoImportPlaylists", self.auto_import_playlists.to_string()),
            ("DefaultPlaylistPublicVisibility", self.default_playlist_public.to_string()),
            ("EnableM3UExternalAlbumArt", self.m3u_external_album_art.to_string()),
            ("EnableExternalServices", self.external_services.to_string()),
            ("Scanner.WatcherWait", super::criteria::duration_string(self.watcher_wait().as_nanos() as i64)),
            ("DevSelectiveWatcher", self.dev_selective_watcher.to_string()),
            ("Tags", format!("{{{tags}}}")),
        ]
    }

    /// Applies `ND_*` environment variable overrides. A value Navidrome would not start with is refused.
    pub fn apply_env(&mut self, env: &dyn Fn(&str) -> Option<String>) -> Result<(), String> {
        if let Some(v) = env("ND_PID_TRACK").filter(|s| !s.is_empty()) {
            self.pid_track = v;
        }
        if let Some(v) = env("ND_PID_ALBUM").filter(|s| !s.is_empty()) {
            self.pid_album = v;
        }
        if let Some(v) = env("ND_SCANNER_ARTISTJOINER") {
            self.artist_joiner = v;
        }
        if let Some(v) = env("ND_IGNOREDARTICLES") {
            self.ignored_articles = v;
        }
        if let Some(v) = env("ND_SCANNER_ARTISTSPLITEXCEPTIONS") {
            self.artist_split_exceptions = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        }
        if let Some(v) = env("ND_SCANNER_GROUPALBUMRELEASES").and_then(|s| parse_bool_loose(&s)) {
            self.group_album_releases = v;
        }
        if let Some(v) = env("ND_SCANNER_FOLLOWSYMLINKS").and_then(|s| parse_bool_loose(&s)) {
            self.follow_symlinks = v;
        }
        if let Some(v) = env("ND_SCANNER_IGNOREDOTFOLDERS").and_then(|s| parse_bool_loose(&s)) {
            self.ignore_dot_folders = v;
        }
        if let Some(v) = env("ND_SCANNER_GENRESEPARATORS") {
            self.genre_separators = v;
        }
        if let Some(v) = env("ND_SUBSONIC_APPENDSUBTITLE").and_then(|s| parse_bool_loose(&s)) {
            self.append_subtitle = v;
        }
        if let Some(v) = env("ND_SCANNER_PURGEMISSING") {
            self.purge_missing = purge_missing_value(&v);
        }
        if let Some(v) = env("ND_ARTISTARTPRIORITY") {
            self.artist_art_priority = v;
        }
        if let Some(v) = env("ND_PLAYLISTSPATH") {
            self.playlists_path = v;
        }
        if let Some(v) = env("ND_AUTOIMPORTPLAYLISTS").and_then(|s| parse_bool_loose(&s)) {
            self.auto_import_playlists = v;
        }
        if let Some(v) = env("ND_DEFAULTPLAYLISTPUBLICVISIBILITY").and_then(|s| parse_bool_loose(&s)) {
            self.default_playlist_public = v;
        }
        if let Some(v) = env("ND_ENABLEM3UEXTERNALALBUMART").and_then(|s| parse_bool_loose(&s)) {
            self.m3u_external_album_art = v;
        }
        if let Some(v) = env("ND_ENABLEEXTERNALSERVICES").and_then(|s| parse_bool_loose(&s)) {
            self.external_services = v;
        }
        if let Some(v) = env("ND_SCANNER_WATCHERWAIT") {
            self.watcher_wait_ns = go_duration(&v).map_err(|e| format!("ND_SCANNER_WATCHERWAIT: {e}"))?;
        }
        if let Some(v) = env("ND_DEVSELECTIVEWATCHER").and_then(|s| parse_bool_loose(&s)) {
            self.dev_selective_watcher = v;
        }
        Ok(())
    }

    /// `Scanner.WatcherWait` as Navidrome takes it: a negative one is the default (`durationNonNegativeOrDefault`);
    /// zero turns the watcher off.
    pub fn watcher_wait(&self) -> std::time::Duration {
        u64::try_from(self.watcher_wait_ns).map_or(DEFAULT_WATCHER_WAIT, std::time::Duration::from_nanos)
    }

    /// Whether an http(s) `#EXTALBUMARTURL` is kept (`EnableM3UExternalAlbumArt`, which `disableExternalServices`
    /// turns off with the external services).
    pub fn m3u_external_art(&self) -> bool {
        self.m3u_external_album_art && self.external_services
    }
}

/// The environment variables [`ScannerConfig::apply_env`] reads.
const ENV_KEYS: &[&str] = &[
    "ND_PID_TRACK",
    "ND_PID_ALBUM",
    "ND_SCANNER_ARTISTJOINER",
    "ND_IGNOREDARTICLES",
    "ND_SCANNER_ARTISTSPLITEXCEPTIONS",
    "ND_SCANNER_GROUPALBUMRELEASES",
    "ND_SCANNER_FOLLOWSYMLINKS",
    "ND_SCANNER_IGNOREDOTFOLDERS",
    "ND_SCANNER_GENRESEPARATORS",
    "ND_SUBSONIC_APPENDSUBTITLE",
    "ND_SCANNER_PURGEMISSING",
    "ND_ARTISTARTPRIORITY",
    "ND_PLAYLISTSPATH",
    "ND_AUTOIMPORTPLAYLISTS",
    "ND_DEFAULTPLAYLISTPUBLICVISIBILITY",
    "ND_ENABLEM3UEXTERNALALBUMART",
    "ND_ENABLEEXTERNALSERVICES",
    "ND_SCANNER_WATCHERWAIT",
    "ND_DEVSELECTIVEWATCHER",
];

/// `time.ParseDuration`, as viper's `StringToTimeDurationHookFunc` decodes a duration given as a string.
fn go_duration(s: &str) -> Result<i64, String> {
    super::criteria::go_parse_duration(s)
}

fn flatten_toml(table: &toml::Table, prefix: &str, out: &mut BTreeMap<String, toml::Value>) {
    for (k, v) in table {
        let name = format!("{prefix}{}", k.to_lowercase());
        if let toml::Value::Table(inner) = v {
            flatten_toml(inner, &format!("{name}."), out);
        } else {
            out.insert(name, v.clone());
        }
    }
}

fn parse_tag_override(t: &toml::Table) -> TagOverride {
    let mut ov = TagOverride::default();
    for (k, v) in t {
        match k.to_lowercase().as_str() {
            "aliases" => {
                if let toml::Value::Array(arr) = v {
                    ov.aliases = arr.iter().filter_map(|x| x.as_str().map(str::to_lowercase)).collect();
                }
            }
            "type" => {
                if let Some(s) = v.as_str() {
                    ov.tag_type = s.to_lowercase();
                }
            }
            "maxlength" => {
                if let Some(i) = v.as_integer() {
                    if i > 0 {
                        ov.max_length = i as usize;
                    }
                }
            }
            "split" => {
                if let toml::Value::Array(arr) = v {
                    ov.split = Some(arr.iter().filter_map(|x| x.as_str().map(str::to_string)).collect());
                }
            }
            "album" => {
                if let Some(b) = v.as_bool() {
                    ov.album = b;
                }
            }
            "ignore" => {
                if let Some(b) = v.as_bool() {
                    ov.ignore = b;
                }
            }
            _ => {}
        }
    }
    ov
}

fn parse_bool_loose(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "t" | "true" | "yes" | "on" => Some(true),
        "0" | "f" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_variable_apply_env_reads_is_checked_for_emptiness() {
        let read = std::cell::RefCell::new(Vec::<String>::new());
        let env = |k: &str| {
            read.borrow_mut().push(k.to_string());
            None
        };
        ScannerConfig::default().apply_env(&env).unwrap();
        assert!(!read.borrow().is_empty());
        for k in read.borrow().iter() {
            assert!(ENV_KEYS.contains(&k.as_str()), "{k} is read but not in ENV_KEYS");
        }
    }

    #[test]
    fn an_empty_pid_is_navidromes_default() {
        let d = ScannerConfig::default();
        for text in ["[PID]\nTrack = \"\"\nAlbum = \"\"\n", "PID.Track = \"\"\nPID.Album = \"\"\n", "ND_PID_TRACK = \"\"\nND_PID_ALBUM = \"\"\n"] {
            let mut cfg = ScannerConfig::default();
            cfg.apply_toml(text, Path::new("navidrome.toml")).unwrap();
            assert_eq!((cfg.pid_track.as_str(), cfg.pid_album.as_str()), (d.pid_track.as_str(), d.pid_album.as_str()), "{text}");
        }
        let mut cfg = ScannerConfig::default();
        cfg.apply_toml("[PID]\nAlbum = \"album\"\n", Path::new("navidrome.toml")).unwrap();
        assert_eq!((cfg.pid_track.as_str(), cfg.pid_album.as_str()), (d.pid_track.as_str(), "album"));
    }

    #[test]
    fn the_watcher_wait_is_read_as_navidrome_reads_it() {
        use std::time::Duration;
        let toml = |text: &str| {
            let mut cfg = ScannerConfig::default();
            cfg.apply_toml(text, Path::new("navidrome.toml")).map(|()| cfg)
        };
        assert_eq!(ScannerConfig::default().watcher_wait(), Duration::from_secs(5));
        assert_eq!(toml("[Scanner]\nWatcherWait = '1m30s'").unwrap().watcher_wait(), Duration::from_secs(90));
        // a number is nanoseconds; zero turns the watcher off; a negative one is the default
        assert_eq!(toml("[Scanner]\nWatcherWait = 2000000000").unwrap().watcher_wait(), Duration::from_secs(2));
        assert_eq!(toml("Scanner.WatcherWait = 0").unwrap().watcher_wait(), Duration::ZERO);
        assert_eq!(toml("[Scanner]\nWatcherWait = '-1s'").unwrap().watcher_wait(), Duration::from_secs(5));
        // Navidrome does not start with a string time.ParseDuration refuses
        assert!(toml("[Scanner]\nWatcherWait = '5'").is_err());
        assert!(toml("DevSelectiveWatcher = false").is_ok_and(|c| !c.dev_selective_watcher));
        let env = |k: &str| match k {
            "ND_SCANNER_WATCHERWAIT" => Some("750ms".to_string()),
            "ND_DEVSELECTIVEWATCHER" => Some("false".to_string()),
            _ => None,
        };
        let mut cfg = ScannerConfig::default();
        cfg.apply_env(&env).unwrap();
        assert_eq!((cfg.watcher_wait(), cfg.dev_selective_watcher), (Duration::from_millis(750), false));
        assert!(ScannerConfig::default().apply_env(&|k: &str| (k == "ND_SCANNER_WATCHERWAIT").then(|| "soon".to_string())).is_err());
    }
}
