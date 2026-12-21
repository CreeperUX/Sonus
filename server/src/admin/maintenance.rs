//! Deleting missing files (`/sonus/v1/missing`, phase 6): Navidrome's `maintenanceService.deleteMissing`, written to
//! its tables as Navidrome writes them, so that either server reads back the same library.
//!
//! - `delete_missing`: the albums the files belong to (`getAffectedAlbumIDs`), the `media_file` rows deleted (only
//!   rows with `missing = 1`, ever), then the database tidied up step by step as `SQLStore.GC` does it (empty albums,
//!   artists and folders purged, artists whose albums are all missing marked missing, orphan annotations, bookmarks,
//!   tags and playlist tracks removed, the playlists that lost tracks renumbered and recounted, their covers queued).
//! - `refresh_stats`: what Navidrome then runs in the background: every artist's per-library counters
//!   (`artistRepository.RefreshStats(true)`), and each affected album recomputed from the tracks it has left and
//!   written back when it changed (`refreshAlbums`).
//!
//! Each statement Navidrome runs on its own runs here in a short `BEGIN IMMEDIATE` transaction of its own, or with the
//! statements that belong with it (one GC step, one playlist's clean-up, one album's write): the end state is Navidrome's.
//!
//! Deliberate differences from Navidrome, each with its reason:
//! - `ids` given but empty deletes nothing (Navidrome's service would take an empty list for "all of them"; its HTTP
//!   handler never passes one);
//! - an uploaded artist image is removed only when it is a plain file directly inside `<DataFolder>/artwork/artist`
//!   (Navidrome `os.Remove`s whatever path the stored name makes);
//!
//! Ported in part from Navidrome (GPL-3.0), © the Navidrome authors (`core/maintenance.go`, `persistence/persistence.go`,
//! `persistence/album_repository.go`, `persistence/artist_repository.go`, `persistence/folder_repository.go`,
//! `persistence/sql_annotations.go`, `persistence/sql_bookmarks.go`, `persistence/tag_repository.go`,
//! `persistence/playlist_repository.go`, `persistence/artwork_queue_repository.go`, `persistence/sql_base_repository.go`,
//! `persistence/sql_participations.go`, `persistence/sql_tags.go`, `model/album.go`, `model/mediafile.go`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path};
use std::time::Instant;

use chrono::{DateTime, FixedOffset, Local, NaiveDate, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params, params_from_iter};
use serde_json::Value;
use tracing::{debug, error, warn};

use crate::db::{Db, DbError};
use crate::gotime;
use crate::scanner::album::{Album, to_album};
use crate::scanner::config::ScannerConfig;
use crate::scanner::mappings::TagMappings;
use crate::scanner::metadata::{Artist, MediaFile, Participant, Participants, Tag, Tags};

/// What `delete_missing` did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Deleted {
    pub deleted: u64,
    pub album_ids: Vec<String>,
}

/// Ids bound per statement (Navidrome binds them all at once; chunks keep a long list under SQLite's variable limit).
const ID_CHUNK: usize = 500;
/// `refreshAlbums`' chunk size.
const ALBUM_CHUNK: usize = 100;
/// `RefreshStats`' batch size.
const ARTIST_BATCH: usize = 1000;

/// Go's `maintenanceService.deleteMissing` up to the GC: the affected album ids (`getAffectedAlbumIDs`), then the
/// delete of `media_file` rows with `missing = 1` (all of them when `ids` is None, else `missing = 1 AND id IN ids`)
/// in one write transaction, then Go's `SQLStore.GC` step by step (each step its own short transaction, as Go runs
/// them; Go stops at the first failing step and returns its error). The GC runs when nothing was deleted too, as in
/// Go: a request retried after a GC that failed half way finishes it.
///
/// `actor`: the admin asking, read again inside the delete's transaction (one demoted or deleted while the request ran
/// deletes nothing: `NotAdmin`); None for the server itself. Whoever asks, a scan begun and not ended refuses it, in
/// the same transaction (`ScanInProgress`).
pub fn delete_missing(db: &Db, ids: Option<&[String]>, data_folder: &Path, actor: Option<&str>) -> Result<Deleted, DeleteError> {
    if ids.is_some_and(<[String]>::is_empty) {
        return Ok(Deleted::default());
    }
    // Navidrome only warns when the affected albums cannot be found: the files are deleted all the same
    let album_ids = match db.read_blocking(|conn| affected_album_ids(conn, ids)) {
        Ok(found) => found,
        Err(e) => {
            warn!(error = %e, "Error tracking affected albums for refresh");
            Vec::new()
        }
    };
    enum Outcome {
        Deleted(u64),
        NotAdmin,
        Scanning,
    }
    let outcome = db
        .write_blocking_if(
            |tx| {
                if let Some(actor) = actor {
                    let admin: Option<bool> = tx.query_row("SELECT is_admin FROM user WHERE id = ?1", [actor], |r| r.get(0)).optional()?;
                    if admin != Some(true) {
                        return Ok(Outcome::NotAdmin);
                    }
                }
                // whoever asks (an admin, or one day the server itself): in the same write transaction as the delete,
                // so Go's ScanBegin (a write too) comes before or after it
                if scan_in_progress(tx)? {
                    return Ok(Outcome::Scanning);
                }
                delete_missing_rows(tx, ids).map(Outcome::Deleted)
            },
            |outcome| matches!(outcome, Outcome::Deleted(_)),
        )
        .inspect_err(|e| error!(error = %e, ?ids, "Error deleting missing tracks from DB"))?;
    let deleted = match outcome {
        Outcome::Deleted(deleted) => deleted,
        Outcome::NotAdmin => return Err(DeleteError::NotAdmin),
        Outcome::Scanning => return Err(DeleteError::ScanInProgress),
    };
    gc(db, data_folder).inspect_err(|e| error!(error = %e, "Error running GC after deleting missing tracks"))?;
    Ok(Deleted { deleted, album_ids })
}

/// Why `delete_missing` did not finish.
#[derive(Debug)]
pub enum DeleteError {
    /// The acting admin is no longer one (demoted or deleted while the request ran): nothing was deleted.
    NotAdmin,
    /// A scan began and has not ended (`scan_in_progress`): nothing was deleted.
    ScanInProgress,
    Db(DbError),
}

impl From<DbError> for DeleteError {
    fn from(e: DbError) -> Self {
        DeleteError::Db(e)
    }
}

impl std::fmt::Display for DeleteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeleteError::NotAdmin => write!(f, "the acting admin is no longer an admin"),
            DeleteError::ScanInProgress => write!(f, "a scan began and has not ended"),
            DeleteError::Db(e) => write!(f, "{e}"),
        }
    }
}

/// Navidrome's `libraryRepository.ScanInProgress`: a library whose `last_scan_started_at` is not Go's zero time, as
/// go-sqlite3 writes it. `ScanBegin` sets it, `ScanEnd` sets it back to zero: so a scan running now, or one
/// interrupted (a restart, a failure before its end), which Go resumes at its next start. A never-scanned library's
/// column default (`0000-00-00 00:00:00`) counts too, as for Go. The stored text is compared with Go's zero time as
/// go-sqlite3 writes it (`gotime::ZERO`, which the Rust scanner's `ScanEnd` writes too), as Go binds `time.Time{}`.
pub fn scan_in_progress(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS (SELECT 1 FROM library WHERE last_scan_started_at != ?1)", [gotime::ZERO], |r| r.get(0))
}

/// Go's `refreshStatsAsync` body (run by the caller in the background, as Go does): `artist.RefreshStats(true)`,
/// then `refreshAlbums(album_ids)`. Errors are logged with `tracing`, never returned (Go only logs them). `mappings`:
/// Navidrome's tag mappings as its config has them (`model.AlbumLevelTags()` reads `conf.Server.Tags`).
pub fn refresh_stats(db: &Db, album_ids: &[String], mappings: &TagMappings) {
    match refresh_artist_stats(db) {
        Ok(_) => debug!("Successfully refreshed artist stats after deleting missing files"),
        Err(e) => error!(error = %e, "Error refreshing artist stats after deleting missing files"),
    }
    if !album_ids.is_empty() {
        match refresh_albums(db, album_ids, mappings) {
            Ok(()) => debug!(count = album_ids.len(), "Successfully refreshed album stats after deleting missing files"),
            Err(e) => error!(error = %e, "Error refreshing album stats after deleting missing files"),
        }
    }
}

// ------------------------------------------------------------ delete

/// `getAffectedAlbumIDs`: the distinct, non-empty album ids of the missing files to be deleted.
fn affected_album_ids(conn: &Connection, ids: Option<&[String]>) -> rusqlite::Result<Vec<String>> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    let mut take = |album_id: String| {
        if !album_id.is_empty() && seen.insert(album_id.clone()) {
            found.push(album_id);
        }
    };
    match ids {
        None => {
            let mut stmt = conn.prepare("SELECT DISTINCT album_id FROM media_file WHERE missing = 1")?;
            for album_id in stmt.query_map([], |row| row.get::<_, String>(0))? {
                take(album_id?);
            }
        }
        Some(ids) => {
            for chunk in ids.chunks(ID_CHUNK) {
                let sql = format!("SELECT DISTINCT album_id FROM media_file WHERE missing = 1 AND media_file.id IN ({})", placeholders(chunk.len()));
                let mut stmt = conn.prepare(&sql)?;
                for album_id in stmt.query_map(params_from_iter(chunk), |row| row.get::<_, String>(0))? {
                    take(album_id?);
                }
            }
        }
    }
    Ok(found)
}

/// `DeleteAllMissing` / `DeleteMissing`: only rows marked missing, whatever the ids name (the scanner's
/// `Scanner.PurgeMissing` deletes them all, as Go's phase 2 does).
pub(crate) fn delete_missing_rows(tx: &Transaction, ids: Option<&[String]>) -> rusqlite::Result<u64> {
    match ids {
        None => Ok(tx.execute("DELETE FROM media_file WHERE missing = 1", [])? as u64),
        Some(ids) => {
            let mut deleted = 0;
            for chunk in ids.chunks(ID_CHUNK) {
                let sql = format!("DELETE FROM media_file WHERE (missing = 1 AND id IN ({}))", placeholders(chunk.len()));
                deleted += tx.execute(&sql, params_from_iter(chunk))? as u64;
            }
            Ok(deleted)
        }
    }
}

// ------------------------------------------------------------ GC

/// Where the GC runs its statements: the server's pool, each `write` its own `BEGIN IMMEDIATE` transaction; or a
/// scan's one transaction, every `write` inside it (`scanner::write::InOne`).
pub trait Store {
    fn read<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T, DbError>;
    fn write<T>(&self, f: impl FnOnce(&Transaction) -> rusqlite::Result<T>) -> Result<T, DbError>;
}

impl Store for Db {
    fn read<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T, DbError> {
        self.read_blocking(f)
    }

    fn write<T>(&self, f: impl FnOnce(&Transaction) -> rusqlite::Result<T>) -> Result<T, DbError> {
        self.write_blocking(f)
    }
}

/// What the GC removed: rows deleted per step, and the playlists that lost tracks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GcCounts {
    pub albums: usize,
    pub artists: usize,
    pub folders: usize,
    pub annotations: usize,
    pub bookmarks: usize,
    pub tags: usize,
    pub playlists: usize,
}

/// `SQLStore.GC` without library scoping, in its order; the first failing step ends it.
fn gc(db: &Db, data_folder: &Path) -> Result<(), DbError> {
    gc_with(db, &mut |filename| remove_artist_image(data_folder, filename)).map(|_| ())
}

/// `SQLStore.GC` in its order, each step its own transaction; the first failing step ends it. `artist_image` gets the
/// uploaded image of each artist purged, once its row is gone: the server removes the file, a scan into a copy only
/// lists it. (Go's scanner runs the same steps inside one transaction: the scan's store gives every step that one.)
pub fn gc_with<S: Store>(store: &S, artist_image: &mut dyn FnMut(&str)) -> Result<GcCounts, DbError> {
    let albums =
        step("purge empty albums", || store.write(|tx| tx.execute("DELETE FROM album WHERE id not in (select distinct(album_id) from media_file)", [])))?;
    let (images, artists) = step("purge empty artists", || store.write(purge_empty_artists))?;
    if !images.is_empty() {
        debug!(total_images = images.len(), "Cleaning up artist images");
        for filename in &images {
            artist_image(filename);
        }
    }
    step("mark missing artists", || store.write(|tx| exec(tx, MARK_MISSING_ARTISTS)))?;
    let folders = step("purge empty folders", || store.write(|tx| tx.execute(PURGE_EMPTY_FOLDERS, [])))?;
    let mut annotations = 0;
    for table in ["album", "artist", "media_file", "playlist"] {
        annotations += step(&format!("clean {table} annotations"), || {
            store.write(|tx| tx.execute(&format!("DELETE FROM annotation WHERE item_type = ?1 AND item_id not in (select id from {table})"), [table]))
        })?;
    }
    let bookmarks = step("clean media file bookmarks", || {
        store.write(|tx| tx.execute("DELETE FROM bookmark WHERE item_type = ?1 AND item_id not in (select id from media_file)", ["media_file"]))
    })?;
    let tags = step("purge non used tags", || store.write(|tx| tx.execute(PURGE_UNUSED_TAGS, [])))?;
    let playlists = step("remove orphan playlist tracks", || remove_orphan_playlist_tracks(store))?;
    Ok(GcCounts { albums, artists, folders, annotations, bookmarks, tags, playlists })
}

