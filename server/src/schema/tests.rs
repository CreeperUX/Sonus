use super::*;
use rusqlite::types::Value;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("sonus-schema-{name}-{}", crate::id::random_hex(6).unwrap()));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
    fn db(&self) -> PathBuf {
        self.0.join("navidrome.db")
    }
    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// A database as Navidrome leaves it, not taken over; made here (`tests/schema.rs` has ones Navidrome itself made).
fn navidromes(path: &Path) -> Connection {
    create(path, "/music").unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch("DROP TABLE sonus_server_schema").unwrap();
    conn
}

/// Every row of every table, and every statement of the structure.
fn everything(conn: &Connection) -> BTreeMap<String, Vec<Vec<Value>>> {
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND sql NOT LIKE 'CREATE VIRTUAL%' UNION ALL SELECT 'sqlite_master'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let rows = |table: &String| {
        let mut statement = conn.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
        let columns = statement.column_count();
        statement.query_map([], |r| (0..columns).map(|i| r.get(i)).collect()).unwrap().collect::<rusqlite::Result<_>>().unwrap()
    };
    tables.iter().map(|t| (t.clone(), rows(t))).collect()
}

const fn migration(version: i64, name: &'static str, up: fn(&Transaction) -> rusqlite::Result<()>) -> Migration {
    Migration { version, name, up }
}

#[test]
fn a_new_database_is_the_baseline_and_one_this_server_opens() {
    let dir = Dir::new("create");
    create(&dir.db(), "/music/音乐").unwrap();
    assert_eq!(dir.files(), ["navidrome.db"], "nothing else is left");
    let conn = Connection::open(dir.db()).unwrap();
    assert_eq!(differences(&conn).unwrap(), Vec::<String>::new());
    db::check_schema(&conn).unwrap();
    assert_eq!(version(&conn).unwrap(), Some(BASELINE));
    let text = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
    assert_eq!(text("PRAGMA journal_mode"), "wal");
    assert_eq!(text("PRAGMA integrity_check"), "ok");
    assert_eq!(text("SELECT id || name || path || last_scan_at || default_new_users FROM library"), "1Music Library/music/音乐0000-00-00 00:00:001");
    assert_eq!(
        text("SELECT group_concat(id || '=' || value) FROM (SELECT * FROM property ORDER BY id)"),
        "FullScanAfterMigration=1,PIDAlbum=album_legacy,PIDTrack=track_legacy"
    );
    assert_eq!(text("SELECT count(*) || ' ' || max(version_id) FROM goose_db_version"), format!("132 {}", db::SCHEMA_VERSION));
    assert_eq!(
        text("SELECT group_concat(target_format || default_bit_rate) || min(length(id)) || count(DISTINCT id) FROM transcoding"),
        "mp3192,opus128,aac256,flac0224"
    );
    drop(conn);
    // never over a database, nor beside what is left of one
    let before = std::fs::read(dir.db()).unwrap();
    let err = create(&dir.db(), "/other").unwrap_err();
    assert!(err.contains("exists"), "{err}");
    assert!(std::fs::read(dir.db()).unwrap() == before);
    std::fs::write(dir.0.join("other.db-wal"), b"").unwrap();
    assert!(create(&dir.0.join("other.db"), "/other").unwrap_err().contains("other.db-wal is there without its database"));
    std::fs::write(dir.0.join("notes.db"), b"not a database at all, but somebody's file").unwrap();
    assert!(create(&dir.0.join("notes.db"), "/music").is_err());
    assert_eq!(std::fs::read(dir.0.join("notes.db")).unwrap(), b"not a database at all, but somebody's file");
    assert!(create(&dir.0.join("no-such-folder/x.db"), "/music").is_err());
    assert_eq!(dir.files(), ["navidrome.db", "notes.db", "other.db-wal"]);
}

