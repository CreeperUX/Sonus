//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! `sonus-server artwork-refresh`: has covers looked for again (Navidrome's `artwork refresh` and `artwork reprocess`). It
//! only writes into the database beside the running server, whose worker does the rest: Navidrome's while it runs, else this
//! server's own (worker.rs). Whoever can run it can write the database anyway, so it asks for no credentials.

use std::ffi::OsString;

use rusqlite::{Connection, params};

use super::{Kind, notes, queue, store, worker};
use crate::config::{Config, RealFiles, Sources, flags};
use crate::db::{self, Db};
use crate::gotime;

/// The subcommand's name, the first argument.
pub const COMMAND: &str = "artwork-refresh";

const USAGE: &str = "usage: sonus-server artwork-refresh <cover id>...\n\
                     \x20      sonus-server artwork-refresh --none|--all [--kind ar|al|pl] [--dry-run]\n\
                     \x20 Has covers looked for again, by the running server, in its own time.\n\
                     \x20 <cover id>  ar-, al-, pl- or mf- and the item's id, as covers are asked for: what is known of it is forgotten\n\
                     \x20 --none      every item noted as having no picture (an artist Deezer did not know)\n\
                     \x20 --all       every item; what is shown stays until something else is found (playlists' covers made of\n\
                     \x20             their albums' are drawn anew, so every client loads those again)\n\
                     \x20 --kind      only artists, albums or playlists\n\
                     \x20 --dry-run   only says how many";

/// Which items.
#[derive(Debug, PartialEq)]
enum Which {
    These(Vec<(Kind, String)>),
    Without(Vec<Kind>),
    All(Vec<Kind>),
}

/// `al-<id>`, also with a picture's hash behind it, as clients have it.
fn item(text: &str) -> Option<(Kind, String)> {
    let (kind, id) = text.split_once('-')?;
    let kind = Kind::of(kind).filter(|kind| *kind != Kind::Radio)?;
    let id = id.rsplit_once('_').filter(|(_, hash)| store::is_hash(hash)).map_or(id, |(id, _)| id);
    (!id.is_empty()).then(|| (kind, id.to_string()))
}

/// The arguments: which items, whether only to count them, and what is the server's own to read.
fn read(args: Vec<OsString>) -> Result<Option<(Which, bool, Vec<OsString>)>, String> {
    let (mut items, mut without, mut all, mut kinds, mut dry, mut rest) = (Vec::new(), false, false, Vec::new(), false, Vec::new());
    let mut args = flags::spread(args, &["kind"]).into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--none") => without = true,
            Some("--all") => all = true,
            Some("--dry-run") => dry = true,
            Some("--help" | "-h") => return Ok(None),
            Some("--kind") => {
                let kind = args.next().and_then(|kind| Kind::of(kind.to_str()?)).filter(|kind| ![Kind::Radio, Kind::Song].contains(kind));
                kinds.push(kind.ok_or("--kind takes ar, al or pl")?);
            }
            Some(text) if !text.starts_with('-') => items.push(item(text).ok_or_else(|| format!("not a cover's id: {text}\n{USAGE}"))?),
            // (an option nobody knows must not pass for "do it all the same")
            _ => rest.extend(flags::own(&arg, &mut args).ok_or_else(|| format!("no such option: {}\n{USAGE}", arg.to_string_lossy()))?),
        }
    }
    if kinds.is_empty() {
        // artists first, who take the longest
        kinds = vec![Kind::Artist, Kind::Album, Kind::Playlist];
    }
    let which = match (items.is_empty(), without, all) {
        (false, false, false) => Which::These(items),
        (true, true, false) => Which::Without(kinds),
        (true, false, true) => Which::All(kinds),
        _ => return Err(USAGE.into()),
    };
    Ok(Some((which, dry, rest)))
}

/// Queues the items; how many. Every kind is taken when the settings the covers were found by are now `settings`.
fn queue_again(conn: &Connection, which: &Which, dry: bool, settings: &str) -> rusqlite::Result<Result<usize, String>> {
    let (kinds, only_without) = match which {
        Which::These(items) => {
            for (kind, id) in items {
                if !conn.prepare_cached(&format!("SELECT 1 FROM {} WHERE id = ?1", kind.table()))?.exists([id])? {
                    return Ok(Err(format!("there is no {} {id}", kind.table().replace("media_file", "song"))));
                }
            }
            if !dry {
                for (kind, id) in items {
                    notes::forget(conn, *kind, id)?;
                    queue::start_over(conn, *kind, id, queue::BUMP)?;
                }
            }
            return Ok(Ok(items.len()));
        }
        Which::Without(kinds) => (kinds, true),
        Which::All(kinds) => (kinds, false),
    };
    let mut count = 0;
    for kind in kinds {
        let from = "FROM item_artwork WHERE item_kind = ?1 AND image_type = 'primary' AND (NOT ?2 OR hash = '')";
        count += if dry {
            conn.query_row(&format!("SELECT count(*) {from}"), params![kind.prefix(), only_without], |r| r.get::<_, i64>(0))? as usize
        } else {
            let sql = format!(
                "INSERT INTO artwork_queue (item_kind, item_id, image_type, priority, attempts, retry_at, enqueued_at) \
                 SELECT item_kind, item_id, image_type, ?3, 0, ?4, ?4 {from} ON CONFLICT (item_kind, item_id, image_type) DO NOTHING"
            );
            conn.execute(&sql, params![kind.prefix(), only_without, queue::BACKFILL, gotime::now_local()])?
        };
    }
    if !dry && !only_without && kinds.len() == 3 {
        worker::apply_settings(conn, settings)?;
    }
    Ok(Ok(count))
}