/// One GC step, timed and logged as Navidrome's `trace` does.
fn step<T>(name: &str, f: impl FnOnce() -> Result<T, DbError>) -> Result<T, DbError> {
    let start = Instant::now();
    let result = f();
    match &result {
        Ok(_) => debug!(elapsed = ?start.elapsed(), "GC: {name}"),
        Err(e) => error!(elapsed = ?start.elapsed(), error = %e, "GC: {name}"),
    }
    result
}

fn exec(tx: &Transaction, sql: &str) -> rusqlite::Result<()> {
    tx.execute(sql, []).map(|_| ())
}

/// `artistRepository.markMissing`.
const MARK_MISSING_ARTISTS: &str = "
with artists_with_non_missing_albums as (
    select distinct aa.artist_id
    from album_artists aa
    join album a on aa.album_id = a.id
    where a.missing = false
)
update artist
set missing = (artist.id not in (select artist_id from artists_with_non_missing_albums))";

/// `folderRepository.purgeEmpty` (squirrel's `Eq` binds 0, 0 and '[]').
const PURGE_EMPTY_FOLDERS: &str = "DELETE FROM folder WHERE (num_audio_files = 0 AND num_playlists = 0 AND image_files = '[]' AND id not in (select parent_id from folder) \
                                   AND id not in (select folder_id from media_file))";

/// `tagRepository.purgeUnused`.
const PURGE_UNUSED_TAGS: &str = "DELETE FROM tag WHERE
	id not in (select jt.value
	from album left join json_tree(album.tags, '$') as jt
	where atom is not null
	  and key = 'id'
	UNION
	select jt.value
	from media_file left join json_tree(media_file.tags, '$') as jt
	where atom is not null
	  and key = 'id')";

/// `artistRepository.purgeEmpty`: the artists no album credits any more, deleted; their uploaded images' names, for
/// the files to be removed once the rows are gone, and how many were deleted.
fn purge_empty_artists(tx: &Transaction) -> rusqlite::Result<(Vec<String>, usize)> {
    const ORPHAN: &str = "id not in (select artist_id from album_artists)";
    let images: Vec<String> = tx
        .prepare(&format!("SELECT uploaded_image FROM artist WHERE {ORPHAN} AND uploaded_image != ''"))?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let purged = tx.execute(&format!("DELETE FROM artist WHERE {ORPHAN}"), [])?;
    if purged > 0 {
        debug!(total_deleted = purged, "Purged empty artists");
    }
    Ok((images, purged))
}

/// Best-effort removal of a purged artist's uploaded image, `model.UploadedImagePath(consts.EntityArtist, filename)`:
/// `<DataFolder>/artwork/artist/<filename>`. The name comes from the database, so only a plain file directly inside
/// that folder is removed (no `..`, no separators, no link pointing elsewhere); anything else is left and logged.
pub(crate) fn remove_artist_image(data_folder: &Path, filename: &str) {
    let folder = data_folder.join("artwork").join("artist");
    if !is_plain_file_name(filename) {
        warn!(filename, "Not removing an artist image whose name is not a plain file name");
        return;
    }
    let folder = match fs::canonicalize(&folder) {
        Ok(folder) => folder,
        Err(e) if e.kind() == ErrorKind::NotFound => return,
        Err(e) => {
            warn!(path = %folder.display(), error = %e, "Failed to remove artist image during GC");
            return;
        }
    };
    let path = folder.join(filename);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_file() => {}
        Ok(_) => {
            warn!(path = %path.display(), "Not removing an artist image that is not a plain file");
            return;
        }
        Err(e) if e.kind() == ErrorKind::NotFound => return,
        Err(e) => {
            warn!(path = %path.display(), error = %e, "Failed to remove artist image during GC");
            return;
        }
    }
    match fs::canonicalize(&path) {
        Ok(real) if real.parent() == Some(folder.as_path()) => {}
        _ => {
            warn!(path = %path.display(), "Not removing an artist image that is not inside the artist images folder");
            return;
        }
    }
    match fs::remove_file(&path) {
        Err(e) if e.kind() != ErrorKind::NotFound => warn!(path = %path.display(), error = %e, "Failed to remove artist image during GC"),
        _ => {}
    }
}

/// One normal path component, the name itself: no separators of either kind, no `.`/`..`, no drive or stream colon.
fn is_plain_file_name(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0', ':']) {
        return false;
    }
    let mut parts = Path::new(name).components();
    matches!((parts.next(), parts.next()), (Some(Component::Normal(part)), None) if part == name)
}

/// `playlistRepository.removeOrphans`: each playlist that holds tracks no longer in `media_file` loses them, is
/// renumbered, has its cover queued and its counters refreshed (one transaction per playlist; Navidrome stops at the
/// first playlist that fails, keeping the ones done before it). How many playlists lost tracks.
fn remove_orphan_playlist_tracks<S: Store>(store: &S) -> Result<usize, DbError> {
    let playlists: Vec<(String, String)> = store.read(|conn| {
        conn.prepare(
            "SELECT playlist_tracks.playlist_id AS id, p.name FROM playlist_tracks JOIN playlist p ON playlist_tracks.playlist_id = p.id \
             LEFT JOIN media_file mf ON playlist_tracks.media_file_id = mf.id WHERE mf.id IS NULL GROUP BY playlist_tracks.playlist_id",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
    })?;
    let count = playlists.len();
    for (id, name) in playlists {
        debug!(id, name, "Cleaning-up orphan tracks from playlist");
        store.write(|tx| {
            let deleted = tx.execute("DELETE FROM playlist_tracks WHERE (media_file_id not in (select id from media_file) AND playlist_id = ?1)", [&id])?;
            if deleted == 0 {
                return Err(failure(format!("deleting orphan tracks from playlist {name}: none deleted")));
            }
            debug!(id, name, deleted, "Deleted tracks, now reordering");
            renumber(tx, &id)
        })?;
    }
    Ok(count)
}

/// `playlistRepository.renumber`: positions 1, 2, … in their order (through negative numbers, so no two rows share
/// one on the way), the cover queued, the counters refreshed.
fn renumber(tx: &Transaction, id: &str) -> rusqlite::Result<()> {
    tx.execute("UPDATE playlist_tracks SET id = -id WHERE playlist_id = ?1 AND id > 0", [id])?;
    tx.execute(
        "WITH new_ids AS (
			SELECT rowid as rid, ROW_NUMBER() OVER (ORDER BY id DESC) as new_id
			FROM playlist_tracks WHERE playlist_id = ?1
		)
		UPDATE playlist_tracks SET id = new_ids.new_id
		FROM new_ids
		WHERE playlist_tracks.rowid = new_ids.rid AND playlist_tracks.playlist_id = ?1",
        [id],
    )?;
    // Navidrome only warns when the cover cannot be queued
    if let Err(e) = enqueue_cover(tx, id) {
        warn!(id, error = %e, "could not enqueue playlist artwork after content change");
    }
    refresh_counters(tx, id)
}

/// `enqueueCoverRebuild` (`artworkQueueRepository.Enqueue` of the playlist's primary image at scan priority).
fn enqueue_cover(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    let now = gotime::now_local();
    conn.execute(
        "INSERT INTO artwork_queue (item_kind, item_id, image_type, priority, attempts, retry_at, enqueued_at) VALUES ('pl', ?1, 'primary', 50, 0, ?2, ?2) \
         ON CONFLICT (item_kind, item_id, image_type) DO UPDATE SET priority = MAX(priority, excluded.priority), retry_at = excluded.retry_at, \
         attempts = 0, enqueued_at = excluded.enqueued_at, trace = '[]'",
        params![id, now],
    )?;
    Ok(())
}

/// `refreshCounters`: the playlist's length, size and number of songs from its tracks (Navidrome reads the sums into
/// float32s and writes those).
fn refresh_counters(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    let (duration, size, count): (f64, f64, f64) = conn.query_row(
        "SELECT coalesce(sum(duration), 0), coalesce(sum(size), 0), count(*) FROM media_file JOIN playlist_tracks f ON f.media_file_id = media_file.id WHERE playlist_id = ?1",
        [id],
        |row| Ok((float_of(row, 0)?, float_of(row, 1)?, float_of(row, 2)?)),
    )?;
    let f32_ = |x: f64| f64::from(x as f32);
    conn.execute(
        "UPDATE playlist SET duration = ?1, size = ?2, song_count = ?3, updated_at = ?4 WHERE id = ?5",
        params![f32_(duration), f32_(size), f32_(count), gotime::now_local(), id],
    )?;
    Ok(())
}

fn float_of(row: &Row, idx: usize) -> rusqlite::Result<f64> {
    Ok(match row.get_ref(idx)? {
        rusqlite::types::ValueRef::Integer(i) => i as f64,
        rusqlite::types::ValueRef::Real(f) => f,
        _ => 0.0,
    })
}

// ------------------------------------------------------------ artist stats

/// `artistRepository.RefreshStats(true)`: every artist's per-library counters, in batches of 1000; then the
/// `library_artist` rows left without content removed and the artists left without any marked missing (failures of
/// those two only warned of, as Navidrome does). Each statement its own transaction, as Navidrome runs them.
fn refresh_artist_stats(db: &Db) -> Result<u64, DbError> {
    let ids: Vec<String> =
        db.read_blocking(|conn| conn.prepare("SELECT DISTINCT id FROM artist WHERE id <> ''")?.query_map([], |row| row.get(0))?.collect())?;
    debug!(count = ids.len(), "RefreshStats: Refreshing all artists.");
    if ids.is_empty() {
        debug!("RefreshStats: No artists to update.");
        return Ok(0);
    }
    let mut total = 0u64;
    for (number, batch) in ids.chunks(ARTIST_BATCH).enumerate() {
        let sql = ARTIST_STATS.replacen("ROLE_IDS_PLACEHOLDER", &placeholders(batch.len()), 4);
        // the batch's ids once for each of the four IN clauses
        let args = (0..4).flat_map(|_| batch.iter());
        total += db.write_blocking(|tx| tx.execute(&sql, params_from_iter(args))).inspect_err(|e| {
            error!(batch = number + 1, error = %e, "executing batch update for artist stats");
        })? as u64;
    }
    match db.write_blocking(|tx| tx.execute("DELETE FROM library_artist WHERE stats = '{}'", [])) {
        Err(e) => warn!(error = %e, "Failed to cleanup empty library_artist entries"),
        Ok(cleaned) => {
            if cleaned > 0 {
                debug!(rows_deleted = cleaned, "Cleaned up empty library_artist entries");
            }
            // a full refresh always reconciles the orphans (Navidrome: `cleanupRows > 0 || allArtists`)
            if let Err(e) = db.write_blocking(|tx| {
                exec(
                    tx,
                    "update artist set missing = true where missing = false and not exists (select 1 from library_artist where library_artist.artist_id = artist.id)",
                )
            }) {
                warn!(error = %e, "Failed to mark orphaned artists missing after library_artist cleanup");
            }
        }
    }
    debug!(total_artists_processed = ids.len(), total_db_rows_affected = total, "RefreshStats: Successfully updated stats.");
    Ok(total)
}

/// `RefreshStats`' batch update, as Navidrome writes it.
const ARTIST_STATS: &str = "
    WITH artist_role_counters AS (
        SELECT mfa.artist_id,
               mf.library_id,
               mfa.role,
               count(DISTINCT mf.album_id) AS album_count,
               count(DISTINCT mf.id) AS count,
               sum(mf.size) AS size
        FROM media_file_artists mfa
        JOIN media_file mf ON mfa.media_file_id = mf.id
        WHERE mfa.artist_id IN (ROLE_IDS_PLACEHOLDER) -- Will replace with actual placeholders
        GROUP BY mfa.artist_id, mf.library_id, mfa.role
    ),
    artist_total_counters AS (
        SELECT mfa.artist_id,
               mf.library_id,
               'total' AS role,
               count(DISTINCT mf.album_id) AS album_count,
               count(DISTINCT mf.id) AS count,
               sum(mf.size) AS size
        FROM media_file_artists mfa
        JOIN media_file mf ON mfa.media_file_id = mf.id
        WHERE mfa.artist_id IN (ROLE_IDS_PLACEHOLDER) -- Will replace with actual placeholders
        GROUP BY mfa.artist_id, mf.library_id
    ),
    artist_participant_counter AS (
        SELECT mfa.artist_id,
               mf.library_id,
               'maincredit' AS role,
               count(DISTINCT mf.album_id) AS album_count,
               count(DISTINCT mf.id) AS count,
               sum(mf.size) AS size
        FROM media_file_artists mfa
        JOIN media_file mf ON mfa.media_file_id = mf.id
        WHERE mfa.artist_id IN (ROLE_IDS_PLACEHOLDER) -- Will replace with actual placeholders
        AND mfa.role IN ('albumartist', 'artist')
        GROUP BY mfa.artist_id, mf.library_id
    ),
    combined_counters AS (
        SELECT artist_id, library_id, role, album_count, count, size FROM artist_role_counters
        UNION ALL
        SELECT artist_id, library_id, role, album_count, count, size FROM artist_total_counters
        UNION ALL
        SELECT artist_id, library_id, role, album_count, count, size FROM artist_participant_counter
    ),
    library_artist_counters AS (
        SELECT artist_id,
               library_id,
               json_group_object(
                       role,
                       json_object('a', album_count, 'm', count, 's', size)
               ) AS counters
        FROM combined_counters
        GROUP BY artist_id, library_id
    )
    UPDATE library_artist
    SET stats = coalesce((SELECT counters FROM library_artist_counters lac
                         WHERE lac.artist_id = library_artist.artist_id
                         AND lac.library_id = library_artist.library_id), '{}')
    WHERE library_artist.artist_id IN (ROLE_IDS_PLACEHOLDER)";

