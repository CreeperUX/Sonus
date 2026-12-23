//! Ported in part from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! The start of a server without Navidrome (`SONUS_NAVIDROME=off`, `docs/navidrome-retirement.md` 3.6): what Navidrome did
//! to the database before it served anything (`db/db.go::Init`, `server/initial_setup.go`, `core/auth/auth.go::Init`,
//! `persistence/user_repository.go::initPasswordEncryptionKey`), done here before anything is served. What it did beside
//! serving is work.rs.
//!
//! In order: the database is one this server knows; where there is none, one is made, but only in a data folder nobody
//! used before; its structure is taken over (`schema`); the music folder of the settings, the key the passwords are sealed
//! with and the secrets sessions are signed with are as Navidrome would leave them, so that a server that runs Navidrome
//! again finds everything it expects; and the structure is brought up to date.
//!
//! Different from Navidrome on purpose, each time because it would go on with what is most likely a mistake:
//!
//! - A data folder that is not there is not made, and no new database is made beside what is left of a server: a wrong path
//!   must not become an empty server that lets anybody create its first admin.
//! - A `PasswordEncryptionKey` that was changed or taken away stops the start. Navidrome says so in its log and goes on:
//!   nobody can sign in, and it makes new secrets, so that everybody is signed out for good.
//! - The secrets are sealed anew when a key is set for the first time, app passwords and two-step verification with them.
//!   Navidrome makes new session secrets then.
//! - `MusicFolder` is not changed to a folder that is away or empty while the library has songs, nor to one with none of
//!   them while missing songs are deleted: the next scan would take all of them for gone.

pub mod serve;
pub mod work;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params};
use tracing::{info, warn};

use crate::artwork::find;
use crate::scanner::live;
use crate::secrets::{self, DEFAULT_ENCRYPTION_KEY, Keys};
use crate::{db, gotime, id, schema};

/// `consts.JWTSecretKey`: the secret web sessions are signed with, sealed.
pub const SESSION_SECRET: &str = "JWTSecret";
/// `consts.JWTPublicSecretKey`: the secret public links are signed with, sealed.
pub const PUBLIC_SECRET: &str = "JWTPublicSecret";
/// `consts.InitialSetupFlagKey`: when the first start was; Navidrome only looks whether it is there.
const INITIAL_SETUP: &str = "InitialSetup";
/// `consts.PasswordsEncryptedKey`: which `PasswordEncryptionKey` the passwords are sealed with (`secrets::key_sum`).
const PASSWORDS_ENCRYPTED: &str = "PasswordsEncryptedKey";
/// `model.DefaultLibraryID`: the library `MusicFolder` is the folder of.
const LIBRARY: i64 = 1;

/// The settings the start needs.
#[derive(Debug, Clone)]
pub struct Settings {
    pub data_folder: String,
    pub db_path: String,
    pub music_folder: String,
    pub password_encryption_key: String,
    /// `Scanner.PurgeMissing` is not `never`: a scan deletes the songs it does not find, with their plays and stars.
    pub purges_missing: bool,
}

/// What the start did.
#[derive(Debug, PartialEq)]
pub struct Prepared {
    pub database: PathBuf,
    /// There was no database: this one is new.
    pub made: bool,
    /// It was Navidrome's until now.
    pub taken_over: bool,
}

/// Makes the database ready for this server to run on by itself, before anything is served. Err: why it does not start.
/// Blocking.
pub fn prepare(settings: &Settings) -> Result<Prepared, String> {
    // (`DbPath` may be elsewhere; covers, caches, the playback library and the mirror's records are here all the same)
    let data_folder = Path::new(if settings.data_folder.is_empty() { "." } else { &settings.data_folder });
    if !data_folder.is_dir() {
        return Err(no_folder(data_folder));
    }
    let path = db::locate(&settings.data_folder, &settings.db_path)?;
    let made = !schema::check_own_file(&path)?;
    if made {
        nobody_was_here(data_folder, &path)?;
        schema::create(&path, &settings.music_folder)?;
        info!(database = %path.display(), "a new database: the first account made is the admin's");
    }
    // All of it or nothing: a start that is refused, for a wrong key or music folder, leaves the database as it was. And
    // before the structure changes, which only a backup undoes.
    let mut conn = open(&path)?;
    let failed = |e: rusqlite::Error| format!("prepare the database {}: {e}", path.display());
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(failed)?;
    db::check_before_changes(&tx)?;
    let taken_over = schema::take_over_in(&tx)?;
    store_music_folder(&tx, settings)?;
    settle_key(&tx, &settings.password_encryption_key)?;
    for secret in [SESSION_SECRET, PUBLIC_SECRET] {
        settle_secret(&tx, secret, &settings.password_encryption_key)?;
    }
    if property(&tx, INITIAL_SETUP)?.is_none() {
        // Go's `time.Now().String()`, as in a container without a time zone
        put(&tx, INITIAL_SETUP, &format!("{} +0000 UTC", gotime::now_utc().trim_end_matches("+00:00")))?;
    }
    tx.commit().map_err(failed)?;
    if taken_over {
        info!(database = %path.display(), "the database is this server's from now on; a server with Navidrome can still open it");
    }
    say_what_nobody_sends(&conn);
    // (nobody may have it open while its structure changes)
    drop(conn);
    schema::migrate_file(&path, schema::MIGRATIONS)?;
    Ok(Prepared { database: path, made, taken_over })
}

