//! Keeping the bucket in step with the library (`docs/r2-mirror.md`, section 4): a reconciliation at start and every
//! 15 minutes, uploads one at a time within the hours and the day's cap, deletions after a grace time, and once a
//! day a check of the whole bucket against the ledger.
//!
//! Each step takes the time from the worker's clock, so the tests can move it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, FixedOffset};
use tracing::{debug, info, warn};

use super::Health;
use super::ledger::{Change, Kind, Ledger, Row, State};
use super::s3::{self, S3, Stamp};
use super::throttle::{Hours, Rate};
use crate::artwork::find;
use crate::db::Db;
use crate::library::media::{CoverSizes, artwork_file};
use crate::library::stream::inside_library;
use crate::renditions::{Renditions, Tier, rendition_path};
use crate::scanner::walk::is_image_file;

pub const RECONCILE_EVERY: Duration = Duration::from_secs(15 * 60);
pub const HEALTH_EVERY: Duration = Duration::from_secs(60);
/// How long an object the library lost stays in the bucket: a library folder not mounted for a while must not
/// empty the bucket.
pub const GRACE: i64 = 7 * 24 * 3600;
/// Failures in a row after which a file waits for the daily check.
pub const MAX_FAILURES: u32 = 5;
/// The object the health check reads (and writes once when it is not there).
pub const HEALTH_KEY: &str = "health";
const HEALTH_BODY: &[u8] = b"Sonus mirror health check\n";
/// What the objects say about being kept: forever under their name (a new version is a new name), never shared.
const CACHE_CONTROL: &str = "private, max-age=31536000, immutable";
/// The ledger's note of the day the whole bucket was last checked.
const CHECKED_NOTE: &str = "full_check_day";
/// The ledger's note of the day the last manifest went up.
const MANIFEST_NOTE: &str = "manifest_day";
/// The ledger's note of when the owner let the deletions held by the brake go (seconds since 1970): what was gone
/// by then may be deleted.
pub const RELEASED_NOTE: &str = "deletions_released_at";
/// The brake holds only when more than this many files are gone at once (a handful in a small library is no sign
/// of a disk gone missing).
pub const BRAKE_MIN_FILES: usize = 20;

/// An object the library has now: where its file is, and what it is.
#[derive(Clone, Debug)]
pub struct Wanted {
    pub kind: Kind,
    pub item: String,
    pub stamp: Stamp,
    pub version: String,
    pub path: PathBuf,
    pub content_type: String,
    /// Where it belongs in the library, for a restore: the library's id and the path inside its folder, `/`
    /// between the folders (a song's own; a cover's pictures in the album folders; none for a picture Navidrome
    /// took out of a song).
    pub restore: Vec<(i64, String)>,
}

/// What has been logged already, to say a lasting condition once.
#[derive(Default)]
pub struct Said {
    capped_day: Option<String>,
    /// The day the brake's warning was last logged.
    braked_day: Option<String>,
}

pub struct Worker {
    pub s3: Arc<S3>,
    pub ledger: Arc<Ledger>,
    pub db: Arc<Db>,
    pub data_folder: PathBuf,
    /// Without a running playback library, leave even previously queued deletions of playback copies alone.
    pub renditions: Option<Arc<Renditions>>,
    /// Makes the covers' sizes ahead of time; none: they only go up as clients ask.
    pub covers: Option<Arc<CoverSizes>>,
    pub rate: Arc<Rate>,
    pub hours: Option<Hours>,
    pub daily_upload: u64,
    /// The share of the songs and covers that may be gone at once before deletions wait for the owner.
    pub delete_brake: Option<f64>,
    pub health: Arc<Health>,
    /// The time, in the server's time zone.
    pub clock: Arc<dyn Fn() -> DateTime<FixedOffset> + Send + Sync>,
    /// The library's objects at the last reconciliation, by key.
    pub known: Mutex<HashMap<String, Wanted>>,
    pub said: Mutex<Said>,
    /// The resized covers that could not be made or sent since the start: left to the clients' own asking.
    pub unmade: Mutex<std::collections::HashSet<String>>,
}

/// What a reconciliation found, for the log.
#[derive(Debug, Default, PartialEq)]
pub struct Counts {
    pub added: usize,
    pub kept: usize,
    pub gone: usize,
}

/// Why an upload round ended.
#[derive(Debug, PartialEq)]
pub enum Round {
    /// Nothing (more) to upload now.
    Done,
    /// The bucket does not answer, or refuses.
    Unhealthy,
    /// Outside the upload hours.
    Hours,
    /// The day's bytes are used up.
    Capped,
    /// The time given to it ran out.
    Time,
}

