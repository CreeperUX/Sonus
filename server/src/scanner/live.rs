//! Step 7e (`docs/scanner.md` §4.12): the scan of Navidrome's own database, the live one, for the server's scan control
//! (`scanner::control::RustScanController`) when the Rust scanner is switched on (`SONUS_SCANNER=rust`; off by
//! default). The scan itself is `write::scan`, as for a copy; what differs is the guard in front of it and three of its
//! options: Go's server's rules for `ANALYZE` (`controller.ScanFolders`), the purged artists' uploaded images deleted,
//! and the folder hashes counted as Go's only until a Rust scan first writes some.
//!
//! The command line never gets here: `scan` takes only a copy `scan-copy` made (`copydb`), and refuses a file named
//! `navidrome.db`. This guard is the server's alone, for the database the server itself opened and runs Navidrome on.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use super::config::ScannerConfig;
use super::walk;
use super::write::{self, AnalyzeMarks, Progress, ScanOptions, ScanReport};
use crate::artwork::find;

/// As long as a scan waits for another writer (Navidrome's artwork worker, a user's star) before it gives up.
const BUSY_TIMEOUT: Duration = Duration::from_secs(30);

/// The table that says whether a Rust scan wrote folder hashes into this database (additive, Navidrome never sees it).
const STATE_TABLE: &str = "sonus_scan_state";

/// What a live scan needs: Navidrome's database, its data folder, the scanner settings Navidrome reads.
#[derive(Debug, Clone)]
pub struct Live {
    db_path: PathBuf,
    data_folder: PathBuf,
    cfg: ScannerConfig,
    threads: usize,
    /// The playback library's folder, which a scan must never walk.
    renditions: Option<PathBuf>,
    /// There is no Navidrome whose scans these must be like: `refusal` keeps the library from a disk that is not there.
    alone: bool,
}

/// Why no scan may begin now (`Live::refusal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub why: String,
    /// It stays so as long as this process runs.
    pub for_good: bool,
}

/// How many of the library's songs are looked for before all of them are taken for gone.
const SONGS_LOOKED_FOR: i64 = 200;

/// The library a live scan reads.
#[derive(Debug, Clone)]
pub struct LiveLibrary {
    pub id: i64,
    /// Its path as the database has it, canonical: what is walked.
    pub music: PathBuf,
    /// Navidrome reads `.dff` (decision 7's `mime_types.yaml` in its data folder's `resources`).
    pub go_reads_dff: bool,
}

/// A scan Go's start-up would run whatever `Scanner.Enabled` says (`cmd/root.go::runInitialScan`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupScan {
    /// `FullScanAfterMigration` is set (a migration asked for one).
    AfterMigration,
    /// `PIDTrack`/`PIDAlbum` are not the configured ones: every id is computed again.
    PidChanged,
    /// A scan began and did not end (`last_scan_started_at` is set): it is resumed.
    Interrupted,
}

impl StartupScan {
    pub fn full(self) -> bool {
        !matches!(self, StartupScan::Interrupted)
    }

    pub fn why(self) -> &'static str {
        match self {
            StartupScan::AfterMigration => "a migration asked for a full scan (FullScanAfterMigration)",
            StartupScan::PidChanged => "the PID settings changed",
            StartupScan::Interrupted => "a scan was interrupted",
        }
    }
}

impl Live {
    pub fn new(db_path: PathBuf, data_folder: PathBuf, cfg: ScannerConfig) -> Live {
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        Live { db_path, data_folder, cfg, threads, renditions: None, alone: false }
    }

    /// For a server without Navidrome (`SONUS_NAVIDROME=off`).
    pub fn alone(mut self) -> Live {
        self.alone = true;
        self
    }

