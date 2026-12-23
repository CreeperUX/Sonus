//! What becomes of each of Navidrome's settings when there is no Navidrome (`SONUS_NAVIDROME=off`,
//! `docs/navidrome-retirement.md` 3.6): the owner keeps the environment, the flags and the config file they had, and is
//! told what of it no longer does anything. All of the frozen Navidrome's settings are here (`conf/configuration.go`, the
//! old names it still takes among them), by the names Navidrome gives them; the tests hold the table to that list, and to
//! what `Config::load` and the scanner's settings really read.

use super::{ConfigFile, Navidrome, Source, env_name, parse_bool, parse_go_duration};

/// What a setting is worth here.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// In force: this server reads it.
    Here,
    /// The old name of another setting, read when that one is set nowhere: in force as far as that one is.
    Old(&'static str),
    /// No longer in force, and nothing is less safe for it: named once at the start when it asks for something. What
    /// Navidrome does when it is not set, and what the owner should know besides the name (often nothing).
    Gone(Usual, &'static str),
    /// Not supported, and the owner would believe in a protection that is not there: the server does not start, and says
    /// this.
    Refused(&'static str),
}

/// Navidrome's default, or whatever else asks for nothing that is missing here. (An empty text never asks for anything.)
#[derive(Clone, Copy, Debug)]
pub enum Usual {
    Text(&'static str),
    Bool(bool),
    Number(i64),
    /// As Go writes a duration.
    Time(&'static str),
    /// A switch, on by default, of something that is gone: off is what the owner gets, on is what everyone had.
    Either,
    /// Navidrome's default depends on the computer.
    Unfixed,
}

impl Usual {
    fn is(self, text: &str) -> bool {
        let text = text.trim();
        text.is_empty()
            || match self {
                Usual::Text(usual) => text.eq_ignore_ascii_case(usual),
                Usual::Bool(usual) => parse_bool(text) == Some(usual),
                Usual::Number(usual) => text.parse() == Ok(usual),
                Usual::Time(usual) => parse_go_duration(text) == parse_go_duration(usual),
                Usual::Either => true,
                Usual::Unfixed => false,
            }
    }
}

use Kind::{Gone, Here, Old, Refused};
use Usual::{Bool, Either, Number, Text, Time, Unfixed};

const NO_SCROBBLING: &str = "plays are not sent to Last.fm";
const NO_LISTENBRAINZ: &str = "plays are not sent to ListenBrainz";
const NO_BACKUPS: &str = "this server makes no backups";
const BASE_URL: &str = "BaseURL says it";
const TLS: &str = "this server serves plain HTTP: put TLS in a proxy in front of it";

pub const SETTINGS: &[(&str, Kind)] = &[
    // the server
    ("Address", Here),
    ("Port", Here),
    // (of a unix socket's file, which `Address` can no longer name: config.rs)
    ("UnixSocketPerm", Gone(Text("0660"), "")),
    ("EnforceNonRootUser", Here),
    ("MusicFolder", Here),
    ("DataFolder", Here),
    ("CacheFolder", Here),
    ("DbPath", Here),
    ("LogLevel", Gone(Text("info"), "SONUS_LOG sets it")),
    ("LogFile", Gone(Text(""), "the log goes to the container's output")),
    ("EnableLogRedacting", Gone(Bool(true), "")),
    ("SessionTimeout", Here),
    ("BaseURL", Here),
    ("BasePath", Gone(Text(""), BASE_URL)),
    ("BaseHost", Gone(Text(""), BASE_URL)),
    ("BaseScheme", Gone(Text(""), BASE_URL)),
    ("TLSCert", Refused(TLS)),
    ("TLSKey", Refused(TLS)),
    ("HTTPHeaders.FrameOptions", Here),
    ("HTTPSecurityHeaders.CustomFrameOptionsValue", Old("HTTPHeaders.FrameOptions")),
    ("EnableScheduledDBAnalyze", Here),
    ("EnableInsightsCollector", Gone(Bool(false), "")),
    (
        "Backup.Schedule",
        Refused(
            "Navidrome made the backups Backup.Schedule asks for, and this server makes none: have the data folder backed up some \
             other way, then unset Backup.Schedule",
        ),
    ),
    ("Backup.Path", Gone(Text(""), NO_BACKUPS)),
    ("Backup.Count", Gone(Number(0), NO_BACKUPS)),
    ("Prometheus.Enabled", Gone(Bool(false), "there is no metrics page")),
    ("Prometheus.MetricsPath", Gone(Text("/metrics"), "")),
    ("Prometheus.Password", Gone(Text(""), "")),
    ("Plugins.Enabled", Gone(Either, "")),
    ("Plugins.Folder", Gone(Text(""), "there are no plugins")),
    ("Plugins.CacheSize", Gone(Text("200MB"), "")),
    ("Plugins.AutoReload", Gone(Bool(false), "")),
    ("Plugins.LogLevel", Gone(Text(""), "")),
    ("Jellyfin.Enabled", Gone(Bool(false), "Jellyfin's apps cannot connect")),
    ("Jellyfin.ServerName", Gone(Text(""), "")),
    ("Jellyfin.ExposedPublicUsers", Gone(Text(""), "")),
    ("Jellyfin.AutoDiscovery", Gone(Bool(false), "")),
    ("Jellyfin.QuickConnect", Gone(Either, "")),
    ("Jellyfin.MaxConcurrentStreams", Gone(Unfixed, "")),
    ("Jukebox.Enabled", Gone(Bool(false), "there is no jukebox")),
    ("Jukebox.Devices", Gone(Text(""), "")),
    ("Jukebox.Default", Gone(Text(""), "")),
    ("Jukebox.AdminOnly", Gone(Either, "")),
    ("MPVPath", Gone(Text(""), "")),
    ("MPVCmdTemplate", Gone(Text("mpv --audio-device=%d --no-audio-display %f --input-ipc-server=%s"), "")),
    ("Inspect.Enabled", Gone(Either, "")),
    ("Inspect.MaxRequests", Gone(Number(1), "")),
    ("Inspect.BacklogLimit", Gone(Number(100), "")),
    ("Inspect.BacklogTimeout", Gone(Number(60_000_000_000), "")),
    // signing in
    ("AuthRequestLimit", Here),
    ("AuthWindowLength", Here),
    ("PasswordEncryptionKey", Here),
    ("Sonus.TwoFactor", Here),
    ("EnableUserEditing", Here),
    ("EnableGravatar", Here),
    ("ExtAuth.TrustedSources", Here),
    ("ReverseProxyWhitelist", Old("ExtAuth.TrustedSources")),
    // nobody would check that user any more, and a client must not believe itself signed in
    (
        "ExtAuth.UserHeader",
        Refused(
            "signing in by a proxy's header (ExtAuth.UserHeader) went with Navidrome; unset it (ExtAuth.TrustedSources stays: it tells \
             the clients' own addresses)",
        ),
    ),
    ("ReverseProxyUserHeader", Old("ExtAuth.UserHeader")),
    ("ExtAuth.LogoutURL", Gone(Text(""), "")),
    // the library
    ("Scanner.Enabled", Here),
    ("Scanner.Schedule", Gone(Text("0"), "new music comes in by the folder watcher and the start-up scan")),
    ("Scanner.WatcherWait", Here),
    ("Scanner.ScanOnStartup", Here),
    ("Scanner.Extractor", Gone(Text("taglib"), "")),
    ("Scanner.ArtistJoiner", Here),
    ("Scanner.ArtistSplitExceptions", Here),
    ("Scanner.GenreSeparators", Here),
    ("Scanner.GroupAlbumReleases", Here),
    ("Scanner.FollowSymlinks", Here),
    ("Scanner.IgnoreDotFolders", Here),
    ("Scanner.PurgeMissing", Here),
    ("PID.Track", Here),
    ("PID.Album", Here),
    ("Tags", Here),
    ("AutoImportPlaylists", Here),
    ("DefaultPlaylistPublicVisibility", Here),
    ("PlaylistsPath", Here),
    ("SmartPlaylistRefreshDelay", Here),
    ("AlbumPlayCountMode", Here),
    ("EnableScrobbleHistory", Here),
    ("RecentlyAddedByModTime", Here),
    ("PreferSortTags", Here),
    ("EnableNaturalSorting", Here),
    ("IgnoredArticles", Here),
    ("IndexGroups", Gone(Text("A B C D E F G H I J K L M N O P Q R S T U V W X-Z(XYZ) [Unknown]([)"), "")),
    ("Search.Backend", Gone(Text("fts"), "there is one search, the full-text one")),
    ("Search.FullString", Gone(Bool(false), "the search goes by words")),
    ("SearchFullString", Gone(Bool(false), "the search goes by words")),
    ("Matcher.PreferStarred", Gone(Bool(true), "")),
    ("Matcher.FuzzyThreshold", Gone(Number(85), "")),
    ("SimilarSongsMatchThreshold", Gone(Number(85), "")),
    ("Subsonic.AppendSubtitle", Here),
    ("Subsonic.AppendAlbumVersion", Here),
    ("Subsonic.ArtistParticipations", Here),
    ("Subsonic.DefaultReportRealPath", Here),
    ("Subsonic.EnableAverageRating", Here),
    ("Subsonic.LegacyClients", Here),
    ("Subsonic.MinimalClients", Here),
    // pictures and lyrics
    ("ImageCacheSize", Here),
    ("EnableMediaFileCoverArt", Here),
    ("EnableArtworkPrecache", Gone(Either, "")),
    ("EnableM3UExternalAlbumArt", Gone(Bool(false), "playlists' pictures are not fetched from the web")),
    ("CoverArtPriority", Here),
    ("CoverArtQuality", Here),
    ("CoverJpegQuality", Old("CoverArtQuality")),
    ("EnableWebPEncoding", Gone(Bool(false), "covers are not made smaller as WebP")),
    ("ArtistArtPriority", Here),
    ("ArtistImageFolder", Here),
    ("DiscArtPriority", Here),
    ("MaxImageUploadSize", Here),
    ("MaxImageSize", Here),
    ("LyricsPriority", Here),
    // playing. (There are no downloads, shares or uploads to switch on: these three are what `getUser` says of them.)
    ("EnableDownloads", Here),
    ("EnableSharing", Here),
    ("EnableArtworkUpload", Here),
    ("AutoTranscodeDownload", Gone(Bool(false), "")),
    ("ShareURL", Gone(Text(""), "")),
    ("DefaultShareExpiration", Gone(Time("8760h"), "")),
    ("DefaultDownloadableShare", Gone(Bool(false), "")),
    ("EnableTranscodingConfig", Gone(Bool(false), "")),
    ("TranscodingCacheSize", Here),
    ("DefaultDownsamplingFormat", Here),
    ("FFmpegPath", Here),
    ("Transcoding.MaxConcurrent", Here),
    ("Transcoding.MaxConcurrentPerUser", Here),
    ("Transcoding.EnableCancellation", Here),
    ("EnableTranscodingCancellation", Old("Transcoding.EnableCancellation")),
    // other people's services
    ("EnableExternalServices", Here),
    ("Agents", Here),
    ("Deezer.Enabled", Here),
    ("Deezer.Language", Here),
    ("LastFM.Enabled", Gone(Either, "")),
    ("LastFM.ApiKey", Gone(Text(""), NO_SCROBBLING)),
    ("LastFM.Secret", Gone(Text(""), NO_SCROBBLING)),
    ("LastFM.Language", Gone(Text("en"), "")),
    ("LastFM.ScrobbleFirstArtistOnly", Gone(Bool(false), "")),
    ("ListenBrainz.Enabled", Gone(Either, "")),
    ("ListenBrainz.BaseURL", Gone(Text("https://api.listenbrainz.org/1/"), NO_LISTENBRAINZ)),
    ("ListenBrainz.ArtistAlgorithm", Gone(Text("session_based_days_9000_session_300_contribution_5_threshold_15_limit_50_skip_30"), "")),
    ("ListenBrainz.TrackAlgorithm", Gone(Text("session_based_days_9000_session_300_contribution_5_threshold_15_limit_50_skip_30"), "")),
    ("Spotify.ID", Gone(Text(""), "")),
    ("Spotify.Secret", Gone(Text(""), "")),
    // Navidrome's own interface
    ("UILoginBackgroundURL", Gone(Text(""), "")),
    ("UIWelcomeMessage", Gone(Text(""), "")),
    ("MaxSidebarPlaylists", Gone(Number(100), "")),
    ("EnableFavourites", Gone(Bool(true), "")),
    ("EnableStarRating", Gone(Bool(true), "")),
    ("DefaultTheme", Gone(Text("Sonus"), "")),
    ("DefaultLanguage", Gone(Text(""), "")),
    ("DefaultUIVolume", Gone(Number(100), "")),
    ("UISearchDebounceMs", Gone(Number(200), "")),
    ("UICoverArtSize", Gone(Number(300), "")),
    ("EnableReplayGain", Gone(Bool(true), "")),
    ("EnableCoverAnimation", Gone(Bool(true), "")),
    ("EnableNowPlaying", Gone(Bool(true), "")),
    ("UIPlaybackReportInterval", Gone(Time("1m"), "")),
    ("GATrackingID", Gone(Text(""), "")),
    // its developers'
    (
        "DevAutoCreateAdminPassword",
        Refused(
            "this server makes no first admin by itself (DevAutoCreateAdminPassword), so on a new database whoever comes first could \
             become it; unset it, and make the first admin in the browser",
        ),
    ),
    ("DevAutoLoginUsername", Here),
    ("DevSelectiveWatcher", Here),
    ("DevLogLevels", Gone(Text(""), "SONUS_LOG sets them")),
    ("DevLogSourceLine", Gone(Bool(false), "")),
    ("DevEnableProfiler", Gone(Bool(false), "")),
    ("DevActivityPanel", Gone(Bool(true), "")),
    ("DevActivityPanelUpdateRate", Gone(Time("300ms"), "")),
    ("DevSidebarPlaylists", Gone(Bool(true), "")),
    ("DevShowArtistPage", Gone(Bool(true), "")),
    ("DevUIShowConfig", Gone(Bool(true), "")),
    ("DevNewEventStream", Gone(Bool(true), "")),
    ("DevOffsetOptimize", Gone(Number(50_000), "")),
    ("DevArtworkMaxRequests", Gone(Unfixed, "")),
    ("DevArtworkThrottleBacklogLimit", Gone(Number(100), "")),
    ("DevArtworkThrottleBacklogTimeout", Gone(Time("1m"), "")),
    ("DevArtworkThrottleBuffered", Gone(Bool(true), "")),
    ("DevArtworkWorkerConcurrency", Gone(Unfixed, "")),
    ("DevArtworkExternalMaxRPS", Gone(Number(2), "")),
    ("DevArtistInfoTimeToLive", Gone(Time("24h"), "")),
    ("DevAlbumInfoTimeToLive", Gone(Time("168h"), "")),
    ("DevExternalScanner", Gone(Bool(true), "")),
    ("DevScannerThreads", Gone(Number(5), "")),
    ("DevInsightsInitialDelay", Gone(Time("30m"), "")),
    ("DevEnablePlayerInsights", Gone(Either, "")),
    ("DevEnablePluginsInsights", Gone(Either, "")),
    ("DevPluginCompilationTimeout", Gone(Time("1m"), "")),
    ("DevExternalArtistFetchMultiplier", Gone(Text("1.5"), "")),
    ("DevPreserveUnicodeInExternalCalls", Gone(Bool(false), "")),
    ("DevEnableMediaFileProbe", Gone(Either, "")),
    ("DevEnableBufferedScrobble", Gone(Either, "")),
];

/// The settings that are tables of the owner's own names, in the config file.
const TABLES: [&str; 2] = ["tags.", "devloglevels."];

/// Whether a setting (by its lowercase dotted name) does anything without Navidrome.
pub fn in_force(name: &str) -> bool {
    SETTINGS.iter().any(|(known, kind)| known.eq_ignore_ascii_case(name) && matches!(kind, Here | Old(_)))
}

/// Why a server without Navidrome does not start with this setting.
pub fn refusal(name: &str) -> &'static str {
    SETTINGS.iter().find_map(|(known, kind)| if let (true, Refused(why)) = (*known == name, kind) { Some(*why) } else { None }).unwrap_or_default()
}

/// What to tell the owner, a line each, when there is no Navidrome: which of the settings they made do nothing any more
/// (their names, never their values), and which names in their config file nobody knows, as Navidrome told them. An error:
/// a setting the server does not start with.
pub(super) fn without_navidrome(nd: &Navidrome) -> Result<Vec<String>, String> {
    let mut gone = Vec::new();
    for (name, kind) in SETTINGS {
        let lower = name.to_lowercase();
        let (text, source) = match nd.find(&lower) {
            Some(found) => found,
            None if nd.file.is_some_and(|file| file.names().any(|key| key.strip_prefix(&lower).is_some_and(|rest| rest.starts_with('.')))) => {
                (None, Source::File)
            }
            None => continue,
        };
        // (a value that is no text is a list or a table: something is asked for)
        let asks = |usual: Usual| text.as_deref().is_none_or(|text| !usual.is(text));
        let said = match kind {
            Here | Old(_) => continue,
            Gone(usual, said) if asks(*usual) => *said,
            Gone(..) => continue,
            // `Config::load` has looked at these itself, in both modes or under both names
            Refused(_) if ["TLSCert", "TLSKey", "ExtAuth.UserHeader"].contains(name) => continue,
            Refused(_) if !asks(Text("")) => continue,
            // Navidrome made none either
            Refused(_) if *name == "Backup.Schedule" && !backs_up(nd) => NO_BACKUPS,
            Refused(why) => return Err(format!("SONUS_NAVIDROME=off: {why}")),
        };
        // the name as the owner wrote it, to be found again
        let written = match source {
            Source::Environment => env_name(name),
            Source::CommandLine => format!("--{lower}"),
            Source::File | Source::Default => name.to_string(),
        };
        gone.push(if said.is_empty() { written } else { format!("{written} ({said})") });
    }
    let mut notes = Vec::new();
    if !gone.is_empty() {
        notes.push(format!("SONUS_NAVIDROME=off: these settings were Navidrome's and do nothing any more; they can be removed: {}", gone.join(", ")));
    }
    if let Some(file) = nd.file {
        let unknown = unknown(file);
        if !unknown.is_empty() {
            notes.push(format!("{}: there are no such settings, and they do nothing: {}", file.path.display(), unknown.join(", ")));
        }
    }
    Ok(notes)
}

/// `validateBackupSchedule`: Navidrome makes backups when it knows where to, and how many to keep.
fn backs_up(nd: &Navidrome) -> bool {
    let set = |name: &str, nothing: Usual| nd.find(name).is_some_and(|(text, _)| text.is_none_or(|text| !nothing.is(&text)));
    set("backup.path", Text("")) && set("backup.count", Number(0))
}

fn unknown(file: &ConfigFile) -> Vec<&str> {
    let known = |name: &str| SETTINGS.iter().any(|(known, _)| known.eq_ignore_ascii_case(name)) || TABLES.iter().any(|table| name.starts_with(table));
    let mut unknown: Vec<&str> = file.names().filter(|name| !known(name)).collect();
    unknown.sort_unstable();
    unknown
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// All of the frozen Navidrome's settings with its defaults: the fields of `configOptions` in `conf/configuration.go`
    /// (which its `configKeys` takes for the names it knows), then the old names and the removed ones. (The login page's
    /// background, a picture written out, is left empty, and so is what has no default; what depends on the computer is as it is on one.)
    pub const NAVIDROMES: &[(&str, &str)] = &[
        ("Address", "0.0.0.0"),
        ("Port", "4533"),
        ("UnixSocketPerm", "0660"),
        ("EnforceNonRootUser", "false"),
        ("MusicFolder", "music"),
        ("DataFolder", "."),
        ("CacheFolder", ""),
        ("DbPath", ""),
        ("LogLevel", "info"),
        ("LogFile", ""),
        ("SessionTimeout", "48h"),
        ("BaseURL", ""),
        ("BasePath", ""),
        ("BaseHost", ""),
        ("BaseScheme", ""),
        ("TLSCert", ""),
        ("TLSKey", ""),
        ("UILoginBackgroundURL", ""),
        ("UIWelcomeMessage", ""),
        ("MaxSidebarPlaylists", "100"),
        ("EnableTranscodingConfig", "false"),
        ("EnableDownloads", "true"),
        ("EnableExternalServices", "true"),
        ("EnableM3UExternalAlbumArt", "false"),
        ("EnableInsightsCollector", "false"),
        ("EnableScheduledDBAnalyze", "true"),
        ("EnableMediaFileCoverArt", "true"),
        ("TranscodingCacheSize", "100MB"),
        ("ImageCacheSize", "100MB"),
        ("AlbumPlayCountMode", "absolute"),
        ("EnableArtworkPrecache", "true"),
        ("AutoImportPlaylists", "true"),
        ("DefaultPlaylistPublicVisibility", "false"),
        ("PlaylistsPath", ""),
        ("SmartPlaylistRefreshDelay", "5s"),
        ("AutoTranscodeDownload", "false"),
        ("DefaultDownsamplingFormat", "opus"),
        ("Search.Backend", "fts"),
        ("Search.FullString", "false"),
        ("Matcher.PreferStarred", "true"),
        ("Matcher.FuzzyThreshold", "85"),
        ("RecentlyAddedByModTime", "false"),
        ("PreferSortTags", "false"),
        ("EnableNaturalSorting", "false"),
        ("IgnoredArticles", "The El La Los Las Le Les Os As O A"),
        ("IndexGroups", "A B C D E F G H I J K L M N O P Q R S T U V W X-Z(XYZ) [Unknown]([)"),
        ("FFmpegPath", ""),
        ("MPVPath", ""),
        ("MPVCmdTemplate", "mpv --audio-device=%d --no-audio-display %f --input-ipc-server=%s"),
        ("CoverArtPriority", "cover.*, folder.*, front.*, embedded, external"),
        ("CoverArtQuality", "75"),
        ("EnableWebPEncoding", "false"),
        ("ArtistArtPriority", "artist.*, album/artist.*, external"),
        ("ArtistImageFolder", ""),
        ("DiscArtPriority", "disc*.*, cd*.*, cover.*, folder.*, front.*, discsubtitle, embedded"),
        ("LyricsPriority", ".ttml,.yaml,.yml,.elrc,.lrc,.srt,.txt,embedded"),
        ("EnableGravatar", "false"),
        ("EnableFavourites", "true"),
        ("EnableStarRating", "true"),
        ("EnableUserEditing", "true"),
        ("EnableArtworkUpload", "true"),
        ("MaxImageUploadSize", "10MB"),
        ("MaxImageSize", "20MB"),
        ("EnableSharing", "true"),
        ("ShareURL", ""),
        ("DefaultShareExpiration", "8760h"),
        ("DefaultDownloadableShare", "false"),
        ("DefaultTheme", "Sonus"),
        ("DefaultLanguage", ""),
        ("DefaultUIVolume", "100"),
        ("UISearchDebounceMs", "200"),
        ("UICoverArtSize", "300"),
        ("EnableReplayGain", "true"),
        ("EnableCoverAnimation", "true"),
        ("EnableNowPlaying", "true"),
        ("UIPlaybackReportInterval", "1m"),
        ("GATrackingID", ""),
        ("EnableLogRedacting", "true"),
        ("AuthRequestLimit", "5"),
        ("AuthWindowLength", "20s"),
        ("PasswordEncryptionKey", ""),
        ("ExtAuth.TrustedSources", ""),
        ("ExtAuth.UserHeader", "Remote-User"),
        ("ExtAuth.LogoutURL", ""),
        ("Sonus.TwoFactor", "required"),
        ("Plugins.Enabled", "true"),
        ("Plugins.Folder", ""),
        ("Plugins.CacheSize", "200MB"),
        ("Plugins.AutoReload", "false"),
        ("Plugins.LogLevel", ""),
        ("HTTPHeaders.FrameOptions", "DENY"),
        ("Prometheus.Enabled", "false"),
        ("Prometheus.MetricsPath", "/metrics"),
        ("Prometheus.Password", ""),
        ("Scanner.Enabled", "true"),
        ("Scanner.Schedule", "0"),
        ("Scanner.WatcherWait", "5s"),
        ("Scanner.ScanOnStartup", "true"),
        ("Scanner.Extractor", "taglib"),
        ("Scanner.ArtistJoiner", " • "),
        ("Scanner.ArtistSplitExceptions", ""),
        ("Scanner.GenreSeparators", ""),
        ("Scanner.GroupAlbumReleases", "false"),
        ("Scanner.FollowSymlinks", "true"),
        ("Scanner.IgnoreDotFolders", "true"),
        ("Scanner.PurgeMissing", "never"),
        ("Jukebox.Enabled", "false"),
        ("Jukebox.Devices", ""),
        ("Jukebox.Default", ""),
        ("Jukebox.AdminOnly", "true"),
        ("Backup.Count", "0"),
        ("Backup.Path", ""),
        ("Backup.Schedule", ""),
        ("PID.Track", "musicbrainz_trackid|albumid,discnumber,tracknumber,title"),
        ("PID.Album", "musicbrainz_albumid|albumartistid,album,albumversion,releasedate"),
        ("Inspect.Enabled", "true"),
        ("Inspect.MaxRequests", "1"),
        ("Inspect.BacklogLimit", "100"),
        ("Inspect.BacklogTimeout", "60000000000"),
        ("Subsonic.AppendSubtitle", "true"),
        ("Subsonic.AppendAlbumVersion", "true"),
        ("Subsonic.ArtistParticipations", "false"),
        ("Subsonic.DefaultReportRealPath", "false"),
        ("Subsonic.EnableAverageRating", "true"),
        ("Subsonic.LegacyClients", "DSub"),
        ("Subsonic.MinimalClients", "SubMusic"),
        ("Transcoding.MaxConcurrent", "0"),
        ("Transcoding.MaxConcurrentPerUser", "0"),
        ("Transcoding.EnableCancellation", "false"),
        ("LastFM.Enabled", "true"),
        ("LastFM.ApiKey", ""),
        ("LastFM.Secret", ""),
        ("LastFM.Language", "en"),
        ("LastFM.ScrobbleFirstArtistOnly", "false"),
        ("Deezer.Enabled", "true"),
        ("Deezer.Language", "en"),
        ("ListenBrainz.Enabled", "true"),
        ("ListenBrainz.BaseURL", "https://api.listenbrainz.org/1/"),
        ("ListenBrainz.ArtistAlgorithm", "session_based_days_9000_session_300_contribution_5_threshold_15_limit_50_skip_30"),
        ("ListenBrainz.TrackAlgorithm", "session_based_days_9000_session_300_contribution_5_threshold_15_limit_50_skip_30"),
        ("Jellyfin.Enabled", "false"),
        ("Jellyfin.ServerName", ""),
        ("Jellyfin.ExposedPublicUsers", ""),
        ("Jellyfin.AutoDiscovery", "false"),
        ("Jellyfin.QuickConnect", "true"),
        ("Jellyfin.MaxConcurrentStreams", "4"),
        ("EnableScrobbleHistory", "true"),
        ("Tags", ""),
        ("Agents", "deezer,lastfm,listenbrainz"),
        ("DevLogLevels", ""),
        ("DevLogSourceLine", "false"),
        ("DevEnableProfiler", "false"),
        ("DevAutoCreateAdminPassword", ""),
        ("DevAutoLoginUsername", ""),
        ("DevActivityPanel", "true"),
        ("DevActivityPanelUpdateRate", "300ms"),
        ("DevSidebarPlaylists", "true"),
        ("DevShowArtistPage", "true"),
        ("DevUIShowConfig", "true"),
        ("DevNewEventStream", "true"),
        ("DevOffsetOptimize", "50000"),
        ("DevArtworkMaxRequests", "4"),
        ("DevArtworkThrottleBacklogLimit", "100"),
        ("DevArtworkThrottleBacklogTimeout", "1m"),
        ("DevArtworkThrottleBuffered", "true"),
        ("DevArtworkWorkerConcurrency", "4"),
        ("DevArtworkExternalMaxRPS", "2"),
        ("DevArtistInfoTimeToLive", "24h"),
        ("DevAlbumInfoTimeToLive", "168h"),
        ("DevExternalScanner", "true"),
        ("DevScannerThreads", "5"),
        ("DevSelectiveWatcher", "true"),
        ("DevInsightsInitialDelay", "30m"),
        ("DevEnablePlayerInsights", "true"),
        ("DevEnablePluginsInsights", "true"),
        ("DevPluginCompilationTimeout", "1m"),
        ("DevExternalArtistFetchMultiplier", "1.5"),
        ("DevPreserveUnicodeInExternalCalls", "false"),
        ("DevEnableMediaFileProbe", "true"),
        ("DevEnableBufferedScrobble", ""),
        ("SearchFullString", "false"),
        ("ReverseProxyWhitelist", ""),
        ("ReverseProxyUserHeader", ""),
        ("HTTPSecurityHeaders.CustomFrameOptionsValue", "DENY"),
        ("CoverJpegQuality", "75"),
        ("SimilarSongsMatchThreshold", "85"),
        ("EnableTranscodingCancellation", "false"),
        ("Spotify.ID", ""),
        ("Spotify.Secret", ""),
    ];

    #[test]
    fn every_setting_of_navidromes_has_its_place() {
        let table: Vec<&str> = SETTINGS.iter().map(|(name, _)| *name).collect();
        for (name, _) in NAVIDROMES {
            assert_eq!(table.iter().filter(|known| *known == name).count(), 1, "{name}");
        }
        assert_eq!(table.len(), NAVIDROMES.len(), "and nothing else is in the table");
        for (name, kind) in SETTINGS {
            match kind {
                Old(new) => assert!(table.contains(new), "{name}"),
                // a switch nobody misses is one that was on, or that Navidrome ignored
                Gone(Either, _) => assert!(NAVIDROMES.iter().any(|(known, default)| known == name && ["true", ""].contains(default)), "{name}"),
                Gone(usual, _) if !matches!(usual, Unfixed) => {
                    assert!(NAVIDROMES.iter().any(|(known, default)| known == name && usual.is(default)), "{name}: not Navidrome's default");
                }
                _ => {}
            }
        }
        assert!(in_force("scanner.enabled") && in_force("reverseproxywhitelist") && !in_force("loglevel") && !in_force("extauth.userheader"));
        assert!(refusal("ExtAuth.UserHeader").contains("TrustedSources"));
    }
}
