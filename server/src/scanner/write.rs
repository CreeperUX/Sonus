//! Ported from Navidrome (GPL-3.0), © the Navidrome authors: the full scan of `scanner/scanner.go`,
//! `phase_1_folders.go`, `folder_entry.go`, `image_changes.go`, `phase_2_missing_tracks.go`,
//! `phase_3_refresh_albums.go`, and the SQL their repositories run (`persistence/*_repository.go`, `sql_*.go`,
//! `persistence.go::GC`).
//!
//! Step 7b (`docs/scanner.md` §7, decision 10): a full scan written into a **copy** of the frozen Go's database,
//! exactly as Go's own full scan (`navidrome scan --full`) writes it (ID scheme A1, §0). The copy is guarded by
//! `scanner::copydb`; nothing here ever touches the music folder (it is only read) or a live database.
//!
//! The order of the writes, their transactions and their SQL are Go's, one Rust function per Go step:
//! 1. `DBAnalyzePending`, `LastScanType`, `LastScanStartTime`; `ScanBegin` when no scan is in progress;
//! 2. phase 1, folder by folder in the walk's post-order, one short transaction per folder (decision 6d):
//!    the folder, its tags, artists (and `library_artist`), albums (with `CopyAttributes` and the annotations when an
//!    album id changed), tracks (updated in place by path, keeping `id`, `rowid`, `birth_time`, `created_at`), the
//!    tracks' `item_artwork` invalidated, the folder's vanished tracks marked missing, artwork queued if missing;
//!    then the folders not seen marked missing with their tracks, and artwork re-queued for changed images;
//! 3. phase 2: missing tracks matched to this scan's new rows by PID (exact content, a single pair, or the same
//!    file name), the old row taking the new path and values and keeping its id and times;
//! 4. phase 3: every album touched in this scan aggregated again from its tracks as loaded, written when it
//!    differs (`Album.Equals`); then the album and artist play counts;
//! 5. the garbage collector (a full scan always runs it), the missing-artwork safety net, the artist and tag
//!    statistics, `ScanEnd`, `PIDTrack`/`PIDAlbum`, the library's totals, `LastScanError`.
//!
//! Not here: phase 4 (playlist import, step 7d), incremental and selective scans (7c), purging missing tracks
//! (`Scanner.PurgeMissing` other than `never` is refused, 7c), deleting uploaded artist images (the garbage collector
//! deletes the artist rows; their image files belong to the server whose data folder they are in, so they are only
//! listed), and `ANALYZE` (left to Go, as the pending flag says: `docs/scanner.md` §1.1).
//!
//! Where Go itself is not deterministic (its folders are read concurrently, maps iterate at random), this follows
//! Go's walk order and sorted keys; `docs/scanner.md` §4.8 lists the cases.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, SecondsFormat};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::album::{Album, to_album};
use super::config::ScannerConfig;
use super::gojson;
use super::gorow::{AlbumKey, DbTrack, StoredTime, base_name, floor_bits, key_time, load_album_key, load_tracks, track_equals};
use super::mappings::TagMappings;
use super::metadata::{Artist, MediaFile, Metadata, Participants, Tag, Tags};
use super::tags::extract_from_path;
use super::tempdb::{detect_folder_id_style, is_panic_failure, push_warnings, read_tracks, take_warnings};
use super::walk::{FormatPolicy, WalkedAudioFile, WalkedFolder, walk_library_all};
use crate::gotime;

const UNKNOWN_ALBUM: &str = "[Unknown Album]";
const UNKNOWN_ARTIST: &str = "[Unknown Artist]";
const VARIOUS_ARTISTS: &str = "Various Artists";
/// `consts.UnknownArtistID`: hashed once, unlike the id the scanner stores (`docs/scanner.md` §3.1); Go's image-change
/// enqueue compares with this one, so it never actually skips the unknown artist.
const UNKNOWN_ARTIST_CONST_ID: &str = "7lsE5pS09fPS1VuFqwXbia";
const VARIOUS_ARTISTS_ID: &str = "63sqASlAfjbGMuLP4JhnZU";
/// `model.ArtworkPriorityScan`.
const PRIORITY_SCAN: i64 = 50;
/// Go writes `IN` lists in chunks of this many ids.
const CHUNK: usize = 200;

/// What to scan and how.
pub struct FullScanOptions<'a> {
    pub music: &'a Path,
    pub cfg: &'a ScannerConfig,
    pub threads: usize,
    /// The Go this database belongs to reads `.dff` (the `mime_types.yaml` overlay of decision 7): DFF files are
    /// imported like any other format. Without it the scan walks exactly what a stock Go walks.
    pub go_reads_dff: bool,
    /// The stored folder hashes are Go's: no Rust scan has written into this copy since it was made from Go's database
    /// (`copydb::take_folder_hashes_from_go`). Only then does an unchanged hash say Go read the folder's files as they
    /// are now.
    pub folder_hashes_from_go: bool,
}

/// A track moved by phase 2: the missing row that took the new file's place.
#[derive(Debug, Clone)]
pub struct Move {
    pub id: String,
    pub from: String,
    pub to: String,
    /// `exact` (same content), `single` (the only pair under its PID) or `same-name`.
    pub how: &'static str,
}

/// What a full scan did.
#[derive(Debug, Default)]
pub struct FullScanReport {
    pub library_id: i32,
    pub resumed: bool,
    pub folders_walked: usize,
    pub folders_scanned: usize,
    pub folders_new: usize,
    pub folders_marked_missing: usize,
    pub tracks_updated: usize,
    pub tracks_inserted: usize,
    pub tracks_marked_missing: usize,
    pub failed_files: Vec<(String, String)>,
    /// Of `failed_files`, those the database has a row for (Go read them once): their rows are left as they were,
    /// where Go, reading them, would update them. The command exits 1 when there is any.
    pub failed_with_rows: Vec<String>,
    /// Of `failed_with_rows`, each with why: those whose size or modification time is not the row's (the file changed,
    /// Go would write its new values if TagLib reads it, the row stays stale here), and those whose row is marked missing
    /// (its time is the scan's that marked it, so a change cannot be told). The command exits 2.
    pub failed_changed: Vec<String>,
    /// Why this scan's result may not be what Go writes (names that are not UTF-8, symbolic links skipped while
    /// `FollowSymlinks` is on, entries that could not be stat-ed, new files of a format TagLib takes whatever it holds
    /// that could not be read). The command exits 1 when there is any.
    pub differs_from_go: Vec<String>,
    pub panicked_files: usize,
    pub not_imported: Vec<String>,
    pub moves: Vec<Move>,
    pub albums_inserted: usize,
    pub albums_updated: usize,
    pub album_ids_changed: usize,
    pub albums_refreshed: usize,
    pub albums_unchanged: usize,
    pub artists_inserted: usize,
    pub artists_updated: usize,
    pub gc_albums: usize,
    pub gc_artists: usize,
    pub gc_folders: usize,
    pub gc_tags: usize,
    pub gc_annotations: usize,
    pub gc_bookmarks: usize,
    pub gc_playlists_renumbered: usize,
    /// Uploaded images of artists the garbage collector deleted: Go deletes these files from its data folder; a scan
    /// into a copy leaves them (they belong to the server the copy came from) and lists them.
    pub artist_images_left: Vec<String>,
    pub artwork_enqueued_missing: usize,
    pub warnings: Vec<String>,
    pub elapsed: Vec<(&'static str, Duration)>,
    pub total_elapsed: Duration,
}

fn sql(context: &str) -> impl Fn(rusqlite::Error) -> String + '_ {
    move |e| format!("{context}: {e}")
}

fn now() -> String {
    gotime::now_local()
}

/// Go's `time.Now().Format(time.RFC3339)`.
fn rfc3339(t: &DateTime<Local>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// `BEGIN IMMEDIATE`: Go's write transactions take the write lock up front (`_txlock=immediate` is not Go's DSN, but a
/// transaction that only reads first and writes later would deadlock against a concurrent writer; decision 6d).
fn tx(conn: &mut Connection) -> Result<Transaction<'_>, String> {
    conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql("begin a transaction"))
}

/// `propertyRepository.Put`: update, else insert.
fn property_put(conn: &Connection, id: &str, value: &str) -> Result<(), String> {
    let n = conn.execute("UPDATE property SET value = ?1 WHERE id = ?2", params![value, id]).map_err(sql("write a property"))?;
    if n == 0 {
        conn.execute("INSERT INTO property (id, value) VALUES (?1, ?2)", params![id, value]).map_err(sql("write a property"))?;
    }
    Ok(())
}

/// One library row as the scanner reads it.
#[derive(Debug, Clone)]
struct Library {
    id: i32,
    last_scan_started_at: StoredTime,
    full_scan_in_progress: bool,
}

fn load_library(conn: &Connection) -> Result<Library, String> {
    let mut stmt = conn.prepare("SELECT id, last_scan_started_at, full_scan_in_progress FROM library").map_err(sql("read the library"))?;
    let libs: Vec<Library> = stmt
        .query_map([], |r| {
            let started: Option<String> = r.get(1)?;
            Ok(Library {
                id: r.get(0)?,
                last_scan_started_at: StoredTime::new(started.unwrap_or_default()),
                full_scan_in_progress: r.get::<_, Option<i64>>(2)?.unwrap_or(0) != 0,
            })
        })
        .map_err(sql("read the library"))?
        .collect::<Result<_, _>>()
        .map_err(sql("read the library"))?;
    match libs.len() {
        1 => Ok(libs.into_iter().next().unwrap_or_else(|| unreachable!())),
        n => Err(format!("the database has {n} libraries; the Sonus scanner supports exactly one (docs/server-roadmap.md, decision 4)")),
    }
}

/// `model.FolderUpdateInfo` of a stored folder.
#[derive(Debug, Clone)]
struct FolderInfo {
    updated_at: StoredTime,
    hash: String,
    image_files: Vec<String>,
    images_updated_at: StoredTime,
}

/// `folderRepository.getFolderUpdateInfoAll`: every folder of the library not marked missing.
fn folder_update_info(conn: &Connection, lib_id: i32) -> Result<HashMap<String, FolderInfo>, String> {
    let mut stmt = conn
        .prepare("SELECT id, updated_at, hash, image_files, images_updated_at FROM folder WHERE library_id = ?1 AND missing = 0")
        .map_err(sql("read the folders"))?;
    let rows = stmt
        .query_map([lib_id], |r| {
            let image_files: Option<String> = r.get(3)?;
            Ok((
                r.get::<_, String>(0)?,
                FolderInfo {
                    updated_at: StoredTime::new(r.get::<_, Option<String>>(1)?.unwrap_or_default()),
                    hash: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    image_files: match image_files.as_deref() {
                        None | Some("") => Vec::new(),
                        Some(j) => serde_json::from_str(j).map_err(|e| {
                            rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, format!("folder image_files is not JSON: {e}").into())
                        })?,
                    },
                    images_updated_at: StoredTime::new(r.get::<_, Option<String>>(4)?.unwrap_or_default()),
                },
            ))
        })
        .map_err(sql("read the folders"))?;
    rows.collect::<Result<_, _>>().map_err(sql("read the folders"))
}

