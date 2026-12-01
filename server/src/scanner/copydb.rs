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
//!   made); a schema other than the one this server knows; a file with more than one name, the live database or the
//!   copy's source reached by another name (device and inode on Unix); a copy beside a `navidrome.db`. It then takes
//!   SQLite's exclusive lock and keeps it while the scan runs. The lock is advisory: it refuses, and keeps out, WAL
//!   connections (Navidrome's pool, the gateway), not an idle rollback-journal connection, an `immutable=1` reader or
//!   the file reached over SMB/NFS or another mount path. The barrier is the name and the mark. A copy on a Windows
//!   network path (UNC, or a mapped drive, which resolves to one) is refused: SQLite's locks do not hold there. On
//!   Windows a file's identity is its resolved path; SQLite opens it without `FILE_SHARE_DELETE`, so while the scan
//!   holds it, no other file can take its name.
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

/// A Windows network path: `\\server\share\...`, or `\\?\UNC\...` (what a mapped network drive resolves to).
fn is_unc(path: &Path) -> bool {
    let s = path.to_string_lossy();
    cfg!(windows) && (s.starts_with(r"\\?\UNC\") || (s.starts_with(r"\\") && !s.starts_with(r"\\?\") && !s.starts_with(r"\\.\")))
}

fn refuse_unc(path: &Path, what: &str) -> Result<(), String> {
    if is_unc(path) {
        return Err(format!("{what} {} is on a network share (UNC, or a mapped drive): SQLite's locks do not hold there; use a local disk", path.display()));
    }
    Ok(())
}

/// Makes `to`, a new file, a marked copy of the database `from`.
pub fn make_copy(from: &Path, to: &Path) -> Result<CopyInfo, String> {
    make_copy_in(from, to, &std::env::temp_dir())
}

/// [`make_copy`], with `tmp` as the temporary folder (the process's, `TMPDIR` / `TEMP`).
fn make_copy_in(from: &Path, to: &Path, tmp: &Path) -> Result<CopyInfo, String> {
    refuse_unc(from, "--from")?;
    let source = fs::canonicalize(from).map_err(|e| format!("--from {}: {e}", from.display()))?;
    refuse_unc(&source, "--from")?;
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
    refuse_unc(to, "--to")?;
    let canon_parent = fs::canonicalize(&parent).map_err(|e| format!("--to folder {}: {e}", parent.display()))?;
    refuse_unc(&canon_parent, "--to")?;
    let source_dir = source.parent().map(Path::to_path_buf).unwrap_or_default();
    if canon_parent.starts_with(&source_dir) {
        return Err(format!("--to {} is inside {}, the source database's folder: put the copy somewhere else", to.display(), source_dir.display()));
    }
    let target = canon_parent.join(name);
    // Never into a music folder the source describes (each library's path), and no private snapshot there either.
    // Read without a lock or a write (immutable): a guard, not the copy.
    let musics = source_library_paths(&source)?;
    let tmp = fs::canonicalize(tmp).unwrap_or_else(|_| tmp.to_path_buf());
    for music in &musics {
        if canon_parent.starts_with(music) {
            return Err(format!("--to {} is inside the library's music folder {}: put the copy elsewhere", to.display(), music.display()));
        }
        if tmp.starts_with(music) {
            return Err(format!("the temporary folder {} is inside the library's music folder: point TMPDIR (TEMP on Windows) elsewhere", tmp.display()));
        }
    }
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
        let rust_hashes = {
            let forbidden: Vec<PathBuf> = std::iter::once(source_dir.clone()).chain(musics.iter().cloned()).collect();
            let src = ReadOnlyInputDb::open(&source, &forbidden)?;
            // the library paths once more, now with what the source's -wal holds
            for music in library_paths(&src.conn, &source)? {
                if canon_parent.starts_with(&music) {
                    return Err(format!("--to {} is inside the library's music folder {}: put the copy elsewhere", to.display(), music.display()));
                }
            }
            let by_rust = hashes_by_rust(&src.conn)?;
            src.conn.backup(MAIN_DB, &target, None).map_err(|e| format!("copy {} with the backup API: {e}", source.display()))?;
            by_rust
        };
        let conn = Connection::open_with_flags(&target, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)
            .map_err(|e| format!("open the copy {}: {e}", target.display()))?;
        quick_check(&conn)?;
        crate::db::check_schema(&conn)?;
        // A copy of a copy is marked afresh: the mark names this file. Whether a Rust scan wrote its folder hashes carries
        // over from the source's mark.
        conn.execute_batch(&format!(
            "DROP TABLE IF EXISTS {MARKER_TABLE};
             CREATE TABLE {MARKER_TABLE} (id INTEGER PRIMARY KEY CHECK (id = 1), copy_path TEXT NOT NULL, source_path TEXT NOT NULL, made_at TEXT NOT NULL, rust_scanned INTEGER NOT NULL);"
        ))
        .map_err(|e| format!("mark the copy: {e}"))?;
        conn.execute(
            &format!("INSERT INTO {MARKER_TABLE} (id, copy_path, source_path, made_at, rust_scanned) VALUES (1, ?1, ?2, ?3, ?4)"),
            params![path_text(&target), path_text(&source), gotime::now_local(), rust_hashes],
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

/// Every library path the source names, resolved. Refused when one does not exist here (the copy could not be kept out
/// of it: run `scan-copy` where the music is mounted at the path the database names) or the source cannot be read.
/// Read from the main file alone (immutable), before any snapshot is made; [`library_paths`] reads them again from the
/// snapshot.
fn source_library_paths(source: &Path) -> Result<Vec<PathBuf>, String> {
    let uri = format!("file:{}?mode=ro&immutable=1", uri_path(source));
    let ro = Connection::open_with_flags(uri, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| format!("read the library paths of {}: {e}", source.display()))?;
    library_paths(&ro, source)
}

/// The library paths `conn` names, resolved (see [`source_library_paths`]).
fn library_paths(conn: &Connection, source: &Path) -> Result<Vec<PathBuf>, String> {
    let read = |e: rusqlite::Error| format!("read the library paths of {}: {e}", source.display());
    let paths: Vec<String> = {
        let mut stmt = conn.prepare("SELECT path FROM library ORDER BY id").map_err(read)?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(read)?;
        rows.collect::<Result<_, _>>().map_err(read)?
    };
    paths
        .iter()
        .map(|p| {
            fs::canonicalize(p).map_err(|e| {
                format!("the library's music folder {p} is not here ({e}): run scan-copy where the music is mounted at the path the database names")
            })
        })
        .collect()
}

fn path_text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Every database Navidrome could be opening as its live one, as far as this process can tell: `ND_DATAFOLDER` and
/// `ND_DBPATH`; what the gateway's own settings resolve to (`ND_CONFIGFILE`, the file's `DataFolder`/`DbPath`); the
/// `DataFolder`/`DbPath` of each config file given. A relative `DbPath` is tried against this directory and against the
/// data folder (Go resolves it against its own working directory, which this process cannot know).
fn live_databases(env: &dyn Fn(&str) -> Option<String>, configs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut add = |data: Option<String>, db_path: Option<String>| {
        let (data, db_path) = (data.filter(|s| !s.is_empty()), db_path.filter(|s| !s.is_empty()));
        if data.is_none() && db_path.is_none() {
            return;
        }
        let data = data.unwrap_or_else(|| ".".to_string());
        if let Ok(p) = crate::db::locate(&data, db_path.as_deref().unwrap_or("")) {
            if p.is_relative() {
                out.push(Path::new(&data).join(&p));
            }
            out.push(p);
        }
    };
    add(env("ND_DATAFOLDER"), env("ND_DBPATH"));
    if let Ok(cfg) = crate::config::Config::load(crate::config::Sources { var: env, args: Vec::new(), files: &crate::config::RealFiles }) {
        add(Some(cfg.shared.data_folder), Some(cfg.shared.db_path));
    }
    // Navidrome's config file read directly as well: the gateway's loader refuses settings of its own (and then names
    // no database), the file's DataFolder/DbPath still count.
    let own = super::config::ScannerConfig::navidrome_file(env);
    for file in configs.iter().chain(own.iter()) {
        let Ok(text) = fs::read_to_string(file) else { continue };
        let Ok(table) = text.trim_start_matches('\u{feff}').parse::<toml::Table>() else { continue };
        let get =
            |names: &[&str]| table.iter().find(|(k, _)| names.iter().any(|n| k.eq_ignore_ascii_case(n))).and_then(|(_, v)| v.as_str().map(str::to_string));
        add(get(&["DataFolder", "ND_DATAFOLDER"]), get(&["DbPath", "ND_DBPATH"]));
    }
    out
}

/// A file's identity: device and inode on Unix (a hard link or a bind mount of the same file has the same), its
/// resolved path elsewhere.
#[cfg(unix)]
fn identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

#[cfg(not(unix))]
fn identity(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok()
}

/// How many names the file has (Unix; elsewhere one is assumed: Windows reports it only through an unstable API).
#[cfg(unix)]
fn links(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).map(|m| m.nlink()).unwrap_or(1)
}

#[cfg(not(unix))]
fn links(_: &Path) -> u64 {
    1
}

/// The guard: opens the copy `db` for a scan, holding SQLite's exclusive lock (see the module documentation).
pub fn open_for_scan(db: &Path, env: &dyn Fn(&str) -> Option<String>) -> Result<Connection, String> {
    open_for_scan_with(db, env, &[])
}

/// [`open_for_scan`], also refusing the database the given Navidrome config files name.
pub fn open_for_scan_with(db: &Path, env: &dyn Fn(&str) -> Option<String>, configs: &[PathBuf]) -> Result<Connection, String> {
    open_checked(db, env, configs, true)
}

/// The guard; `check_links: false` only in a test that reaches the lock with a second name (Unix refuses one first).
fn open_checked(db: &Path, env: &dyn Fn(&str) -> Option<String>, configs: &[PathBuf], check_links: bool) -> Result<Connection, String> {
    let links = |p: &Path| if check_links { links(p) } else { 1 };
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
    refuse_unc(db, "--db")?;
    refuse_unc(&path, "--db")?;
    if let Some(dir) = path.parent() {
        let listed = |e: std::io::Error| format!("list {}: {e}: cannot tell whether a navidrome.db is beside the copy; refusing", dir.display());
        let mut beside = dir.join("navidrome.db").exists();
        for entry in fs::read_dir(dir).map_err(listed)? {
            beside |= is_live_name(&entry.map_err(listed)?.path());
        }
        if beside {
            return Err(format!("--db {} is beside a navidrome.db: a copy is kept away from any live database's folder", db.display()));
        }
    }
    if links(&path) > 1 {
        return Err(format!("--db {} has more than one name (a hard link): it may be another database under this name; refusing", db.display()));
    }
    let id = identity(&path);
    for live in live_databases(env, configs) {
        if identity(&live).is_some_and(|l| Some(l) == id) {
            return Err(format!(
                "--db {} is the database Navidrome is given ({}, from ND_DBPATH / ND_DATAFOLDER or its config): refusing",
                db.display(),
                live.display()
            ));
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
        // never the source the copy was made from, whatever name it is reached by now
        let source: Option<String> =
            ro.query_row(&format!("SELECT source_path FROM {MARKER_TABLE}"), [], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
        if source.is_some_and(|src| identity(Path::new(&src)).is_some_and(|s| Some(s) == id)) {
            return Err(format!("--db {} is the database this copy was made from: refusing", db.display()));
        }
        crate::db::check_schema(&ro)?;
    }
    let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    conn.execute_batch("PRAGMA busy_timeout = 0; PRAGMA locking_mode = EXCLUSIVE;").map_err(|e| format!("lock {}: {e}", path.display()))?;
    conn.execute_batch("BEGIN EXCLUSIVE; COMMIT;").map_err(|e| format!("{} is open in another process (could not lock it: {e}): refusing", path.display()))?;
    // Under the lock, once more: the same file, the mark, and no sidecar but this connection's own -wal (in exclusive
    // mode SQLite keeps no -shm).
    if identity(&path) != id || links(&path) > 1 {
        return Err(format!("{} changed while it was being opened: refusing", path.display()));
    }
    for suffix in ["-shm", "-journal"] {
        if sidecar(&path, suffix).exists() {
            return Err(format!("{} appeared while the copy was being locked: refusing", sidecar(&path, suffix).display()));
        }
    }
    check_mark(&conn, &path)?;
    conn.execute_batch("PRAGMA busy_timeout = 15000;").map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(conn)
}

/// Whether a Rust scan wrote the folder hashes of the database `conn` reads: a marked copy says so in its mark (a mark
/// without the column, from before it existed, cannot tell: yes); Go's own database (no mark) has Go's hashes.
fn hashes_by_rust(conn: &Connection) -> Result<bool, String> {
    let marked: Option<String> = conn
        .query_row("SELECT name FROM sqlite_master WHERE type='table' AND name=?1", [MARKER_TABLE], |r| r.get(0))
        .optional()
        .map_err(|e| format!("read the source's mark: {e}"))?;
    if marked.is_none() {
        return Ok(false);
    }
    Ok(conn.query_row(&format!("SELECT rust_scanned FROM {MARKER_TABLE}"), [], |r| r.get::<_, bool>(0)).unwrap_or(true))
}

/// For a scan, under its lock: whether the copy's folder hashes are still Go's (no Rust scan wrote into it since it was
/// made from Go's database); from now on they are not. A mark from before the flag existed cannot tell: no.
pub fn take_folder_hashes_from_go(conn: &Connection) -> Result<bool, String> {
    let by_rust = hashes_by_rust(conn)?;
    let has_column = conn.prepare(&format!("SELECT rust_scanned FROM {MARKER_TABLE}")).is_ok();
    let sql = if has_column {
        format!("UPDATE {MARKER_TABLE} SET rust_scanned = 1")
    } else {
        format!("ALTER TABLE {MARKER_TABLE} ADD COLUMN rust_scanned INTEGER NOT NULL DEFAULT 1")
    };
    conn.execute_batch(&sql).map_err(|e| format!("mark the copy as scanned: {e}"))?;
    Ok(!by_rust)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder for a test.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sonus-copydb-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A database with the frozen Go's schema (in WAL mode, as Go keeps it) whose library is `music`.
    fn go_database(path: &Path, music: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(path).unwrap();
        conn.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        conn.execute_batch(include_str!("../../tests/scanner_write_schema.sql")).unwrap();
        conn.execute("INSERT INTO goose_db_version (version_id, is_applied) VALUES (0, 1), (?1, 1)", [crate::db::SCHEMA_VERSION]).unwrap();
        conn.execute(
            "INSERT INTO library (id, name, path, remote_path, last_scan_at, updated_at, created_at) VALUES (1, 'Music Library', ?1, '', '0000-00-00 00:00:00', '2026-01-01 00:00:00+00:00', '2026-01-01 00:00:00+00:00')",
            [music.to_string_lossy()],
        )
        .unwrap();
        conn.close().unwrap();
    }

    /// An idle WAL connection (no transaction open, as in Go's pool or the gateway) holds a SHARED lock on the file:
    /// past the name, sidecar and link checks (a second name of the file: on Unix the link count refuses it first),
    /// the scan's exclusive lock is refused.
    #[test]
    fn an_idle_wal_connection_keeps_the_scan_out() {
        let dir = scratch("idle");
        let music = dir.join("music");
        fs::create_dir_all(&music).unwrap();
        let source = dir.join("src").join("go.db");
        go_database(&source, &music);
        fs::create_dir_all(dir.join("held")).unwrap();
        let original = dir.join("held").join("original.db");
        make_copy(&source, &original).unwrap();
        let alias = dir.join("held").join("alias.db");
        fs::hard_link(&original, &alias).unwrap();
        let conn = Connection::open(&original).unwrap();
        conn.execute(&format!("UPDATE {MARKER_TABLE} SET copy_path = ?1"), [fs::canonicalize(&alias).unwrap().to_string_lossy()]).unwrap();
        conn.close().unwrap();
        let idle = Connection::open(&original).unwrap();
        let mode: String = idle.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(mode, "wal");
        let err = open_checked(&alias, &|_| None, &[], false).unwrap_err();
        assert!(err.contains("open in another process"), "{err}");
        drop(idle);
        let scan = open_checked(&alias, &|_| None, &[], false).expect("once the connection is closed, the copy opens");
        drop(scan);
        if cfg!(unix) {
            assert!(open_for_scan(&alias, &|_| None).unwrap_err().contains("hard link"), "with the link check, Unix refuses first");
        }
        fs::remove_dir_all(&dir).ok();
    }

    /// No copy while the temporary folder (where a private snapshot goes) is in the music folder.
    #[test]
    fn no_copy_while_the_temporary_folder_is_in_the_music() {
        let dir = scratch("tmp");
        let music = dir.join("music");
        fs::create_dir_all(music.join("tmp")).unwrap();
        let source = dir.join("src").join("go.db");
        go_database(&source, &music);
        fs::create_dir_all(dir.join("copies")).unwrap();
        let to = dir.join("copies").join("copy.db");
        let err = make_copy_in(&source, &to, &music.join("tmp")).unwrap_err();
        assert!(err.contains("temporary folder"), "{err}");
        assert!(!to.exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[cfg(windows)]
    #[test]
    fn network_paths_are_told_apart_from_local_ones() {
        assert!(is_unc(Path::new(r"\\nas\music\copy.db")));
        assert!(is_unc(Path::new(r"\\?\UNC\nas\music\copy.db")), "a mapped drive, resolved");
        assert!(!is_unc(Path::new(r"\\?\C:\copies\copy.db")));
        assert!(!is_unc(Path::new(r"C:\copies\copy.db")));
        assert!(!is_unc(Path::new("copy.db")));
        // a network source is refused with that, not with what reading it fails with
        let err = make_copy(Path::new(r"\\nas\appdata\navidrome.db"), Path::new("copy.db")).unwrap_err();
        assert!(err.contains("network share"), "{err}");
    }
}