#[test]
fn a_new_database_is_whole_or_not_there() {
    let dir = Dir::new("create-again");
    // a server killed halfway: part of the database is in the file, and what undoes it beside it
    {
        let other = Dir::new("create-killed");
        let half = Connection::open(other.db()).unwrap();
        half.execute_batch(&format!("PRAGMA cache_size = 5; BEGIN; {BASELINE_SQL}")).unwrap();
        std::fs::copy(other.db(), dir.db()).unwrap();
        std::fs::copy(beside(&other.db(), "-journal"), beside(&dir.db(), "-journal")).unwrap();
        assert!(std::fs::metadata(dir.db()).unwrap().len() > 4096);
    }
    create(&dir.db(), "/music").unwrap();
    let conn = Connection::open(dir.db()).unwrap();
    assert_eq!(differences(&conn).unwrap(), Vec::<String>::new());
    // an empty file is no database; what is beside it may be all that is left of one
    std::fs::write(dir.0.join("empty.db"), b"").unwrap();
    std::fs::write(dir.0.join("empty.db-wal"), b"somebody's").unwrap();
    assert!(create(&dir.0.join("empty.db"), "/music").unwrap_err().contains("empty.db-wal is there without its database"));
    assert_eq!(std::fs::read(dir.0.join("empty.db-wal")).unwrap(), b"somebody's");
    std::fs::remove_file(dir.0.join("empty.db-wal")).unwrap();
    create(&dir.0.join("empty.db"), "/music").unwrap();
}

#[test]
fn a_structure_is_compared_statement_by_statement() {
    let dir = Dir::new("differences");
    let conn = navidromes(&dir.db());
    // this server's own tables may be there
    conn.execute_batch("CREATE TABLE sonus_scan_state (id INTEGER); CREATE TABLE sonus_x (a); CREATE INDEX x_a ON sonus_x (a)").unwrap();
    assert_eq!(differences(&conn).unwrap(), Vec::<String>::new());

    let differs = |change: &str, says: &[&str]| {
        conn.execute_batch(&format!("SAVEPOINT s; {change}")).unwrap();
        let found = differences(&conn).unwrap();
        conn.execute_batch("ROLLBACK TO s; RELEASE s").unwrap();
        assert_eq!(found.len(), says.len(), "{change}: {found:?}");
        for (found, says) in found.iter().zip(says) {
            assert!(found.contains(says), "{change}: {found}");
        }
    };
    differs("DROP INDEX media_file_path", &["the index media_file_path is missing"]);
    differs("DROP TRIGGER album_fts_au", &["the trigger album_fts_au is missing"]);
    differs("ALTER TABLE player ADD COLUMN extra TEXT", &["the table player is made differently"]);
    differs("DROP INDEX album_name; CREATE INDEX album_name ON album (name COLLATE NOCASE)", &["the index album_name is made differently"]);
    differs("CREATE TABLE theirs (a)", &["the table theirs does not belong there"]);
    differs("CREATE INDEX sonus_mine ON album (name)", &["the index sonus_mine does not belong there"]);
    differs("CREATE TRIGGER sonus_t AFTER DELETE ON album BEGIN SELECT 1; END", &["the trigger sonus_t does not belong there"]);
    differs("DROP TABLE artist_fts", &["the table artist_fts is missing"]);
    // written otherwise, the same statement
    differs("DROP INDEX album_name; create index\n  \"album_name\" -- by name\n on [album] /* the table */ ( `name` )", &[]);
    assert_eq!(differences(&conn).unwrap(), Vec::<String>::new());
}

#[test]
fn statements_are_the_same_whatever_their_spelling() {
    for (a, b) in [
        ("CREATE TABLE \"a\"(x  int)", "create table a (\n\tX INT )"),
        ("a='It''s  A' ", "A = 'It''s  A'"),
        ("x /* c */ y -- d\nz", "x y z"),
        ("id varchar default (''||'x')", "id varchar default ( '' || 'x' )"),
    ] {
        assert_eq!(normal(a), normal(b), "{a} | {b}");
    }
    for (a, b) in [("x = 'A'", "x = 'a'"), ("a b", "ab"), ("x = ' a'", "x = 'a'"), ("x 1", "x 2")] {
        assert_ne!(normal(a), normal(b), "{a} | {b}");
    }
}