impl Worker {
    pub async fn run(self: Arc<Self>) {
        // the first health check decides whether the first round uploads
        check_health(&self.s3, &self.health).await;
        loop {
            let next = tokio::time::Instant::now() + RECONCILE_EVERY;
            match self.reconcile().await {
                Ok(counts) if counts != Counts::default() => {
                    info!(added = counts.added, back = counts.kept, gone = counts.gone, "R2 mirror: the library changed")
                }
                Ok(_) => {}
                Err(e) => warn!("R2 mirror: cannot reconcile: {e}"),
            }
            if self.health.ok() {
                let today = (self.clock)().date_naive().to_string();
                // (a new ledger has no note: the first round checks the bucket, and adopts what is there already,
                // before anything is uploaded)
                if self.ledger.note(CHECKED_NOTE).ok().flatten().as_deref() != Some(today.as_str()) {
                    match self.check_bucket().await {
                        Ok(()) => {
                            let _ = self.ledger.set_note(CHECKED_NOTE, &today);
                        }
                        Err(e) => warn!("R2 mirror: cannot check the bucket: {e}"),
                    }
                }
                if self.ledger.note(MANIFEST_NOTE).ok().flatten().as_deref() != Some(today.as_str()) {
                    match self.put_manifest().await {
                        Ok(()) => {
                            let _ = self.ledger.set_note(MANIFEST_NOTE, &today);
                        }
                        Err(e) => warn!("R2 mirror: cannot put the day's manifest up: {e}"),
                    }
                }
                self.delete_due().await;
            }
            while tokio::time::Instant::now() < next {
                let round = match self.cover_sizes(next).await {
                    Round::Done => self.upload(next).await,
                    other => other,
                };
                if round == Round::Time {
                    break;
                }
                let wait = next.saturating_duration_since(tokio::time::Instant::now()).min(HEALTH_EVERY);
                tokio::time::sleep(wait).await;
            }
        }
    }

    fn manages(&self, kind: Kind) -> bool {
        !kind.is_copy() || self.renditions.is_some()
    }

    /// Compares the library with the ledger and records what changed.
    pub async fn reconcile(&self) -> Result<Counts, String> {
        let (db, folder, renditions) = (self.db.clone(), self.data_folder.clone(), self.renditions.clone());
        let (wanted, copies) = tokio::task::spawn_blocking(move || {
            let mut objects = wanted(&db, &folder)?;
            // A playback ledger failure is neither a reason to stop backups nor evidence of a removal.
            let copies = renditions.is_some_and(|r| match too_deep(&db).and_then(|deep| add_copies(&r, &deep, &mut objects)) {
                Ok(()) => true,
                Err(e) => {
                    warn!("R2 mirror: skipping the playback copies: {e}");
                    false
                }
            });
            Ok::<_, String>((objects, copies))
        })
        .await
        .map_err(|_| "the library's read did not finish".to_string())??;
        let now = (self.clock)().timestamp();
        let mut changes = Vec::new();
        let mut counts = Counts::default();
        for kind in Kind::ALL.into_iter().filter(|&kind| kind != Kind::Resized) {
            if kind.is_copy() && !copies {
                continue;
            }
            let rows: HashMap<String, Row> = self.ledger.rows(kind)?.into_iter().map(|row| (row.key.clone(), row)).collect();
            for (key, want) in wanted.iter().filter(|(_, w)| w.kind == kind) {
                // A stray seen before its song returned lacks the item/version needed for replacement protection.
                match rows.get(key).filter(|row| !kind.is_copy() || (row.item == want.item && row.version == want.version && row.size == want.stamp.size)) {
                    None => {
                        changes.push(Change::Add { key: key.clone(), kind, item: want.item.clone(), version: want.version.clone(), size: want.stamp.size });
                        counts.added += 1;
                    }
                    Some(row) if row.state == State::Deleting => {
                        changes.push(Change::Keep { key: key.clone() });
                        counts.kept += 1;
                    }
                    Some(_) => {}
                }
            }
            for (key, row) in &rows {
                if wanted.contains_key(key) {
                    continue;
                }
                match row.state {
                    // nothing in the bucket: a part upload left over is the lifecycle rule's to clear
                    State::Pending if row.uploaded_at.is_none() => changes.push(Change::Forget { key: key.clone() }),
                    State::Pending | State::Uploaded => {
                        changes.push(Change::Gone { key: key.clone(), since: now });
                        counts.gone += 1;
                    }
                    State::Deleting => {}
                }
            }
        }
        // a resized cover goes with its original
        for row in self.ledger.rows(Kind::Resized)? {
            if row.state != State::Deleting && !wanted.contains_key(&format!("a/{}", row.item)) {
                changes.push(Change::Gone { key: row.key, since: now });
            }
        }
        self.ledger.apply(&changes)?;
        *self.known.lock().expect("the known objects' lock") = wanted;
        Ok(counts)
    }

