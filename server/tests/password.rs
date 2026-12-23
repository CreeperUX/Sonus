//! `sonus-server reset-password`, the program itself: the password comes in on standard input, what it says and how it
//! ends. (What it does to a database: src/password.rs.)

mod common;

use std::io::Write;
use std::process::{Command, Output, Stdio};

use common::database;
use sonus_server::auth::store;
use sonus_server::db::Db;
use sonus_server::secrets::Keys;

#[test]
fn a_password_comes_in_on_standard_input() {
    let dir = std::env::temp_dir().join(format!("sonus-password-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let keys = Keys::new("");
    let conn = database::create(&dir.join("navidrome.db"));
    database::add_user(&conn, &keys, "root", "toor");
    conn.execute("INSERT OR REPLACE INTO property (id, value) VALUES ('JWTSecret', ?1)", [keys.seal(b"secret").unwrap()]).unwrap();
    drop(conn);
    let run = |args: &[&str], sent: &str| -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sonus-server"))
            .arg("reset-password")
            .args(args)
            .env("ND_DATAFOLDER", &dir)
            .env_remove("ND_CONFIGFILE")
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // (one that was refused before it read anything may have closed it)
        let _ = child.stdin.take().unwrap().write_all(sent.as_bytes());
        child.wait_with_output().unwrap()
    };
    let password = || store::find_user(&Db::open(&dir.join("navidrome.db")).unwrap(), &keys, "root").unwrap().unwrap().password.unwrap();

    let done = run(&["Root"], "sesame\n");
    let (out, err) = (String::from_utf8_lossy(&done.stdout).into_owned(), String::from_utf8_lossy(&done.stderr).into_owned());
    assert!(done.status.success(), "{err}");
    assert!(out.starts_with("Root has the new password.") && !(out + &err).contains("sesame"));
    assert_eq!(password(), b"sesame");

    let nobody = run(&["nobody"], "other\n");
    assert_eq!(nobody.status.code(), Some(1));
    assert!(nobody.stdout.is_empty());
    assert_eq!(String::from_utf8_lossy(&nobody.stderr).trim(), "no user named nobody");
    assert_eq!(run(&["root"], "").status.code(), Some(1), "nothing came in");
    assert_eq!(password(), b"sesame");
    let help = run(&["--help"], "");
    assert!(help.status.success() && String::from_utf8_lossy(&help.stdout).starts_with("usage: sonus-server reset-password"));
    let _ = std::fs::remove_dir_all(&dir);
}
