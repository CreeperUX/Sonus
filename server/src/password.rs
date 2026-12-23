//! `sonus-server reset-password <user> [--reset-two-factor]`: a new password on the server's own command line, for when
//! nobody can set one in the browser: the only admin forgot theirs. (Navidrome's `user edit --set-password`,
//! `docs/navidrome-retirement.md` 2.3.) Whoever can run this can read and write the database file anyway, so it asks for
//! no credentials.
//!
//! It does what an admin's reset does (`admin/users.rs`): the password is sealed with `PasswordEncryptionKey`, the user's
//! web sessions end, their app passwords and their two-step verification stay. It works beside the running server or with
//! none running (SQLite takes both), whether there is a Navidrome or not.
//!
//! The new password is never an argument, which process lists and the shell's history show: it is typed, twice and
//! unseen, or comes in on standard input.

use std::ffi::OsString;
use std::io::{IsTerminal, Read};

use chrono::Utc;
use rusqlite::{OptionalExtension, params};

use crate::admin::users::{self, UserError};
use crate::auth::store::{self, Issued};
use crate::config::{Config, RealFiles, Sources, TwoFactor, flags};
use crate::db::{self, Db};
use crate::gotime;
use crate::secrets::{Keys, key_sum};

/// The subcommand's name, the first argument.
pub const COMMAND: &str = "reset-password";

const USAGE: &str = "usage: sonus-server reset-password <user name> [--reset-two-factor]\n\
                     \x20 Sets a new password for a user and ends their web sessions. It is asked for twice, and not shown;\n\
                     \x20 in a container that takes a terminal: docker exec -it <container> /app/sonus-server reset-password <user name>\n\
                     \x20 Without a terminal it is read from standard input, one line (docker exec -i).\n\
                     \x20 --reset-two-factor  also removes the user's two-step verification (a lost authenticator and no recovery\n\
                     \x20                     codes), and prints the code to set it up again with where it is required";

/// What was asked for, and what is the server's own to read.
#[derive(Debug, PartialEq)]
struct Asked {
    username: String,
    reset_two_factor: bool,
    rest: Vec<OsString>,
}

/// None: only how to use it.
fn read(args: Vec<OsString>) -> Result<Option<Asked>, String> {
    let (mut names, mut reset_two_factor, mut rest) = (Vec::new(), false, Vec::new());
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--reset-two-factor") => reset_two_factor = true,
            Some("--help" | "-h") => return Ok(None),
            // (a name that starts with a dash)
            Some("--") => names.extend(args.by_ref().map(|name| name.into_string().map_err(|_| "a user name is UTF-8 text"))),
            Some(name) if !name.starts_with('-') => names.push(Ok(name.to_string())),
            _ => rest.extend(flags::own(&arg, &mut args).ok_or_else(|| format!("no such option: {}\n{USAGE}", arg.to_string_lossy()))?),
        }
    }
    let mut names = names.into_iter().collect::<Result<Vec<_>, _>>()?;
    match (names.pop(), names.is_empty()) {
        (Some(username), true) => Ok(Some(Asked { username, reset_two_factor, rest })),
        // (the second may be a password: it is not said again)
        (Some(_), false) => Err(format!("one user name, and nothing after it: the password is asked for, never an argument\n{USAGE}")),
        (None, _) => Err(USAGE.into()),
    }
}

/// Runs the subcommand with the arguments after its name. Ok: what to print. Err: why the password is as it was (or what
/// was done all the same).
pub fn run(args: Vec<OsString>, var: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    run_with(args, var, new_password)
}