    /// Whether the deletions are held: more of the songs and covers gone than the brake allows (a disk not mounted,
    /// a library folder moved). Then only what was gone when the owner let them go is deleted (and resized covers,
    /// which are made again when asked for). Returns the time up to which gone objects may be deleted.
    ///
    /// Only what is really gone counts and is held: an object whose song or picture has no other row that is not
    /// `deleting`. A replaced version (a song retagged, copied, rewritten) is not: its song is still the library's,
    /// and the old version goes after its grace time once the new one is up, brake or not.
    fn brake(&self) -> Result<Option<i64>, String> {
        let Some(share) = self.delete_brake else { return Ok(None) };
        let (mut gone, mut all) = (0usize, 0usize);
        for kind in [Kind::Song, Kind::Cover] {
            let rows = self.ledger.rows(kind)?;
            let live = live_items(&rows);
            for row in &rows {
                if row.state != State::Deleting {
                    all += 1;
                } else if !live.contains(row.item.as_str()) {
                    all += 1;
                    gone += 1;
                }
            }
        }
        let held = gone > BRAKE_MIN_FILES && gone as f64 > share * all as f64;
        let mut said = self.said.lock().expect("the said lock");
        if !held {
            said.braked_day = None;
            return Ok(None);
        }
        let released = self.ledger.note(RELEASED_NOTE)?.and_then(|at| at.parse::<i64>().ok()).unwrap_or(i64::MIN);
        // once a day while it holds: the owner does not read the log every day
        let today = (self.clock)().date_naive().to_string();
        if said.braked_day.as_deref() != Some(today.as_str()) {
            warn!(
                gone,
                of = all,
                "R2 mirror: {gone} of {all} songs and covers are gone from the library at once, more than the brake allows (SONUS_R2_DELETE_BRAKE): \
                 none of them is deleted from the bucket. A disk not mounted? When they are gone for good, run `sonus-server r2-allow-deletions`"
            );
            said.braked_day = Some(today);
        }
        Ok(Some(released))
    }

    /// Deletes from the bucket what the library has not had for the grace time. An old version waits while its
    /// song's new one is not up yet; everything waits while the brake holds (`brake`).
    pub async fn delete_due(&self) {
        let now = (self.clock)().timestamp();
        let released = match self.brake() {
            Ok(released) => released,
            Err(e) => {
                warn!("R2 mirror: {e}");
                return;
            }
        };
        let mut songs = std::collections::HashSet::new();
        // the songs whose original is their lossless copy: there is no new one of that tier to wait for
        let own_lossless: std::collections::HashSet<String> = {
            let known = self.known.lock().expect("the known objects' lock");
            known.values().filter(|want| want.kind == Kind::Song && is_flac(&want.path)).map(|want| want.item.clone()).collect()
        };
        for kind in Kind::ALL.into_iter().filter(|&k| self.manages(k)) {
            let Ok(rows) = self.ledger.rows(kind) else { return };
            let waiting: std::collections::HashSet<&str> = rows.iter().filter(|r| r.state == State::Pending).map(|r| r.item.as_str()).collect();
            let live = live_items(&rows);
            if kind == Kind::Song {
                songs.extend(live.iter().map(|id| id.to_string()));
            }
            for row in rows.iter().filter(|r| r.state == State::Deleting) {
                if row.gone_since.is_none_or(|since| now - since < GRACE) || waiting.contains(row.item.as_str()) {
                    continue;
                }
                // Between a source change and regeneration there may not even be a pending row of the copy yet.
                let none_comes = kind == Kind::Copy(Tier::Lossless) && own_lossless.contains(&row.item);
                if kind.is_copy() && songs.contains(&row.item) && !live.contains(row.item.as_str()) && !none_comes {
                    continue;
                }
                // the brake holds what is really gone (not a replaced version, not a resized cover) since the owner's
                // last word
                if let Some(released) = released {
                    let replaced = live.contains(row.item.as_str());
                    if kind != Kind::Resized && !replaced && row.gone_since.is_none_or(|since| since > released) {
                        continue;
                    }
                }
                match self.s3.delete(&row.key).await {
                    Ok(()) => {
                        if let Err(e) = self.ledger.apply(&[Change::Forget { key: row.key.clone() }]) {
                            warn!("R2 mirror: {e}");
                        }
                    }
                    Err(e) if e.is_refusal() => {
                        self.health.down(&e);
                        return;
                    }
                    Err(e) => {
                        debug!("R2 mirror: a deletion failed, tried again later: {e}");
                        return;
                    }
                }
            }
        }
    }

