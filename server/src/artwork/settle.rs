//! `sonus-server artwork-settle`: has this server's worker (worker.rs) look for every cover of a copy of a database, and ends
//! when there is nothing left to do. For comparing it with Navidrome's (tools/contract/covers.mjs): nobody outside is asked,
//! and the pictures go into a folder of their own. A database a server has open is refused.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use super::store::Store;
use super::worker::{Setup, Worker};
use super::{Kind, queue};
use crate::config::{Config, RealFiles, Sources, flags};
use crate::db::{self, Db};

pub const COMMAND: &str = "artwork-settle";

const USAGE: &str = "usage: sonus-server artwork-settle --db <a copy of navidrome.db> --store <folder for the pictures>\n\
                     \x20 Looks for every cover of the copy nothing is noted of, songs' own ones too, and notes them in it.";

/// Runs the subcommand with the arguments after its name: what to print.
pub async fn run(args: Vec<OsString>, var: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    let (mut file, mut store, mut rest) = (None, None, Vec::new());
    let mut args = flags::spread(args, &["db", "store"]).into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--db") => file = args.next().map(PathBuf::from),
            Some("--store") => store = args.next().map(PathBuf::from),
            Some("--help" | "-h") => return Ok(USAGE.into()),
            _ => rest.extend(flags::own(&arg, &mut args).ok_or(USAGE)?),
        }
    }
    let (Some(file), Some(store)) = (file, store) else { return Err(USAGE.into()) };
    let shared = Config::load(Sources { var, args: rest, files: &RealFiles })?.shared;
    let own = db::locate(&shared.data_folder, &shared.db_path)?;
    let place = |file: &PathBuf| std::fs::canonicalize(file).map_err(|e| format!("{}: {e}", file.display()));
    if own.exists() && place(&own)? == place(&file)? {
        return Err(format!("{} is the server's own database: this is for a copy", file.display()));
    }
    // (another server's, too: these are there as long as one has it open)
    let beside = |suffix: &str| PathBuf::from(format!("{}{suffix}", file.display()));
    if let Some(open) = ["-wal", "-shm"].map(beside).into_iter().find(|file| file.exists()) {
        return Err(format!("{} is there: a server has this database open, and this is for a copy nobody uses", open.display()));
    }
    let db = Db::open(&file)?;
    db.read_blocking(|conn| Ok(db::check_sqlite(conn).and_then(|()| db::check_tables(conn)))).map_err(|e| e.to_string())??;
    let options = Arc::new(shared.library);
    let worker = Worker::new(Setup { db: db.clone(), options: options.clone(), store: Store::at(store), deezer: None, paused: Box::new(|| false) });
    let queued = worker.queue_missing()?;
    let songs = db.write_blocking(|tx| {
        if !options.enable_media_file_cover_art {
            return Ok(0); // no song shows a picture of its own
        }
        let mut songs = tx.prepare("SELECT id FROM media_file WHERE has_cover_art AND id NOT IN (SELECT item_id FROM item_artwork WHERE item_kind = 'mf')")?;
        let songs = songs.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        songs.iter().try_for_each(|id| queue::start_over(tx, Kind::Song, id, queue::SCAN))?;
        Ok(songs.len())
    });
    let songs = songs.map_err(|e| e.to_string())?;
    let done = worker.drain_all().await;
    let left: i64 = db.read_blocking(|conn| conn.query_row("SELECT count(*) FROM artwork_queue", [], |r| r.get(0))).map_err(|e| e.to_string())?;
    Ok(format!("{} queued, {done} looked for, {left} to be tried again", queued + songs))
}
