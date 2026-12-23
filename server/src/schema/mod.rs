//! Who owns the structure of the library's database, and how it changes (step 7f, `docs/scanner.md` §5.4).
//!
//! While Navidrome runs, it owns it: goose's version 20260922230428, frozen, checked at every start (`db.rs`) and never
//! touched here. The day Navidrome goes (phase 8) this server takes it over: the frozen structure becomes version 1
//! ([`BASELINE`]), recorded in `sonus_server_schema` like the parts this server always owned, and every later change is
//! one of [`MIGRATIONS`].
//!
//! With or without Navidrome, neither changing anything in a database:
//! - [`check_file`], before Navidrome is started, and [`check_current`], with every schema check: a database whose structure a newer server
//!   has already changed is refused, by this server and so by the last one that still runs Navidrome. Going back past a
//!   change means going back to the backup made before it.
//! - `sonus-server schema-check`: is this database the baseline, statement by statement?
//!
//! Only at the start of a server that runs no Navidrome (`SONUS_NAVIDROME=off`, `alone::prepare`):
//! - [`check_own_file`]: `check_file`, and one that cannot be read is refused too.
//! - [`take_over`]: an existing database becomes this server's, if it is the baseline to the letter. One row is written.
//!   Nothing else changes, so a server with Navidrome can still open it as long as it stays at version 1.
//! - [`create`]: a new database as Navidrome's first start makes it, for an installation that never had Navidrome.
//! - [`migrate_file`]: the migrations a database lacks, each in one transaction with its version, after a backup, while
//!   nobody else has the database open. Before the first and after each, the structure must be the one its version means.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, MAIN_DB, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params};
use tracing::{info, warn};

use crate::config::{Config, RealFiles, Sources};
use crate::db;
use crate::scanner::tempdb::ReadOnlyInputDb;

/// The library's row in `sonus_server_schema (part, version)`.
pub const PART: &str = "library";

/// The version of the structure Navidrome left.
pub const BASELINE: i64 = 1;

/// The structure at [`BASELINE`], word for word what the frozen Navidrome makes.
pub const BASELINE_SQL: &str = include_str!("baseline.sql");

/// Goose's record of the migrations the baseline adds up to.
const HISTORY_SQL: &str = include_str!("history.sql");

/// One change of the structure.
#[derive(Clone, Copy)]
pub struct Migration {
    /// One more than the version before it.
    pub version: i64,
    /// What it does, for the log.
    pub name: &'static str,
    /// The change, in the transaction that also records its version. It must do the same to a database without rows: that
    /// is how the structure of its version is known. Foreign keys are not enforced meanwhile, so a table can be made anew:
    /// the new one under another name, the rows copied, the old one dropped, the new one renamed. (Renaming the old one
    /// first would turn the other tables' foreign keys to it.) No row may be left pointing at nothing. `media_file`,
    /// `album` and `artist` made anew must keep their rows' rowids, which the search index knows them by, and get their
    /// triggers back. All of that is checked before the change is kept. Not checked: that the index has the right words, so
    /// the text of these three is changed only with their triggers in place.
    pub up: fn(&Transaction) -> rusqlite::Result<()>,
}

/// Every change since the baseline, in order. None while Navidrome runs: it knows only the baseline. A migration that was
/// released is never edited or removed.
pub const MIGRATIONS: &[Migration] = &[];

/// The version this server's structure is at.
pub fn latest(migrations: &[Migration]) -> i64 {
    migrations.last().map_or(BASELINE, |m| m.version)
}

/// The version of the library's structure, None while it is Navidrome's.
pub fn version(conn: &Connection) -> rusqlite::Result<Option<i64>> {
    let has_table: Option<String> =
        conn.query_row("SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'sonus_server_schema'", [], |r| r.get(0)).optional()?;
    if has_table.is_none() {
        return Ok(None);
    }
    conn.query_row("SELECT version FROM sonus_server_schema WHERE part = ?1", [PART], |r| r.get(0)).optional()
}

/// Refuses a database whose structure is not the one this server works with (part of `db::check_schema`): one a newer
/// server changed, or, once there are migrations, one that lacks some. While it is Navidrome's, that is the baseline.
pub fn check_current(conn: &Connection) -> Result<(), String> {
    current(conn, MIGRATIONS)
}

