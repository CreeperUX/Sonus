//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! The work Navidrome does on covers in the background (`core/artwork/worker.go`, `processor.go`, `resolve.go`, `gate.go`,
//! `prune.go`, `housekeeping.go`): takes the items of the queue (queue.rs) one after another, looks for the picture of each
//! (find.rs), asks Deezer about an artist without one, keeps what is in no file of its own (store.rs) and notes what came of
//! it (notes.rs). What fails is tried again, later each time; after half a day it is given up, and what was shown before
//! stays. Once an hour the items nobody queued are queued, once a day what nobody needs is cleared away.
//!
//! It runs only where Navidrome does not: two workers on one queue would do everything twice. Tables, files and rules are
//! Navidrome's, so either can go on where the other stopped. Different on purpose:
//!
//! - An item that is gone leaves the queue at once, not at the next day's clearing.
//! - While a library's folder is away nothing is looked for: nothing could be said of its items.
//! - While Deezer cannot be reached artists wait, however long: that is no failure of theirs. And no item is given up for its
//!   age alone, before it was tried a few times.
//! - A playlist whose albums' files cannot be read is tried again; it does not lose the cover it has.
//! - A playlist's picture that is only named by an address on the web is not fetched (`EnableM3UExternalAlbumArt`).
//! - No size is made ahead (`EnableArtworkPrecache`): the clients ask for others than Navidrome's own page did.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, TimeDelta, Utc};
use futures_util::StreamExt;
use rusqlite::{Connection, OptionalExtension};
use tracing::{debug, error, info, warn};

use super::find::{self, Next, Picture, Walk};
use super::notes::{self, Known, Note};
use super::queue::{self, Item};
use super::store::Store;
use super::{Kind, Outcome, Trace, describe, grid, hash, max_image_bytes};
use crate::config::LibraryOptions;
use crate::db::Db;
use crate::deezer::{Deezer, Failure};
use crate::library::query::Viewer;
use crate::scanner::metadata::{UNKNOWN_ARTIST, various_artists_id};
use crate::scanner::text;

/// `workerPollInterval`: how often an empty queue is looked at.
const POLL: Duration = Duration::from_secs(5);
/// `backoffBase`: the first wait after a failure; each further one is four times as long.
const FIRST_WAIT: f64 = 5.0;
/// `giveUpAfter`: how long after it was queued an item is given up; also the longest wait.
const GIVE_UP: TimeDelta = TimeDelta::hours(12);
/// An item is not given up before it failed this often.
const TRIES: u32 = 6;
/// How long an artist waits who was asked about while Deezer was away.
const AWAY_WAIT: TimeDelta = TimeDelta::minutes(5);
/// How long nothing is done after what was found could not be noted (a full disk): doubled each time, up to the longest.
const REST: Duration = Duration::from_secs(60);
const LONGEST_REST: Duration = Duration::from_secs(3600);
/// Looking for a cover that takes this long is worth a word in the log: a disk that hangs.
const SLOW: Duration = Duration::from_secs(600);
/// `pruneMinAge`: what was found within this time is not cleared away.
const FRESH: Duration = Duration::from_secs(3600);
/// How often what nobody queued is queued (`ArtworkEnqueueMissingSchedule`).
const RECHECK: Duration = Duration::from_secs(3600);

/// Artists are asked about outside, one at a time; everything else is in the files, and does not wait for them.
const FILES: Pool = Pool { kinds: &[Kind::Album, Kind::Playlist, Kind::Radio, Kind::Song], at_once: 2 };
const ARTISTS: Pool = Pool { kinds: &[Kind::Artist], at_once: 1 };

#[derive(Clone, Copy)]
struct Pool {
    kinds: &'static [Kind],
    at_once: usize,
}

pub struct Setup {
    pub db: Arc<Db>,
    pub options: Arc<LibraryOptions>,
    pub store: Store,
    /// Whom to ask for artists' pictures. None: nobody.
    pub deezer: Option<Arc<Deezer>>,
    /// Whether to stand back: a scan writes to the database all the time, and what it has not written yet is not found.
    pub paused: Box<dyn Fn() -> bool + Send + Sync>,
}

pub struct Worker {
    setup: Setup,
    breaker: Mutex<Breaker>,
    /// Held while a picture is put down and noted; the clearing takes it alone, so it finds no picture without its note.
    placing: RwLock<()>,
    /// Whether it was said that a library is away.
    away: AtomicBool,
}

