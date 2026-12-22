//! Who owns the structure of the library's database, and how it changes (step 7f, `docs/scanner.md` §5.4).
//!
//! While Navidrome runs, it owns it: goose's version 20260922230428, frozen, checked at every start (`db.rs`) and never
//! touched here. The day Navidrome goes (phase 8) this server takes it over: the frozen structure becomes version 1
//! ([`BASELINE`]), recorded in `sonus_server_schema` like the parts this server always owned, and every later change is
//! one of [`MIGRATIONS`].
//!
//! In use now, both only reading:
//! - [`check_known`], before Navidrome is started and with every schema check: a database whose structure a newer server
//!   has already changed is refused, by this server and so by the last one that still runs Navidrome. Going back past a
//!   change means going back to the backup made before it.
//! - `sonus-server schema-check`: is this database the baseline, statement by statement?
//!
//! Written and tested, called by nobody until phase 8:
//! - [`take_over`]: an existing database becomes this server's, if it is the baseline to the letter. One row is written.
//!   Nothing else changes, so a server with Navidrome can still open it as long as it stays at version 1.
//! - [`create`]: a new database as Navidrome's first start makes it, for an installation that never had Navidrome.
//! - [`migrate_file`]: the migrations a database lacks, each in one transaction with its version, after a backup.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, MAIN_DB, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params};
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
    /// The change, in the transaction that also records its version. Foreign keys are not enforced meanwhile, so a table
    /// can be made anew under its name; they are checked before the change is kept.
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

/// Refuses a database whose structure is not one this server knows (part of `db::check_schema`).
pub fn check_known(conn: &Connection) -> Result<(), String> {
    match version(conn).map_err(|e| format!("cannot read the version of the library's structure: {e}"))? {
        Some(v) if v != latest(MIGRATIONS) => Err(format!(
            "the library's structure is at version {v}, but this Sonus server knows {}: a newer server changed it. Run that server, or go back to \
             the backup it made before (navidrome.db.before-structure-…)",
            latest(MIGRATIONS)
        )),
        _ => Ok(()),
    }
}

/// [`check_known`] on a database file, before Navidrome is started on it: Navidrome finds its own migrations all there
/// and would write into tables it does not know. No file, or one that cannot be read now: for Navidrome to say.
pub fn check_file(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Ok(());
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let read = Connection::open_with_flags(path, flags).and_then(|conn| {
        conn.busy_timeout(std::time::Duration::from_secs(15))?;
        version(&conn).map(|_| conn)
    });
    match read {
        Ok(conn) => check_known(&conn),
        Err(e) => {
            warn!("{}: the version of its structure cannot be read ({e}); Navidrome opens it next", path.display());
            Ok(())
        }
    }
}

/// How the database's structure differs from the baseline, each as a sentence; empty when it is the same. Compared are
/// the statements that made every table, index, trigger and view, whatever their spacing, letter case and quoting. This
/// server's own later tables (`sonus_*`) may be there; anything else that is there and not in the baseline is a
/// difference too, since a migration might meet it.
pub fn differences(conn: &Connection) -> Result<Vec<String>, String> {
    let baseline = Connection::open_in_memory().and_then(|c| c.execute_batch(BASELINE_SQL).map(|()| c)).map_err(|e| format!("make the baseline: {e}"))?;
    let expected = objects(&baseline).map_err(|e| format!("read the baseline: {e}"))?;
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
            out.push(format!("the {kind} {name} is not Navidrome's: {}", one_line(&object.sql)));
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
    db::check_schema(&tx)?;
    if version(&tx).map_err(failed)?.is_some() {
        return Ok(false);
    }
    let differences = differences(&tx)?;
    if !differences.is_empty() {
        return Err(format!(
            "the database's structure is not the one Navidrome 0.64.2 makes, so this server does not take it over (nothing was changed): {}",
            differences.join("; ")
        ));
    }
    record(&tx, BASELINE).map_err(failed)?;
    tx.commit().map_err(failed)?;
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

/// Makes a new database at `path`, which must not exist, for the music in `music`: the structure and the rows Navidrome's
/// migrations leave (one library, the default transcodings, a full scan asked for), at [`BASELINE`] and this server's.
/// What Navidrome's first start adds after them (the secrets, the first-start mark) is the caller's. The file appears
/// under its name only once it is whole.
pub fn create(path: &Path, music: &str) -> Result<(), String> {
    let failed = |e: rusqlite::Error| format!("make the database {}: {e}", path.display());
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let file = beside(path, suffix);
        if file.exists() {
            return Err(format!("{} exists: a new database is made only where there is none", file.display()));
        }
    }
    let random = crate::id::new_random().map_err(|e| format!("no random numbers: {e}"))?;
    let making = beside(path, &format!(".making-{random}"));
    let made = (|| {
        let mut conn = Connection::open(&making).map_err(failed)?;
        db::check_sqlite(&conn)?;
        let tx = conn.transaction().map_err(failed)?;
        tx.execute_batch(BASELINE_SQL).map_err(failed)?;
        tx.execute_batch(HISTORY_SQL).map_err(failed)?;
        // the ids of a library from before Navidrome's persistent ids: the first scan sees they are not the configured ones
        tx.execute_batch(
            "INSERT INTO property (id, value) VALUES ('PIDTrack', 'track_legacy'), ('PIDAlbum', 'album_legacy'), ('FullScanAfterMigration', '1');",
        )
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
        conn.close().map_err(|(_, e)| failed(e))?;
        std::fs::rename(&making, path).map_err(|e| format!("name the new database {}: {e}", path.display()))
    })();
    if made.is_err() {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(beside(&making, suffix));
        }
    }
    made
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Brings the database file at `path` to the newest of `migrations`, after a backup beside it
/// (`navidrome.db.before-structure-<version>-<time>`, which is kept). Nothing happens when it is there already. Returns
/// the versions applied.
pub fn migrate_file(path: &Path, migrations: &[Migration]) -> Result<Vec<i64>, String> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut conn = Connection::open_with_flags(path, flags).map_err(|e| format!("open {}: {e}", path.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(15)).map_err(|e| e.to_string())?;
    let at = known_version(&conn, migrations)?;
    if at == latest(migrations) {
        return Ok(Vec::new());
    }
    let backup = beside(path, &format!(".before-structure-{at}-{}", chrono::Utc::now().format("%Y%m%dT%H%M%SZ")));
    if backup.exists() {
        return Err(format!("{} exists already", backup.display()));
    }
    conn.backup(MAIN_DB, &backup, None).map_err(|e| format!("back up to {}: {e}", backup.display()))?;
    // it holds what the database holds, so who may read it is the same; and it is read back, checked, before anything changes
    std::fs::metadata(path)
        .and_then(|m| std::fs::set_permissions(&backup, m.permissions()))
        .map_err(|e| format!("give the backup {} the database's permissions: {e}", backup.display()))?;
    drop(ReadOnlyInputDb::open(&backup, &[]).map_err(|e| format!("the backup {} is not sound, so the database was not changed: {e}", backup.display()))?);
    info!(from = at, to = latest(migrations), backup = %backup.display(), "the library's structure changes; the database as it was is kept");
    migrate(&mut conn, migrations)
}