/// `run`, with the password from `ask`, which is not asked before there is a user to have it.
pub fn run_with(args: Vec<OsString>, var: &dyn Fn(&str) -> Option<String>, ask: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
    let Some(asked) = read(args)? else { return Ok(USAGE.into()) };
    let username = &asked.username;
    let shared = Config::load(Sources { var, args: asked.rest, files: &RealFiles })?.shared;
    let db = Db::open(&db::locate(&shared.data_folder, &shared.db_path)?)?;
    db.read_blocking(|conn| Ok(db::check_sqlite(conn).and_then(|()| db::check_schema(conn)))).map_err(|e| e.to_string())??;
    check_key(&db, &shared.password_encryption_key)?;
    let user_id = store::user_id(&db, username).map_err(|e| e.to_string())?.ok_or_else(|| format!("no user named {username}"))?;

    let password = ask()?;
    users::check_reset(&db, &user_id, &password).map_err(why)?;
    set_password(&db, &Keys::new(&shared.password_encryption_key), &user_id, &password)?;
    let changed = format!("{username} has the new password. Their web sessions ended; their app passwords and signed-in apps keep working.");

    let also = |e: String| format!("{username} has the new password, but {e}");
    if asked.reset_two_factor {
        // after the password: should this fail, nobody is left with the old password and no second step
        let failed = |e: String| also(format!("their two-step verification was not removed: {e}"));
        store::prepare(&db).map_err(failed)?;
        store::disable(&db, &user_id, true).map_err(|e| failed(e.to_string()))?;
        if shared.two_factor != TwoFactor::Required {
            return Ok(format!("{changed}\nTheir two-step verification was removed."));
        }
        let no_code = |e: String| also(format!("there is no enrolment code: {e} (sonus-server {} makes one)", crate::enrol::COMMAND));
        return match store::issue_enrolment_code(&db, &user_id, "server", Utc::now()).map_err(|e| no_code(e.to_string()))? {
            Issued::Code(code, until) => Ok(format!(
                "{changed}\nTheir two-step verification was removed. Enrolment code: {code}\nIt works once, until {}: the next sign-in asks for it, to set two-step verification up again.",
                until.format("%Y-%m-%d %H:%M UTC")
            )),
            Issued::NoSuchUser | Issued::AlreadySetUp => Err(no_code("somebody else changed this account meanwhile".into())),
        };
    }
    let set_up = store::is_set_up(&db, &user_id).map_err(|e| also(e.to_string()))?;
    Ok(match (shared.two_factor, set_up) {
        (TwoFactor::Off, _) | (TwoFactor::Optional, false) => changed,
        (_, true) => format!("{changed}\nThe sign-in still asks for a code of their two-step verification: when that is lost too, add --reset-two-factor."),
        (TwoFactor::Required, false) => {
            format!(
                "{changed}\nThey have no two-step verification yet, and the next sign-in asks for an enrolment code to set it up: sonus-server {} makes one.",
                crate::enrol::COMMAND
            )
        }
    })
}

/// Navidrome's `consts.PasswordsEncryptedKey`: which key the accounts' passwords are sealed with, once it is not the
/// built-in one.
const SEALED_WITH: &str = "PasswordsEncryptedKey";

/// Whether `PasswordEncryptionKey` is what the other passwords are sealed with. A password sealed with another one would
/// open for nobody, and one sealed with a key the database does not know yet would keep the next start from sealing the
/// others with it.
fn check_key(db: &Db, password_encryption_key: &str) -> Result<(), String> {
    let property = |id: &'static str| {
        db.read_blocking(move |conn| conn.query_row("SELECT value FROM property WHERE id = ?1", [id], |r| r.get::<_, String>(0)).optional())
            .map_err(|e| format!("cannot read the database: {e}"))
    };
    const OTHER: &str = "PasswordEncryptionKey is not the one the passwords in this database are sealed with: give this command the settings the server runs with. Nothing was changed";
    match (property(SEALED_WITH)?, password_encryption_key) {
        (None, "") => {}
        (None, _) => {
            return Err("the server has not run with this PasswordEncryptionKey yet: start it once, then reset the password. Nothing was changed".into());
        }
        (Some(note), key) if !key.is_empty() && note == key_sum(key) => {}
        (Some(_), _) => return Err(OTHER.into()),
    }
    // as the server's start does (startup.rs)
    let secret = property("JWTSecret")?.filter(|secret| !secret.is_empty());
    let secret = secret.ok_or("the database has no session secret (JWTSecret): the server has not finished starting on it even once. Nothing was changed")?;
    Keys::new(password_encryption_key).open(&secret).map(drop).map_err(|_| OTHER.into())
}