fn instant_or_zero(t: &StoredTime) -> DateTime<chrono::Utc> {
    if t.is_zero() { DateTime::<chrono::Utc>::MIN_UTC } else { t.at.unwrap_or(DateTime::<chrono::Utc>::MIN_UTC) }
}

/// A track read from its file for phase 1, and its album id under the previous `PIDAlbum` setting.
struct ReadTrack {
    mf: MediaFile,
    album_id_by_prev_conf: String,
}

/// Runs a full scan into `conn`, which must be a guarded copy (`copydb::open_for_scan`).
pub fn full_scan(conn: &mut Connection, opts: &FullScanOptions<'_>) -> Result<FullScanReport, String> {
    let total = Instant::now();
    let mut report = FullScanReport::default();
    check_before_scan(conn, opts.cfg)?;
    conn.execute_batch("PRAGMA foreign_keys = ON;").map_err(sql("enable foreign keys"))?;

    // controller.go / cmd/scan.go: a full scan marks ANALYZE pending before it starts (db.MarkOptimizePending).
    conn.execute("INSERT INTO property(id, value) VALUES(?1, ?2) ON CONFLICT(id) DO UPDATE SET value=excluded.value", params!["DBAnalyzePending", "1"])
        .map_err(sql("mark ANALYZE pending"))?;

    // scanner.go::scanFolders
    let start = Local::now();
    property_put(conn, "LastScanType", "full")?;
    property_put(conn, "LastScanStartTime", &rfc3339(&start))?;
    let mut lib = load_library(conn)?;
    report.library_id = lib.id;
    if lib.last_scan_started_at.is_zero() {
        let t = tx(conn)?;
        t.execute("UPDATE library SET last_scan_started_at = ?1, full_scan_in_progress = ?2 WHERE id = ?3", params![now(), true, lib.id])
            .map_err(sql("begin the library scan"))?;
        t.commit().map_err(sql("begin the library scan"))?;
        lib = load_library(conn)?;
    } else {
        report.resumed = true;
    }
    // newScanJob: a full scan counts as one in progress whatever the row says.
    lib.full_scan_in_progress = true;

    // The phases and final steps, as `run.Sequentially`: a failure stops them and is recorded in `LastScanError`, the
    // library left with its scan in progress (Go's next scan resumes it as a full one).
    let run = |conn: &mut Connection, report: &mut FullScanReport| -> Result<(), String> {
        let phase = Instant::now();
        phase_folders(conn, opts, &lib, report)?;
        report.elapsed.push(("phase 1 (folders)", phase.elapsed()));

        let phase = Instant::now();
        phase_missing(conn, &lib, opts.cfg.append_subtitle, report)?;
        report.elapsed.push(("phase 2 (moves)", phase.elapsed()));

        let phase = Instant::now();
        phase_albums(conn, opts, &lib, report)?;
        report.elapsed.push(("phase 3 (albums)", phase.elapsed()));

        let phase = Instant::now();
        garbage_collect(conn, report)?;
        enqueue_missing_artwork(conn, report)?;
        refresh_stats(conn, &mut report.warnings)?;
        update_library(conn, opts.cfg, &lib)?;
        report.elapsed.push(("final steps", phase.elapsed()));
        Ok(())
    };
    if let Err(e) = run(conn, &mut report) {
        let _ = property_put(conn, "LastScanError", &e);
        return Err(e);
    }
    property_put(conn, "LastScanError", "")?;
    report.total_elapsed = total.elapsed();
    Ok(report)
}

/// Go compares the times it stores as text (`album.imported_at > library.last_scan_at`, a new track's `created_at` >
/// `last_scan_started_at`), each written in its process's local offset. Times written here in another offset would not
/// compare as Go's do, so a scan in a timezone other than the one Go wrote its last scan time in is refused: the offset
/// stored with `library.last_scan_at` must be the one this process's timezone gives for that moment (daylight saving
/// time included).
/// What refuses a scan before it writes anything (the command checks it before it takes the copy's mark too).
pub fn check_before_scan(conn: &Connection, cfg: &ScannerConfig) -> Result<(), String> {
    if cfg.purge_missing != "never" {
        return Err(format!(
            "Scanner.PurgeMissing is {:?}: purging missing tracks is step 7c; this scan only does what Go's full scan does with the default \"never\"",
            cfg.purge_missing
        ));
    }
    if !cfg.playlists_path.is_empty() {
        return Err(format!(
            "PlaylistsPath is {:?}: Go counts a folder's playlists only where it matches (doublestar), which this scan does not do yet",
            cfg.playlists_path
        ));
    }
    check_timezone(conn)
}