#[test]
fn taking_over_writes_one_row_and_only_into_the_baseline() {
    let dir = Dir::new("take-over");
    let mut conn = navidromes(&dir.db());
    let before = everything(&conn);
    assert!(take_over(&mut conn).unwrap());
    assert_eq!(version(&conn).unwrap(), Some(BASELINE));
    let mut after = everything(&conn);
    assert_eq!(after.remove("sonus_server_schema").unwrap(), [[Value::Text(PART.into()), Value::Integer(BASELINE)]]);
    after.get_mut("sqlite_master").unwrap().retain(|row| !row.iter().any(|v| matches!(v, Value::Text(t) if t.contains("sonus_server_schema"))));
    assert_eq!(after, before, "nothing else changed");
    db::check_schema(&conn).unwrap();
    assert!(!take_over(&mut conn).unwrap(), "once");
    conn.execute_batch("UPDATE sonus_server_schema SET version = 7").unwrap();
    assert!(take_over(&mut conn).unwrap_err().contains("version 7"));
    conn.execute_batch("UPDATE sonus_server_schema SET version = 0").unwrap();
    assert!(take_over(&mut conn).unwrap_err().contains("version 0"));

    // the parts this server always owned stay as they are
    conn.execute_batch("DELETE FROM sonus_server_schema; INSERT INTO sonus_server_schema VALUES ('connect', 1)").unwrap();
    assert!(take_over(&mut conn).unwrap());
    assert_eq!(conn.query_row("SELECT count(*) FROM sonus_server_schema WHERE part = 'connect' AND version = 1", [], |r| r.get::<_, i64>(0)).unwrap(), 1);

    // another structure, or another version of Navidrome's: refused, and nothing written
    for (change, says) in [
        ("DROP INDEX media_file_path", "media_file_path is missing"),
        ("INSERT INTO goose_db_version (version_id, is_applied) VALUES (20990101000000, 1)", "20990101000000"),
        ("DELETE FROM goose_db_version WHERE version_id = 20260922230428", "20260901225726"),
    ] {
        let dir = Dir::new("not-taken");
        let mut conn = navidromes(&dir.db());
        conn.execute_batch(change).unwrap();
        let before = everything(&conn);
        let err = take_over(&mut conn).unwrap_err();
        assert!(err.contains(says), "{change}: {err}");
        assert_eq!(everything(&conn), before);
    }
}

/// A table made anew under its name, as SQLite's own instructions do it: with foreign keys enforced, dropping `user`
/// would delete every row that points to a user.
fn user_anew(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TABLE user_new (id varchar(255) NOT NULL PRIMARY KEY, user_name varchar(255) NOT NULL UNIQUE, note TEXT NOT NULL DEFAULT '');
         INSERT INTO user_new (id, user_name) SELECT id, user_name FROM user;
         DROP TABLE user;
         ALTER TABLE user_new RENAME TO user;",
    )
}

fn with_a_user(path: &Path) -> Connection {
    create(path, "/music").unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "INSERT INTO user (id, user_name, name, created_at, updated_at) VALUES ('u1', 'ann', 'Ann', '2026-01-01', '2026-01-01');
         INSERT INTO annotation (user_id, item_id, item_type, play_count) VALUES ('u1', 's1', 'media_file', 7);",
    )
    .unwrap();
    conn
}