    /// Why a scan must not begin now, without Navidrome. A scan marks every song missing that it does not find, and with
    /// `Scanner.PurgeMissing` deletes it with its plays and stars; so not while the library's folder is away, or empty as
    /// the place of a disk that is not mounted, though the library has songs; nor, where missing songs are deleted, while
    /// none of them is found (a place that is not quite empty). With Navidrome: nothing, its scans have no such brake.
    pub fn refusal(&self, conn: &Connection) -> Result<Option<Refusal>, String> {
        if !self.alone {
            return Ok(None);
        }
        if let Some(write::OtherTimezone { time, written, here }) = write::other_timezone(conn)? {
            return Ok(Some(Refusal {
                why: format!(
                    "the server's time zone has changed: the times in the database were written at UTC{written} (the last scan's: {time}), and this \
                     server would write that moment at UTC{here}, so the two could not be compared. Nothing is scanned; set TZ back to what it was, and \
                     start the server again"
                ),
                for_good: true,
            }));
        }
        let for_now = |why: String| Ok(Some(Refusal { why, for_good: false }));
        let (id, music): (i64, String) =
            conn.query_row("SELECT id, path FROM library", [], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| format!("read the library: {e}"))?;
        let songs = some_songs(conn, id)?;
        if songs.is_empty() {
            return Ok(None);
        }
        if let Some(away) = find::away(&music) {
            return for_now(format!(
                "{away}, but the library has songs. Nothing is scanned until they are back, or a scan would take all of them for gone. If the folder \
                 is meant to be empty, put any file or folder into it"
            ));
        }
        if self.cfg.purge_missing != "never" && !any_is_in(&songs, &music) {
            return for_now(format!(
                "none of the library's songs was found in {music}, and a scan would delete them, with their plays and stars \
                 (Scanner.PurgeMissing={}). Nothing is scanned until they are back. If it is the right folder, set Scanner.PurgeMissing to never until \
                 the songs are found again",
                self.cfg.purge_missing
            ));
        }
        Ok(None)
    }

    /// Names the playback library's folder (`renditions::folder`): no scan runs while it is there and inside the music.
    pub fn with_renditions(mut self, folder: PathBuf) -> Live {
        self.renditions = Some(folder);
        self
    }

    pub fn cfg(&self) -> &ScannerConfig {
        &self.cfg
    }

    /// Opens the live database for a scan, refusing what a scan must not run on: another schema than this server's,
    /// more than one library, settings Navidrome refuses or this scan does not do (`write::check_before_scan`), a
    /// library folder that is not there, SQLite's temporary files or the playback library's inside it, DFF tracks a
    /// Navidrome that does not read `.dff` would mark missing. Nothing is written.
    pub fn open(&self) -> Result<(Connection, LiveLibrary), String> {
        let conn = open_live(&self.db_path)?;
        write::check_before_scan(&conn, &self.cfg)?;
        let (id, path): (i64, String) =
            conn.query_row("SELECT id, path FROM library", [], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| format!("read the library: {e}"))?;
        let music = fs::canonicalize(&path).map_err(|e| format!("the library's folder {path}: {e}"))?;
        if !music.is_dir() {
            return Err(format!("the library's folder {path} is not a folder"));
        }
        // SQLite's own temporary files (sorts, temporary indexes) never go into the music, whose times are Go's hashes
        for tmp in [std::env::var_os("SQLITE_TMPDIR").map(PathBuf::from), Some(std::env::temp_dir())].into_iter().flatten() {
            if fs::canonicalize(&tmp).is_ok_and(|t| t.starts_with(&music)) {
                return Err(format!("the temporary folder {} is inside the library's folder: point SQLITE_TMPDIR / TMPDIR elsewhere", tmp.display()));
            }
        }
        // the playback library's FLAC and Opus files would come into the library as thousands of new songs
        if let Some(folder) = self.renditions.as_ref().filter(|f| f.is_dir() && walk::walks_into(&music, f, self.cfg.ignore_dot_folders)) {
            return Err(format!(
                "the playback library's folder {} is inside the library's folder {path}: a scan would take its files for songs; move it out (SONUS_RENDITIONS_DIR)",
                folder.display()
            ));
        }
        let go_reads_dff = reads_dff(&self.data_folder);
        let dff_rows: i64 =
            conn.query_row("SELECT count(*) FROM media_file WHERE lower(suffix) = 'dff'", [], |r| r.get(0)).map_err(|e| format!("count DFF tracks: {e}"))?;
        if dff_rows > 0 && !go_reads_dff {
            return Err(format!(
                "the database has {dff_rows} DFF tracks, but Navidrome's {} does not read .dff: a scan would mark them missing",
                self.data_folder.join("resources").join("mime_types.yaml").display()
            ));
        }
        Ok((conn, LiveLibrary { id, music, go_reads_dff }))
    }

    /// One scan of the live database, as Navidrome's scan control runs it (`controller.ScanFolders`): `targets`
    /// library-relative and clean (`"."` the root; none: the whole library).
    pub fn scan(&self, full: bool, targets: &[String], progress: &Progress) -> Result<ScanReport, String> {
        let (mut conn, lib) = self.open()?;
        check_targets(&conn, lib.id, targets)?;
        let folder_hashes_from_go = take_hashes_from_go(&conn)?;
        let opts = ScanOptions {
            music: &lib.music,
            full,
            targets,
            cfg: &self.cfg,
            threads: self.threads,
            go_reads_dff: lib.go_reads_dff,
            folder_hashes_from_go,
            analyze: AnalyzeMarks::Controller,
            artist_images_in: Some(&self.data_folder),
            progress: Some(progress),
        };
        let report = write::scan(&mut conn, &opts);
        let _ = conn.close();
        report
    }
}

