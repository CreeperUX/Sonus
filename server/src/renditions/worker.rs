//! Background worker for the playback library (`docs/streaming-renditions.md`, sections 4 & 7):
//! - reconciles Navidrome's `media_file` rows against `sonus-renditions.db` at startup and every 15 minutes;
//! - generates missing renditions concurrently (default 8 workers, low OS priority, yielding to live on-demand
//!   transcodes, honoring `SONUS_RENDITIONS_HOURS`);
//! - injects a 1-second `SEEKTABLE` into every generated FLAC;
//! - decodes every generated rendition end-to-end and checks duration tolerance (`<= 0.1 s`, `<= 1 s` for lossy sources);
//! - measures EBU R128 loudness & true peak per song and aggregates album loudness;
//! - deletes renditions for removed songs after a 7-day grace period, protected by the deletion brake.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use chrono::{DateTime, FixedOffset};
use tokio::io::AsyncReadExt;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tracing::{debug, info, warn};

use super::audio_meta::{self, FlacMeta, Loudness, OpusMeta};
use super::ledger::{Change, Ledger, LoudnessChange, Row, State, TrackLoudness};
use super::{
    FS_CASE_INSENSITIVE, PriorityQueue, Tier, is_dsd_source, is_lossless_song, is_rendition_part_filename, orphan_norm_key, parse_rendition_filename,
    rendition_path, rendition_rel_parts, tiers_for_source,
};
use crate::db::Db;
use crate::library::stream::inside_library;
use crate::library::transcoder::{Transcoder, ffmpeg_input};
use crate::mirror::s3::Stamp;
use crate::mirror::throttle::Hours;

pub const RECONCILE_EVERY: Duration = Duration::from_secs(15 * 60);
/// Poll interval while the library is still empty (waiting for Navidrome's initial scan to populate `media_file`).
pub const EMPTY_LIBRARY_POLL: Duration = Duration::from_secs(5);
/// Poll interval while idle to detect newly scanned songs promptly instead of waiting the full 15-minute cycle.
pub const IDLE_SLEEP: Duration = Duration::from_secs(15);
/// How long a changed library fingerprint must stay stable before triggering a mid-cycle reconcile on a populated library.
pub const RECONCILE_DEBOUNCE: Duration = Duration::from_secs(30);
/// Shorter stability window when transitioning from an empty library so initial scans begin generating promptly.
pub const EMPTY_LIBRARY_DEBOUNCE: Duration = Duration::from_secs(5);
/// Minimum interval between fingerprint-triggered reconciles on a populated library.
pub const MIN_RECONCILE_INTERVAL: Duration = Duration::from_secs(30);
/// How long renditions for a deleted song stay on disk before removal.
pub const GRACE: i64 = 7 * 24 * 3600;
/// Consecutive attempts before marking a rendition/loudness item permanently `failed` (visible in health report).
pub const MAX_FAILURES: u32 = 3;
/// Maximum allowed duration difference between source song and generated rendition (seconds).
pub const MAX_DURATION_DIFF_SECS: f64 = 0.1;
/// The same for a lossy source (MP3, AAC, ...): its duration in the library is the tag reader's estimate, which for a
/// constant bit rate MP3 without a Xing/Info header comes from the file size, and decoding can run a few hundred ms past
/// it. On the owner's library 12 such MP3s (LAME 3.93, 192/320 kbps) decoded 0.13–0.31 s longer than their estimate.
pub const MAX_LOSSY_DURATION_DIFF_SECS: f64 = 1.0;
/// Ledger note naming the recipe (how renditions are made and checked) the ledger's renditions were made and judged
/// by; none means 1.
pub const RECIPE_NOTE: &str = "recipe";
/// Bump when the way renditions are made or checked changes: on the first reconcile under a newer recipe, what failed
/// for good gets one more try, and ready renditions the change touches are made again (`remade_for_recipe`).
/// - 2: Opus tiers of a source with more than two channels are a stereo downmix (`opus_channel_args`), and lossy
///   sources get `MAX_LOSSY_DURATION_DIFF_SECS`.
/// - 3: a source with more than two channels is downmixed through `SURROUND_DOWNMIX`, limiter included.
pub const RECIPE: u32 = 3;
/// The Opus downmix of a source with more than two channels (renditions and live `sonusQuality` transcodes alike):
/// ffmpeg's ITU matrix at unity gain in float, the same as `-ac 2 -sample_fmt flt` and as the clients' own downmix of
/// the lossless tier, then a limiter for the moments it would go over. On the NAS trial the live 5.1 album's unity
/// downmix peaked at +1.0 / +1.4 dBTP; the owner chose a limiter over turning whole songs down, which left songs of
/// one live album at different levels (2026-11-30).
/// - `aresample=48000` before the limiter: libopus takes 48 kHz, and a resample after the limiter (from 44.1/96 kHz,
///   or a DSD decoder's 352.8 kHz in a live transcode) could push peaks back over it. A no-op at 48 kHz, after the
///   DSD filter included (a 48 kHz source's Opus came out the same bytes with and without it).
/// - `limit=0.8414`: -1.5 dBFS sample peak. On a test signal passing 0 dBFS all the time, the true peak after Opus
///   came out at -1.4 / -1.2 dBTP (256 / 96 kbps).
/// - `level=false`: no make-up gain.
/// - `latency=true`: the lookahead is compensated, so the length and timing stay the source's.
/// - A downmix that never reaches the limit comes out sample for sample as it was (checked with ffmpeg 7.1).
pub const SURROUND_DOWNMIX: &str =
    "aformat=sample_fmts=flt:channel_layouts=stereo,aresample=48000,alimiter=limit=0.8414:attack=5:release=50:level=false:latency=true";
/// The DSD Opus tiers' resampling filter when they are made from the DSD file itself (Step 0 §12.2).
const DSD_OPUS_FILTER: &str = "aresample=48000:filter_size=128:cutoff=0.85";
/// Maximum size of one generated rendition file (4 GiB, matching `transcoder.rs`).
pub const MAX_OUTPUT_BYTES: u64 = 4 << 30;
/// Kill a background ffmpeg process if it makes no progress for this long.
pub const STALL_TIMEOUT: Duration = Duration::from_secs(120);
/// Ledger note recording when `sonus-server renditions-allow-deletions` released held deletions.
pub const RELEASED_NOTE: &str = "deletions_released_at";
/// Deletion brake triggers only when more than this many songs disappear at once.
pub const BRAKE_MIN_SONGS: usize = 20;

/// One song currently present in Navidrome's library.
#[derive(Clone, Debug)]
pub struct WantedSong {
    pub song_id: String,
    pub version: String,
    pub album_id: String,
    pub path: PathBuf,
    pub suffix: String,
    pub codec: String,
    pub bit_depth: Option<i64>,
    /// Navidrome's channel count (`0` when the tag reader did not say).
    pub channels: i64,
    pub duration: f64,
    pub lossless: bool,
    pub dsd: bool,
    pub stamp: Stamp,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub added: usize,
    pub kept: usize,
    pub gone: usize,
}

#[derive(Default)]
pub struct Said {
    braked_day: Option<String>,
    low_disk_day: Option<String>,
    disk_check_warn_day: Option<String>,
    reconcile_needed: bool,
}

/// Debounces mid-cycle library fingerprint changes so ongoing scans do not interrupt generation on every poll,
/// while recording the fingerprint BEFORE reconcile so songs imported mid-reconcile are never missed.
#[derive(Debug, Default)]
struct ReconcileDebounce {
    reconciled_fp: Option<(i64, String)>,
    last_reconcile_at: Option<tokio::time::Instant>,
    pending_fp: Option<((i64, String), tokio::time::Instant)>,
}

impl ReconcileDebounce {
    fn record_reconciled(&mut self, fp_before: Option<(i64, String)>, now: tokio::time::Instant) {
        self.reconciled_fp = fp_before;
        self.last_reconcile_at = Some(now);
        self.pending_fp = None;
    }

    fn observe(&mut self, fp: (i64, String), now: tokio::time::Instant) -> bool {
        if self.reconciled_fp.as_ref() == Some(&fp) {
            self.pending_fp = None;
            return false;
        }
        let from_empty = self.reconciled_fp.as_ref().is_none_or(|(count, _)| *count == 0);
        let debounce = if from_empty { EMPTY_LIBRARY_DEBOUNCE } else { RECONCILE_DEBOUNCE };
        let min_interval = if from_empty { EMPTY_LIBRARY_DEBOUNCE } else { MIN_RECONCILE_INTERVAL };
        match &self.pending_fp {
            Some((seen, since)) if *seen == fp => {
                let stable = now.saturating_duration_since(*since) >= debounce;
                let cooled = self.last_reconcile_at.is_none_or(|t| now.saturating_duration_since(t) >= min_interval);
                stable && cooled
            }
            _ => {
                self.pending_fp = Some((fp, now));
                false
            }
        }
    }

    fn is_library_empty(&self) -> bool {
        self.reconciled_fp.as_ref().is_none_or(|(count, _)| *count == 0)
    }

    fn has_pending_change(&self) -> bool {
        self.pending_fp.is_some()
    }
}

pub struct Worker {
    pub ledger: Arc<Ledger>,
    pub db: Arc<Db>,
    pub dir: PathBuf,
    pub ffmpeg: PathBuf,
    pub concurrency: usize,
    pub hours: Option<Hours>,
    pub delete_brake: Option<f64>,
    pub min_free_bytes: u64,
    pub live_transcodes: Arc<Transcoder>,
    pub priority: Arc<PriorityQueue>,
    pub clock: Arc<dyn Fn() -> DateTime<FixedOffset> + Send + Sync>,
    pub known: Mutex<HashMap<(String, String), WantedSong>>,
    pub said: Mutex<Said>,
}