/// Users linked Last.fm and ListenBrainz in Navidrome's own interface, so no setting tells that their plays went there.
fn say_what_nobody_sends(conn: &Connection) {
    for (key, service) in [("LastFMSessionKey", "Last.fm"), ("ListenBrainzSessionKey", "ListenBrainz")] {
        let users = conn.query_row("SELECT count(DISTINCT user_id) FROM user_props WHERE key = ?1 AND value <> ''", [key], |r| r.get::<_, i64>(0));
        if let Ok(users @ 1..) = users {
            warn!(users, "plays are not sent to {service} any more: users of this server had linked it, and only Navidrome did that");
        }
    }
}

fn open(path: &Path) -> Result<Connection, String> {
    let failed = |e: rusqlite::Error| format!("open the database {}: {e}", path.display());
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(failed)?;
    conn.busy_timeout(Duration::from_secs(15)).map_err(failed)?;
    conn.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(())).map_err(failed)?;
    conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;").map_err(failed)?;
    Ok(conn)
}

// ------------------------------------------------------------ a data folder nobody used

fn no_folder(folder: &Path) -> String {
    format!("the folder {} is not there. Is the path right (ND_DATAFOLDER, ND_DBPATH)? For a new server, make it first", folder.display())
}

/// Refuses to make a new database where a server has run before, or in no folder at all.
fn nobody_was_here(data_folder: &Path, database: &Path) -> Result<(), String> {
    let traces = traces(data_folder, database)?;
    if traces.is_empty() {
        return Ok(());
    }
    let shown = traces.iter().take(5).map(String::as_str).collect::<Vec<_>>().join(", ");
    let more = if traces.len() > 5 { ", …" } else { "" };
    Err(format!(
        "there is no database at {}, but a server has run here before: {shown}{more}. A new, empty one is not made beside that. Are the paths right \
         (ND_DATAFOLDER, ND_DBPATH), and is the disk there? To begin anew on purpose, move these away first",
        database.display()
    ))
}

/// What a server leaves beside its database: its folders (an empty one may be a disk that is given to it), this server's own
/// databases and files, and what is left or was copied of a database.
fn traces(data_folder: &Path, database: &Path) -> Result<Vec<String>, String> {
    let read = |folder: &Path| -> Result<Vec<(String, PathBuf)>, String> {
        let entries = fs::read_dir(folder).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => no_folder(folder),
            _ => format!("the folder {} cannot be read: {e}", folder.display()),
        })?;
        entries
            .map(|entry| entry.map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path())))
            .collect::<Result<_, _>>()
            .map_err(|e| format!("the folder {} cannot be read: {e}", folder.display()))
    };
    let name = database.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    // the file itself is empty or not there; an empty one's journal is that of a try to make a database, which undoes it
    let journal = format!("{name}-journal");
    let is_there = database.exists();
    let of_a_database = |entry: &str, path: &Path| {
        let begins = entry.starts_with(&name) || entry.starts_with("navidrome.db") || (entry.starts_with("navidrome_backup_") && entry.ends_with(".db"));
        begins && path != database && !(is_there && entry == journal)
    };
    let holds_something = |path: &Path| !path.is_dir() || fs::read_dir(path).map_or(true, |mut files| files.next().is_some());

    let mut found = Vec::new();
    for (entry, path) in read(data_folder)? {
        let ours = entry == "artwork" || entry == "cache" || entry.starts_with("sonus-");
        // (`Backup.Path` is wherever the owner wanted it, most often here)
        let backups = entry.to_lowercase().starts_with("backup") && path.is_dir() && read(&path)?.iter().any(|(entry, path)| of_a_database(entry, path));
        if (ours && holds_something(&path)) || of_a_database(&entry, &path) || backups {
            found.push(entry);
        }
    }
    // a database that is not in the data folder (`DbPath`)
    let beside = database.parent().map(|folder| if folder.as_os_str().is_empty() { Path::new(".") } else { folder });
    if let Some(folder) = beside.filter(|folder| fs::canonicalize(folder).ok() != fs::canonicalize(data_folder).ok()) {
        found.extend(read(folder)?.into_iter().filter(|(entry, path)| of_a_database(entry, path)).map(|(_, path)| path.display().to_string()));
    }
    found.sort();
    Ok(found)
}