    /// Puts every cover up in the sizes the clients use (`COVER_SIZES`), one at a time, in the upload hours and within the
    /// day's cap: small, seen on every page, and a client is only sent to one that is there already.
    pub async fn cover_sizes(&self, until: tokio::time::Instant) -> Round {
        let Some(covers) = self.covers.clone() else { return Round::Done };
        if self.hours.is_some_and(|hours| !hours.contains((self.clock)().time())) {
            return Round::Hours;
        }
        // (one about to be deleted, though its cover is here, is sent again: that keeps it)
        let mut have: std::collections::HashSet<String> = match self.ledger.rows(Kind::Resized) {
            Ok(rows) => rows.into_iter().filter(|row| row.state != State::Deleting).map(|row| row.key).collect(),
            Err(e) => {
                warn!("R2 mirror: {e}");
                return Round::Done;
            }
        };
        have.extend(self.unmade.lock().expect("the unmade covers' lock").iter().cloned());
        let mut originals: Vec<(String, PathBuf, Stamp)> = {
            let known = self.known.lock().expect("the known objects' lock");
            known.values().filter(|w| w.kind == Kind::Cover).map(|w| (w.item.clone(), w.path.clone(), w.stamp)).collect()
        };
        originals.sort_by(|a, b| a.0.cmp(&b.0));
        let mut made = 0usize;
        let mut end = Round::Done;
        'covers: for (hash, path, stamp) in originals {
            for size in super::COVER_SIZES {
                let key = super::resized_key(&covers.tag(&hash, size));
                if have.contains(&key) {
                    continue;
                }
                let now = (self.clock)();
                let day = now.date_naive().to_string();
                end = if !self.health.ok() {
                    Round::Unhealthy
                } else if self.hours.is_some_and(|hours| !hours.contains(now.time())) {
                    Round::Hours
                } else if tokio::time::Instant::now() >= until {
                    Round::Time
                } else if self.daily_upload > 0 && self.ledger.day_bytes(&day).unwrap_or(0) >= self.daily_upload {
                    Round::Capped
                } else {
                    Round::Done
                };
                if end != Round::Done {
                    break 'covers;
                }
                let (maker, picture, file) = (covers.clone(), hash.clone(), path.clone());
                let made_of = tokio::task::spawn_blocking(move || {
                    let resized = maker.make(&picture, &file, size);
                    // (a cover.jpg replaced since the reconciliation is not the picture the hash names: the next one sees)
                    Stamp::of(&file).is_ok_and(|now| now == stamp).then_some(resized)
                });
                let Some(resized) = made_of.await.ok().flatten() else { continue 'covers };
                let Some((bytes, content_type)) = resized else {
                    self.unmade.lock().expect("the unmade covers' lock").insert(key);
                    continue;
                };
                self.rate.take(bytes.len()).await;
                match put_resized(&self.s3, &self.ledger, &key, &hash, bytes, content_type, now).await {
                    Ok(()) => made += 1,
                    Err(e) if e.is_refusal() => {
                        self.health.down(&e);
                        end = Round::Unhealthy;
                        break 'covers;
                    }
                    Err(e) => {
                        debug!("R2 mirror: a resized cover's upload failed ({e})");
                        if matches!(e, s3::Error::Transport(_)) {
                            // likely the connection, not the picture: from here again in a minute
                            break 'covers;
                        }
                        self.unmade.lock().expect("the unmade covers' lock").insert(key);
                    }
                }
            }
        }
        if made > 0 {
            info!(made, "R2 mirror: covers put up in the clients' sizes");
        }
        end
    }

