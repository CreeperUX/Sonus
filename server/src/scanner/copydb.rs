//! Copies of the frozen Go's database for a Rust scan (step 7b), and the guard that keeps that scan off any live
//! database (`docs/scanner.md` §4.9).
//!
//! A scan writes only into a copy this module made:
//! - [`make_copy`] (`sonus-server scan-copy --from <db> --to <new file>`) reads the source read-only (a private
//!   snapshot when it has a `-wal`: `tempdb::ReadOnlyInputDb`), copies it page for page with SQLite's backup API
//!   (rowids, and so the FTS index, stay as they are; `VACUUM INTO` may renumber them), into a file that did not
//!   exist, outside the source's folder, not named `navidrome.db`; and marks it: a `sonus_scan_copy` row holding the
//!   copy's own resolved path.
//! - [`open_for_scan`] (`sonus-server scan --db <copy>`) refuses, before it writes anything:
//!   a file named `navidrome.db`; the database the environment points Navidrome at (`ND_DBPATH`, `ND_DATAFOLDER`);
//!   a database with a `-wal`, `-shm` or `-journal` beside it (open somewhere, or not closed cleanly); a database
//!   without the mark, or whose mark names another path (a copy moved or restored somewhere is not the copy that was
//!   made); a schema other than the one this server knows. It then takes SQLite's exclusive lock and keeps it while
//!   the scan runs: if anything has the file open the lock fails and the scan is refused, and nothing can open it
//!   until the scan ends.
//!
//! The mark is a table Navidrome never reads (the fork's own tables are `sonus_*` too); the frozen Go starts on a
//! marked copy as on any other database.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, MAIN_DB, OpenFlags, OptionalExtension, params};

use super::tempdb::{ReadOnlyInputDb, quick_check};
use crate::gotime;

/// The table that marks a database as a copy made for a scan.
pub const MARKER_TABLE: &str = "sonus_scan_copy";

/// What [`make_copy`] made.
#[derive(Debug, Clone)]
pub struct CopyInfo {
    pub copy: PathBuf,
    pub source: PathBuf,
    pub bytes: u64,
}

fn sidecar(db: &Path, suffix: &str) -> PathBuf {
    let mut s = db.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

fn is_live_name(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("navidrome.db"))
}

/// Makes `to`, a new file, a marked copy of the database `from`.
pub fn make_copy(from: &Path, to: &Path) -> Result<CopyInfo, String> {
    let source = fs::canonicalize(from).map_err(|e| format!("--from {}: {e}", from.display()))?;
    if !source.is_file() {
        return Err(format!("--from {} is not a file", from.display()));
    }
    let name = to.file_name().ok_or_else(|| format!("--to needs a file name: {}", to.display()))?;
    if cfg!(windows) && name.to_string_lossy().contains(':') {
        return Err(format!("--to {}: a ':' in the file name names an alternate data stream on Windows", to.display()));
    }
    if is_live_name(to) {
        return Err(format!("--to {}: a copy is never named navidrome.db (the scan refuses that name, the live database's)", to.display()));
    }
    let parent = match to.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let canon_parent = fs::canonicalize(&parent).map_err(|e| format!("--to folder {}: {e}", parent.display()))?;
    let source_dir = source.parent().map(Path::to_path_buf).unwrap_or_default();
    if canon_parent.starts_with(&source_dir) {
        return Err(format!("--to {} is inside {}, the source database's folder: put the copy somewhere else", to.display(), source_dir.display()));
    }
    let target = canon_parent.join(name);
    for suffix in ["-wal", "-shm", "-journal"] {
        if sidecar(&target, suffix).exists() {
            return Err(format!("{} exists: remove it first", sidecar(&target, suffix).display()));
        }
    }
    // Reserve the name: never overwrite a file.
    fs::OpenOptions::new().write(true).create_new(true).open(&target).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            format!("--to {} already exists; name a new file (it is never overwritten)", to.display())
        } else {
            format!("--to {}: {e}", to.display())
        }
    })?;
    let result = (|| -> Result<u64, String> {
        {
            let src = ReadOnlyInputDb::open(&source, std::slice::from_ref(&source_dir))?;
            src.conn.backup(MAIN_DB, &target, None).map_err(|e| format!("copy {} with the backup API: {e}", source.display()))?;
        }
        let conn = Connection::open_with_flags(&target, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)
            .map_err(|e| format!("open the copy {}: {e}", target.display()))?;
        quick_check(&conn)?;
        crate::db::check_schema(&conn)?;
        // A copy of a copy is marked afresh: the mark names this file.
        conn.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS {MARKER_TABLE} (id INTEGER PRIMARY KEY CHECK (id = 1), copy_path TEXT NOT NULL, source_path TEXT NOT NULL, made_at TEXT NOT NULL);
             DELETE FROM {MARKER_TABLE};"
        ))
        .map_err(|e| format!("mark the copy: {e}"))?;
        conn.execute(
            &format!("INSERT INTO {MARKER_TABLE} (id, copy_path, source_path, made_at) VALUES (1, ?1, ?2, ?3)"),
            params![path_text(&target), path_text(&source), gotime::now_local()],
        )
        .map_err(|e| format!("mark the copy: {e}"))?;
        conn.close().map_err(|(_, e)| format!("close the copy: {e}"))?;
        Ok(fs::metadata(&target).map(|m| m.len()).unwrap_or(0))
    })();
    match result {
        Ok(bytes) => Ok(CopyInfo { copy: target, source, bytes }),
        Err(e) => {
            // The half-made copy is this command's own file: remove it (and any sidecar SQLite left).
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let _ = fs::remove_file(sidecar(&target, suffix));
            }
            Err(e)
        }
    }
}

