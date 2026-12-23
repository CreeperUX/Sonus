use std::collections::BTreeMap;

use super::*;

const KEY: &str = "a key of the test's";

/// A folder with `data` and, for the music, `music` with one song in it.
struct World(PathBuf);

impl Drop for World {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

impl World {
    fn new(name: &str) -> World {
        let world = World(std::env::temp_dir().join(format!("sonus-alone-{name}-{}", id::random_hex(6).unwrap())));
        fs::create_dir_all(world.data()).unwrap();
        world.put("music/Ann/One.flac");
        world
    }
    fn data(&self) -> PathBuf {
        self.0.join("data")
    }
    fn db(&self) -> PathBuf {
        self.data().join("navidrome.db")
    }
    fn text(&self, folder: &str) -> String {
        self.0.join(folder).to_string_lossy().into_owned()
    }
    fn put(&self, file: &str) {
        let file = self.0.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, b"x").unwrap();
    }
    fn settings(&self, key: &str) -> Settings {
        Settings {
            data_folder: self.text("data"),
            db_path: String::new(),
            music_folder: self.text("music"),
            password_encryption_key: key.into(),
            purges_missing: false,
        }
    }
    fn start(&self, key: &str) -> Result<Prepared, String> {
        prepare(&self.settings(key))
    }
    fn conn(&self) -> Connection {
        Connection::open(self.db()).unwrap()
    }
    fn properties(&self) -> BTreeMap<String, String> {
        let conn = self.conn();
        let mut all = conn.prepare("SELECT id, value FROM property").unwrap();
        all.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap()
    }
    fn set(&self, name: &str, value: Option<&str>) {
        let conn = self.conn();
        match value {
            Some(value) => put(&conn, name, value).unwrap(),
            None => drop(conn.execute("DELETE FROM property WHERE id = ?1", [name]).unwrap()),
        }
    }
    /// An account, its password as `sealed`.
    fn account(&self, name: &str, sealed: &str) {
        let sql =
            "INSERT INTO user (id, user_name, password, created_at, updated_at) VALUES (?1, ?1, ?2, '2026-01-01 00:00:00+00:00', '2026-01-01 00:00:00+00:00')";
        self.conn().execute(sql, [name, sealed]).unwrap();
    }
    fn password(&self, name: &str) -> (String, i64) {
        self.conn().query_row("SELECT password, token_epoch FROM user WHERE id = ?1", [name], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    }
    fn song(&self, path: &str) {
        self.conn().execute("INSERT INTO media_file (id, path, library_id) VALUES (?1, ?1, 1)", [path]).unwrap();
    }
    fn library(&self) -> (String, String) {
        self.conn().query_row("SELECT path, updated_at FROM library WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    }
}

fn sealed(key: &str, text: &str) -> String {
    Keys::new(key).seal(text.as_bytes()).unwrap()
}

/// What only this key opens.
fn opens(key: &str, sealed: &str) -> Option<String> {
    let default = Keys::new("").open(sealed);
    let opened = Keys::new(key).open(sealed).ok()?;
    (key.is_empty() || default.is_err()).then(|| String::from_utf8(opened).unwrap())
}

/// The names and shapes are those of a database the frozen Navidrome started on (tools/fixtures' golden one).
#[test]
fn a_first_start_leaves_what_navidromes_does_and_a_second_one_nothing_new() {
    for key in ["", KEY] {
        let w = World::new("first");
        assert_eq!(w.start(key), Ok(Prepared { database: w.db(), made: true, taken_over: false }));
        let first = w.properties();
        let mut names = vec!["FullScanAfterMigration", "InitialSetup", "JWTPublicSecret", "JWTSecret", "PIDAlbum", "PIDTrack"];
        names.extend((!key.is_empty()).then_some("PasswordsEncryptedKey"));
        assert_eq!(first.keys().map(String::as_str).collect::<Vec<_>>(), names);
        for secret in [SESSION_SECRET, PUBLIC_SECRET] {
            // (12 bytes of nonce, 22 characters, 16 bytes of tag, in base64)
            assert_eq!(first[secret].len(), 68);
            let secret = opens(key, &first[secret]).unwrap();
            assert!(secret.len() == 22 && secret.bytes().all(|b| b.is_ascii_alphanumeric()), "{secret}");
        }
        assert_ne!(opens(key, &first[SESSION_SECRET]), opens(key, &first[PUBLIC_SECRET]));
        // "2026-12-22 02:03:42.695703 +0100 CET m=+0.970835501"
        let parts: Vec<&str> = first[INITIAL_SETUP].split(' ').collect();
        assert!(gotime::parse(&format!("{} {}+00:00", parts[0], parts[1])).is_some() && parts[2..] == ["+0000", "UTC"], "{parts:?}");
        if !key.is_empty() {
            assert_eq!(first[PASSWORDS_ENCRYPTED], "463e56d739cd0568920bcbb1f578b32d8eea7f94fcb934e58dbd050f977558e2");
        }
        let library = w.library();
        assert_eq!(library.0, w.text("music"));
        assert!(!first.contains_key("sonus"), "nothing of this server's own");

        assert_eq!(w.start(key), Ok(Prepared { database: w.db(), made: false, taken_over: false }));
        assert_eq!(w.properties(), first);
        assert_eq!(w.library(), library);
        crate::db::check_schema(&w.conn()).unwrap();
        assert_eq!(schema::differences(&w.conn()).unwrap(), Vec::<String>::new());
    }
}

#[test]
fn no_new_database_where_a_server_was() {
    for trace in [
        "artwork/hashed/ab/abcd.jpg",
        "cache/images/x",
        "sonus-mirror.db",
        "sonus-renditions/a/b.flac",
        "navidrome.db-wal",
        "navidrome.db-shm",
        "navidrome.db-journal",
        "navidrome.db.before-structure-1-20261222T013015Z",
        "navidrome.db.bak",
        "navidrome_backup_2026.12.01_03.00.00.db",
        "backup/navidrome_backup_2026.12.01_03.00.00.db",
    ] {
        let w = World::new("trace");
        w.put(&format!("data/{trace}"));
        let why = w.start("").unwrap_err();
        assert!(why.contains(trace.split('/').next().unwrap()) && why.contains("ND_DATAFOLDER"), "{trace}: {why}");
        assert!(!w.db().exists() && w.data().join(trace).exists(), "{trace}");
    }
    // what an owner puts there before the first start
    let w = World::new("fresh");
    for file in ["navidrome.toml", "resources/mime_types.yaml", "backups/notes.txt"] {
        w.put(&format!("data/{file}"));
    }
    for folder in ["cache", "artwork", "sonus-renditions"] {
        fs::create_dir_all(w.data().join(folder)).unwrap();
    }
    assert!(w.start("").unwrap().made);

    // a folder that is not there is not made
    let w = World::new("nowhere");
    fs::remove_dir(w.data()).unwrap();
    let why = w.start("").unwrap_err();
    assert!(why.contains("is not there") && !w.data().exists(), "{why}");
    // nor is one missed that the database is not in: a new one, or one that is there
    fs::create_dir_all(w.0.join("db")).unwrap();
    let elsewhere = Settings { db_path: w.text("db/library.db"), ..w.settings("") };
    assert!(prepare(&elsewhere).unwrap_err().contains(&w.text("data")));
    assert!(!w.0.join("db/library.db").exists());
    schema::create(&w.0.join("db/library.db"), "/music").unwrap();
    assert!(prepare(&elsewhere).unwrap_err().contains(&w.text("data")));
    fs::create_dir(w.data()).unwrap();
    prepare(&elsewhere).unwrap();
}

#[test]
fn a_database_elsewhere_and_a_mistyped_one() {
    let w = World::new("elsewhere");
    fs::create_dir_all(w.0.join("db")).unwrap();
    let at = |file: &str| Settings { db_path: format!("file:{}?cache=shared", w.text(file)), ..w.settings("") };
    assert_eq!(prepare(&at("db/library.db")).unwrap().database, w.0.join("db/library.db"));
    assert!(!w.db().exists());
    w.put("db/other.db-wal");
    assert!(prepare(&at("db/other.db")).unwrap_err().contains("other.db-wal"));
    // the usual one is there, the settings name another
    w.start("").unwrap();
    assert!(prepare(&at("data/navidrom.db")).unwrap_err().contains("navidrome.db"));
}

#[test]
fn an_empty_file_is_no_database_and_a_broken_one_is_not_touched() {
    // what a try to make one leaves that was cut short
    let w = World::new("empty");
    fs::write(w.db(), b"").unwrap();
    assert!(w.start("").unwrap().made);

    // the log of a database whose file was emptied: kept
    let w = World::new("log");
    fs::write(w.db(), b"").unwrap();
    w.put("data/navidrome.db-wal");
    assert!(w.start("").unwrap_err().contains("navidrome.db-wal"));
    assert_eq!(fs::read(w.data().join("navidrome.db-wal")).unwrap(), b"x");

    let w = World::new("broken");
    let broken = b"this is no database, whatever its name says".repeat(100);
    fs::write(w.db(), &broken).unwrap();
    let why = w.start("").unwrap_err();
    assert!(why.contains("cannot be read"), "{why}");
    assert_eq!(fs::read(w.db()).unwrap(), broken);

    // tables of something else
    let w = World::new("other");
    w.conn().execute_batch("CREATE TABLE notes (text TEXT)").unwrap();
    assert!(w.start("").unwrap_err().contains("no schema yet"));

    // changed by a newer server
    let w = World::new("newer");
    w.start("").unwrap();
    w.conn().execute_batch("UPDATE sonus_server_schema SET version = 2 WHERE part = 'library'").unwrap();
    assert!(w.start("").unwrap_err().contains("version 2"));
}

/// A database Navidrome ran on until now.
fn navidromes(name: &str, key: &str) -> World {
    let w = World::new(name);
    schema::create(&w.db(), &w.text("music")).unwrap();
    w.conn().execute_batch("DROP TABLE sonus_server_schema; DELETE FROM property WHERE id = 'FullScanAfterMigration'").unwrap();
    w.set(INITIAL_SETUP, Some("2026-01-01 10:00:00.5 +0100 CET m=+0.97"));
    w.set(SESSION_SECRET, Some(&sealed(key, "the session secret")));
    w.set(PUBLIC_SECRET, Some(&sealed(key, "the public secret")));
    if !key.is_empty() {
        w.set(PASSWORDS_ENCRYPTED, Some(&secrets::key_sum(key)));
    }
    w.account("ann", &sealed(key, "sesame"));
    w
}

#[test]
fn navidromes_database_is_taken_over_as_it_is() {
    for key in ["", KEY] {
        let w = navidromes("takeover", key);
        let (properties, password) = (w.properties(), w.password("ann"));
        assert_eq!(w.start(key), Ok(Prepared { database: w.db(), made: false, taken_over: true }));
        assert_eq!((w.properties(), w.password("ann")), (properties.clone(), password.clone()), "nothing else is written");
        assert_eq!(schema::version(&w.conn()).unwrap(), Some(schema::BASELINE));
        assert_eq!(w.start(key), Ok(Prepared { database: w.db(), made: false, taken_over: false }));
        assert_eq!((w.properties(), w.password("ann")), (properties, password));
    }
    // another structure: not touched
    let w = navidromes("structure", "");
    w.conn().execute_batch("ALTER TABLE album ADD COLUMN mood TEXT").unwrap();
    let why = w.start("").unwrap_err();
    assert!(why.contains("album") && why.contains("nothing was changed"), "{why}");
    assert_eq!(schema::version(&w.conn()).unwrap(), None);
}

/// This server's already, but changed since by something else: seen before anything is written.
#[test]
fn a_database_that_is_ours_is_checked_all_the_same() {
    for (change, said) in [
        ("INSERT INTO library (id, name, path) VALUES (2, 'Second', '/second')", "2 libraries"),
        ("INSERT INTO goose_db_version (version_id, is_applied) VALUES (20990101000000, 1)", "20990101000000"),
        ("DROP TABLE sonus_two_factor", "sonus_two_factor"),
    ] {
        let w = navidromes("ours", "");
        w.start("").unwrap();
        w.conn().execute_batch(change).unwrap();
        let properties = w.properties();
        let moved = Settings { music_folder: w.text("elsewhere"), ..w.settings(KEY) };
        let why = prepare(&moved).unwrap_err();
        assert!(why.contains(said), "{why}");
        assert_eq!((w.properties(), w.library().0), (properties, w.text("music")), "{said}: nothing is written");
    }
}

impl World {
    /// An app password, two-step verification, and one being set up, of accounts there are.
    fn second_steps(&self, name: &str, key: &str) {
        let conn = self.conn();
        let password = "INSERT INTO sonus_app_password (id, user_id, name, secret, secret_hash, created_at) VALUES (?1, ?1, 'App', ?2, 'hash', '2026-01-01 00:00:00+00:00')";
        conn.execute(password, [name, &sealed(key, "app password")]).unwrap();
        let step = "INSERT INTO sonus_two_factor (user_id, secret, pending_secret) VALUES (?1, ?2, ?3)";
        conn.execute(step, [name, &sealed(key, "authenticator"), &sealed(key, "the next one")]).unwrap();
    }
    fn steps_of(&self, name: &str) -> [String; 3] {
        let sql = "SELECT p.secret, t.secret, t.pending_secret FROM sonus_app_password p JOIN sonus_two_factor t USING (user_id) WHERE user_id = ?1";
        self.conn().query_row(sql, [name], |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?])).unwrap()
    }
}

#[test]
fn app_passwords_and_two_step_verification_are_sealed_anew_with_the_key() {
    let w = navidromes("steps", "");
    w.second_steps("ann", "");
    w.account("bob", &sealed("", "sesame"));
    w.conn().execute("INSERT INTO sonus_two_factor (user_id) VALUES ('bob')", []).unwrap();
    w.start(KEY).unwrap();
    let steps = w.steps_of("ann");
    assert_eq!(steps.each_ref().map(|step| opens(KEY, step).unwrap()), ["app password", "authenticator", "the next one"]);
    let nothing: String = w.conn().query_row("SELECT secret || pending_secret FROM sonus_two_factor WHERE user_id = 'bob'", [], |r| r.get(0)).unwrap();
    assert_eq!(nothing, "", "what is not set stays so");
    w.start(KEY).unwrap();
    assert_eq!(w.steps_of("ann"), steps, "once");

    // with the key noted already: what only the built-in one opens, an account's password too, which Navidrome would not open
    let w = navidromes("late", KEY);
    w.account("bob", &sealed("", "sesame"));
    w.second_steps("bob", "");
    w.start(KEY).unwrap();
    assert_eq!(opens(KEY, &w.password("bob").0).as_deref(), Some("sesame"));
    assert!(w.steps_of("bob").iter().all(|step| opens(KEY, step).is_some()));

    // sealed with some other key: they stay as they are, and keep nobody from starting
    let w = navidromes("other-steps", KEY);
    w.second_steps("ann", "a third key");
    let steps = w.steps_of("ann");
    w.start(KEY).unwrap();
    assert_eq!(w.steps_of("ann"), steps);
}

#[test]
fn a_key_set_for_the_first_time_seals_everything_anew() {
    let w = navidromes("newkey", "");
    w.account("bob", &sealed(KEY, "with it already"));
    w.account("nobody", "");
    w.start(KEY).unwrap();
    assert_eq!(opens(KEY, &w.password("ann").0).as_deref(), Some("sesame"), "only with the new key, as Navidrome opens it");
    assert_eq!(opens(KEY, &w.password("bob").0).as_deref(), Some("with it already"));
    assert_eq!(w.password("ann").1, 0, "nobody is signed out");
    assert_eq!(w.password("nobody").0, "");
    let properties = w.properties();
    assert_eq!(properties[PASSWORDS_ENCRYPTED], secrets::key_sum(KEY));
    assert_eq!(opens(KEY, &properties[SESSION_SECRET]).as_deref(), Some("the session secret"), "the same secret");
    assert_eq!(opens(KEY, &properties[PUBLIC_SECRET]).as_deref(), Some("the public secret"));
    w.start(KEY).unwrap();
    assert_eq!(w.properties(), properties);

    // a password neither opens
    let w = navidromes("newkey-odd", "");
    w.account("bob", &sealed("a third key", "sesame"));
    let (properties, password) = (w.properties(), w.password("ann"));
    let why = w.start(KEY).unwrap_err();
    assert!(why.contains("1 of 2 accounts"), "{why}");
    assert_eq!((w.properties(), w.password("ann")), (properties, password));
}

#[test]
fn a_wrong_key_or_none_stops_the_start() {
    for key in ["", "another key"] {
        let w = navidromes("wrong", KEY);
        let (properties, password) = (w.properties(), w.password("ann"));
        let why = w.start(key).unwrap_err();
        assert!(why.contains(if key.is_empty() { "taken away" } else { "was changed" }) && !why.contains("another key"), "{why}");
        assert_eq!((w.properties(), w.password("ann")), (properties, password), "nothing is written");
        assert_eq!(schema::version(&w.conn()).unwrap(), None, "nor is it taken over");

        // Navidrome had started with it once: its own secrets are new ones, but nobody can sign in
        w.set(SESSION_SECRET, Some(&sealed(key, "a new secret")));
        assert!(w.start(key).is_err());
        // with the right one again everybody can; a secret only the wrong key opens is made anew
        w.start(KEY).unwrap();
        assert_eq!(opens(KEY, &w.password("ann").0).as_deref(), Some("sesame"));
        assert_eq!(opens(KEY, &w.properties()[PUBLIC_SECRET]).as_deref(), Some("the public secret"));
        let secret = opens(KEY, &w.properties()[SESSION_SECRET]).unwrap();
        assert_eq!(secret == "a new secret", key.is_empty(), "{secret}");
        assert_ne!(secret, "the session secret");
    }
    // without the note, too
    let w = navidromes("unnoted", KEY);
    w.set(PASSWORDS_ENCRYPTED, None);
    assert!(w.start("").unwrap_err().contains("no PasswordEncryptionKey is set"));

    // the key's owner set the password anew without it (Navidrome's `user edit`): it is not needed any more
    let w = navidromes("reset", KEY);
    w.conn().execute("UPDATE user SET password = ?1", [sealed("", "sesame")]).unwrap();
    w.start("").unwrap();
    assert!(!w.properties().contains_key(PASSWORDS_ENCRYPTED));
    assert!(opens("", &w.properties()[SESSION_SECRET]).is_some());
    w.start("another key").unwrap();
    assert_eq!(opens("another key", &w.password("ann").0).as_deref(), Some("sesame"));
    assert_eq!(w.properties()[PASSWORDS_ENCRYPTED], secrets::key_sum("another key"));

    // one account that cannot sign in keeps nobody else from it
    let w = navidromes("one", KEY);
    w.account("bob", "no longer readable");
    w.start(KEY).unwrap();
}

#[test]
fn lost_secrets_are_made_anew() {
    let w = navidromes("lost", KEY);
    w.set(SESSION_SECRET, Some(""));
    w.set(PUBLIC_SECRET, None);
    w.start(KEY).unwrap();
    for secret in [SESSION_SECRET, PUBLIC_SECRET] {
        assert_eq!(opens(KEY, &w.properties()[secret]).unwrap().len(), 22, "{secret}");
    }
}

#[test]
fn the_music_folder_is_the_settings_one() {
    let w = navidromes("music", "");
    let moved = |folder: &str, purges_missing: bool| prepare(&Settings { music_folder: w.text(folder), purges_missing, ..w.settings("") });
    // without songs it may be anything
    moved("none", false).unwrap();
    let (path, updated) = w.library();
    assert_eq!(path, w.text("none"));
    assert!(gotime::parse(&updated).is_some_and(|at| (chrono::Utc::now() - at).num_seconds() < 60), "{updated}");
    moved("music", false).unwrap();
    w.song("Ann/One.flac");
    w.song("Ann/Two.flac");
    let library = w.library();
    moved("music", true).unwrap();
    assert_eq!(w.library(), library, "written only when it is another one");

    fs::create_dir_all(w.0.join("empty")).unwrap();
    for folder in ["none", "empty"] {
        let why = moved(folder, false).unwrap_err();
        assert!(why.contains(&w.text(folder)) && why.contains("taken for gone"), "{why}");
        assert_eq!(w.library(), library);
    }
    // songs that are missing already are the library's, too
    w.conn().execute("UPDATE media_file SET missing = 1", []).unwrap();
    assert!(moved("empty", false).unwrap_err().contains("put any file"));
    w.conn().execute("UPDATE media_file SET missing = 0", []).unwrap();
    // another folder with something in it, but none of the songs
    w.put("photos/one.jpg");
    assert!(moved("photos", true).unwrap_err().contains("PurgeMissing"));
    assert_eq!(w.library(), library);
    moved("photos", false).unwrap();
    assert_eq!(w.library().0, w.text("photos"));
    // the music, moved: one song is enough to know it by
    w.put("disk/Ann/Two.flac");
    moved("disk", true).unwrap();
    assert_eq!(w.library().0, w.text("disk"));
}

/// The program's commands on a database that is this server's.
#[test]
fn the_commands_work_on_it() {
    let w = navidromes("commands", "");
    w.start("").unwrap();
    let vars = [("SONUS_NAVIDROME", "off".to_string()), ("ND_DATAFOLDER", w.text("data")), ("ND_MUSICFOLDER", w.text("music"))];
    let var = |name: &str| vars.iter().find(|(known, _)| *known == name).map(|(_, value)| value.clone());
    let (said, code) = schema::run_check(Vec::new(), &var).unwrap();
    assert!(code == 0 && said.contains("the Sonus server's, version 1"), "{said}");
    assert!(crate::artwork::refresh::run(vec!["--all".into()], &var).unwrap().starts_with("0 covers"));
    // (nothing is noted yet, so there is nothing to compare: it read the database)
    assert!(crate::artwork::check::run(Vec::new(), &var).unwrap_err().contains("notes no cover"));
    assert!(crate::enrol::run(vec!["ann".into()], &var).unwrap().contains("Enrolment code for ann"));
}