/// What an admin's reset writes (`users::reset_user_password`), without an admin.
fn set_password(db: &Db, keys: &Keys, user_id: &str, password: &str) -> Result<(), String> {
    let sealed = keys.seal(password.as_bytes()).map_err(|e| e.to_string())?;
    let changed = db
        .write_blocking(|tx| {
            tx.execute(
                "UPDATE user SET password = ?1, updated_at = ?2, token_epoch = token_epoch + 1 WHERE id = ?3",
                params![sealed, gotime::now_local(), user_id],
            )
        })
        .map_err(|e| format!("the password was not changed: {e}"))?;
    if changed == 1 { Ok(()) } else { Err("the user was deleted meanwhile".into()) }
}

fn why(e: UserError) -> String {
    match e {
        UserError::Validation(_, why) => format!("{why}. Nothing was changed"),
        UserError::Db(e) => e.to_string(),
        other => format!("{other:?}"),
    }
}

/// The new password: typed twice at a terminal, else what comes in.
fn new_password() -> Result<String, String> {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return terminal::ask_twice();
    }
    // (somebody who types it into `docker exec -i` would otherwise wait for a word from here, and see the password)
    eprintln!("reading the new password from standard input, one line to its end (to type it unseen: docker exec -it)");
    piped(stdin.lock())
}

/// One line, without its end.
fn piped(input: impl Read) -> Result<String, String> {
    // (longer than any password the server takes, so a cut one is refused for its length)
    let mut bytes = Vec::new();
    input.take(8192).read_to_end(&mut bytes).map_err(|e| format!("cannot read the password: {e}"))?;
    let text = String::from_utf8(bytes).map_err(|_| "the password is not UTF-8 text. Nothing was changed")?;
    if text.is_empty() {
        return Err(
            "no password came in on standard input: run it with a terminal (docker exec -it) or send it in (docker exec -i). Nothing was changed".into()
        );
    }
    // (Windows PowerShell may put a mark in front of what it sends)
    typed(text.strip_prefix('\u{feff}').unwrap_or(&text))
}

/// A line as a password: only what could be typed at a sign-in.
fn typed(line: &str) -> Result<String, String> {
    let line = line.strip_suffix('\n').map_or(line, |line| line.strip_suffix('\r').unwrap_or(line));
    if line.chars().any(char::is_control) {
        return Err("a password is one line, without control characters (an arrow key makes some). Nothing was changed".into());
    }
    Ok(line.to_string())
}

#[cfg(unix)]
mod terminal {
    use std::io::{BufRead, Write};

    pub fn ask_twice() -> Result<String, String> {
        unseen(libc::STDIN_FILENO, || {
            let first = ask("New password: ")?;
            let second = ask("The same again: ")?;
            if first == second { Ok(first) } else { Err("the two are not the same. Nothing was changed".into()) }
        })?
    }

    fn ask(prompt: &str) -> Result<String, String> {
        let mut screen = std::io::stderr();
        let _ = write!(screen, "{prompt}").and_then(|()| screen.flush());
        let mut line = String::new();
        let read = std::io::stdin().lock().read_line(&mut line);
        // (the Enter was not shown either)
        let _ = writeln!(screen);
        match read {
            Ok(0) => Err("no password was typed. Nothing was changed".into()),
            Ok(_) => super::typed(&line),
            Err(e) => Err(format!("cannot read the password: {e}")),
        }
    }