    /// Uploads what is pending, one file at a time, until `until`, the hours' end, the day's cap, or a failure of
    /// the bucket.
    pub async fn upload(&self, until: tokio::time::Instant) -> Round {
        loop {
            if !self.health.ok() {
                return Round::Unhealthy;
            }
            let now = (self.clock)();
            if self.hours.is_some_and(|hours| !hours.contains(now.time())) {
                return Round::Hours;
            }
            if tokio::time::Instant::now() >= until {
                return Round::Time;
            }
            let Some((row, want)) = self.next_pending(now.timestamp()) else { return Round::Done };
            let day = now.date_naive().to_string();
            let used = self.ledger.day_bytes(&day).unwrap_or(0);
            // a file larger than the whole cap still goes, alone, on a day of its own
            if self.daily_upload > 0 && used > 0 && used + want.stamp.size > self.daily_upload {
                let mut said = self.said.lock().expect("the said lock");
                if said.capped_day.as_deref() != Some(day.as_str()) {
                    warn!(used, cap = self.daily_upload, "R2 mirror: the day's upload cap is reached: uploads wait for tomorrow");
                    said.capped_day = Some(day);
                }
                return Round::Capped;
            }
            let headers = [("content-type".to_string(), want.content_type.clone()), ("cache-control".to_string(), CACHE_CONTROL.to_string())];
            let result = if row.kind.is_copy() && !self.copy_is_current(&row, &want).await {
                Err(s3::Error::Changed)
            } else {
                self.s3.put_file(&row.key, &want.path, want.stamp, &headers, &self.rate).await
            };
            let after = (self.clock)().timestamp();
            match result {
                Ok(()) => {
                    if let Err(e) = self.ledger.mark_uploaded(&row.key, after).and_then(|()| self.ledger.add_day_bytes(&day, want.stamp.size)) {
                        warn!("R2 mirror: {e}");
                        return Round::Done;
                    }
                }
                Err(e) if e.is_refusal() => {
                    self.health.down(&e);
                    return Round::Unhealthy;
                }
                Err(s3::Error::Changed) => {
                    // the next reconciliation finds its new version
                    let _ = self.ledger.mark_failed(&row.key, row.failures, after + RECONCILE_EVERY.as_secs() as i64);
                }
                Err(e) => {
                    let failures = row.failures + 1;
                    let wait = 60i64 << failures.min(8);
                    let _ = self.ledger.mark_failed(&row.key, failures, after + wait);
                    if failures >= MAX_FAILURES {
                        warn!(key = %row.key, "R2 mirror: an upload failed {failures} times ({e}): left for the daily check");
                    } else {
                        debug!(key = %row.key, "R2 mirror: an upload failed ({e}): tried again in {wait} s");
                    }
                    if matches!(e, s3::Error::Transport(_)) {
                        // likely the connection, not the file: let the health check say
                        return Round::Done;
                    }
                }
            }
        }
    }

    /// A queued copy may have waited hours. Check both inputs again; `put_file` also checks the file's stamp
    /// before and after sending. A later source change can only leave a copy under the old source's key.
    async fn copy_is_current(&self, row: &Row, want: &Wanted) -> bool {
        let Kind::Copy(tier) = row.kind else { return false };
        let Some(renditions) = self.renditions.clone() else { return false };
        let (item, version, path) = (want.item.clone(), want.version.clone(), want.path.clone());
        let current = self
            .db
            .read(move |conn| {
                let Ok(Some(copy)) = renditions.ledger.get(&item, &version, tier) else { return Ok(None) };
                Ok(super::current_copy(conn, &copy, &path))
            })
            .await;
        matches!(current, Ok(Some((key, stamp))) if key == row.key && stamp == want.stamp)
    }

    /// Covers first (small, and seen while browsing), then original songs, then playback copies, by key.
    fn next_pending(&self, now: i64) -> Option<(Row, Wanted)> {
        let known = self.known.lock().expect("the known objects' lock");
        for kind in [Kind::Cover, Kind::Song].into_iter().chain(Kind::COPIES).filter(|&k| self.manages(k)) {
            let mut rows = self.ledger.rows(kind).ok()?;
            rows.retain(|r| r.state == State::Pending && r.failures < MAX_FAILURES && r.next_try <= now);
            rows.sort_by(|a, b| a.key.cmp(&b.key));
            for row in rows {
                if let Some(want) = known.get(&row.key) {
                    return Some((row, want.clone()));
                }
            }
        }
        None
    }