/// What looking for an item's picture came to.
enum Looked {
    /// A picture, what it is known by, and its kind and size. `again`: something that comes before it could not be asked, so it
    /// is only for now.
    Found { picture: Picture, hash: String, known: Known, trace: Trace, again: Option<Again> },
    /// Everything was looked at, and there is none.
    None(Trace),
    /// Something could not be read or asked: nothing is certain.
    Failed(Trace, Again),
    /// There is no such item any more.
    Gone,
}

/// Why an item is looked for again.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Again {
    /// It was tried, and that failed.
    Failed,
    /// Nobody could be asked.
    Away,
}

/// What a pool did in one go.
#[derive(Debug, Default, Clone, Copy)]
struct Drained {
    /// Items that were settled or put off.
    done: usize,
    /// Items of which nothing could be noted.
    unwritten: usize,
}

impl Worker {
    pub fn new(setup: Setup) -> Arc<Worker> {
        Arc::new(Worker { setup, breaker: Mutex::default(), placing: RwLock::default(), away: AtomicBool::new(false) })
    }

    /// Works until the process ends.
    pub fn start(self: &Arc<Self>) {
        for (name, pool) in [("files", FILES), ("artists", ARTISTS)] {
            let worker = self.clone();
            for_ever(name, move || worker.clone().work_through(pool));
        }
        let worker = self.clone();
        for_ever("housekeeping", move || worker.clone().keep_house());
    }

    async fn work_through(self: Arc<Self>, pool: Pool) {
        let mut rest = REST;
        loop {
            let Drained { done, unwritten } = self.drain(&pool).await;
            if unwritten > 0 {
                warn!(minutes = rest.as_secs() / 60, "what was found of covers cannot be noted: nothing more is looked for in the meantime");
                tokio::time::sleep(rest).await;
                // (longer only when nothing at all could be noted, not for a single item's sake)
                rest = if done == 0 { (rest * 2).min(LONGEST_REST) } else { REST };
            } else if done == 0 {
                tokio::time::sleep(POLL).await;
            } else {
                rest = REST;
            }
        }
    }

    /// Works on what is due until nothing is; how many items that were. For a copy of a database (settle.rs).
    pub async fn drain_all(self: &Arc<Self>) -> usize {
        let mut done = 0;
        loop {
            let now = self.drain(&FILES).await.done + self.drain(&ARTISTS).await.done;
            if now == 0 {
                return done;
            }
            done += now;
        }
    }

    /// `drain`: works on some of the items that are due.
    async fn drain(self: &Arc<Self>, pool: &Pool) -> Drained {
        if self.stands_back(pool) {
            return Drained::default();
        }
        let (worker, kinds, count) = (self.clone(), pool.kinds, 16.max(4 * pool.at_once));
        let items = blocking(move || {
            let items = worker.setup.db.read_blocking(|conn| queue::next(conn, kinds, count, Utc::now())).map_err(|e| e.to_string())?;
            Ok(if items.is_empty() || worker.library_away()? { Vec::new() } else { items })
        });
        let items = match items.await {
            Ok(items) => items,
            Err(why) => {
                warn!(why, "the covers to be looked for could not be read");
                return Drained::default();
            }
        };
        let work = futures_util::stream::iter(items).map(|item| {
            let worker = self.clone();
            async move {
                if worker.stands_back(pool) {
                    return Drained::default();
                }
                let written = worker.work(item).await;
                Drained { done: usize::from(written), unwritten: usize::from(!written) }
            }
        });
        let all = |all: Drained, one: Drained| async move { Drained { done: all.done + one.done, unwritten: all.unwritten + one.unwritten } };
        work.buffer_unordered(pool.at_once).fold(Drained::default(), all).await
    }

    fn stands_back(&self, pool: &Pool) -> bool {
        (self.setup.paused)() || (pool.kinds == ARTISTS.kinds && self.breaker.lock().unwrap_or_else(|e| e.into_inner()).waits())
    }