impl Worker {
    pub async fn run(self: Arc<Self>) {
        // Probe low-priority wrappers (ionice -t / ionice / nice) once at startup so BusyBox or restricted containers
        // fall back cleanly before any rendition job runs.
        // (it runs the wrappers and waits for them: off the async threads)
        let _ = tokio::task::spawn_blocking(|| {
            let _ = low_priority_config();
        })
        .await;
        let dir = self.dir.clone();
        let _ = tokio::task::spawn_blocking(move || cleanup_part_files(&dir)).await;
        let mut debounce = ReconcileDebounce::default();
        loop {
            self.said.lock().expect("said lock").reconcile_needed = false;
            let next = tokio::time::Instant::now() + RECONCILE_EVERY;
            // Capture library fingerprint BEFORE reconcile so songs added while reconcile is running still differ on
            // the next poll and are never missed until the 15-minute timer.
            let db = self.db.clone();
            let fp_before = tokio::task::spawn_blocking(move || library_fingerprint(&db)).await.ok().and_then(Result::ok);
            match self.reconcile().await {
                Ok(counts) if counts != Counts::default() => {
                    info!(added = counts.added, back = counts.kept, gone = counts.gone, "playback library: reconciled with library");
                }
                Ok(_) => {}
                Err(e) => warn!("playback library: cannot reconcile: {e}"),
            }
            debounce.record_reconciled(fp_before, tokio::time::Instant::now());
            let mut last_fp_check = tokio::time::Instant::now();
            self.delete_due().await;
            while tokio::time::Instant::now() < next {
                let gen_before = self.priority.generation();
                let worked = self.process_round(next).await;
                if self.said.lock().expect("said lock").reconcile_needed || tokio::time::Instant::now() >= next {
                    break;
                }
                if worked && self.priority.generation() != gen_before {
                    // A newly requested pending song preempted the batch: start the next round immediately.
                    continue;
                }
                // Check if Navidrome finished scanning initial/new songs; rate-limit fingerprint queries to at most
                // once per EMPTY_LIBRARY_POLL so priority wakeups outside hours or on failed songs cannot amplify DB scans.
                let now_inst = tokio::time::Instant::now();
                if now_inst.saturating_duration_since(last_fp_check) >= EMPTY_LIBRARY_POLL {
                    last_fp_check = now_inst;
                    let db = self.db.clone();
                    if let Ok(Ok(fp)) = tokio::task::spawn_blocking(move || library_fingerprint(&db)).await {
                        if debounce.observe(fp, tokio::time::Instant::now()) {
                            break;
                        }
                    }
                }
                let pause = if worked {
                    Duration::from_secs(2)
                } else if debounce.is_library_empty() || debounce.has_pending_change() {
                    EMPTY_LIBRARY_POLL
                } else {
                    IDLE_SLEEP
                };
                let wait = next.saturating_duration_since(tokio::time::Instant::now()).min(pause);
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = self.priority.notified() => {}
                }
            }
        }
    }

    /// Compares Navidrome's current songs with `sonus-renditions.db` and records additions, returns, and removals.
    pub async fn reconcile(&self) -> Result<Counts, String> {
        let db = self.db.clone();
        let wanted_list = tokio::task::spawn_blocking(move || scan_library(&db)).await.map_err(|_| "library scan did not finish".to_string())??;
        let now = (self.clock)().timestamp();

        // Reconcile ledger and clean up untracked orphan files on a blocking thread so tokio workers stay responsive.
        type WantedSongs = HashMap<(String, String), WantedSong>;
        let ledger = self.ledger.clone();
        let dir = self.dir.clone();
        let (counts, wanted_songs) = tokio::task::spawn_blocking(move || -> Result<(Counts, WantedSongs), String> {
            let mut wanted_songs: WantedSongs = HashMap::with_capacity(wanted_list.len());
            let mut wanted_renditions: HashMap<(String, String, Tier), &WantedSong> = HashMap::new();
            for song in wanted_list {
                wanted_songs.insert((song.song_id.clone(), song.version.clone()), song);
            }
            for song in wanted_songs.values() {
                for &tier in tiers_for_source(song.lossless) {
                    wanted_renditions.insert((song.song_id.clone(), song.version.clone(), tier), song);
                }
            }

            // A ledger made under an older recipe: what failed for good gets one more try (before the rows are read, so
            // those are pending below), and ready renditions the change touches are made again (`remade_for_recipe`).
            let recipe_from = ledger_recipe(&ledger)?;
            let (retried, retried_loudness) = if recipe_from < RECIPE { ledger.reset_failed()? } else { (0, 0) };
            let mut remade = 0usize;

            let existing = ledger.all_renditions()?;
            let existing_map: HashMap<(String, String, Tier), Row> =
                existing.into_iter().map(|r| ((r.song_id.clone(), r.version.clone(), r.tier), r)).collect();

            let mut changes = Vec::new();
            let mut counts = Counts::default();
            for ((song_id, version, tier), song) in &wanted_renditions {
                let file_meta = rendition_path(&dir, song_id, version, *tier).and_then(|p| std::fs::metadata(p).ok());
                let file_ok = |expected_size: u64| expected_size > 0 && file_meta.as_ref().is_some_and(|m| m.is_file() && m.len() == expected_size);
                match existing_map.get(&(song_id.clone(), version.clone(), *tier)) {
                    None => {
                        changes.push(Change::Add { song_id: song_id.clone(), version: version.clone(), tier: *tier, album_id: song.album_id.clone() });
                        counts.added += 1;
                    }
                    Some(row) if row.state == State::Deleting => {
                        if file_ok(row.file_size) && row.generated_at.is_some() && !remade_for_recipe(recipe_from, song, *tier) {
                            changes.push(Change::KeepReady { song_id: song_id.clone(), version: version.clone(), tier: *tier });
                        } else {
                            changes.push(Change::KeepPending { song_id: song_id.clone(), version: version.clone(), tier: *tier });
                        }
                        counts.kept += 1;
                    }
                    Some(row) if row.state == State::Ready && !file_ok(row.file_size) => {
                        // Self-heal if rendition file was deleted or truncated
                        changes.push(Change::KeepPending { song_id: song_id.clone(), version: version.clone(), tier: *tier });
                        counts.added += 1;
                    }
                    Some(row) if row.state == State::Ready && remade_for_recipe(recipe_from, song, *tier) => {
                        // made again in place: the ready file is served no more, and replaced when the new one is
                        // ready (removed instead if making it fails)
                        changes.push(Change::KeepPending { song_id: song_id.clone(), version: version.clone(), tier: *tier });
                        remade += 1;
                    }
                    Some(_) => {}
                }
            }
            for ((song_id, version, tier), row) in &existing_map {
                if wanted_renditions.contains_key(&(song_id.clone(), version.clone(), *tier)) {
                    continue;
                }
                match row.state {
                    State::Pending | State::Failed if row.generated_at.is_none() => {
                        if let Some(p) = rendition_path(&dir, song_id, version, *tier) {
                            let _ = std::fs::remove_file(p);
                        }
                        changes.push(Change::Forget { song_id: song_id.clone(), version: version.clone(), tier: *tier });
                    }
                    State::Pending | State::Ready | State::Failed => {
                        changes.push(Change::Gone { song_id: song_id.clone(), version: version.clone(), tier: *tier, since: now });
                        counts.gone += 1;
                    }
                    State::Deleting => {}
                }
            }
            ledger.apply(&changes)?;
            // The note only once the library is there: a first reconcile that runs before Navidrome's scan would
            // otherwise take it without remaking anything.
            // Not taken (a locked ledger, say): the next reconcile does it again, which only remakes the same rows.
            if recipe_from < RECIPE && !wanted_songs.is_empty() {
                match ledger.set_note(RECIPE_NOTE, &RECIPE.to_string()) {
                    Ok(()) => info!(
                        retried,
                        retried_loudness,
                        remade,
                        recipe_from,
                        recipe = RECIPE,
                        "playback library: renditions are made differently now; failed ones get another try and the touched ones are made again"
                    ),
                    Err(e) => warn!("playback library: cannot note the recipe, the next reconcile checks again: {e}"),
                }
            }

            // Record untracked rendition-shaped files at exact depth 2 in the orphan ledger so they wait out the
            // 7-day grace window and respect the deletion brake instead of being removed immediately.
            let tracked_keys: HashSet<String> = ledger
                .all_renditions()?
                .into_iter()
                .filter_map(|r| rendition_rel_parts(&r.song_id, &r.version, r.tier))
                .map(|(shard, file)| orphan_norm_key(&shard, &file, FS_CASE_INSENSITIVE))
                .collect();
            let found_orphans = find_orphan_renditions(&dir, &tracked_keys, FS_CASE_INSENSITIVE);
            let newly_recorded = ledger.sync_orphans(&found_orphans, now)?;
            if newly_recorded > 0 {
                info!(orphans = newly_recorded, "playback library: recorded untracked orphan rendition files for grace-period cleanup");
            }

            // Reconcile track loudness rows (one per song + version). An album's loudness is that of the tracks it has now:
            // it is worked out again when a song joins or leaves it, is gone or is back.
            let existing_loudness: HashMap<(String, String), TrackLoudness> =
                ledger.all_loudness()?.into_iter().map(|r| ((r.song_id.clone(), r.version.clone()), r)).collect();
            let mut l_changes = Vec::new();
            let mut albums: BTreeSet<String> = BTreeSet::new();
            let album_now: HashMap<&str, &str> = wanted_songs.values().map(|s| (s.song_id.as_str(), s.album_id.as_str())).collect();
            for ((song_id, version), song) in &wanted_songs {
                let row = existing_loudness.get(&(song_id.clone(), version.clone()));
                if let Some(row) = row.filter(|row| row.album_id != song.album_id) {
                    // the file is the same, so it is not measured again: without this it would count for its old album
                    l_changes.push(LoudnessChange::Album { song_id: song_id.clone(), version: version.clone(), album_id: song.album_id.clone() });
                    albums.extend([row.album_id.clone(), song.album_id.clone()]);
                }
                match row {
                    None => l_changes.push(LoudnessChange::Add {
                        song_id: song_id.clone(),
                        version: version.clone(),
                        album_id: song.album_id.clone(),
                        duration: song.duration,
                    }),
                    Some(row) if row.state == State::Deleting => {
                        let restore = if row.lufs.is_some() { State::Ready } else { State::Pending };
                        l_changes.push(LoudnessChange::Keep { song_id: song_id.clone(), version: version.clone(), state: restore });
                        albums.insert(song.album_id.clone());
                    }
                    Some(_) => {}
                }
            }
            for ((song_id, version), row) in &existing_loudness {
                if wanted_songs.contains_key(&(song_id.clone(), version.clone())) {
                    continue;
                }
                match row.state {
                    State::Pending | State::Failed if row.measured_at.is_none() => {
                        l_changes.push(LoudnessChange::Forget { song_id: song_id.clone(), version: version.clone() });
                    }
                    State::Pending | State::Ready | State::Failed => {
                        l_changes.push(LoudnessChange::Gone { song_id: song_id.clone(), version: version.clone(), since: now });
                        // (a file replaced in its album counts until its new version is measured, which does this too)
                        if album_now.get(song_id.as_str()) != Some(&row.album_id.as_str()) {
                            albums.insert(row.album_id.clone());
                        }
                    }
                    State::Deleting => {}
                }
            }
            ledger.apply_loudness_with_albums(&l_changes, &albums, now)?;

            Ok((counts, wanted_songs))
        })
        .await
        .map_err(|_| "reconcile task did not finish".to_string())??;

        *self.known.lock().expect("known songs lock") = wanted_songs;
        Ok(counts)
    }

    /// Checks whether too many distinct songs disappeared at once; returns the timestamp released by the owner when
    /// held, or `None` when deletions may proceed freely.
    fn brake(&self) -> Result<Option<i64>, String> {
        let Some(share) = self.delete_brake else { return Ok(None) };
        let rows = self.ledger.all_renditions()?;
        let orphans = self.ledger.all_orphans()?;
        let live_songs: HashSet<&str> = rows.iter().filter(|r| r.state != State::Deleting).map(|r| r.song_id.as_str()).collect();
        let mut gone_songs: HashSet<&str> =
            rows.iter().filter(|r| r.state == State::Deleting && !live_songs.contains(r.song_id.as_str())).map(|r| r.song_id.as_str()).collect();
        for orphan in &orphans {
            if !live_songs.contains(orphan.song_id.as_str()) {
                gone_songs.insert(orphan.song_id.as_str());
            }
        }
        let all = live_songs.len() + gone_songs.len();
        let gone = gone_songs.len();
        let held = gone > BRAKE_MIN_SONGS && gone as f64 > share * all as f64;
        let mut said = self.said.lock().expect("said lock");
        if !held {
            said.braked_day = None;
            return Ok(None);
        }
        let released = self.ledger.note(RELEASED_NOTE)?.and_then(|at| at.parse::<i64>().ok()).unwrap_or(i64::MIN);
        let today = (self.clock)().date_naive().to_string();
        if said.braked_day.as_deref() != Some(today.as_str()) {
            warn!(
                gone,
                of = all,
                "playback library: {gone} of {all} songs disappeared at once, above SONUS_RENDITIONS_DELETE_BRAKE: \
                 renditions are kept. Disk unmounted? Run `sonus-server renditions-allow-deletions` when intentional"
            );
            said.braked_day = Some(today);
        }
        Ok(Some(released))
    }

    /// Deletes rendition files and ledger rows past the 7-day grace window, respecting the brake and never removing
    /// an old version while a song's replacement version is still pending.
    pub async fn delete_due(&self) {
        let now = (self.clock)().timestamp();
        let released = match self.brake() {
            Ok(r) => r,
            Err(e) => {
                warn!("playback library: brake check failed: {e}");
                return;
            }
        };
        let Ok(rows) = self.ledger.all_renditions() else { return };
        let pending_songs: HashSet<&str> = rows.iter().filter(|r| r.state == State::Pending).map(|r| r.song_id.as_str()).collect();
        let live_songs: HashSet<&str> = rows.iter().filter(|r| r.state != State::Deleting).map(|r| r.song_id.as_str()).collect();

        let mut forget = Vec::new();
        for row in rows.iter().filter(|r| r.state == State::Deleting) {
            if row.gone_since.is_none_or(|since| now - since < GRACE) || pending_songs.contains(row.song_id.as_str()) {
                continue;
            }
            if let Some(released) = released {
                let replaced = live_songs.contains(row.song_id.as_str());
                if !replaced && row.gone_since.is_none_or(|since| since > released) {
                    continue;
                }
            }
            if let Some(path) = rendition_path(&self.dir, &row.song_id, &row.version, row.tier) {
                let _ = tokio::fs::remove_file(&path).await;
            }
            forget.push(Change::Forget { song_id: row.song_id.clone(), version: row.version.clone(), tier: row.tier });
        }
        if !forget.is_empty() {
            let count = forget.len();
            if let Err(e) = self.ledger.apply(&forget) {
                warn!("playback library: could not forget deleted renditions: {e}");
            } else {
                info!(deleted = count, "playback library: removed expired renditions");
            }
        }

        // Also expire untracked orphan rendition files past grace, honoring the deletion brake and re-verifying safety.
        if let Ok(orphans) = self.ledger.all_orphans() {
            let tracked_keys: HashSet<String> = rows
                .iter()
                .filter_map(|r| rendition_rel_parts(&r.song_id, &r.version, r.tier))
                .map(|(shard, file)| orphan_norm_key(&shard, &file, FS_CASE_INSENSITIVE))
                .collect();
            let mut forget_keys = Vec::new();
            let mut removed = 0usize;
            for orphan in orphans {
                if tracked_keys.contains(&orphan.norm_key) {
                    forget_keys.push(orphan.norm_key);
                    continue;
                }
                if now - orphan.first_seen_at < GRACE || pending_songs.contains(orphan.song_id.as_str()) {
                    continue;
                }
                if let Some(released) = released {
                    let replaced = live_songs.contains(orphan.song_id.as_str());
                    if !replaced && orphan.first_seen_at > released {
                        continue;
                    }
                }
                if remove_safe_orphan(&self.dir, &orphan.rel_path, FS_CASE_INSENSITIVE) {
                    removed += 1;
                }
                forget_keys.push(orphan.norm_key);
            }
            if !forget_keys.is_empty() {
                let _ = self.ledger.forget_orphans(&forget_keys);
            }
            if removed > 0 {
                info!(deleted = removed, "playback library: removed expired orphan rendition files");
            }
        }

        // Also expire old loudness rows past grace
        if let Ok(l_rows) = self.ledger.all_loudness() {
            let mut l_forget = Vec::new();
            for row in l_rows.iter().filter(|r| r.state == State::Deleting) {
                if row.gone_since.is_none_or(|since| now - since < GRACE) || pending_songs.contains(row.song_id.as_str()) {
                    continue;
                }
                if let Some(released) = released {
                    let replaced = live_songs.contains(row.song_id.as_str());
                    if !replaced && row.gone_since.is_none_or(|since| since > released) {
                        continue;
                    }
                }
                l_forget.push(LoudnessChange::Forget { song_id: row.song_id.clone(), version: row.version.clone() });
            }
            let _ = self.ledger.apply_loudness(&l_forget);
        }
    }

    /// Checks available free disk space on `self.dir`; logs a warning once per day when space is below
    /// `self.min_free_bytes` (returning `false` to pause) or when disk space cannot be queried.
    async fn has_enough_disk_space(&self, now: DateTime<FixedOffset>) -> bool {
        if self.min_free_bytes == 0 {
            return true;
        }
        let dir = self.dir.clone();
        let avail = tokio::task::spawn_blocking(move || available_disk_bytes(&dir)).await.ok().flatten();
        match avail {
            Some(avail) if avail < self.min_free_bytes => {
                let today = now.date_naive().to_string();
                let mut said = self.said.lock().expect("said lock");
                if said.low_disk_day.as_deref() != Some(today.as_str()) {
                    warn!(
                        free_bytes = avail,
                        min_free_bytes = self.min_free_bytes,
                        dir = %self.dir.display(),
                        "playback library: low free disk space, pausing generation until space is freed (SONUS_RENDITIONS_MIN_FREE)"
                    );
                    said.low_disk_day = Some(today);
                }
                false
            }
            Some(_) => {
                let mut said = self.said.lock().expect("said lock");
                said.low_disk_day = None;
                said.disk_check_warn_day = None;
                true
            }
            None => {
                let today = now.date_naive().to_string();
                let mut said = self.said.lock().expect("said lock");
                if said.disk_check_warn_day.as_deref() != Some(today.as_str()) {
                    warn!(dir = %self.dir.display(), "playback library: could not determine free disk space for SONUS_RENDITIONS_MIN_FREE");
                    said.disk_check_warn_day = Some(today);
                }
                true
            }
        }
    }

    /// Processes pending renditions and loudness jobs concurrently up to `self.concurrency` until `until`, the
    /// configured hours end, or the queue drains. When live on-demand transcodes are active, throttles background
    /// concurrency to 1 instead of stopping completely so prioritized/requested songs finish quickly without starving
    /// live playback. Returns `true` if any work ran.
    pub async fn process_round(self: &Arc<Self>, until: tokio::time::Instant) -> bool {
        struct ActiveGuard(Arc<AtomicUsize>);
        impl Drop for ActiveGuard {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Relaxed);
            }
        }

        let now = (self.clock)();
        if self.hours.is_some_and(|h| !h.contains(now.time())) {
            return false;
        }
        if tokio::time::Instant::now() >= until {
            return false;
        }
        // Pause generation before filling a volume shared with navidrome.db
        if !self.has_enough_disk_space(now).await {
            return false;
        }

        let batch_size = (self.concurrency * 4).max(8);
        let start_gen = self.priority.generation();
        let priority_ids = self.priority.snapshot();
        let pending_rows = self.ledger.pending_renditions_prioritized(now.timestamp(), batch_size, &priority_ids).unwrap_or_default();
        let pending_loudness = if pending_rows.len() < batch_size {
            self.ledger.pending_loudness(now.timestamp(), batch_size - pending_rows.len()).unwrap_or_default()
        } else {
            Vec::new()
        };

        if pending_rows.is_empty() && pending_loudness.is_empty() {
            return false;
        }

        let sem = Arc::new(Semaphore::new(self.concurrency.max(1)));
        let active_bg = Arc::new(AtomicUsize::new(0));
        let mut set = JoinSet::new();

        for (idx, row) in pending_rows.into_iter().enumerate() {
            if tokio::time::Instant::now() >= until || self.priority.generation() != start_gen {
                break;
            }
            if self.hours.is_some_and(|h| !h.contains((self.clock)().time())) {
                break;
            }
            // Re-check free disk space periodically during large batches so concurrent outputs cannot blow past the guard
            if idx > 0 && idx % 4 == 0 && !self.has_enough_disk_space((self.clock)()).await {
                break;
            }
            // While live on-demand transcodes are running, throttle background generation to concurrency 1 instead
            // of halting completely so the song being played finishes generating promptly.
            while self.live_transcodes.active_count() > 0
                && active_bg.load(Ordering::Relaxed) >= 1
                && tokio::time::Instant::now() < until
                && self.priority.generation() == start_gen
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if tokio::time::Instant::now() >= until || self.priority.generation() != start_gen {
                break;
            }
            let want = { self.known.lock().expect("known songs lock").get(&(row.song_id.clone(), row.version.clone())).cloned() };
            let Some(want) = want else { continue };
            let Ok(permit) = sem.clone().acquire_owned().await else { break };
            if self.priority.generation() != start_gen {
                drop(permit);
                break;
            }
            active_bg.fetch_add(1, Ordering::Relaxed);
            let guard = ActiveGuard(active_bg.clone());
            let worker = self.clone();
            set.spawn(async move {
                let _permit = permit;
                let _guard = guard;
                worker.generate_one(&row, &want).await;
            });
        }

        for item in pending_loudness {
            if tokio::time::Instant::now() >= until || self.priority.generation() != start_gen {
                break;
            }
            if self.hours.is_some_and(|h| !h.contains((self.clock)().time())) {
                break;
            }
            while self.live_transcodes.active_count() > 0
                && active_bg.load(Ordering::Relaxed) >= 1
                && tokio::time::Instant::now() < until
                && self.priority.generation() == start_gen
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if tokio::time::Instant::now() >= until || self.priority.generation() != start_gen {
                break;
            }
            let want = { self.known.lock().expect("known songs lock").get(&(item.song_id.clone(), item.version.clone())).cloned() };
            let Some(want) = want else { continue };
            let Ok(permit) = sem.clone().acquire_owned().await else { break };
            if self.priority.generation() != start_gen {
                drop(permit);
                break;
            }
            active_bg.fetch_add(1, Ordering::Relaxed);
            let guard = ActiveGuard(active_bg.clone());
            let worker = self.clone();
            set.spawn(async move {
                let _permit = permit;
                let _guard = guard;
                worker.measure_loudness_one(&item, &want).await;
            });
        }

        while set.join_next().await.is_some() {}
        true
    }

    async fn generate_one(&self, row: &Row, want: &WantedSong) {
        // Check source stamp BEFORE spawning ffmpeg so modified files never re-encode in a loop.
        if Stamp::of(&want.path).ok().as_ref() != Some(&want.stamp) {
            self.defer_stale_rendition(row);
            return;
        }
        let Some(final_path) = rendition_path(&self.dir, &row.song_id, &row.version, row.tier) else {
            return;
        };
        if let Some(parent) = final_path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                self.record_rendition_error(row, &format!("cannot create folder: {e}"));
                return;
            }
        }

        let mut rand = [0u8; 8];
        let _ = getrandom::fill(&mut rand);
        let nonce = u64::from_le_bytes(rand);
        let raw_part = final_path.with_extension(format!("{}.{nonce:016x}.raw.part", row.tier.extension()));
        let ready_part = final_path.with_extension(format!("{}.{nonce:016x}.part", row.tier.extension()));

        let result = self.build_and_verify(row.tier, want, &raw_part, &ready_part, &final_path).await;
        // Always clean up temp files on exit
        let _ = tokio::fs::remove_file(&raw_part).await;
        let _ = tokio::fs::remove_file(&ready_part).await;

        // Verify source file did not change mid-encode
        if Stamp::of(&want.path).ok().as_ref() != Some(&want.stamp) {
            let _ = tokio::fs::remove_file(&final_path).await;
            self.defer_stale_rendition(row);
            return;
        }

        match result {
            Ok(meta) => {
                let now = (self.clock)().timestamp();
                let health = meta.warning.as_deref().unwrap_or("ok");
                if let Err(e) = self.ledger.mark_ready_with_health(
                    &row.song_id,
                    &row.version,
                    row.tier,
                    meta.sample_rate,
                    meta.bit_depth,
                    meta.channels,
                    meta.total_samples,
                    meta.file_size,
                    health,
                    now,
                ) {
                    warn!(song_id = %row.song_id, tier = row.tier.as_str(), "playback library: {e}");
                } else if let Some(warning) = &meta.warning {
                    warn!(song_id = %row.song_id, tier = row.tier.as_str(), health = %warning, "playback library: generated rendition with source warning");
                } else {
                    debug!(song_id = %row.song_id, tier = row.tier.as_str(), bytes = meta.file_size, "playback library: generated rendition");
                }
            }
            Err(why) => {
                let _ = tokio::fs::remove_file(&final_path).await;
                self.record_rendition_error(row, &why);
            }
        }
    }

    async fn build_and_verify(&self, tier: Tier, want: &WantedSong, raw_part: &Path, ready_part: &Path, final_path: &Path) -> Result<BuiltMeta, String> {
        let (input_path, use_dsd_opus_filter) = if want.dsd && tier != Tier::Lossless {
            // Prefer encoding DSD Opus tiers from the already-filtered lossless FLAC so ultrasonic DSD noise does not
            // bloat Opus bitrates (Step 0 §12.2).
            match rendition_path(&self.dir, &want.song_id, &want.version, Tier::Lossless).filter(|p| p.is_file()) {
                Some(clean_flac) => (clean_flac, false),
                None => (want.path.clone(), true),
            }
        } else {
            (want.path.clone(), false)
        };

        let input = ffmpeg_input(&input_path).ok_or("source path cannot be passed to ffmpeg")?;
        let max_dur = max_job_duration(want.duration);
        let tolerance = duration_tolerance(want.lossless);
        let args = encode_args(tier, &input, want.dsd, use_dsd_opus_filter, want.channels, raw_part)?;
        let encode_stderr = run_ffmpeg(&self.ffmpeg, &args, Some(raw_part), max_dur).await?;
        // Non-fatal source warnings (e.g., MP3 trailing Lyrics3/garbage or single bad frame skipped cleanly) still
        // yield a verified playable rendition, recorded as a `warning:` in the health report instead of failing.
        let warning = (!encode_stderr.trim().is_empty()).then(|| truncate_health(&format!("warning: {}", encode_stderr.trim())));

        match tier {
            Tier::Lossless => {
                let src = raw_part.to_path_buf();
                let dst = ready_part.to_path_buf();
                let flac: FlacMeta = tokio::task::spawn_blocking(move || audio_meta::write_flac_with_seektable(&src, &dst))
                    .await
                    .map_err(|_| "SEEKTABLE task did not finish".to_string())??;
                if flac.file_size == 0 {
                    return Err("FLAC rendition is empty".into());
                }
                verify_duration(flac.duration_secs(), want.duration, tolerance)?;
                health_decode(&self.ffmpeg, ready_part, max_dur).await?;
                let check_path = ready_part.to_path_buf();
                let expected_size = flac.file_size;
                tokio::task::spawn_blocking(move || sync_and_verify_len(&check_path, expected_size))
                    .await
                    .map_err(|_| "sync task did not finish".to_string())??;
                tokio::fs::rename(ready_part, final_path).await.map_err(|e| format!("cannot move rendition into place: {e}"))?;
                Ok(BuiltMeta {
                    sample_rate: flac.sample_rate,
                    bit_depth: flac.bits_per_sample,
                    channels: flac.channels,
                    total_samples: flac.total_samples,
                    file_size: flac.file_size,
                    warning,
                })
            }
            Tier::VeryHigh | Tier::High | Tier::Normal => {
                let src = raw_part.to_path_buf();
                let opus: OpusMeta = tokio::task::spawn_blocking(move || audio_meta::inspect_ogg_opus(&src))
                    .await
                    .map_err(|_| "Opus inspect task did not finish".to_string())??;
                if opus.file_size == 0 {
                    return Err("Opus rendition is empty".into());
                }
                verify_duration(opus.duration_secs(), want.duration, tolerance)?;
                health_decode(&self.ffmpeg, raw_part, max_dur).await?;
                let check_path = raw_part.to_path_buf();
                let expected_size = opus.file_size;
                tokio::task::spawn_blocking(move || sync_and_verify_len(&check_path, expected_size))
                    .await
                    .map_err(|_| "sync task did not finish".to_string())??;
                tokio::fs::rename(raw_part, final_path).await.map_err(|e| format!("cannot move rendition into place: {e}"))?;
                Ok(BuiltMeta {
                    sample_rate: opus.sample_rate,
                    bit_depth: 0,
                    channels: opus.channels,
                    total_samples: opus.total_samples,
                    file_size: opus.file_size,
                    warning,
                })
            }
        }
    }

    async fn measure_loudness_one(&self, item: &TrackLoudness, want: &WantedSong) {
        // Check source stamp BEFORE spawning ffmpeg so modified files never loop until the next reconcile.
        if Stamp::of(&want.path).ok().as_ref() != Some(&want.stamp) {
            self.defer_stale_loudness(item);
            return;
        }
        // Measure loudness from the clean lossless FLAC if DSD and ready, else source file
        let src_path = if want.dsd {
            rendition_path(&self.dir, &want.song_id, &want.version, Tier::Lossless).filter(|p| p.is_file()).unwrap_or_else(|| want.path.clone())
        } else {
            want.path.clone()
        };
        let Some(input) = ffmpeg_input(&src_path) else {
            self.record_loudness_error(item, "source path cannot be passed to ffmpeg");
            return;
        };
        let args = loudness_args(&input);
        match run_ffmpeg(&self.ffmpeg, &args, None, max_job_duration(want.duration)).await {
            Ok(stderr) => {
                if Stamp::of(&want.path).ok().as_ref() != Some(&want.stamp) {
                    self.defer_stale_loudness(item);
                    return;
                }
                match audio_meta::parse_ebur128(&stderr) {
                    Some(Loudness { lufs, peak }) => {
                        let now = (self.clock)().timestamp();
                        if let Err(e) = self.ledger.record_track_loudness(&item.song_id, &item.version, &want.album_id, lufs, peak, now) {
                            warn!(song_id = %item.song_id, "playback library: cannot save loudness: {e}");
                        } else {
                            debug!(song_id = %item.song_id, lufs, peak, "playback library: measured EBU R128 loudness");
                        }
                    }
                    None => self.record_loudness_error(item, "ebur128 produced no loudness summary"),
                }
            }
            Err(why) => {
                if Stamp::of(&want.path).ok().as_ref() != Some(&want.stamp) {
                    self.defer_stale_loudness(item);
                    return;
                }
                self.record_loudness_error(item, &why);
            }
        }
    }

    fn defer_stale_rendition(&self, row: &Row) {
        self.known.lock().expect("known songs lock").remove(&(row.song_id.clone(), row.version.clone()));
        self.said.lock().expect("said lock").reconcile_needed = true;
        let now = (self.clock)().timestamp();
        let defer_until = now + RECONCILE_EVERY.as_secs() as i64;
        let _ = self.ledger.mark_attempt_failed(&row.song_id, &row.version, row.tier, row.failures, defer_until, false, "source changed; awaiting reconcile");
        debug!(song_id = %row.song_id, tier = row.tier.as_str(), "playback library: source changed, deferring rendition until reconcile");
    }

    fn defer_stale_loudness(&self, item: &TrackLoudness) {
        self.known.lock().expect("known songs lock").remove(&(item.song_id.clone(), item.version.clone()));
        self.said.lock().expect("said lock").reconcile_needed = true;
        let now = (self.clock)().timestamp();
        let defer_until = now + RECONCILE_EVERY.as_secs() as i64;
        let _ = self.ledger.mark_loudness_failed(&item.song_id, &item.version, item.failures, defer_until, false, "source changed; awaiting reconcile");
        debug!(song_id = %item.song_id, "playback library: source changed, deferring loudness until reconcile");
    }

    fn record_rendition_error(&self, row: &Row, why: &str) {
        let failures = row.failures + 1;
        let permanent = !is_transient_error(why) || failures >= MAX_FAILURES;
        let now = (self.clock)().timestamp();
        let wait = 60i64 << failures.min(8);
        let msg = truncate_health(why);
        let _ = self.ledger.mark_attempt_failed(&row.song_id, &row.version, row.tier, failures, now + wait, permanent, &msg);
        if permanent {
            warn!(song_id = %row.song_id, tier = row.tier.as_str(), failures, health = %msg, "playback library: rendition health check failed");
        } else {
            debug!(song_id = %row.song_id, tier = row.tier.as_str(), failures, health = %msg, "playback library: rendition attempt failed, retrying later");
        }
    }

    fn record_loudness_error(&self, item: &TrackLoudness, why: &str) {
        let failures = item.failures + 1;
        let permanent = !is_transient_error(why) || failures >= MAX_FAILURES;
        let now = (self.clock)().timestamp();
        let wait = 60i64 << failures.min(8);
        let msg = truncate_health(why);
        let _ = self.ledger.mark_loudness_failed(&item.song_id, &item.version, failures, now + wait, permanent, &msg);
        if permanent {
            warn!(song_id = %item.song_id, failures, health = %msg, "playback library: loudness measurement failed");
        } else {
            debug!(song_id = %item.song_id, failures, health = %msg, "playback library: loudness attempt failed, retrying later");
        }
    }
}

