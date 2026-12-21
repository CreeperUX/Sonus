//! The playback library (`docs/streaming-renditions.md`): pre-generated, seekable playback renditions (lossless FLAC
//! with 1-second `SEEKTABLE`, plus Opus 256 / 160 / 96 kbps in Ogg containers) and EBU R128 loudness measurements.
//!
//! Off by default (`SONUS_RENDITIONS_ENABLED`): when off, nothing here runs and existing clients see zero changes.
//! Original music files and Navidrome's database are never modified; the ledger (`sonus-renditions.db`) and rendition
//! files live in their own folder and can be deleted and regenerated at any time.

pub mod api;
pub mod audio_meta;
pub mod ledger;
pub mod worker;

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing::info;

use crate::config::{Config, RealFiles, Sources};
use crate::db::Db;
use crate::library::transcoder::Transcoder;
use crate::mirror::throttle::Hours;
use ledger::{AlbumLoudness, HealthReport, Ledger, Row, State, TrackLoudness};

pub const DEFAULT_CONCURRENCY: usize = 8;
pub const MAX_CONCURRENCY: usize = 32;
pub const DEFAULT_DELETE_BRAKE: f64 = 0.10;
pub const DEFAULT_MIN_FREE_BYTES: u64 = 5_000_000_000;
pub const DEFAULT_DIR_NAME: &str = "sonus-renditions";
pub const ALLOW_DELETIONS_CMD: &str = "renditions-allow-deletions";
pub const RETRY_FAILED_CMD: &str = "renditions-retry-failed";

/// One generated playback tier stored in the playback library.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tier {
    Lossless,
    VeryHigh,
    High,
    Normal,
}

impl Tier {
    pub const ALL: [Tier; 4] = [Tier::Lossless, Tier::VeryHigh, Tier::High, Tier::Normal];
    pub const LOSSY_SOURCE: [Tier; 2] = [Tier::High, Tier::Normal];

    pub fn as_str(self) -> &'static str {
        match self {
            Tier::Lossless => "lossless",
            Tier::VeryHigh => "veryHigh",
            Tier::High => "high",
            Tier::Normal => "normal",
        }
    }

    pub fn parse(text: &str) -> Option<Tier> {
        match text {
            "lossless" => Some(Tier::Lossless),
            "veryHigh" => Some(Tier::VeryHigh),
            "high" => Some(Tier::High),
            "normal" => Some(Tier::Normal),
            _ => None,
        }
    }

    pub fn format(self) -> &'static str {
        match self {
            Tier::Lossless => "flac",
            Tier::VeryHigh | Tier::High | Tier::Normal => "opus",
        }
    }

    /// HTTP `Content-Type` served for this tier (`audio/ogg` for Opus so browsers and ExoPlayer accept it).
    pub fn content_type(self) -> &'static str {
        match self {
            Tier::Lossless => "audio/flac",
            Tier::VeryHigh | Tier::High | Tier::Normal => "audio/ogg",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Tier::Lossless => "flac",
            Tier::VeryHigh | Tier::High | Tier::Normal => "ogg",
        }
    }

    /// Nominal target bit rate in kbps for Opus tiers (`None` for lossless FLAC).
    pub fn target_bitrate_kbps(self) -> Option<u32> {
        match self {
            Tier::Lossless => None,
            Tier::VeryHigh => Some(256),
            Tier::High => Some(160),
            Tier::Normal => Some(96),
        }
    }
}

/// What a client may ask for via `stream?sonusQuality=...`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Tier(Tier),
    Original,
}

impl Quality {
    pub fn parse(text: &str) -> Option<Quality> {
        if text == "original" {
            return Some(Quality::Original);
        }
        Tier::parse(text).map(Quality::Tier)
    }
}

/// Extracts a non-empty `"codec"` string from Navidrome's `probe_data` JSON column, if present.
pub fn probe_codec(probe_data: &str) -> Option<String> {
    let trimmed = probe_data.trim();
    if trimmed.is_empty() {
        return None;
    }
    let json: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let codec = json.as_object()?.get("codec")?.as_str()?.trim();
    (!codec.is_empty()).then(|| codec.to_string())
}

/// Classifies an explicit codec string as lossless (`Some(true)`), lossy (`Some(false)`), or unknown (`None`).
fn classify_codec(codec: &str) -> Option<bool> {
    let c = codec.trim().to_ascii_lowercase();
    if c.is_empty() {
        return None;
    }
    if matches!(c.as_str(), "flac" | "pcm" | "alac" | "ape" | "wv" | "wavpack" | "tta" | "tak" | "shn" | "dsd" | "wmalossless" | "wma9lossless")
        || c.starts_with("pcm_")
        || c.starts_with("dsd_")
    {
        return Some(true);
    }
    if matches!(
        c.as_str(),
        "aac" | "mp3" | "mp2" | "mp1" | "opus" | "vorbis" | "wma" | "wmav1" | "wmav2" | "wmapro" | "wma9pro" | "mpc" | "mpc7" | "mpc8" | "ac3" | "eac3" | "dts"
    ) || c.starts_with("aac_")
        || c.starts_with("mp3")
        || c.starts_with("wmav")
        || c.starts_with("wma")
        || c.starts_with("mpc")
    {
        return Some(false);
    }
    None
}