fn check_timezone(conn: &Connection) -> Result<(), String> {
    use chrono::{Offset, TimeZone};
    let stored: Option<String> = conn.query_row("SELECT last_scan_at FROM library", [], |r| r.get(0)).optional().map_err(sql("read the library"))?.flatten();
    let stored = StoredTime::new(stored.unwrap_or_default());
    let Some(at) = stored.at.filter(|_| !stored.is_zero()) else { return Ok(()) };
    let written = super::gorow::stored_offset(&stored.text);
    let here = Local.offset_from_utc_datetime(&at.naive_utc()).fix();
    if written != here {
        return Err(format!(
            "Go wrote its last scan time ({}) at UTC{written}, but this process's timezone gives UTC{here} for that moment: times written \
             here would not compare as Go compares them (as text). Run with the timezone Go runs with (TZ)",
            stored.text
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------------------------------------- phase 1

/// A folder whose image files changed (`imageChangedFolder`).
struct ImageChange {
    id: String,
    path: String,
    artist_image: bool,
}

fn phase_folders(conn: &mut Connection, opts: &FullScanOptions<'_>, lib: &Library, report: &mut FullScanReport) -> Result<(), String> {
    let prev_album_pid_conf: String =
        conn.query_row("SELECT value FROM property WHERE id = 'PIDAlbum'", [], |r| r.get(0)).optional().map_err(sql("read PIDAlbum"))?.unwrap_or_default();
    let mut last_updates = folder_update_info(conn, lib.id)?;

    let style = detect_folder_id_style(conn, lib.id, opts.cfg.folder_id_style);
    let mut cfg = opts.cfg.clone();
    cfg.folder_id_style = style;
    let mappings = TagMappings::from_config(&cfg);
    let policy = if opts.go_reads_dff {
        FormatPolicy { go_reads_dff: true, ..FormatPolicy::default() }
    } else {
        FormatPolicy { go_formats_only: true, ..FormatPolicy::default() }
    };
    let walk = walk_library_all(opts.music, lib.id, &cfg, style, policy)?;
    report.folders_walked = walk.folders.len();
    if walk.non_utf8_names > 0 {
        report.differs_from_go.push(format!("{} names are not valid UTF-8: Go reads them, this scan skips them", walk.non_utf8_names));
    }
    if walk.symlinks_not_followed > 0 {
        report.differs_from_go.push(format!(
            "{} symbolic links not followed where Go follows them (a target outside the library, a directory cycle; a Windows junction)",
            walk.symlinks_not_followed
        ));
    }
    if walk.unreadable_entries > 0 {
        report.differs_from_go.push(format!(
            "{} entries could not be stat-ed: this scan skips the entry, Go skips its whole folder and the folders below it",
            walk.unreadable_entries
        ));
    }
    let with_playlists = walk.folders.iter().filter(|f| f.num_playlists > 0).count();
    if with_playlists > 0 {
        report.warnings.push(format!(
            "{with_playlists} folders hold playlists: Go's full scan would import them again (phase 4, step 7d); this scan leaves the playlists as they are"
        ));
    }
    report.warnings.extend(walk.warnings.iter().cloned());

    // isOutdated, in walk order, taking each folder's stored state out as Go's popLastUpdate does.
    let mut outdated: Vec<(usize, Option<FolderInfo>)> = Vec::new();
    for (i, f) in walk.folders.iter().enumerate() {
        let info = last_updates.remove(&f.id);
        let upd = info.as_ref().map(|i| instant_or_zero(&i.updated_at)).unwrap_or(DateTime::<chrono::Utc>::MIN_UTC);
        let stale = lib.full_scan_in_progress && upd < instant_or_zero(&lib.last_scan_started_at);
        let hash_changed = info.as_ref().map(|i| i.hash.as_str()) != Some(f.hash.as_str());
        if stale || hash_changed {
            outdated.push((i, info));
        }
    }
    report.folders_scanned = outdated.len();

    // Read the tags of every file of every outdated folder (Go: per folder, five folders at a time).
    let items: Vec<(usize, &WalkedAudioFile)> =
        outdated.iter().flat_map(|(fi, _)| walk.folders[*fi].audio_files.iter().filter(|a| a.import).map(move |a| (*fi, a))).collect();
    report.not_imported = outdated.iter().flat_map(|(fi, _)| walk.folders[*fi].audio_files.iter().filter(|a| !a.import).map(|a| a.rel_path.clone())).collect();
    let read_warnings = std::sync::Mutex::new(Vec::<String>::new());
    let (read, failed) = read_tracks(&items, opts.threads, |folder_idx, af| {
        let info = extract_from_path(&af.fs_path)?;
        push_warnings(&read_warnings, &af.rel_path, &info.warnings);
        let md = Metadata::new(&af.rel_path, &info, af.meta.clone(), &mappings);
        Ok(md.to_media_file(lib.id, &walk.folders[folder_idx].id, &cfg, &mappings))
    });
    report.warnings.extend(take_warnings(read_warnings));
    report.panicked_files = failed.iter().filter(|(_, why)| is_panic_failure(why)).count();
    let metas: HashMap<&str, (usize, &super::metadata::FileMeta)> = items.iter().map(|(fi, af)| (af.rel_path.as_str(), (*fi, &af.meta))).collect();
    // A folder whose stored hash, written by Go, is the one it has now was last processed by Go with these very files
    // (names, sizes, modification times): a file there without a row is one Go read then and did not insert. Not so
    // for hashes a Rust scan wrote, nor for a symbolic link (the hash has the link's times, not its target's).
    let unchanged_since_go: std::collections::HashSet<usize> = if opts.folder_hashes_from_go {
        outdated.iter().filter(|(fi, info)| info.as_ref().is_some_and(|i| i.hash == walk.folders[*fi].hash)).map(|(fi, _)| *fi).collect()
    } else {
        std::collections::HashSet::new()
    };
    let is_plain_file = |rel: &str| std::fs::symlink_metadata(opts.music.join(rel)).is_ok_and(|m| m.file_type().is_file());
    for (path, _) in &failed {
        let row: Option<(i64, String, bool)> = conn
            .query_row(
                "SELECT size, updated_at, missing FROM media_file WHERE library_id = ?1 AND path = ?2 ORDER BY rowid LIMIT 1",
                params![lib.id, path],
                |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<bool>>(2)?.unwrap_or(false),
                    ))
                },
            )
            .optional()
            .map_err(sql("look up a failed file"))?;
        let entry = metas.get(path.as_str());
        match row {
            Some((size, updated, missing)) => {
                report.failed_with_rows.push(path.clone());
                // the same instant, whatever offset the row was written with
                let same = entry.is_some_and(|(_, m)| m.size == size && StoredTime::new(updated).at == Some(m.mod_time.with_timezone(&chrono::Utc)));
                if missing {
                    // a missing row's time is when a scan marked it missing, not the file's
                    report.failed_changed.push(format!("{path}: its row is marked missing, so whether the file changed cannot be told"));
                } else if !same {
                    report.failed_changed.push(format!("{path}: its size or modification time is not its row's"));
                }
            }
            None if entry.is_some_and(|(fi, _)| unchanged_since_go.contains(fi)) && is_plain_file(path) => {
                report.warnings.push(format!("{path}: could not be read; Go's last scan of its folder, unchanged since, did not insert it either"));
            }
            None => {
                report.differs_from_go.push(format!("{path}: a new file that could not be read: Go inserts it if TagLib reads it"));
            }
        }
    }
    report.failed_files = failed;
    // The album id under the previous PID setting needs the metadata again only when that setting changed. With none
    // stored (no scan has finished yet) Go computes it from an empty setting: no attribute, so the same id for every
    // track (the library id alone, hashed), which no album has; its reassignment then only recomputes the new album's
    // average rating, and CopyAttributes finds nothing.
    let mut by_folder: HashMap<usize, Vec<ReadTrack>> = HashMap::new();
    for (fi, mf) in read {
        let album_id_by_prev_conf = if prev_album_pid_conf == cfg.pid_album {
            mf.album_id.clone()
        } else if prev_album_pid_conf.is_empty() {
            super::metadata::new_hash(&[&format!("{}\\", lib.id)])
        } else {
            album_id_under(&mf, &prev_album_pid_conf, opts, &cfg, &mappings)
        };
        by_folder.entry(fi).or_default().push(ReadTrack { mf, album_id_by_prev_conf });
    }

    let mut image_changes: Vec<ImageChange> = Vec::new();
    for (fi, info) in &outdated {
        let folder = &walk.folders[*fi];
        let mut tracks = by_folder.remove(fi).unwrap_or_default();
        tracks.sort_by(|a, b| a.mf.path.cmp(&b.mf.path));
        if let Err(e) = persist_folder(conn, lib, folder, tracks, &cfg, &mappings, report) {
            // Go's finalize still runs its deferred image-change enqueue after a failed folder
            enqueue_image_changes(conn, lib, style, &image_changes, report);
            return Err(e);
        }
        if let Some(info) = info {
            if let Some(artist_image) = images_changed(folder, info, &cfg.artist_art_priority) {
                image_changes.push(ImageChange { id: folder.id.clone(), path: folder.rel_path.clone(), artist_image });
            }
        } else {
            report.folders_new += 1;
        }
    }

    // finalize: folders not seen are missing, and so are their tracks; their albums are touched. Go's deferred
    // image-change enqueue runs whether or not this transaction succeeds.
    let finalize = (|| -> Result<(), String> {
        let t = tx(conn)?;
        if !last_updates.is_empty() {
            let mut ids: Vec<&String> = last_updates.keys().collect();
            ids.sort();
            report.folders_marked_missing = ids.len();
            for chunk in ids.chunks(CHUNK) {
                let stamp = now();
                exec_in(&t, "UPDATE folder SET missing = ?1, updated_at = ?2 WHERE id IN ({})", &[&true, &stamp], chunk)?;
            }
            for chunk in ids.chunks(CHUNK) {
                let stamp = now();
                let n = exec_in(
                    &t,
                    "UPDATE media_file SET missing = ?1, updated_at = ?2 WHERE folder_id IN ({}) AND missing = ?3",
                    &[&true, &stamp, &false],
                    chunk,
                )?;
                report.tracks_marked_missing += n;
            }
            t.execute(
            "UPDATE album SET imported_at = ?1 WHERE folder_ids IS NOT NULL AND EXISTS (SELECT 1 FROM json_each(folder_ids) AS je JOIN main.folder AS f ON je.value = f.id WHERE f.missing = true)",
            [now()],
        )
        .map_err(sql("touch albums of missing folders"))?;
        }
        t.commit().map_err(sql("mark missing folders"))
    })();
    enqueue_image_changes(conn, lib, style, &image_changes, report);
    finalize
}

/// `md.AlbumID(track, prevAlbumPIDConf)`: the album id the previous `PIDAlbum` setting gives this track.
fn album_id_under(mf: &MediaFile, spec: &str, opts: &FullScanOptions<'_>, cfg: &ScannerConfig, mappings: &TagMappings) -> String {
    // The metadata is read again for the rare scan whose PID setting changed; a file that cannot be read now keeps
    // the current id (no reassignment), which is what Go does when the previous id is the same.
    let path = opts.music.join(&mf.path);
    let Ok(info) = extract_from_path(&path) else { return mf.album_id.clone() };
    let meta = super::metadata::FileMeta { size: mf.size, mod_time: mf.updated_at, birth_time: mf.birth_time, birth_time_known: true };
    let md = Metadata::new(&mf.path, &info, meta, mappings);
    md.album_id(mf, spec, cfg)
}

/// `folderEntry.imagesChanged`: `Some(artist_image)` when the folder's images differ from the stored ones.
fn images_changed(folder: &WalkedFolder, info: &FolderInfo, artist_art_priority: &str) -> Option<bool> {
    let mut new_names = folder.image_files.clone();
    new_names.sort();
    let mut prev_names = info.image_files.clone();
    prev_names.sort();
    if prev_names.is_empty() && new_names.is_empty() {
        return None;
    }
    let new_at = folder.images_updated_at.map(|t| t.with_timezone(&chrono::Utc)).unwrap_or(DateTime::<chrono::Utc>::MIN_UTC);
    if prev_names == new_names && instant_or_zero(&info.images_updated_at) == new_at {
        return None;
    }
    Some(prev_names.iter().chain(new_names.iter()).any(|n| is_artist_image_file(n, artist_art_priority)))
}

/// `core/artwork/resolve.go::IsArtistImageFile`: the file name matches the last element of an `ArtistArtPriority`
/// pattern (`path.Match`, case-insensitive), `external` and `image-folder` aside.
pub fn is_artist_image_file(name: &str, artist_art_priority: &str) -> bool {
    let name = name.to_lowercase();
    artist_art_priority.to_lowercase().split(',').map(str::trim).filter(|p| !p.is_empty() && *p != "external" && *p != "image-folder").any(|pattern| {
        let base = pattern.rsplit('/').next().unwrap_or(pattern);
        go_path_match(base, &name)
    })
}

/// Go's `path.Match` for the patterns artwork priorities use (`*`, `?`, literal characters; `[` classes are taken
/// literally, which no default pattern has).
fn go_path_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    fn rec(p: &[char], n: &[char]) -> bool {
        match p.first() {
            None => n.is_empty(),
            Some('*') => (0..=n.len()).take_while(|&i| i == 0 || n[i - 1] != '/').any(|i| rec(&p[1..], &n[i..])),
            Some('?') => n.first().is_some_and(|c| *c != '/') && rec(&p[1..], &n[1..]),
            Some(c) => n.first() == Some(c) && rec(&p[1..], &n[1..]),
        }
    }
    rec(&p, &n)
}

/// Runs `template` (one `{}` for the placeholders) with `fixed` parameters first and `ids` after them.
fn exec_in(conn: &Connection, template: &str, fixed: &[&dyn rusqlite::ToSql], ids: &[&String]) -> Result<usize, String> {
    if ids.is_empty() {
        return Ok(0);
    }
    let first = fixed.len() + 1;
    let marks: Vec<String> = (0..ids.len()).map(|i| format!("?{}", first + i)).collect();
    let text = template.replacen("{}", &marks.join(","), 1);
    let mut params: Vec<&dyn rusqlite::ToSql> = fixed.to_vec();
    for id in ids {
        params.push(*id);
    }
    conn.execute(&text, params.as_slice()).map_err(|e| format!("{text}: {e}"))
}