fn current(conn: &Connection, migrations: &[Migration]) -> Result<(), String> {
    refuse_newer(conn, migrations)?;
    match version(conn).map_err(|e| format!("cannot read the version of the library's structure: {e}"))? {
        Some(v) if v < latest(migrations) => Err(format!("the library's structure is still at version {v}: it was not brought to {}", latest(migrations))),
        _ => Ok(()),
    }
}

fn refuse_newer(conn: &Connection, migrations: &[Migration]) -> Result<(), String> {
    match version(conn).map_err(|e| format!("cannot read the version of the library's structure: {e}"))? {
        Some(v) if v > latest(migrations) => Err(format!(
            "the library's structure is at version {v}, but this Sonus server knows {}: a newer server changed it. Run that server, or go back \
             to the backup it made before the change (navidrome.db.before-structure-…): with the server stopped, delete navidrome.db-wal and \
             navidrome.db-shm, then put the backup in navidrome.db's place",
            latest(migrations)
        )),
        Some(v) if v < BASELINE => Err(format!("the library's structure is at version {v}, which no Sonus server makes")),
        _ => Ok(()),
    }
}

/// Refuses a database file whose structure a newer server changed, before Navidrome is started on it: Navidrome finds its
/// own migrations all there and would write into tables it does not know. No file, or one that cannot be read: for
/// Navidrome to say. One that another program keeps locked is refused: a newer server may be changing it.
pub fn check_file(path: &Path) -> Result<(), String> {
    check_file_within(path, BUSY_TIMEOUT)
}

fn check_file_within(path: &Path, wait: Duration) -> Result<(), String> {
    if !path.is_file() {
        return Ok(());
    }
    match open_and_read(path, wait) {
        Ok(conn) => refuse_newer(&conn, MIGRATIONS),
        Err(e) if is_locked(&e) => Err(locked(path)),
        Err(e) => {
            warn!("{}: the version of its structure cannot be read ({e}); Navidrome opens it next", path.display());
            Ok(())
        }
    }
}

/// [`check_file`] where no Navidrome opens the file next and says what is wrong with it: one that cannot be read is refused
/// too. Whether there is a database: not without a file, nor in one without a single table (what is left of a try to make
/// one that was cut short).
pub fn check_own_file(path: &Path) -> Result<bool, String> {
    // (an empty file is not even opened: SQLite would delete a -wal beside it, which may be all that is left of a database)
    if !fs::metadata(path).is_ok_and(|file| file.is_file() && file.len() > 0) {
        return Ok(false);
    }
    let conn = open_and_read(path, BUSY_TIMEOUT)
        .map_err(|e| if is_locked(&e) { locked(path) } else { format!("the database {} cannot be read: {e}. Nothing was changed in it", path.display()) })?;
    refuse_newer(&conn, MIGRATIONS)?;
    let objects: i64 =
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0)).map_err(|e| format!("read the database {}: {e}", path.display()))?;
    Ok(objects > 0)
}

/// Opens a database that is there and reads the version of its structure.
fn open_and_read(path: &Path, wait: Duration) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(wait)?;
    version(&conn).map(|_| conn)
}

fn is_locked(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(e, _) if matches!(e.code, ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked))
}

fn locked(path: &Path) -> String {
    format!("{} is locked by another program: is another server running on it?", path.display())
}

const BUSY_TIMEOUT: Duration = Duration::from_secs(15);

/// How the database's structure differs from the baseline, each as a sentence; empty when it is the same. Compared are
/// the statements that made every table, index, trigger and view, whatever their spacing, letter case and quoting. This
/// server's own later tables (`sonus_*`) may be there; anything else that is there and not in the baseline is a
/// difference too, since a migration might meet it.
pub fn differences(conn: &Connection) -> Result<Vec<String>, String> {
    differences_from(&expected(&[])?, conn)
}

/// The structure after these migrations: a database without rows that went through them.
fn expected(migrations: &[Migration]) -> Result<Connection, String> {
    let failed = |e: rusqlite::Error| format!("make the structure to compare with: {e}");
    let mut conn = Connection::open_in_memory().map_err(failed)?;
    conn.execute_batch("PRAGMA foreign_keys = OFF").map_err(failed)?;
    conn.execute_batch(BASELINE_SQL).map_err(failed)?;
    for m in migrations {
        let tx = conn.transaction().map_err(failed)?;
        (m.up)(&tx)
            .and_then(|()| tx.commit())
            .map_err(|e| format!("the change to version {} ({}) fails on a database without rows: {e}", m.version, m.name))?;
    }
    Ok(conn)
}