/// Whether a source song is lossless (FLAC, WAV, AIFF, APE, WavPack, TTA, TAK, Shorten, ALAC, DSD, WMA Lossless).
/// Known lossy codecs (e.g. AAC in `.m4a`, where Navidrome may still report `bit_depth = 16`) are always lossy.
/// For legacy Navidrome rows where `codec` is empty on `.m4a`/`.mp4`, inspects `probe_data` JSON `"codec"` first and
/// falls back to `bit_rate >= 400` kbps to distinguish ALAC from AAC.
pub fn is_lossless_song(suffix: &str, codec: &str, _bit_depth: Option<i64>, bit_rate: i64, probe_data: &str) -> bool {
    if let Some(lossless) = classify_codec(codec) {
        return lossless;
    }
    if let Some(probed) = probe_codec(probe_data) {
        if let Some(lossless) = classify_codec(&probed) {
            return lossless;
        }
    }
    let s = suffix.trim().to_ascii_lowercase();
    if matches!(s.as_str(), "m4a" | "mp4" | "m4b" | "m4p" | "m4r") {
        return bit_rate >= 400;
    }
    matches!(s.as_str(), "flac" | "wav" | "aif" | "aiff" | "aifc" | "ape" | "wv" | "wvp" | "tta" | "tak" | "shn" | "dsf" | "dff")
}

/// Convenience wrapper for callers without `bit_rate` / `probe_data`.
pub fn is_lossless_source(suffix: &str, codec: &str, bit_depth: Option<i64>) -> bool {
    is_lossless_song(suffix, codec, bit_depth, 0, "")
}

/// Lossy formats that modern Sonus clients (Windows native core, ExoPlayer, browsers) cannot decode directly.
pub fn is_unplayable_lossy_source(suffix: &str, codec: &str) -> bool {
    let s = suffix.trim().to_ascii_lowercase();
    let c = codec.trim().to_ascii_lowercase();
    if matches!(c.as_str(), "wmalossless" | "wma9lossless") {
        return false;
    }
    matches!(s.as_str(), "wma" | "mpc" | "mpp" | "asf")
        || matches!(c.as_str(), "wma" | "wmav1" | "wmav2" | "wmapro" | "wma9pro" | "mpc" | "mpc7" | "mpc8")
        || c.starts_with("wmav")
        || c.starts_with("mpc")
}

/// Lossless formats that clients cannot decode directly without a rendition or transcoding.
pub fn is_unplayable_lossless_source(suffix: &str, codec: &str) -> bool {
    let s = suffix.trim().to_ascii_lowercase();
    let c = codec.trim().to_ascii_lowercase();
    matches!(s.as_str(), "dsf" | "dff" | "ape" | "wv" | "wvp" | "tta" | "tak" | "shn")
        || matches!(c.as_str(), "dsd" | "ape" | "wv" | "wavpack" | "tta" | "tak" | "shn" | "wmalossless" | "wma9lossless")
        || c.starts_with("dsd_")
}

/// Whether a source song is DSD (DSF / DFF), which requires 88.2 kHz / 24-bit FIR filtering before FLAC encoding.
pub fn is_dsd_source(suffix: &str, codec: &str) -> bool {
    let c = codec.trim().to_ascii_lowercase();
    c == "dsd" || c.starts_with("dsd_") || matches!(suffix.trim().to_ascii_lowercase().as_str(), "dsf" | "dff")
}

/// Which tiers the server generates for a song (`docs/streaming-renditions.md`, section 4).
pub fn tiers_for_source(lossless: bool) -> &'static [Tier] {
    if lossless { &Tier::ALL } else { &Tier::LOSSY_SOURCE }
}

/// Whether this platform's default filesystem compares filenames case-insensitively (Windows NTFS, macOS APFS).
pub const FS_CASE_INSENSITIVE: bool = cfg!(any(windows, target_os = "macos"));

/// Safe relative shard + filename for a rendition: `(<first 2 chars of song_id>, "<song_id>_<version>_<tier>.<ext>")`.
/// Contains no song title or original library path; rejects unexpected characters in `song_id` or `version`.
pub fn rendition_rel_parts(song_id: &str, version: &str, tier: Tier) -> Option<(String, String)> {
    if song_id.is_empty()
        || !song_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        || version.is_empty()
        || !version.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let shard: String = song_id.chars().take(2).collect();
    let file = format!("{song_id}_{version}_{}.{}", tier.as_str(), tier.extension());
    Some((shard, file))
}