/// The tracks of a folder as the folder's transaction writes them.
#[allow(clippy::too_many_arguments)]
fn persist_folder(
    conn: &mut Connection,
    lib: &Library,
    folder: &WalkedFolder,
    tracks: Vec<ReadTrack>,
    cfg: &ScannerConfig,
    mappings: &TagMappings,
    report: &mut FullScanReport,
) -> Result<(), String> {
    let t = tx(conn)?;
    // processFolder: the folder's rows as stored, by path (a later row wins, as in Go's map).
    let db_tracks = load_tracks(&t, "folder_id = ?1", &[&folder.id], "ORDER BY rowid").map_err(sql("load the folder's tracks"))?;
    let mut by_path: HashMap<String, DbTrack> = HashMap::new();
    for d in db_tracks {
        by_path.insert(d.mf.path.clone(), d);
    }
    let mut prev_album: HashMap<String, String> = HashMap::new();
    for af in &folder.audio_files {
        if let Some(d) = by_path.remove(&af.rel_path) {
            prev_album.insert(af.rel_path.clone(), d.mf.album_id.clone());
        }
    }
    let mut missing: Vec<DbTrack> = by_path.into_values().collect();
    missing.sort_by_key(|d| d.rowid);

    // loadTagsFromFiles: the album id map (new id -> previous id), the unique tags.
    let mut album_id_map: BTreeMap<String, String> = BTreeMap::new();
    let mut unique_tags: BTreeMap<String, Tag> = BTreeMap::new();
    for rt in &tracks {
        for tag in rt.mf.tags.flatten_all() {
            unique_tags.entry(tag.id.clone()).or_insert(tag);
        }
        let prev = prev_album.get(&rt.mf.path).cloned().unwrap_or_else(|| rt.album_id_by_prev_conf.clone());
        if prev != rt.mf.album_id && !album_id_map.contains_key(&rt.mf.album_id) {
            album_id_map.insert(rt.mf.album_id.clone(), prev);
        }
    }
    // createAlbumsFromMediaFiles, createArtistsFromMediaFiles
    let mut groups: BTreeMap<String, Vec<MediaFile>> = BTreeMap::new();
    for rt in &tracks {
        groups.entry(rt.mf.album_id.clone()).or_default().push(rt.mf.clone());
    }
    let artists: Vec<Artist> = go_artists(tracks.iter().map(|rt| &rt.mf.participants));

    // 1. the folder
    let mut queue: Vec<(&'static str, String)> = Vec::new();
    folder_put(&t, folder)?;
    // 2. its tags
    tags_add(&t, lib.id, unique_tags.values())?;
    // 3. artists
    for a in &artists {
        if artist_put(&t, a)? {
            report.artists_inserted += 1;
        } else {
            report.artists_updated += 1;
        }
        t.execute("INSERT INTO library_artist (library_id, artist_id) VALUES (?1, ?2) ON CONFLICT(library_id, artist_id) DO NOTHING", params![lib.id, a.id])
            .map_err(sql("add an artist to the library"))?;
        if a.name != UNKNOWN_ARTIST && a.name != VARIOUS_ARTISTS {
            queue.push(("ar", a.id.clone()));
        }
    }
    // 4. albums
    for group in groups.values() {
        let Some(album) = to_album(group, |k| mappings.is_album_level_tag(k)) else { continue };
        // ToAlbum's CreatedAt: the oldest file birth time of the folder's tracks (`older`), written as go-sqlite3 does.
        let created = group.iter().map(|m| StoredTime::new(gotime::format(&m.birth_time))).fold(None, |acc, b| StoredTime::older(acc, &b));
        let created_text = created.map_or_else(|| gotime::ZERO.to_string(), |c| c.canonical());
        let updated_text = group.iter().map(|m| m.updated_at).max().map_or_else(|| gotime::ZERO.to_string(), |u| gotime::format(&u));
        let row = AlbumRow { album: &album, created_at: &created_text, updated_at: &updated_text };
        if album_put(&t, &row)? {
            report.albums_inserted += 1;
        } else {
            report.albums_updated += 1;
        }
        if let Some(prev) = album_id_map.get(&album.id).filter(|p| !p.is_empty()) {
            report.album_ids_changed += 1;
            if let Err(e) = reassign_album_annotation(&t, prev, &album.id) {
                report.warnings.push(format!("Could not reassign annotations from {prev} to {} ('{}'): {e}", album.id, album.name));
            }
            if let Err(e) = copy_album_created_at(&t, prev, &album.id) {
                report.warnings.push(format!("Could not copy fields from {prev} to {} ('{}'): {e}", album.id, album.name));
            }
        }
        if album.name != UNKNOWN_ALBUM {
            queue.push(("al", album.id.clone()));
        }
    }
    // 5. tracks
    let mut track_ids: Vec<String> = Vec::with_capacity(tracks.len());
    for rt in &tracks {
        let (id, inserted) = media_file_put(&t, &rt.mf, cfg.append_subtitle)?;
        if inserted {
            report.tracks_inserted += 1;
        } else {
            report.tracks_updated += 1;
        }
        track_ids.push(id);
    }
    // A re-imported track's artwork state goes back to unresolved (errors only warn in Go).
    for chunk in track_ids.chunks(CHUNK) {
        let refs: Vec<&String> = chunk.iter().collect();
        if let Err(e) = exec_in(&t, "DELETE FROM item_artwork WHERE item_kind = ?1 AND item_id IN ({})", &[&"mf"], &refs) {
            report.warnings.push(format!("{}: could not invalidate media_file artwork: {e}", folder.rel_path));
        }
    }
    // 6. tracks that vanished from the folder
    if !missing.is_empty() {
        let ids: Vec<&String> = missing.iter().map(|d| &d.mf.id).collect();
        for chunk in ids.chunks(CHUNK) {
            let stamp = now();
            exec_in(&t, "UPDATE media_file SET missing = ?1, updated_at = ?2 WHERE id IN ({})", &[&true, &stamp], chunk)?;
        }
        report.tracks_marked_missing += missing.len();
        let albums: BTreeSet<&String> = missing.iter().map(|d| &d.mf.album_id).collect();
        let albums: Vec<&String> = albums.into_iter().collect();
        for chunk in albums.chunks(CHUNK) {
            let stamp = now();
            exec_in(&t, "UPDATE album SET imported_at = ?1 WHERE id IN ({})", &[&stamp], chunk)?;
        }
    }
    // 7. artwork, queued only where none is stored (a full scan: EnqueueIfMissing)
    if let Err(e) = enqueue_if_missing(&t, &queue) {
        report.warnings.push(format!("{}: could not enqueue artwork resolution: {e}", folder.rel_path));
    }
    t.commit().map_err(sql("commit the folder"))?;
    Ok(())
}

/// `createArtistsFromMediaFiles` + `Participants.AllArtists`: the tracks' participants merged (a role keeps the first
/// artist of each id and sub-role, nothing else merged), then every role's artists, sorted by id (stable), the first
/// of each id kept whole. Go walks its maps (tracks of a folder, roles) in random order; here tracks go by path and
/// roles in name order, one of Go's possible orders.
fn go_artists<'a>(participants: impl Iterator<Item = &'a Participants>) -> Vec<Artist> {
    let mut merged: BTreeMap<&str, (BTreeSet<String>, Vec<&Artist>)> = BTreeMap::new();
    for p in participants {
        for (role, list) in &p.0 {
            let entry = merged.entry(role.as_str()).or_default();
            for part in list {
                if entry.0.insert(format!("{}{}", part.artist.id, part.sub_role)) {
                    entry.1.push(&part.artist);
                }
            }
        }
    }
    let mut all: Vec<&Artist> = merged.into_values().flat_map(|(_, list)| list).collect();
    all.sort_by(|a, b| a.id.cmp(&b.id));
    all.dedup_by(|a, b| a.id == b.id);
    all.into_iter().cloned().collect()
}

/// `folderRepository.Put` of `folderEntry.toFolder()`: every column but `created_at` on update.
fn folder_put(t: &Transaction<'_>, f: &WalkedFolder) -> Result<(), String> {
    let image_files = gojson::string_array(&f.image_files);
    let images_updated_at = f.images_updated_at.as_ref().map_or_else(|| gotime::ZERO.to_string(), gotime::format);
    let stamp = now();
    let n = t
        .execute(
            "UPDATE folder SET id = ?1, library_id = ?2, path = ?3, name = ?4, parent_id = ?5, num_audio_files = ?6, num_playlists = ?7,
                    image_files = ?8, images_updated_at = ?9, hash = ?10, missing = ?11, updated_at = ?12
             WHERE id = ?1",
            params![f.id, f.library_id, f.path, f.name, f.parent_id, f.num_audio_files, f.num_playlists, image_files, images_updated_at, f.hash, false, stamp],
        )
        .map_err(sql("update a folder"))?;
    if n == 0 {
        let created = now();
        t.execute(
            "INSERT INTO folder (id, library_id, path, name, parent_id, num_audio_files, num_playlists, image_files, images_updated_at, hash,
                                 missing, updated_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                f.id,
                f.library_id,
                f.path,
                f.name,
                f.parent_id,
                f.num_audio_files,
                f.num_playlists,
                image_files,
                images_updated_at,
                f.hash,
                false,
                stamp,
                created
            ],
        )
        .map_err(sql("insert a folder"))?;
    }
    Ok(())
}

/// `tagRepository.Add`: the tags and their `library_tag` rows, existing ones left alone.
fn tags_add<'a>(t: &Transaction<'_>, lib_id: i32, tags: impl Iterator<Item = &'a Tag>) -> Result<(), String> {
    let mut tag_stmt =
        t.prepare_cached("INSERT INTO tag (id, tag_name, tag_value) VALUES (?1, ?2, ?3) ON CONFLICT (id) DO NOTHING").map_err(sql("add tags"))?;
    let mut lib_stmt = t
        .prepare_cached(
            "INSERT INTO library_tag (tag_id, library_id, album_count, media_file_count) VALUES (?1, ?2, 0, 0) ON CONFLICT (tag_id, library_id) DO NOTHING",
        )
        .map_err(sql("add library tags"))?;
    for tag in tags {
        tag_stmt.execute(params![tag.id, tag.tag_name, tag.tag_value]).map_err(sql("add a tag"))?;
        lib_stmt.execute(params![tag.id, lib_id]).map_err(sql("add a library tag"))?;
    }
    Ok(())
}

/// `artistRepository.Put(&artist, "name", "mbz_artist_id", "sort_artist_name", "order_artist_name", "full_text",
/// "search_normalized", "updated_at")`: an empty sort name or MusicBrainz id is never written (`PostMapArgs`), on
/// update or insert. True when the artist was inserted.
fn artist_put(t: &Transaction<'_>, a: &Artist) -> Result<bool, String> {
    let stamp = now();
    let mut sets = vec!["name = ?2", "order_artist_name = ?3", "full_text = ?4", "search_normalized = ?5", "updated_at = ?6", "id = ?1"];
    let mut values: Vec<&dyn rusqlite::ToSql> = Vec::new();
    let (full_text, normalized) = (a.full_text(), a.search_normalized());
    values.extend([&a.id as &dyn rusqlite::ToSql, &a.name, &a.order_artist_name, &full_text, &normalized, &stamp]);
    if !a.sort_artist_name.is_empty() {
        sets.push("sort_artist_name = ?7");
    }
    if !a.mbz_artist_id.is_empty() {
        sets.push("mbz_artist_id = ?8");
    }
    values.push(&a.sort_artist_name);
    values.push(&a.mbz_artist_id);
    let update = format!("UPDATE artist SET {} WHERE id = ?1", sets.join(", "));
    let n = t.execute(&update, bound(&update, &values).as_slice()).map_err(sql("update an artist"))?;
    if n > 0 {
        return Ok(false);
    }
    let mut cols = vec![
        "id",
        "name",
        "order_artist_name",
        "full_text",
        "search_normalized",
        "biography",
        "small_image_url",
        "medium_image_url",
        "large_image_url",
        "external_url",
        "similar_artists",
        "external_info_updated_at",
        "missing",
        "uploaded_image",
        "created_at",
        "updated_at",
    ];
    let mut marks = vec!["?1", "?2", "?3", "?4", "?5", "''", "''", "''", "''", "''", "'[]'", "NULL", "0", "''", "?6", "?6"];
    if !a.sort_artist_name.is_empty() {
        cols.push("sort_artist_name");
        marks.push("?7");
    }
    if !a.mbz_artist_id.is_empty() {
        cols.push("mbz_artist_id");
        marks.push("?8");
    }
    let insert = format!("INSERT INTO artist ({}) VALUES ({})", cols.join(", "), marks.join(", "));
    t.execute(&insert, bound(&insert, &values).as_slice()).map_err(sql("insert an artist"))?;
    Ok(true)
}

/// The parameters up to the highest `?N` the statement uses (SQLite counts parameters up to that one).
fn bound<'a>(sql_text: &str, vals: &[&'a dyn rusqlite::ToSql]) -> Vec<&'a dyn rusqlite::ToSql> {
    let max = (1..=vals.len()).filter(|i| sql_text.contains(&format!("?{i}"))).max().unwrap_or(0);
    vals[..max].to_vec()
}

/// An album as `albumRepository.Put` writes it.
struct AlbumRow<'a> {
    album: &'a Album,
    /// Written only when the album is inserted (`selectUpdateColumns` drops it from every update).
    created_at: &'a str,
    updated_at: &'a str,
}