// ------------------------------------------------------------ the music folder

/// `StoreMusicFolder`: the library's folder is the one the settings name.
fn store_music_folder(tx: &Transaction, settings: &Settings) -> Result<(), String> {
    let failed = |e: rusqlite::Error| format!("store the music folder: {e}");
    let new = &settings.music_folder;
    let before: Option<String> = tx.query_row("SELECT path FROM library WHERE id = ?1", [LIBRARY], |r| r.get(0)).optional().map_err(failed)?;
    let Some(before) = before.filter(|before| before != new) else { return Ok(()) };
    let songs = live::some_songs(tx, LIBRARY)?;
    if !songs.is_empty() {
        if let Some(why) = find::away(new) {
            return Err(format!(
                "MusicFolder was {before}, and now {why}: the library's songs would all be taken for gone. Is the path right, and the disk \
                 there? If the folder is meant to be empty, put any file or folder into it"
            ));
        }
        if !live::any_is_in(&songs, new) {
            let none = format!("MusicFolder was {before}, and none of the library's songs is in {new}");
            if settings.purges_missing {
                return Err(format!(
                    "{none}: the next scan would delete them, with their plays, stars and places in playlists. If it is the right folder, set \
                     Scanner.PurgeMissing to never until the songs are found again"
                ));
            }
            warn!("{none}: the next scan marks those it does not find missing. If the folder is wrong, put it back and scan again: nothing is lost");
        }
    }
    tx.execute("UPDATE library SET path = ?1, updated_at = ?2 WHERE id = ?3", params![new, gotime::now_local(), LIBRARY]).map_err(failed)?;
    info!(before, now = new, "the music folder is another one now (MusicFolder)");
    Ok(())
}

// ------------------------------------------------------------ the key and the secrets

/// What is sealed with the key: the table, its key's column, the sealed column, and what it is called. The accounts'
/// passwords are the first. (The other two tables are the fork's; the check before this makes sure of them.)
const SEALED: [(&str, &str, &str, &str); 4] = [
    ("user", "id", "password", "passwords of accounts"),
    ("sonus_app_password", "id", "secret", "app passwords"),
    ("sonus_two_factor", "user_id", "secret", "two-step verifications"),
    ("sonus_two_factor", "user_id", "pending_secret", "two-step verifications being set up"),
];