/// Runs the subcommand with the arguments after its name. Ok: what to print. Err: why nothing was done.
pub fn run(args: Vec<OsString>, var: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    let Some((which, dry, rest)) = read(args)? else { return Ok(USAGE.into()) };
    let shared = Config::load(Sources { var, args: rest, files: &RealFiles })?.shared;
    let db = Db::open(&db::locate(&shared.data_folder, &shared.db_path)?)?;
    db.read_blocking(|conn| Ok(db::check_sqlite(conn).and_then(|()| db::check_tables(conn)))).map_err(|e| e.to_string())??;
    let count = db.write_blocking(|tx| queue_again(tx, &which, dry, &shared.library.artwork_settings)).map_err(|e| e.to_string())??;
    Ok(match dry {
        true => format!("{count} covers would be looked for again"),
        false => format!("{count} covers are looked for again: a few seconds for files, about a second for each artist"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Vec<OsString> {
        text.split_whitespace().map(OsString::from).collect()
    }

    #[test]
    fn which_covers() {
        let these = |text: &str| read(args(text)).map(|read| read.map(|(which, dry, _)| (which, dry)));
        let album = (Kind::Album, "7sUNA4P7FqEWNSryFglgb4".to_string());
        assert_eq!(these("al-7sUNA4P7FqEWNSryFglgb4_9046b47ac73f2574"), Ok(Some((Which::These(vec![album.clone()]), false))));
        assert_eq!(these("al-7sUNA4P7FqEWNSryFglgb4 pl-a_b"), Ok(Some((Which::These(vec![album, (Kind::Playlist, "a_b".into())]), false))));
        assert_eq!(these("--none --kind ar --dry-run"), Ok(Some((Which::Without(vec![Kind::Artist]), true))));
        assert_eq!(these("--all"), Ok(Some((Which::All(vec![Kind::Artist, Kind::Album, Kind::Playlist]), false))));
        assert_eq!(these("--all --kind=ar"), Ok(Some((Which::All(vec![Kind::Artist]), false))));
        assert_eq!(read(args("--datafolder /data al-1")).unwrap().unwrap().2, args("--datafolder /data"));
        assert_eq!(these("--help"), Ok(None));
        for bad in [
            "",
            "--none --all",
            "--all al-1",
            "al-",
            "xx-1",
            "ra-1",
            "dc-1:1",
            "1",
            "--all --kind mf",
            "--all --kind",
            "--all --dryrun",
            "--all --dry-run=true",
            "--all -dry-run",
        ] {
            assert!(these(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn covers_are_queued_and_only_the_named_ones_forgotten() {
        let file = std::env::temp_dir().join(format!("sonus-refresh-{}.db", crate::id::random_hex(8).unwrap()));
        crate::schema::create(&file, "/music").unwrap();
        let conn = Connection::open(&file).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF; INSERT INTO album (id, name) VALUES ('1', 'One'), ('2', 'Two'); INSERT INTO artist (id, name) VALUES ('a', 'A');
             INSERT INTO item_artwork (item_kind, item_id, hash) VALUES ('al', '1', '33401af5b95c979a'), ('al', '2', ''), ('ar', 'a', '');",
        )
        .unwrap();
        let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        let again = |text: &str| {
            let (which, dry, _) = read(args(text)).unwrap().unwrap();
            queue_again(&conn, &which, dry, "now").unwrap()
        };
        assert_eq!(again("--all --dry-run"), Ok(3));
        assert_eq!(count("SELECT count(*) FROM artwork_queue"), 0);
        assert_eq!(again("--none --kind al"), Ok(1));
        assert_eq!(count("SELECT count(*) FROM artwork_queue WHERE item_id = '2' AND priority = 10"), 1);
        assert_eq!(count("SELECT count(*) FROM property WHERE id = 'ArtConfFingerprint'"), 0);
        assert_eq!(again("--all"), Ok(2), "one is queued already");
        assert_eq!(count("SELECT count(*) FROM property WHERE id = 'ArtConfFingerprint' AND value = 'now'"), 1);
        assert_eq!(count("SELECT count(*) FROM item_artwork"), 3, "what is shown stays");
        assert_eq!(again("al-1"), Ok(1));
        assert_eq!(count("SELECT count(*) FROM artwork_queue WHERE item_id = '1' AND priority = 100"), 1);
        assert_eq!(count("SELECT count(*) FROM item_artwork WHERE item_id = '1'"), 0);
        assert_eq!(again("al-2 al-3"), Err("there is no album 3".into()));
        assert_eq!(count("SELECT count(*) FROM item_artwork WHERE item_id = '2'"), 1, "all of them or none");
        drop(conn);
        std::fs::remove_file(file).unwrap();
    }
}