#[test]
fn migrations_run_in_order_each_whole_after_a_backup() {
    let dir = Dir::new("migrate");
    drop(with_a_user(&dir.db()));
    assert_eq!(migrate_file(&dir.db(), MIGRATIONS).unwrap(), Vec::<i64>::new());
    assert_eq!(dir.files(), ["navidrome.db"], "nothing to do: no backup");

    let two =
        [migration(2, "a note for every user", user_anew), migration(3, "an index on it", |tx| tx.execute_batch("CREATE INDEX user_note ON user (note)"))];
    assert_eq!(migrate_file(&dir.db(), &two).unwrap(), [2, 3]);
    let conn = Connection::open(dir.db()).unwrap();
    assert_eq!(version(&conn).unwrap(), Some(3));
    let plays =
        |conn: &Connection| conn.query_row("SELECT sum(play_count) FROM annotation JOIN user ON user.id = user_id", [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(plays(&conn), 7, "the rows that point to the table made anew are all there");
    assert_eq!(conn.query_row("SELECT count(*) FROM pragma_index_list('user') WHERE name = 'user_note'", [], |r| r.get::<_, i64>(0)).unwrap(), 1);

    // the database as it was, whole, at its version
    let kept: Vec<String> = dir.files().into_iter().filter(|f| f.contains(".before-structure-1-")).collect();
    assert_eq!(kept.len(), 1, "{:?}", dir.files());
    let was = Connection::open(dir.0.join(&kept[0])).unwrap();
    assert_eq!((version(&was).unwrap(), plays(&was), differences(&was).unwrap()), (Some(BASELINE), 7, Vec::new()));

    // a server that knows more takes an older version as it is: the migrations start from it
    refuse_newer(&was, &two).unwrap();
    refuse_newer(&conn, &two).unwrap();
    current(&conn, &two).unwrap();
    assert!(current(&was, &two).unwrap_err().contains("still at version 1"), "but it does not work with it before they ran");
    // done once; a server that knows less refuses the database, by every way in
    assert_eq!(migrate_file(&dir.db(), &two).unwrap(), Vec::<i64>::new());
    assert!(migrate_file(&dir.db(), &two[..1]).unwrap_err().contains("version 3"));
    assert!(check_current(&conn).unwrap_err().contains("version 3"));
    assert!(db::check_schema(&conn).unwrap_err().contains("version 3"));
    assert!(check_file(&dir.db()).unwrap_err().contains("delete navidrome.db-wal"));

    // the way back the message tells: with the database's leftovers deleted, the backup in its place
    drop((conn, was));
    for suffix in SIDECARS {
        let _ = std::fs::remove_file(beside(&dir.db(), suffix));
    }
    std::fs::copy(dir.0.join(&kept[0]), dir.db()).unwrap();
    check_file(&dir.db()).unwrap();
    let conn = Connection::open(dir.db()).unwrap();
    db::check_schema(&conn).unwrap();
    assert_eq!((version(&conn).unwrap(), plays(&conn)), (Some(BASELINE), 7));
}

#[test]
fn nobody_else_has_the_database_open_while_it_changes() {
    let dir = Dir::new("migrate-alone");
    let other = with_a_user(&dir.db());
    other.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(())).unwrap();
    other.query_row("SELECT count(*) FROM user", [], |r| r.get::<_, i64>(0)).unwrap();
    let one = [migration(2, "a note for every user", user_anew)];
    let err = migrate_file(&dir.db(), &one).unwrap_err();
    assert!(err.contains("open in another program"), "{err}");
    assert_eq!(version(&other).unwrap(), Some(BASELINE));
    drop(other);
    assert_eq!(dir.files(), ["navidrome.db"], "no backup of a database that did not change");
    // and while it changes, nobody can even read it
    fn locked_out(tx: &Transaction) -> rusqlite::Result<()> {
        // (the database in memory that shows the structure has no file)
        let file: String = tx.query_row("SELECT file FROM pragma_database_list WHERE name = 'main'", [], |r| r.get(0))?;
        if !file.is_empty() {
            let other = Connection::open(file)?;
            other.busy_timeout(Duration::ZERO)?;
            let read = other.query_row("SELECT count(*) FROM user", [], |r| r.get::<_, i64>(0));
            assert!(matches!(&read, Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == ErrorCode::DatabaseBusy), "{read:?}");
        }
        user_anew(tx)
    }
    let one = [migration(2, "a note for every user", locked_out)];
    // what a try that was cut short left of its backup is written anew
    std::fs::write(beside(&dir.db(), ".before-structure-1.making"), b"half a backup").unwrap();
    assert_eq!(migrate_file(&dir.db(), &one).unwrap(), [2]);
    assert_eq!(dir.files().len(), 2, "{:?}", dir.files());
    assert!(!dir.files().iter().any(|f| f.ends_with(".making")));
    Connection::open(dir.db()).unwrap().execute_batch("UPDATE user SET note = 'x'").unwrap(); // and it is free again
}

#[test]
fn a_database_somebody_keeps_locked_is_not_for_navidrome_either() {
    let dir = Dir::new("locked");
    let other = with_a_user(&dir.db());
    let soon = Duration::from_millis(50);
    check_file_within(&dir.db(), soon).unwrap();
    other.execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE").unwrap();
    assert!(check_file_within(&dir.db(), soon).unwrap_err().contains("is locked by another program"));
    other.execute_batch("COMMIT").unwrap();
    drop(other);
    check_file_within(&dir.db(), soon).unwrap();
    // nothing there, or nothing of SQLite's: not for this check to say
    check_file_within(&dir.0.join("none.db"), soon).unwrap();
    std::fs::write(dir.0.join("notes.db"), b"not a database at all, but somebody's file").unwrap();
    check_file_within(&dir.0.join("notes.db"), soon).unwrap();
}

#[cfg(unix)]
#[test]
fn a_backup_is_as_private_as_the_database() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Dir::new("backup-mode");
    drop(with_a_user(&dir.db()));
    std::fs::set_permissions(dir.db(), std::fs::Permissions::from_mode(0o640)).unwrap();
    migrate_file(&dir.db(), &[migration(2, "nothing", |_| Ok(()))]).unwrap();
    let backup = dir.files().into_iter().find(|f| f.contains(".before-structure-1-")).unwrap();
    assert_eq!(std::fs::metadata(dir.0.join(backup)).unwrap().permissions().mode() & 0o777, 0o640);
}