/// `initPasswordEncryptionKey`: notes which key the passwords are sealed with. One that is set for the first time seals them
/// anew; one that is not theirs is refused.
///
/// What counts is whether the passwords open, not only the note: Navidrome goes on without the right key, and an account
/// that was given a new password then opens without it.
///
/// Beyond Navidrome, app passwords and two-step verification's secrets are sealed anew too (it opens them with the key and
/// without, so it opens these), and so is at every start whatever only the built-in key opens: Navidrome opens an account's
/// password with the key that is set and no other.
fn settle_key(tx: &Transaction, key: &str) -> Result<(), String> {
    let keys = Keys::new(key);
    let noted = property(tx, PASSWORDS_ENCRYPTED)?;
    let now = (!key.is_empty()).then(|| secrets::key_sum(key));
    // (how many of each do not open, of how many; and what is to be sealed anew)
    let (mut closed, mut anew) = (Vec::new(), Vec::new());
    for (table, id, column, name) in SEALED {
        let failed = |e: rusqlite::Error| format!("read the {name}: {e}");
        let sealed: Vec<(String, String)> = tx
            .prepare(&format!("SELECT {id}, {column} FROM {table} WHERE {column} <> ''"))
            .and_then(|mut rows| rows.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .map_err(failed)?;
        let all = sealed.len();
        let mut open = 0;
        for (row, sealed) in sealed {
            let Ok(secret) = keys.open(&sealed) else { continue };
            open += 1;
            if only_built_in(key, &sealed) {
                anew.push((format!("UPDATE {table} SET {column} = ?1 WHERE {id} = ?2"), row, secret));
            }
        }
        closed.push((all - open, all, name));
    }
    let (passwords, accounts, _) = closed[0];
    let many = format!("the passwords of {passwords} of {accounts} accounts cannot be opened");
    let way_out = "Set the key they were sealed with (nothing was changed)";
    if passwords > 0 {
        match (&noted, &now) {
            (None, None) if passwords == accounts => return Err(format!("no PasswordEncryptionKey is set, and {many}. {way_out}")),
            _ if noted == now => {}
            (Some(_), None) => return Err(format!("PasswordEncryptionKey was taken away, and {many}. {way_out}")),
            (Some(_), Some(_)) => return Err(format!("PasswordEncryptionKey was changed, and {many}. {way_out}")),
            (None, _) => return Err(format!("PasswordEncryptionKey is set, but {many} with it, nor without one. {way_out}")),
        }
    }
    let lost: Vec<String> = closed.iter().filter(|(closed, ..)| *closed > 0).map(|(closed, all, name)| format!("{closed} of {all} {name}")).collect();
    if !lost.is_empty() {
        warn!("sealed with another PasswordEncryptionKey, or damaged, so that they do not work: {}. Whoever they belong to needs new ones", lost.join(", "));
    }

    for (sql, row, secret) in &anew {
        let sealed = keys.seal(secret).map_err(|e| format!("seal the passwords anew: {e}"))?;
        tx.execute(sql, [&sealed, row]).map_err(|e| format!("seal the passwords anew: {e}"))?;
    }
    if !anew.is_empty() {
        info!(count = anew.len(), "passwords and secrets are sealed with the PasswordEncryptionKey from now on");
    }
    match now {
        Some(now) if noted.as_ref() != Some(&now) => put(tx, PASSWORDS_ENCRYPTED, &now),
        // the note is of a key no password here is sealed with any more; the next one is set for the first time
        None if noted.is_some() => {
            tx.execute("DELETE FROM property WHERE id = ?1", [PASSWORDS_ENCRYPTED]).map(|_| ()).map_err(|e| format!("write {PASSWORDS_ENCRYPTED}: {e}"))
        }
        _ => Ok(()),
    }
}

/// Whether a key is set, and this was sealed before with the built-in one.
fn only_built_in(key: &str, sealed: &str) -> bool {
    !key.is_empty() && key != DEFAULT_ENCRYPTION_KEY && Keys::new("").open(sealed).is_ok()
}

/// `loadOrCreateSecret`: the secret is there, and sealed so that Navidrome opens it too, which tries the key that is set and
/// no other. Only after `settle_key`: the key is the right one.
fn settle_secret(tx: &Transaction, name: &str, key: &str) -> Result<(), String> {
    let keys = Keys::new(key);
    let secret = match property(tx, name)?.filter(|sealed| !sealed.is_empty()) {
        None => None,
        Some(sealed) => match keys.open(&sealed) {
            // sealed with the default key, before one was set
            Ok(secret) if only_built_in(key, &sealed) => Some(secret),
            Ok(_) => return Ok(()),
            Err(e) => {
                warn!(name, "{e} A new one is made, as Navidrome does: whoever is signed in on a web page has to sign in again");
                None
            }
        },
    };
    let secret = match secret {
        Some(secret) => secret,
        None => id::new_random().map_err(|e| format!("no random numbers: {e}"))?.into_bytes(),
    };
    put(tx, name, &keys.seal(&secret).map_err(|e| format!("seal {name}: {e}"))?)
}

fn property(conn: &Connection, name: &str) -> Result<Option<String>, String> {
    conn.query_row("SELECT value FROM property WHERE id = ?1", [name], |r| r.get(0)).optional().map_err(|e| format!("read {name}: {e}"))
}

fn put(conn: &Connection, name: &str, value: &str) -> Result<(), String> {
    conn.execute("INSERT INTO property (id, value) VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET value = excluded.value", [name, value])
        .map(|_| ())
        .map_err(|e| format!("write {name}: {e}"))
}

#[cfg(test)]
mod tests;