fn differences_from(expected: &Connection, conn: &Connection) -> Result<Vec<String>, String> {
    let expected = objects(expected).map_err(|e| format!("read the structure to compare with: {e}"))?;
    let found = objects(conn).map_err(|e| format!("read the database's structure: {e}"))?;
    let mut out = Vec::new();
    for (key @ (kind, name), object) in &expected {
        match found.get(key) {
            None => out.push(format!("the {kind} {name} is missing")),
            Some(other) if normal(&other.sql) != normal(&object.sql) || !other.table.eq_ignore_ascii_case(&object.table) => {
                out.push(format!("the {kind} {name} is made differently: {}", one_line(&other.sql)));
            }
            Some(_) => {}
        }
    }
    for ((kind, name), object) in &found {
        if !expected.contains_key(&(kind.clone(), name.clone())) && !object.table.starts_with("sonus_") {
            out.push(format!("the {kind} {name} does not belong there: {}", one_line(&object.sql)));
        }
    }
    Ok(out)
}

struct Object {
    /// The table it is or belongs to.
    table: String,
    sql: String,
}

/// Everything in `sqlite_master` but what SQLite makes by itself: its own tables, the indexes of constraints, and the
/// shadow tables of the search index.
fn objects(conn: &Connection) -> rusqlite::Result<BTreeMap<(String, String), Object>> {
    let mut statement = conn.prepare("SELECT type, name, tbl_name, coalesce(sql, '') FROM sqlite_master WHERE name NOT LIKE 'sqlite\\_%' ESCAPE '\\'")?;
    let all = statement
        .query_map([], |r| Ok(((r.get::<_, String>(0)?, r.get::<_, String>(1)?), Object { table: r.get(2)?, sql: r.get(3)? })))?
        .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
    let search: Vec<String> = all.iter().filter(|(_, o)| normal(&o.sql).starts_with("create virtual table")).map(|((_, name), _)| name.clone()).collect();
    let shadow = |name: &str| {
        search.iter().any(|s| name.strip_prefix(s.as_str()).is_some_and(|rest| ["_data", "_idx", "_content", "_docsize", "_config"].contains(&rest)))
    };
    Ok(all.into_iter().filter(|((_, name), _)| !shadow(name)).collect())
}

/// A statement without what does not change its meaning: spacing, comments, the case of words, the quotes of names.
/// Strings stay as they are.
fn normal(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut chars = sql.chars().peekable();
    // whether a space is needed before the next word
    let mut gap = false;
    let word = |out: &mut String, text: &str, gap: &mut bool| {
        let sticks = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
        if *gap && out.chars().next_back().is_some_and(sticks) && text.chars().next().is_some_and(sticks) {
            out.push(' ');
        }
        *gap = false;
        out.push_str(text);
    };
    while let Some(c) = chars.next() {
        match c {
            _ if c.is_whitespace() => gap = true,
            '-' if chars.peek() == Some(&'-') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
                gap = true;
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
                gap = true;
            }
            '\'' => {
                let mut text = String::from('\'');
                while let Some(c) = chars.next() {
                    text.push(c);
                    if c == '\'' {
                        // a doubled quote is one inside the string
                        if chars.peek() == Some(&'\'') {
                            text.push('\'');
                            chars.next();
                        } else {
                            break;
                        }
                    }
                }
                word(&mut out, &text, &mut gap);
            }
            '"' | '`' | '[' => {
                let end = if c == '[' { ']' } else { c };
                let name: String = chars.by_ref().take_while(|c| *c != end).collect();
                gap = true;
                word(&mut out, &name.to_lowercase(), &mut gap);
                gap = true;
            }
            _ => word(&mut out, &c.to_lowercase().to_string(), &mut gap),
        }
    }
    out
}

fn one_line(sql: &str) -> String {
    let line = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > 160 { format!("{}…", line.chars().take(160).collect::<String>()) } else { line }
}

