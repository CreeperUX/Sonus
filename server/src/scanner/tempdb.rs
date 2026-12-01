//! Ported in part from Navidrome (GPL-3.0), © the Navidrome authors: the statistics SQL below is copied from
//! `persistence/artist_repository.go` (`RefreshStats`), `persistence/tag_repository.go` (`UpdateCounts`) and
//! `persistence/library_repository.go` (`RefreshStats`).
//!
//! Read-only input DB handle and temporary SQLite DB builder for `scan-compare`.
//!
//! Guarantees:
//! - NEVER modifies the input Navidrome database (opens via `SQLITE_OPEN_READ_ONLY` +
//!   `PRAGMA query_only = ON`, using `immutable=1` when no `-wal` exists, or reading a
//!   private copy of the database and its `-wal` when one exists; the live `-shm` is never copied).
//! - NEVER modifies the music folder.
//! - The temporary directory is never inside the input database's folder or the music folder.
//! - Clones the input DB schema DDL into a brand-new temporary SQLite DB, populates it
//!   from the pure-Rust scanner, and runs Navidrome's exact aggregate refresh SQL.
//! - Writes what a scan into Go's database would leave there: for a track Go already has, the columns Go writes
//!   only on the first insert (`media_file.birth_time`, `created_at`) are Go's, carried over verbatim
//!   ([`go_insert_only_times`]), and so is an album's `created_at` ([`go_album_created_at`]); only tracks and albums
//!   new to Go get them computed.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Local};
use rusqlite::{Connection, OpenFlags, params};

use super::album::{Album, to_album};
use super::config::{FolderIdStyle, ScannerConfig};
use super::mappings::TagMappings;
use super::metadata::{Artist, MediaFile, Metadata, Participants, Tag, folder_id};
use super::tags::extract_from_path;
use super::walk::{FormatPolicy, WalkedAudioFile, WalkedFolder, walk_library_with};
use crate::gotime;

/// Summary metrics returned after scanning into a temporary SQLite DB.
#[derive(Debug, Clone)]
pub struct ScanStats {
    pub library_id: i32,
    pub folder_id_style: FolderIdStyle,
    pub folders_scanned: usize,
    pub files_discovered: usize,
    pub tracks_imported: usize,
    pub tracks_failed: usize,
    pub albums_created: usize,
    pub artists_created: usize,
    pub tags_created: usize,
    pub skipped_symlinks: usize,
    /// Directory entries skipped because their names are not valid Unicode (Go would have read them).
    pub non_utf8_names: usize,
    /// Folders without audio, playlists or images that Go's garbage collector deletes after a full scan.
    pub purged_empty_folders: usize,
    /// Audio files counted in their folder but not imported, as Go does (TAK: TagLib cannot open it).
    pub not_imported: Vec<String>,
    /// Tracks whose file has no birth time on disk (Go then writes the time it reads the file). A diagnostic:
    /// a track Go already has keeps Go's value whatever the file says.
    pub birth_time_unknown: BTreeSet<String>,
    /// Tracks whose `birth_time` and `created_at` are Go's, carried over from its database ([`go_insert_only_times`]);
    /// the other imported tracks are new to Go and got them computed.
    pub times_carried: usize,
    /// Albums whose `created_at` is Go's, carried over ([`go_album_created_at`]); the others are new to Go and got it
    /// derived from their tracks.
    pub albums_created_at_carried: usize,
    /// Albums Go has whose stored `created_at` is not what the derivation gives: never a failure (Go never updates the
    /// column, and neither will a Rust scan), listed so the derivation stays visible.
    pub album_created_at_differs: Vec<AlbumCreatedAtDiff>,
    /// What reading Go's database turned up (times that do not parse), apart from the walk's warnings.
    pub db_warnings: Vec<String>,
    /// Audio files walked, by lowercase extension.
    pub audio_by_ext: BTreeMap<String, usize>,
    /// Files neither audio, image nor playlist, by lowercase extension (`""` for none): never imported.
    pub other_by_ext: BTreeMap<String, usize>,
    /// For folders holding new-format files: their audio count and hash as Go computes them (without
    /// those files). Keyed like the comparison keys folder rows (`path/name`).
    pub goview_folders: BTreeMap<String, GoViewFolder>,
    /// Which formats this scan walked and imported.
    pub policy: FormatPolicy,
    pub walk_elapsed: Duration,
    pub read_tags_elapsed: Duration,
    pub persist_elapsed: Duration,
    pub total_elapsed: Duration,
    pub warnings: Vec<String>,
    pub failed_files: Vec<(String, String)>,
    /// How many of `failed_files` failed because reading them panicked (a bug in a parser, never a property
    /// of the file Go would share): strict mode fails on any.
    pub panicked_files: usize,
}

/// How [`read_tracks`] words a file whose reading panicked, or whose worker thread died.
pub const PANICKED: &str = "reading this file panicked";
const WORKER_DIED: &str = "the worker reading this file died";

/// Whether a `failed_files` reason is a panic rather than an error the parser reported.
pub fn is_panic_failure(why: &str) -> bool {
    why.starts_with(PANICKED) || why.starts_with(WORKER_DIED)
}

/// A folder's audio-file count and hash without the files Go does not count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoViewFolder {
    pub num_audio_files: i32,
    pub hash: String,
}

/// How the comparison keys a `folder` row: `path/name` (`./Artist` for a top-level folder, `/.` for the root).
pub fn folder_row_key(path: &str, name: &str) -> String {
    format!("{path}/{name}")
}

/// A track's `birth_time` and `created_at` as Go's database stores them (text, written back verbatim) and as
/// instants (to find an album's oldest track and the folder Go stored first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsertOnlyTimes {
    pub birth_time: String,
    pub created_at: String,
    pub birth: DateTime<Local>,
    pub created: DateTime<Local>,
}