#[test]
fn a_backup_is_kept_only_when_something_changed() {
    let dir = Dir::new("migrate-backups");
    drop(with_a_user(&dir.db()));
    let note = migration(2, "a note for every user", user_anew);
    let fails = |version| migration(version, "it fails", |tx| tx.execute_batch("INSERT INTO nowhere VALUES (1)"));
    for _ in 0..3 {
        assert!(migrate_file(&dir.db(), &[fails(2)]).unwrap_err().contains("nowhere"));
        assert_eq!(dir.files(), ["navidrome.db"], "started again and again, it leaves no copies");
    }
    assert!(migrate_file(&dir.db(), &[note, fails(3)]).is_err());
    let kept = |dir: &Dir| dir.files().into_iter().filter(|f| f.contains(".before-structure-1-")).count();
    assert_eq!((version(&Connection::open(dir.db()).unwrap()).unwrap(), kept(&dir)), (Some(2), 1), "version 2 stays, and so does the way back");
    assert!(migrate_file(&dir.db(), &[note, fails(3)]).is_err());
    assert_eq!(dir.files().iter().filter(|f| f.contains(".before-structure-")).count(), 1);

    // a server killed in the middle takes none away: the newest three of a version are enough
    let dir = Dir::new("migrate-killed");
    drop(with_a_user(&dir.db()));
    for day in 1..=5 {
        std::fs::copy(dir.db(), beside(&dir.db(), &format!(".before-structure-1-2026010{day}T000000Z"))).unwrap();
    }
    // not this server's to count or remove: another version's, a copy somebody named, what SQLite left beside one
    let others = ["-2-20260101T000000Z", "-1-20260101T000000Z-keep", "-1-20260105T000000Z-wal"];
    for other in others {
        std::fs::write(beside(&dir.db(), &format!(".before-structure{other}")), b"x").unwrap();
    }
    migrate_file(&dir.db(), &[note]).unwrap();
    let left = dir.files();
    assert_eq!(left.iter().filter(|f| f.contains(".before-structure-1-") && f.ends_with('Z')).count(), 3, "{left:?}");
    assert!(left.iter().any(|f| f.ends_with("-1-20260105T000000Z")) && !left.iter().any(|f| f.ends_with("-1-20260103T000000Z")), "{left:?}");
    assert!(others.iter().all(|other| left.iter().any(|f| f.ends_with(other))), "{left:?}");

    // a clock set back: the one just made sorts first, and is kept
    let dir = Dir::new("migrate-clock");
    drop(with_a_user(&dir.db()));
    for day in 1..=4 {
        std::fs::copy(dir.db(), beside(&dir.db(), &format!(".before-structure-1-2099010{day}T000000Z"))).unwrap();
    }
    migrate_file(&dir.db(), &[note]).unwrap();
    let left = dir.files();
    assert_eq!(left.iter().filter(|f| f.contains("-1-2099")).count(), 2, "{left:?}");
    assert_eq!(left.iter().filter(|f| f.contains(".before-structure-1-") && !f.contains("-1-2099")).count(), 1, "{left:?}");
}