/// Safe rendition path under `root`: `<root>/<first 2 chars of song_id>/<song_id>_<version>_<tier>.<ext>`.
/// Contains no song title or original library path; rejects unexpected characters in `song_id` or `version`.
pub fn rendition_path(root: &Path, song_id: &str, version: &str, tier: Tier) -> Option<PathBuf> {
    let (shard, file) = rendition_rel_parts(song_id, version, tier)?;
    Some(root.join(shard).join(file))
}

/// Strictly parses a rendition filename `<song_id>_<16 lower hex>_<tier>.<ext>` inside its expected shard directory.
/// Rejects foreign filenames, wrong extensions, non-16-hex versions, and mismatched shards.
pub fn parse_rendition_filename(shard: &str, file: &str, case_insensitive: bool) -> Option<(String, String, Tier)> {
    let (stem, ext) = file.split_once('.')?;
    if ext.contains('.') {
        return None;
    }
    let (before_tier, tier_str) = stem.rsplit_once('_')?;
    let tier = Tier::parse(tier_str)?;
    if ext != tier.extension() {
        return None;
    }
    let (song_id, version) = before_tier.rsplit_once('_')?;
    if song_id.is_empty()
        || !song_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        || version.len() != 16
        || !version.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let expected_shard: String = song_id.chars().take(2).collect();
    let shard_matches = if case_insensitive { shard.eq_ignore_ascii_case(&expected_shard) } else { shard == expected_shard };
    if !shard_matches {
        return None;
    }
    Some((song_id.to_string(), version.to_string(), tier))
}

/// Whether `file` inside `shard` matches one of this worker's temporary `.part` / `.raw.part` filenames.
pub fn is_rendition_part_filename(shard: &str, file: &str, case_insensitive: bool) -> bool {
    let Some(without_part) = file.strip_suffix(".raw.part").or_else(|| file.strip_suffix(".part")) else {
        return false;
    };
    let Some((base, nonce)) = without_part.rsplit_once('.') else {
        return false;
    };
    if nonce.len() != 16 || !nonce.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return false;
    }
    parse_rendition_filename(shard, base, case_insensitive).is_some()
}

/// Normalized `<shard>/<file>` comparison key honoring filesystem case rules.
pub fn orphan_norm_key(shard: &str, file: &str, case_insensitive: bool) -> String {
    if case_insensitive { format!("{}/{}", shard.to_ascii_lowercase(), file.to_ascii_lowercase()) } else { format!("{shard}/{file}") }
}

/// Settings read from `SONUS_RENDITIONS_*` environment variables.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Where rendition files live (`SONUS_RENDITIONS_DIR`); none: `<DataFolder>/sonus-renditions`.
    pub dir: Option<PathBuf>,
    /// Maximum concurrent background ffmpeg jobs (`SONUS_RENDITIONS_CONCURRENCY`, default 8, 1..=32).
    pub concurrency: usize,
    /// Optional time window in server local time (`SONUS_RENDITIONS_HOURS`, default `all`).
    pub hours: Option<Hours>,
    /// Share of library songs gone at once that holds deletions (`SONUS_RENDITIONS_DELETE_BRAKE`, default `10%`).
    pub delete_brake: Option<f64>,
    /// Minimum free bytes required on the renditions volume to keep generating (`SONUS_RENDITIONS_MIN_FREE`, default `5GB`; `0`/`off` disables).
    pub min_free_bytes: u64,
}

impl Settings {
    /// Reads `SONUS_RENDITIONS_*`. Returns `Ok(None)` when disabled (the default).
    pub fn from_env(var: &dyn Fn(&str) -> Option<String>) -> Result<Option<Settings>, String> {
        let get = |name: &str| var(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let enabled = match get("SONUS_RENDITIONS_ENABLED") {
            None => false,
            Some(text) => parse_bool(&text).ok_or_else(|| format!("SONUS_RENDITIONS_ENABLED={text} is not true or false"))?,
        };
        if !enabled {
            return Ok(None);
        }
        let dir = get("SONUS_RENDITIONS_DIR").map(PathBuf::from);
        let concurrency = match get("SONUS_RENDITIONS_CONCURRENCY") {
            Some(text) => {
                let n: usize = text
                    .parse()
                    .ok()
                    .filter(|&n| (1..=MAX_CONCURRENCY).contains(&n))
                    .ok_or_else(|| format!("SONUS_RENDITIONS_CONCURRENCY={text} must be an integer between 1 and {MAX_CONCURRENCY}"))?;
                n
            }
            None => DEFAULT_CONCURRENCY,
        };
        let hours = match get("SONUS_RENDITIONS_HOURS") {
            Some(text) => Hours::parse(&text).map_err(|e| format!("SONUS_RENDITIONS_HOURS: {e}"))?,
            None => None,
        };
        let delete_brake = match get("SONUS_RENDITIONS_DELETE_BRAKE") {
            Some(text) => parse_share(&text).ok_or_else(|| format!("SONUS_RENDITIONS_DELETE_BRAKE={text} is not a share like 10%, or off"))?,
            None => Some(DEFAULT_DELETE_BRAKE),
        };
        let min_free_bytes = match get("SONUS_RENDITIONS_MIN_FREE") {
            Some(text) if text.eq_ignore_ascii_case("off") => 0,
            Some(text) => {
                crate::library::transcoder::parse_bytes(&text).ok_or_else(|| format!("SONUS_RENDITIONS_MIN_FREE={text} is not a size like 5GB, or off"))?
            }
            None => DEFAULT_MIN_FREE_BYTES,
        };
        Ok(Some(Settings { dir, concurrency, hours, delete_brake, min_free_bytes }))
    }
}

/// The folder rendition files live in by these settings, whether the playback library is on or not (files made while it
/// was on stay there).
pub fn folder(var: &dyn Fn(&str) -> Option<String>, data_folder: &Path) -> PathBuf {
    match var("SONUS_RENDITIONS_DIR").map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => data_folder.join(DEFAULT_DIR_NAME),
    }
}