/// `albumRepository.Put`: `imported_at` now, every column of `model.Album` (its external information emptied, as the
/// scanner's album has none), `created_at` only on insert; then its `album_artists` and `album_tags`. True when the
/// album was inserted.
fn album_put(t: &Transaction<'_>, row: &AlbumRow<'_>) -> Result<bool, String> {
    let al = row.album;
    let imported = now();
    let full_text = al.full_text();
    let search_participants = al.search_participants();
    let search_normalized = al.search_normalized();
    let discs = al.discs_json();
    let folder_ids = al.folder_ids_json();
    let tags = al.tags.to_db_json();
    let participants = al.participants.to_db_json();
    let duration = f64::from(al.duration);
    let values: [&dyn rusqlite::ToSql; 44] = [
        &al.id,
        &al.library_id,
        &al.name,
        &al.embed_art_path,
        &al.album_artist_id,
        &al.album_artist,
        &al.max_year,
        &al.min_year,
        &al.date,
        &al.max_original_year,
        &al.min_original_year,
        &al.original_date,
        &al.release_date,
        &al.compilation,
        &al.comment,
        &al.song_count,
        &duration,
        &al.size,
        &discs,
        &al.sort_album_name,
        &al.sort_album_artist_name,
        &al.order_album_name,
        &al.order_album_artist_name,
        &al.catalog_num,
        &al.mbz_album_id,
        &al.mbz_album_artist_id,
        &al.mbz_album_type,
        &al.mbz_album_comment,
        &al.mbz_release_group_id,
        &folder_ids,
        &al.explicit_status,
        &al.rg_album_gain,
        &al.rg_album_peak,
        &tags,
        &participants,
        &al.missing,
        &imported,
        &row.updated_at,
        &full_text,
        &search_participants,
        &search_normalized,
        &"",
        &Option::<String>::None,
        &row.created_at,
    ];
    const COLS: [&str; 41] = [
        "id",
        "library_id",
        "name",
        "embed_art_path",
        "album_artist_id",
        "album_artist",
        "max_year",
        "min_year",
        "date",
        "max_original_year",
        "min_original_year",
        "original_date",
        "release_date",
        "compilation",
        "comment",
        "song_count",
        "duration",
        "size",
        "discs",
        "sort_album_name",
        "sort_album_artist_name",
        "order_album_name",
        "order_album_artist_name",
        "catalog_num",
        "mbz_album_id",
        "mbz_album_artist_id",
        "mbz_album_type",
        "mbz_album_comment",
        "mbz_release_group_id",
        "folder_ids",
        "explicit_status",
        "rg_album_gain",
        "rg_album_peak",
        "tags",
        "participants",
        "missing",
        "imported_at",
        "updated_at",
        "full_text",
        "search_participants",
        "search_normalized",
    ];
    // The external-information columns and the genre: empty strings, and NULL for the time (?42, ?43).
    let empty_cols = ["genre", "description", "small_image_url", "medium_image_url", "large_image_url", "external_url"];
    let mut sets: Vec<String> = COLS.iter().enumerate().map(|(i, c)| format!("{c} = ?{}", i + 1)).collect();
    sets.extend(empty_cols.iter().map(|c| format!("{c} = ?42")));
    sets.push("external_info_updated_at = ?43".to_string());
    let update = format!("UPDATE album SET {} WHERE id = ?1", sets.join(", "));
    let n = t.execute(&update, &values[..43]).map_err(sql("update an album"))?;
    let inserted = if n == 0 {
        let mut cols: Vec<&str> = COLS.to_vec();
        let mut marks: Vec<String> = (1..=COLS.len()).map(|i| format!("?{i}")).collect();
        for c in empty_cols {
            cols.push(c);
            marks.push("?42".into());
        }
        cols.push("external_info_updated_at");
        marks.push("?43".into());
        cols.push("created_at");
        marks.push("?44".into());
        let insert = format!("INSERT INTO album ({}) VALUES ({})", cols.join(", "), marks.join(", "));
        t.execute(&insert, &values[..]).map_err(sql("insert an album"))?;
        true
    } else {
        false
    };
    update_participants(t, "album", &al.id, &al.participants)?;
    update_tags(t, "album", &al.id, &al.tags)?;
    Ok(inserted)
}

/// `sqlRepository.updateParticipants`: the item's `<table>_artists` rows replaced, artists not stored skipped.
fn update_participants(t: &Transaction<'_>, table: &str, item_id: &str, p: &Participants) -> Result<(), String> {
    t.execute(&format!("DELETE FROM {table}_artists WHERE {table}_id = ?1"), [item_id]).map_err(sql("clear participants"))?;
    let mut flat = String::from("[");
    let mut first = true;
    for (role, list) in &p.0 {
        for part in list {
            if !first {
                flat.push(',');
            }
            first = false;
            flat.push_str(&format!("{{\"artist_id\":{},\"role\":{}", gojson::string(&part.artist.id), gojson::string(role)));
            if !part.sub_role.is_empty() {
                flat.push_str(&format!(",\"sub_role\":{}", gojson::string(&part.sub_role)));
            }
            flat.push('}');
        }
    }
    flat.push(']');
    if first {
        return Ok(());
    }
    let insert = format!(
        "INSERT INTO {table}_artists ({table}_id, artist_id, role, sub_role)
         SELECT ?1, json_extract(value, '$.artist_id') as artist_id, json_extract(value, '$.role') as role,
                COALESCE(json_extract(value, '$.sub_role'), '') as sub_role
         FROM json_each(?2)
         JOIN artist ON artist.id = json_extract(value, '$.artist_id')
         ON CONFLICT (artist_id, {table}_id, role, sub_role) DO NOTHING"
    );
    t.execute(&insert, params![item_id, flat]).map_err(sql("write participants"))?;
    Ok(())
}

/// `sqlRepository.updateTags`: the item's genre rows in `<table>_tags` replaced, tags not stored skipped.
fn update_tags(t: &Transaction<'_>, table: &str, item_id: &str, tags: &Tags) -> Result<(), String> {
    t.execute(&format!("DELETE FROM {table}_tags WHERE {table}_id = ?1"), [item_id]).map_err(sql("clear tag links"))?;
    let ids: Vec<String> = tags.values("genre").iter().map(|v| Tag::new("genre", v).id).collect();
    if ids.is_empty() {
        return Ok(());
    }
    let insert = format!(
        "INSERT INTO {table}_tags ({table}_id, tag_id)
         SELECT ?1, value FROM json_each(?2)
         JOIN tag ON tag.id = value
         ON CONFLICT ({table}_id, tag_id) DO NOTHING"
    );
    t.execute(&insert, params![item_id, gojson::string_array(&ids)]).map_err(sql("write tag links"))?;
    Ok(())
}

/// `sqlRepository.ReassignAnnotation` for albums: the old album's annotations move to the new id (a user who
/// annotated both keeps the new one's), and the new album's average rating follows.
fn reassign_album_annotation(t: &Transaction<'_>, prev: &str, new: &str) -> Result<(), String> {
    if prev == new || prev.is_empty() || new.is_empty() {
        return Ok(());
    }
    t.execute("update or ignore annotation set item_id = ?1 where item_type = ?2 and item_id = ?3", params![new, "album", prev])
        .map_err(sql("reassign album annotations"))?;
    t.execute(
        "UPDATE album SET average_rating = coalesce((select round(avg(rating), 2) from annotation where item_id = ?1 and item_type = ?2 and rating > 0), 0) WHERE id = ?3",
        params![new, "album", new],
    )
    .map_err(sql("update the album's average rating"))?;
    Ok(())
}

/// `albumRepository.CopyAttributes(prev, new, "created_at")`: the old album's stored text, unless it is empty or
/// Go's zero time; nothing when the old album is gone.
fn copy_album_created_at(t: &Transaction<'_>, prev: &str, new: &str) -> Result<(), String> {
    let from: Option<Option<String>> = t
        .query_row("SELECT cast(created_at as text) as created_at FROM album WHERE id = ?1", [prev], |r| r.get(0))
        .optional()
        .map_err(sql("read an album's created_at"))?;
    let Some(Some(v)) = from else { return Ok(()) };
    if v.is_empty() || v.starts_with("0001-") {
        return Ok(());
    }
    t.execute("UPDATE album SET created_at = ?1 WHERE id = ?2", params![v, new]).map_err(sql("copy an album's created_at"))?;
    Ok(())
}

/// The `media_file` columns Go writes, in the order [`media_file_values`] gives them; `created_at` and `birth_time`
/// last (insert only).
const MF_COLS: [&str; 66] = [
    "id",
    "pid",
    "library_id",
    "folder_id",
    "path",
    "title",
    "album",
    "artist_id",
    "artist",
    "album_artist_id",
    "album_artist",
    "album_id",
    "has_cover_art",
    "track_number",
    "disc_number",
    "disc_subtitle",
    "year",
    "date",
    "original_year",
    "original_date",
    "release_year",
    "release_date",
    "size",
    "suffix",
    "duration",
    "bit_rate",
    "sample_rate",
    "bit_depth",
    "channels",
    "codec",
    "probe_data",
    "genre",
    "sort_title",
    "sort_album_name",
    "sort_artist_name",
    "sort_album_artist_name",
    "order_title",
    "order_album_name",
    "order_artist_name",
    "order_album_artist_name",
    "compilation",
    "comment",
    "lyrics",
    "bpm",
    "explicit_status",
    "catalog_num",
    "mbz_recording_id",
    "mbz_release_track_id",
    "mbz_album_id",
    "mbz_release_group_id",
    "mbz_artist_id",
    "mbz_album_artist_id",
    "mbz_album_type",
    "mbz_album_comment",
    "rg_album_gain",
    "rg_album_peak",
    "rg_track_gain",
    "rg_track_peak",
    "tags",
    "participants",
    "missing",
    "updated_at",
    "full_text",
    "search_participants",
    "search_normalized",
    "created_at",
];

/// What `dbMediaFile` maps a track to, besides the track's own fields.
struct TrackExtras {
    genre: String,
    probe_data: String,
    updated_at: String,
    created_at: String,
    birth_time: String,
}

/// Writes `mf` as `mediaFileRepository.Put` does: by `id` when it has one (a moved track), else the row at its path
/// (`putByMatch`, missing or not) updated in place, or a new row with a random id. Returns the id and whether the row
/// was inserted.
fn write_track(t: &Transaction<'_>, mf: &MediaFile, id: Option<&str>, extra: &TrackExtras, append_subtitle: bool) -> Result<(String, bool), String> {
    let existing: Option<String> = match id {
        Some(id) => Some(id.to_string()),
        None => t
            .query_row("SELECT id FROM media_file WHERE library_id = ?1 AND path = ?2 ORDER BY rowid LIMIT 1", params![mf.library_id, mf.path], |r| r.get(0))
            .optional()
            .map_err(sql("find a track by path"))?,
    };
    let full_text = mf.full_text(append_subtitle);
    let search_participants = mf.search_participants();
    let search_normalized = mf.search_normalized(append_subtitle);
    let tags = mf.tags.to_db_json();
    let participants = mf.participants.to_db_json();
    let duration = f64::from(mf.duration);
    let new_id;
    let row_id: &str = match &existing {
        Some(id) => id,
        None => {
            new_id = crate::id::new_random().map_err(|e| format!("a random track id: {e}"))?;
            &new_id
        }
    };
    let values: [&dyn rusqlite::ToSql; 67] = [
        &row_id,
        &mf.pid,
        &mf.library_id,
        &mf.folder_id,
        &mf.path,
        &mf.title,
        &mf.album,
        &mf.artist_id,
        &mf.artist,
        &mf.album_artist_id,
        &mf.album_artist,
        &mf.album_id,
        &mf.has_cover_art,
        &mf.track_number,
        &mf.disc_number,
        &mf.disc_subtitle,
        &mf.year,
        &mf.date,
        &mf.original_year,
        &mf.original_date,
        &mf.release_year,
        &mf.release_date,
        &mf.size,
        &mf.suffix,
        &duration,
        &mf.bit_rate,
        &mf.sample_rate,
        &mf.bit_depth,
        &mf.channels,
        &mf.codec,
        &extra.probe_data,
        &extra.genre,
        &mf.sort_title,
        &mf.sort_album_name,
        &mf.sort_artist_name,
        &mf.sort_album_artist_name,
        &mf.order_title,
        &mf.order_album_name,
        &mf.order_artist_name,
        &mf.order_album_artist_name,
        &mf.compilation,
        &mf.comment,
        &mf.lyrics,
        &mf.bpm,
        &mf.explicit_status,
        &mf.catalog_num,
        &mf.mbz_recording_id,
        &mf.mbz_release_track_id,
        &mf.mbz_album_id,
        &mf.mbz_release_group_id,
        &mf.mbz_artist_id,
        &mf.mbz_album_artist_id,
        &mf.mbz_album_type,
        &mf.mbz_album_comment,
        &mf.rg_album_gain,
        &mf.rg_album_peak,
        &mf.rg_track_gain,
        &mf.rg_track_peak,
        &tags,
        &participants,
        &mf.missing,
        &extra.updated_at,
        &full_text,
        &search_participants,
        &search_normalized,
        &extra.created_at,
        &extra.birth_time,
    ];
    let mut inserted = false;
    let mut updated = 0;
    if existing.is_some() {
        let sets: Vec<String> = MF_COLS[..65].iter().enumerate().map(|(i, c)| format!("{c} = ?{}", i + 1)).collect();
        let update = format!("UPDATE media_file SET {} WHERE id = ?1", sets.join(", "));
        updated = t.execute(&update, &values[..65]).map_err(sql("update a track"))?;
    }
    if updated == 0 {
        let mut cols: Vec<&str> = MF_COLS.to_vec();
        cols.push("birth_time");
        let marks: Vec<String> = (1..=cols.len()).map(|i| format!("?{i}")).collect();
        let insert = format!("INSERT INTO media_file ({}) VALUES ({})", cols.join(", "), marks.join(", "));
        t.execute(&insert, &values[..]).map_err(sql("insert a track"))?;
        inserted = true;
    }
    update_participants(t, "media_file", row_id, &mf.participants)?;
    update_tags(t, "media_file", row_id, &mf.tags)?;
    Ok((row_id.to_string(), inserted))
}

