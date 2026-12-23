//! The library's structure (`src/schema`, step 7f) against the frozen Navidrome itself: what this server would make and
//! take over is what Navidrome makes, and Navidrome still opens it. Runs where `SONUS_TEST_NAVIDROME` names the frozen
//! Navidrome's program (the fixtures' `tools/fixtures/.work/bin/navidrome`); skipped elsewhere, as in CI, where
//! `ci/smoke.sh` compares a database the image's Navidrome made.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use rusqlite::Connection;
use sonus_server::schema::{self, BASELINE};

struct World {
    dir: PathBuf,
    navidrome: PathBuf,
}

impl Drop for World {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

impl World {
    fn new(name: &str) -> Option<World> {
        let Some(navidrome) = std::env::var_os("SONUS_TEST_NAVIDROME").filter(|v| !v.is_empty()).map(PathBuf::from) else {
            eprintln!("skipping: SONUS_TEST_NAVIDROME is not set");
            return None;
        };
        let dir = std::env::temp_dir().join(format!("sonus-schema-go-{name}-{}", sonus_server::id::random_hex(6).unwrap()));
        std::fs::create_dir_all(dir.join("music")).unwrap();
        Some(World { dir, navidrome })
    }

    fn data(&self, name: &str) -> PathBuf {
        let data = self.dir.join(name);
        std::fs::create_dir_all(&data).unwrap();
        data
    }

    fn music(&self) -> String {
        self.dir.join("music").to_string_lossy().into_owned()
    }

    /// Runs a command of Navidrome's on a data folder, with nothing of this process's own Navidrome settings.
    fn go(&self, data: &Path, args: &[&str]) {
        let mut command = Command::new(&self.navidrome);
        for (name, _) in std::env::vars_os().filter(|(name, _)| name.to_string_lossy().to_uppercase().starts_with("ND_")) {
            command.env_remove(name);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // no window
        }
        let out = command
            .args(args)
            .current_dir(data)
            .env("ND_DATAFOLDER", data)
            .env("ND_MUSICFOLDER", self.dir.join("music"))
            .env("ND_LOGLEVEL", "warn")
            .env("ND_ENABLEINSIGHTSCOLLECTOR", "false")
            .env("ND_ENABLEEXTERNALSERVICES", "false")
            .output()
            .unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && !said.contains("level=fatal"), "navidrome {args:?}: {said}");
    }
}

fn open(data: &Path) -> Connection {
    Connection::open(data.join("navidrome.db")).unwrap()
}