/// Makes the library's structure this server's: records [`BASELINE`], when the database is at Navidrome's last version
/// and its structure is the baseline. Whether anything was written (false: it was this server's already).
///
/// Only for a server that runs no Navidrome beside it. Nothing but the one row changes, so a server with Navidrome still
/// opens the database until the first migration.
pub fn take_over(conn: &mut Connection) -> Result<bool, String> {
    let failed = |e: rusqlite::Error| format!("cannot take the library's structure over: {e}");
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(failed)?;
    let taken = take_over_in(&tx)?;
    tx.commit().map_err(failed)?;
    Ok(taken)
}

/// [`take_over`] as a part of what `tx` does: kept or not with the rest of it.
pub fn take_over_in(tx: &Transaction) -> Result<bool, String> {
    let failed = |e: rusqlite::Error| format!("cannot take the library's structure over: {e}");
    refuse_newer(tx, MIGRATIONS)?;
    if version(tx).map_err(failed)?.is_some() {
        return Ok(false);
    }
    db::check_schema(tx)?;
    let differences = differences(tx)?;
    if !differences.is_empty() {
        return Err(format!(
            "the database's structure is not the one Navidrome 0.64.2 makes, so this server does not take it over (nothing was changed): {}",
            differences.join("; ")
        ));
    }
    record(tx, BASELINE).map_err(failed)?;
    Ok(true)
}

fn record(tx: &Transaction, version: i64) -> rusqlite::Result<()> {
    tx.execute_batch("CREATE TABLE IF NOT EXISTS sonus_server_schema (part TEXT PRIMARY KEY, version INTEGER NOT NULL);")?;
    tx.execute("INSERT INTO sonus_server_schema (part, version) VALUES (?1, ?2) ON CONFLICT(part) DO UPDATE SET version = excluded.version", (PART, version))?;
    Ok(())
}

/// Navidrome's default transcodings (`consts.DefaultTranscodings`): name, target format, default bit rate, the encoder's
/// part of the command.
const TRANSCODINGS: [(&str, &str, i64, &str); 4] = [
    ("mp3 audio", "mp3", 192, "-b:a %bk -v 0 -f mp3 -"),
    ("opus audio", "opus", 128, "-b:a %bk -v 0 -c:a libopus -f opus -"),
    ("aac audio", "aac", 256, "-b:a %bk -v 0 -c:a aac -f adts -"),
    ("flac audio", "flac", 0, "-v 0 -c:a flac -f flac -"),
];

/// Makes a new database at `path` for the music in `music`, where there is none (or an empty file, which a try that was
/// cut short leaves): the structure and the rows Navidrome's migrations leave (one library, the default transcodings, a
/// full scan asked for), at [`BASELINE`] and this server's. What Navidrome's first start adds after them (the secrets, the
/// first-start mark) is the caller's. All of it is one transaction, so there is a whole database or none.
pub fn create(path: &Path, music: &str) -> Result<(), String> {
    let failed = |e: rusqlite::Error| format!("make the database {}: {e}", path.display());
    // what is left of a database whose file is gone is somebody's to look at: SQLite would delete it, or take it for part
    // of the new one. (A try that was cut short leaves a -journal beside its file, which undoes it.)
    let left: &[&str] = match fs::metadata(path) {
        Err(_) => &SIDECARS,
        Ok(file) if file.len() == 0 => &["-wal", "-shm"],
        Ok(_) => &[],
    };
    if let Some(left) = left.iter().map(|suffix| beside(path, suffix)).find(|file| file.exists()) {
        return Err(format!("{} is there without its database: move it away first", left.display()));
    }
    let mut conn = Connection::open(path).map_err(failed)?;
    conn.busy_timeout(BUSY_TIMEOUT).map_err(failed)?;
    db::check_sqlite(&conn)?;
    // nobody else can make one, or put rows into this one, meanwhile
    let tx = conn.transaction_with_behavior(TransactionBehavior::Exclusive).map_err(failed)?;
    if tx.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)).map_err(failed)? > 0 {
        return Err(format!("{} exists: a new database is made only where there is none", path.display()));
    }
    tx.execute_batch(BASELINE_SQL).map_err(failed)?;
    tx.execute_batch(HISTORY_SQL).map_err(failed)?;
    // the ids of a library from before Navidrome's persistent ids: the first scan sees they are not the configured ones
    tx.execute_batch("INSERT INTO property (id, value) VALUES ('PIDTrack', 'track_legacy'), ('PIDAlbum', 'album_legacy'), ('FullScanAfterMigration', '1');")
        .map_err(failed)?;
    for (name, format, bit_rate, encoder) in TRANSCODINGS {
        let id = crate::id::new_random().map_err(|e| format!("no random numbers: {e}"))?;
        let command = format!("ffmpeg -ss %t -i %s -map 0:a:0 -map_metadata 0 -map_metadata 0:s:a:0 {encoder}");
        tx.execute(
            "INSERT INTO transcoding (id, name, target_format, default_bit_rate, command) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, name, format, bit_rate, command],
        )
        .map_err(failed)?;
    }
    // (default_new_users: a user made later may see it)
    tx.execute("INSERT INTO library (id, name, path, default_new_users) VALUES (1, 'Music Library', ?1, 1)", [music]).map_err(failed)?;
    record(&tx, BASELINE).map_err(failed)?;
    tx.commit().map_err(failed)?;
    conn.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(())).map_err(failed)?;
    conn.close().map_err(|(_, e)| failed(e))
}