fn parse_bool(text: &str) -> Option<bool> {
    match text.to_ascii_lowercase().as_str() {
        "1" | "t" | "true" | "yes" | "on" => Some(true),
        "0" | "f" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn parse_share(text: &str) -> Option<Option<f64>> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("off") {
        return Some(None);
    }
    let share = match text.strip_suffix('%') {
        Some(percent) => percent.trim().parse::<f64>().ok()? / 100.0,
        None => text.parse::<f64>().ok()?,
    };
    if !(0.0..=1.0).contains(&share) || share.is_nan() {
        return None;
    }
    Some((share > 0.0).then_some(share))
}

#[derive(Default)]
struct PriorityState {
    songs: VecDeque<String>,
    last_notify: Option<std::time::Instant>,
}

/// Shared priority queue of recently requested song IDs whose renditions are not ready yet.
#[derive(Default)]
pub struct PriorityQueue {
    state: Mutex<PriorityState>,
    generation: std::sync::atomic::AtomicU64,
    notify: tokio::sync::Notify,
}

impl PriorityQueue {
    const MAX_ENTRIES: usize = 64;
    const MIN_WAKEUP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

    pub fn push(&self, song_id: &str) {
        self.push_with_wakeup_interval(song_id, Self::MIN_WAKEUP_INTERVAL);
    }

    pub(crate) fn push_with_wakeup_interval(&self, song_id: &str, min_wakeup: std::time::Duration) -> bool {
        if song_id.is_empty() {
            return false;
        }
        let mut state = self.state.lock().expect("priority queue lock");
        let already_front = state.songs.front().map(String::as_str) == Some(song_id);
        if !already_front {
            if let Some(pos) = state.songs.iter().position(|id| id == song_id) {
                state.songs.remove(pos);
            }
            state.songs.push_front(song_id.to_string());
            while state.songs.len() > Self::MAX_ENTRIES {
                state.songs.pop_back();
            }
            self.generation.fetch_add(1, std::sync::atomic::Ordering::Release);
        }
        let should_notify = state.last_notify.is_none_or(|t| t.elapsed() >= min_wakeup);
        if should_notify {
            state.last_notify = Some(std::time::Instant::now());
        }
        drop(state);
        if should_notify {
            self.notify.notify_one();
        }
        should_notify
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn snapshot(&self) -> Vec<String> {
        self.state.lock().expect("priority queue lock").songs.iter().cloned().collect()
    }

    pub fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.notify.notified()
    }
}

/// Live handle held by `Library` when the playback library is enabled.
pub struct Renditions {
    pub ledger: Arc<Ledger>,
    pub dir: PathBuf,
    pub priority: Arc<PriorityQueue>,
}

impl Renditions {
    pub fn new(ledger: Arc<Ledger>, dir: PathBuf) -> Renditions {
        Renditions { ledger, dir, priority: Arc::new(PriorityQueue::default()) }
    }

    pub fn with_priority(ledger: Arc<Ledger>, dir: PathBuf, priority: Arc<PriorityQueue>) -> Renditions {
        Renditions { ledger, dir, priority }
    }

    /// Moves `song_id` to the front of the background worker's queue so a currently played pending song is generated first.
    pub fn prioritize(&self, song_id: &str) {
        self.priority.push(song_id);
    }

    /// Looks up a ready rendition for `(song_id, version, tier)` and verifies the file exists on disk with its
    /// recorded non-zero byte length (guarding against truncated files after power loss).
    pub fn ready_file(&self, song_id: &str, version: &str, tier: Tier) -> Option<(Row, PathBuf)> {
        let row = self.ledger.get(song_id, version, tier).ok()??;
        if row.state != State::Ready || row.file_size == 0 {
            return None;
        }
        let path = rendition_path(&self.dir, song_id, version, tier)?;
        let meta = std::fs::metadata(&path).ok()?;
        if !meta.is_file() || meta.len() != row.file_size {
            return None;
        }
        Some((row, path))
    }

    /// Ready renditions and EBU R128 track/album loudness for one song at its current on-disk `version`.
    pub fn song_info(&self, song_id: &str, version: &str, album_id: &str) -> (Vec<Row>, Option<TrackLoudness>, Option<AlbumLoudness>) {
        let mut rows = self.ledger.ready_for_song(song_id, version).unwrap_or_default();
        rows.retain(|r| {
            r.file_size > 0
                && rendition_path(&self.dir, &r.song_id, &r.version, r.tier)
                    .and_then(|p| std::fs::metadata(p).ok())
                    .is_some_and(|m| m.is_file() && m.len() == r.file_size)
        });
        rows.sort_by_key(|r| match r.tier {
            Tier::Lossless => 0,
            Tier::VeryHigh => 1,
            Tier::High => 2,
            Tier::Normal => 3,
        });
        let track = self.ledger.get_track_loudness(song_id, version).ok().flatten();
        let album = self.ledger.get_album_loudness(album_id).ok().flatten();
        (rows, track, album)
    }

    pub fn health_report(&self, limit: usize, offset: usize) -> Result<HealthReport, String> {
        self.ledger.health_report(limit, offset)
    }
}

/// Starts the playback library's background worker on Navidrome's database.
///
/// Refused when a scan would walk the folder (`ignore_dot_folders`: the scanner's setting): whichever scanner runs, it
/// would take the files for new songs, and copies of those would be made in turn.
pub fn start(settings: Settings, db: Arc<Db>, data_folder: PathBuf, transcoder: Arc<Transcoder>, ignore_dot_folders: bool) -> Result<Arc<Renditions>, String> {
    let dir = settings.dir.unwrap_or_else(|| data_folder.join(DEFAULT_DIR_NAME));
    outside_the_libraries(&db, &dir, ignore_dot_folders)?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create renditions folder {}: {e}", dir.display()))?;
    let ledger = Arc::new(Ledger::open(&data_folder)?);
    let Some(ffmpeg) = transcoder.ffmpeg_path() else {
        return Err("no ffmpeg found: playback library requires ffmpeg".into());
    };
    let clock: Arc<dyn Fn() -> chrono::DateTime<chrono::FixedOffset> + Send + Sync> = Arc::new(|| chrono::Local::now().fixed_offset());
    let priority = Arc::new(PriorityQueue::default());
    let worker = Arc::new(worker::Worker {
        ledger: ledger.clone(),
        db,
        dir: dir.clone(),
        ffmpeg,
        concurrency: settings.concurrency,
        hours: settings.hours,
        delete_brake: settings.delete_brake,
        min_free_bytes: settings.min_free_bytes,
        live_transcodes: transcoder,
        priority: priority.clone(),
        clock,
        known: Default::default(),
        said: Default::default(),
    });
    info!(
        dir = %dir.display(),
        concurrency = settings.concurrency,
        hours = %settings.hours.map(|h| format!("{}-{}", h.start.format("%H:%M"), h.end.format("%H:%M"))).unwrap_or_else(|| "all".into()),
        delete_brake = %settings.delete_brake.map(|s| format!("{}%", s * 100.0)).unwrap_or_else(|| "off".into()),
        min_free_bytes = settings.min_free_bytes,
        "playback library on: background generation and sonusQuality streaming active"
    );
    tokio::spawn(worker.run());
    Ok(Arc::new(Renditions::with_priority(ledger, dir, priority)))
}

/// Refuses a folder inside a library's that a scan would walk; nothing is made there.
fn outside_the_libraries(db: &Db, dir: &Path, ignore_dot_folders: bool) -> Result<(), String> {
    let libraries: Vec<String> = db
        .read_blocking(|conn| conn.prepare("SELECT path FROM library ORDER BY id")?.query_map([], |r| r.get(0))?.collect())
        .map_err(|e| format!("read the libraries' folders: {e}"))?;
    match libraries.iter().find(|music| crate::scanner::walk::walks_into(Path::new(music), dir, ignore_dot_folders)) {
        Some(music) => Err(format!(
            "its folder {} is inside the library's folder {music}, where a scan would take its files for songs; set SONUS_RENDITIONS_DIR to a folder outside the music",
            dir.display()
        )),
        None => Ok(()),
    }
}

/// CLI commands for the playback library (`renditions-allow-deletions`, `renditions-retry-failed`).
pub fn is_cli_command(first: &OsString) -> bool {
    first == ALLOW_DELETIONS_CMD || first == RETRY_FAILED_CMD
}

pub fn run_cli(command: &OsString, args: Vec<OsString>, var: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    if command == RETRY_FAILED_CMD {
        const USAGE: &str = "usage: sonus-server renditions-retry-failed\n\
            \x20 Requeues all failed playback library renditions and loudness measurements so the worker retries them.";
        if args.iter().any(|a| a == "--help" || a == "-h") {
            return Ok(USAGE.into());
        }
        let config = Config::load(Sources { var, args, files: &RealFiles })?;
        let folder = PathBuf::from(&config.shared.data_folder);
        if !folder.join(ledger::FILE_NAME).is_file() {
            return Err(format!("no renditions ledger in {}: the playback library has not run here", folder.display()));
        }
        let ledger = Ledger::open(&folder)?;
        let (renditions, loudness) = ledger.reset_failed()?;
        return Ok(format!("{renditions} failed renditions and {loudness} failed loudness measurements queued for retry."));
    }

    const USAGE: &str = "usage: sonus-server renditions-allow-deletions\n\
        \x20 The playback library holds deletions when much of the library disappears at once (SONUS_RENDITIONS_DELETE_BRAKE).\n\
        \x20 When the songs are gone for good, this lets their renditions be deleted after their 7-day grace time.";
    if args.iter().any(|a| a == "--help" || a == "-h") {
        return Ok(USAGE.into());
    }
    let config = Config::load(Sources { var, args, files: &RealFiles })?;
    let folder = PathBuf::from(&config.shared.data_folder);
    if !folder.join(ledger::FILE_NAME).is_file() {
        return Err(format!("no renditions ledger in {}: the playback library has not run here", folder.display()));
    }
    let ledger = Ledger::open(&folder)?;
    let now = chrono::Utc::now().timestamp();
    ledger.set_note(worker::RELEASED_NOTE, &now.to_string())?;
    let gone_renditions = ledger.all_renditions()?.into_iter().filter(|r| r.state == State::Deleting).count();
    let gone_orphans = ledger.all_orphans()?.len();
    let days = worker::GRACE / 86400;
    if gone_orphans > 0 {
        Ok(format!(
            "{gone_renditions} renditions and {gone_orphans} orphan files for songs gone from the library may now be deleted, \
             each {days} days after they were marked gone. Songs that return before then are kept."
        ))
    } else {
        Ok(format!(
            "{gone_renditions} renditions for songs gone from the library may now be deleted, each {days} days after the song went. \
             Songs that return before then are kept."
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn load(vars: &[(&str, &str)]) -> Result<Option<Settings>, String> {
        let map: HashMap<String, String> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Settings::from_env(&|name| map.get(name).cloned())
    }

    #[test]
    fn the_folder_is_never_one_a_scan_walks() {
        let dir = std::env::temp_dir().join(format!("sonus-renditions-folder-{}", crate::id::random_hex(6).unwrap()));
        let (music, data) = (dir.join("music"), dir.join("data"));
        std::fs::create_dir_all(&music).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let file = data.join("navidrome.db");
        let conn = rusqlite::Connection::open(&file).unwrap();
        conn.execute_batch("CREATE TABLE library (id INTEGER PRIMARY KEY, path TEXT NOT NULL)").unwrap();
        for path in [dir.join("other"), music.clone()] {
            conn.execute("INSERT INTO library (path) VALUES (?1)", [path.to_string_lossy()]).unwrap();
        }
        drop(conn);
        let db = Db::open(&file).unwrap();
        assert_eq!(outside_the_libraries(&db, &data.join(DEFAULT_DIR_NAME), true), Ok(()));
        assert_eq!(outside_the_libraries(&db, &music.join(".sonus"), true), Ok(()), "a hidden folder is not scanned");
        let inside = music.join("copies");
        let err = outside_the_libraries(&db, &inside, true).unwrap_err();
        assert!(err.contains("SONUS_RENDITIONS_DIR"), "{err}");
        assert!(!inside.exists(), "nothing is made in the music");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_folder_is_the_one_set_or_the_default() {
        let data = Path::new("data");
        assert_eq!(folder(&|_| None, data), data.join(DEFAULT_DIR_NAME));
        assert_eq!(folder(&|_| Some("  ".into()), data), data.join(DEFAULT_DIR_NAME));
        assert_eq!(folder(&|name| (name == "SONUS_RENDITIONS_DIR").then(|| " /lib ".into()), data), PathBuf::from("/lib"));
    }

    #[test]
    fn settings_are_off_by_default_and_validate_bounds() {
        assert_eq!(load(&[]).unwrap(), None);
        assert_eq!(load(&[("SONUS_RENDITIONS_ENABLED", "false")]).unwrap(), None);
        let on = load(&[("SONUS_RENDITIONS_ENABLED", "true")]).unwrap().unwrap();
        assert_eq!((on.concurrency, on.hours, on.delete_brake, on.min_free_bytes), (8, None, Some(0.10), DEFAULT_MIN_FREE_BYTES));
        let custom = load(&[
            ("SONUS_RENDITIONS_ENABLED", "1"),
            ("SONUS_RENDITIONS_DIR", "/data/lib"),
            ("SONUS_RENDITIONS_CONCURRENCY", "4"),
            ("SONUS_RENDITIONS_HOURS", "01:00-06:00"),
            ("SONUS_RENDITIONS_DELETE_BRAKE", "off"),
            ("SONUS_RENDITIONS_MIN_FREE", "2GB"),
        ])
        .unwrap()
        .unwrap();
        assert_eq!(custom.dir, Some(PathBuf::from("/data/lib")));
        assert_eq!(custom.concurrency, 4);
        assert!(custom.hours.is_some());
        assert_eq!(custom.delete_brake, None);
        assert_eq!(custom.min_free_bytes, 2_000_000_000);
        assert_eq!(load(&[("SONUS_RENDITIONS_ENABLED", "1"), ("SONUS_RENDITIONS_MIN_FREE", "off")]).unwrap().unwrap().min_free_bytes, 0);
        assert!(load(&[("SONUS_RENDITIONS_ENABLED", "1"), ("SONUS_RENDITIONS_MIN_FREE", "huge")]).is_err());
        assert!(load(&[("SONUS_RENDITIONS_ENABLED", "1"), ("SONUS_RENDITIONS_CONCURRENCY", "0")]).is_err());
        assert!(load(&[("SONUS_RENDITIONS_ENABLED", "1"), ("SONUS_RENDITIONS_CONCURRENCY", "99")]).is_err());
        assert!(load(&[("SONUS_RENDITIONS_ENABLED", "1"), ("SONUS_RENDITIONS_HOURS", "night")]).is_err());
    }

    #[test]
    fn source_classification_and_tier_selection() {
        assert!(is_lossless_source("flac", "flac", Some(24)));
        assert!(is_lossless_source("wav", "pcm_s24le", Some(24)));
        assert!(is_lossless_source("ape", "", None));
        assert!(is_lossless_source("dsf", "dsd_lsbf_planar", None));
        // the frozen Go writes no codec for DSF or DFF: the suffix decides
        assert!(is_lossless_source("dsf", "", None));
        assert!(is_lossless_source("dff", "", None));
        assert!(is_lossless_source("DFF", "", Some(1)));
        assert!(is_lossless_source("m4a", "alac", Some(16)));
        assert!(!is_lossless_source("mp3", "mp3", None));
        assert!(!is_lossless_source("m4a", "aac", None));
        assert!(!is_lossless_source("m4a", "aac", Some(16)), "AAC m4a reporting bit_depth=16 is still lossy");
        assert!(!is_lossless_source("m4a", "", Some(16)), "m4a without codec/probe/high-bitrate is not assumed lossless");
        assert!(is_lossless_song("m4a", "", Some(16), 300, r#"{"codec":"alac"}"#), "probe_data alac classifies empty-codec m4a as lossless");
        assert!(!is_lossless_song("m4a", "", Some(16), 500, r#"{"codec":"aac"}"#), "probe_data aac keeps m4a lossy");
        assert!(is_lossless_song("m4a", "", Some(16), 850, ""), "empty-codec m4a with >=400 kbps classifies as ALAC lossless");
        assert!(!is_lossless_song("m4a", "", Some(16), 256, ""), "empty-codec m4a at 256 kbps classifies as AAC lossy");
        assert!(!is_lossless_source("wma", "wmav2", Some(16)));
        assert!(is_lossless_source("wma", "wmalossless", Some(16)));
        assert!(is_unplayable_lossy_source("wma", "wmav2"));
        assert!(is_unplayable_lossy_source("mpc", "mpc8"));
        assert!(!is_unplayable_lossy_source("mp3", "mp3"));
        assert!(!is_unplayable_lossy_source("wma", "wmalossless"));
        assert!(is_unplayable_lossless_source("ape", ""));
        assert!(is_unplayable_lossless_source("dsf", "dsd_lsbf_planar"));
        assert!(is_unplayable_lossless_source("dff", ""));
        assert!(is_unplayable_lossless_source("", "dsd_msbf"), "ffmpeg's codec for DSDIFF");
        assert!(is_unplayable_lossless_source("wv", "wavpack"));
        assert!(!is_unplayable_lossless_source("flac", "flac"));
        assert!(is_dsd_source("dsf", ""));
        assert!(is_dsd_source("dff", ""));
        assert!(is_dsd_source("", "dsd_msbf"));
        assert!(!is_dsd_source("flac", "flac"));
        assert_eq!(tiers_for_source(true), &Tier::ALL);
        assert_eq!(tiers_for_source(false), &Tier::LOSSY_SOURCE);
    }

    #[test]
    fn rendition_paths_contain_no_titles_and_reject_traversal() {
        let root = Path::new("/renditions");
        let p = rendition_path(root, "abc123", "0123456789abcdef", Tier::Lossless).unwrap();
        assert_eq!(p, root.join("ab").join("abc123_0123456789abcdef_lossless.flac"));
        let opus = rendition_path(root, "abc123", "0123456789abcdef", Tier::High).unwrap();
        assert_eq!(opus, root.join("ab").join("abc123_0123456789abcdef_high.ogg"));
        assert_eq!(Tier::High.content_type(), "audio/ogg");
        assert_eq!(Tier::Lossless.content_type(), "audio/flac");
        for bad_id in ["", "../etc", "a/b", "a\\b", "song name"] {
            assert!(rendition_path(root, bad_id, "0123456789abcdef", Tier::High).is_none(), "{bad_id}");
        }
        for bad_ver in ["", "not-hex!", "../abc"] {
            assert!(rendition_path(root, "abc123", bad_ver, Tier::High).is_none(), "{bad_ver}");
        }
    }

    #[test]
    fn cli_commands_retry_failed_and_report_orphans_separately() {
        let dir = std::env::temp_dir().join(format!("sonus-renditions-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ledger = Ledger::open(&dir).unwrap();
        ledger
            .apply(&[
                ledger::Change::Add { song_id: "s1".into(), version: "0123456789abcdef".into(), tier: Tier::High, album_id: "a1".into() },
                ledger::Change::Add { song_id: "s2".into(), version: "0123456789abcdef".into(), tier: Tier::Normal, album_id: "a1".into() },
            ])
            .unwrap();
        ledger.mark_attempt_failed("s1", "0123456789abcdef", Tier::High, 3, 999, true, "broken").unwrap();
        ledger.apply(&[ledger::Change::Gone { song_id: "s2".into(), version: "0123456789abcdef".into(), tier: Tier::Normal, since: 100 }]).unwrap();
        ledger.sync_orphans(&[("zz/zz1_0123456789abcdef_high.ogg".into(), "zz/zz1_0123456789abcdef_high.ogg".into(), "zz1".into())], 100).unwrap();
        ledger
            .apply_loudness(&[ledger::LoudnessChange::Add { song_id: "s1".into(), version: "0123456789abcdef".into(), album_id: "a1".into(), duration: 10.0 }])
            .unwrap();
        ledger.mark_loudness_failed("s1", "0123456789abcdef", 3, 999, true, "broken").unwrap();
        drop(ledger);

        let dir_str = dir.to_string_lossy().into_owned();
        let env = |k: &str| (k == "ND_DATAFOLDER").then(|| dir_str.clone());

        assert!(is_cli_command(&OsString::from(ALLOW_DELETIONS_CMD)));
        assert!(is_cli_command(&OsString::from(RETRY_FAILED_CMD)));

        let allow_msg = run_cli(&OsString::from(ALLOW_DELETIONS_CMD), vec![], &env).unwrap();
        assert!(allow_msg.contains("1 renditions and 1 orphan files"), "expected separate orphan count, got: {allow_msg}");

        let retry_msg = run_cli(&OsString::from(RETRY_FAILED_CMD), vec![], &env).unwrap();
        assert!(retry_msg.contains("1 failed renditions and 1 failed loudness"), "got: {retry_msg}");

        let ledger = Ledger::open(&dir).unwrap();
        assert_eq!(ledger.get("s1", "0123456789abcdef", Tier::High).unwrap().unwrap().state, State::Pending);
        assert_eq!(ledger.all_loudness().unwrap()[0].state, State::Pending);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn priority_queue_bumps_generation_on_new_front_and_rate_limits_wakeups() {
        let q = PriorityQueue::default();
        assert_eq!(q.generation(), 0);
        // First push bumps generation and wakes the worker
        assert!(q.push_with_wakeup_interval("song-a", std::time::Duration::from_secs(60)));
        assert_eq!(q.generation(), 1);
        assert_eq!(q.snapshot(), vec!["song-a"]);
        // Repeated push of the same front song does not bump generation and is rate-limited
        assert!(!q.push_with_wakeup_interval("song-a", std::time::Duration::from_secs(60)));
        assert_eq!(q.generation(), 1);
        // Pushing a different song immediately bumps generation (so an active batch preempts) while still rate-limiting idle wakeups
        assert!(!q.push_with_wakeup_interval("song-b", std::time::Duration::from_secs(60)));
        assert_eq!(q.generation(), 2);
        assert_eq!(q.snapshot(), vec!["song-b", "song-a"]);
        // Once the wakeup interval elapses, notify fires again
        assert!(q.push_with_wakeup_interval("song-c", std::time::Duration::ZERO));
        assert_eq!(q.generation(), 3);
        assert_eq!(q.snapshot(), vec!["song-c", "song-b", "song-a"]);
    }
}