// ------------------------------------------------------------ albums

/// `refreshAlbums`: chunks of 100; Navidrome stops at the first chunk that cannot be loaded.
fn refresh_albums(db: &Db, album_ids: &[String], mappings: &TagMappings) -> Result<(), DbError> {
    debug!(count = album_ids.len(), "Refreshing albums");
    for chunk in album_ids.chunks(ALBUM_CHUNK) {
        refresh_album_chunk(db, chunk, mappings).inspect_err(|e| error!(error = %e, "refreshing album chunk"))?;
    }
    debug!(count = album_ids.len(), "Successfully refreshed albums");
    Ok(())
}

/// `refreshAlbumChunk`: each album recomputed from all its tracks (`MediaFiles.ToAlbum`), and written back
/// (`albumRepository.Put`) when `Album.Equals` says it changed; an album that cannot be written is logged and the next
/// one goes on.
fn refresh_album_chunk(db: &Db, ids: &[String], mappings: &TagMappings) -> Result<(), DbError> {
    let (albums, tracks) = db.read_blocking(|conn| Ok((load_albums(conn, ids)?, load_tracks(conn, ids)?)))?;
    let mut by_album: HashMap<&str, Vec<&StoredTrack>> = HashMap::new();
    for track in &tracks {
        by_album.entry(track.file.album_id.as_str()).or_default().push(track);
    }
    for old in &albums {
        let Some(group) = by_album.get(old.id.as_str()) else {
            debug!(album_id = old.id, "Skipping album with no tracks");
            continue;
        };
        let files: Vec<MediaFile> = group.iter().map(|t| t.file.clone()).collect();
        let Some(new) = to_album(&files, |tag| mappings.is_album_level_tag(tag)) else { continue };
        let (created_at, updated_at) = album_times(group);
        if old.equals(&new, created_at, updated_at) {
            continue;
        }
        match db.write_blocking(|tx| put_album(tx, &new, &old.created_at_as_written())) {
            Ok(()) => debug!(album_id = old.id, name = new.name, "Refreshed album"),
            Err(e) => error!(album_id = old.id, error = %e, "Error updating album during refresh"),
        }
    }
    Ok(())
}

/// Navidrome's tag mappings without any config (its defaults): for tests, and when the config cannot be read.
pub fn default_mappings() -> TagMappings {
    TagMappings::from_config(&ScannerConfig::default())
}

/// An album row as `albumRepository.GetAll` loads it: the fields `Album.Equals` hashes, plus `created_at`.
#[derive(Debug, Clone)]
struct StoredAlbum {
    id: String,
    library_id: i64,
    name: String,
    embed_art_path: String,
    album_artist_id: String,
    album_artist: String,
    max_year: i64,
    min_year: i64,
    date: String,
    max_original_year: i64,
    min_original_year: i64,
    original_date: String,
    release_date: String,
    compilation: bool,
    comment: String,
    song_count: i64,
    /// float32, as the model holds it
    duration: f32,
    size: i64,
    /// None: a nil map (an empty or `null` column)
    discs: Option<BTreeMap<i64, String>>,
    sort_album_name: String,
    sort_album_artist_name: String,
    order_album_name: String,
    order_album_artist_name: String,
    catalog_num: String,
    mbz_album_id: String,
    mbz_album_artist_id: String,
    mbz_album_type: String,
    mbz_album_comment: String,
    mbz_release_group_id: String,
    /// None: a nil slice
    folder_ids: Option<HashSet<String>>,
    explicit_status: String,
    rg_album_gain: Option<f64>,
    rg_album_peak: Option<f64>,
    missing: bool,
    created_at: Option<GoTime>,
    updated_at: Option<GoTime>,
}

const ALBUM_COLUMNS: &str = "id, library_id, name, embed_art_path, album_artist_id, album_artist, max_year, min_year, date, max_original_year, \
                             min_original_year, original_date, release_date, compilation, comment, song_count, duration, size, discs, sort_album_name, \
                             sort_album_artist_name, order_album_name, order_album_artist_name, catalog_num, mbz_album_id, mbz_album_artist_id, \
                             mbz_album_type, mbz_album_comment, mbz_release_group_id, folder_ids, explicit_status, rg_album_gain, rg_album_peak, missing, \
                             created_at, updated_at, tags, participants";

fn load_albums(conn: &Connection, ids: &[String]) -> rusqlite::Result<Vec<StoredAlbum>> {
    let sql = format!("SELECT {ALBUM_COLUMNS} FROM album WHERE album.id IN ({})", placeholders(ids.len()));
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(ids))?;
    let mut albums = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let parse = |what: &str, e: String| failure(format!("parsing album {id} {what} from db: {e}"));
        let discs: String = text(row, 18)?;
        let folder_ids: String = text(row, 29)?;
        let tags: String = text(row, 36)?;
        let participants: String = text(row, 37)?;
        // `dbAlbum.PostScan`: a column that does not parse fails the whole load, as Navidrome's does
        parse_participants(&participants).map_err(|e| parse("participants", e))?;
        if !tags.is_empty() {
            parse_tags(&tags).map_err(|e| parse("tags", e))?;
        }
        albums.push(StoredAlbum {
            library_id: row.get(1)?,
            name: text(row, 2)?,
            embed_art_path: text(row, 3)?,
            album_artist_id: text(row, 4)?,
            album_artist: text(row, 5)?,
            max_year: row.get(6)?,
            min_year: row.get(7)?,
            date: text(row, 8)?,
            max_original_year: row.get(9)?,
            min_original_year: row.get(10)?,
            original_date: text(row, 11)?,
            release_date: text(row, 12)?,
            compilation: row.get(13)?,
            comment: text(row, 14)?,
            song_count: row.get(15)?,
            duration: row.get::<_, f64>(16)? as f32,
            size: row.get(17)?,
            discs: if discs.is_empty() { None } else { parse_discs(&discs).map_err(|e| parse("discs", e))? },
            sort_album_name: text(row, 19)?,
            sort_album_artist_name: text(row, 20)?,
            order_album_name: text(row, 21)?,
            order_album_artist_name: text(row, 22)?,
            catalog_num: text(row, 23)?,
            mbz_album_id: text(row, 24)?,
            mbz_album_artist_id: text(row, 25)?,
            mbz_album_type: text(row, 26)?,
            mbz_album_comment: text(row, 27)?,
            mbz_release_group_id: text(row, 28)?,
            folder_ids: if folder_ids.is_empty() { None } else { parse_folder_ids(&folder_ids).map_err(|e| parse("folder_ids", e))? },
            explicit_status: text(row, 30)?,
            rg_album_gain: row.get(31)?,
            rg_album_peak: row.get(32)?,
            missing: row.get(33)?,
            created_at: GoTime::read(row.get::<_, Option<String>>(34)?.as_deref()),
            updated_at: GoTime::read(row.get::<_, Option<String>>(35)?.as_deref()),
            id,
        });
    }
    Ok(albums)
}

impl StoredAlbum {
    /// `oldAlbum.Equals(newAlbum)`. Navidrome hashes both with hashstructure (`IgnoreZeroValue`, `ZeroNil`) over every
    /// field not tagged `hash:"ignore"`, the durations floored first, `FolderIDs` as a set; two hashes are equal when
    /// the same fields are set to the same values. So here, field by field: a zero value (empty string, 0, false, nil
    /// map, slice or pointer, Go's zero time) stands for "not hashed", and equals only another zero; `Discs` and
    /// `FolderIDs` compare as a map and a set (an empty one is not nil); floats compare bit for bit (+0 is zero, -0 is
    /// not); times compare by instant and by the offset go-sqlite3 read them with (`MarshalBinary` keeps the zone).
    /// The tags, participants, genre, external info and `ImportedAt` are not hashed: a change there alone is no change.
    fn equals(&self, new: &Album, created_at: Option<GoTime>, updated_at: Option<GoTime>) -> bool {
        let floor_bits = |d: f32| ((f64::from(d)).floor() as f32).to_bits();
        let bits = |v: Option<f64>| v.map(f64::to_bits);
        let new_discs: BTreeMap<i64, String> = new.discs.iter().map(|(k, v)| (i64::from(*k), v.clone())).collect();
        let new_folders: HashSet<String> = new.folder_ids.iter().cloned().collect();
        self.id == new.id
            && self.library_id == i64::from(new.library_id)
            && self.name == new.name
            && self.embed_art_path == new.embed_art_path
            && self.album_artist_id == new.album_artist_id
            && self.album_artist == new.album_artist
            && self.max_year == i64::from(new.max_year)
            && self.min_year == i64::from(new.min_year)
            && self.date == new.date
            && self.max_original_year == i64::from(new.max_original_year)
            && self.min_original_year == i64::from(new.min_original_year)
            && self.original_date == new.original_date
            && self.release_date == new.release_date
            && self.compilation == new.compilation
            && self.comment == new.comment
            && self.song_count == i64::from(new.song_count)
            && floor_bits(self.duration) == floor_bits(new.duration)
            && self.size == new.size
            && self.discs.as_ref() == Some(&new_discs)
            && self.sort_album_name == new.sort_album_name
            && self.sort_album_artist_name == new.sort_album_artist_name
            && self.order_album_name == new.order_album_name
            && self.order_album_artist_name == new.order_album_artist_name
            && self.catalog_num == new.catalog_num
            && self.mbz_album_id == new.mbz_album_id
            && self.mbz_album_artist_id == new.mbz_album_artist_id
            && self.mbz_album_type == new.mbz_album_type
            && self.mbz_album_comment == new.mbz_album_comment
            && self.mbz_release_group_id == new.mbz_release_group_id
            && self.folder_ids.as_ref() == Some(&new_folders)
            && self.explicit_status == new.explicit_status
            && bits(self.rg_album_gain) == bits(new.rg_album_gain)
            && bits(self.rg_album_peak) == bits(new.rg_album_peak)
            && self.missing == new.missing
            && GoTime::hashed(self.created_at) == GoTime::hashed(created_at)
            && GoTime::hashed(self.updated_at) == GoTime::hashed(updated_at)
    }

    /// The old `created_at` as go-sqlite3 would write the time it read (only an insert writes it: an update leaves
    /// the column alone).
    fn created_at_as_written(&self) -> String {
        self.created_at.map(GoTime::written).unwrap_or_else(|| gotime::ZERO.to_string())
    }
}

/// A media file row as `mediaFileRepository.GetAll` loads it, for `ToAlbum`, with its times as read.
struct StoredTrack {
    file: MediaFile,
    birth_time: Option<GoTime>,
    updated_at: Option<GoTime>,
}

const TRACK_COLUMNS: &str = "id, library_id, folder_id, path, album, album_artist_id, album_artist, album_id, has_cover_art, disc_number, disc_subtitle, \
                             year, date, original_year, original_date, release_date, size, duration, compilation, comment, sort_album_name, \
                             sort_album_artist_name, order_album_name, order_album_artist_name, catalog_num, mbz_album_id, mbz_release_group_id, \
                             mbz_album_artist_id, mbz_album_type, mbz_album_comment, explicit_status, rg_album_gain, rg_album_peak, tags, participants, \
                             missing, birth_time, updated_at, created_at";