    /// Runs `f` while the terminal `fd` does not show what is typed; then it is as it was.
    pub fn unseen<T>(fd: libc::c_int, f: impl FnOnce() -> T) -> Result<T, String> {
        struct Restore(libc::c_int, libc::termios);
        impl Drop for Restore {
            fn drop(&mut self) {
                // SAFETY: tcsetattr(3) reads the settings tcgetattr filled in.
                #[allow(unsafe_code)]
                unsafe {
                    libc::tcsetattr(self.0, libc::TCSAFLUSH, &self.1);
                }
            }
        }
        let failed = || format!("cannot keep the terminal from showing the password: {}; send it in instead (docker exec -i)", std::io::Error::last_os_error());
        // SAFETY: a termios is plain numbers, for which zeros will do until tcgetattr(3) has filled it in.
        #[allow(unsafe_code)]
        let before = unsafe {
            let mut now: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut now) != 0 {
                return Err(failed());
            }
            now
        };
        let mut quiet = before;
        quiet.c_lflag &= !(libc::ECHO | libc::ECHONL);
        let _restore = Restore(fd, before);
        // SAFETY: as above. What was typed before, and so was shown, is dropped (TCSAFLUSH).
        #[allow(unsafe_code)]
        if unsafe { libc::tcsetattr(fd, libc::TCSAFLUSH, &quiet) } != 0 {
            return Err(failed());
        }
        Ok(f())
    }

    #[cfg(test)]
    mod tests {
        #[test]
        #[allow(unsafe_code)]
        fn what_is_typed_is_not_shown_and_the_terminal_is_as_it_was() {
            let (mut master, mut slave) = (0, 0);
            // SAFETY: openpty(3) writes the two descriptors; the rest may be null.
            assert_eq!(unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) }, 0);
            let shows = || {
                // SAFETY: as in `unseen`.
                unsafe {
                    let mut now: libc::termios = std::mem::zeroed();
                    assert_eq!(libc::tcgetattr(slave, &mut now), 0);
                    now.c_lflag & libc::ECHO != 0
                }
            };
            assert!(shows());
            assert_eq!(super::unseen(slave, shows), Ok(false));
            assert!(shows());
            // SAFETY: both are this test's own.
            unsafe {
                libc::close(master);
                libc::close(slave);
            }
            assert!(super::unseen(-1, || ()).is_err(), "no terminal: nobody is asked where it would show");
        }
    }
}