    /// Whether the folder of a library is away. Said once, and once when it is back.
    fn library_away(&self) -> Result<bool, String> {
        let roots = |conn: &Connection| conn.prepare("SELECT path FROM library")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>();
        let roots = self.setup.db.read_blocking(roots).map_err(|e| e.to_string())?;
        let away = roots.iter().find_map(|root| find::away(root));
        let said = self.away.swap(away.is_some(), Ordering::Relaxed);
        match &away {
            Some(why) if !said => warn!(why, "no covers are looked for until it is back"),
            None if said => info!("the library's folder is back: covers are looked for again"),
            _ => {}
        }
        Ok(away.is_some())
    }

    /// One item, from the queue to its note. False: that could not be written; it stays in the queue as it is.
    async fn work(self: &Arc<Self>, item: Item) -> bool {
        let (kind, id) = (item.kind.prefix(), item.id.clone());
        let looked = {
            let mut looking = std::pin::pin!(self.look(&item));
            match tokio::time::timeout(SLOW, &mut looking).await {
                Ok(looked) => looked,
                Err(_) => {
                    warn!(kind, id, minutes = SLOW.as_secs() / 60, "a cover is still being looked for: does a disk not answer?");
                    looking.await
                }
            }
        };
        let worker = self.clone();
        match blocking(move || worker.settle(&item, looked)).await {
            Ok(()) => true,
            Err(why) => {
                warn!(kind, id, why, "what was found of a cover could not be noted: it is looked for again");
                false
            }
        }
    }

    // ------------------------------------------------------------ looking

    /// `resolve`: walks through the places the picture may be in, those outside in their turn.
    async fn look(self: &Arc<Self>, item: &Item) -> Looked {
        let failed = |mut trace: Trace, stage: &str, why: String| {
            trace.add(stage, Outcome::Error, why);
            Looked::Failed(trace, Again::Failed)
        };
        let (worker, kind, id) = (self.clone(), item.kind, item.id.clone());
        let loaded = blocking(move || {
            let options = &worker.setup.options;
            worker.setup.db.read_blocking(|conn| Ok(find::load(conn, &Viewer::everything(), options, kind, &id))).map_err(|e| e.to_string())
        });
        let mut item_ = match loaded.await {
            Ok(Ok(Ok(Some(found)))) => found,
            Ok(Ok(Ok(None))) => return Looked::Gone,
            Ok(Ok(Err(why))) => return failed(Trace::default(), "resolve", why.into()),
            Ok(Err(why)) => return failed(Trace::default(), "resolve", format!("{why:?}")),
            Err(why) => return failed(Trace::default(), "resolve", why),
        };
        let (mut walk, mut again) = (Walk::default(), None);
        loop {
            let options = self.setup.options.clone();
            let stepped = blocking(move || {
                let next = item_.next(&mut walk, &options);
                Ok((item_, walk, next))
            });
            let next;
            (item_, walk, next) = match stepped.await {
                Ok(stepped) => stepped,
                Err(why) => return failed(Trace::default(), "resolve", why),
            };
            match next {
                Next::Found(picture) => return self.found(picture, walk.trace, again).await,
                Next::Broken(stage, why) => return failed(walk.trace, stage, why),
                Next::Outside => match self.outside(&item_, &mut walk.trace).await {
                    Ok(Some(picture)) => return self.found(picture, walk.trace, again).await,
                    Ok(None) => {}
                    Err(why) => again = Some(why),
                },
                Next::Over if walk.unreadable => return Looked::Failed(walk.trace, Again::Failed),
                Next::Over if again.is_some() => return Looked::Failed(walk.trace, again.unwrap_or(Again::Failed)),
                Next::Over if item.kind == Kind::Playlist => return self.put_together(&item.id, walk.trace).await,
                Next::Over => return Looked::None(walk.trace),
            }
        }
    }

    /// A picture that was found, with what is to be noted of it.
    async fn found(self: &Arc<Self>, picture: Picture, mut trace: Trace, again: Option<Again>) -> Looked {
        let worker = self.clone();
        match blocking(move || worker.known(&picture).map(|(hash, known)| (picture, hash, known))).await {
            Ok((picture, hash, known)) => Looked::Found { picture, hash, known, trace, again },
            Err(why) => {
                trace.add("decode", Outcome::Error, why);
                Looked::Failed(trace, Again::Failed)
            }
        }
    }