/// Some of the songs a library has, by their paths in its folder: those not missing first. None: it has none at all.
pub fn some_songs(conn: &Connection, library: i64) -> Result<Vec<String>, String> {
    conn.prepare("SELECT path FROM media_file WHERE library_id = ?1 ORDER BY missing, random() LIMIT ?2")
        .and_then(|mut songs| songs.query_map([library, SONGS_LOOKED_FOR], |r| r.get(0))?.collect())
        .map_err(|e| format!("read the library's songs: {e}"))
}

/// Whether one of the songs is in the folder: enough to know it by.
pub fn any_is_in(songs: &[String], folder: &str) -> bool {
    songs.iter().any(|song| Path::new(folder).join(song).exists())
}

/// The live database, read and written as the server's own connections do (`db.rs`), schema checked.
pub fn open_live(path: &Path) -> Result<Connection, String> {
    // no CREATE: Navidrome makes the file
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags).map_err(|e| format!("open {}: {e}", path.display()))?;
    conn.busy_timeout(BUSY_TIMEOUT).map_err(|e| e.to_string())?;
    conn.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(())).map_err(|e| e.to_string())?;
    crate::db::check_sqlite(&conn)?;
    crate::db::check_schema(&conn)?;
    Ok(conn)
}

/// What Go's start-up would scan for, whatever `Scanner.Enabled` says (`runInitialScan`), in Go's order: none when
/// nothing calls for it (`ScanOnStartup` is not here: the server's own start-up scan honours it).
pub fn startup_scan(conn: &Connection, cfg: &ScannerConfig) -> Result<Option<StartupScan>, String> {
    let property = |key: &str| -> Result<String, String> {
        conn.query_row("SELECT value FROM property WHERE id = ?1", [key], |r| r.get::<_, String>(0))
            .optional()
            .map(Option::unwrap_or_default)
            .map_err(|e| format!("read {key}: {e}"))
    };
    if property("FullScanAfterMigration")? == "1" {
        return Ok(Some(StartupScan::AfterMigration));
    }
    // `pidHashChanged`: strings.EqualFold, an unset property being ""
    let same = |stored: String, configured: &str| stored.to_lowercase() == configured.to_lowercase();
    if !same(property("PIDAlbum")?, &cfg.pid_album) || !same(property("PIDTrack")?, &cfg.pid_track) {
        return Ok(Some(StartupScan::PidChanged));
    }
    if crate::admin::maintenance::scan_in_progress(conn).map_err(|e| format!("read the libraries: {e}"))? {
        return Ok(Some(StartupScan::Interrupted));
    }
    Ok(None)
}

/// Clears `FullScanAfterMigration`, as Go does before the scan it asks for.
pub fn clear_after_migration(conn: &Connection) -> Result<(), String> {
    conn.execute("DELETE FROM property WHERE id = 'FullScanAfterMigration'", []).map(|_| ()).map_err(|e| format!("clear FullScanAfterMigration: {e}"))
}

/// A scan target's folder as a client gives it (`startScan`'s `target=<library>:<folder>`), as the walk takes it:
/// relative to the library and clean (`Artist/Album`; `"."` the root). Go walks it as written and cleans it only to
/// look it up, so anything else is refused here rather than scanned otherwise than Go would.
pub fn clean_target(folder: &str) -> Result<String, String> {
    if folder == "." {
        return Ok(".".to_string());
    }
    let drive = folder.len() >= 2 && folder.as_bytes()[1] == b':';
    let plain = !folder.is_empty() && !drive && !folder.contains(['\\', '\0']) && folder.split('/').all(|p| !p.is_empty() && p != "." && p != "..");
    if plain { Ok(folder.to_string()) } else { Err(format!("{folder:?}: give the folder relative to the library and clean ('Artist/Album')")) }
}