/// Returns `true` only for deterministic source, container, or format errors that would fail identically on every retry.
/// Unknown failures, process/wrapper errors (e.g. BusyBox `ionice` flag rejection, OOM `signal: 9`, Ctrl-C exit 255),
/// and filesystem I/O errors (`ENOSPC`, `EIO`) are treated as transient so they back off and retry up to `MAX_FAILURES`.
fn is_permanent_error(why: &str) -> bool {
    let lower = why.to_ascii_lowercase();
    [
        "duration mismatch:",
        "rendition has zero duration",
        "decode check reported errors:",
        "flac rendition is empty",
        "opus rendition is empty",
        "source path cannot be passed to ffmpeg",
        "rendition path cannot be passed to ffmpeg",
        "rendition output path is not valid utf-8",
        "ffmpeg output exceeded 4 gib limit",
        "ebur128 produced no loudness summary",
        "invalid data found when processing input",
        "moov atom not found",
        "could not find codec parameters",
        "unsupported codec",
        "decoder (codec",
        "error while decoding stream",
        "matches no streams",
        "does not contain any stream",
        "could not open codec",
        "not a flac file",
        "invalid flac streaminfo",
        "flac has no streaminfo block",
        "flac has no audio frames",
        "flac decoded zero samples",
        "flac sample count mismatch",
        "first flac frame header is invalid",
        "final flac frame crc-16 mismatch",
        "not an ogg stream",
        "first ogg packet is not opushead",
        "unsupported opushead version",
        "opushead reports 0 channels",
        "ogg opus contains zero samples",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Distinguishes transient process/wrapper/I/O failures (worth retrying with backoff) from deterministic source/format
/// errors that would fail identically on every retry.
pub fn is_transient_error(why: &str) -> bool {
    !is_permanent_error(why)
}

struct BuiltMeta {
    sample_rate: u32,
    bit_depth: u8,
    channels: u8,
    total_samples: u64,
    file_size: u64,
    warning: Option<String>,
}

/// How far a rendition may run from the library's duration: a lossless source's duration is exact (sample counts in
/// its header), a lossy one's is an estimate (`MAX_LOSSY_DURATION_DIFF_SECS`).
fn duration_tolerance(lossless_source: bool) -> f64 {
    if lossless_source { MAX_DURATION_DIFF_SECS } else { MAX_LOSSY_DURATION_DIFF_SECS }
}

/// What the Opus tiers do with the source's channels (Navidrome's count, `0` when unknown):
/// - mono stays mono;
/// - stereo gets `-ac 2`, a no-op on a stereo file (same bytes out) that also covers one whose tag reader saw two
///   channels where ffmpeg decodes more;
/// - anything else is downmixed to stereo the way the clients downmix the lossless tier themselves
///   (`GaplessAudioPipeline`, Web Audio): ffmpeg's ITU matrix at unity gain, kept at unity by `-sample_fmt flt`. On a
///   16-bit source ffmpeg would otherwise hand libopus s16 and scale the matrix down to rule out clipping, about 8 dB
///   under a 24-bit source's downmix, the stored loudness and the clients' own downmix. A known count above two also
///   gets the limiter (`opus_filters`, `SURROUND_DOWNMIX`); an unknown count does not, as it is most likely stereo.
///
/// Why: ffmpeg reads a six-channel FLAC as 5.1(side), and its libopus wrapper rejects that layout for the default
/// mapping (it takes up to eight channels, in Vorbis order only): 22 such songs failed on the NAS trial. Other
/// layouts used to give multichannel Opus, which the Windows client's own Opus decoder does not take (1–2 channels).
fn opus_channel_args(channels: i64) -> &'static [&'static str] {
    match channels {
        1 => &[],
        2 => &["-ac", "2"],
        _ => &["-ac", "2", "-sample_fmt", "flt"],
    }
}

/// Whether `opus_channel_args` downmixes: more than two channels, or an unknown count.
fn is_downmix(channels: i64) -> bool {
    !(1..=2).contains(&channels)
}

/// The Opus tiers' filter chain, if any: the DSD filter when the tier is made from the DSD file itself, then
/// `SURROUND_DOWNMIX` for a source known to have more than two channels.
fn opus_filters(dsd_opus_filter: bool, channels: i64) -> Option<String> {
    let mut chain = Vec::new();
    if dsd_opus_filter {
        chain.push(DSD_OPUS_FILTER);
    }
    if channels > 2 {
        chain.push(SURROUND_DOWNMIX);
    }
    (!chain.is_empty()).then(|| chain.join(","))
}

/// The recipe a ledger's renditions were made and judged by (`RECIPE_NOTE`; none, or one this server cannot read,
/// is 1).
pub fn ledger_recipe(ledger: &Ledger) -> Result<u32, String> {
    Ok(ledger.note(RECIPE_NOTE)?.and_then(|v| v.trim().parse().ok()).unwrap_or(1))
}

/// Whether a ready rendition made under recipe `from` is made again under this one: recipe 2 changed the Opus tiers
/// of a source with more than two channels or an unknown count (`is_downmix`), recipe 3 those of a known surround
/// source (the limiter).
fn remade_for_recipe(from: u32, song: &WantedSong, tier: Tier) -> bool {
    tier != Tier::Lossless && ((from < 2 && is_downmix(song.channels)) || (from < 3 && song.channels > 2))
}

fn verify_duration(actual: f64, expected: f64, tolerance: f64) -> Result<(), String> {
    if !actual.is_finite() || actual <= 0.0 {
        return Err("rendition has zero duration".into());
    }
    if expected.is_finite() && expected > 0.0 {
        let diff = (actual - expected).abs();
        if diff > tolerance {
            return Err(format!("duration mismatch: actual={actual:.3}s expected={expected:.3}s diff={diff:.3}s"));
        }
    }
    Ok(())
}

fn truncate_health(msg: &str) -> String {
    let clean: String = msg.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let trimmed = clean.trim();
    if trimmed.len() <= 240 { trimmed.to_string() } else { format!("{}…", trimmed.chars().take(240).collect::<String>()) }
}

/// Fixed ffmpeg arguments for encoding one rendition tier (no shell, no client input, `file:` protocol only).
/// `channels` (Navidrome's count, `0` when unknown) shapes the Opus tiers only (`opus_filters`, `opus_channel_args`);
/// the lossless tier always keeps every channel as it is.
pub fn encode_args(tier: Tier, input: &str, is_dsd: bool, dsd_opus_filter: bool, channels: i64, output: &Path) -> Result<Vec<String>, String> {
    let out = output.to_str().ok_or("rendition output path is not valid UTF-8")?.to_string();
    let mut args = vec![
        "-nostdin".into(),
        "-protocol_whitelist".into(),
        "file".into(),
        "-v".into(),
        "error".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-i".into(),
        input.to_string(),
        "-map".into(),
        "0:a:0".into(),
        "-vn".into(),
    ];
    match tier {
        Tier::Lossless => {
            if is_dsd {
                // Step 0 §12.2 verified linear-phase FIR filter: 0.0 dB droop 0–20 kHz, -180 dB above 30 kHz.
                args.extend([
                    "-af".into(),
                    "aresample=88200:filter_size=128:cutoff=0.60".into(),
                    "-sample_fmt".into(),
                    "s32".into(),
                    "-bits_per_raw_sample".into(),
                    "24".into(),
                ]);
            }
            args.extend(["-c:a".into(), "flac".into(), "-compression_level".into(), "5".into(), "-f".into(), "flac".into(), "-y".into(), out]);
        }
        Tier::VeryHigh | Tier::High | Tier::Normal => {
            if let Some(chain) = opus_filters(dsd_opus_filter, channels) {
                args.extend(["-af".into(), chain]);
            }
            args.extend(opus_channel_args(channels).iter().map(|a| a.to_string()));
            let kbps = tier.target_bitrate_kbps().expect("Opus tier bitrate");
            args.extend([
                "-c:a".into(),
                "libopus".into(),
                "-b:a".into(),
                format!("{kbps}k"),
                "-vbr".into(),
                "on".into(),
                "-application".into(),
                "audio".into(),
                "-f".into(),
                "ogg".into(),
                "-y".into(),
                out,
            ]);
        }
    }
    Ok(args)
}

/// Fixed ffmpeg arguments for EBU R128 loudness and true-peak measurement.
pub fn loudness_args(input: &str) -> Vec<String> {
    vec![
        "-nostdin".into(),
        "-protocol_whitelist".into(),
        "file".into(),
        "-nostats".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-i".into(),
        input.to_string(),
        "-map".into(),
        "0:a:0".into(),
        "-vn".into(),
        "-af".into(),
        "ebur128=peak=true".into(),
        "-f".into(),
        "null".into(),
        "-".into(),
    ]
}

/// Decodes a generated rendition end-to-end (`-v error -f null -`) to verify there are no decode errors.
async fn health_decode(ffmpeg: &Path, file: &Path, max_duration: Duration) -> Result<(), String> {
    let input = ffmpeg_input(file).ok_or("rendition path cannot be passed to ffmpeg")?;
    let args = vec![
        "-nostdin".into(),
        "-protocol_whitelist".into(),
        "file".into(),
        "-v".into(),
        "error".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-i".into(),
        input,
        "-map".into(),
        "0:a:0".into(),
        "-f".into(),
        "null".into(),
        "-".into(),
    ];
    let stderr = run_ffmpeg(ffmpeg, &args, None, max_duration).await.map_err(|e| format!("decode check failed: {e}"))?;
    if !stderr.trim().is_empty() {
        return Err(format!("decode check reported errors: {}", truncate_health(&stderr)));
    }
    Ok(())
}

/// Absolute wall-clock ceiling for one background ffmpeg job: `max(3 * duration + 5 min, 10 min)`, or 60 min when
/// the track duration is unknown (e.g. long unscanned DSD tracks).
pub fn max_job_duration(source_duration_secs: f64) -> Duration {
    if source_duration_secs.is_finite() && source_duration_secs > 0.0 {
        Duration::from_secs_f64((source_duration_secs * 3.0 + 300.0).max(600.0))
    } else {
        Duration::from_secs(3600)
    }
}

/// Tracks strictly advancing progress from ffmpeg's `-progress pipe:1` output.
/// Repeated heartbeats with unchanged `out_time_us`/`out_time_ms`/`total_size` (emitted every 0.5 s by ffmpeg 7
/// even when decoding is stuck) do NOT refresh the stall timer.
#[derive(Default)]
struct ProgressTracker {
    max_time_us: i64,
    has_time: bool,
    max_total_size: u64,
}

impl ProgressTracker {
    fn feed_line(&mut self, line: &str) -> bool {
        let Some((key, raw)) = line.trim().split_once('=') else { return false };
        let val = raw.trim();
        match key.trim() {
            "out_time_us" | "out_time_ms" => {
                if let Ok(us) = val.parse::<i64>() {
                    if us > 0 && (!self.has_time || us > self.max_time_us) {
                        self.has_time = true;
                        self.max_time_us = us;
                        return true;
                    }
                }
                false
            }
            "total_size" => {
                if let Ok(bytes) = val.parse::<u64>() {
                    if bytes > self.max_total_size {
                        self.max_total_size = bytes;
                        return true;
                    }
                }
                false
            }
            "progress" => val == "end",
            _ => false,
        }
    }
}

async fn pump_progress<R: tokio::io::AsyncRead + Unpin>(reader: R, progress_ticks: Arc<AtomicU64>) {
    use tokio::io::AsyncBufReadExt;
    let mut lines = tokio::io::BufReader::new(reader).lines();
    let mut tracker = ProgressTracker::default();
    while let Ok(Some(line)) = lines.next_line().await {
        if tracker.feed_line(&line) {
            progress_ticks.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum WatchdogStop {
    Stalled,
    MaxDuration,
    OutputTooLarge,
}

async fn watch_future<F, T>(
    wait_fut: F,
    progress_ticks: &AtomicU64,
    output_file: Option<&Path>,
    stall_timeout: Duration,
    max_duration: Duration,
) -> Result<T, WatchdogStop>
where
    F: std::future::Future<Output = T>,
{
    tokio::pin!(wait_fut);
    let poll_step = stall_timeout.min(max_duration).min(Duration::from_millis(250)).max(Duration::from_millis(20));
    let started = tokio::time::Instant::now();
    let mut last_progress = started;
    let mut last_size = 0u64;
    let mut last_ticks = progress_ticks.load(Ordering::Relaxed);
    loop {
        match tokio::time::timeout(poll_step, &mut wait_fut).await {
            Ok(done) => return Ok(done),
            Err(_) => {
                let cur_ticks = progress_ticks.load(Ordering::Relaxed);
                if cur_ticks != last_ticks {
                    last_ticks = cur_ticks;
                    last_progress = tokio::time::Instant::now();
                }
                if let Some(path) = output_file {
                    if let Ok(meta) = std::fs::metadata(path) {
                        let size = meta.len();
                        if size > MAX_OUTPUT_BYTES {
                            return Err(WatchdogStop::OutputTooLarge);
                        }
                        if size > last_size {
                            last_size = size;
                            last_progress = tokio::time::Instant::now();
                        }
                    }
                }
                if started.elapsed() >= max_duration {
                    return Err(WatchdogStop::MaxDuration);
                }
                if last_progress.elapsed() >= stall_timeout {
                    return Err(WatchdogStop::Stalled);
                }
            }
        }
    }
}

/// Runs `ffmpeg` at low OS priority (no shell), enforcing output size <= 4 GiB, stall timeout on real progress, and
/// absolute wall-clock ceiling. Returns captured stderr (capped at 64 KiB, keeping the tail where `ebur128` prints
/// `Summary:`).
async fn run_ffmpeg(ffmpeg: &Path, args: &[String], output_file: Option<&Path>, max_duration: Duration) -> Result<String, String> {
    run_ffmpeg_with_limits(ffmpeg, args, output_file, STALL_TIMEOUT, max_duration).await
}

/// Runs `ffmpeg` (or any child command) with explicit stall timeout and absolute wall-clock ceiling. Only strictly
/// advancing `-progress pipe:1` metrics (`out_time_us`, `out_time_ms`, `total_size`, or `progress=end`) or on-disk
/// `output_file` growth refresh the stall timer; stderr output and repeated stuck heartbeats do not.
pub async fn run_ffmpeg_with_limits(
    ffmpeg: &Path,
    args: &[String],
    output_file: Option<&Path>,
    stall_timeout: Duration,
    max_duration: Duration,
) -> Result<String, String> {
    let mut command = build_low_priority_command(ffmpeg, args);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = command.spawn().map_err(|e| format!("ffmpeg did not start: {e}"))?;
    let stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let progress_ticks = Arc::new(AtomicU64::new(0));

    let out_ticks = progress_ticks.clone();
    let stdout_task = tokio::spawn(async move {
        if let Some(out) = stdout {
            pump_progress(out, out_ticks).await;
        }
    });

    // Keep the last 64 KiB of stderr so ebur128's final Summary is never truncated on long tracks.
    // Stderr bytes never refresh the stall timer.
    let stderr_task = tokio::spawn(async move {
        const CAP: usize = 64 << 10;
        let mut buf_all = Vec::new();
        if let Some(ref mut err) = stderr {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = err.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                buf_all.extend_from_slice(&chunk[..n]);
                if buf_all.len() > CAP * 2 {
                    let drop_n = buf_all.len() - CAP;
                    buf_all.drain(..drop_n);
                }
            }
        }
        String::from_utf8_lossy(&buf_all).into_owned()
    });

    let status = match watch_future(child.wait(), &progress_ticks, output_file, stall_timeout, max_duration).await {
        Ok(Ok(status)) => status,
        Ok(Err(e)) => {
            let _ = child.kill().await;
            return Err(format!("ffmpeg wait failed: {e}"));
        }
        Err(WatchdogStop::OutputTooLarge) => {
            let _ = child.kill().await;
            return Err("ffmpeg output exceeded 4 GiB limit".into());
        }
        Err(WatchdogStop::MaxDuration) => {
            let _ = child.kill().await;
            return Err("ffmpeg exceeded maximum runtime".into());
        }
        Err(WatchdogStop::Stalled) => {
            let _ = child.kill().await;
            return Err("ffmpeg stalled".into());
        }
    };

    let _ = stdout_task.await;
    let err_text = stderr_task.await.unwrap_or_default();
    if !status.success() {
        let reason = if err_text.trim().is_empty() { format!("ffmpeg exited with {status}") } else { truncate_health(&err_text) };
        return Err(reason);
    }
    if let Some(path) = output_file {
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.len() > MAX_OUTPUT_BYTES {
                return Err("ffmpeg output exceeded 4 GiB limit".into());
            }
        }
    }
    Ok(err_text)
}

/// Probed Unix I/O priority wrapper for background ffmpeg jobs.
/// Alpine / BusyBox `ionice` does not accept util-linux's `-t`, and some containers disallow `ioprio_set` altogether.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IoPriorityMode {
    /// `ionice -t -c 2 -n 7` (util-linux; `-t` ignores EPERM in restricted containers).
    IoniceIgnoreErrors(PathBuf),
    /// `ionice -c 2 -n 7` (BusyBox / Alpine `ionice`, which rejects `-t`).
    IoniceBasic(PathBuf),
    /// No working `ionice`; rely on `nice` alone (if available) or invoke ffmpeg directly.
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LowPriorityConfig {
    pub io: IoPriorityMode,
    pub nice: Option<PathBuf>,
}

/// Probes `ionice -t`, then `ionice` without `-t`, then `nice`, falling back cleanly whenever a wrapper rejects flags
/// or is blocked by container capabilities.
pub fn probe_low_priority_with(ionice: Option<PathBuf>, nice: Option<PathBuf>, mut try_run: impl FnMut(&Path, &[&str]) -> bool) -> LowPriorityConfig {
    let io = match ionice {
        Some(io_path) => {
            if try_run(&io_path, &["-t", "-c", "2", "-n", "7", "true"]) {
                IoPriorityMode::IoniceIgnoreErrors(io_path)
            } else if try_run(&io_path, &["-c", "2", "-n", "7", "true"]) {
                IoPriorityMode::IoniceBasic(io_path)
            } else {
                IoPriorityMode::None
            }
        }
        None => IoPriorityMode::None,
    };
    let nice = nice.filter(|n| try_run(n, &["-n", "10", "true"]));
    LowPriorityConfig { io, nice }
}

/// Resolves the `(program, argv)` invocation for Unix low-priority ffmpeg execution.
pub fn build_unix_wrapper_invocation(cfg: &LowPriorityConfig, ffmpeg: &Path, args: &[String]) -> (PathBuf, Vec<String>) {
    let mut argv = Vec::with_capacity(args.len() + 9);
    let ffmpeg_s = ffmpeg.to_string_lossy().into_owned();
    match (&cfg.io, &cfg.nice) {
        (IoPriorityMode::IoniceIgnoreErrors(io), Some(n)) => {
            argv.extend(["-t", "-c", "2", "-n", "7"].into_iter().map(String::from));
            argv.push(n.to_string_lossy().into_owned());
            argv.extend(["-n", "10"].into_iter().map(String::from));
            argv.push(ffmpeg_s);
            argv.extend(args.iter().cloned());
            (io.clone(), argv)
        }
        (IoPriorityMode::IoniceIgnoreErrors(io), None) => {
            argv.extend(["-t", "-c", "2", "-n", "7"].into_iter().map(String::from));
            argv.push(ffmpeg_s);
            argv.extend(args.iter().cloned());
            (io.clone(), argv)
        }
        (IoPriorityMode::IoniceBasic(io), Some(n)) => {
            argv.extend(["-c", "2", "-n", "7"].into_iter().map(String::from));
            argv.push(n.to_string_lossy().into_owned());
            argv.extend(["-n", "10"].into_iter().map(String::from));
            argv.push(ffmpeg_s);
            argv.extend(args.iter().cloned());
            (io.clone(), argv)
        }
        (IoPriorityMode::IoniceBasic(io), None) => {
            argv.extend(["-c", "2", "-n", "7"].into_iter().map(String::from));
            argv.push(ffmpeg_s);
            argv.extend(args.iter().cloned());
            (io.clone(), argv)
        }
        (IoPriorityMode::None, Some(n)) => {
            argv.extend(["-n", "10"].into_iter().map(String::from));
            argv.push(ffmpeg_s);
            argv.extend(args.iter().cloned());
            (n.clone(), argv)
        }
        (IoPriorityMode::None, None) => {
            argv.extend(args.iter().cloned());
            (ffmpeg.to_path_buf(), argv)
        }
    }
}

static LOW_PRIORITY_CONFIG: OnceLock<LowPriorityConfig> = OnceLock::new();

/// Probes the host's low-priority wrappers once at startup and caches the result.
pub fn low_priority_config() -> &'static LowPriorityConfig {
    LOW_PRIORITY_CONFIG.get_or_init(|| {
        #[cfg(unix)]
        {
            let ionice = crate::library::transcoder::find_program("ionice");
            let nice = crate::library::transcoder::find_program("nice");
            let cfg = probe_low_priority_with(ionice, nice, |prog, test_args| {
                std::process::Command::new(prog)
                    .args(test_args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            });
            info!(
                io_priority = ?cfg.io,
                nice = cfg.nice.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "none".into()),
                "playback library: resolved Unix background process priority"
            );
            cfg
        }
        #[cfg(not(unix))]
        {
            LowPriorityConfig { io: IoPriorityMode::None, nice: None }
        }
    })
}

fn build_low_priority_command(ffmpeg: &Path, args: &[String]) -> tokio::process::Command {
    #[cfg(windows)]
    {
        let mut cmd = tokio::process::Command::new(ffmpeg);
        cmd.args(args);
        // BELOW_NORMAL_PRIORITY_CLASS | CREATE_NO_WINDOW (safe std API, no unsafe)
        cmd.creation_flags(0x0000_4000 | 0x0800_0000);
        cmd
    }
    #[cfg(unix)]
    {
        let (prog, argv) = build_unix_wrapper_invocation(low_priority_config(), ffmpeg, args);
        let mut cmd = tokio::process::Command::new(prog);
        cmd.args(argv);
        cmd
    }
    #[cfg(not(any(windows, unix)))]
    {
        let mut cmd = tokio::process::Command::new(ffmpeg);
        cmd.args(args);
        cmd
    }
}

/// Fast library change fingerprint (`(count, max(updated_at))`) so startup scans and newly added songs trigger an
/// immediate reconcile without waiting for the 15-minute timer.
pub fn library_fingerprint(db: &Db) -> Result<(i64, String), String> {
    db.read_blocking(|conn| {
        conn.query_row("SELECT count(*), coalesce(max(updated_at), '') FROM media_file WHERE missing = 0", [], |r| Ok((r.get(0)?, r.get(1)?)))
    })
    .map_err(|e| format!("cannot read Navidrome's library fingerprint: {e}"))
}

/// Scans Navidrome's `media_file` table for non-missing songs whose paths stay inside their library folder.
pub fn scan_library(db: &Db) -> Result<Vec<WantedSong>, String> {
    type DbRow = (String, String, String, String, Option<i64>, i64, String, f64, String, String, i64);
    let rows: Vec<DbRow> = db
        .read_blocking(|conn| {
            let mut stmt = conn.prepare(
                "SELECT m.id, m.path, coalesce(m.suffix, ''), coalesce(m.codec, ''), m.bit_depth,
                        coalesce(m.bit_rate, 0), coalesce(m.probe_data, ''),
                        coalesce(m.duration, 0), coalesce(m.album_id, ''), l.path, coalesce(m.channels, 0)
                 FROM media_file m
                 JOIN library l ON l.id = m.library_id
                 WHERE m.missing = 0",
            )?;
            let mapped = stmt.query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?))
            })?;
            mapped.collect()
        })
        .map_err(|e| format!("cannot read Navidrome's library: {e}"))?;

    let mut out = Vec::with_capacity(rows.len());
    for (song_id, rel_path, suffix, codec, bit_depth, bit_rate, probe_data, duration, album_id, lib_path, channels) in rows {
        if song_id.is_empty() || !song_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') || !inside_library(&rel_path) {
            continue;
        }
        let path = Path::new(&lib_path).join(&rel_path);
        let Ok(stamp) = Stamp::of(&path) else { continue };
        let version = stamp.version();
        let lossless = is_lossless_song(&suffix, &codec, bit_depth, bit_rate, &probe_data);
        let dsd = is_dsd_source(&suffix, &codec);
        out.push(WantedSong { song_id, version, album_id, path, suffix, codec, bit_depth, channels, duration, lossless, dsd, stamp });
    }
    Ok(out)
}