    /// `fetchArtistImage`, `fetchAlbumImage`: asks outside, which is Deezer, about artists. Err: it did not say.
    async fn outside(&self, item: &find::Item, trace: &mut Trace) -> Result<Option<Picture>, Again> {
        const DEEZER: &str = "external:deezer";
        let artist = match item {
            find::Item::Artist(artist) => artist,
            find::Item::Album(_) => {
                trace.add("external", Outcome::Skipped, "no enabled agent provides album images");
                return Ok(None);
            }
            _ => return Ok(None),
        };
        // (names that stand for nobody would get somebody's picture)
        if artist.id == various_artists_id() {
            trace.add("external", Outcome::Skipped, "synthetic artist");
            return Ok(None);
        }
        let Some(deezer) = &self.setup.deezer else {
            trace.add("external", Outcome::Skipped, "no enabled agent provides artist images");
            return Ok(None);
        };
        if artist.name == UNKNOWN_ARTIST {
            trace.add("external", Outcome::Skipped, "synthetic artist");
            return Ok(None);
        }
        let breaker = || self.breaker.lock().unwrap_or_else(|e| e.into_inner());
        if !breaker().allows() {
            trace.add(DEEZER, Outcome::Error, "it is not asked now, after failures");
            return Err(Again::Away);
        }
        let asked = deezer.picture(&text::clear(&artist.name), max_image_bytes(&self.setup.options)).await;
        // (an answer about this artist is an answer, even if it is an error)
        breaker().record(match &asked {
            Err(Failure::Away(why)) => Err(why),
            _ => Ok(()),
        });
        match asked {
            Ok(Some((address, bytes))) => {
                trace.add(DEEZER, Outcome::Hit, address);
                Ok(Some(Picture { bytes, source: DEEZER, path: String::new(), mtime: 0 }))
            }
            Ok(None) => {
                trace.add(DEEZER, Outcome::Miss, "");
                Ok(None)
            }
            Err(Failure::Refused(why)) => {
                trace.add(DEEZER, Outcome::Error, why);
                Err(Again::Failed)
            }
            Err(Failure::Away(why)) => {
                trace.add(DEEZER, Outcome::Error, why);
                // (after several in a row it is not this artist's failure)
                Err(if breaker().open() { Again::Away } else { Again::Failed })
            }
        }
    }

