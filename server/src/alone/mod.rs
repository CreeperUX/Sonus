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
//! - The secrets are sealed anew when a key is set for the first time. Navidrome makes new ones then.
//! - `MusicFolder` is not changed to a folder that is away or empty while the library has songs, nor to one with none of
//!   them while missing songs are deleted: the next scan would take all of them for gone.

pub mod serve;
pub mod work;

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params};
use tracing::{info, warn};

use crate::artwork::find;
use crate::config::{Seen, Source};
use crate::secrets::{self, Keys};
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

/// How many of the library's songs are looked for in another music folder, before it is taken for the library's.
const SONGS_LOOKED_FOR: i64 = 200;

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

/// `MusicFolder` as the settings have it (default `music`, as Navidrome's). The command line's is refused: it is not among
/// the settings read (config.rs).
pub fn music_folder(seen: &[Seen], args: &[OsString]) -> Result<String, String> {
    if args.iter().filter_map(|arg| arg.to_str()).any(|arg| arg == "--musicfolder" || arg.starts_with("--musicfolder=")) {
        return Err("SONUS_NAVIDROME=off: --musicfolder is not read; set ND_MUSICFOLDER (or MusicFolder in navidrome.toml) instead".into());
    }
    match seen.iter().find(|seen| seen.name == "musicfolder") {
        Some(Seen { value: Some(folder), .. }) => Ok(folder.clone()),
        Some(Seen { source, .. }) if *source != Source::Default => Err("MusicFolder in the config file is not text".into()),
        _ => Ok("music".into()),
    }
}

/// Makes the database ready for this server to run on by itself, before anything is served. Err: why it does not start.
/// Blocking.
pub fn prepare(settings: &Settings) -> Result<Prepared, String> {
    let path = db::locate(&settings.data_folder, &settings.db_path)?;
    let made = !schema::check_own_file(&path)?;
    if made {
        nobody_was_here(Path::new(&settings.data_folder), &path)?;
        schema::create(&path, &settings.music_folder)?;
        info!(database = %path.display(), "a new database: the first account made is the admin's");
    }
    // All of it or nothing: a start that is refused, for a wrong key or music folder, leaves the database as it was. And
    // before the structure changes, which only a backup undoes.
    let mut conn = open(&path)?;
    let failed = |e: rusqlite::Error| format!("prepare the database {}: {e}", path.display());
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(failed)?;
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
    // (nobody may have it open while its structure changes)
    drop(conn);
    schema::migrate_file(&path, schema::MIGRATIONS)?;
    Ok(Prepared { database: path, made, taken_over })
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
            std::io::ErrorKind::NotFound => {
                format!("the folder {} is not there. Is the path right (ND_DATAFOLDER, ND_DBPATH)? For a new server, make it first", folder.display())
            }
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
    let songs: Vec<String> = tx
        .prepare("SELECT path FROM media_file WHERE library_id = ?1 AND missing = 0 ORDER BY random() LIMIT ?2")
        .and_then(|mut songs| songs.query_map([LIBRARY, SONGS_LOOKED_FOR], |r| r.get(0))?.collect())
        .map_err(failed)?;
    if !songs.is_empty() {
        if let Some(why) = find::away(new) {
            return Err(format!(
                "MusicFolder was {before}, and now {why}: the next scan would mark every song missing. Is the path right, and the disk there?"
            ));
        }
        if !songs.iter().any(|song| Path::new(new).join(song).exists()) {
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

/// `initPasswordEncryptionKey`: notes which key the passwords are sealed with. One that is set for the first time seals them
/// anew; one that is not theirs is refused.
///
/// What counts is whether the passwords open, not only the note: Navidrome goes on without the right key, and an account
/// that was given a new password then opens without it.
fn settle_key(tx: &Transaction, key: &str) -> Result<(), String> {
    let failed = |e: rusqlite::Error| format!("read the accounts' passwords: {e}");
    let keys = Keys::new(key);
    let noted = property(tx, PASSWORDS_ENCRYPTED)?;
    let now = (!key.is_empty()).then(|| secrets::key_sum(key));
    let sealed: Vec<(String, String)> = tx
        .prepare("SELECT id, password FROM user WHERE password <> ''")
        .and_then(|mut users| users.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
        .map_err(failed)?;
    let accounts = sealed.len();
    let opened: Vec<(String, Vec<u8>)> = sealed.into_iter().filter_map(|(id, password)| Some((id, keys.open(&password).ok()?))).collect();
    let closed = accounts - opened.len();
    let many = format!("the passwords of {closed} of {accounts} accounts cannot be opened");
    let way_out = "Set the key they were sealed with (nothing was changed)";

    match (&noted, &now) {
        // the right key, or none as always
        _ if noted == now => {
            if noted.is_none() && closed > 0 && opened.is_empty() {
                return Err(format!("no PasswordEncryptionKey is set, and {many}. {way_out}"));
            }
            if closed > 0 {
                warn!("{many}: these users cannot sign in until they are given new ones");
            }
            return Ok(());
        }
        (Some(_), None) if closed > 0 => return Err(format!("PasswordEncryptionKey was taken away, and {many}. {way_out}")),
        (Some(_), Some(_)) if closed > 0 => return Err(format!("PasswordEncryptionKey was changed, and {many}. {way_out}")),
        (None, _) if closed > 0 => return Err(format!("PasswordEncryptionKey is set, but {many} with it, nor without one. {way_out}")),
        _ => {}
    }
    // all of them open: with the key that is set now, or without one
    let Some(now) = now else {
        // the note is of a key nothing here is sealed with any more; the next one is set for the first time
        tx.execute("DELETE FROM property WHERE id = ?1", [PASSWORDS_ENCRYPTED]).map_err(failed)?;
        return Ok(());
    };
    for (id, password) in &opened {
        let password = keys.seal(password).map_err(|e| format!("seal the passwords anew: {e}"))?;
        tx.execute("UPDATE user SET password = ?1 WHERE id = ?2", params![password, id]).map_err(|e| format!("seal the passwords anew: {e}"))?;
    }
    put(tx, PASSWORDS_ENCRYPTED, &now)?;
    info!(accounts, "a new PasswordEncryptionKey is set: the accounts' passwords are sealed with it from now on");
    Ok(())
}

/// `loadOrCreateSecret`: the secret is there, and sealed so that Navidrome opens it too, which tries the key that is set and
/// no other. Only after `settle_key`: the key is the right one.
fn settle_secret(tx: &Transaction, name: &str, key: &str) -> Result<(), String> {
    let keys = Keys::new(key);
    let secret = match property(tx, name)?.filter(|sealed| !sealed.is_empty()) {
        None => None,
        Some(sealed) => match keys.open(&sealed) {
            // sealed with the default key, before one was set
            Ok(secret) if !key.is_empty() && Keys::new("").open(&sealed).is_ok() => Some(secret),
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