/// Available free bytes for unprivileged callers on the filesystem holding `path`.
pub fn available_disk_bytes(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: `c_path` is NUL-terminated and `stat` is a valid writable `libc::statvfs`.
        #[allow(unsafe_code)]
        let stat = unsafe {
            let mut stat: libc::statvfs = std::mem::zeroed();
            if libc::statvfs(c_path.as_ptr(), &mut stat) != 0 {
                return None;
            }
            stat
        };
        let block = if stat.f_frsize > 0 { stat.f_frsize as u64 } else { stat.f_bsize as u64 };
        Some((stat.f_bavail as u64).saturating_mul(block))
    }
    #[cfg(windows)]
    {
        use std::iter::once;
        use std::os::windows::ffi::OsStrExt;
        #[allow(unsafe_code)]
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(
                lp_directory_name: *const u16,
                lp_free_bytes_available_to_caller: *mut u64,
                lp_total_number_of_bytes: *mut u64,
                lp_total_number_of_free_bytes: *mut u64,
            ) -> i32;
        }
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(once(0)).collect();
        let mut avail = 0u64;
        let mut total = 0u64;
        let mut free = 0u64;
        // SAFETY: `wide` is NUL-terminated UTF-16 and all three out-pointers reference valid local `u64` variables.
        #[allow(unsafe_code)]
        let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
        (ok != 0).then_some(avail)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