#[cfg(not(unix))]
mod terminal {
    pub fn ask_twice() -> Result<String, String> {
        Err("a password typed here would be shown: send it in on standard input instead. Nothing was changed".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::path::PathBuf;

    /// A data folder with a new database, on which a server with `key` ran once: root is its admin.
    struct Folder {
        path: PathBuf,
        key: &'static str,
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    impl Folder {
        fn new(key: &'static str) -> Folder {
            let folder = Folder { path: std::env::temp_dir().join(format!("sonus-password-{}", crate::id::random_hex(8).unwrap())), key };
            std::fs::create_dir_all(&folder.path).unwrap();
            crate::schema::create(&folder.path.join("navidrome.db"), "/music").unwrap();
            assert!(store::create_first_admin(&folder.db(), &Keys::new(key), "root", "toor").unwrap());
            folder.sql("INSERT INTO property (id, value) VALUES ('JWTSecret', ?1)", &Keys::new(key).seal(b"secret").unwrap());
            if !key.is_empty() {
                folder.sql("INSERT INTO property (id, value) VALUES ('PasswordsEncryptedKey', ?1)", &key_sum(key));
            }
            folder
        }

        fn db(&self) -> std::sync::Arc<Db> {
            Db::open(&self.path.join("navidrome.db")).unwrap()
        }

        fn sql(&self, sql: &str, value: &str) {
            Connection::open(self.path.join("navidrome.db")).unwrap().execute(sql, [value]).unwrap();
        }

        fn root(&self) -> store::User {
            store::find_user(&self.db(), &Keys::new(self.key), "root").unwrap().unwrap()
        }

        fn run(&self, args: &str, vars: &[(&str, &str)], password: &str) -> Result<String, String> {
            let var = |name: &str| match vars.iter().find(|(known, _)| *known == name) {
                Some((_, value)) => Some(value.to_string()),
                None => match name {
                    "ND_DATAFOLDER" => Some(self.path.to_string_lossy().into_owned()),
                    "ND_PASSWORDENCRYPTIONKEY" => Some(self.key.to_string()),
                    _ => None,
                },
            };
            run_with(args.split_whitespace().map(OsString::from).collect(), &var, || Ok(password.to_string()))
        }
    }

    #[test]
    fn arguments() {
        let read = |text: &str| read(text.split_whitespace().map(OsString::from).collect());
        let asked = |username: &str, reset_two_factor: bool, rest: &[&str]| {
            Ok(Some(Asked { username: username.into(), reset_two_factor, rest: rest.iter().map(OsString::from).collect() }))
        };
        assert_eq!(read("root"), asked("root", false, &[]));
        assert_eq!(read("--reset-two-factor root --datafolder /data -c=/a.toml"), read("root --datafolder /data -c=/a.toml --reset-two-factor"));
        assert_eq!(read("root --datafolder /data"), asked("root", false, &["--datafolder", "/data"]));
        assert_eq!(read("--reset-two-factor -- -dash"), asked("-dash", true, &[]));
        assert_eq!(read("root --help"), Ok(None));
        assert!(read("").unwrap_err().starts_with("usage:"));
        assert!(read("root --reset").unwrap_err().contains("no such option: --reset"));
        let twice = read("root the-password-itself").unwrap_err();
        assert!(twice.contains("never an argument") && !twice.contains("the-password-itself"), "{twice}");
    }

    #[test]
    fn a_password_is_one_line() {
        for (sent, password) in
            [("sesame\n", "sesame"), ("sesame\r\n", "sesame"), (" pässword 密码 ", " pässword 密码 "), ("\u{feff}sesame\n", "sesame"), ("\n", "")]
        {
            assert_eq!(piped(sent.as_bytes()).as_deref(), Ok(password), "{sent:?}");
        }
        for bad in [&b""[..], b"sesame\nsesame\n", b"ses\x1b[Dame\n", b"s\xe9same\n", b"sesame\n\n"] {
            assert!(piped(bad).unwrap_err().contains("password"), "{bad:?}");
        }
        assert!(piped("x".repeat(9000).as_bytes()).unwrap().len() > 1024, "for the server's own limit to refuse");
    }

    #[test]
    fn the_password_is_changed_as_an_admin_changes_it() {
        for key in ["", "a key of the owner's"] {
            let folder = Folder::new(key);
            let (db, keys) = (folder.db(), Keys::new(key));
            folder.sql("INSERT INTO user (id, user_name, password, is_admin, created_at, updated_at) SELECT 'id-other', ?1, password, 0, created_at, updated_at FROM user", "other");
            let root = folder.root();
            store::create_app_password(&db, &keys, &root.id, "phone", store::Kind::Typed).unwrap();
            // (the server is running: `db` stays open)
            for (mode, password) in [("on", "one"), ("off", "two")] {
                let said = folder.run("ROOT", &[("SONUS_NAVIDROME", mode), ("ND_SONUS_TWOFACTOR", "optional")], password).unwrap();
                assert!(said.starts_with("ROOT has the new password.") && !said.contains(password), "{said}");
                assert_eq!(folder.root().password.as_deref(), Some(password.as_bytes()));
            }
            assert_eq!(folder.root().token_epoch, root.token_epoch + 2, "the sessions from before each ended");
            assert_eq!(store::app_passwords(&db, &root.id).unwrap().len(), 1);
            // the admin's own way writes the same columns, in the same form
            for _ in 0..2 {
                users::reset_user_password(&db, &keys, "id-other", &root.id, "two").unwrap();
            }
            let row = |id: &str| {
                let (sealed, updated, epoch) = db
                    .read_blocking(|conn| {
                        conn.query_row("SELECT password, updated_at, token_epoch FROM user WHERE id = ?1 AND updated_at > created_at", [id], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
                        })
                    })
                    .unwrap();
                (keys.open(&sealed).unwrap(), gotime::stored_to_json(&updated).is_some(), epoch)
            };
            assert_eq!(row(&root.id), row("id-other"));
        }
    }

    #[test]
    fn what_is_refused_changes_nothing() {
        let folder = Folder::new("the server's key");
        let before = folder.root();
        let never = |args: &str, vars: &[(&str, &str)]| folder.run(args, vars, "new").unwrap_err();
        let nobody = never("nobody", &[]);
        assert_eq!(nobody, "no user named nobody");
        assert!(never("root", &[("ND_PASSWORDENCRYPTIONKEY", "another key")]).contains("is not the one"));
        assert!(never("root", &[("ND_PASSWORDENCRYPTIONKEY", "")]).contains("is not the one"));
        assert!(never("root", &[("ND_DATAFOLDER", "/nowhere/at/all")]).contains("cannot open"));
        assert!(folder.run("root", &[], "").unwrap_err().contains("Password is required"));
        assert!(folder.run("root", &[], &"x".repeat(1025)).unwrap_err().contains("at most 1024 bytes"));
        assert_eq!(folder.root(), before);
        // nobody is asked for a password that could not be set
        let var = |name: &str| (name == "ND_DATAFOLDER").then(|| folder.path.to_string_lossy().into_owned());
        assert!(run_with(vec!["root".into()], &var, || panic!("asked")).unwrap_err().contains("is not the one"));

        // the key was set after the last start: the others are sealed with the built-in one until the next
        let unsealed = Folder::new("");
        assert!(unsealed.run("root", &[("ND_PASSWORDENCRYPTIONKEY", "a new key")], "new").unwrap_err().contains("start it once"));
        // the key was taken away and the server started: its session secret is new, the passwords are not
        unsealed.sql("INSERT INTO property (id, value) VALUES ('PasswordsEncryptedKey', ?1)", &key_sum("an old key"));
        assert!(unsealed.run("root", &[], "new").unwrap_err().contains("is not the one"));
        unsealed.sql("DELETE FROM property WHERE id IN ('PasswordsEncryptedKey', ?1)", "JWTSecret");
        assert!(unsealed.run("root", &[], "new").unwrap_err().contains("not finished starting"));
        assert_eq!(unsealed.root().password.as_deref(), Some(&b"toor"[..]));
    }

    #[test]
    fn navidromes_note_of_the_key() {
        // sha256(sha256("abc")), as `printf abc | openssl dgst -sha256 -binary | openssl dgst -sha256` says it
        assert_eq!(key_sum("abc"), "4f8b42c22dd3729b519ba6f68d2da7cc5b2d606d05daed5ad5128cc03e6c6358");
    }

    #[test]
    fn two_step_verification_goes_only_when_asked() {
        let folder = Folder::new("");
        let root = folder.root();
        let run = |args: &str, policy: &str| folder.run(args, &[("ND_SONUS_TWOFACTOR", policy)], "new").unwrap();
        let set_up = || {
            store::prepare(&folder.db()).unwrap();
            folder.sql("INSERT OR REPLACE INTO sonus_two_factor (user_id, secret, confirmed_at) VALUES (?1, 'sealed', 'now')", &root.id);
        };
        assert!(run("root", "required").contains("enrolment-code makes one"));
        assert!(!run("root", "optional").contains("two-step"));
        set_up();
        assert!(run("root", "required").contains("add --reset-two-factor"));
        assert!(run("root", "optional").contains("add --reset-two-factor"));
        assert!(!run("root", "off").contains("two-step"));
        assert!(store::is_set_up(&folder.db(), &root.id).unwrap());

        let said = run("root --reset-two-factor", "required");
        assert!(!store::is_set_up(&folder.db(), &root.id).unwrap());
        let code = said.split_once("Enrolment code: ").unwrap().1.lines().next().unwrap();
        assert!(store::enrolment_code_matches(&folder.db(), &root.id, code, Utc::now()).unwrap(), "{said}");
        set_up();
        let said = run("root --reset-two-factor", "optional");
        assert!(said.contains("was removed") && !said.contains("code:"), "{said}");
        assert!(!store::is_set_up(&folder.db(), &root.id).unwrap());
        assert_eq!(folder.root().password.as_deref(), Some(&b"new"[..]));
    }
}