/// Phase 1's `mfRepo.Put` of a track read from its file: no genre, no probe data (a re-import clears it), its file
/// times, and `created_at` now for a new row (`Put` sets it when zero).
fn media_file_put(t: &Transaction<'_>, mf: &MediaFile, append_subtitle: bool) -> Result<(String, bool), String> {
    let extra = TrackExtras {
        genre: String::new(),
        probe_data: String::new(),
        updated_at: gotime::format(&mf.updated_at),
        created_at: now(),
        birth_time: gotime::format(&mf.birth_time),
    };
    write_track(t, mf, None, &extra, append_subtitle)
}

/// `artworkQueueRepository.EnqueueIfMissing`: queue items with no stored artwork state, leaving queued ones alone.
fn enqueue_if_missing(t: &Transaction<'_>, items: &[(&'static str, String)]) -> Result<(), String> {
    for chunk in items.chunks(100) {
        let stamp = now();
        let rows: Vec<String> = (0..chunk.len()).map(|i| format!("(?{},?{},?{},?{})", i * 4 + 1, i * 4 + 2, i * 4 + 3, i * 4 + 4)).collect();
        let n = chunk.len() * 4;
        let text = format!(
            "WITH new_items(item_kind, item_id, image_type, priority) AS (VALUES {}) INSERT INTO artwork_queue (item_kind, item_id, image_type, priority, attempts, retry_at, enqueued_at) SELECT n.item_kind, n.item_id, n.image_type, n.priority, 0, ?{}, ?{}
			FROM new_items n
			WHERE NOT EXISTS (
				SELECT 1 FROM item_artwork ia
				WHERE ia.item_kind = n.item_kind AND ia.item_id = n.item_id AND ia.image_type = n.image_type) ON CONFLICT (item_kind, item_id, image_type) DO NOTHING",
            rows.join(","),
            n + 1,
            n + 2
        );
        let mut params: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(n + 2);
        for (kind, id) in chunk {
            params.push(kind);
            params.push(id);
            params.push(&"primary");
            params.push(&PRIORITY_SCAN);
        }
        params.push(&stamp);
        params.push(&stamp);
        t.execute(&text, params.as_slice()).map_err(sql("enqueue artwork"))?;
    }
    Ok(())
}

/// `artworkQueueRepository.Enqueue`: queue items afresh (a queued one restarts its retries).
fn enqueue(conn: &Connection, items: &[(&'static str, String)]) -> Result<(), String> {
    for chunk in items.chunks(100) {
        let stamp = now();
        let rows: Vec<String> = (0..chunk.len())
            .map(|i| format!("(?{},?{},?{},?{},?{},?{},?{})", i * 7 + 1, i * 7 + 2, i * 7 + 3, i * 7 + 4, i * 7 + 5, i * 7 + 6, i * 7 + 7))
            .collect();
        let text = format!(
            "INSERT INTO artwork_queue (item_kind,item_id,image_type,priority,attempts,retry_at,enqueued_at) VALUES {} ON CONFLICT (item_kind, item_id, image_type) DO UPDATE SET
		priority = MAX(priority, excluded.priority), retry_at = excluded.retry_at,
		attempts = 0, enqueued_at = excluded.enqueued_at, trace = '[]'",
            rows.join(",")
        );
        let mut params: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() * 7);
        for (kind, id) in chunk {
            params.push(kind);
            params.push(id);
            params.push(&"primary");
            params.push(&PRIORITY_SCAN);
            params.push(&0i64);
            params.push(&stamp);
            params.push(&stamp);
        }
        conn.execute(&text, params.as_slice()).map_err(sql("enqueue artwork"))?;
    }
    Ok(())
}

/// `imageChangeCollector.enqueue`: albums with tracks in (or right below) folders whose images changed, and the sole
/// album artist of albums in the subtree of folders whose artist image changed. Best effort, as in Go.
fn enqueue_image_changes(conn: &Connection, lib: &Library, style: super::config::FolderIdStyle, changes: &[ImageChange], report: &mut FullScanReport) {
    if changes.is_empty() {
        return;
    }
    let mut items: Vec<(&'static str, String)> = Vec::new();
    let ids: Vec<&String> = changes.iter().map(|c| &c.id).collect();
    for chunk in ids.chunks(CHUNK) {
        let n = chunk.len();
        let a: Vec<String> = (0..n).map(|i| format!("?{}", i + 3)).collect();
        let b: Vec<String> = (0..n).map(|i| format!("?{}", i + 3 + n)).collect();
        let text = format!(
            "SELECT distinct album_id FROM media_file WHERE (missing = ?1 AND folder_id IN (SELECT f.id FROM folder f WHERE (f.library_id = ?2 AND f.missing = ?1 AND (f.id IN ({}) OR f.parent_id IN ({})))))",
            a.join(","),
            b.join(",")
        );
        let mut params: Vec<&dyn rusqlite::ToSql> = vec![&false, &lib.id];
        params.extend(chunk.iter().map(|id| *id as &dyn rusqlite::ToSql));
        params.extend(chunk.iter().map(|id| *id as &dyn rusqlite::ToSql));
        match conn.prepare(&text).and_then(|mut s| s.query_map(params.as_slice(), |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()) {
            Ok(albums) => items.extend(albums.into_iter().map(|id| ("al", id))),
            Err(e) => {
                report.warnings.push(format!("could not map image changes to artwork items: {e}"));
                return;
            }
        }
    }
    let artist_paths: Vec<&String> = changes.iter().filter(|c| c.artist_image).map(|c| &c.path).collect();
    for chunk in artist_paths.chunks(100) {
        let whole_library = chunk.iter().any(|p| clean_path(p) == ".");
        let mut params: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(1i64), Box::new(lib.id), Box::new(false)];
        let mut conds: Vec<String> = Vec::new();
        if !whole_library {
            for p in chunk {
                let clean = clean_path(p);
                let fid = super::metadata::folder_id(lib.id, &clean, style);
                let base = params.len();
                conds.push(format!("folder.id = ?{} OR folder.path = ?{} OR folder.path LIKE ?{} ESCAPE '\\'", base + 1, base + 2, base + 3));
                params.push(Box::new(fid));
                params.push(Box::new(clean.clone()));
                params.push(Box::new(format!("{}/%", escape_like(&clean))));
            }
        }
        let subtree = if whole_library {
            "(folder.library_id = ?2 AND folder.missing = ?3)".to_string()
        } else {
            format!("(folder.library_id = ?2 AND folder.missing = ?3 AND ({}))", conds.join(" OR "))
        };
        let text = format!(
            "SELECT distinct json_extract(participants, '$.albumartist[0].id') FROM album WHERE (json_array_length(participants, '$.albumartist') = ?1 AND exists (select 1 from json_each(album.folder_ids) je join folder on folder.id = je.value where {subtree}))"
        );
        let refs: Vec<&dyn rusqlite::ToSql> = params.iter().map(|b| b.as_ref()).collect();
        match conn.prepare(&text).and_then(|mut s| s.query_map(refs.as_slice(), |r| r.get::<_, Option<String>>(0))?.collect::<Result<Vec<_>, _>>()) {
            Ok(artists) => {
                for id in artists.into_iter().flatten() {
                    if id.is_empty() || id == UNKNOWN_ARTIST_CONST_ID || id == VARIOUS_ARTISTS_ID {
                        continue;
                    }
                    items.push(("ar", id));
                }
            }
            Err(e) => report.warnings.push(format!("could not map image changes to artists: {e}")),
        }
    }
    if let Err(e) = enqueue(conn, &items) {
        report.warnings.push(format!("could not enqueue artwork for image changes: {e}"));
    }
}

/// Go's `path.Clean(strings.TrimPrefix(p, "/"))` for a library-relative slash path.
fn clean_path(p: &str) -> String {
    let p = p.strip_prefix('/').unwrap_or(p);
    let mut out: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|l| *l != "..") {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            x => out.push(x),
        }
    }
    if out.is_empty() { ".".to_string() } else { out.join("/") }
}

/// `escapeLikePrefix`.
fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

// ------------------------------------------------------------------------------------------------- phase 2

fn phase_missing(conn: &mut Connection, lib: &Library, append_subtitle: bool, report: &mut FullScanReport) -> Result<(), String> {
    // GetMissingAndMatching: every row whose PID a missing row has, missing or added in this scan, by PID.
    let rows = load_tracks(
        conn,
        "pid in (SELECT pid FROM media_file WHERE media_file.missing = ?1 AND library_id = ?2)
         AND (missing = ?1 OR media_file.created_at > (SELECT library.last_scan_started_at FROM library WHERE library.id = media_file.library_id))",
        &[&true, &lib.id],
        "ORDER BY pid, rowid",
    )
    .map_err(sql("load missing tracks"))?;
    let mut groups: Vec<(String, Vec<DbTrack>, Vec<DbTrack>)> = Vec::new();
    for row in rows {
        if groups.last().is_none_or(|g| g.0 != row.mf.pid) {
            groups.push((row.mf.pid.clone(), Vec::new(), Vec::new()));
        }
        let Some(g) = groups.last_mut() else { continue };
        if row.mf.missing {
            g.1.push(row);
        } else {
            g.2.push(row);
        }
    }
    let mut reassigned_albums: BTreeSet<String> = BTreeSet::new();
    for (pid, missing, matched) in groups {
        if pid.is_empty() || missing.is_empty() {
            continue;
        }
        let mut used: BTreeSet<String> = BTreeSet::new();
        for ms in &missing {
            let mut exact: Option<&DbTrack> = None;
            let mut equivalent: Option<&DbTrack> = None;
            for mt in &matched {
                if used.contains(&mt.mf.id) {
                    continue;
                }
                if track_equals(ms, mt) {
                    exact = Some(mt);
                    break;
                }
                if base_name(&ms.mf.path) == base_name(&mt.mf.path) {
                    equivalent = Some(mt);
                }
            }
            let chosen = if let Some(e) = exact {
                Some((e, "exact"))
            } else if missing.len() == 1 && matched.len() == 1 && !used.contains(&matched[0].mf.id) {
                Some((&matched[0], "single"))
            } else {
                equivalent.map(|e| (e, "same-name"))
            };
            if let Some((target, how)) = chosen {
                move_matched(conn, target, ms, &mut reassigned_albums, append_subtitle, &mut report.warnings)?;
                used.insert(target.mf.id.clone());
                report.moves.push(Move { id: ms.mf.id.clone(), from: ms.mf.path.clone(), to: target.mf.path.clone(), how });
            }
        }
    }
    Ok(())
}