    /// The whole bucket against the ledger: what it lacks is uploaded again, what it has already at the size the
    /// ledger waits for is adopted (nothing goes up twice after a ledger is lost), what it has that the ledger does
    /// not know is deleted after the grace time, and files that failed too often are tried again.
    pub async fn check_bucket(&self) -> Result<(), String> {
        let now = (self.clock)().timestamp();
        let listed: HashMap<String, u64> = self.s3.list_all("").await.map_err(|e| e.to_string())?.into_iter().map(|o| (o.key, o.size)).collect();
        let mut changes = Vec::new();
        let mut known_keys = std::collections::HashSet::new();
        let (mut adopted, mut missing) = (0, 0);
        for kind in Kind::ALL.into_iter().filter(|&k| self.manages(k)) {
            for row in self.ledger.rows(kind)? {
                known_keys.insert(row.key.clone());
                let there = listed.get(&row.key) == Some(&row.size);
                match row.state {
                    State::Pending if there => {
                        changes.push(Change::Adopt { key: row.key, at: now });
                        adopted += 1;
                    }
                    // a resized cover is uploaded again when a client asks for it
                    State::Uploaded if !there && kind == Kind::Resized => changes.push(Change::Forget { key: row.key }),
                    State::Uploaded if !there => {
                        changes.push(Change::Missing { key: row.key });
                        missing += 1;
                    }
                    State::Pending if row.failures > 0 => changes.push(Change::Missing { key: row.key }),
                    _ => {}
                }
            }
        }
        let mut strays = 0;
        for (key, size) in &listed {
            // the health object and the manifests are not the ledger's
            let Some(kind) = Kind::of_key(key) else { continue };
            if self.manages(kind) && !known_keys.contains(key) {
                changes.push(Change::Stray { key: key.clone(), kind, size: *size, since: now });
                strays += 1;
            }
        }
        self.ledger.apply(&changes)?;
        info!(objects = listed.len(), adopted, missing, unknown = strays, "R2 mirror: the bucket checked against the ledger");
        Ok(())
    }

    /// The day's manifest (`manifest.rs`): every song and cover in the bucket, with where it belongs; the oldest go
    /// past `manifest::KEEP`. One without a single file is not put up: it is a new server's, or one's that lost its library,
    /// and would take the place of the manifest the music is to be restored by.
    pub async fn put_manifest(&self) -> Result<(), String> {
        let day = (self.clock)().date_naive();
        let made = (self.clock)().to_rfc3339();
        let (db, ledger) = (self.db.clone(), self.ledger.clone());
        let known = self.known.lock().expect("the known objects' lock").clone();
        let body = tokio::task::spawn_blocking(move || super::manifest::make(&db, &ledger, &known, &made))
            .await
            .map_err(|_| "the manifest was not made".to_string())??;
        let Some(body) = body else {
            info!("R2 mirror: nothing of the library is in the bucket yet, so there is no manifest today; those there stay");
            return Ok(());
        };
        let headers = [("content-type".to_string(), "application/gzip".to_string()), ("cache-control".to_string(), "private, no-cache".to_string())];
        self.s3.put_bytes_with(&super::manifest::key(day), body.into(), &headers).await.map_err(|e| e.to_string())?;
        let mut kept: Vec<String> = self.s3.list_all(super::manifest::PREFIX).await.map_err(|e| e.to_string())?.into_iter().map(|o| o.key).collect();
        // the dates sort as the names do
        kept.sort();
        let surplus = kept.len().saturating_sub(super::manifest::KEEP);
        for old in &kept[..surplus] {
            self.s3.delete(old).await.map_err(|e| e.to_string())?;
        }
        info!(day = %day, "R2 mirror: the day's manifest is up");
        Ok(())
    }
}

/// The songs or pictures that have a row not `deleting`: still the library's (a `deleting` row of one of them is a
/// replaced version). A stray's item is empty, never live.
fn live_items(rows: &[Row]) -> std::collections::HashSet<&str> {
    rows.iter().filter(|r| r.state != State::Deleting && !r.item.is_empty()).map(|r| r.item.as_str()).collect()
}

/// Puts a resized cover up and notes it.
async fn put_resized(
    s3: &S3,
    ledger: &Ledger,
    key: &str,
    cover: &str,
    bytes: Vec<u8>,
    content_type: &str,
    now: DateTime<FixedOffset>,
) -> Result<(), s3::Error> {
    let size = bytes.len() as u64;
    let headers = [("content-type".to_string(), content_type.to_string()), ("cache-control".to_string(), CACHE_CONTROL.to_string())];
    s3.put_bytes_with(key, bytes.into(), &headers).await?;
    let day = now.date_naive().to_string();
    if let Err(e) = ledger.record_uploaded(key, Kind::Resized, cover, size, now.timestamp()).and_then(|()| ledger.add_day_bytes(&day, size)) {
        warn!("R2 mirror: {e}");
    }
    Ok(())
}