    /// The end of `resolvePlaylist`: the covers of some of its albums, put together.
    async fn put_together(self: &Arc<Self>, playlist: &str, mut trace: Trace) -> Looked {
        let (worker, playlist) = (self.clone(), playlist.to_string());
        let made = blocking(move || {
            let sql = "SELECT song.album_id FROM playlist_tracks JOIN media_file song ON song.id = playlist_tracks.media_file_id \
                       WHERE playlist_tracks.playlist_id = ?1 GROUP BY song.album_id ORDER BY random() LIMIT ?2";
            let options = &worker.setup.options;
            let read = |conn: &Connection| {
                let albums = conn.prepare(sql)?.query_map((&playlist, grid::ALBUMS as i64), |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
                Ok(albums.iter().map(|album| find::local(conn, &Viewer::everything(), options, Kind::Album, album)).collect::<Vec<_>>())
            };
            let albums = worker.setup.db.read_blocking(read).map_err(|e| e.to_string())?;
            let (mut tiles, mut why) = (Vec::new(), None);
            for album in albums {
                match album {
                    Ok(Ok(Some(find::Local { picture: Some(picture), .. }))) => tiles.extend(grid::tile(&picture.bytes)),
                    Ok(Ok(Some(find::Local { broken: Some((find::AWAY, away)), .. }))) => why = Some(away),
                    Ok(Ok(Some(find::Local { unreadable: true, .. }))) => why = Some("an album's files cannot be read".into()),
                    Ok(Ok(Some(_))) => {}
                    Ok(Ok(None)) => why = Some("an album is gone".into()),
                    Ok(Err(odd)) => why = Some(odd.to_string()),
                    Err(e) => why = Some(format!("{e:?}")),
                }
            }
            match why {
                Some(why) if tiles.is_empty() => Err(format!("sampled album art failed: {why}")),
                _ => Ok(grid::assemble(&tiles)),
            }
        });
        match made.await {
            Ok(Some(bytes)) => self.found(Picture { bytes, source: "generated", path: String::new(), mtime: 0 }, trace, None).await,
            Ok(None) => Looked::None(trace),
            Err(why) => {
                trace.add("resolve", Outcome::Error, why);
                Looked::Failed(trace, Again::Failed)
            }
        }
    }

    // ------------------------------------------------------------ noting

    /// The rest of `acquire` and `process`: puts the picture down, notes what came of the item, and takes it off the queue or
    /// puts it off.
    fn settle(&self, item: &Item, looked: Looked) -> Result<(), String> {
        let (mut found, mut trace, mut end) = match looked {
            Looked::Gone => (None, Trace::default(), End::Done),
            Looked::None(trace) => (None, trace, End::Absent),
            Looked::Failed(trace, again) => (None, trace, End::Again(again)),
            Looked::Found { picture, hash, known, trace, again } => (Some((picture, hash, known)), trace, again.map_or(End::Done, End::Again)),
        };
        let _placing = self.placing.read().unwrap_or_else(|e| e.into_inner());
        if let Some((picture, hash, known)) = &found {
            // (a picture that is a file of its own stays there)
            if !["folder", "upload"].contains(&picture.source) {
                if let Err(e) = self.setup.store.write(hash, &known.mime, &picture.bytes) {
                    trace.add("store", Outcome::Error, format!("writing image store: {e}"));
                    (found, end) = (None, End::Again(Again::Failed));
                }
            }
        }
        let now = Utc::now();
        let written = self.setup.db.write_blocking(|tx| {
            if let Some((picture, hash, known)) = &found {
                notes::put_picture(tx, hash, known, picture.bytes.len())?;
                let trace = trace.encode(&picture.path);
                notes::put(tx, item.kind, &item.id, &Note { hash, source: picture.source, path: &picture.path, mtime: picture.mtime, trace: &trace })?;
            }
            match end {
                End::Done => queue::done(tx, item),
                End::Absent => {
                    notes::put(tx, item.kind, &item.id, &Note { trace: &trace.encode(""), ..Note::default() })?;
                    queue::done(tx, item)
                }
                End::Again(Again::Failed) => put_off(tx, item, &trace, found.is_none(), now),
                End::Again(Again::Away) => queue::wait(tx, item, now + AWAY_WAIT, &trace.encode("")),
            }
        });
        written.map_err(|e| e.to_string())?;
        debug!(kind = item.kind.prefix(), id = item.id, ?end, source = found.as_ref().map(|(picture, ..)| picture.source), "a cover was looked for");
        Ok(())
    }

    /// What a picture is known by, and its kind and size.
    fn known(&self, picture: &Picture) -> Result<(String, Known), String> {
        let hash = hash(&picture.bytes);
        let before = self.setup.db.read_blocking(|conn| notes::known(conn, &hash)).map_err(|e| e.to_string())?;
        // (one without a size was of a kind nobody knew: perhaps it is known now)
        if let Some(known) = before.filter(|known| known.width > 0) {
            return Ok((hash, known));
        }
        let known = match describe(&picture.bytes)? {
            Some(described) => Known { mime: described.mime.into(), width: described.width, height: described.height },
            // a file called a picture is most likely one of another kind; what comes from outside may be anything
            None if ["folder", "upload", "embedded"].contains(&picture.source) && !picture.bytes.is_empty() => {
                Known { mime: "application/octet-stream".into(), width: 0, height: 0 }
            }
            None => return Err("image: unknown format".into()),
        };
        Ok((hash, known))
    }

    // ------------------------------------------------------------ keeping house

    async fn keep_house(self: Arc<Self>) {
        let today = || chrono::Local::now().date_naive();
        let mut cleared = today();
        let worker = self.clone();
        if let Err(why) = blocking(move || worker.compare_settings()).await {
            error!(why, "the settings about covers could not be compared with those of before");
        }
        loop {
            // (both write to the database, which a scan does all the time)
            while (self.setup.paused)() {
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
            let worker = self.clone();
            if let Err(why) = blocking(move || worker.queue_missing()).await {
                error!(why, "the covers nobody looked for could not be queued");
            }
            if today() != cleared {
                cleared = today();
                let worker = self.clone();
                match blocking(move || worker.clear()).await {
                    Ok(true) => {}
                    Ok(false) => warn!("no picture is known, and there are some: none is cleared away"),
                    Err(why) => error!(why, "the covers nobody needs could not be cleared away"),
                }
            }
            tokio::time::sleep(RECHECK).await;
        }
    }

    /// `enqueueMissingAll`: queues what nobody did (a playlist made by hand in the database, an artist from before covers were
    /// noted). Artists first, who take the longest. Songs only when somebody looks at them.
    pub fn queue_missing(&self) -> Result<usize, String> {
        let kinds = [Kind::Artist, Kind::Album, Kind::Playlist, Kind::Radio];
        self.setup
            .db
            .write_blocking(|tx| kinds.into_iter().try_fold(0, |all, kind| Ok(all + queue::missing(tx, kind, queue::RECHECK)?)))
            .map_err(|e| e.to_string())
    }

    /// `prune`: forgets items that are gone and pictures no item has, and deletes the files nobody knows. False: not a single
    /// picture is known though there are files, which is another database's doing: nothing is deleted.
    pub fn clear(&self) -> Result<bool, String> {
        let _alone = self.placing.write().unwrap_or_else(|e| e.into_inner());
        let before = SystemTime::now() - FRESH;
        let cleared = self.setup.db.write_blocking(|tx| {
            let items = notes::purge_dangling(tx, "item_artwork")? + notes::purge_dangling(tx, "artwork_queue")?;
            Ok((items, notes::purge_orphans(tx, DateTime::from(before))?, notes::mimes(tx)?))
        });
        let (items, pictures, known) = cleared.map_err(|e| e.to_string())?;
        if known.is_empty() && self.setup.store.holds_any() {
            return Ok(false);
        }
        // a hash under another extension than its own is what is left of a kind that was corrected
        let keep = |hash: &str, extension: &str| known.get(hash).is_some_and(|mime| super::store::extension(mime) == extension);
        let swept = self.setup.store.sweep(before, &keep).map_err(|e| e.to_string())?;
        if swept.failed > 0 {
            warn!(files = swept.failed, "pictures nobody needs could not be deleted");
        }
        if items + pictures + swept.removed > 0 {
            info!(items, pictures, files = swept.removed, "covers nobody needs were cleared away");
        }
        Ok(true)
    }

    /// `ReconcileConfigFingerprint`: says when the settings about covers are others than those the covers were found by. Nothing
    /// is looked for again on its own.
    fn compare_settings(&self) -> Result<(), String> {
        let now = &self.setup.options.artwork_settings;
        let before = self.setup.db.read_blocking(applied_settings).map_err(|e| e.to_string())?;
        match before.as_deref() {
            None | Some("") => self.setup.db.write_blocking(|tx| apply_settings(tx, now)).map_err(|e| e.to_string()),
            Some(before) if before == now => Ok(()),
            Some(_) => {
                warn!(
                    "the settings about covers have changed: covers already found stay as they are; `sonus-server artwork-refresh --all` looks for all of them again"
                );
                Ok(())
            }
        }
    }
}

/// How an item came out.
#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    Done,
    /// It has no picture.
    Absent,
    /// It is looked for again: nothing was found, or perhaps not the best.
    Again(Again),
}

/// The rest of `process`: an item that failed is tried again later, or given up. What it showed before stays; one that never
/// had a picture is noted as having none (but not a song: it is asked about again when somebody looks at it).
fn put_off(tx: &Connection, item: &Item, trace: &Trace, failed: bool, now: DateTime<Utc>) -> rusqlite::Result<()> {
    let trace = trace.encode("");
    let at = now + wait(item.attempts, jitter());
    if at < item.enqueued_at + GIVE_UP || item.attempts + 1 < TRIES {
        return queue::later(tx, item, at, &trace);
    }
    if failed && item.kind != Kind::Song && !notes::has_picture(tx, item.kind, &item.id)? {
        notes::put(tx, item.kind, &item.id, &Note { trace: &trace, ..Note::default() })?;
    }
    notes::put_last_failure(tx, item.kind, &item.id, &trace)?;
    info!(kind = item.kind.prefix(), id = item.id, attempts = item.attempts + 1, "a cover is given up: what was shown before stays");
    queue::done(tx, item)
}

/// `backoffFor`: 5 s, 20 s, 80 s, … up to half a day, up to two fifths more or less.
fn wait(attempts: u32, jitter: f64) -> TimeDelta {
    let seconds = (FIRST_WAIT * 4f64.powi(attempts.min(20) as i32)).min(GIVE_UP.as_seconds_f64());
    TimeDelta::milliseconds((seconds * (1.0 + jitter) * 1000.0) as i64)
}

/// Between -0.4 and 0.4.
fn jitter() -> f64 {
    let mut bytes = [0u8; 4];
    // (without the system's random numbers all wait equally long)
    if getrandom::fill(&mut bytes).is_err() {
        return 0.0;
    }
    f64::from(u32::from_le_bytes(bytes)) / f64::from(u32::MAX) * 0.8 - 0.4
}

/// `ArtConfFingerprintPropertyKey`.
const SETTINGS: &str = "ArtConfFingerprint";

fn applied_settings(conn: &Connection) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM property WHERE id = ?1", [SETTINGS], |r| r.get(0)).optional()
}