/// What SQLite keeps beside a database file.
const SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Brings the database file at `path` to the newest of `migrations`, after a backup beside it
/// (`navidrome.db.before-structure-<version>-<time>`, which is kept once anything changed). Nothing happens when it is
/// there already. Returns the versions applied.
///
/// Nobody else may have the database open, from the backup to the last change: what another server wrote after the backup
/// would be missing from it, and it would go on writing into a structure it does not know.
pub fn migrate_file(path: &Path, migrations: &[Migration]) -> Result<Vec<i64>, String> {
    let open = |e: rusqlite::Error| format!("open {}: {e}", path.display());
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    {
        let conn = Connection::open_with_flags(path, flags).map_err(open)?;
        conn.busy_timeout(BUSY_TIMEOUT).map_err(open)?;
        if known_version(&conn, migrations)? == latest(migrations) {
            return Ok(Vec::new());
        }
    }
    let mut conn = Connection::open_with_flags(path, flags).map_err(open)?;
    conn.execute_batch("PRAGMA busy_timeout = 0; PRAGMA locking_mode = EXCLUSIVE;").map_err(open)?;
    conn.execute_batch("BEGIN EXCLUSIVE; COMMIT;")
        .map_err(|e| format!("{} is open in another program, so its structure is not changed ({e}): stop the other server", path.display()))?;
    let at = ready(&conn, migrations)?;
    let backup = back_up(&conn, path, at)?;
    info!(from = at, to = latest(migrations), backup = %backup.display(), "the library's structure changes; the database as it was is kept");
    let result = migrate(&mut conn, migrations);
    if result.is_err() && version(&conn).is_ok_and(|v| v == Some(at)) {
        // nothing changed: a server that is started again and again must not fill the disk with copies
        let _ = fs::remove_file(&backup);
    }
    result
}

/// A copy of the database beside it, under its name only once it is whole and was read back. It holds what the database
/// holds (password data too), so nobody else may read it: while it is made only its owner, then whoever may read the
/// database.
fn back_up(conn: &Connection, path: &Path, at: i64) -> Result<PathBuf, String> {
    let making = beside(path, &format!(".before-structure-{at}.making"));
    let backup = beside(path, &format!(".before-structure-{at}-{}", chrono::Utc::now().format("%Y%m%dT%H%M%SZ")));
    if backup.exists() {
        return Err(format!("{} exists already", backup.display()));
    }
    let made = (|| {
        let io = |e: std::io::Error| e.to_string();
        // one a try before this left
        if making.exists() {
            fs::remove_file(&making).map_err(io)?;
        }
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        drop(options.open(&making).map_err(io)?);
        conn.backup(MAIN_DB, &making, None).map_err(|e| e.to_string())?;
        let copy = ReadOnlyInputDb::open(&making, &[])?;
        if version(&copy.conn).map_err(|e| e.to_string())? != Some(at) {
            return Err("it is not the database".to_string());
        }
        drop(copy);
        let original = fs::metadata(path).map_err(io)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // only root may give a file away; for anyone else it is theirs already
            let _ = std::os::unix::fs::chown(&making, Some(original.uid()), Some(original.gid()));
        }
        fs::set_permissions(&making, original.permissions()).map_err(io)?;
        fs::rename(&making, &backup).map_err(io)
    })();
    if made.is_ok() {
        thin_out(path, at, &backup);
    }
    made.map_err(|e: String| {
        let _ = fs::remove_file(&making);
        format!("back {} up before its structure changes: {e}; nothing was changed", path.display())
    })?;
    Ok(backup)
}