/// The version the database is at, when `migrations` can start from it.
fn known_version(conn: &Connection, migrations: &[Migration]) -> Result<i64, String> {
    for (i, m) in migrations.iter().enumerate() {
        if m.version != BASELINE + 1 + i as i64 {
            return Err(format!("the migration {:?} is version {}, not {}", m.name, m.version, BASELINE + 1 + i as i64));
        }
    }
    let at = version(conn).map_err(|e| format!("cannot read the version of the library's structure: {e}"))?;
    match at {
        None => Err("the library's structure is still Navidrome's: it is taken over before it is changed".into()),
        Some(v) if (BASELINE..=latest(migrations)).contains(&v) => Ok(v),
        Some(v) => Err(format!("the library's structure is at version {v}, but this Sonus server knows {}: a newer server changed it", latest(migrations))),
    }
}

/// Applies the migrations the database lacks, in order, each in one transaction together with its version: a migration
/// that fails, or that leaves rows pointing at nothing, leaves the database at the version before it.
fn migrate(conn: &mut Connection, migrations: &[Migration]) -> Result<Vec<i64>, String> {
    let at = known_version(conn, migrations)?;
    let mut done = Vec::new();
    // a table made anew under its name must not empty the ones that point to it; SQLite ignores this inside a transaction
    let enforced: bool = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    conn.execute_batch("PRAGMA foreign_keys = OFF").map_err(|e| e.to_string())?;
    let result = migrations.iter().filter(|m| m.version > at).try_for_each(|m| {
        let failed = |e: rusqlite::Error| format!("the change to version {} ({}) failed, and nothing of it was kept: {e}", m.version, m.name);
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(failed)?;
        // another server on the same file may have been first
        match version(&tx).map_err(failed)? {
            Some(v) if v == m.version - 1 => {}
            Some(v) if v >= m.version => return Ok(()),
            other => return Err(format!("the library's structure is at version {other:?}, not {}", m.version - 1)),
        }
        let before = orphans(&tx).map_err(failed)?;
        (m.up)(&tx).map_err(failed)?;
        let after = orphans(&tx).map_err(failed)?;
        if after > before {
            return Err(format!(
                "the change to version {} ({}) would leave {} rows pointing at nothing; nothing of it was kept",
                m.version,
                m.name,
                after - before
            ));
        }
        record(&tx, m.version).map_err(failed)?;
        tx.commit().map_err(failed)?;
        info!(version = m.version, change = m.name, "the library's structure changed");
        done.push(m.version);
        Ok(())
    });
    let restored = if enforced { conn.execute_batch("PRAGMA foreign_keys = ON").map_err(|e| e.to_string()) } else { Ok(()) };
    result.and(restored).map(|()| done)
}

/// Rows whose foreign key points at nothing.
fn orphans(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r.get(0))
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