fn path_text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// The database Navidrome would open with this environment, when it names one (`ND_DBPATH`, or `navidrome.db` in
/// `ND_DATAFOLDER`).
fn live_database(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let data = env("ND_DATAFOLDER").filter(|s| !s.is_empty());
    let db_path = env("ND_DBPATH").filter(|s| !s.is_empty());
    if data.is_none() && db_path.is_none() {
        return None;
    }
    crate::db::locate(data.as_deref().unwrap_or("."), db_path.as_deref().unwrap_or("")).ok()
}

/// The guard: opens the copy `db` for a scan, holding SQLite's exclusive lock (see the module documentation).
pub fn open_for_scan(db: &Path, env: &dyn Fn(&str) -> Option<String>) -> Result<Connection, String> {
    if is_live_name(db) {
        return Err(format!("{}: refusing a file named navidrome.db; a scan writes only into a copy made by `sonus-server scan-copy`", db.display()));
    }
    let path = fs::canonicalize(db).map_err(|e| format!("--db {}: {e}", db.display()))?;
    if is_live_name(&path) {
        return Err(format!("{} leads to {}: refusing a file named navidrome.db", db.display(), path.display()));
    }
    if !path.is_file() {
        return Err(format!("--db {} is not a file", db.display()));
    }
    if let Some(live) = live_database(env) {
        if fs::canonicalize(&live).is_ok_and(|l| l == path) {
            return Err(format!("--db {} is the database this environment gives Navidrome (ND_DBPATH / ND_DATAFOLDER): refusing", db.display()));
        }
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let s = sidecar(&path, suffix);
        if s.exists() {
            return Err(format!(
                "{} exists: the database is open somewhere, or was not closed cleanly; stop what has it open, or make a new copy",
                s.display()
            ));
        }
    }
    // Check the mark without taking any lock or writing anything (immutable, read-only).
    {
        let uri = format!("file:{}?mode=ro&immutable=1", uri_path(&path));
        let ro = Connection::open_with_flags(uri, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX)
            .map_err(|e| format!("open {} read-only: {e}", path.display()))?;
        check_mark(&ro, &path)?;
        crate::db::check_schema(&ro)?;
    }
    let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    conn.execute_batch("PRAGMA busy_timeout = 0; PRAGMA locking_mode = EXCLUSIVE;").map_err(|e| format!("lock {}: {e}", path.display()))?;
    conn.execute_batch("BEGIN EXCLUSIVE; COMMIT;").map_err(|e| format!("{} is open in another process (could not lock it: {e}): refusing", path.display()))?;
    // Under the lock, the mark once more: nothing can change it from here on.
    check_mark(&conn, &path)?;
    conn.execute_batch("PRAGMA busy_timeout = 15000;").map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(conn)
}

/// The copy's mark must name this very file.
fn check_mark(conn: &Connection, path: &Path) -> Result<(), String> {
    let has: Option<String> = conn
        .query_row("SELECT name FROM sqlite_master WHERE type='table' AND name=?1", [MARKER_TABLE], |r| r.get(0))
        .optional()
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    if has.is_none() {
        return Err(format!("{} is not a copy made by `sonus-server scan-copy` (it has no {MARKER_TABLE} table): refusing", path.display()));
    }
    let marked: Vec<String> = {
        let mut stmt = conn.prepare(&format!("SELECT copy_path FROM {MARKER_TABLE}")).map_err(|e| format!("read the mark: {e}"))?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(|e| format!("read the mark: {e}"))?;
        rows.collect::<Result<_, _>>().map_err(|e| format!("read the mark: {e}"))?
    };
    match marked.as_slice() {
        [one] if Path::new(one) == path => Ok(()),
        [one] => Err(format!(
            "{} was made as a copy at {one}, not here: a copy that was moved or restored is not scanned; make a new one with `sonus-server scan-copy`",
            path.display()
        )),
        _ => Err(format!("{}: its {MARKER_TABLE} table does not hold exactly one row: refusing", path.display())),
    }
}

fn uri_path(path: &Path) -> String {
    let mut s = path.to_string_lossy().replace('\\', "/");
    if let Some(stripped) = s.strip_prefix("//?/") {
        s = format!("/{stripped}");
    } else if !s.starts_with('/') {
        s = format!("/{s}");
    }
    s.replace('%', "%25").replace('?', "%3F").replace('#', "%23")
}