/// Flushes file data to disk and verifies its exact non-zero length before atomically renaming it into place.
fn sync_and_verify_len(path: &Path, expected_len: u64) -> Result<(), String> {
    // Open with write access (without truncating) because Windows FlushFileBuffers requires GENERIC_WRITE.
    let file = std::fs::OpenOptions::new().read(true).write(true).open(path).map_err(|e| format!("cannot open rendition for sync: {e}"))?;
    file.sync_all().map_err(|e| format!("cannot fsync rendition: {e}"))?;
    let actual = file.metadata().map_err(|e| format!("cannot stat rendition: {e}"))?.len();
    if actual == 0 || actual != expected_len {
        return Err(format!("rendition length mismatch before rename: actual={actual} expected={expected_len}"));
    }
    Ok(())
}

/// Scans exact depth-2 `<root>/<shard>/<file>` entries without following symlinks and returns untracked files whose
/// names strictly match `<song_id>_<16 lower hex>_<tier>.<ext>` as `(norm_key, rel_path, song_id)`.
pub fn find_orphan_renditions(root: &Path, tracked_keys: &HashSet<String>, case_insensitive: bool) -> Vec<(String, String, String)> {
    let Ok(shards) = std::fs::read_dir(root) else { return Vec::new() };
    let mut found = Vec::new();
    for shard_entry in shards.flatten() {
        let shard_path = shard_entry.path();
        let Ok(shard_meta) = std::fs::symlink_metadata(&shard_path) else { continue };
        let shard_ft = shard_meta.file_type();
        if shard_ft.is_symlink() || !shard_ft.is_dir() {
            continue;
        }
        let Some(shard_name) = shard_entry.file_name().to_str().map(str::to_string) else { continue };
        let Ok(files) = std::fs::read_dir(&shard_path) else { continue };
        for file_entry in files.flatten() {
            let file_path = file_entry.path();
            let Ok(file_meta) = std::fs::symlink_metadata(&file_path) else { continue };
            let file_ft = file_meta.file_type();
            if file_ft.is_symlink() || !file_ft.is_file() {
                continue;
            }
            let Some(file_name) = file_entry.file_name().to_str().map(str::to_string) else { continue };
            let Some((song_id, _, _)) = parse_rendition_filename(&shard_name, &file_name, case_insensitive) else {
                continue;
            };
            let norm = orphan_norm_key(&shard_name, &file_name, case_insensitive);
            if !tracked_keys.contains(&norm) {
                found.push((norm, format!("{shard_name}/{file_name}"), song_id));
            }
        }
    }
    found
}