/// All the albums' tracks, missing or not (Navidrome's `GetAll` has no missing filter), by album and path.
fn load_tracks(conn: &Connection, album_ids: &[String]) -> rusqlite::Result<Vec<StoredTrack>> {
    let sql = format!("SELECT {TRACK_COLUMNS} FROM media_file WHERE album_id IN ({}) ORDER BY album_id, path", placeholders(album_ids.len()));
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(album_ids))?;
    let mut tracks = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let parse = |what: &str, e: String| failure(format!("parsing media_file {id} {what} from db: {e}"));
        let tags: String = text(row, 33)?;
        let participants = parse_participants(&text(row, 34)?).map_err(|e| parse("participants", e))?;
        let tags = if tags.is_empty() { Tags::default() } else { parse_tags(&tags).map_err(|e| parse("tags", e))? };
        let birth_time = GoTime::read(row.get::<_, Option<String>>(36)?.as_deref());
        let updated_at = GoTime::read(row.get::<_, Option<String>>(37)?.as_deref());
        let created_at = GoTime::read(row.get::<_, Option<String>>(38)?.as_deref());
        let local = |t: Option<GoTime>| t.map(|t| t.instant.with_timezone(&Local)).unwrap_or_else(go_zero_local);
        let file = MediaFile {
            pid: String::new(),
            library_id: row.get(1)?,
            folder_id: text(row, 2)?,
            path: text(row, 3)?,
            title: String::new(),
            album: text(row, 4)?,
            artist_id: String::new(),
            artist: String::new(),
            album_artist_id: text(row, 5)?,
            album_artist: text(row, 6)?,
            album_id: text(row, 7)?,
            has_cover_art: row.get(8)?,
            track_number: 0,
            disc_number: row.get(9)?,
            disc_subtitle: text(row, 10)?,
            year: row.get(11)?,
            date: text(row, 12)?,
            original_year: row.get(13)?,
            original_date: text(row, 14)?,
            release_year: 0,
            release_date: text(row, 15)?,
            size: row.get(16)?,
            suffix: String::new(),
            // a REAL column read into a float32 (go-sqlite3's float64, rounded by database/sql)
            duration: row.get::<_, f64>(17)? as f32,
            bit_rate: 0,
            bit_depth: None,
            sample_rate: 0,
            channels: 0,
            codec: String::new(),
            compilation: row.get(18)?,
            comment: text(row, 19)?,
            lyrics: String::new(),
            sort_title: String::new(),
            sort_album_name: text(row, 20)?,
            sort_artist_name: String::new(),
            sort_album_artist_name: text(row, 21)?,
            order_title: String::new(),
            order_album_name: text(row, 22)?,
            order_artist_name: String::new(),
            order_album_artist_name: text(row, 23)?,
            catalog_num: text(row, 24)?,
            mbz_recording_id: String::new(),
            mbz_release_track_id: String::new(),
            mbz_album_id: text(row, 25)?,
            mbz_release_group_id: text(row, 26)?,
            mbz_artist_id: String::new(),
            mbz_album_artist_id: text(row, 27)?,
            mbz_album_type: text(row, 28)?,
            mbz_album_comment: text(row, 29)?,
            explicit_status: text(row, 30)?,
            bpm: None,
            rg_album_gain: row.get(31)?,
            rg_album_peak: row.get(32)?,
            rg_track_gain: None,
            rg_track_peak: None,
            tags,
            participants,
            missing: row.get(35)?,
            birth_time: local(birth_time),
            updated_at: local(updated_at),
            created_at: local(created_at),
            id,
        };
        tracks.push(StoredTrack { file, birth_time, updated_at });
    }
    Ok(tracks)
}

fn go_zero_local() -> DateTime<Local> {
    GoTime::zero_instant().with_timezone(&Local)
}

/// `ToAlbum`'s `CreatedAt` and `UpdatedAt`, kept as read (the scanner's `to_album` holds local times, which lose the
/// offset `Equals` hashes): over the tracks in path order, `older` of the birth times (zero times skipped, the
/// first of equal instants kept) and `newer` of the update times (the last of equal instants kept).
fn album_times(group: &[&StoredTrack]) -> (Option<GoTime>, Option<GoTime>) {
    let mut sorted: Vec<&&StoredTrack> = group.iter().collect();
    sorted.sort_by(|a, b| a.file.path.cmp(&b.file.path));
    let (mut created, mut updated): (Option<GoTime>, Option<GoTime>) = (None, None);
    for track in sorted {
        // newer(t1, t2): t1 if t1.After(t2), else t2 (a zero time is before any other)
        updated = match (updated, track.updated_at) {
            (Some(t1), Some(t2)) if t1.instant > t2.instant => Some(t1),
            (Some(t1), None) if t1.instant > GoTime::zero_instant() => Some(t1),
            (_, t2) => t2,
        };
        // older(t1, t2): t2 if t1 is zero, t1 if t2 is zero, else the earlier (t1 on a tie)
        created = match (created.filter(|t| !t.is_zero_instant()), track.birth_time.filter(|t| !t.is_zero_instant())) {
            (None, _) => track.birth_time,
            (Some(t1), None) => Some(t1),
            (Some(t1), Some(t2)) => Some(if t1.instant > t2.instant { t2 } else { t1 }),
        };
    }
    (created, updated)
}

/// `albumRepository.Put` of a refreshed album: `ImportedAt` and `UpdatedAt` now, every column `toSQLArgs(dbAlbum)`
/// yields updated but `created_at` (`selectUpdateColumns`), inserted with it when the row is gone; then its
/// `album_artists` (`updateParticipants`) and `album_tags` (`updateTags`) rewritten.
fn put_album(tx: &Transaction, al: &Album, created_at: &str) -> rusqlite::Result<()> {
    // two `time.Now()`s, as Navidrome takes them: `newAlbum.UpdatedAt`, then `al.ImportedAt` in Put
    let updated_at = gotime::now_local();
    let imported_at = gotime::now_local();
    let columns = album_columns(al, &imported_at, &updated_at);
    let set = columns.iter().enumerate().map(|(i, (column, _))| format!("{column} = ?{}", i + 1)).collect::<Vec<_>>().join(", ");
    let mut values: Vec<SqlValue> = columns.iter().map(|(_, v)| v.clone()).collect();
    values.push(SqlValue::Text(al.id.clone()));
    let updated = tx.execute(&format!("UPDATE album SET {set} WHERE id = ?{}", columns.len() + 1), params_from_iter(values))?;
    if updated == 0 {
        let mut columns = columns;
        columns.push(("created_at", SqlValue::Text(created_at.to_string())));
        let names = columns.iter().map(|(c, _)| *c).collect::<Vec<_>>().join(", ");
        let sql = format!("INSERT INTO album ({names}) VALUES ({})", placeholders(columns.len()));
        tx.execute(&sql, params_from_iter(columns.into_iter().map(|(_, v)| v)))?;
    }
    update_participants(tx, &al.id, &al.participants)?;
    update_tags(tx, &al.id, &al.tags)
}

/// The columns `structs.Map(dbAlbum)` plus `dbAlbum.PostMapArgs` give, minus `created_at`. `ToAlbum` sets no genre and
/// no external info, so those are written empty (as Navidrome's refresh does).
fn album_columns(al: &Album, imported_at: &str, updated_at: &str) -> Vec<(&'static str, SqlValue)> {
    let t = |s: &str| SqlValue::Text(s.to_string());
    let i = SqlValue::Integer;
    let opt = |v: Option<f64>| v.map_or(SqlValue::Null, SqlValue::Real);
    vec![
        ("id", t(&al.id)),
        ("library_id", i(i64::from(al.library_id))),
        ("name", t(&al.name)),
        ("embed_art_path", t(&al.embed_art_path)),
        ("album_artist_id", t(&al.album_artist_id)),
        ("album_artist", t(&al.album_artist)),
        ("max_year", i(i64::from(al.max_year))),
        ("min_year", i(i64::from(al.min_year))),
        ("date", t(&al.date)),
        ("max_original_year", i(i64::from(al.max_original_year))),
        ("min_original_year", i(i64::from(al.min_original_year))),
        ("original_date", t(&al.original_date)),
        ("release_date", t(&al.release_date)),
        ("compilation", i(i64::from(al.compilation))),
        ("comment", t(&al.comment)),
        ("song_count", i(i64::from(al.song_count))),
        // a float32, widened as database/sql binds it (as the scanner's tempdb writes it)
        ("duration", SqlValue::Real(f64::from(al.duration))),
        ("size", i(al.size)),
        ("discs", t(&go_json(&al.discs_json()))),
        ("sort_album_name", t(&al.sort_album_name)),
        ("sort_album_artist_name", t(&al.sort_album_artist_name)),
        ("order_album_name", t(&al.order_album_name)),
        ("order_album_artist_name", t(&al.order_album_artist_name)),
        ("catalog_num", t(&al.catalog_num)),
        ("mbz_album_id", t(&al.mbz_album_id)),
        ("mbz_album_artist_id", t(&al.mbz_album_artist_id)),
        ("mbz_album_type", t(&al.mbz_album_type)),
        ("mbz_album_comment", t(&al.mbz_album_comment)),
        ("mbz_release_group_id", t(&al.mbz_release_group_id)),
        ("folder_ids", t(&go_json(&al.folder_ids_json()))),
        ("explicit_status", t(&al.explicit_status)),
        ("rg_album_gain", opt(al.rg_album_gain)),
        ("rg_album_peak", opt(al.rg_album_peak)),
        ("description", t("")),
        ("small_image_url", t("")),
        ("medium_image_url", t("")),
        ("large_image_url", t("")),
        ("external_url", t("")),
        ("external_info_updated_at", SqlValue::Null),
        ("genre", t("")),
        ("tags", t(&go_json(&al.tags.to_db_json()))),
        ("participants", t(&go_json(&al.participants.to_db_json()))),
        ("missing", i(i64::from(al.missing))),
        ("imported_at", t(imported_at)),
        ("updated_at", t(updated_at)),
        ("full_text", t(&al.full_text())),
        ("search_participants", t(&al.search_participants())),
        ("search_normalized", t(&al.search_normalized())),
    ]
}

/// `updateParticipants` for an album: its `album_artists` rows deleted, then one per role and artist that is in the
/// `artist` table.
fn update_participants(tx: &Transaction, album_id: &str, participants: &Participants) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM album_artists WHERE album_id = ?1", [album_id])?;
    if participants.0.is_empty() {
        return Ok(());
    }
    let flat: Vec<Value> = participants
        .0
        .iter()
        .flat_map(|(role, list)| {
            list.iter().map(move |p| {
                let mut entry = serde_json::Map::new();
                entry.insert("artist_id".into(), Value::String(p.artist.id.clone()));
                entry.insert("role".into(), Value::String(role.clone()));
                if !p.sub_role.is_empty() {
                    entry.insert("sub_role".into(), Value::String(p.sub_role.clone()));
                }
                Value::Object(entry)
            })
        })
        .collect();
    tx.execute(
        "
		INSERT INTO album_artists (album_id, artist_id, role, sub_role)
		SELECT ?1,
		       json_extract(value, '$.artist_id') as artist_id,
		       json_extract(value, '$.role') as role,
		       COALESCE(json_extract(value, '$.sub_role'), '') as sub_role
		FROM json_each(?2)
		JOIN artist ON artist.id = json_extract(value, '$.artist_id')
		ON CONFLICT (artist_id, album_id, role, sub_role) DO NOTHING
	",
        params![album_id, Value::Array(flat).to_string()],
    )?;
    Ok(())
}

/// `updateTags` for an album: its `album_tags` rows deleted, then one per genre (`indexedTagNames`) that is in the
/// `tag` table.
fn update_tags(tx: &Transaction, album_id: &str, tags: &Tags) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM album_tags WHERE album_id = ?1", [album_id])?;
    let ids: Vec<Value> = tags.values("genre").iter().map(|value| Value::String(Tag::new("genre", value).id)).collect();
    if ids.is_empty() {
        return Ok(());
    }
    tx.execute(
        "
		INSERT INTO album_tags (album_id, tag_id)
		SELECT ?1, value FROM json_each(?2)
		JOIN tag ON tag.id = value
		ON CONFLICT (album_id, tag_id) DO NOTHING",
        params![album_id, Value::Array(ids).to_string()],
    )?;
    Ok(())
}

// ------------------------------------------------------------ reading Navidrome's columns

/// A time as go-sqlite3 reads a DATETIME column (no `_loc`): the instant, and the offset it was written with (none,
/// `Z` and `+00:00` all read as UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GoTime {
    instant: DateTime<Utc>,
    offset: i32,
}

impl GoTime {
    /// None when go-sqlite3 would give Go's zero time (NULL, or text it cannot parse).
    fn read(text: Option<&str>) -> Option<GoTime> {
        let text = text?;
        let instant = gotime::parse(text)?;
        let bare = text.trim_end_matches('Z');
        let offset = bare
            .rfind(['+', '-'])
            .filter(|at| *at > 10)
            .and_then(|at| {
                let (hours, minutes) = bare[at + 1..].split_once(':')?;
                let seconds = hours.parse::<i32>().ok()? * 3600 + minutes.parse::<i32>().ok()? * 60;
                Some(if bare.as_bytes()[at] == b'-' { -seconds } else { seconds })
            })
            .unwrap_or(0);
        Some(GoTime { instant, offset })
    }

    fn zero_instant() -> DateTime<Utc> {
        NaiveDate::from_ymd_opt(1, 1, 1).and_then(|d| d.and_hms_opt(0, 0, 0)).map(|t| t.and_utc()).unwrap_or(DateTime::<Utc>::MIN_UTC)
    }

    /// `time.Time.IsZero()`: January 1, year 1, 00:00:00 UTC, in whatever zone.
    fn is_zero_instant(&self) -> bool {
        self.instant == GoTime::zero_instant()
    }

    /// What hashstructure hashes of the time: nothing for Go's zero value (zero instant in UTC), else the instant and
    /// the zone offset (`MarshalBinary`).
    fn hashed(time: Option<GoTime>) -> Option<(DateTime<Utc>, i32)> {
        time.filter(|t| !(t.is_zero_instant() && t.offset == 0)).map(|t| (t.instant, t.offset))
    }

    /// As go-sqlite3 writes it back, in the zone it was read with.
    fn written(self) -> String {
        match FixedOffset::east_opt(self.offset) {
            Some(zone) => gotime::format(&self.instant.with_timezone(&zone)),
            None => gotime::format(&self.instant),
        }
    }
}

/// A text column that may be NULL (Navidrome's older nullable varchars), as an empty string.
fn text(row: &Row, idx: usize) -> rusqlite::Result<String> {
    Ok(row.get::<_, Option<String>>(idx)?.unwrap_or_default())
}

/// Go's JSON field match: the exact key, else a case-insensitive one.
fn field<'a>(object: &'a serde_json::Map<String, Value>, name: &str) -> Option<&'a Value> {
    object.get(name).or_else(|| object.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v))
}