/// The insert-only times of every track Go's database has in `library_id`, by path, and a warning for each row whose
/// times do not parse (that track is then treated as new to Go, so the comparison shows the difference).
///
/// Go writes `media_file.birth_time` and `created_at` when it first inserts a track and never updates them
/// (`persistence/sql_base_repository.go::selectUpdateColumns` drops both from every UPDATE). It finds the row a scanned
/// track updates by `(library_id, path)` (`mediaFileRepository.Put` → `putByMatch`), whether or not the row is marked
/// missing, and a moved track keeps the old row's id and both times (`phase_2_missing_tracks.go::moveMatched`), so
/// Go's row at the path is the one whose times a scan keeps. Paths are read lossily: Go stores Linux names as bytes,
/// and one that is not UTF-8 never matches a walked file (the walk skips such names).
pub fn go_insert_only_times(input_conn: &Connection, library_id: i32) -> Result<(HashMap<String, InsertOnlyTimes>, Vec<String>), String> {
    let text = |v: rusqlite::types::ValueRef<'_>| match v {
        rusqlite::types::ValueRef::Text(t) | rusqlite::types::ValueRef::Blob(t) => String::from_utf8_lossy(t).into_owned(),
        rusqlite::types::ValueRef::Integer(i) => i.to_string(),
        rusqlite::types::ValueRef::Real(f) => f.to_string(),
        rusqlite::types::ValueRef::Null => String::new(),
    };
    // Should a path occur twice (the comparison reports duplicate paths on its own), the first row by rowid, as Go's
    // unordered `SELECT id ... WHERE path = ? AND library_id = ?` returns it through the `media_file_path` index.
    let mut stmt = input_conn
        .prepare("SELECT path, birth_time, created_at FROM media_file WHERE library_id = ?1 ORDER BY rowid")
        .map_err(|e| format!("read Go's insert-only times: {e}"))?;
    let rows = stmt
        .query_map([library_id], |r| Ok((text(r.get_ref(0)?), text(r.get_ref(1)?), text(r.get_ref(2)?))))
        .map_err(|e| format!("read Go's insert-only times: {e}"))?;
    let mut out = HashMap::new();
    let mut warnings = Vec::new();
    let mut seen = BTreeSet::new();
    for row in rows {
        let (path, birth_time, created_at) = row.map_err(|e| format!("read Go's insert-only times: {e}"))?;
        if !seen.insert(path.clone()) {
            continue;
        }
        match (gotime::parse(&birth_time), gotime::parse(&created_at)) {
            (Some(birth), Some(created)) => {
                let times = InsertOnlyTimes { birth_time, created_at, birth: birth.with_timezone(&Local), created: created.with_timezone(&Local) };
                out.insert(path, times);
            }
            _ => warnings.push(format!(
                "{path}: Go's birth_time {} or created_at {} is not a time; computed as for a track new to Go",
                shown(&birth_time),
                shown(&created_at)
            )),
        }
    }
    Ok((out, warnings))
}

/// An album's `created_at` as Go's database stores it: the text (written back verbatim) and the instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAlbumTime {
    pub text: String,
    pub at: DateTime<Local>,
}

/// Go's stored `album.created_at` of every album it has in `library_id`, by id, and a warning for each that does not
/// parse (that album then gets the derived value, so the comparison shows the difference).
///
/// Go writes it when it first inserts the album and never updates it: `albumRepository.Put` updates an existing row
/// by id, missing or not, and `selectUpdateColumns` drops `created_at` from every UPDATE. The only other writers are
/// `CopyAttributes` (an album whose id changed takes the old album's value) and the migrations that repaired zero or
/// RFC 3339 values; a Rust scan into Go's database leaves the column alone just the same.
pub fn go_album_created_at(input_conn: &Connection, library_id: i32) -> Result<(HashMap<String, StoredAlbumTime>, Vec<String>), String> {
    let mut stmt = input_conn.prepare("SELECT id, created_at FROM album WHERE library_id = ?1").map_err(|e| format!("read Go's album created_at: {e}"))?;
    let rows = stmt
        .query_map([library_id], |r| {
            let text = |i: usize| r.get_ref(i).map(|v| v.as_bytes().map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default());
            Ok((text(0)?, text(1)?))
        })
        .map_err(|e| format!("read Go's album created_at: {e}"))?;
    let mut out = HashMap::new();
    let mut warnings = Vec::new();
    for row in rows {
        let (id, text) = row.map_err(|e| format!("read Go's album created_at: {e}"))?;
        match gotime::parse(&text) {
            Some(at) => {
                out.insert(id, StoredAlbumTime { text, at: at.with_timezone(&Local) });
            }
            None => warnings.push(format!("album {}: Go's created_at {} is not a time; derived as for an album new to Go", shown(&id), shown(&text))),
        }
    }
    Ok((out, warnings))
}

/// An album Go has whose stored `created_at` differs from the one derived from its tracks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumCreatedAtDiff {
    pub id: String,
    pub name: String,
    pub stored: String,
    pub derived: String,
}

/// A track's `birth_time` and `created_at` as written to the temporary database, and whether they are Go's.
struct StoredTimes {
    birth_time: String,
    created_at: String,
    from_go: bool,
}

/// Whether `t` is Go's zero time (January 1, year 1, UTC), which `model/mediafile.go::older` skips.
pub fn is_go_zero<Tz: chrono::TimeZone>(t: &DateTime<Tz>) -> bool {
    t.timestamp() == -62_135_596_800 && t.timestamp_subsec_nanos() == 0
}

/// A raw value from Go's database for a warning: quoted, and cut to 80 characters.
fn shown(raw: &str) -> String {
    const MAX: usize = 80;
    if raw.chars().count() <= MAX { format!("{raw:?}") } else { format!("{:?}...", raw.chars().take(MAX).collect::<String>()) }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Strictly read-only handle to an input Navidrome DB.
/// If a `-wal` sidecar exists beside `input_db`, copies the database and its `-wal` (never the live `-shm`)
/// into a private temp dir, so SQLite never writes `-shm` or checkpoints the input directory.
/// Field order matters: `conn` drops first so the SQLite handle closes before `_snapshot_dir` is removed.
pub struct ReadOnlyInputDb {
    pub conn: Connection,
    _snapshot_dir: Option<TempDirGuard>,
}

impl ReadOnlyInputDb {
    /// Opens `input_db` read-only; any temporary copy goes outside `forbidden` (the inputs' folders).
    pub fn open(input_db: &Path, forbidden: &[PathBuf]) -> Result<Self, String> {
        if !input_db.is_file() {
            return Err(format!("input database does not exist: {}", input_db.display()));
        }
        // SQLite keeps the `-wal` beside the real file, so a symlinked or relative `--db` is resolved first.
        let resolved = fs::canonicalize(input_db).map_err(|e| format!("resolve {}: {e}", input_db.display()))?;
        let input_db = resolved.as_path();
        let wal_path = sidecar(input_db, "-wal");

        let db = if wal_path.exists() {
            let tmp_dir = make_temp_dir_outside("sonus-scan-ro", forbidden)?;
            let guard = TempDirGuard(tmp_dir.clone());
            let copy_db = snapshot_wal_db(input_db, &tmp_dir, &|_| {})?;
            // A private copy: opened read-write so SQLite can build its own `-shm` and read the `-wal`;
            // `query_only` then refuses every write through this handle.
            let conn = Connection::open_with_flags(&copy_db, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)
                .map_err(|e| format!("open WAL snapshot: {e}"))?;
            conn.execute_batch("PRAGMA query_only = ON;").map_err(|e| format!("PRAGMA query_only: {e}"))?;
            Self { conn, _snapshot_dir: Some(guard) }
        } else {
            let uri = sqlite_ro_immutable_uri(input_db);
            let conn = Connection::open_with_flags(uri, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX)
                .map_err(|e| format!("open input DB read-only {}: {e}", input_db.display()))?;
            conn.execute_batch("PRAGMA query_only = ON;").map_err(|e| format!("PRAGMA query_only: {e}"))?;
            Self { conn, _snapshot_dir: None }
        };
        quick_check(&db.conn)?;
        Ok(db)
    }
}

/// `PRAGMA quick_check` must answer `ok`: a torn or damaged snapshot is refused instead of compared.
pub fn quick_check(conn: &Connection) -> Result<(), String> {
    let mut stmt = conn.prepare("PRAGMA quick_check").map_err(|e| format!("quick_check: {e}"))?;
    let rows: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| format!("quick_check: {e}"))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("quick_check: {e}"))?;
    if rows.len() == 1 && rows[0] == "ok" {
        Ok(())
    } else {
        Err(format!(
            "the input database failed PRAGMA quick_check ({}); copy it with `sqlite3 navidrome.db \".backup copy.db\"` and compare the copy",
            rows.join("; ")
        ))
    }
}