/// `moveMatched`: the missing row takes the new row's path and values (keeping its id, `created_at` and
/// `birth_time`), the new row is deleted, and when the album id changed the old album's annotations and
/// `created_at` follow (once per new album).
fn move_matched(
    conn: &mut Connection,
    target: &DbTrack,
    missing: &DbTrack,
    reassigned: &mut BTreeSet<String>,
    append_subtitle: bool,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    let old_album = &missing.mf.album_id;
    let new_album = &target.mf.album_id;
    let reassign = old_album != new_album && reassigned.insert(new_album.clone());
    let t = tx(conn)?;
    let mut moved = target.mf.clone();
    moved.id = missing.mf.id.clone();
    let extra = TrackExtras {
        genre: target.genre.clone(),
        probe_data: target.probe_data.clone(),
        updated_at: target.updated_at.canonical(),
        created_at: missing.created_at.canonical(),
        birth_time: target.birth_time.canonical(),
    };
    write_track(&t, &moved, Some(&missing.mf.id), &extra, append_subtitle)?;
    t.execute("DELETE FROM media_file WHERE id = ?1", [&target.mf.id]).map_err(sql("delete the moved track's new row"))?;
    if reassign {
        // Go only warns when these fail
        if let Err(e) = reassign_album_annotation(&t, old_album, new_album) {
            warnings.push(format!("Could not reassign album annotations from {old_album} to {new_album}: {e}"));
        }
        if let Err(e) = copy_album_created_at(&t, old_album, new_album) {
            warnings.push(format!("Could not copy album created_at from {old_album} to {new_album}: {e}"));
        }
    }
    t.commit().map_err(sql("move a track"))?;
    Ok(())
}

// ------------------------------------------------------------------------------------------------- phase 3

fn phase_albums(conn: &mut Connection, opts: &FullScanOptions<'_>, lib: &Library, report: &mut FullScanReport) -> Result<(), String> {
    let mappings = TagMappings::from_config(opts.cfg);
    // GetTouchedAlbums: imported (or touched) since the last scan ended, compared as text as Go's SQL does.
    let ids: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT album.id FROM album LEFT JOIN library ON album.library_id = library.id WHERE library.id = ?1 AND album.imported_at > library.last_scan_at")
            .map_err(sql("load touched albums"))?;
        let rows = stmt.query_map([lib.id], |r| r.get::<_, String>(0)).map_err(sql("load touched albums"))?;
        rows.collect::<Result<_, _>>().map_err(sql("load touched albums"))?
    };
    for id in ids {
        let mut tracks = load_tracks(conn, "album_id = ?1", &[&id], "").map_err(sql("load an album's tracks"))?;
        if tracks.is_empty() {
            report.albums_unchanged += 1;
            continue;
        }
        tracks.sort_by(|a, b| a.mf.path.cmp(&b.mf.path));
        let mfs: Vec<MediaFile> = tracks.iter().map(|d| d.mf.clone()).collect();
        let Some(album) = to_album(&mfs, |k| mappings.is_album_level_tag(k)) else { continue };
        let created = tracks.iter().fold(None, |acc, d| StoredTime::older(acc, &d.birth_time));
        let updated = tracks.iter().fold(None, |acc: Option<StoredTime>, d| Some(StoredTime::newer(acc, &d.updated_at)));
        let created_text = created.as_ref().map_or_else(|| gotime::ZERO.to_string(), StoredTime::canonical);
        let updated_text = updated.as_ref().map_or_else(|| gotime::ZERO.to_string(), StoredTime::canonical);
        let new_key = album_key(&album, created.as_ref(), updated.as_ref());
        let stored = load_album_key(conn, &id).map_err(sql("load an album"))?;
        if stored.as_ref() == Some(&new_key) {
            report.albums_unchanged += 1;
            continue;
        }
        let t = tx(conn)?;
        album_put(&t, &AlbumRow { album: &album, created_at: &created_text, updated_at: &updated_text })?;
        t.commit().map_err(sql("refresh an album"))?;
        report.albums_refreshed += 1;
    }
    // finalize: a full scan always counts as changed.
    for (what, text) in [
        (
            "album",
            "with play_counts as (
    select user_id, album_id, sum(play_count) as total_play_count, max(play_date) as last_play_date
    from media_file
             join annotation on item_id = media_file.id
    group by user_id, album_id
)
insert into annotation (user_id, item_id, item_type, play_count, play_date)
select user_id, album_id, 'album', total_play_count, last_play_date
from play_counts
where total_play_count > 0
on conflict (user_id, item_id, item_type) do update
    set play_count = excluded.play_count,
        play_date  = excluded.play_date;",
        ),
        (
            "artist",
            "with play_counts as (
    select user_id, atom as artist_id, sum(play_count) as total_play_count, max(play_date) as last_play_date
    from media_file
    join annotation on item_id = media_file.id
    left join json_tree(participants, '$.artist') as jt
    where atom is not null and key = 'id'
    group by user_id, atom
)
insert into annotation (user_id, item_id, item_type, play_count, play_date)
select user_id, artist_id, 'artist', total_play_count, last_play_date
from play_counts
where total_play_count > 0
on conflict (user_id, item_id, item_type) do update
    set play_count = excluded.play_count,
        play_date  = excluded.play_date;",
        ),
    ] {
        let t = tx(conn)?;
        t.execute_batch(text).map_err(|e| format!("refresh {what} play counts: {e}"))?;
        t.commit().map_err(|e| format!("refresh {what} play counts: {e}"))?;
    }
    Ok(())
}

/// The fields `Album.Equals` compares, of an album aggregated from its tracks as loaded.
fn album_key(al: &Album, created: Option<&StoredTime>, updated: Option<&StoredTime>) -> AlbumKey {
    AlbumKey {
        id: al.id.clone(),
        library_id: al.library_id,
        name: al.name.clone(),
        embed_art_path: al.embed_art_path.clone(),
        album_artist_id: al.album_artist_id.clone(),
        album_artist: al.album_artist.clone(),
        max_year: al.max_year,
        min_year: al.min_year,
        date: al.date.clone(),
        max_original_year: al.max_original_year,
        min_original_year: al.min_original_year,
        original_date: al.original_date.clone(),
        release_date: al.release_date.clone(),
        compilation: al.compilation,
        comment: al.comment.clone(),
        song_count: al.song_count,
        duration_floor_bits: floor_bits(al.duration),
        size: al.size,
        discs: al.discs.clone(),
        sort_album_name: al.sort_album_name.clone(),
        sort_album_artist_name: al.sort_album_artist_name.clone(),
        order_album_name: al.order_album_name.clone(),
        order_album_artist_name: al.order_album_artist_name.clone(),
        catalog_num: al.catalog_num.clone(),
        mbz_album_id: al.mbz_album_id.clone(),
        mbz_album_artist_id: al.mbz_album_artist_id.clone(),
        mbz_album_type: al.mbz_album_type.clone(),
        mbz_album_comment: al.mbz_album_comment.clone(),
        mbz_release_group_id: al.mbz_release_group_id.clone(),
        folder_ids: al.folder_ids.iter().cloned().collect(),
        explicit_status: al.explicit_status.clone(),
        rg_album_gain_bits: al.rg_album_gain.unwrap_or(0.0).to_bits(),
        rg_album_peak_bits: al.rg_album_peak.unwrap_or(0.0).to_bits(),
        missing: al.missing,
        created_at: created.map(key_time).unwrap_or_default(),
        updated_at: updated.map(key_time).unwrap_or_default(),
    }
}

// ------------------------------------------------------------------------------------------------- final steps

/// `SQLStore.GC` (one transaction): empty albums, artists on no album (their uploaded images listed, not deleted),
/// artists whose albums are all missing, empty folders, orphan annotations and bookmarks, unused tags, playlist
/// entries whose track is gone.
fn garbage_collect(conn: &mut Connection, report: &mut FullScanReport) -> Result<(), String> {
    let t = tx(conn)?;
    report.gc_albums = t.execute("DELETE FROM album WHERE id not in (select distinct(album_id) from media_file)", []).map_err(sql("purge empty albums"))?;
    {
        let mut stmt = t
            .prepare("SELECT uploaded_image FROM artist WHERE id not in (select artist_id from album_artists) AND uploaded_image != ''")
            .map_err(sql("collect artist images"))?;
        let images = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(sql("collect artist images"))?;
        for image in images {
            report.artist_images_left.push(image.map_err(sql("collect artist images"))?);
        }
    }
    report.gc_artists = t.execute("DELETE FROM artist WHERE id not in (select artist_id from album_artists)", []).map_err(sql("purge empty artists"))?;
    t.execute_batch(
        "with artists_with_non_missing_albums as (
    select distinct aa.artist_id
    from album_artists aa
    join album a on aa.album_id = a.id
    where a.missing = false
)
update artist
set missing = (artist.id not in (select artist_id from artists_with_non_missing_albums));",
    )
    .map_err(sql("mark missing artists"))?;
    report.gc_folders = t
        .execute(
            "DELETE FROM folder WHERE (num_audio_files = ?1 AND num_playlists = ?2 AND image_files = ?3 AND id not in (select parent_id from folder) AND id not in (select folder_id from media_file))",
            params![0, 0, "[]"],
        )
        .map_err(sql("purge empty folders"))?;
    for table in ["album", "artist", "media_file", "playlist"] {
        report.gc_annotations += t
            .execute(&format!("DELETE FROM annotation WHERE item_type = ?1 AND item_id not in (select id from {table})"), [table])
            .map_err(sql("clean annotations"))?;
    }
    report.gc_bookmarks = t
        .execute("DELETE FROM bookmark WHERE item_type = ?1 AND item_id not in (select id from media_file)", ["media_file"])
        .map_err(sql("clean bookmarks"))?;
    report.gc_tags = t
        .execute(
            "DELETE FROM tag WHERE
	id not in (select jt.value
	from album left join json_tree(album.tags, '$') as jt
	where atom is not null
	  and key = 'id'
	UNION
	select jt.value
	from media_file left join json_tree(media_file.tags, '$') as jt
	where atom is not null
	  and key = 'id')
",
            [],
        )
        .map_err(sql("purge unused tags"))?;
    // playlistRepository.removeOrphans
    let playlists: Vec<String> = {
        let mut stmt = t
            .prepare(
                "SELECT playlist_tracks.playlist_id as id, p.name FROM playlist_tracks JOIN playlist p on playlist_tracks.playlist_id = p.id LEFT JOIN media_file mf on playlist_tracks.media_file_id = mf.id WHERE mf.id IS NULL GROUP BY playlist_tracks.playlist_id",
            )
            .map_err(sql("find orphan playlist tracks"))?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(sql("find orphan playlist tracks"))?;
        rows.collect::<Result<_, _>>().map_err(sql("find orphan playlist tracks"))?
    };
    for pl in playlists {
        let n = t
            .execute("DELETE FROM playlist_tracks WHERE (media_file_id not in (select id from media_file) AND playlist_id = ?1)", [&pl])
            .map_err(sql("delete orphan playlist tracks"))?;
        if n == 0 {
            return Err(format!("deleting orphan tracks from playlist {pl}: none deleted"));
        }
        t.execute("UPDATE playlist_tracks SET id = -id WHERE playlist_id = ?1 AND id > 0", [&pl]).map_err(sql("renumber a playlist"))?;
        t.execute(
            "WITH new_ids AS (
			SELECT rowid as rid, ROW_NUMBER() OVER (ORDER BY id DESC) as new_id
			FROM playlist_tracks WHERE playlist_id = ?1
		)
		UPDATE playlist_tracks SET id = new_ids.new_id
		FROM new_ids
		WHERE playlist_tracks.rowid = new_ids.rid AND playlist_tracks.playlist_id = ?2",
            params![pl, pl],
        )
        .map_err(sql("renumber a playlist"))?;
        let _ = enqueue(&t, &[("pl", pl.clone())]);
        let (duration, size, count): (f64, f64, f64) = t
            .query_row(
                "SELECT coalesce(sum(duration), 0) as duration, coalesce(sum(size), 0) as size, count(*) as count FROM media_file JOIN playlist_tracks f on f.media_file_id = media_file.id WHERE playlist_id = ?1",
                [&pl],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(sql("count a playlist"))?;
        // Go scans the three into float32 fields and writes them back as such.
        let (duration, size, count) = (f64::from(duration as f32), f64::from(size as f32), f64::from(count as f32));
        t.execute("UPDATE playlist SET duration = ?1, size = ?2, song_count = ?3, updated_at = ?4 WHERE id = ?5", params![duration, size, count, now(), pl])
            .map_err(sql("refresh a playlist"))?;
        report.gc_playlists_renumbered += 1;
    }
    t.commit().map_err(sql("garbage collection"))?;
    Ok(())
}