/// A JSON string field into a Go string: absent or null is "", anything else but a string fails.
fn string_field(object: &serde_json::Map<String, Value>, name: &str) -> Result<String, String> {
    match field(object, name) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(other) => Err(format!("cannot unmarshal {other} into string field {name}")),
    }
}

/// The objects of a JSON array into Go structs (null: none; a null element: a zero struct).
fn objects(value: &Value, what: &str) -> Result<Vec<serde_json::Map<String, Value>>, String> {
    match value {
        Value::Null => Ok(Vec::new()),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Object(o) => Ok(o.clone()),
                Value::Null => Ok(serde_json::Map::new()),
                other => Err(format!("cannot unmarshal {other} into {what}")),
            })
            .collect(),
        other => Err(format!("cannot unmarshal {other} into a list of {what}")),
    }
}

/// `unmarshalParticipants`: role → [{id, name, subRole}], the artists known by id and name only. A role without
/// artists is left out (Navidrome's `Merge` adds none for it).
fn parse_participants(text: &str) -> Result<Participants, String> {
    let mut participants = Participants::default();
    match serde_json::from_str::<Value>(text).map_err(|e| e.to_string())? {
        Value::Null => {}
        Value::Object(roles) => {
            for (role, list) in &roles {
                let mut entries = Vec::new();
                for p in objects(list, "participant")? {
                    let artist = Artist {
                        id: string_field(&p, "id")?,
                        name: string_field(&p, "name")?,
                        sort_artist_name: String::new(),
                        order_artist_name: String::new(),
                        mbz_artist_id: String::new(),
                    };
                    entries.push(Participant { artist, sub_role: string_field(&p, "subRole")? });
                }
                if !entries.is_empty() {
                    participants.0.insert(role.clone(), entries);
                }
            }
        }
        other => return Err(format!("cannot unmarshal {other} into participants")),
    }
    Ok(participants)
}

/// `unmarshalTags`: name → [{id, value}], the values kept in order.
fn parse_tags(text: &str) -> Result<Tags, String> {
    let mut tags = Tags::default();
    match serde_json::from_str::<Value>(text).map_err(|e| e.to_string())? {
        Value::Null => {}
        Value::Object(names) => {
            for (name, list) in &names {
                let values = objects(list, "tag")?.iter().map(|t| string_field(t, "value")).collect::<Result<Vec<_>, _>>()?;
                tags.0.insert(name.clone(), values);
            }
        }
        other => return Err(format!("cannot unmarshal {other} into tags")),
    }
    Ok(tags)
}

/// `json.Unmarshal` into `map[int]string` (None: JSON null leaves the map nil).
fn parse_discs(text: &str) -> Result<Option<BTreeMap<i64, String>>, String> {
    match serde_json::from_str::<Value>(text).map_err(|e| e.to_string())? {
        Value::Null => Ok(None),
        Value::Object(discs) => {
            let mut out = BTreeMap::new();
            for (key, value) in &discs {
                let number = key.parse::<i64>().map_err(|_| format!("cannot unmarshal disc number {key:?}"))?;
                let subtitle = match value {
                    Value::Null => String::new(),
                    Value::String(s) => s.clone(),
                    other => return Err(format!("cannot unmarshal {other} into a disc subtitle")),
                };
                out.insert(number, subtitle);
            }
            Ok(Some(out))
        }
        other => Err(format!("cannot unmarshal {other} into discs")),
    }
}

/// `json.Unmarshal` into `[]string` (None: JSON null leaves the slice nil).
fn parse_folder_ids(text: &str) -> Result<Option<HashSet<String>>, String> {
    match serde_json::from_str::<Value>(text).map_err(|e| e.to_string())? {
        Value::Null => Ok(None),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => Ok(String::new()),
                Value::String(s) => Ok(s.clone()),
                other => Err(format!("cannot unmarshal {other} into a folder id")),
            })
            .collect::<Result<HashSet<_>, _>>()
            .map(Some),
        other => Err(format!("cannot unmarshal {other} into folder ids")),
    }
}

/// serde_json's output as Go's `json.Marshal` writes it: `&`, `<`, `>`, U+2028 and U+2029 escaped (they only ever
/// appear inside strings, where the escapes mean the same).
fn go_json(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        match c {
            '&' => out.push_str("\\u0026"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(c),
        }
    }
    out
}

fn placeholders(n: usize) -> String {
    vec!["?"; n].join(",")
}

/// An error of this module's own, carried as SQLite's generic error with a message.
fn failure(message: String) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR), Some(message))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::*;
    use crate::scanner::metadata::tag_id;

    /// Navidrome 0.64.2's own DDL for the tables this module reads and writes (from the fixtures' golden database:
    /// constraints, cascades and the full-text triggers as they are).
    const SCHEMA: &str = r#"