/// `MarkConfigApplied`.
pub(super) fn apply_settings(conn: &Connection, fingerprint: &str) -> rusqlite::Result<()> {
    conn.execute("INSERT INTO property (id, value) VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET value = excluded.value", [SETTINGS, fingerprint])?;
    Ok(())
}

/// Runs something that never ends; should it end all the same (a panic), it is said, and it begins anew after a while.
fn for_ever<F: Future<Output = ()> + Send + 'static>(name: &'static str, begin: impl Fn() -> F + Send + 'static) {
    tokio::spawn(async move {
        loop {
            let ended = tokio::spawn(begin()).await;
            error!(name, error = ended.err().map(|e| e.to_string()), "the work on covers stopped: it begins again in a minute");
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
}

/// Work on a thread that may wait: files and the database.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "the task did not finish".to_string())?
}

/// `breaker`: after five failures in a row Deezer is asked once a minute only, until it has answered three times in a row (one
/// that turns most requests away still answers now and then).
#[derive(Debug, Default)]
struct Breaker {
    failures: u32,
    answers: u32,
    /// When it was last asked, once it is open.
    asked: Option<Instant>,
}

impl Breaker {
    const FAILURES: u32 = 5;
    const ANSWERS: u32 = 3;
    const PROBE: Duration = Duration::from_secs(60);

    fn open(&self) -> bool {
        self.failures >= Self::FAILURES
    }

    fn waits(&self) -> bool {
        self.open() && self.asked.is_some_and(|asked| asked.elapsed() < Self::PROBE)
    }

    fn allows(&mut self) -> bool {
        if self.waits() {
            return false;
        }
        if self.open() {
            self.asked = Some(Instant::now());
        }
        true
    }

    /// Err: it did not answer, and why.
    fn record(&mut self, answered: Result<(), &String>) {
        if let Err(why) = answered {
            self.answers = 0;
            self.failures += 1;
            if self.failures == Self::FAILURES {
                self.asked = Some(Instant::now());
                warn!(why, "Deezer cannot be reached: artists' pictures wait, and it is asked once a minute");
            }
        } else if !self.open() {
            self.failures = 0;
        } else {
            self.answers += 1;
            if self.answers == Self::ANSWERS {
                *self = Breaker::default();
                info!("Deezer answers again");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_wait_is_four_times_as_long() {
        let seconds = |attempts| wait(attempts, 0.0).num_seconds();
        assert_eq!([0, 1, 2, 3, 7, 8, 1000].map(seconds), [5, 20, 80, 320, 43200, 43200, 43200]);
        assert_eq!((wait(1, 0.4).num_seconds(), wait(1, -0.4).num_seconds()), (28, 12));
        for _ in 0..1000 {
            assert!((-0.4..=0.4).contains(&jitter()));
        }
    }

    #[test]
    fn five_failures_open_the_breaker_and_three_answers_close_it() {
        let mut breaker = Breaker::default();
        let away = "no answer".to_string();
        for _ in 0..4 {
            assert!(breaker.allows());
            breaker.record(Err(&away));
        }
        breaker.record(Ok(()));
        for _ in 0..5 {
            assert!(!breaker.waits() && breaker.allows(), "an answer in between counts from the start");
            breaker.record(Err(&away));
        }
        assert!(breaker.waits() && !breaker.allows());
        // a minute later one is asked, and only one
        let minute_ago = Instant::now().checked_sub(Breaker::PROBE);
        let Some(minute_ago) = minute_ago else { return };
        for answered in [true, true, false, true, true, true] {
            assert!(breaker.waits());
            breaker.asked = Some(minute_ago);
            assert!(!breaker.waits() && breaker.allows() && !breaker.allows());
            breaker.record(if answered { Ok(()) } else { Err(&away) });
        }
        assert!(!breaker.waits() && breaker.allows() && breaker.allows(), "closed after three in a row");
    }
}