/// Unlinks one verified depth-2 orphan rendition file without following symlinks on either the shard or the file.
fn remove_safe_orphan(root: &Path, rel_path: &str, case_insensitive: bool) -> bool {
    let Some((shard, file)) = rel_path.split_once('/') else { return false };
    if file.contains('/') || file.contains('\\') || shard.contains('\\') {
        return false;
    }
    if parse_rendition_filename(shard, file, case_insensitive).is_none() {
        return false;
    }
    let shard_path = root.join(shard);
    let Ok(shard_meta) = std::fs::symlink_metadata(&shard_path) else { return false };
    if shard_meta.file_type().is_symlink() || !shard_meta.file_type().is_dir() {
        return false;
    }
    let file_path = shard_path.join(file);
    let Ok(file_meta) = std::fs::symlink_metadata(&file_path) else { return false };
    if file_meta.file_type().is_symlink() || !file_meta.file_type().is_file() {
        return false;
    }
    std::fs::remove_file(&file_path).is_ok()
}

/// Removes leftover rendition `*.part` files from interrupted runs on startup (exact depth 2, strict filename match,
/// never following symlinks).
pub fn cleanup_part_files(root: &Path) {
    cleanup_part_files_with_case(root, FS_CASE_INSENSITIVE);
}

fn cleanup_part_files_with_case(root: &Path, case_insensitive: bool) {
    let Ok(shards) = std::fs::read_dir(root) else { return };
    for shard_entry in shards.flatten() {
        let shard_path = shard_entry.path();
        let Ok(shard_meta) = std::fs::symlink_metadata(&shard_path) else { continue };
        let shard_ft = shard_meta.file_type();
        if shard_ft.is_symlink() || !shard_ft.is_dir() {
            continue;
        }
        let Some(shard_name) = shard_entry.file_name().to_str().map(str::to_string) else { continue };
        let Ok(files) = std::fs::read_dir(&shard_path) else { continue };
        for file_entry in files.flatten() {
            let file_path = file_entry.path();
            let Ok(file_meta) = std::fs::symlink_metadata(&file_path) else { continue };
            let file_ft = file_meta.file_type();
            if file_ft.is_symlink() || !file_ft.is_file() {
                continue;
            }
            let os_name = file_entry.file_name();
            let Some(file_name) = os_name.to_str() else { continue };
            if is_rendition_part_filename(&shard_name, file_name, case_insensitive) {
                let _ = std::fs::remove_file(&file_path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_args_are_fixed_and_safe() {
        let x = Path::new("/tmp/x.part");
        let flac = encode_args(Tier::Lossless, "file:/music/a.flac", false, false, 2, x).unwrap();
        assert_eq!(&flac[..3], &["-nostdin", "-protocol_whitelist", "file"]);
        assert!(flac.contains(&"-c:a".to_string()) && flac.contains(&"flac".to_string()));
        assert!(!flac.iter().any(|a| a.contains("aresample")));

        let dsd = encode_args(Tier::Lossless, "file:/music/a.dsf", true, false, 2, x).unwrap();
        assert!(dsd.contains(&"aresample=88200:filter_size=128:cutoff=0.60".to_string()));
        assert!(dsd.contains(&"24".to_string()));
        assert!(dsd.windows(2).any(|w| w == ["-progress", "pipe:1"]));

        let dsd_opus = encode_args(Tier::High, "file:/music/a.dsf", true, true, 2, x).unwrap();
        assert!(dsd_opus.windows(2).any(|w| w == ["-af", "aresample=48000:filter_size=128:cutoff=0.85"]));
        assert!(dsd_opus.contains(&"libopus".to_string()));

        let opus = encode_args(Tier::High, "file:/music/a.flac", false, false, 2, x).unwrap();
        assert!(opus.contains(&"libopus".to_string()));
        assert!(opus.contains(&"160k".to_string()));
        assert!(opus.contains(&"ogg".to_string()));
        assert!(opus.windows(2).any(|w| w == ["-ac", "2"]));
        assert!(!opus.contains(&"-sample_fmt".to_string()), "a stereo source is encoded as before");
        assert!(!opus.contains(&"-af".to_string()), "no filters, no limiter");
        let mono = encode_args(Tier::High, "file:/music/a.flac", false, false, 1, x).unwrap();
        assert!(!mono.contains(&"-ac".to_string()), "mono stays mono");
        let unknown = encode_args(Tier::High, "file:/music/a.flac", false, false, 0, x).unwrap();
        assert!(unknown.windows(4).any(|w| w == ["-ac", "2", "-sample_fmt", "flt"]));
        assert!(!unknown.contains(&"-af".to_string()), "an unknown count is most likely stereo: no limiter");

        // a 5.1 source: every Opus tier is the float stereo downmix with the limiter, before the codec options; the
        // lossless tier keeps all six channels as they are
        for tier in [Tier::VeryHigh, Tier::High, Tier::Normal] {
            let surround = encode_args(tier, "file:/music/live.flac", false, false, 6, x).unwrap();
            assert!(surround.windows(2).any(|w| w == ["-af", SURROUND_DOWNMIX]));
            let ac = surround.iter().position(|a| a == "-ac").expect("-ac for a 5.1 source");
            assert_eq!(&surround[ac..ac + 4], ["-ac", "2", "-sample_fmt", "flt"]);
            assert!(ac < surround.iter().position(|a| a == "-c:a").unwrap());
        }
        assert!(SURROUND_DOWNMIX.starts_with("aformat=sample_fmts=flt:channel_layouts=stereo,aresample=48000,alimiter="));
        assert!(SURROUND_DOWNMIX.contains(":level=false") && SURROUND_DOWNMIX.contains(":latency=true"));
        let surround_flac = encode_args(Tier::Lossless, "file:/music/live.flac", false, false, 6, x).unwrap();
        assert!(!surround_flac.contains(&"-ac".to_string()));
        assert!(!surround_flac.iter().any(|a| a.contains("alimiter") || a.contains("flt")));
        // a DSD source made from the DSD file: one filter chain, the DSD filter first
        let dsd_surround = encode_args(Tier::Normal, "file:/music/a.dsf", true, true, 6, x).unwrap();
        assert!(dsd_surround.windows(2).any(|w| w == ["-af", &format!("aresample=48000:filter_size=128:cutoff=0.85,{SURROUND_DOWNMIX}")]));
        assert_eq!(dsd_surround.iter().filter(|a| *a == "-af").count(), 1);

        let loud = loudness_args("file:/music/a.flac");
        assert!(loud.windows(2).any(|w| w == ["-progress", "pipe:1"]));
        assert!(loud.contains(&"ebur128=peak=true".to_string()));
    }

    #[tokio::test(start_paused = true)]
    async fn watchdog_kills_stuck_heartbeats_keeps_advancing_progress_and_enforces_wall_clock_ceiling() {
        use tokio::io::AsyncWriteExt;

        // 1. Repeated stuck heartbeats (identical out_time_us / total_size like hung ffmpeg 7) MUST still stall!
        let (mut tx, rx) = tokio::io::duplex(1024);
        let ticks = Arc::new(AtomicU64::new(0));
        let pump = tokio::spawn(pump_progress(rx, ticks.clone()));
        let writer = tokio::spawn(async move {
            let _ = tx.write_all(b"out_time_us=100000\ntotal_size=4096\nprogress=continue\n").await;
            for _ in 0..20 {
                tokio::time::sleep(Duration::from_millis(25)).await;
                let _ = tx.write_all(b"out_time_us=100000\nout_time_ms=100000\ntotal_size=4096\nprogress=continue\n").await;
            }
        });
        let stuck = watch_future(std::future::pending::<()>(), &ticks, None, Duration::from_millis(120), Duration::from_secs(5)).await;
        assert_eq!(stuck, Err(WatchdogStop::Stalled), "repeated identical progress heartbeats must still trip stall timeout");
        writer.abort();
        pump.abort();

        // 2. Strictly advancing out_time_us keeps the job alive past stall_timeout and completes cleanly!
        let (mut tx, rx) = tokio::io::duplex(1024);
        let ticks = Arc::new(AtomicU64::new(0));
        let pump = tokio::spawn(pump_progress(rx, ticks.clone()));
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            for i in 1..=8 {
                let line = format!("out_time_us={}\nprogress=continue\n", i * 100_000);
                let _ = tx.write_all(line.as_bytes()).await;
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            let _ = tx.write_all(b"progress=end\n").await;
            let _ = done_tx.send(());
        });
        let active = watch_future(done_rx, &ticks, None, Duration::from_millis(150), Duration::from_secs(5)).await;
        assert!(active.is_ok(), "strictly advancing out_time_us must keep job alive: {active:?}");
        let _ = pump.await;

        // 3. Even if progress keeps advancing, absolute max_duration wall-clock ceiling kills the job!
        let (mut tx, rx) = tokio::io::duplex(1024);
        let ticks = Arc::new(AtomicU64::new(0));
        let pump = tokio::spawn(pump_progress(rx, ticks.clone()));
        let writer = tokio::spawn(async move {
            for i in 1..=50 {
                let line = format!("out_time_us={}\nprogress=continue\n", i * 100_000);
                let _ = tx.write_all(line.as_bytes()).await;
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        });
        let ceiling = watch_future(std::future::pending::<()>(), &ticks, None, Duration::from_secs(5), Duration::from_millis(160)).await;
        assert_eq!(ceiling, Err(WatchdogStop::MaxDuration), "absolute wall-clock ceiling must fire even with active progress");
        writer.abort();
        pump.abort();
    }

    #[tokio::test]
    async fn stall_timeout_kills_hung_child_process() {
        #[cfg(windows)]
        let (prog, hang_args) = (PathBuf::from("powershell"), vec!["-NoProfile".into(), "-Command".into(), "Start-Sleep -Seconds 10".into()]);
        #[cfg(unix)]
        let (prog, hang_args) = (PathBuf::from("sh"), vec!["-c".into(), "sleep 10".into()]);

        let err = run_ffmpeg_with_limits(&prog, &hang_args, None, Duration::from_millis(250), Duration::from_secs(5)).await.unwrap_err();
        assert!(err.contains("stalled"), "expected stalled error, got: {err}");
    }

    #[test]
    fn max_job_duration_scales_with_track_length_and_handles_unknown() {
        assert_eq!(max_job_duration(0.0), Duration::from_secs(3600));
        assert_eq!(max_job_duration(60.0), Duration::from_secs(600));
        assert_eq!(max_job_duration(300.0), Duration::from_secs(1200));
        assert_eq!(max_job_duration(3600.0), Duration::from_secs(11_100));
    }

    #[test]
    fn transient_error_classification_retries_wrapper_and_io_errors_but_fails_deterministic_decode_errors() {
        // Wrapper / OS / I/O / resource failures MUST be transient (retry up to MAX_FAILURES)
        for transient in [
            "ionice: unrecognized option: t\nBusyBox v1.36.1 multi-call binary.\nUsage: ionice [-c 1-3] [-n 0-7] [-p PID] [PROG]",
            "ffmpeg exited with signal: 9 (SIGKILL)",
            "ffmpeg exited with exit status: 255",
            "cannot copy FLAC audio frames: No space left on device (os error 28)",
            "cannot sync FLAC output: Input/output error (os error 5)",
            "Error muxing a packet: No space left on device",
            "av_interleaved_write_frame(): Input/output error",
            "ffmpeg stalled",
            "ffmpeg exceeded maximum runtime",
            "ffmpeg did not start: Resource temporarily unavailable",
            "decode check failed: ffmpeg exited with signal: 9",
        ] {
            assert!(is_transient_error(transient), "expected transient error, got permanent: {transient}");
        }

        // Deterministic source/container/format failures fail immediately without pointless retries
        for permanent in [
            "duration mismatch: actual=178.000s expected=180.000s diff=2.000s",
            "rendition has zero duration",
            "decode check reported errors: [flac @ 0x1] CRC mismatch",
            "FLAC rendition is empty",
            "Opus rendition is empty",
            "file:/music/bad.flac: Invalid data found when processing input",
            "[mov,mp4,m4a] moov atom not found",
            "Could not find codec parameters for stream 0",
            "Stream map '0:a:0' matches no streams",
            "ebur128 produced no loudness summary",
            "not a FLAC file",
            "final FLAC frame CRC-16 mismatch",
            "first Ogg packet is not OpusHead",
            "ffmpeg output exceeded 4 GiB limit",
        ] {
            assert!(!is_transient_error(permanent), "expected permanent error, got transient: {permanent}");
        }
    }

    #[test]
    fn duration_tolerance_checks_within_tenth_of_a_second() {
        let lossless = duration_tolerance(true);
        assert!(verify_duration(180.00, 180.00, lossless).is_ok());
        assert!(verify_duration(180.09, 180.00, lossless).is_ok());
        assert!(verify_duration(179.85, 180.00, lossless).is_err());
        assert!(verify_duration(0.0, 180.00, lossless).is_err());
        assert!(verify_duration(12.5, 0.0, lossless).is_ok(), "unscanned source duration=0 skips diff check");
    }

    #[test]
    fn a_lossy_sources_estimated_duration_gets_a_second() {
        let lossy = duration_tolerance(false);
        // the NAS trial's worst CBR MP3: Opus 206.158 s against the tag reader's 205.850 s estimate
        assert!(verify_duration(206.158, 205.850, lossy).is_ok());
        assert!(verify_duration(321.437, 321.160, lossy).is_ok());
        assert!(verify_duration(205.0, 205.850, lossy).is_ok());
        // a real cut is still caught
        assert!(verify_duration(203.0, 205.850, lossy).is_err());
        assert!(verify_duration(207.2, 205.850, lossy).is_err());
        assert!(verify_duration(0.0, 205.850, lossy).is_err());
    }

    #[test]
    fn opus_tiers_are_mono_or_stereo_and_a_surround_source_is_downmixed_in_float() {
        assert!(opus_channel_args(1).is_empty());
        assert_eq!(opus_channel_args(2), ["-ac", "2"]);
        let downmix = ["-ac", "2", "-sample_fmt", "flt"];
        assert_eq!(opus_channel_args(6), downmix, "5.1");
        assert_eq!(opus_channel_args(8), downmix, "7.1");
        assert_eq!(opus_channel_args(3), downmix);
        assert_eq!(opus_channel_args(0), downmix, "unknown: stereo always encodes");
    }

    #[test]
    fn opus_filters_are_the_dsd_filter_and_the_limiter_for_a_known_surround_source() {
        assert_eq!(opus_filters(false, 2), None);
        assert_eq!(opus_filters(false, 1), None);
        assert_eq!(opus_filters(false, 0), None, "an unknown count: no limiter");
        assert_eq!(opus_filters(false, 6).as_deref(), Some(SURROUND_DOWNMIX));
        assert_eq!(opus_filters(true, 2).as_deref(), Some("aresample=48000:filter_size=128:cutoff=0.85"));
        assert_eq!(opus_filters(true, 6), Some(format!("aresample=48000:filter_size=128:cutoff=0.85,{SURROUND_DOWNMIX}")));
    }

    #[test]
    fn a_newer_recipe_remakes_only_a_surround_sources_opus() {
        let song = |channels| WantedSong {
            song_id: "s".into(),
            version: "v".into(),
            album_id: String::new(),
            path: PathBuf::from("/music/s.flac"),
            suffix: "flac".into(),
            codec: "flac".into(),
            bit_depth: Some(16),
            channels,
            duration: 200.0,
            lossless: true,
            dsd: false,
            stamp: Stamp { size: 1, mtime_nanos: 1 },
        };
        for tier in [Tier::VeryHigh, Tier::High, Tier::Normal] {
            assert!(remade_for_recipe(1, &song(6), tier));
            assert!(remade_for_recipe(2, &song(6), tier), "the limiter");
            assert!(remade_for_recipe(1, &song(0), tier), "recipe 2's float downmix");
            assert!(!remade_for_recipe(2, &song(0), tier), "an unknown count gets no limiter: nothing new for it in 3");
            assert!(!remade_for_recipe(3, &song(6), tier), "made under this recipe");
            assert!(!remade_for_recipe(2, &song(2), tier));
            assert!(!remade_for_recipe(1, &song(2), tier));
            assert!(!remade_for_recipe(2, &song(1), tier));
        }
        assert!(!remade_for_recipe(2, &song(6), Tier::Lossless));

        let ledger = Ledger::in_memory();
        assert_eq!(ledger_recipe(&ledger).unwrap(), 1, "no note: the first recipe");
        ledger.set_note(RECIPE_NOTE, "2").unwrap();
        assert_eq!(ledger_recipe(&ledger).unwrap(), 2);
        ledger.set_note(RECIPE_NOTE, "x").unwrap();
        assert_eq!(ledger_recipe(&ledger).unwrap(), 1);
    }

    #[test]
    fn orphan_scan_honors_exact_grammar_and_case_rules() {
        let dir = std::env::temp_dir().join(format!("sonus-orphan-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shard = dir.join("aB");
        std::fs::create_dir_all(&shard).unwrap();
        // Both aB1 and AB2 stored inside directory "aB" (as happens on Windows/macOS when aB is created first)
        std::fs::write(shard.join("aB1_0123456789abcdef_lossless.flac"), b"ok").unwrap();
        std::fs::write(shard.join("AB2_0123456789abcdef_lossless.flac"), b"ok").unwrap();
        // Genuine orphan in "aB"
        std::fs::write(shard.join("AB3_0123456789abcdef_high.ogg"), b"orphan").unwrap();
        // Foreign file
        std::fs::write(shard.join("cover.jpg"), b"img").unwrap();

        let tracked_ci: HashSet<String> =
            [orphan_norm_key("aB", "aB1_0123456789abcdef_lossless.flac", true), orphan_norm_key("AB", "AB2_0123456789abcdef_lossless.flac", true)]
                .into_iter()
                .collect();
        let found_ci = find_orphan_renditions(&dir, &tracked_ci, true);
        assert_eq!(found_ci.len(), 1, "only AB3 should be orphaned in case-insensitive mode: {found_ci:?}");
        assert_eq!(found_ci[0].2, "AB3");

        // In case-sensitive mode, AB2/AB3 inside shard "aB" do not match expected shard "AB", so neither is touched
        let tracked_cs: HashSet<String> = [orphan_norm_key("aB", "aB1_0123456789abcdef_lossless.flac", false)].into_iter().collect();
        let found_cs = find_orphan_renditions(&dir, &tracked_cs, false);
        assert!(found_cs.is_empty(), "mismatched shard case is ignored in case-sensitive mode: {found_cs:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_debounce_catches_mid_reconcile_changes_and_waits_for_stability() {
        let mut d = ReconcileDebounce::default();
        let t0 = tokio::time::Instant::now();
        // Library initially empty; reconcile started when count=0, song arrived during reconcile -> count=1 right after
        d.record_reconciled(Some((0, "".into())), t0);
        assert!(!d.observe((1, "t1".into()), t0 + Duration::from_secs(1)), "first observation starts empty-library debounce");
        assert!(!d.observe((1, "t1".into()), t0 + Duration::from_secs(4)), "not yet stable for 5s");
        assert!(d.observe((1, "t1".into()), t0 + Duration::from_secs(7)), "stable for >5s from empty -> triggers reconcile");

        // Now library is populated (count=10). Ongoing scan changes fingerprint every 10s -> must NOT trigger early!
        let t1 = t0 + Duration::from_secs(10);
        d.record_reconciled(Some((10, "t10".into())), t1);
        assert!(!d.observe((11, "t11".into()), t1 + Duration::from_secs(10)));
        assert!(!d.observe((12, "t12".into()), t1 + Duration::from_secs(20)), "changing fingerprint resets debounce");
        assert!(!d.observe((12, "t12".into()), t1 + Duration::from_secs(45)), "only 25s stable so far (< 30s)");
        assert!(d.observe((12, "t12".into()), t1 + Duration::from_secs(51)), "stable >=30s and >=30s since last reconcile");
    }

    #[test]
    fn low_priority_probe_falls_back_from_ionice_t_to_busybox_ionice_to_nice_to_direct() {
        let io = PathBuf::from("/usr/bin/ionice");
        let nice = PathBuf::from("/usr/bin/nice");
        let ffmpeg = PathBuf::from("/usr/bin/ffmpeg");
        let args = vec!["-version".to_string()];

        // 1. util-linux: `ionice -t -c 2 -n 7 true` succeeds
        let cfg = probe_low_priority_with(Some(io.clone()), Some(nice.clone()), |_, _| true);
        assert_eq!(cfg, LowPriorityConfig { io: IoPriorityMode::IoniceIgnoreErrors(io.clone()), nice: Some(nice.clone()) });
        let (prog, argv) = build_unix_wrapper_invocation(&cfg, &ffmpeg, &args);
        assert_eq!(prog, io);
        assert_eq!(argv, vec!["-t", "-c", "2", "-n", "7", "/usr/bin/nice", "-n", "10", "/usr/bin/ffmpeg", "-version"]);

        // 2. Alpine / BusyBox: `-t` rejected (exit 1), plain `ionice -c 2 -n 7 true` succeeds
        let cfg = probe_low_priority_with(Some(io.clone()), Some(nice.clone()), |p, a| !(p == io && a.first() == Some(&"-t")));
        assert_eq!(cfg, LowPriorityConfig { io: IoPriorityMode::IoniceBasic(io.clone()), nice: Some(nice.clone()) });
        let (prog, argv) = build_unix_wrapper_invocation(&cfg, &ffmpeg, &args);
        assert_eq!(prog, io);
        assert_eq!(argv, vec!["-c", "2", "-n", "7", "/usr/bin/nice", "-n", "10", "/usr/bin/ffmpeg", "-version"]);

        // 3. Container blocks ioprio_set: both ionice probes fail, falls back to `nice -n 10`
        let cfg = probe_low_priority_with(Some(io.clone()), Some(nice.clone()), |p, _| p == nice);
        assert_eq!(cfg, LowPriorityConfig { io: IoPriorityMode::None, nice: Some(nice.clone()) });
        let (prog, argv) = build_unix_wrapper_invocation(&cfg, &ffmpeg, &args);
        assert_eq!(prog, nice);
        assert_eq!(argv, vec!["-n", "10", "/usr/bin/ffmpeg", "-version"]);

        // 4. Both wrappers fail or absent: runs ffmpeg directly
        let cfg = probe_low_priority_with(Some(io), Some(nice), |_, _| false);
        assert_eq!(cfg, LowPriorityConfig { io: IoPriorityMode::None, nice: None });
        let (prog, argv) = build_unix_wrapper_invocation(&cfg, &ffmpeg, &args);
        assert_eq!(prog, ffmpeg);
        assert_eq!(argv, vec!["-version"]);
    }
}