/// `artist` made anew, as SQLite's own instructions do it: `keep` its rows' rowids or not, put its triggers back or not.
fn artist_anew(tx: &Transaction, keep: bool, triggers: bool) -> rusqlite::Result<()> {
    let sql: String = tx.query_row("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'artist'", [], |r| r.get(0))?;
    let others: Vec<String> = tx
        .prepare("SELECT sql FROM sqlite_master WHERE tbl_name = 'artist' AND type <> 'table' AND sql IS NOT NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    tx.execute_batch(&sql.replacen("artist", "artist_new", 1))?;
    let columns: String = tx.query_row("SELECT group_concat(name) FROM pragma_table_info('artist')", [], |r| r.get(0))?;
    if keep {
        tx.execute_batch(&format!("INSERT INTO artist_new (rowid, {columns}) SELECT rowid, {columns} FROM artist"))?;
    } else {
        tx.execute_batch(&format!("INSERT INTO artist_new ({columns}) SELECT {columns} FROM artist ORDER BY name DESC"))?;
    }
    tx.execute_batch("DROP TABLE artist; ALTER TABLE artist_new RENAME TO artist")?;
    for sql in others.iter().filter(|sql| triggers || !sql.to_uppercase().starts_with("CREATE TRIGGER")) {
        tx.execute_batch(sql)?;
    }
    Ok(())
}

/// The wrong way round: the tables that point to `artist` follow it to its other name.
fn artist_renamed_away(tx: &Transaction) -> rusqlite::Result<()> {
    let sql: String = tx.query_row("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'artist'", [], |r| r.get(0))?;
    let others: Vec<String> = tx
        .prepare("SELECT sql FROM sqlite_master WHERE tbl_name = 'artist' AND type <> 'table' AND sql IS NOT NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    tx.execute_batch("ALTER TABLE artist RENAME TO artist_old")?;
    tx.execute_batch(&sql)?;
    let columns: String = tx.query_row("SELECT group_concat(name) FROM pragma_table_info('artist')", [], |r| r.get(0))?;
    tx.execute_batch(&format!("INSERT INTO artist (rowid, {columns}) SELECT rowid, {columns} FROM artist_old; DROP TABLE artist_old"))?;
    others.iter().try_for_each(|sql| tx.execute_batch(sql))
}

#[test]
fn a_migration_never_breaks_the_search() {
    let dir = Dir::new("migrate-search");
    let mut conn = with_a_user(&dir.db());
    conn.execute_batch("INSERT INTO artist (id, name) VALUES ('a1', 'Aurora'), ('a2', 'Beacon'), ('a3', 'Cinder')").unwrap();
    let found = |conn: &Connection, word: &str| {
        conn.query_row("SELECT group_concat(name) FROM artist WHERE rowid IN (SELECT rowid FROM artist_fts WHERE artist_fts MATCH ?1)", [word], |r| {
            r.get::<_, Option<String>>(0)
        })
        .unwrap()
    };
    assert_eq!(found(&conn, "aurora").as_deref(), Some("Aurora"));
    for (up, says) in [
        (migration(2, "no triggers", |tx| artist_anew(tx, true, false)), "the triggers that keep the search index of artist are gone"),
        (migration(2, "other rowids", |tx| artist_anew(tx, false, true)), "rows of artist have other rowids"),
        (
            migration(2, "a row nobody indexed", |tx| {
                tx.execute_batch("INSERT INTO artist_fts(artist_fts, rowid, name, sort_artist_name, search_normalized) VALUES ('delete', 1, 'Aurora', '', '')")
            }),
            "1 rows of artist are not in the search index",
        ),
        (migration(2, "renamed away", artist_renamed_away), "would point to a table artist_old, which is not there"),
    ] {
        let err = migrate(&mut conn, &[up]).unwrap_err();
        assert!(err.contains(says), "{}: {err}", up.name);
        assert_eq!((version(&conn).unwrap(), found(&conn, "aurora").as_deref()), (Some(BASELINE), Some("Aurora")), "{}", up.name);
    }
    // an album of one of them, so that a row points to the table made anew
    conn.execute_batch("INSERT INTO library_artist (library_id, artist_id) VALUES (1, 'a1')").unwrap();
    // done right, it is kept, and new rows are found too
    assert_eq!(migrate(&mut conn, &[migration(2, "artist anew", |tx| artist_anew(tx, true, true))]).unwrap(), [2]);
    conn.execute_batch(
        "PRAGMA foreign_keys = ON; INSERT INTO artist (id, name) VALUES ('a4', 'Dune'); INSERT INTO library_artist (library_id, artist_id) VALUES (1, 'a4')",
    )
    .unwrap();
    for name in ["Aurora", "Beacon", "Cinder", "Dune"] {
        assert_eq!(found(&conn, name).as_deref(), Some(name));
    }
}

#[test]
fn a_migration_that_fails_leaves_the_version_before_it() {
    let dir = Dir::new("migrate-fails");
    let mut conn = with_a_user(&dir.db());
    let enforced = |conn: &Connection| conn.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, bool>(0)).unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON").unwrap();
    let note = migration(2, "a note for every user", user_anew);
    let half = migration(3, "half of it", |tx| tx.execute_batch("CREATE TABLE half (a); INSERT INTO nowhere VALUES (1)"));
    let err = migrate(&mut conn, &[note, half]).unwrap_err();
    assert!(err.contains("version 3 (half of it)") && err.contains("nowhere"), "{err}");
    assert_eq!(version(&conn).unwrap(), Some(2), "the one before it is kept");
    let half_there = |conn: &Connection| conn.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'half'", [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(half_there(&conn), 0);
    assert!(enforced(&conn), "foreign keys are enforced again");

    // rows left pointing at nothing: not kept, unless they were there before
    let lost = migration(3, "forget the users", |tx| tx.execute_batch("DELETE FROM user"));
    let err = migrate(&mut conn, &[note, lost]).unwrap_err();
    assert!(err.contains("leave 1 rows pointing at nothing"), "{err}");
    assert_eq!((version(&conn).unwrap(), Links::of(&conn).unwrap().orphans.len()), (Some(2), 0));
    conn.execute_batch("PRAGMA foreign_keys = OFF; DELETE FROM user").unwrap();
    // (another one in its place is not the same one)
    let swapped = migration(3, "one for another", |tx| {
        tx.execute_batch("INSERT INTO user_props (user_id, key) SELECT 'u9', 'k' FROM annotation; DELETE FROM annotation")
    });
    assert!(migrate(&mut conn, &[note, swapped]).unwrap_err().contains("leave 1 rows"));
    // the structure must not depend on the rows: the version would not say what it is
    let depends = migration(3, "it depends", |tx| {
        let rows: i64 = tx.query_row("SELECT count(*) FROM annotation", [], |r| r.get(0))?;
        if rows > 0 { tx.execute_batch("CREATE TABLE extra (a)") } else { Ok(()) }
    });
    assert!(migrate(&mut conn, &[note, depends]).unwrap_err().contains("the table extra does not belong there"));
    assert_eq!(version(&conn).unwrap(), Some(2));
    // one that was there before may stay, also when its table is made anew and gives it another rowid
    conn.execute_batch("INSERT INTO annotation (user_id, item_id, item_type) VALUES ('u7', 's2', 'media_file'); DELETE FROM annotation WHERE user_id = 'u1'")
        .unwrap();
    let anew = migration(3, "annotation anew", |tx| {
        let sql: String = tx.query_row("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'annotation'", [], |r| r.get(0))?;
        let indexes: Vec<String> = tx
            .prepare("SELECT sql FROM sqlite_master WHERE type = 'index' AND tbl_name = 'annotation' AND sql IS NOT NULL")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        tx.execute_batch(&sql.replacen("annotation", "annotation_new", 1))?;
        tx.execute_batch(
            "INSERT INTO annotation_new SELECT * FROM annotation ORDER BY item_id; DROP TABLE annotation; ALTER TABLE annotation_new RENAME TO annotation",
        )?;
        indexes.iter().try_for_each(|sql| tx.execute_batch(sql))
    });
    let rowid = |conn: &Connection| conn.query_row("SELECT rowid FROM annotation", [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(rowid(&conn), 2);
    assert_eq!(migrate(&mut conn, &[note, anew]).unwrap(), [3]);
    assert_eq!(rowid(&conn), 1);
    assert!(!enforced(&conn), "as the connection had it");
}

#[test]
fn migrations_start_only_from_a_structure_that_is_this_servers() {
    let dir = Dir::new("migrate-from");
    drop(navidromes(&dir.db()));
    let two = [migration(2, "x", |_| Ok(()))]; // (one, from version 1)
    assert!(migrate_file(&dir.db(), &two).unwrap_err().contains("still Navidrome's"));
    let mut conn = Connection::open(dir.db()).unwrap();
    take_over(&mut conn).unwrap();
    // a server with Navidrome ran on it since, or somebody changed it: not what version 1 means
    for (change, undo, says) in [
        ("CREATE INDEX mine ON album (name)", "DROP INDEX mine", "the index mine does not belong there"),
        (
            "INSERT INTO goose_db_version (version_id, is_applied) VALUES (20990101000000, 1)",
            "DELETE FROM goose_db_version WHERE version_id = 20990101000000",
            "20990101000000",
        ),
    ] {
        conn.execute_batch(change).unwrap();
        assert!(migrate(&mut conn, &two).unwrap_err().contains(says), "{change}");
        conn.execute_batch(undo).unwrap();
    }
    // a list with a gap, or that starts elsewhere, is a mistake in this server
    for wrong in [vec![migration(3, "y", |_| Ok(()))], vec![two[0], migration(4, "y", |_| Ok(()))], vec![two[0], two[0]]] {
        assert!(migrate_file(&dir.db(), &wrong).unwrap_err().contains("is version"));
    }
    assert_eq!(dir.files().iter().filter(|f| f.contains("before-structure")).count(), 0);
    assert_eq!(known_version(&conn, MIGRATIONS).unwrap(), BASELINE, "the released list is in order");
}

#[test]
fn schema_check_says_whose_it_is_and_what_differs() {
    let dir = Dir::new("check");
    let conn = navidromes(&dir.db());
    let none = |_: &str| None;
    let check = |args: &[&str]| run_check(args.iter().map(OsString::from).collect(), &none);
    let file = dir.db().to_string_lossy().into_owned();
    // beside a connection that has it open, as the running server does
    let (said, code) = check(&["--db", &file]).unwrap();
    assert!(code == 0 && said.contains("Navidrome's (not taken over)") && said.ends_with("the same as the frozen Navidrome makes it"), "{said}");
    conn.execute_batch("DROP INDEX media_file_path; INSERT INTO goose_db_version (version_id, is_applied) VALUES (20990101000000, 1);").unwrap();
    let (said, code) = check(&["--db", &file]).unwrap();
    assert!(code == 1 && said.contains("2 differences") && said.contains("media_file_path is missing") && said.contains("goose 20990101000000"), "{said}");
    let folder = dir.0.to_string_lossy().into_owned();
    let (said, _) = run_check(Vec::new(), &|name| (name == "ND_DATAFOLDER").then(|| folder.clone())).unwrap();
    assert!(said.contains("2 differences"), "the settings' database: {said}");
    assert!(check(&["--db"]).is_err() && check(&["--db", "no-such.db"]).unwrap_err().contains("no database"));
    assert_eq!(check(&["--help"]).unwrap().1, 0);
}