/// Uploads the resized covers clients were sent (`Mirror::offer_resized`), one at a time and at any hour: a few dozen
/// kilobytes each, and somebody is looking at them now. (Kept to the upload hours, which are at night, none ever went up.)
pub async fn resized_uploads(
    mut offered: tokio::sync::mpsc::Receiver<super::Resized>,
    s3: Arc<S3>,
    ledger: Arc<Ledger>,
    health: Arc<Health>,
    clock: Arc<dyn Fn() -> DateTime<FixedOffset> + Send + Sync>,
) {
    while let Some(resized) = offered.recv().await {
        if !health.ok() || !ledger.wants(&resized.key, &resized.cover) {
            continue;
        }
        match put_resized(&s3, &ledger, &resized.key, &resized.cover, resized.bytes, resized.content_type, clock()).await {
            Ok(()) => {}
            Err(e) if e.is_refusal() => health.down(&e),
            Err(e) => debug!("R2 mirror: a resized cover's upload failed ({e}): offered again when asked for"),
        }
    }
}

/// The health check, once a minute.
pub async fn health_loop(s3: Arc<S3>, health: Arc<Health>) {
    loop {
        tokio::time::sleep(HEALTH_EVERY).await;
        check_health(&s3, &health).await;
    }
}

/// Reads the health object (one class B request), writing it when it is not there.
pub async fn check_health(s3: &S3, health: &Health) {
    match s3.head(HEALTH_KEY).await {
        Ok(Some(_)) => health.up(),
        Ok(None) => match s3.put_bytes(HEALTH_KEY, HEALTH_BODY.into(), "text/plain").await {
            Ok(()) => health.up(),
            Err(e) => health.down(&e),
        },
        Err(e) => health.down(&e),
    }
}

/// The library's files and covers, as they are on disk now. Blocking.
pub fn wanted(db: &Db, data_folder: &Path) -> Result<HashMap<String, Wanted>, String> {
    let songs: Vec<(String, String, String, String, i64)> = db
        .read_blocking(|conn| {
            let mut statement =
                conn.prepare("SELECT m.id, m.path, m.suffix, l.path, l.id FROM media_file m JOIN library l ON l.id = m.library_id WHERE m.missing = 0")?;
            let rows = statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
            rows.collect()
        })
        .map_err(|e| format!("cannot read the library: {e}"))?;
    let covers: Vec<(String, String)> = db
        .read_blocking(|conn| {
            let mut statement = conn.prepare("SELECT a.hash, a.mime FROM artwork a WHERE EXISTS (SELECT 1 FROM item_artwork i WHERE i.hash = a.hash)")?;
            let rows = statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect()
        })
        .map_err(|e| format!("cannot read the covers: {e}"))?;
    // the pictures that are files in the library's folders (cover.jpg), for a restore
    type Places = (Vec<(i64, String)>, Vec<(String, String)>);
    let (libraries, pictures): Places = db
        .read_blocking(|conn| {
            let libraries = conn.prepare("SELECT id, path FROM library")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            let pictures = conn
                .prepare("SELECT DISTINCT hash, source_path FROM item_artwork WHERE source = 'folder' AND hash != '' AND source_path != ''")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            Ok((libraries, pictures))
        })
        .map_err(|e| format!("cannot read the covers' files: {e}"))?;
    // The pictures that are files of their own, in an album's folder or uploaded: the server keeps no copy of these. Only
    // while the file is the one the hash was taken of, as when the cover is shown (`media::original`).
    let own_files: Vec<(String, String, i64)> = db
        .read_blocking(|conn| {
            conn.prepare(
                "SELECT DISTINCT hash, source_path, ref_mtime FROM item_artwork WHERE source IN ('folder', 'upload') AND hash != '' AND source_path != ''",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
        })
        .map_err(|e| format!("cannot read the covers' own files: {e}"))?;
    let mut own: HashMap<String, PathBuf> = HashMap::new();
    for (hash, path, mtime) in own_files {
        let file = PathBuf::from(&path);
        if !own.contains_key(&hash) && is_image_file(&path) && std::fs::metadata(&file).is_ok_and(|meta| mtime == 0 || find::mtime(&meta) == mtime) {
            own.insert(hash, file);
        }
    }
    let mut picture_paths: HashMap<String, Vec<(i64, String)>> = HashMap::new();
    for (hash, source) in pictures {
        if let Some(place) = libraries.iter().find_map(|(id, root)| Some((*id, relative(Path::new(&source), Path::new(root))?))) {
            picture_paths.entry(hash).or_default().push(place);
        }
    }
    let mut wanted = HashMap::new();
    for (id, path, suffix, library, library_id) in songs {
        // ids name objects: Navidrome's are letters and digits; anything else stays home
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') || !inside_library(&path) {
            continue;
        }
        let file = Path::new(&library).join(&path);
        let Ok(stamp) = Stamp::of(&file) else { continue };
        let version = stamp.version();
        let content_type = crate::library::entities::content_type(&suffix.to_ascii_lowercase()).unwrap_or("application/octet-stream").to_string();
        let restore = relative(&file, Path::new(&library)).map(|path| vec![(library_id, path)]).unwrap_or_default();
        wanted.insert(format!("m/{id}/{version}"), Wanted { kind: Kind::Song, item: id, stamp, version, path: file, content_type, restore });
    }
    for (hash, mime) in covers {
        if hash.len() < 4 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let kept = artwork_file(data_folder, &hash, &mime);
        let Some((file, stamp)) = [Some(kept), own.remove(&hash)].into_iter().flatten().find_map(|file| Stamp::of(&file).ok().map(|stamp| (file, stamp)))
        else {
            continue;
        };
        let content_type = if mime.starts_with("image/") && mime.bytes().all(|b| b.is_ascii_graphic()) { mime } else { "application/octet-stream".into() };
        let restore = picture_paths.remove(&hash).unwrap_or_default();
        // the hash names the picture's content: its version
        wanted.insert(format!("a/{hash}"), Wanted { kind: Kind::Cover, item: hash.clone(), stamp, version: hash, path: file, content_type, restore });
    }
    Ok(wanted)
}