fn lines(conn: &Connection, sql: &str) -> Vec<String> {
    let mut statement = conn.prepare(sql).unwrap();
    statement.query_map([], |r| r.get::<_, String>(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

/// `sqlite_master` to the letter; without the statistics `ANALYZE` makes, and this server's version table.
fn structure(conn: &Connection) -> BTreeMap<String, String> {
    let mut statement = conn
        .prepare("SELECT type || ' ' || name, coalesce(sql, '') FROM sqlite_master WHERE name NOT LIKE 'sqlite_stat%' AND tbl_name <> 'sonus_server_schema'")
        .unwrap();
    statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

#[test]
fn a_database_made_here_is_the_one_navidrome_makes() {
    let Some(w) = World::new("same") else { return };
    let (go, ours) = (w.data("go"), w.data("ours"));
    w.go(&go, &["artwork", "status"]); // opens the database, so makes and migrates it, and does no more
    schema::create(&ours.join("navidrome.db"), &w.music()).unwrap();
    let (go, ours) = (open(&go), open(&ours));

    assert_eq!(schema::differences(&go).unwrap(), Vec::<String>::new());
    assert_eq!(structure(&ours), structure(&go), "word for word");
    for pragma in ["encoding", "page_size", "auto_vacuum", "user_version", "application_id", "journal_mode"] {
        let of = |conn: &Connection| lines(conn, &format!("SELECT cast({pragma} AS TEXT) FROM pragma_{pragma}"));
        assert_eq!(of(&ours), of(&go), "{pragma}");
    }
    // and the rows: all but the random ids, the times, and what ANALYZE notes
    for sql in [
        "SELECT id || ' ' || version_id || ' ' || is_applied FROM goose_db_version ORDER BY id",
        "SELECT id || '=' || value FROM property WHERE id NOT LIKE '%DBAnalyze%' ORDER BY id",
        "SELECT name || '|' || target_format || '|' || default_bit_rate || '|' || command || '|' || length(id) FROM transcoding ORDER BY rowid",
        "SELECT json_object('id', id, 'name', name, 'path', path, 'remote', remote_path, 'scanned', last_scan_at, 'started', last_scan_started_at, 'full', full_scan_in_progress, 'songs', total_songs, 'new', default_new_users) FROM library",
        "SELECT name || seq FROM sqlite_sequence ORDER BY name",
    ] {
        assert_eq!(lines(&ours, sql), lines(&go, sql), "{sql}");
    }
    let tables = lines(&go, "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_stat%' ORDER BY name");
    for table in &tables {
        let count = |conn: &Connection| conn.query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |r| r.get::<_, i64>(0)).unwrap();
        let analyze = if table == "property" { lines(&go, "SELECT id FROM property WHERE id LIKE '%DBAnalyze%'").len() as i64 } else { 0 };
        assert_eq!(count(&ours), count(&go) - analyze, "rows of {table}");
    }
}

#[test]
fn navidrome_opens_a_database_made_or_taken_over_here() {
    let Some(w) = World::new("opens") else { return };
    // a song, so that a scan writes to most tables and the search index
    let mut song = b"ID3\x04\x00\x00\x00\x00\x00\x0f".to_vec();
    song.extend_from_slice(b"TIT2\x00\x00\x00\x05\x00\x00\x03Song");
    for _ in 0..40 {
        let mut frame = vec![0u8; 417];
        frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        song.extend_from_slice(&frame);
    }
    std::fs::write(w.dir.join("music/song.mp3"), &song).unwrap();

    let (go, ours) = (w.data("go"), w.data("ours"));
    w.go(&go, &["artwork", "status"]);
    assert!(schema::take_over(&mut open(&go)).unwrap(), "a database Navidrome made is taken over");
    schema::create(&ours.join("navidrome.db"), &w.music()).unwrap();
    for data in [&go, &ours] {
        let before = structure(&open(data));
        w.go(data, &["scan", "--full"]);
        let conn = open(data);
        assert_eq!(lines(&conn, "SELECT title || ' ' || (SELECT count(*) FROM media_file_fts WHERE media_file_fts MATCH 'song') FROM media_file"), ["Song 1"]);
        assert_eq!(structure(&conn), before, "nothing left to migrate");
        assert_eq!(lines(&conn, "SELECT cast(count(*) AS TEXT) FROM goose_db_version"), ["132"]);
        assert_eq!(schema::version(&conn).unwrap(), Some(BASELINE), "still this server's");
        assert_eq!(schema::differences(&conn).unwrap(), Vec::<String>::new());
        assert_eq!(lines(&conn, "PRAGMA integrity_check"), ["ok"]);
    }
}

/// Runs Navidrome's server on a data folder until it answers, then stops it.
fn go_serves(w: &World, data: &Path, key: &str) {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut command = Command::new(&w.navidrome);
    for (name, _) in std::env::vars_os().filter(|(name, _)| name.to_string_lossy().to_uppercase().starts_with("ND_")) {
        command.env_remove(name);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // no window
    }
    let mut server = command
        .current_dir(data)
        .env("ND_DATAFOLDER", data)
        .env("ND_MUSICFOLDER", w.dir.join("music"))
        .env("ND_ADDRESS", "127.0.0.1")
        .env("ND_PORT", port.to_string())
        .env("ND_PASSWORDENCRYPTIONKEY", key)
        .env("ND_SCANNER_ENABLED", "false")
        .env("ND_LOGLEVEL", "warn")
        .env("ND_ENABLEINSIGHTSCOLLECTOR", "false")
        .env("ND_ENABLEEXTERNALSERVICES", "false")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let ask = || -> std::io::Result<String> {
        use std::io::{Read, Write};
        // (a sign-in, even a wrong one, makes it settle its key)
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))?;
        stream.write_all(b"GET /rest/ping?u=nobody&p=x&v=1.16.1&c=test&f=json HTTP/1.1\r\nHost: sonus.test\r\nConnection: close\r\n\r\n")?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).map(|_| answer)
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let answered = loop {
        match ask() {
            Ok(answer) if answer.contains("subsonic-response") => break true,
            _ if std::time::Instant::now() > deadline => break false,
            _ => std::thread::sleep(std::time::Duration::from_millis(200)),
        }
    };
    let _ = server.kill();
    let _ = server.wait();
    assert!(answered, "Navidrome answers");
}

/// What a start without Navidrome (`alone::prepare`) leaves is what Navidrome's own first start leaves, and Navidrome takes
/// it as its own: the same secrets, so whoever was signed in stays so.
#[test]
fn navidrome_goes_on_with_what_a_start_without_it_made() {
    use sonus_server::alone::{self, PUBLIC_SECRET, SESSION_SECRET};
    let Some(w) = World::new("started") else { return };
    for key in ["", "a key of the test's"] {
        let (go, ours) = (w.data(&format!("go{}", key.len())), w.data(&format!("ours{}", key.len())));
        go_serves(&w, &go, key);
        let settings = alone::Settings {
            data_folder: ours.to_string_lossy().into_owned(),
            db_path: String::new(),
            music_folder: w.music(),
            password_encryption_key: key.into(),
            purges_missing: false,
        };
        assert!(alone::prepare(&settings).unwrap().made);
        // (Navidrome's own: what it notes of statistics, of covers' settings and for its makers)
        let names =
            "SELECT id FROM property WHERE id NOT LIKE '%DBAnalyze%' AND id NOT IN ('ArtConfFingerprint', 'InsightsID', 'FullScanAfterMigration') ORDER BY id";
        assert_eq!(lines(&open(&ours), names), lines(&open(&go), names));
        let sums = "SELECT value FROM property WHERE id = 'PasswordsEncryptedKey'";
        assert_eq!(lines(&open(&ours), sums), lines(&open(&go), sums));
        let lengths = "SELECT id || length(value) FROM property WHERE id LIKE 'JWT%' ORDER BY id";
        assert_eq!(lines(&open(&ours), lengths), lines(&open(&go), lengths));

        let kept = format!(
            "SELECT id || value FROM property WHERE id IN ('{SESSION_SECRET}', '{PUBLIC_SECRET}', 'InitialSetup', 'PasswordsEncryptedKey') ORDER BY id"
        );
        let before = lines(&open(&ours), &kept);
        assert_eq!(before.len(), if key.is_empty() { 3 } else { 4 });
        go_serves(&w, &ours, key);
        assert_eq!(lines(&open(&ours), &kept), before, "kept to the letter");
        // and back again
        assert_eq!(alone::prepare(&settings).map(|p| (p.made, p.taken_over)), Ok((false, false)));
        assert_eq!(lines(&open(&ours), &kept), before);
    }
}