/// `runEnqueueMissingArtwork`: albums and artists with no stored artwork state, queued unless already queued.
fn enqueue_missing_artwork(conn: &mut Connection, report: &mut FullScanReport) -> Result<(), String> {
    for (kind, table) in [("al", "album"), ("ar", "artist")] {
        let t = tx(conn)?;
        let stamp = now();
        let n = t
            .execute(
                &format!(
                    "INSERT INTO artwork_queue (item_kind, item_id, image_type, priority, attempts, retry_at, enqueued_at) SELECT ?1, id, ?2, ?3, 0, ?4, ?5
		FROM {table}
		WHERE id NOT IN (SELECT item_id FROM item_artwork WHERE item_kind = ?6) ON CONFLICT (item_kind, item_id, image_type) DO NOTHING"
                ),
                params![kind, "primary", PRIORITY_SCAN, stamp, stamp, kind],
            )
            .map_err(sql("enqueue missing artwork"))?;
        t.commit().map_err(sql("enqueue missing artwork"))?;
        report.artwork_enqueued_missing += n;
    }
    Ok(())
}

/// `runRefreshStats`: every artist's `library_artist.stats` (outside a transaction, as Go runs it), empty rows
/// dropped and their artists marked missing; then the genre counts of `library_tag`.
fn refresh_stats(conn: &mut Connection, warnings: &mut Vec<String>) -> Result<(), String> {
    let ids: Vec<String> = {
        let mut stmt = conn.prepare("SELECT DISTINCT id FROM artist WHERE id <> ''").map_err(sql("list artists"))?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(sql("list artists"))?;
        rows.collect::<Result<_, _>>().map_err(sql("list artists"))?
    };
    for batch in ids.chunks(1000) {
        let marks = (1..=batch.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
        let text = format!(
            "WITH artist_role_counters AS (
        SELECT mfa.artist_id, mf.library_id, mfa.role,
               count(DISTINCT mf.album_id) AS album_count, count(DISTINCT mf.id) AS count, sum(mf.size) AS size
        FROM media_file_artists mfa JOIN media_file mf ON mfa.media_file_id = mf.id
        WHERE mfa.artist_id IN ({marks})
        GROUP BY mfa.artist_id, mf.library_id, mfa.role
    ),
    artist_total_counters AS (
        SELECT mfa.artist_id, mf.library_id, 'total' AS role,
               count(DISTINCT mf.album_id) AS album_count, count(DISTINCT mf.id) AS count, sum(mf.size) AS size
        FROM media_file_artists mfa JOIN media_file mf ON mfa.media_file_id = mf.id
        WHERE mfa.artist_id IN ({marks})
        GROUP BY mfa.artist_id, mf.library_id
    ),
    artist_participant_counter AS (
        SELECT mfa.artist_id, mf.library_id, 'maincredit' AS role,
               count(DISTINCT mf.album_id) AS album_count, count(DISTINCT mf.id) AS count, sum(mf.size) AS size
        FROM media_file_artists mfa JOIN media_file mf ON mfa.media_file_id = mf.id
        WHERE mfa.artist_id IN ({marks})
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
        SELECT artist_id, library_id,
               json_group_object(role, json_object('a', album_count, 'm', count, 's', size)) AS counters
        FROM combined_counters
        GROUP BY artist_id, library_id
    )
    UPDATE library_artist
    SET stats = coalesce((SELECT counters FROM library_artist_counters lac
                         WHERE lac.artist_id = library_artist.artist_id
                         AND lac.library_id = library_artist.library_id), '{{}}')
    WHERE library_artist.artist_id IN ({marks});"
        );
        let params: Vec<&dyn rusqlite::ToSql> = batch.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        conn.execute(&text, params.as_slice()).map_err(sql("refresh artist stats"))?;
    }
    // Go only warns when these fail (and marks orphans after a full refresh only when the cleanup worked)
    match conn.execute("DELETE FROM library_artist WHERE stats = '{}'", []) {
        Err(e) => warnings.push(format!("Failed to cleanup empty library_artist entries: {e}")),
        Ok(_) => {
            if let Err(e) = conn.execute(
                "update artist set missing = true where missing = false and not exists (select 1 from library_artist where library_artist.artist_id = artist.id)",
                [],
            ) {
                warnings.push(format!("Failed to mark orphaned artists missing after library_artist cleanup: {e}"));
            }
        }
    }
    let t = tx(conn)?;
    for table in ["album", "media_file"] {
        t.execute_batch(&format!(
            "INSERT INTO library_tag (tag_id, library_id, {table}_count)
SELECT jt.value as tag_id, {table}.library_id, count(distinct {table}.id) as {table}_count
FROM {table}
JOIN json_tree({table}.tags, '$.genre') as jt ON jt.atom IS NOT NULL AND jt.key = 'id'
JOIN tag ON tag.id = jt.value
GROUP BY jt.value, {table}.library_id
ON CONFLICT (tag_id, library_id)
DO UPDATE SET {table}_count = excluded.{table}_count;"
        ))
        .map_err(|e| format!("update {table} library tag counts: {e}"))?;
    }
    t.commit().map_err(sql("update tag counts"))?;
    Ok(())
}

/// `runUpdateLibraries`: `ScanEnd`, the PID settings, and the library's totals (one transaction).
fn update_library(conn: &mut Connection, cfg: &ScannerConfig, lib: &Library) -> Result<(), String> {
    let t = tx(conn)?;
    t.execute(
        "UPDATE library SET last_scan_at = ?1, full_scan_in_progress = ?2, last_scan_started_at = ?3 WHERE id = ?4",
        params![now(), false, gotime::ZERO, lib.id],
    )
    .map_err(sql("end the library scan"))?;
    property_put(&t, "PIDTrack", &cfg.pid_track)?;
    property_put(&t, "PIDAlbum", &cfg.pid_album)?;
    let one = |text: &str| -> Result<i64, String> { t.query_row(text, [lib.id], |r| r.get(0)).map_err(sql("count the library")) };
    let songs = one("SELECT count(*) as count FROM media_file WHERE (library_id = ?1 AND missing = 0)")?;
    let albums = one("SELECT count(*) as count FROM album WHERE (library_id = ?1 AND missing = 0)")?;
    let artists = one("SELECT count(*) as count FROM library_artist la JOIN artist a on la.artist_id = a.id WHERE (la.library_id = ?1 AND a.missing = 0)")?;
    let folders = one("SELECT count(*) as count FROM folder WHERE (library_id = ?1 AND missing = 0 AND num_audio_files > 0)")?;
    let files = one(
        "SELECT ifnull(sum(num_audio_files + num_playlists + json_array_length(image_files)),0) as count FROM folder WHERE (library_id = ?1 AND missing = 0)",
    )?;
    let missing = one("SELECT count(*) as count FROM media_file WHERE (library_id = ?1 AND missing = 1)")?;
    let size = one("SELECT ifnull(sum(size),0) as sum FROM album WHERE (library_id = ?1 AND missing = 0)")?;
    let duration: f64 = t
        .query_row("SELECT ifnull(sum(duration),0) as sum FROM album WHERE (library_id = ?1 AND missing = 0)", [lib.id], |r| r.get(0))
        .map_err(sql("count the library"))?;
    t.execute(
        "UPDATE library SET total_songs = ?1, total_albums = ?2, total_artists = ?3, total_folders = ?4, total_files = ?5, total_missing_files = ?6,
                total_size = ?7, total_duration = ?8, updated_at = ?9 WHERE id = ?10",
        params![songs, albums, artists, folders, files, missing, size, duration, now(), lib.id],
    )
    .map_err(sql("refresh the library's totals"))?;
    t.commit().map_err(sql("update the library"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artist_images_match_the_default_priority() {
        let p = "artist.*, album/artist.*, external";
        assert!(is_artist_image_file("Artist.JPG", p));
        assert!(is_artist_image_file("artist.png", p));
        assert!(!is_artist_image_file("cover.jpg", p));
        assert!(!is_artist_image_file("artists.jpg", p));
        assert!(!is_artist_image_file("external", p));
    }

    #[test]
    fn paths_are_cleaned_as_go_cleans_them() {
        assert_eq!(clean_path("."), ".");
        assert_eq!(clean_path("/a/b/"), "a/b");
        assert_eq!(clean_path("a/./b/../c"), "a/c");
        assert_eq!(escape_like("a_b%c\\"), "a\\_b\\%c\\\\");
    }

    #[test]
    fn rfc3339_has_no_fraction_and_writes_utc_as_z() {
        let t = chrono::Utc.with_ymd_and_hms(2026, 12, 1, 8, 30, 0).single().unwrap().with_timezone(&Local);
        let s = rfc3339(&t);
        assert!(!s.contains('.'), "{s}");
        assert_eq!(chrono::DateTime::parse_from_rfc3339(&s).unwrap().timestamp(), t.timestamp());
    }

    use chrono::TimeZone;
}