/// `20261222T013015Z`, the end of a backup's name.
fn is_time(s: &str) -> bool {
    s.len() == 16
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 => b == b'T',
            15 => b == b'Z',
            _ => b.is_ascii_digit(),
        })
}

/// Keeps three backups of one version, the one just made (`new`, whatever the clock says) and the newest two others: a
/// server killed in the middle of a change, again and again, leaves one each time, since only a change that fails by
/// itself takes its own away. Only files named exactly as `back_up` names them are counted or removed.
fn thin_out(path: &Path, at: i64, new: &Path) {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else { return };
    let prefix = format!("{}.before-structure-{at}-", name.to_string_lossy());
    let folder = if folder.as_os_str().is_empty() { Path::new(".") } else { folder };
    let Ok(entries) = fs::read_dir(folder) else { return };
    // (the names end in the time, so they sort by it)
    let mut backups: Vec<String> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| Some(n.as_str()) != new.file_name().and_then(|n| n.to_str()))
        .filter(|n| n.strip_prefix(&prefix).is_some_and(is_time))
        .collect();
    backups.sort();
    for old in backups.iter().rev().skip(2) {
        info!(backup = old, "an older backup of the same version is removed");
        let _ = fs::remove_file(folder.join(old));
    }
}

/// The version the database is at, when `migrations` can start from it.
fn known_version(conn: &Connection, migrations: &[Migration]) -> Result<i64, String> {
    for (i, m) in migrations.iter().enumerate() {
        if m.version != BASELINE + 1 + i as i64 {
            return Err(format!("the migration {:?} is version {}, not {}", m.name, m.version, BASELINE + 1 + i as i64));
        }
    }
    refuse_newer(conn, migrations)?;
    version(conn)
        .map_err(|e| format!("cannot read the version of the library's structure: {e}"))?
        .ok_or_else(|| "the library's structure is still Navidrome's: it is taken over before it is changed".into())
}

/// [`known_version`], and the database is what that version means: goose's record where Navidrome left it, the structure
/// the one of that version. A server with Navidrome may have run on it since it was taken over, or somebody changed it.
fn ready(conn: &Connection, migrations: &[Migration]) -> Result<i64, String> {
    let at = known_version(conn, migrations)?;
    let goose = db::schema_version(conn).map_err(|e| format!("cannot read goose's record: {e}"))?;
    if goose != Some(db::SCHEMA_VERSION) {
        return Err(format!("Navidrome's migrations are at {goose:?}, not {}: the structure is not changed", db::SCHEMA_VERSION));
    }
    let differences = differences_from(&expected(up_to(migrations, at))?, conn)?;
    if !differences.is_empty() {
        return Err(format!("the library's structure is not the one of version {at}, so it is not changed: {}", differences.join("; ")));
    }
    Ok(at)
}

fn up_to(migrations: &[Migration], version: i64) -> &[Migration] {
    &migrations[..(version - BASELINE) as usize]
}