CREATE TABLE library (id integer primary key autoincrement, name text not null unique, path text not null unique, remote_path text null default '', last_scan_at datetime not null default '0000-00-00 00:00:00', updated_at datetime not null default current_timestamp, created_at datetime not null default current_timestamp, last_scan_started_at datetime default '0000-00-00 00:00:00' not null, full_scan_in_progress boolean default false not null, total_songs integer default 0 not null, total_albums integer default 0 not null, total_artists integer default 0 not null, total_folders integer default 0 not null, total_files integer default 0 not null, total_missing_files integer default 0 not null, total_size integer default 0 not null, total_duration real DEFAULT 0, default_new_users boolean DEFAULT false);
CREATE TABLE "user" (id varchar(255) not null primary key, user_name varchar(255) default '' not null unique, name varchar(255) collate NOCASE default '' not null, email varchar(255) default '' not null, password varchar(255) default '' not null, is_admin bool default FALSE not null, last_login_at datetime, last_access_at datetime, created_at datetime not null, updated_at datetime not null, scrobble_filter varchar default '' not null, token_epoch INTEGER NOT NULL DEFAULT 0);
CREATE TABLE folder(id varchar not null primary key, library_id integer not null references library (id) on delete cascade, path varchar default '' not null, name varchar default '' not null, missing boolean default false not null, parent_id varchar default '' not null, num_audio_files integer default 0 not null, num_playlists integer default 0 not null, image_files jsonb default '[]' not null, images_updated_at datetime default '0000-00-00 00:00:00' not null, updated_at datetime default (datetime(current_timestamp, 'localtime')) not null, created_at datetime default (datetime(current_timestamp, 'localtime')) not null, hash varchar default '' not null);
CREATE TABLE tag(id varchar not null primary key, tag_name varchar default '' not null, tag_value varchar default '' not null, constraint tags_name_value unique (tag_name, tag_value));
CREATE TABLE library_tag (tag_id VARCHAR NOT NULL, library_id INTEGER NOT NULL, album_count INTEGER DEFAULT 0 NOT NULL, media_file_count INTEGER DEFAULT 0 NOT NULL, PRIMARY KEY (tag_id, library_id), FOREIGN KEY (tag_id) REFERENCES tag(id) ON DELETE CASCADE, FOREIGN KEY (library_id) REFERENCES library(id) ON DELETE CASCADE);
CREATE TABLE "artist" (id varchar(255) not null primary key, name varchar(255) default '' not null, full_text varchar(255) default '', biography varchar(255) default '' not null, small_image_url varchar(255) default '' not null, medium_image_url varchar(255) default '' not null, large_image_url varchar(255) default '' not null, external_url varchar(255) default '' not null, external_info_updated_at datetime, order_artist_name varchar collate NOCASE default '' not null, sort_artist_name varchar collate NOCASE default '' not null, mbz_artist_id varchar default '' not null, missing boolean default false not null, similar_artists jsonb default '[]' not null, updated_at datetime default current_time not null, created_at datetime default current_time not null, average_rating REAL NOT NULL DEFAULT 0, search_normalized TEXT NOT NULL DEFAULT '', uploaded_image VARCHAR(255) DEFAULT '');
CREATE TABLE "library_artist" (library_id integer NOT NULL DEFAULT 1 REFERENCES library(id) ON DELETE CASCADE, artist_id varchar NOT NULL REFERENCES artist(id) ON DELETE CASCADE, stats text DEFAULT '{}', CONSTRAINT library_artist_ux UNIQUE (library_id, artist_id));
CREATE TABLE "album" (id varchar(255) not null primary key, name varchar(255) default '' not null, embed_art_path varchar(255) default '' not null, album_artist varchar(255) default '' not null, min_year int default 0 not null, max_year integer default 0 not null, compilation bool default FALSE not null, song_count integer default 0 not null, duration real default 0 not null, genre varchar(255) default '' not null, created_at datetime, updated_at datetime, full_text varchar(255) default '', album_artist_id varchar(255) default '', size integer default 0 not null, description varchar(255) default '' not null, small_image_url varchar(255) default '' not null, medium_image_url varchar(255) default '' not null, large_image_url varchar(255) default '' not null, external_url varchar(255) default '' not null, external_info_updated_at datetime, date varchar(255) default '' not null, min_original_year int default 0 not null, max_original_year int default 0 not null, original_date varchar(255) default '' not null, release_date varchar(255) default '' not null, releases integer default 0 not null, order_album_name varchar collate NOCASE default '' not null, order_album_artist_name varchar collate NOCASE default '' not null, sort_album_name varchar collate NOCASE default '' not null, sort_album_artist_name varchar collate NOCASE default '' not null, catalog_num varchar default '' not null, comment varchar default '' not null, mbz_album_id varchar default '' not null, mbz_album_artist_id varchar default '' not null, mbz_album_type varchar default '' not null, mbz_album_comment varchar default '' not null, discs jsonb default '{}' not null, library_id integer default 1 not null references library on delete cascade, imported_at datetime default '0000-00-00 00:00:00' not null, missing boolean default false not null, mbz_release_group_id varchar default '' not null, tags jsonb default '{}' not null, participants jsonb default '{}' not null, folder_ids jsonb default '[]' not null, explicit_status varchar default '' not null, average_rating REAL NOT NULL DEFAULT 0, search_participants TEXT NOT NULL DEFAULT '', search_normalized TEXT NOT NULL DEFAULT '', rg_album_gain real, rg_album_peak real);
CREATE TABLE "album_artists" (album_id varchar not null REFERENCES album (id) ON DELETE CASCADE, artist_id varchar not null REFERENCES artist (id) ON DELETE CASCADE, role varchar default '' not null, sub_role varchar default '' not null, CONSTRAINT album_artists UNIQUE (artist_id, album_id, role, sub_role));
CREATE TABLE album_tags(album_id varchar not null references album (id) on delete cascade, tag_id varchar not null references tag (id) on delete cascade, constraint album_tags unique (album_id, tag_id));
CREATE TABLE "media_file" (id varchar(255) not null primary key, path varchar(255) default '' not null, title varchar(255) default '' not null, album varchar(255) default '' not null, artist varchar(255) default '' not null, artist_id varchar(255) default '' not null, album_artist varchar(255) default '' not null, album_id varchar(255) default '' not null, has_cover_art bool default FALSE not null, track_number integer default 0 not null, disc_number integer default 0 not null, year integer default 0 not null, size integer default 0 not null, suffix varchar(255) default '' not null, duration real default 0 not null, bit_rate integer default 0 not null, genre varchar(255) default '' not null, compilation bool default FALSE not null, created_at datetime, updated_at datetime, full_text varchar(255) default '', album_artist_id varchar(255) default '', date varchar(255) default '' not null, original_year int default 0 not null, original_date varchar(255) default '' not null, release_year int default 0 not null, release_date varchar(255) default '' not null, order_album_name varchar collate NOCASE default '' not null, order_album_artist_name varchar collate NOCASE default '' not null, order_artist_name varchar collate NOCASE default '' not null, sort_album_name varchar collate NOCASE default '' not null, sort_artist_name varchar collate NOCASE default '' not null, sort_album_artist_name varchar collate NOCASE default '' not null, sort_title varchar collate NOCASE default '' not null, disc_subtitle varchar default '' not null, catalog_num varchar default '' not null, comment varchar default '' not null, order_title varchar collate NOCASE default '' not null, mbz_recording_id varchar default '' not null, mbz_album_id varchar default '' not null, mbz_artist_id varchar default '' not null, mbz_album_artist_id varchar default '' not null, mbz_album_type varchar default '' not null, mbz_album_comment varchar default '' not null, mbz_release_track_id varchar default '' not null, channels integer default 0 not null, lyrics jsonb default '[]' not null, sample_rate integer default 0 not null, library_id integer default 1 not null references library on delete cascade, folder_id varchar default '' not null, pid varchar default '' not null, missing boolean default false not null, mbz_release_group_id varchar default '' not null, tags jsonb default '{}' not null, participants jsonb default '{}' not null, explicit_status varchar default '' not null, birth_time datetime default current_timestamp not null, rg_album_gain real, rg_album_peak real, rg_track_gain real, rg_track_peak real, average_rating REAL NOT NULL DEFAULT 0, search_participants TEXT NOT NULL DEFAULT '', search_normalized TEXT NOT NULL DEFAULT '', codec VARCHAR(255) DEFAULT '' NOT NULL, probe_data TEXT DEFAULT '' NOT NULL, bpm integer, bit_depth integer);
CREATE TABLE media_file_artists(media_file_id varchar not null references media_file (id) on delete cascade, artist_id varchar not null references artist (id) on delete cascade, role varchar default '' not null, sub_role varchar default '' not null, constraint artist_tracks unique (artist_id, media_file_id, role, sub_role));
CREATE TABLE media_file_tags(media_file_id varchar not null references media_file (id) on delete cascade, tag_id varchar not null references tag (id) on delete cascade, constraint media_file_tags unique (media_file_id, tag_id));
CREATE TABLE "annotation" (user_id varchar(255) not null REFERENCES user(id) ON DELETE CASCADE ON UPDATE CASCADE, item_id varchar(255) default '' not null, item_type varchar(255) default '' not null, play_count integer default 0, play_date datetime, rating integer default 0, starred bool default FALSE not null, starred_at datetime, rated_at datetime, unique (user_id, item_id, item_type));
CREATE TABLE bookmark (user_id varchar(255) not null references user on update cascade on delete cascade, item_id varchar(255) not null, item_type varchar(255) not null, comment varchar(255), position integer, changed_by varchar(255), created_at datetime, updated_at datetime, constraint bookmark_pk unique (user_id, item_id, item_type));
CREATE TABLE "playlist" (id varchar(255) not null primary key, name varchar(255) collate NOCASE default '' not null, comment varchar(255) default '' not null, duration real default 0 not null, song_count integer default 0 not null, public bool default FALSE not null, created_at datetime, updated_at datetime, path string default '' not null, sync bool default false not null, size integer default 0 not null, rules varchar, evaluated_at datetime, owner_id varchar(255) not null constraint playlist_user_user_id_fk references user on update cascade on delete cascade, uploaded_image VARCHAR(255) DEFAULT '', external_image_url VARCHAR(255) DEFAULT '', average_rating REAL NOT NULL DEFAULT 0, imported_hash varchar default '' not null);
CREATE TABLE "playlist_tracks" (id integer default 0 not null, playlist_id varchar(255) not null constraint playlist_tracks_playlist_id_fk references playlist on update cascade on delete cascade, media_file_id varchar(255) not null);
CREATE UNIQUE INDEX playlist_tracks_pos on playlist_tracks (playlist_id, id);
CREATE TABLE artwork_queue (item_kind TEXT NOT NULL, item_id TEXT NOT NULL, image_type TEXT NOT NULL DEFAULT 'primary', priority INTEGER NOT NULL DEFAULT 0, attempts INTEGER NOT NULL DEFAULT 0, retry_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP, enqueued_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP, trace jsonb NOT NULL DEFAULT '[]', PRIMARY KEY (item_kind, item_id, image_type)) WITHOUT ROWID;
CREATE VIRTUAL TABLE artist_fts USING fts5(name, sort_artist_name, search_normalized, content='', content_rowid='rowid', tokenize='unicode61 remove_diacritics 2');
CREATE VIRTUAL TABLE album_fts USING fts5(name, sort_album_name, album_artist, search_participants, discs, catalog_num, album_version, search_normalized, content='', content_rowid='rowid', tokenize='unicode61 remove_diacritics 2');
CREATE VIRTUAL TABLE media_file_fts USING fts5(title, album, artist, album_artist, sort_title, sort_album_name, sort_artist_name, sort_album_artist_name, disc_subtitle, search_participants, search_normalized, content='', content_rowid='rowid', tokenize='unicode61 remove_diacritics 2');
CREATE TRIGGER album_fts_ad AFTER DELETE ON album BEGIN INSERT INTO album_fts(album_fts, rowid, name, sort_album_name, album_artist, search_participants, discs, catalog_num, album_version, search_normalized) VALUES ('delete', OLD.rowid, OLD.name, COALESCE(OLD.sort_album_name, ''), COALESCE(OLD.album_artist, ''), COALESCE(OLD.search_participants, ''), COALESCE(OLD.discs, ''), COALESCE(OLD.catalog_num, ''), COALESCE((SELECT group_concat(json_extract(je.value, '$.value'), ' ') FROM json_each(OLD.tags, '$.albumversion') AS je), ''), COALESCE(OLD.search_normalized, '')); END;
CREATE TRIGGER album_fts_ai AFTER INSERT ON album BEGIN INSERT INTO album_fts(rowid, name, sort_album_name, album_artist, search_participants, discs, catalog_num, album_version, search_normalized) VALUES (NEW.rowid, NEW.name, COALESCE(NEW.sort_album_name, ''), COALESCE(NEW.album_artist, ''), COALESCE(NEW.search_participants, ''), COALESCE(NEW.discs, ''), COALESCE(NEW.catalog_num, ''), COALESCE((SELECT group_concat(json_extract(je.value, '$.value'), ' ') FROM json_each(NEW.tags, '$.albumversion') AS je), ''), COALESCE(NEW.search_normalized, '')); END;
CREATE TRIGGER album_fts_au AFTER UPDATE ON album WHEN OLD.name IS NOT NEW.name OR OLD.sort_album_name IS NOT NEW.sort_album_name OR OLD.album_artist IS NOT NEW.album_artist OR OLD.search_participants IS NOT NEW.search_participants OR OLD.discs IS NOT NEW.discs OR OLD.catalog_num IS NOT NEW.catalog_num OR OLD.tags IS NOT NEW.tags OR OLD.search_normalized IS NOT NEW.search_normalized BEGIN INSERT INTO album_fts(album_fts, rowid, name, sort_album_name, album_artist, search_participants, discs, catalog_num, album_version, search_normalized) VALUES ('delete', OLD.rowid, OLD.name, COALESCE(OLD.sort_album_name, ''), COALESCE(OLD.album_artist, ''), COALESCE(OLD.search_participants, ''), COALESCE(OLD.discs, ''), COALESCE(OLD.catalog_num, ''), COALESCE((SELECT group_concat(json_extract(je.value, '$.value'), ' ') FROM json_each(OLD.tags, '$.albumversion') AS je), ''), COALESCE(OLD.search_normalized, '')); INSERT INTO album_fts(rowid, name, sort_album_name, album_artist, search_participants, discs, catalog_num, album_version, search_normalized) VALUES (NEW.rowid, NEW.name, COALESCE(NEW.sort_album_name, ''), COALESCE(NEW.album_artist, ''), COALESCE(NEW.search_participants, ''), COALESCE(NEW.discs, ''), COALESCE(NEW.catalog_num, ''), COALESCE((SELECT group_concat(json_extract(je.value, '$.value'), ' ') FROM json_each(NEW.tags, '$.albumversion') AS je), ''), COALESCE(NEW.search_normalized, '')); END;
CREATE TRIGGER artist_fts_ad AFTER DELETE ON artist BEGIN INSERT INTO artist_fts(artist_fts, rowid, name, sort_artist_name, search_normalized) VALUES ('delete', OLD.rowid, OLD.name, COALESCE(OLD.sort_artist_name, ''), COALESCE(OLD.search_normalized, '')); END;
CREATE TRIGGER artist_fts_ai AFTER INSERT ON artist BEGIN INSERT INTO artist_fts(rowid, name, sort_artist_name, search_normalized) VALUES (NEW.rowid, NEW.name, COALESCE(NEW.sort_artist_name, ''), COALESCE(NEW.search_normalized, '')); END;
CREATE TRIGGER artist_fts_au AFTER UPDATE ON artist WHEN OLD.name IS NOT NEW.name OR OLD.sort_artist_name IS NOT NEW.sort_artist_name OR OLD.search_normalized IS NOT NEW.search_normalized BEGIN INSERT INTO artist_fts(artist_fts, rowid, name, sort_artist_name, search_normalized) VALUES ('delete', OLD.rowid, OLD.name, COALESCE(OLD.sort_artist_name, ''), COALESCE(OLD.search_normalized, '')); INSERT INTO artist_fts(rowid, name, sort_artist_name, search_normalized) VALUES (NEW.rowid, NEW.name, COALESCE(NEW.sort_artist_name, ''), COALESCE(NEW.search_normalized, '')); END;
CREATE TRIGGER media_file_fts_ad AFTER DELETE ON media_file BEGIN INSERT INTO media_file_fts(media_file_fts, rowid, title, album, artist, album_artist, sort_title, sort_album_name, sort_artist_name, sort_album_artist_name, disc_subtitle, search_participants, search_normalized) VALUES ('delete', OLD.rowid, OLD.title, OLD.album, OLD.artist, OLD.album_artist, OLD.sort_title, OLD.sort_album_name, OLD.sort_artist_name, OLD.sort_album_artist_name, COALESCE(OLD.disc_subtitle, ''), COALESCE(OLD.search_participants, ''), COALESCE(OLD.search_normalized, '')); END;
CREATE TRIGGER media_file_fts_ai AFTER INSERT ON media_file BEGIN INSERT INTO media_file_fts(rowid, title, album, artist, album_artist, sort_title, sort_album_name, sort_artist_name, sort_album_artist_name, disc_subtitle, search_participants, search_normalized) VALUES (NEW.rowid, NEW.title, NEW.album, NEW.artist, NEW.album_artist, NEW.sort_title, NEW.sort_album_name, NEW.sort_artist_name, NEW.sort_album_artist_name, COALESCE(NEW.disc_subtitle, ''), COALESCE(NEW.search_participants, ''), COALESCE(NEW.search_normalized, '')); END;
CREATE TRIGGER media_file_fts_au AFTER UPDATE ON media_file WHEN OLD.title IS NOT NEW.title OR OLD.album IS NOT NEW.album OR OLD.artist IS NOT NEW.artist OR OLD.album_artist IS NOT NEW.album_artist OR OLD.sort_title IS NOT NEW.sort_title OR OLD.sort_album_name IS NOT NEW.sort_album_name OR OLD.sort_artist_name IS NOT NEW.sort_artist_name OR OLD.sort_album_artist_name IS NOT NEW.sort_album_artist_name OR OLD.disc_subtitle IS NOT NEW.disc_subtitle OR OLD.search_participants IS NOT NEW.search_participants OR OLD.search_normalized IS NOT NEW.search_normalized BEGIN INSERT INTO media_file_fts(media_file_fts, rowid, title, album, artist, album_artist, sort_title, sort_album_name, sort_artist_name, sort_album_artist_name, disc_subtitle, search_participants, search_normalized) VALUES ('delete', OLD.rowid, OLD.title, OLD.album, OLD.artist, OLD.album_artist, OLD.sort_title, OLD.sort_album_name, OLD.sort_artist_name, OLD.sort_album_artist_name, COALESCE(OLD.disc_subtitle, ''), COALESCE(OLD.search_participants, ''), COALESCE(OLD.search_normalized, '')); INSERT INTO media_file_fts(rowid, title, album, artist, album_artist, sort_title, sort_album_name, sort_artist_name, sort_album_artist_name, disc_subtitle, search_participants, search_normalized) VALUES (NEW.rowid, NEW.title, NEW.album, NEW.artist, NEW.album_artist, NEW.sort_title, NEW.sort_album_name, NEW.sort_artist_name, NEW.sort_album_artist_name, COALESCE(NEW.disc_subtitle, ''), COALESCE(NEW.search_participants, ''), COALESCE(NEW.search_normalized, '')); END;
"#;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sonus-maintenance-{name}-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn rock() -> String {
        tag_id("genre", "Rock")
    }

    fn jazz() -> String {
        tag_id("genre", "Jazz")
    }

    const T0: &str = "2026-01-01 13:00:00+01:00";
    const BORN: &str = "2025-11-25 01:22:46.7333809+01:00";

    /// A track: (id, album id, album name, folder, path, size, duration, missing, [(artist id, name)], genre).
    #[allow(clippy::type_complexity)]
    fn track(conn: &Connection, t: (&str, &str, &str, &str, &str, i64, f64, bool, &[(&str, &str)], Option<&str>)) {
        let (id, album_id, album, folder, path, size, duration, missing, artists, genre) = t;
        let people: Vec<String> = artists.iter().map(|(id, name)| format!(r#"{{"id":"{id}","name":"{name}"}}"#)).collect();
        let participants = format!(r#"{{"albumartist":[{}],"artist":[{}]}}"#, people[0], people.join(","));
        let tags = genre.map(|g| format!(r#"{{"genre":[{{"id":"{}","value":"{g}"}}]}}"#, tag_id("genre", g))).unwrap_or_else(|| "{}".into());
        conn.execute(
            "INSERT INTO media_file (id, path, title, album, artist, artist_id, album_artist, album_artist_id, album_id, disc_number, year, date, size, \
             duration, folder_id, library_id, missing, tags, participants, birth_time, created_at, updated_at, order_album_name, order_album_artist_name) \
             VALUES (?1, ?2, ?1, ?3, ?4, ?5, ?4, ?5, ?6, 1, 2020, '2020', ?7, ?8, ?9, 1, ?10, ?11, ?12, ?13, ?13, ?14, lower(?3), lower(?4))",
            params![id, path, album, artists[0].1, artists[0].0, album_id, size, duration, folder, missing, tags, participants, BORN, T0],
        )
        .unwrap();
        for (i, (artist, _)) in artists.iter().enumerate() {
            if i == 0 {
                conn.execute("INSERT INTO media_file_artists VALUES (?1, ?2, 'albumartist', '')", [id, artist]).unwrap();
            }
            conn.execute("INSERT INTO media_file_artists VALUES (?1, ?2, 'artist', '')", [id, artist]).unwrap();
        }
        if let Some(g) = genre {
            conn.execute("INSERT INTO media_file_tags VALUES (?1, ?2)", [id.to_string(), tag_id("genre", g)]).unwrap();
        }
    }

    /// Albums A (a1 missing, a2, a3), B (b1, stored exactly as `ToAlbum` makes it), C (c1 missing, its artist Gamma
    /// credited nowhere else), D (marked missing, d1 not), E (no tracks); artists Alpha, Beta, Gamma, Delta, Echo
    /// (credited nowhere), Zeta (credited on B, no tracks); playlists p1 (a2, a1, c1, b1) and p2 (b1).
    fn fixture(name: &str) -> (PathBuf, Arc<Db>) {
        let dir = temp_dir(name);
        let file = dir.join("navidrome.db");
        let conn = Connection::open(&file).unwrap();
        conn.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        // no scan begun: Go's zero time, what its ScanEnd leaves
        let zero = gotime::ZERO;
        conn.execute_batch(&format!(
            "INSERT INTO library (id, name, path, last_scan_started_at) VALUES (1, 'Music', '/music', '{zero}');
             INSERT INTO user (id, user_name, is_admin, created_at, updated_at) VALUES ('u1', 'admin', 1, '{T0}', '{T0}'), ('u2', 'other', 0, '{T0}', '{T0}');
             INSERT INTO folder (id, library_id, path, name, parent_id, num_audio_files, image_files) VALUES
                 ('f-root', 1, '.', '.', '', 0, '[]'), ('f-a', 1, 'A', 'A', 'f-root', 3, '[]'), ('f-b', 1, 'B', 'B', 'f-root', 1, '[]'),
                 ('f-empty', 1, 'E', 'E', 'f-root', 0, '[]'), ('f-images', 1, 'I', 'I', 'f-root', 0, '[\"cover.jpg\"]');
             INSERT INTO tag (id, tag_name, tag_value) VALUES ('{rock}', 'genre', 'Rock'), ('{jazz}', 'genre', 'Jazz');
             INSERT INTO library_tag (tag_id, library_id, album_count, media_file_count) VALUES ('{rock}', 1, 1, 3), ('{jazz}', 1, 1, 1);
             INSERT INTO artist (id, name, uploaded_image) VALUES ('ar1', 'Alpha', ''), ('ar2', 'Beta', ''), ('ar3', 'Gamma', 'gamma.jpg'),
                 ('ar4', 'Delta', ''), ('ar5', 'Echo', '../escape.jpg'), ('ar6', 'Zeta', '');
             INSERT INTO library_artist (library_id, artist_id, stats) VALUES (1, 'ar1', '{{}}'), (1, 'ar2', '{{\"stale\":1}}'), (1, 'ar3', '{{}}'),
                 (1, 'ar4', '{{}}'), (1, 'ar5', '{{}}'), (1, 'ar6', '{{\"stale\":1}}');
             INSERT INTO album (id, name, album_artist, album_artist_id, song_count, duration, size, library_id, discs, folder_ids, created_at, updated_at,
                 imported_at, description, participants, tags, order_album_name, order_album_artist_name, min_year, max_year, date) VALUES
                 ('A', 'Album A', 'Alpha', 'ar1', 3, 600, 3000, 1, '{{\"1\":\"\"}}', '[\"f-a\"]', '{BORN}', '{T0}', '{T0}', 'about A', '{{}}', '{{}}', 'album a', 'alpha', 2020, 2020, '2020'),
                 ('B', 'Album B', 'Alpha', 'ar1', 1, 200.5, 1000, 1, '{{\"1\":\"\"}}', '[\"f-b\"]', '{BORN}', '{T0}', '{T0}', 'about B', '{{}}', '{{}}', 'album b', 'alpha', 2020, 2020, '2020'),
                 ('C', 'Album C', 'Gamma', 'ar3', 1, 100, 500, 1, '{{\"1\":\"\"}}', '[\"f-a\"]', '{BORN}', '{T0}', '{T0}', '', '{{}}', '{{}}', 'album c', 'gamma', 2020, 2020, '2020'),
                 ('D', 'Album D', 'Delta', 'ar4', 1, 100, 500, 1, '{{\"1\":\"\"}}', '[\"f-a\"]', '{BORN}', '{T0}', '{T0}', '', '{{}}', '{{}}', 'album d', 'delta', 2020, 2020, '2020'),
                 ('E', 'Album E', 'Alpha', 'ar1', 0, 0, 0, 1, '{{}}', '[]', '{BORN}', '{T0}', '{T0}', '', '{{}}', '{{}}', 'album e', 'alpha', 0, 0, '');
             UPDATE album SET missing = 1 WHERE id = 'D';
             INSERT INTO album_artists (album_id, artist_id, role) VALUES ('A', 'ar1', 'albumartist'), ('A', 'ar1', 'artist'), ('A', 'ar2', 'artist'),
                 ('B', 'ar1', 'albumartist'), ('B', 'ar6', 'composer'), ('C', 'ar3', 'albumartist'), ('D', 'ar4', 'albumartist');
             INSERT INTO album_tags (album_id, tag_id) VALUES ('A', '{rock}'), ('C', '{jazz}');",
            rock = rock(),
            jazz = jazz(),
        ))
        .unwrap();
        let alpha: &[(&str, &str)] = &[("ar1", "Alpha")];
        track(&conn, ("a1", "A", "Album A", "f-a", "A/1.flac", 1000, 200.0, true, alpha, Some("Rock")));
        track(&conn, ("a2", "A", "Album A", "f-a", "A/2.flac", 1100, 210.25, false, alpha, Some("Rock")));
        track(&conn, ("a3", "A", "Album A", "f-a", "A/3.flac", 1200, 190.5, false, &[("ar1", "Alpha"), ("ar2", "Beta")], Some("Rock")));
        track(&conn, ("b1", "B", "Album B", "f-b", "B/1.flac", 1000, 200.5, false, alpha, None));
        track(&conn, ("c1", "C", "Album C", "f-a", "C/1.flac", 500, 100.0, true, &[("ar3", "Gamma")], Some("Jazz")));
        track(&conn, ("d1", "D", "Album D", "f-a", "D/1.flac", 500, 100.0, false, &[("ar4", "Delta")], None));
        conn.execute_batch(&format!(
            "INSERT INTO annotation (user_id, item_id, item_type, play_count, starred) VALUES
                 ('u1', 'a1', 'media_file', 1, 1), ('u1', 'a2', 'media_file', 2, 0), ('u1', 'C', 'album', 0, 1), ('u1', 'A', 'album', 0, 1),
                 ('u1', 'ar3', 'artist', 0, 1), ('u1', 'ar1', 'artist', 0, 1), ('u1', 'gone', 'playlist', 0, 1), ('u1', 'p1', 'playlist', 0, 1);
             INSERT INTO bookmark (user_id, item_id, item_type, position) VALUES ('u1', 'a1', 'media_file', 10), ('u1', 'a2', 'media_file', 20);
             INSERT INTO playlist (id, name, owner_id, song_count, duration, size, created_at, updated_at) VALUES
                 ('p1', 'Mix', 'u1', 4, 1, 1, '{T0}', '{T0}'), ('p2', 'Other', 'u2', 1, 200.5, 1000, '{T0}', '{T0}');
             INSERT INTO playlist_tracks (id, playlist_id, media_file_id) VALUES (1, 'p1', 'a2'), (2, 'p1', 'a1'), (3, 'p1', 'c1'), (4, 'p1', 'b1'), (1, 'p2', 'b1');"
        ))
        .unwrap();
        drop(conn);
        let artist_images = dir.join("artwork").join("artist");
        fs::create_dir_all(&artist_images).unwrap();
        fs::write(artist_images.join("gamma.jpg"), b"gamma").unwrap();
        fs::write(dir.join("artwork").join("escape.jpg"), b"not an artist image").unwrap();
        let db = Db::open(&file).unwrap();
        (dir, db)
    }

    fn strings(db: &Db, sql: &str) -> Vec<String> {
        db.read_blocking(|c| c.prepare(sql)?.query_map([], |r| r.get::<_, String>(0))?.collect()).unwrap()
    }

    fn one<T: rusqlite::types::FromSql>(db: &Db, sql: &str) -> T {
        db.read_blocking(|c| c.query_row(sql, [], |r| r.get(0))).unwrap()
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_missing_files_are_deleted_and_only_those_named() {
        let (dir, db) = fixture("by-id");
        let named = ids(&["a1", "a2", "b1", "nope"]);
        let done = delete_missing(&db, Some(&named), &dir, None).unwrap();
        assert_eq!(done, Deleted { deleted: 1, album_ids: ids(&["A"]) }, "a2 and b1 are not missing, c1 is not named");
        assert_eq!(strings(&db, "SELECT id FROM media_file ORDER BY id"), ids(&["a2", "a3", "b1", "c1", "d1"]));

        let done = delete_missing(&db, None, &dir, None).unwrap();
        assert_eq!(done, Deleted { deleted: 1, album_ids: ids(&["C"]) });
        assert_eq!(strings(&db, "SELECT id FROM media_file ORDER BY id"), ids(&["a2", "a3", "b1", "d1"]));
        assert_eq!(delete_missing(&db, None, &dir, None).unwrap().deleted, 0, "nothing missing is left");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_deleted_still_runs_the_gc_as_go_does() {
        let (dir, db) = fixture("nothing");
        assert_eq!(delete_missing(&db, Some(&[]), &dir, None).unwrap(), Deleted::default(), "an empty list is not \"all\"");
        assert_eq!(one::<i64>(&db, "SELECT count(*) FROM album WHERE id = 'E'"), 1, "an empty list does nothing at all");
        let none = delete_missing(&db, Some(&ids(&["a2"])), &dir, None).unwrap();
        assert_eq!(none.deleted, 0, "a song that is there is not deleted");
        assert_eq!(one::<i64>(&db, "SELECT count(*) FROM album WHERE id = 'E'"), 0, "the GC ran all the same: the trackless album is gone");
        assert_eq!(one::<i64>(&db, "SELECT count(*) FROM media_file WHERE missing = 1"), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_actor_no_longer_an_admin_deletes_nothing() {
        let (dir, db) = fixture("not-admin");
        db.write_blocking(|tx| {
            tx.execute_batch(
                "INSERT INTO user (id, user_name, is_admin, created_at, updated_at) VALUES ('u-was-admin', 'was', 0, '2026-01-01', '2026-01-01'),
                                                                                    ('u-admin', 'boss', 1, '2026-01-01', '2026-01-01');",
            )
        })
        .unwrap();
        let before = one::<i64>(&db, "SELECT count(*) FROM media_file WHERE missing = 1");
        assert!(matches!(delete_missing(&db, None, &dir, Some("u-was-admin")), Err(DeleteError::NotAdmin)));
        assert!(matches!(delete_missing(&db, None, &dir, Some("u-gone")), Err(DeleteError::NotAdmin)));
        // a scan begun and not ended (the column's default counts, as for Go): refused in the delete's transaction,
        // for the server itself too
        db.write_blocking(|tx| tx.execute("UPDATE library SET last_scan_started_at = '0000-00-00 00:00:00'", [])).unwrap();
        assert!(matches!(delete_missing(&db, None, &dir, Some("u-admin")), Err(DeleteError::ScanInProgress)));
        assert!(matches!(delete_missing(&db, None, &dir, None), Err(DeleteError::ScanInProgress)));
        db.write_blocking(|tx| tx.execute("UPDATE library SET last_scan_started_at = '2026-12-01 10:00:00+01:00'", [])).unwrap();
        assert!(db.read_blocking(scan_in_progress).unwrap());
        assert!(matches!(delete_missing(&db, None, &dir, Some("u-admin")), Err(DeleteError::ScanInProgress)));
        assert_eq!(one::<i64>(&db, "SELECT count(*) FROM media_file WHERE missing = 1"), before, "nothing deleted");
        // Go's ScanEnd: its zero time
        db.write_blocking(|tx| tx.execute("UPDATE library SET last_scan_started_at = ?1", [gotime::ZERO])).unwrap();
        assert!(!db.read_blocking(scan_in_progress).unwrap());
        assert_eq!(delete_missing(&db, None, &dir, Some("u-admin")).unwrap().deleted, before as u64);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_gc_tidies_up_as_navidrome_does() {
        let (dir, db) = fixture("gc");
        let before_p2: String = one(&db, "SELECT updated_at FROM playlist WHERE id = 'p2'");
        let done = delete_missing(&db, None, &dir, None).unwrap();
        assert_eq!(done.deleted, 2);
        let mut affected = done.album_ids.clone();
        affected.sort();
        assert_eq!(affected, ids(&["A", "C"]));

        // albums left without tracks are purged (C, and E which had none), their credits and tags with them
        assert_eq!(strings(&db, "SELECT id FROM album ORDER BY id"), ids(&["A", "B", "D"]));
        assert_eq!(one::<i64>(&db, "SELECT count(*) FROM album_artists WHERE album_id IN ('C', 'E')"), 0);
        assert_eq!(one::<i64>(&db, "SELECT count(*) FROM album_tags WHERE album_id = 'C'"), 0);
        // artists no album credits are purged with their library rows; the others are missing when all their albums are
        assert_eq!(strings(&db, "SELECT id FROM artist ORDER BY id"), ids(&["ar1", "ar2", "ar4", "ar6"]));
        assert_eq!(strings(&db, "SELECT artist_id FROM library_artist ORDER BY artist_id"), ids(&["ar1", "ar2", "ar4", "ar6"]));
        assert_eq!(strings(&db, "SELECT id FROM artist WHERE missing = 1"), ids(&["ar4"]), "Delta's only album is missing");
        // a purged artist's uploaded image goes; a name that leads out of the folder is left alone
        assert!(!dir.join("artwork").join("artist").join("gamma.jpg").exists());
        assert!(dir.join("artwork").join("escape.jpg").exists());
        // only the empty folder with nothing under it and nothing in it is purged
        assert_eq!(strings(&db, "SELECT id FROM folder ORDER BY id"), ids(&["f-a", "f-b", "f-images", "f-root"]));
        // annotations and bookmarks of what is gone are removed, the rest kept
        assert_eq!(
            strings(&db, "SELECT item_type || ':' || item_id FROM annotation ORDER BY 1"),
            ids(&["album:A", "artist:ar1", "media_file:a2", "playlist:p1"])
        );
        assert_eq!(strings(&db, "SELECT item_id FROM bookmark"), ids(&["a2"]));
        // a tag nothing uses any more goes, with its library counts
        assert_eq!(strings(&db, "SELECT tag_value FROM tag"), ids(&["Rock"]));
        assert_eq!(strings(&db, "SELECT tag_id FROM library_tag"), vec![rock()]);
        // the playlist that lost tracks: renumbered in order, recounted, its cover queued; the other untouched
        assert_eq!(strings(&db, "SELECT id || ':' || media_file_id FROM playlist_tracks WHERE playlist_id = 'p1' ORDER BY id"), ids(&["1:a2", "2:b1"]));
        let (count, duration, size, updated): (i64, f64, i64, String) = db
            .read_blocking(|c| {
                c.query_row("SELECT song_count, duration, size, updated_at FROM playlist WHERE id = 'p1'", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
            })
            .unwrap();
        assert_eq!((count, duration, size), (2, 410.75, 2100));
        assert_ne!(updated, T0);
        assert!(gotime::parse(&updated).is_some(), "{updated}");
        assert_eq!(
            strings(&db, "SELECT item_kind || ':' || item_id || ':' || image_type || ':' || priority || ':' || attempts || ':' || trace FROM artwork_queue"),
            ids(&["pl:p1:primary:50:0:[]"])
        );
        assert_eq!(one::<String>(&db, "SELECT updated_at FROM playlist WHERE id = 'p2'"), before_p2);
        assert_eq!(strings(&db, "SELECT media_file_id FROM playlist_tracks WHERE playlist_id = 'p2'"), ids(&["b1"]));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_changed_album_is_rewritten_and_artist_stats_refreshed() {
        let (dir, db) = fixture("refresh");
        let done = delete_missing(&db, None, &dir, None).unwrap();
        refresh_stats(&db, &done.album_ids, &default_mappings());

        type Row = (i64, f64, i64, String, String, String, String, String, String, String, String);
        let row: Row = db
            .read_blocking(|c| {
                c.query_row(
                    "SELECT song_count, duration, size, created_at, updated_at, imported_at, description, participants, tags, discs, folder_ids FROM album WHERE id = 'A'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?)),
                )
            })
            .unwrap();
        let (count, duration, size, created, updated, imported, description, participants, tags, discs, folders) = row;
        assert_eq!((count, duration, size), (2, 400.75, 2300));
        assert_eq!(created, BORN, "created_at is never written on an update");
        assert_ne!(updated, T0);
        assert_ne!(imported, T0);
        assert_eq!(description, "", "Navidrome's refresh writes the external info ToAlbum leaves empty");
        assert_eq!(participants, r#"{"albumartist":[{"id":"ar1","name":"Alpha"}],"artist":[{"id":"ar1","name":"Alpha"},{"id":"ar2","name":"Beta"}]}"#);
        assert_eq!(tags, format!(r#"{{"genre":[{{"id":"{}","value":"Rock"}}]}}"#, rock()));
        assert_eq!((discs.as_str(), folders.as_str()), (r#"{"1":""}"#, r#"["f-a"]"#));
        assert_eq!(
            strings(&db, "SELECT artist_id || ':' || role || ':' || sub_role FROM album_artists WHERE album_id = 'A' ORDER BY 1"),
            ids(&["ar1:albumartist:", "ar1:artist:", "ar2:artist:"])
        );
        assert_eq!(strings(&db, "SELECT tag_id FROM album_tags WHERE album_id = 'A'"), vec![rock()]);

        // per-library counters from the tracks left (Navidrome's "total" and "maincredit" sizes add a file once per role
        // it is credited in); Zeta, credited on an album but on no track, loses its row and is marked missing
        let stats: String = one(&db, "SELECT stats FROM library_artist WHERE artist_id = 'ar1'");
        assert_eq!(
            stats,
            r#"{"albumartist":{"a":2,"m":3,"s":3300},"artist":{"a":2,"m":3,"s":3300},"total":{"a":2,"m":3,"s":6600},"maincredit":{"a":2,"m":3,"s":6600}}"#
        );
        assert_eq!(
            one::<String>(&db, "SELECT stats FROM library_artist WHERE artist_id = 'ar2'"),
            r#"{"artist":{"a":1,"m":1,"s":1200},"total":{"a":1,"m":1,"s":1200},"maincredit":{"a":1,"m":1,"s":1200}}"#
        );
        assert_eq!(strings(&db, "SELECT artist_id FROM library_artist ORDER BY artist_id"), ids(&["ar1", "ar2", "ar4"]));
        assert_eq!(strings(&db, "SELECT id FROM artist WHERE missing = 1 ORDER BY id"), ids(&["ar4", "ar6"]));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_album_that_did_not_change_is_left_alone() {
        let (dir, db) = fixture("unchanged");
        refresh_stats(&db, &ids(&["B"]), &default_mappings());
        assert_eq!(one::<String>(&db, "SELECT description || '|' || imported_at FROM album WHERE id = 'B'"), format!("about B|{T0}"));

        // the same instant written with another offset is another time to Navidrome's hash
        db.write_blocking(|tx| tx.execute("UPDATE album SET created_at = '2025-11-25 00:22:46.7333809+00:00' WHERE id = 'B'", [])).unwrap();
        refresh_stats(&db, &ids(&["B"]), &default_mappings());
        assert_eq!(one::<String>(&db, "SELECT description FROM album WHERE id = 'B'"), "");
        assert_eq!(one::<String>(&db, "SELECT created_at FROM album WHERE id = 'B'"), "2025-11-25 00:22:46.7333809+00:00");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_album_that_cannot_be_read_stops_its_chunk() {
        let (dir, db) = fixture("broken");
        db.write_blocking(|tx| tx.execute("UPDATE media_file SET participants = 'not json' WHERE id = 'b1'", [])).unwrap();
        assert!(refresh_albums(&db, &ids(&["A", "B"]), &default_mappings()).is_err());
        assert_eq!(one::<String>(&db, "SELECT imported_at FROM album WHERE id = 'A'"), T0, "the chunk failed to load: nothing written");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn artist_images_are_removed_only_inside_their_folder() {
        let dir = temp_dir("images");
        let images = dir.join("artwork").join("artist");
        fs::create_dir_all(images.join("folder.jpg")).unwrap();
        fs::write(images.join("ok.jpg"), b"x").unwrap();
        fs::write(dir.join("artwork").join("outside.jpg"), b"x").unwrap();
        fs::write(dir.join("top.jpg"), b"x").unwrap();
        remove_artist_image(&dir, "ok.jpg");
        assert!(!images.join("ok.jpg").exists());
        for name in ["../outside.jpg", "..\\outside.jpg", "../../top.jpg", "..", ".", "", "a/../../top.jpg", "C:top.jpg", "folder.jpg"] {
            remove_artist_image(&dir, name);
        }
        assert!(dir.join("artwork").join("outside.jpg").exists());
        assert!(dir.join("top.jpg").exists());
        assert!(images.join("folder.jpg").is_dir());
        remove_artist_image(&dir, "missing.jpg");
        remove_artist_image(&dir.join("nowhere"), "ok.jpg");

        // a link inside the folder that points out of it is not followed
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(dir.join("top.jpg"), images.join("link.jpg"));
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(dir.join("top.jpg"), images.join("link.jpg"));
        if linked.is_ok() {
            remove_artist_image(&dir, "link.jpg");
            assert!(fs::symlink_metadata(images.join("link.jpg")).is_ok());
            assert!(dir.join("top.jpg").exists());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn times_are_equal_as_go_hashes_them() {
        let read = |s: &str| GoTime::hashed(GoTime::read(Some(s)));
        assert_eq!(read("2026-01-01 12:00:00Z"), read("2026-01-01 12:00:00+00:00"));
        assert_eq!(read("2026-01-01 12:00:00"), read("2026-01-01 12:00:00+00:00"));
        assert_ne!(read("2026-01-01 13:00:00+01:00"), read("2026-01-01 12:00:00+00:00"), "same instant, another zone");
        assert_eq!(read("0001-01-01 00:00:00+00:00"), None, "Go's zero time is not hashed");
        assert_eq!(read("garbage"), None);
        assert_eq!(GoTime::read(Some("2026-01-01 13:00:00.5-02:30")).map(GoTime::written).as_deref(), Some("2026-01-01 13:00:00.5-02:30"));
        assert_eq!(GoTime::read(Some("2026-01-01 13:00:00")).map(GoTime::written).as_deref(), Some("2026-01-01 13:00:00+00:00"));
    }

    #[test]
    fn json_is_read_and_written_as_go_does() {
        // (the backslash spelled apart, so that no tool along the way reads the escapes as characters)
        let escaped = format!(r#"{{"a":"Simon {b}u0026 Garfunkel {b}u003clive{b}u003e {b}u2028"}}"#, b = '\\');
        assert_eq!(go_json("{\"a\":\"Simon & Garfunkel <live> \u{2028}\"}"), escaped);
        let p = parse_participants(r#"{"artist":[{"id":"a","name":"A","subRole":"x"},{"ID":"b","Name":"B"}],"composer":[],"lyricist":null}"#).unwrap();
        assert_eq!(p.0.keys().collect::<Vec<_>>(), ["artist"], "roles without artists are left out");
        assert_eq!(p.0["artist"].iter().map(|p| (p.artist.id.as_str(), p.sub_role.as_str())).collect::<Vec<_>>(), [("a", "x"), ("b", "")]);
        assert!(parse_participants("").is_err());
        assert!(parse_participants(r#"{"artist":[{"id":1}]}"#).is_err());
        assert_eq!(parse_tags(r#"{"genre":[{"id":"1","value":"Rock"},{"id":"2","value":"Pop"}]}"#).unwrap().values("genre"), ["Rock", "Pop"]);
        assert_eq!(parse_discs(r#"{"1":"","10":"Bonus"}"#).unwrap(), Some(BTreeMap::from([(1, String::new()), (10, "Bonus".into())])));
        assert_eq!(parse_discs("null").unwrap(), None);
        assert!(parse_discs(r#"{"one":""}"#).is_err());
        assert_eq!(parse_folder_ids("[]").unwrap(), Some(HashSet::new()), "an empty list is not nil");
        assert_eq!(parse_folder_ids("null").unwrap(), None);
    }

    /// The Rust half of the differential check against Navidrome (`DELETE /api/missing`): on a copy of a database,
    /// with `SONUS_MAINTENANCE_DB` its path, `SONUS_MAINTENANCE_DATA` its data folder, and `SONUS_MAINTENANCE_IDS`
    /// the ids to delete first (comma-separated); then everything missing is deleted. Each delete is followed by the
    /// refresh, as Navidrome's background goroutine follows it.
    #[test]
    #[ignore = "run by hand, on a copy of a Navidrome database"]
    fn differential_delete_missing() {
        let (Ok(file), Ok(data)) = (std::env::var("SONUS_MAINTENANCE_DB"), std::env::var("SONUS_MAINTENANCE_DATA")) else {
            eprintln!("SONUS_MAINTENANCE_DB and SONUS_MAINTENANCE_DATA are not set: nothing to do");
            return;
        };
        let db = Db::open(Path::new(&file)).unwrap();
        // Go's deleteMissing does not look at scans, so a copy whose scan never ended (or was interrupted) is deleted
        // from too: the column is set to Go's zero time first and put back after, so the library rows stay comparable
        let started: Vec<(i64, rusqlite::types::Value)> =
            db.read_blocking(|c| c.prepare("SELECT id, last_scan_started_at FROM library")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()).unwrap();
        db.write_blocking(|tx| tx.execute("UPDATE library SET last_scan_started_at = ?1", [gotime::ZERO])).unwrap();
        let first: Vec<String> = std::env::var("SONUS_MAINTENANCE_IDS").unwrap_or_default().split(',').filter(|s| !s.is_empty()).map(String::from).collect();
        let by_id = delete_missing(&db, Some(&first), Path::new(&data), None).unwrap();
        eprintln!("by id: {by_id:?}");
        refresh_stats(&db, &by_id.album_ids, &default_mappings());
        if std::env::var("SONUS_MAINTENANCE_ALL").is_ok_and(|v| v == "1") {
            let all = delete_missing(&db, None, Path::new(&data), None).unwrap();
            eprintln!("all: {all:?}");
            refresh_stats(&db, &all.album_ids, &default_mappings());
        }
        db.write_blocking(|tx| {
            for (id, value) in &started {
                tx.execute("UPDATE library SET last_scan_started_at = ?1 WHERE id = ?2", rusqlite::params![value, id])?;
            }
            Ok(())
        })
        .unwrap();
    }
}