fn sidecar(db: &Path, suffix: &str) -> PathBuf {
    let mut s = db.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

/// A file's size, modification time and the header bytes at `header`: for a `-wal`, its checkpoint sequence
/// number and salts (bytes 12..24), which change when SQLite restarts the log even if size and time do not.
type Stamp = (u64, Option<SystemTime>, Option<Vec<u8>>);

fn stamp(p: &Path, header: std::ops::Range<u64>) -> Option<Stamp> {
    use std::io::{Read, Seek, SeekFrom};
    let m = fs::metadata(p).ok()?;
    let bytes = fs::File::open(p).ok().and_then(|mut f| {
        let mut buf = vec![0u8; (header.end - header.start) as usize];
        f.seek(SeekFrom::Start(header.start)).ok()?;
        f.read_exact(&mut buf).ok()?;
        Some(buf)
    });
    Some((m.len(), m.modified().ok(), bytes))
}

/// The `-wal` header bytes compared before and after a copy: checkpoint sequence and both salts.
pub const WAL_HEADER_CHECKED: std::ops::Range<u64> = 12..24;
/// The database header's file change counter (bytes 24..28).
const DB_HEADER_CHECKED: std::ops::Range<u64> = 24..28;

/// Copies `input_db` and its `-wal` into `dir` (as `input.db`, `input.db-wal`; never the `-shm`, which is
/// the live process's shared-memory index and is rebuilt from the `-wal`). Both files are stat-ed before and
/// after the copy; if either changed (Navidrome wrote or checkpointed meanwhile) the copy is retried, and
/// after three attempts refused. `after_copy` runs after each attempt's copy (tests use it to write).
pub fn snapshot_wal_db(input_db: &Path, dir: &Path, after_copy: &dyn Fn(u32)) -> Result<PathBuf, String> {
    let wal = sidecar(input_db, "-wal");
    let copy_db = dir.join("input.db");
    let copy_wal = dir.join("input.db-wal");
    for attempt in 0..3u32 {
        let before = (stamp(input_db, DB_HEADER_CHECKED), stamp(&wal, WAL_HEADER_CHECKED));
        fs::copy(input_db, &copy_db).map_err(|e| format!("copy input DB snapshot {}: {e}", input_db.display()))?;
        fs::copy(&wal, &copy_wal).map_err(|e| format!("copy WAL snapshot: {e}"))?;
        after_copy(attempt);
        let after = (stamp(input_db, DB_HEADER_CHECKED), stamp(&wal, WAL_HEADER_CHECKED));
        if before == after && before.0.is_some() && before.1.is_some() {
            return Ok(copy_db);
        }
    }
    Err(format!(
        "{} kept changing while it was copied (Navidrome is writing to it): stop Navidrome, or copy it with `sqlite3 navidrome.db \".backup copy.db\"` and compare the copy",
        input_db.display()
    ))
}

fn sqlite_ro_immutable_uri(path: &Path) -> String {
    let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut s = abs.to_string_lossy().replace('\\', "/");
    // Strip Windows extended-length prefix `//?/C:/...` → `/C:/...`
    if let Some(stripped) = s.strip_prefix("//?/") {
        s = format!("/{stripped}");
    } else if !s.starts_with('/') {
        s = format!("/{s}");
    }
    // Percent-encode `?` and `#` and `%` for SQLite URI
    let encoded = s.replace('%', "%25").replace('?', "%3F").replace('#', "%23");
    format!("file:{encoded}?mode=ro&immutable=1")
}

pub fn make_temp_dir(prefix: &str) -> Result<PathBuf, String> {
    make_temp_dir_outside(prefix, &[])
}

/// A new private directory under the system temp dir, refused when that would be inside one of
/// `forbidden` (the input database's folder, the music folder): the comparison never writes there.
pub fn make_temp_dir_outside(prefix: &str, forbidden: &[PathBuf]) -> Result<PathBuf, String> {
    let base = std::env::temp_dir();
    let canon_base = fs::canonicalize(&base).unwrap_or_else(|_| base.clone());
    for f in forbidden {
        let canon_f = fs::canonicalize(f).unwrap_or_else(|_| f.clone());
        if canon_base.starts_with(&canon_f) {
            return Err(format!("the temporary directory {} is inside {}; point TMPDIR (TEMP on Windows) somewhere else", base.display(), f.display()));
        }
    }
    let rand = crate::id::random_hex(8).map_err(|e| format!("random temp dir name: {e}"))?;
    let dir = base.join(format!("{prefix}-{rand}"));
    fs::create_dir(&dir).map_err(|e| format!("create temp dir {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Detects whether the input Navidrome DB's `folder.id` hashes were generated on Unix (`/`) or Windows (`\`).
pub fn detect_folder_id_style(input_conn: &Connection, library_id: i32, configured: FolderIdStyle) -> FolderIdStyle {
    if configured != FolderIdStyle::Auto {
        return configured;
    }
    let Ok(mut stmt) = input_conn.prepare("SELECT id, path, name FROM folder WHERE library_id = ?1 AND path != '' AND path != '.' LIMIT 20") else {
        return FolderIdStyle::os_default();
    };
    let Ok(rows) = stmt.query_map([library_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))) else {
        return FolderIdStyle::os_default();
    };
    for r in rows.flatten() {
        let (stored_id, path, name) = r;
        let rel = format!("{path}/{name}");
        if folder_id(library_id, &rel, FolderIdStyle::Unix) == stored_id {
            return FolderIdStyle::Unix;
        }
        if folder_id(library_id, &rel, FolderIdStyle::Windows) == stored_id {
            return FolderIdStyle::Windows;
        }
    }
    FolderIdStyle::os_default()
}

/// Copies table, virtual table, index, and trigger DDL from `input_conn` into a fresh `temp_conn`.
pub fn clone_schema(input_conn: &Connection, temp_conn: &Connection) -> Result<(), String> {
    temp_conn
        .execute_batch(
            "PRAGMA journal_mode = MEMORY;
             PRAGMA synchronous = OFF;
             PRAGMA foreign_keys = OFF;
             PRAGMA temp_store = MEMORY;",
        )
        .map_err(|e| format!("temp DB pragmas: {e}"))?;

    // Collect DDL in safe order: tables (incl. FTS virtual tables), indexes, triggers.
    let mut stmt = input_conn
        .prepare(
            "SELECT type, name, sql FROM sqlite_master
             WHERE sql IS NOT NULL
               AND name NOT LIKE 'sqlite_%'
             ORDER BY CASE type
               WHEN 'table' THEN 0
               WHEN 'index' THEN 1
               WHEN 'trigger' THEN 2
               ELSE 3
             END, name",
        )
        .map_err(|e| format!("read input schema: {e}"))?;

    let rows: Vec<(String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(|e| format!("query schema: {e}"))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("collect schema: {e}"))?;

    // Skip FTS5 internal shadow tables (auto-created by CREATE VIRTUAL TABLE ... USING fts5)
    let fts_bases: Vec<String> =
        rows.iter().filter(|(ty, _, sql)| ty == "table" && sql.to_ascii_lowercase().contains("virtual table")).map(|(_, name, _)| name.clone()).collect();

    for (ty, name, sql) in rows {
        if ty == "table" && is_fts_shadow_table(&name, &fts_bases) {
            continue;
        }
        temp_conn.execute_batch(&sql).map_err(|e| format!("clone schema DDL for {ty} {name}: {e}"))?;
    }

    Ok(())
}

fn is_fts_shadow_table(name: &str, fts_bases: &[String]) -> bool {
    const SUFFIXES: &[&str] = &["_data", "_idx", "_content", "_docsize", "_config"];
    for base in fts_bases {
        for s in SUFFIXES {
            if name == format!("{base}{s}") {
                return true;
            }
        }
    }
    false
}

/// Scans `music_folder` using pure Rust and writes all scanned entities into `temp_conn`.
pub fn scan_into_temp_db(
    input_conn: &Connection,
    temp_conn: &mut Connection,
    music_folder: &Path,
    library_id: i32,
    cfg: &ScannerConfig,
    threads: usize,
    policy: FormatPolicy,
) -> Result<ScanStats, String> {
    let total_start = Instant::now();

    // Clone schema + copy library row
    clone_schema(input_conn, temp_conn)?;
    copy_library_row(input_conn, temp_conn, library_id, music_folder)?;

    let style = detect_folder_id_style(input_conn, library_id, cfg.folder_id_style);
    let mut effective_cfg = cfg.clone();
    effective_cfg.folder_id_style = style;
    let mappings = TagMappings::from_config(&effective_cfg);

    // 1. Walk directory tree (strictly read-only)
    let walk_start = Instant::now();
    let walk = walk_library_with(music_folder, library_id, &effective_cfg, style, policy)?;
    let walk_elapsed = walk_start.elapsed();

    let total_files: usize = walk.folders.iter().map(|f| f.audio_files.len()).sum();

    // Flatten audio work items (folder_idx, file) for parallel pure-Rust tag extraction; files Go counts but
    // never imports (TAK by default) stay in their folder's count and hash only.
    let not_imported: Vec<String> = walk.folders.iter().flat_map(|f| f.audio_files.iter().filter(|a| !a.import).map(|a| a.rel_path.clone())).collect();
    let birth_time_unknown: BTreeSet<String> =
        walk.folders.iter().flat_map(|f| f.audio_files.iter().filter(|a| a.import && !a.meta.birth_time_known).map(|a| a.rel_path.clone())).collect();
    let work_items: Vec<(usize, &WalkedAudioFile)> =
        walk.folders.iter().enumerate().flat_map(|(fi, f)| f.audio_files.iter().filter(|a| a.import).map(move |af| (fi, af))).collect();

    // 2. Extract tags & map MediaFiles (parallel when threads > 1 and files > 8)
    let read_start = Instant::now();
    let read_warnings = std::sync::Mutex::new(Vec::<String>::new());
    let (mut extracted_tracks, failed_files) = read_tracks(&work_items, threads, |folder_idx, af| {
        let info = extract_from_path(&af.fs_path)?;
        push_warnings(&read_warnings, &af.rel_path, &info.warnings);
        let md = Metadata::new(&af.rel_path, &info, af.meta.clone(), &mappings);
        Ok(md.to_media_file(library_id, &walk.folders[folder_idx].id, &effective_cfg, &mappings))
    });
    let mut warnings = walk.warnings.clone();
    warnings.extend(take_warnings(read_warnings));
    let read_tags_elapsed = read_start.elapsed();

    // Sort deterministically by path for reproducible artist/album aggregation
    extracted_tracks.sort_by(|a, b| a.1.path.cmp(&b.1.path));

    // The insert-only times: Go's for every track it already has (a scan into its database keeps them), computed
    // only for tracks new to Go. A new track's created_at is the time it would be inserted; all of this scan's new
    // tracks share that one instant.
    let (go_times, mut db_warnings) = go_insert_only_times(input_conn, library_id)?;
    let inserted_at = Local::now();
    let mut stored_times: HashMap<String, StoredTimes> = HashMap::with_capacity(extracted_tracks.len());
    let mut times_carried = 0usize;
    for (_, mf) in &mut extracted_tracks {
        let stored = match go_times.get(&mf.path) {
            Some(go) => {
                times_carried += 1;
                mf.birth_time = go.birth;
                mf.created_at = go.created;
                StoredTimes { birth_time: go.birth_time.clone(), created_at: go.created_at.clone(), from_go: true }
            }
            None => {
                mf.created_at = inserted_at;
                StoredTimes { birth_time: gotime::format(&mf.birth_time), created_at: gotime::format(&mf.created_at), from_go: false }
            }
        };
        stored_times.insert(mf.path.clone(), stored);
    }

    // 3. Aggregate albums (across ALL folders — mirrors phase_1 + phase_3_refresh_albums)
    let persist_start = Instant::now();
    let mut tracks_by_album: BTreeMap<String, Vec<MediaFile>> = BTreeMap::new();
    let mut all_participants = Participants::default();
    let mut unique_tags: BTreeMap<String, Tag> = BTreeMap::new();
    let mut all_tracks: Vec<MediaFile> = Vec::with_capacity(extracted_tracks.len());

    for (_, mf) in extracted_tracks.drain(..) {
        for t in mf.tags.flatten_all() {
            unique_tags.entry(t.id.clone()).or_insert(t);
        }
        all_participants.merge(&mf.participants);
        tracks_by_album.entry(mf.album_id.clone()).or_default().push(mf.clone());
        all_tracks.push(mf);
    }

    // An album's created_at is insert-only too (`selectUpdateColumns`; `albumRepository.Put` updates by id): for an
    // album Go has, Go's stored value is carried over. For an album new to Go it is derived as Go derives it. Go
    // stores it once, when it first persists a folder holding the album: phase 1 makes the album from that folder's
    // tracks (the oldest birth time among them, skipping Go's zero time, `model/mediafile.go::ToAlbum` and `older`).
    // The same transaction inserts that folder's tracks, stamping each created_at with `time.Now()`, and Go's folder
    // transactions run one at a time; so the folder Go stored first holds the album's earliest created_at. Tracks Go
    // has come before tracks new to it (inserted now), then by created_at, then by walk order (post-order), which
    // alone orders this scan's new tracks. The derived value is written as the chosen track's birth_time is stored.
    let walk_order: HashMap<&str, usize> = walk.folders.iter().enumerate().map(|(i, f)| (f.id.as_str(), i)).collect();
    let new_to_go = |t: &MediaFile| stored_times.get(&t.path).is_none_or(|s| !s.from_go);
    let make_album = |group: &[MediaFile]| -> Option<(Album, String)> {
        let mut album = to_album(group, |k| mappings.is_album_level_tag(k))?;
        let first_folder =
            group.iter().min_by_key(|t| (new_to_go(t), t.created_at, walk_order.get(t.folder_id.as_str()).copied().unwrap_or(usize::MAX)))?.folder_id.as_str();
        let oldest = group.iter().filter(|t| t.folder_id == first_folder).min_by_key(|t| (is_go_zero(&t.birth_time), t.birth_time))?;
        album.created_at = oldest.birth_time;
        let text = stored_times.get(&oldest.path).map_or_else(|| gotime::format(&oldest.birth_time), |s| s.birth_time.clone());
        Some((album, text))
    };
    let mut albums: Vec<(Album, String)> = tracks_by_album.values().filter_map(|group| make_album(group)).collect();
    // Albums that mix formats Go imports with formats it never imports: aggregate them again without the
    // latter, which is what Go's own scan of the same files writes.
    let is_new = |t: &MediaFile| policy.is_new_format_ext(&t.suffix);
    let mut goview_albums: Vec<(Album, String)> = tracks_by_album
        .values()
        .filter(|g| g.iter().any(is_new) && !g.iter().all(is_new))
        .filter_map(|g| {
            let go_tracks: Vec<MediaFile> = g.iter().filter(|t| !is_new(t)).cloned().collect();
            make_album(&go_tracks)
        })
        .collect();
    // Carry Go's album created_at; keep the derivation visible where it differs (Go's view for a shared album).
    let (go_album_created, album_warnings) = go_album_created_at(input_conn, library_id)?;
    db_warnings.extend(album_warnings);
    let goview_derived: HashMap<String, String> = goview_albums.iter().map(|(al, text)| (al.id.clone(), text.clone())).collect();
    let mut albums_created_at_carried = 0usize;
    let mut album_created_at_differs = Vec::new();
    for (al, text) in &mut albums {
        if let Some(go) = go_album_created.get(&al.id) {
            albums_created_at_carried += 1;
            let derived = goview_derived.get(&al.id).unwrap_or(text);
            if derived != &go.text {
                album_created_at_differs.push(AlbumCreatedAtDiff {
                    id: al.id.clone(),
                    name: al.name.clone(),
                    stored: go.text.clone(),
                    derived: derived.clone(),
                });
            }
            al.created_at = go.at;
            text.clone_from(&go.text);
        }
    }
    for (al, text) in &mut goview_albums {
        if let Some(go) = go_album_created.get(&al.id) {
            al.created_at = go.at;
            text.clone_from(&go.text);
        }
    }
    let artists: Vec<Artist> = all_participants.all_artists();

    // 4. Persist into temp SQLite DB in one transaction + run Navidrome's exact stats refresh SQL
    let rows = ScanRows {
        folders: &walk.folders,
        tags: &unique_tags,
        artists: &artists,
        albums: &albums,
        goview_albums: &goview_albums,
        tracks: &all_tracks,
        times: &stored_times,
    };
    persist_all(temp_conn, library_id, &rows, effective_cfg.append_subtitle)?;
    let persist_elapsed = persist_start.elapsed();

    Ok(ScanStats {
        library_id,
        folder_id_style: style,
        folders_scanned: walk.folders.len(),
        files_discovered: total_files,
        tracks_imported: all_tracks.len(),
        tracks_failed: failed_files.len(),
        albums_created: albums.len(),
        artists_created: artists.len(),
        tags_created: unique_tags.len(),
        skipped_symlinks: walk.skipped_symlinks,
        non_utf8_names: walk.non_utf8_names,
        purged_empty_folders: walk.purged_empty_folders,
        not_imported,
        birth_time_unknown,
        times_carried,
        albums_created_at_carried,
        album_created_at_differs,
        db_warnings,
        audio_by_ext: walk.audio_by_ext.clone(),
        other_by_ext: walk.other_by_ext.clone(),
        goview_folders: walk
            .folders
            .iter()
            .filter_map(|f| f.go_view.as_ref().map(|(n, h)| (folder_row_key(&f.path, &f.name), GoViewFolder { num_audio_files: *n, hash: h.clone() })))
            .collect(),
        policy,
        walk_elapsed,
        read_tags_elapsed,
        persist_elapsed,
        total_elapsed: total_start.elapsed(),
        warnings,
        panicked_files: failed_files.iter().filter(|(_, why)| is_panic_failure(why)).count(),
        failed_files,
    })
}

/// Adds a file's read warnings to the list the reading threads share. A list poisoned by a thread that
/// panicked while holding it still takes them: one file's panic never costs another file's warnings.
pub fn push_warnings(sink: &std::sync::Mutex<Vec<String>>, rel_path: &str, warnings: &[String]) {
    if !warnings.is_empty() {
        sink.lock().unwrap_or_else(std::sync::PoisonError::into_inner).extend(warnings.iter().map(|m| format!("{rel_path}: {m}")));
    }
}

/// The shared warnings, poisoned or not.
pub fn take_warnings(sink: std::sync::Mutex<Vec<String>>) -> Vec<String> {
    sink.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Tracks read (with their folder's index) and files that failed (path, why).
pub type ReadOutcome = (Vec<(usize, MediaFile)>, Vec<(String, String)>);

/// Reads every work item with `read_one`, on up to `threads` threads. Each call runs inside
/// `catch_unwind` (the release profile keeps `panic = "unwind"`), so a file whose parsing panics is
/// recorded as failed, by name, and never takes other files with it. Should a worker thread itself
/// still die, every file of its share is recorded as failed: nothing is ever silently dropped.
pub fn read_tracks<F>(items: &[(usize, &WalkedAudioFile)], threads: usize, read_one: F) -> ReadOutcome
where
    F: Fn(usize, &WalkedAudioFile) -> Result<MediaFile, String> + Sync,
{
    let read_guarded = |folder_idx: usize, af: &WalkedAudioFile| -> Result<MediaFile, String> {
        match catch_unwind(AssertUnwindSafe(|| read_one(folder_idx, af))) {
            Ok(result) => result,
            Err(panic) => Err(format!("{PANICKED}: {}", panic_message(panic.as_ref()))),
        }
    };
    let mut ok = Vec::with_capacity(items.len());
    let mut failed = Vec::new();
    let worker_count = threads.max(1).min(items.len().max(1));
    if worker_count == 1 || items.len() <= 8 {
        for &(folder_idx, af) in items {
            match read_guarded(folder_idx, af) {
                Ok(mf) => ok.push((folder_idx, mf)),
                Err(e) => failed.push((af.rel_path.clone(), e)),
            }
        }
        return (ok, failed);
    }
    type Batch = (Vec<(usize, MediaFile)>, Vec<(String, String)>);
    let chunk_size = items.len().div_ceil(worker_count);
    std::thread::scope(|scope| {
        let read_guarded = &read_guarded;
        let handles: Vec<_> = items
            .chunks(chunk_size)
            .map(|chunk| {
                let handle = scope.spawn(move || -> Batch {
                    let mut ok_out = Vec::with_capacity(chunk.len());
                    let mut err_out = Vec::new();
                    for &(folder_idx, af) in chunk {
                        match read_guarded(folder_idx, af) {
                            Ok(mf) => ok_out.push((folder_idx, mf)),
                            Err(e) => err_out.push((af.rel_path.clone(), e)),
                        }
                    }
                    (ok_out, err_out)
                });
                (chunk, handle)
            })
            .collect();
        for (chunk, h) in handles {
            match h.join() {
                Ok((ok_part, err_part)) => {
                    ok.extend(ok_part);
                    failed.extend(err_part);
                }
                Err(panic) => {
                    let why = format!("{WORKER_DIED}: {}", panic_message(panic.as_ref()));
                    failed.extend(chunk.iter().map(|(_, af)| (af.rel_path.clone(), why.clone())));
                }
            }
        }
    });
    (ok, failed)
}

fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = panic.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = panic.downcast_ref::<String>() {
        s.clone()
    } else {
        "a panic without a message".to_string()
    }
}

fn copy_library_row(input_conn: &Connection, temp_conn: &Connection, library_id: i32, music_folder: &Path) -> Result<(), String> {
    let now = gotime::now_local();
    let name: String =
        // Read lossily: Go may have stored bytes that are not UTF-8.
        input_conn
            .query_row("SELECT name FROM library WHERE id = ?1", [library_id], |r| {
                r.get_ref(0).map(|v| v.as_bytes().map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default())
            })
            .unwrap_or_else(|_| "Music Library".to_string());
    let path_str = music_folder.to_string_lossy().to_string();
    temp_conn
        .execute(
            "INSERT OR REPLACE INTO library
             (id, name, path, remote_path, last_scan_at, updated_at, created_at,
              last_scan_started_at, full_scan_in_progress, total_songs, total_albums,
              total_artists, total_folders, total_files, total_missing_files,
              total_size, total_duration, default_new_users)
             VALUES (?1, ?2, ?3, '', ?4, ?4, ?4, ?5, 0, 0, 0, 0, 0, 0, 0, 0, 0.0, 1)",
            params![library_id, name, path_str, now, gotime::ZERO],
        )
        .map_err(|e| format!("insert library row: {e}"))?;
    Ok(())
}

/// The table holding the Go view of albums that also contain new-format tracks (see `scan_into_temp_db`).
pub const GOVIEW_ALBUM_TABLE: &str = "sonus_goview_album";

fn album_insert_sql(table: &str) -> String {
    format!(
        "INSERT INTO {table}
         (id, name, embed_art_path, album_artist, min_year, max_year, compilation, song_count,
          duration, genre, created_at, updated_at, full_text, album_artist_id, size,
          description, small_image_url, medium_image_url, large_image_url, external_url,
          external_info_updated_at, date, min_original_year, max_original_year, original_date,
          release_date, releases, order_album_name, order_album_artist_name, sort_album_name,
          sort_album_artist_name, catalog_num, comment, mbz_album_id, mbz_album_artist_id,
          mbz_album_type, mbz_album_comment, discs, library_id, imported_at, missing,
          mbz_release_group_id, tags, participants, folder_ids, explicit_status,
          average_rating, search_participants, search_normalized, rg_album_gain, rg_album_peak)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, '', ?10, ?11, ?12, ?13, ?14,
                 '', '', '', '', '', NULL, ?15, ?16, ?17, ?18, ?19, 0, ?20, ?21, ?22, ?23,
                 ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34, ?35, ?36, ?37,
                 ?38, 0.0, ?39, ?40, ?41, ?42)"
    )
}

/// Inserts `al` with its `created_at` written as `created_at` (the text its oldest track's birth time is stored as).
fn insert_album(stmt: &mut rusqlite::Statement<'_>, al: &Album, created_at: &str) -> Result<(), String> {
    stmt.execute(params![
        al.id,
        al.name,
        al.embed_art_path,
        al.album_artist,
        al.min_year,
        al.max_year,
        al.compilation,
        al.song_count,
        f64::from(al.duration),
        created_at,
        gotime::format(&al.updated_at),
        al.full_text(),
        al.album_artist_id,
        al.size,
        al.date,
        al.min_original_year,
        al.max_original_year,
        al.original_date,
        al.release_date,
        al.order_album_name,
        al.order_album_artist_name,
        al.sort_album_name,
        al.sort_album_artist_name,
        al.catalog_num,
        al.comment,
        al.mbz_album_id,
        al.mbz_album_artist_id,
        al.mbz_album_type,
        al.mbz_album_comment,
        al.discs_json(),
        al.library_id,
        gotime::format(&al.imported_at),
        al.missing,
        al.mbz_release_group_id,
        al.tags.to_db_json(),
        al.participants.to_db_json(),
        al.folder_ids_json(),
        al.explicit_status,
        al.search_participants(),
        al.search_normalized(),
        al.rg_album_gain,
        al.rg_album_peak,
    ])
    .map(|_| ())
    .map_err(|e| format!("insert album {}: {e}", al.name))
}

/// Everything one scan writes into the temporary database.
#[derive(Clone, Copy)]
struct ScanRows<'a> {
    folders: &'a [WalkedFolder],
    tags: &'a BTreeMap<String, Tag>,
    artists: &'a [Artist],
    /// Each album with its `created_at` as stored.
    albums: &'a [(Album, String)],
    /// The Go view of albums that also hold new-format tracks, likewise.
    goview_albums: &'a [(Album, String)],
    tracks: &'a [MediaFile],
    /// Each track's `birth_time` and `created_at` as stored (Go's text for a track Go has), by path.
    times: &'a HashMap<String, StoredTimes>,
}

fn persist_all(conn: &mut Connection, library_id: i32, rows: &ScanRows<'_>, append_subtitle: bool) -> Result<(), String> {
    let ScanRows { folders, tags, artists, albums, goview_albums, tracks, times } = *rows;
    let tx = conn.transaction().map_err(|e| format!("begin tx: {e}"))?;
    let now = gotime::now_local();

    // 1. Folders
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO folder
                 (id, library_id, path, name, missing, parent_id, num_audio_files, num_playlists,
                  image_files, images_updated_at, updated_at, created_at, hash)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11)",
            )
            .map_err(|e| format!("prepare folder insert: {e}"))?;
        for f in folders {
            let img_json = serde_json::to_string(&f.image_files).unwrap_or_else(|_| "[]".to_string());
            let img_ts = f.images_updated_at.as_ref().map(gotime::format).unwrap_or_else(|| gotime::ZERO.to_string());
            stmt.execute(params![f.id, f.library_id, f.path, f.name, f.parent_id, f.num_audio_files, f.num_playlists, img_json, img_ts, now, f.hash,])
                .map_err(|e| format!("insert folder {}: {e}", f.rel_path))?;
        }
    }

    // 2. Tags & library_tag
    {
        let mut t_stmt =
            tx.prepare("INSERT OR IGNORE INTO tag (id, tag_name, tag_value) VALUES (?1, ?2, ?3)").map_err(|e| format!("prepare tag insert: {e}"))?;
        let mut lt_stmt = tx
            .prepare(
                "INSERT OR IGNORE INTO library_tag (tag_id, library_id, album_count, media_file_count)
                 VALUES (?1, ?2, 0, 0)",
            )
            .map_err(|e| format!("prepare library_tag insert: {e}"))?;
        for t in tags.values() {
            t_stmt.execute(params![t.id, t.tag_name, t.tag_value]).map_err(|e| format!("insert tag: {e}"))?;
            lt_stmt.execute(params![t.id, library_id]).map_err(|e| format!("insert library_tag: {e}"))?;
        }
    }

    // 3. Artists & library_artist
    {
        let mut a_stmt = tx
            .prepare(
                "INSERT INTO artist
                 (id, name, full_text, biography, small_image_url, medium_image_url, large_image_url,
                  external_url, external_info_updated_at, order_artist_name, sort_artist_name,
                  mbz_artist_id, missing, similar_artists, updated_at, created_at, average_rating,
                  search_normalized, uploaded_image)
                 VALUES (?1, ?2, ?3, '', '', '', '', '', NULL, ?4, ?5, ?6, 0, '[]', ?7, ?7, 0.0, ?8, '')",
            )
            .map_err(|e| format!("prepare artist insert: {e}"))?;
        let mut la_stmt = tx
            .prepare("INSERT OR IGNORE INTO library_artist (library_id, artist_id, stats) VALUES (?1, ?2, '{}')")
            .map_err(|e| format!("prepare library_artist insert: {e}"))?;
        for a in artists {
            a_stmt
                .execute(params![a.id, a.name, a.full_text(), a.order_artist_name, a.sort_artist_name, a.mbz_artist_id, now, a.search_normalized(),])
                .map_err(|e| format!("insert artist {}: {e}", a.name))?;
            la_stmt.execute(params![library_id, a.id]).map_err(|e| format!("insert library_artist: {e}"))?;
        }
    }

    // 4. Albums + album_artists + album_tags
    {
        let mut al_stmt = tx.prepare(&album_insert_sql("album")).map_err(|e| format!("prepare album insert: {e}"))?;
        let mut aa_stmt = tx
            .prepare(
                "INSERT OR IGNORE INTO album_artists (album_id, artist_id, role, sub_role)
                 VALUES (?1, ?2, ?3, ?4)",
            )
            .map_err(|e| format!("prepare album_artists insert: {e}"))?;
        let mut at_stmt =
            tx.prepare("INSERT OR IGNORE INTO album_tags (album_id, tag_id) VALUES (?1, ?2)").map_err(|e| format!("prepare album_tags insert: {e}"))?;

        for (al, created_at) in albums {
            insert_album(&mut al_stmt, al, created_at)?;
            for (role, list) in &al.participants.0 {
                for p in list {
                    aa_stmt.execute(params![al.id, p.artist.id, role, p.sub_role]).map_err(|e| format!("insert album_artists: {e}"))?;
                }
            }
            for g in al.tags.values("genre") {
                let tid = Tag::new("genre", g).id;
                at_stmt.execute(params![al.id, tid]).map_err(|e| format!("insert album_tags: {e}"))?;
            }
        }

        // The Go view of albums that also hold new-format tracks: what Go's scan, which never sees those
        // tracks, aggregates for them (the comparison holds Go's rows to this, column by column).
        tx.execute_batch(&format!("DROP TABLE IF EXISTS {GOVIEW_ALBUM_TABLE}; CREATE TABLE {GOVIEW_ALBUM_TABLE} AS SELECT * FROM album WHERE 0;"))
            .map_err(|e| format!("create {GOVIEW_ALBUM_TABLE}: {e}"))?;
        let mut gv_stmt = tx.prepare(&album_insert_sql(GOVIEW_ALBUM_TABLE)).map_err(|e| format!("prepare {GOVIEW_ALBUM_TABLE} insert: {e}"))?;
        for (al, created_at) in goview_albums {
            insert_album(&mut gv_stmt, al, created_at)?;
        }
    }

    // 5. MediaFiles + media_file_artists + media_file_tags
    {
        let mut mf_stmt = tx
            .prepare(
                "INSERT INTO media_file
                 (id, path, title, album, artist, artist_id, album_artist, album_id, has_cover_art,
                  track_number, disc_number, year, size, suffix, duration, bit_rate, genre,
                  compilation, created_at, updated_at, full_text, album_artist_id, date,
                  original_year, original_date, release_year, release_date, order_album_name,
                  order_album_artist_name, order_artist_name, sort_album_name, sort_artist_name,
                  sort_album_artist_name, sort_title, disc_subtitle, catalog_num, comment,
                  order_title, mbz_recording_id, mbz_album_id, mbz_artist_id, mbz_album_artist_id,
                  mbz_album_type, mbz_album_comment, mbz_release_track_id, channels, lyrics,
                  sample_rate, library_id, folder_id, pid, missing, mbz_release_group_id, tags,
                  participants, explicit_status, birth_time, rg_album_gain, rg_album_peak,
                  rg_track_gain, rg_track_peak, average_rating, search_participants,
                  search_normalized, codec, probe_data, bpm, bit_depth)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, '',
                         ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31,
                         ?32, ?33, ?34, ?35, ?36, ?37, ?38, ?39, ?40, ?41, ?42, ?43, ?44, ?45, ?46,
                         ?47, ?48, ?49, ?50, ?51, ?52, ?53, ?54, ?55, ?56, ?57, ?58, ?59, ?60, 0.0,
                         ?61, ?62, ?63, '', ?64, ?65)",
            )
            .map_err(|e| format!("prepare media_file insert: {e}"))?;
        let mut mfa_stmt = tx
            .prepare(
                "INSERT OR IGNORE INTO media_file_artists (media_file_id, artist_id, role, sub_role)
                 VALUES (?1, ?2, ?3, ?4)",
            )
            .map_err(|e| format!("prepare media_file_artists insert: {e}"))?;
        let mut mft_stmt = tx
            .prepare("INSERT OR IGNORE INTO media_file_tags (media_file_id, tag_id) VALUES (?1, ?2)")
            .map_err(|e| format!("prepare media_file_tags insert: {e}"))?;

        for m in tracks {
            let (birth_time, created_at) = times
                .get(&m.path)
                .map_or_else(|| (gotime::format(&m.birth_time), gotime::format(&m.created_at)), |s| (s.birth_time.clone(), s.created_at.clone()));
            mf_stmt
                .execute(params![
                    m.id,
                    m.path,
                    m.title,
                    m.album,
                    m.artist,
                    m.artist_id,
                    m.album_artist,
                    m.album_id,
                    m.has_cover_art,
                    m.track_number,
                    m.disc_number,
                    m.year,
                    m.size,
                    m.suffix,
                    f64::from(m.duration),
                    m.bit_rate,
                    m.compilation,
                    created_at,
                    gotime::format(&m.updated_at),
                    m.full_text(append_subtitle),
                    m.album_artist_id,
                    m.date,
                    m.original_year,
                    m.original_date,
                    m.release_year,
                    m.release_date,
                    m.order_album_name,
                    m.order_album_artist_name,
                    m.order_artist_name,
                    m.sort_album_name,
                    m.sort_artist_name,
                    m.sort_album_artist_name,
                    m.sort_title,
                    m.disc_subtitle,
                    m.catalog_num,
                    m.comment,
                    m.order_title,
                    m.mbz_recording_id,
                    m.mbz_album_id,
                    m.mbz_artist_id,
                    m.mbz_album_artist_id,
                    m.mbz_album_type,
                    m.mbz_album_comment,
                    m.mbz_release_track_id,
                    m.channels,
                    m.lyrics,
                    m.sample_rate,
                    m.library_id,
                    m.folder_id,
                    m.pid,
                    m.missing,
                    m.mbz_release_group_id,
                    m.tags.to_db_json(),
                    m.participants.to_db_json(),
                    m.explicit_status,
                    birth_time,
                    m.rg_album_gain,
                    m.rg_album_peak,
                    m.rg_track_gain,
                    m.rg_track_peak,
                    m.search_participants(),
                    m.search_normalized(append_subtitle),
                    m.codec,
                    m.bpm,
                    m.bit_depth,
                ])
                .map_err(|e| format!("insert media_file {}: {e}", m.path))?;

            for (role, list) in &m.participants.0 {
                for p in list {
                    mfa_stmt.execute(params![m.id, p.artist.id, role, p.sub_role]).map_err(|e| format!("insert media_file_artists: {e}"))?;
                }
            }
            for g in m.tags.values("genre") {
                let tid = Tag::new("genre", g).id;
                mft_stmt.execute(params![m.id, tid]).map_err(|e| format!("insert media_file_tags: {e}"))?;
            }
        }
    }

    // 6. Exact Navidrome RefreshStats SQL for library_artist (persistence/artist_repository.go:494-553)
    tx.execute_batch(
        "WITH artist_role_counters AS (
            SELECT mfa.artist_id, mf.library_id, mfa.role,
                   count(DISTINCT mf.album_id) AS album_count,
                   count(DISTINCT mf.id) AS count,
                   sum(mf.size) AS size
            FROM media_file_artists mfa
            JOIN media_file mf ON mfa.media_file_id = mf.id
            GROUP BY mfa.artist_id, mf.library_id, mfa.role
        ),
        artist_total_counters AS (
            SELECT mfa.artist_id, mf.library_id, 'total' AS role,
                   count(DISTINCT mf.album_id) AS album_count,
                   count(DISTINCT mf.id) AS count,
                   sum(mf.size) AS size
            FROM media_file_artists mfa
            JOIN media_file mf ON mfa.media_file_id = mf.id
            GROUP BY mfa.artist_id, mf.library_id
        ),
        artist_participant_counter AS (
            SELECT mfa.artist_id, mf.library_id, 'maincredit' AS role,
                   count(DISTINCT mf.album_id) AS album_count,
                   count(DISTINCT mf.id) AS count,
                   sum(mf.size) AS size
            FROM media_file_artists mfa
            JOIN media_file mf ON mfa.media_file_id = mf.id
            WHERE mfa.role IN ('albumartist', 'artist')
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
                                AND lac.library_id = library_artist.library_id), '{}');",
    )
    .map_err(|e| format!("refresh library_artist stats: {e}"))?;

    // 7. Exact Navidrome UpdateCounts SQL for library_tag (persistence/tag_repository.go:54-63)
    for table in ["album", "media_file"] {
        let sql = format!(
            "INSERT INTO library_tag (tag_id, library_id, {table}_count)
             SELECT jt.value AS tag_id, {table}.library_id, count(DISTINCT {table}.id) AS {table}_count
             FROM {table}
             JOIN json_tree({table}.tags, '$.genre') AS jt ON jt.atom IS NOT NULL AND jt.key = 'id'
             JOIN tag ON tag.id = jt.value
             GROUP BY jt.value, {table}.library_id
             ON CONFLICT (tag_id, library_id)
             DO UPDATE SET {table}_count = excluded.{table}_count;"
        );
        tx.execute_batch(&sql).map_err(|e| format!("update library_tag counts for {table}: {e}"))?;
    }

    // 8. Exact Navidrome library RefreshStats (persistence/library_repository.go:186-240)
    tx.execute(
        "UPDATE library SET
            total_songs = (SELECT count(*) FROM media_file WHERE library_id = ?1 AND missing = 0),
            total_albums = (SELECT count(*) FROM album WHERE library_id = ?1 AND missing = 0),
            total_artists = (SELECT count(*) FROM library_artist la JOIN artist a ON la.artist_id = a.id
                             WHERE la.library_id = ?1 AND a.missing = 0),
            total_folders = (SELECT count(*) FROM folder WHERE library_id = ?1 AND missing = 0 AND num_audio_files > 0),
            total_files = (SELECT ifnull(sum(num_audio_files + num_playlists + json_array_length(image_files)), 0)
                           FROM folder WHERE library_id = ?1 AND missing = 0),
            total_missing_files = (SELECT count(*) FROM media_file WHERE library_id = ?1 AND missing = 1),
            total_size = (SELECT ifnull(sum(size), 0) FROM album WHERE library_id = ?1 AND missing = 0),
            total_duration = (SELECT ifnull(sum(duration), 0.0) FROM album WHERE library_id = ?1 AND missing = 0),
            updated_at = ?2,
            last_scan_at = ?2
         WHERE id = ?1",
        params![library_id, now],
    )
    .map_err(|e| format!("refresh library stats: {e}"))?;

    tx.commit().map_err(|e| format!("commit temp DB tx: {e}"))?;
    Ok(())
}