/// Applies the migrations the database lacks, in order, each in one transaction together with its version. One that
/// fails, leaves rows pointing at nothing, breaks the search index or makes another structure than on a database without
/// rows leaves the database at the version before it.
fn migrate(conn: &mut Connection, migrations: &[Migration]) -> Result<Vec<i64>, String> {
    let at = ready(conn, migrations)?;
    let mut done = Vec::new();
    // a table made anew under its name must not empty the ones that point to it; SQLite ignores this inside a transaction
    let enforced: bool = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    conn.execute_batch("PRAGMA foreign_keys = OFF").map_err(|e| e.to_string())?;
    let result = migrations.iter().filter(|m| m.version > at).try_for_each(|m| {
        let failed = |e: String| format!("the change to version {} ({}) failed, and nothing of it was kept: {e}", m.version, m.name);
        let sql = |e: rusqlite::Error| failed(e.to_string());
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql)?;
        let found = version(&tx).map_err(sql)?;
        if found != Some(m.version - 1) {
            return Err(failed(format!("the library's structure is at version {found:?} now")));
        }
        let before = Links::of(&tx).map_err(sql)?;
        (m.up)(&tx).map_err(sql)?;
        let after = Links::of(&tx).map_err(sql)?;
        before.kept(&after, &tx).map_err(failed)?;
        for (table, rows) in &before.counts {
            let now = after.counts.get(table).copied().unwrap_or(0);
            if now != *rows {
                info!(version = m.version, table, before = rows, now, "this change leaves a table with another number of rows");
            }
        }
        let differences = differences_from(&expected(up_to(migrations, m.version))?, &tx)?;
        if !differences.is_empty() {
            return Err(failed(format!("it made another structure than on a database without rows: {}", differences.join("; "))));
        }
        record(&tx, m.version).map_err(sql)?;
        tx.commit().map_err(sql)?;
        info!(version = m.version, change = m.name, "the library's structure changed");
        done.push(m.version);
        Ok(())
    });
    let restored = if enforced { conn.execute_batch("PRAGMA foreign_keys = ON").map_err(|e| e.to_string()) } else { Ok(()) };
    result.and(restored).map(|()| done)
}

/// The tables the search index covers: `<table>_fts`, kept by the triggers `<table>_fts_ai`, `_ad` and `_au`. It holds
/// no text of its own (contentless), only which rowid has which words: a check of the index alone finds nothing wrong when
/// the rows behind it moved.
const SEARCHED: [&str; 3] = ["media_file", "album", "artist"];

/// What ties the rows together and SQLite does not look after while a migration runs.
struct Links {
    /// Rows whose foreign key points at nothing, and how many: the table, the table it points to, the columns and what is in
    /// them. Not the rowid, which a table made anew may give anew.
    orphans: BTreeMap<(String, String, String), i64>,
    /// Each searched table's rows: id to rowid.
    rows: Vec<HashMap<String, i64>>,
    /// For each searched table, rows without words in the index and words without a row.
    strays: Vec<i64>,
    /// How many rows every table has.
    counts: BTreeMap<String, i64>,
}