fn is_flac(file: &Path) -> bool {
    super::plays_as_lossless(file.extension().and_then(|suffix| suffix.to_str()).unwrap_or_default(), None)
}

/// The FLACs of more than 24 bits: they are played from their lossless copy, never as they are.
fn too_deep(db: &Db) -> Result<std::collections::HashSet<String>, String> {
    db.read_blocking(|conn| {
        conn.prepare("SELECT id, suffix FROM media_file WHERE bit_depth > 24")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, super::plays_as_lossless(&r.get::<_, String>(1)?, None))))?
            .filter_map(|row| row.map(|(id, flac)| flac.then_some(id)).transpose())
            .collect()
    })
    .map_err(|e| format!("cannot read the songs' bit depths: {e}"))
}

/// Join ready playback rows to the very same on-disk source versions selected for backup. Old rows may still be
/// ready until the playback worker's next reconciliation. Playback copies never have a restore destination.
/// `deep`: the songs of `too_deep`.
fn add_copies(renditions: &Renditions, deep: &std::collections::HashSet<String>, wanted: &mut HashMap<String, Wanted>) -> Result<(), String> {
    for row in renditions.ledger.all_renditions()? {
        let Some(source) = wanted.get(&format!("m/{}/{}", row.song_id, row.version)) else { continue };
        // clients are sent to the original itself (`library/stream.rs`): a second copy of it would only cost
        if row.tier == Tier::Lossless && is_flac(&source.path) && !deep.contains(&row.song_id) {
            continue;
        }
        let Some(path) = rendition_path(&renditions.dir, &row.song_id, &row.version, row.tier) else { continue };
        let Some((key, stamp)) = super::copy_object(&row, &path) else { continue };
        wanted.insert(
            key,
            Wanted {
                kind: Kind::Copy(row.tier),
                item: row.song_id,
                stamp,
                version: row.version,
                path,
                content_type: row.tier.content_type().to_string(),
                restore: Vec::new(),
            },
        );
    }
    Ok(())
}

/// A file's path inside a library's folder, `/` between its parts: none when it is not inside (or would leave it).
pub fn relative(file: &Path, root: &Path) -> Option<String> {
    let rest = file.strip_prefix(root).ok()?;
    let parts: Vec<&str> = rest
        .components()
        .map(|part| match part {
            std::path::Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect::<Option<_>>()?;
    (!parts.is_empty() && parts.iter().all(|part| !part.contains('/'))).then(|| parts.join("/"))
}