/// Go's `libraryRelativePath` (`scanner/scanner.go`): an absolute folder inside the library (`library_path` as the
/// database has it) becomes relative to it, `/`-separated and clean (the library's own folder is `"."`); a relative
/// folder, or an absolute one outside the library, is returned as it is. Lexical, as Go's `filepath.Abs` and `Rel`.
pub fn library_relative_path(library_path: &str, folder: &str) -> String {
    let folder_path = Path::new(folder);
    if !folder_path.is_absolute() {
        return folder.to_string();
    }
    let library = Path::new(library_path);
    let absolute = if library.is_absolute() {
        library.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(library),
            Err(_) => return folder.to_string(),
        }
    };
    let (Some(library), Some(folder_clean)) = (lexical_clean(&absolute), lexical_clean(folder_path)) else {
        return folder.to_string();
    };
    match folder_clean.strip_prefix(&library) {
        Ok(rest) if rest.as_os_str().is_empty() => ".".to_string(),
        Ok(rest) => rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"),
        Err(_) => folder.to_string(),
    }
}

/// An absolute path with `.`, `..` and repeated separators resolved without the file system (Go's `filepath.Clean`);
/// None when it is not absolute.
pub(super) fn lexical_clean(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    if !path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            // `..` at the root stays at the root
            Component::ParentDir => {
                if out.parent().is_some() {
                    out.pop();
                }
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    Some(out)
}

/// Refuses targets Go's folder match (`path = target OR path LIKE 'target/%'`: without case for ASCII, `_` and `%`
/// as wildcards) would stretch to folders that are not under them: a selective scan marks every folder it matches
/// and does not walk missing, and with `PurgeMissing` it deletes their tracks. Go scans such a target anyway; on the
/// live database a typo must not cost a library its history.
pub fn check_targets(conn: &Connection, library_id: i64, targets: &[String]) -> Result<(), String> {
    for target in targets.iter().filter(|t| t.as_str() != ".") {
        let mut statement = conn
            .prepare("SELECT path, name FROM folder WHERE library_id = ?1 AND missing = 0 AND (path = ?2 OR path LIKE ?3)")
            .map_err(|e| format!("read the folders: {e}"))?;
        let rows = statement
            .query_map(params![library_id, target, format!("{target}/%")], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| format!("read the folders: {e}"))?;
        let mut strays = Vec::new();
        for row in rows {
            let (path, name) = row.map_err(|e| format!("read the folders: {e}"))?;
            if path != *target && !path.starts_with(&format!("{target}/")) {
                strays.push(if path == "." || path.is_empty() { name } else { format!("{path}/{name}") });
            }
        }
        if !strays.is_empty() {
            strays.sort();
            let shown = strays.iter().take(3).map(|s| format!("{s:?}")).collect::<Vec<_>>().join(", ");
            return Err(format!(
                "the target {target:?} also matches {} folder(s) that are not under it ({shown}: Go matches a target without case and takes `_` and `%` as wildcards), which the scan would mark missing: give the folder as it is written",
                strays.len()
            ));
        }
    }
    Ok(())
}

/// Whether Navidrome reads `.dff`: its `mime_types.yaml` from the data folder's `resources` (decision 7's overlay,
/// which replaces the embedded one whole) lists the extension.
pub fn reads_dff(data_folder: &Path) -> bool {
    let Ok(text) = fs::read_to_string(data_folder.join("resources").join("mime_types.yaml")) else { return false };
    text.lines().any(|line| {
        let line = line.trim().trim_matches(['"', '\'']);
        line.strip_prefix(".dff").is_some_and(|rest| rest.trim_start_matches(['"', '\'']).trim_start().starts_with(':'))
    })
}

/// Whether the stored folder hashes are Go's: true until a Rust scan first writes into this database, false from then
/// on (each later Go scan rewrites only the hashes of the folders it reads, so they are never all Go's again). Marks
/// the database as written by a Rust scan.
fn take_hashes_from_go(conn: &Connection) -> Result<bool, String> {
    let fail = |e: rusqlite::Error| format!("the scan state ({STATE_TABLE}): {e}");
    conn.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS {STATE_TABLE} (id INTEGER PRIMARY KEY CHECK (id = 1), rust_wrote_hashes INTEGER NOT NULL DEFAULT 0);
         INSERT INTO {STATE_TABLE} (id, rust_wrote_hashes) VALUES (1, 0) ON CONFLICT(id) DO NOTHING;"
    ))
    .map_err(fail)?;
    let written: bool = conn.query_row(&format!("SELECT rust_wrote_hashes FROM {STATE_TABLE} WHERE id = 1"), [], |r| r.get(0)).map_err(fail)?;
    conn.execute(&format!("UPDATE {STATE_TABLE} SET rust_wrote_hashes = 1 WHERE id = 1"), []).map_err(fail)?;
    Ok(!written)
}