impl Links {
    fn of(conn: &Connection) -> rusqlite::Result<Links> {
        let mut orphans = BTreeMap::new();
        let found: Vec<(String, Option<i64>, String, i64)> = conn
            .prepare("SELECT \"table\", rowid, parent, fkid FROM pragma_foreign_key_check")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (table, rowid, parent, key) in found {
            let columns: Vec<String> = conn
                .prepare("SELECT \"from\" FROM pragma_foreign_key_list(?1) WHERE id = ?2 ORDER BY seq")?
                .query_map(params![table, key], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let holds: Option<String> = match rowid {
                Some(rowid) => {
                    let values = columns.iter().map(|c| format!("quote({})", quoted(c))).collect::<Vec<_>>().join(" || ',' || ");
                    conn.query_row(&format!("SELECT {values} FROM {} WHERE rowid = ?1", quoted(&table)), [rowid], |r| r.get(0)).optional()?
                }
                None => None, // a table without rowids: counted only
            };
            *orphans.entry((table, parent, format!("{} = {}", columns.join(","), holds.unwrap_or_default()))).or_insert(0) += 1;
        }
        let mut rows = Vec::new();
        let mut strays = Vec::new();
        for table in SEARCHED {
            rows.push(
                conn.prepare(&format!("SELECT id, rowid FROM {table}"))?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?,
            );
            strays.push(conn.query_row(
                &format!(
                    "SELECT (SELECT count(*) FROM {table} WHERE rowid NOT IN (SELECT id FROM {table}_fts_docsize))
                          + (SELECT count(*) FROM {table}_fts_docsize WHERE id NOT IN (SELECT rowid FROM {table}))"
                ),
                [],
                |r| r.get(0),
            )?);
        }
        let mut counts = BTreeMap::new();
        for ((kind, name), object) in objects(conn)? {
            if kind == "table" && !normal(&object.sql).starts_with("create virtual table") {
                let n = conn.query_row(&format!("SELECT count(*) FROM {}", quoted(&name)), [], |r| r.get(0))?;
                counts.insert(name, n);
            }
        }
        Ok(Links { orphans, rows, strays, counts })
    }

    /// Whether they are as good after a migration (`now`, in `conn`) as before.
    fn kept(&self, now: &Links, conn: &Connection) -> Result<(), String> {
        // a foreign key to a table that is not there fails only when a row is written: with no rows, nothing else tells
        let nowhere: Option<(String, String)> = conn
            .query_row(
                "SELECT m.name, k.\"table\" FROM sqlite_master m, pragma_foreign_key_list(m.name) k WHERE m.type = 'table'
                 AND NOT EXISTS (SELECT 1 FROM sqlite_master p WHERE p.type = 'table' AND p.name = k.\"table\" COLLATE NOCASE)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some((table, parent)) = nowhere {
            return Err(format!("{table} would point to a table {parent}, which is not there"));
        }
        let lost: i64 = now.orphans.iter().map(|(key, n)| (n - self.orphans.get(key).copied().unwrap_or(0)).max(0)).sum();
        if lost > 0 {
            return Err(format!("it would leave {lost} rows pointing at nothing"));
        }
        for (i, table) in SEARCHED.iter().enumerate() {
            let triggers: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type = 'trigger' AND tbl_name = ?1 AND name IN (?1 || '_fts_ai', ?1 || '_fts_ad', ?1 || '_fts_au')",
                    [table],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            if triggers != 3 {
                return Err(format!("the triggers that keep the search index of {table} are gone"));
            }
            if self.rows[i].iter().any(|(id, rowid)| now.rows[i].get(id).is_some_and(|n| n != rowid)) {
                return Err(format!("rows of {table} have other rowids, so the search would find others"));
            }
            if now.strays[i] > self.strays[i] {
                return Err(format!("{} rows of {table} are not in the search index as they should be", now.strays[i] - self.strays[i]));
            }
        }
        Ok(())
    }
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The subcommand's name, the first argument.
pub const COMMAND: &str = "schema-check";

const USAGE: &str = "usage: sonus-server schema-check [--db <file>]\n\
                     \x20 Compares the structure of the library's database with the one the frozen Navidrome makes, and says whose it\n\
                     \x20 is. Only reads, also beside a running server. Without --db: the database the settings name.\n\
                     \x20 Exit codes: 0 the same; 1 it differs (each difference is listed); 2 it could not be read.";

/// `schema-check`: what to print and the exit code. Err: why it could not be checked (exit code 2).
pub fn run_check(args: Vec<OsString>, var: &dyn Fn(&str) -> Option<String>) -> Result<(String, u8), String> {
    let mut file = None;
    let mut rest = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--db") => file = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
            Some("--help" | "-h") => return Ok((USAGE.into(), 0)),
            _ => rest.push(arg),
        }
    }
    let file = match file {
        Some(file) if rest.is_empty() => file,
        Some(_) => return Err(USAGE.into()),
        None => {
            let shared = Config::load(Sources { var, args: rest, files: &RealFiles })?.shared;
            db::locate(&shared.data_folder, &shared.db_path)?
        }
    };
    if !file.is_file() {
        return Err(format!("no database at {}", file.display()));
    }
    let input = ReadOnlyInputDb::open(&file, &[])?;
    let conn = &input.conn;
    let goose = db::schema_version(conn).map_err(|e| format!("read {}: {e}", file.display()))?;
    let owner = match version(conn).map_err(|e| format!("read {}: {e}", file.display()))? {
        None => "Navidrome's (not taken over)".to_string(),
        Some(v) => format!("the Sonus server's, version {v}"),
    };
    let mut said = format!(
        "{}\nmigrations: {}\nstructure: {owner}\n",
        file.display(),
        goose.map_or("none (goose never ran)".to_string(), |v| format!("goose {v}{}", if v == db::SCHEMA_VERSION { ", Navidrome 0.64.2's last" } else { "" }))
    );
    let mut found = differences(conn)?;
    if goose != Some(db::SCHEMA_VERSION) {
        found.insert(0, format!("the migrations are not at {}", db::SCHEMA_VERSION));
    }
    if found.is_empty() {
        said.push_str("the same as the frozen Navidrome makes it");
        return Ok((said, 0));
    }
    said.push_str(&format!("{} differences from the frozen Navidrome's:", found.len()));
    for difference in &found {
        said.push_str(&format!("\n  {difference}"));
    }
    Ok((said, 1))
}

#[cfg(test)]
mod tests;