/// Helper to load `path -> id` map from `media_file` for a given library.
pub fn media_file_path_to_id(conn: &Connection, library_id: i32) -> Result<HashMap<String, String>, String> {
    let mut stmt = conn.prepare("SELECT path, id FROM media_file WHERE library_id = ?1 AND missing = 0").map_err(|e| format!("prepare path->id query: {e}"))?;
    let rows = stmt.query_map([library_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(|e| format!("query path->id: {e}"))?;
    let mut map = HashMap::new();
    for r in rows {
        let (p, id) = r.map_err(|e| e.to_string())?;
        map.insert(p, id);
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[test]
    fn warnings_survive_a_list_poisoned_by_a_panic() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        push_warnings(&sink, "a.mp3", &["first".to_string()]);
        let held = Arc::clone(&sink);
        let _ = std::thread::spawn(move || {
            let _guard = held.lock().unwrap();
            panic!("a parser bug while holding the list");
        })
        .join();
        assert!(sink.is_poisoned());
        push_warnings(&sink, "b.mp3", &["second".to_string()]);
        let sink = Arc::try_unwrap(sink).unwrap();
        assert_eq!(take_warnings(sink), vec!["a.mp3: first", "b.mp3: second"]);
    }

    #[test]
    fn panics_are_told_apart_from_read_errors() {
        assert!(is_panic_failure(&format!("{PANICKED}: index out of bounds")));
        assert!(is_panic_failure(&format!("{WORKER_DIED}: a panic without a message")));
        assert!(!is_panic_failure("Mpc: Invalid stream version encountered"));
    }
}