#[cfg(test)]
mod tests {
    #[test]
    fn absolute_targets_inside_the_library_become_relative_as_go_makes_them() {
        let lib = std::env::temp_dir().join("sonus-lib-rel");
        let lib_s = lib.to_string_lossy().into_owned();
        let inside = lib.join("Artist").join("Album");
        assert_eq!(library_relative_path(&lib_s, &inside.to_string_lossy()), "Artist/Album");
        assert_eq!(library_relative_path(&lib_s, &lib_s), ".");
        // cleaned on the way, as filepath.Rel cleans
        let messy = format!(
            "{}{}Artist{}.{}Album{}..{}Album",
            lib_s,
            std::path::MAIN_SEPARATOR,
            std::path::MAIN_SEPARATOR,
            std::path::MAIN_SEPARATOR,
            std::path::MAIN_SEPARATOR,
            std::path::MAIN_SEPARATOR
        );
        assert_eq!(library_relative_path(&lib_s, &messy), "Artist/Album");
        // outside the library, or relative: as it is
        let outside = std::env::temp_dir().join("elsewhere").to_string_lossy().into_owned();
        assert_eq!(library_relative_path(&lib_s, &outside), outside);
        let escape = format!("{}{}..{}x", lib_s, std::path::MAIN_SEPARATOR, std::path::MAIN_SEPARATOR);
        assert_eq!(library_relative_path(&lib_s, &escape), escape);
        assert_eq!(library_relative_path(&lib_s, "Artist/Album"), "Artist/Album");
        assert_eq!(library_relative_path(&lib_s, ""), "");
        // a sibling that shares the library's name as a prefix is not inside it
        let sibling = format!("{lib_s}x{}A", std::path::MAIN_SEPARATOR);
        assert_eq!(library_relative_path(&lib_s, &sibling), sibling);
    }

    use super::*;

    #[test]
    fn targets_are_taken_only_clean() {
        assert_eq!(clean_target("Artist/Album").unwrap(), "Artist/Album");
        assert_eq!(clean_target(".").unwrap(), ".");
        for bad in ["", "/abs", "a//b", "a/./b", "a/../b", "..", "a/", "a\\b", "C:x", "C:"] {
            assert!(clean_target(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn dff_is_read_when_the_overlay_lists_it() {
        let dir = std::env::temp_dir().join(format!("sonus-7e-dff-{}", crate::id::random_hex(6).unwrap()));
        assert!(!reads_dff(&dir), "no overlay: Go's own list, without .dff");
        fs::create_dir_all(dir.join("resources")).unwrap();
        fs::write(dir.join("resources/mime_types.yaml"), "types:\n  .flac: audio/flac\n").unwrap();
        assert!(!reads_dff(&dir));
        fs::write(dir.join("resources/mime_types.yaml"), "types:\n  .flac: audio/flac\n  .dff: audio/x-dff\n").unwrap();
        assert!(reads_dff(&dir));
        fs::write(dir.join("resources/mime_types.yaml"), "types:\n  \".dff\": audio/x-dff\n").unwrap();
        assert!(reads_dff(&dir));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_target_go_would_stretch_is_refused() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE folder (id TEXT, library_id INTEGER, path TEXT, name TEXT, missing BOOL DEFAULT 0);
             INSERT INTO folder (id, library_id, path, name) VALUES
               ('r', 1, '', '.'), ('a', 1, '.', 'Rock_Pop'), ('b', 1, 'Rock_Pop', 'Album'), ('b2', 1, 'Rock_Pop/Album', 'CD1'),
               ('c', 1, '.', 'RockXPop'), ('d', 1, 'RockXPop', 'Other'), ('d2', 1, 'RockXPop/Other', 'CD1'),
               ('e', 1, '.', 'rock'), ('f', 1, 'rock', 'X'), ('g', 1, 'rock/X', 'Deep');",
        )
        .unwrap();
        // `_` matches any character: Rock_Pop/% also matches RockXPop/Other (the folder CD1 in it)
        let err = check_targets(&conn, 1, &["Rock_Pop".to_string()]).unwrap_err();
        assert!(err.contains("RockXPop/Other/CD1"), "{err}");
        // without case: Rock/% matches rock/X (the folder Deep in it)
        assert!(check_targets(&conn, 1, &["Rock".to_string()]).unwrap_err().contains("rock/X/Deep"));
        assert!(check_targets(&conn, 1, &["RockXPop".to_string(), ".".to_string()]).is_ok());
        assert!(check_targets(&conn, 1, &["rock".to_string(), "Rock_Pop/Album".to_string()]).is_ok());
    }
}
