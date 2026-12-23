//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! What is known of the covers (`persistence/artwork_repository.go`): each item's picture and where it came from
//! (`item_artwork`), and each picture's kind and size, once however many items share it (`artwork`).

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};

use super::Kind;
use crate::gotime;

/// What an attempt found of an item. An empty hash: there is no picture.
#[derive(Debug, Default)]
pub struct Note<'a> {
    pub hash: &'a str,
    pub source: &'a str,
    /// The file it is, or is in, and that file's time (nanoseconds since 1970).
    pub path: &'a str,
    pub mtime: i64,
    /// The way there ([`super::Trace::encode`]).
    pub trace: &'a str,
}

/// `PutItemArtwork`: an item's note, in place of the one before.
pub fn put(conn: &Connection, kind: Kind, id: &str, note: &Note) -> rusqlite::Result<()> {
    let now = gotime::now_local();
    let sql = "INSERT INTO item_artwork (item_kind, item_id, image_type, hash, source, source_path, ref_mtime, attempted_at, updated_at, trace, last_failure) \
               VALUES (?1, ?2, 'primary', ?3, ?4, ?5, ?6, ?7, ?7, ?8, '') \
               ON CONFLICT (item_kind, item_id, image_type) DO UPDATE SET hash = excluded.hash, source = excluded.source, source_path = excluded.source_path, \
               ref_mtime = excluded.ref_mtime, trace = excluded.trace, last_failure = excluded.last_failure, attempted_at = excluded.attempted_at, \
               updated_at = excluded.updated_at";
    conn.prepare_cached(sql)?.execute(params![kind.prefix(), id, note.hash, note.source, note.path, note.mtime, now, note.trace])?;
    Ok(())
}

/// A picture's kind and size, as `artwork` has them.
#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    pub mime: String,
    pub width: u32,
    pub height: u32,
}

/// `GetImage`.
pub fn known(conn: &Connection, hash: &str) -> rusqlite::Result<Option<Known>> {
    let sql = "SELECT mime, width, height FROM artwork WHERE hash = ?1";
    conn.prepare_cached(sql)?.query_row([hash], |r| Ok(Known { mime: r.get(0)?, width: r.get(1)?, height: r.get(2)? })).optional()
}

/// `PutImage`: a picture's row. Its `created_at` is when it was last found, which spares it from [`orphans`]. What Navidrome
/// noted of its colours stays; nothing of the kind is noted here.
pub fn put_picture(conn: &Connection, hash: &str, picture: &Known, bytes: usize) -> rusqlite::Result<()> {
    let sql = "INSERT INTO artwork (hash, mime, width, height, size_bytes, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
               ON CONFLICT (hash) DO UPDATE SET mime = excluded.mime, width = excluded.width, height = excluded.height, \
               size_bytes = excluded.size_bytes, created_at = excluded.created_at";
    conn.prepare_cached(sql)?.execute(params![hash, picture.mime, picture.width, picture.height, bytes as i64, gotime::now_local()])?;
    Ok(())
}

/// `hasResolvedArtwork`: whether an item has a picture.
pub fn has_picture(conn: &Connection, kind: Kind, id: &str) -> rusqlite::Result<bool> {
    let sql = "SELECT 1 FROM item_artwork WHERE item_kind = ?1 AND item_id = ?2 AND image_type = 'primary' AND hash <> ''";
    conn.prepare_cached(sql)?.exists([kind.prefix(), id])
}

/// `PutLastFailure`: why an item was given up, on the note it has, if any.
pub fn put_last_failure(conn: &Connection, kind: Kind, id: &str, trace: &str) -> rusqlite::Result<()> {
    let sql = "UPDATE item_artwork SET last_failure = ?3 WHERE item_kind = ?1 AND item_id = ?2 AND image_type = 'primary'";
    conn.prepare_cached(sql)?.execute([kind.prefix(), id, trace])?;
    Ok(())
}

/// `DeleteForItems` of one: nothing is noted of it any more.
pub fn forget(conn: &Connection, kind: Kind, id: &str) -> rusqlite::Result<usize> {
    conn.prepare_cached("DELETE FROM item_artwork WHERE item_kind = ?1 AND item_id = ?2")?.execute([kind.prefix(), id])
}

/// `purgeDangling`: the rows of `table` (`item_artwork`, `artwork_queue`) whose item is gone.
pub fn purge_dangling(conn: &Connection, table: &str) -> rusqlite::Result<usize> {
    let mut purged = 0;
    for kind in Kind::ALL {
        let sql = format!("DELETE FROM {table} WHERE item_kind = ?1 AND item_id NOT IN (SELECT id FROM {})", kind.table());
        purged += conn.execute(&sql, [kind.prefix()])?;
    }
    Ok(purged)
}

/// `PurgeOrphans`: forgets the pictures no item has, last found before `before`.
pub fn purge_orphans(conn: &Connection, before: DateTime<Utc>) -> rusqlite::Result<usize> {
    let sql = "SELECT hash, CAST(created_at AS TEXT) FROM artwork WHERE hash NOT IN (SELECT hash FROM item_artwork WHERE hash <> '')";
    let orphans: Vec<(String, String)> = conn.prepare(sql)?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut purged = 0;
    // (a time that cannot be read is not old enough)
    for (hash, _) in orphans.iter().filter(|(_, at)| gotime::parse(at).is_some_and(|at| at < before)) {
        purged += conn.prepare_cached("DELETE FROM artwork WHERE hash = ?1")?.execute([hash])?;
    }
    Ok(purged)
}

/// `GetMimeByHash`: every picture that is known.
pub fn mimes(conn: &Connection) -> rusqlite::Result<HashMap<String, String>> {
    conn.prepare("SELECT hash, mime FROM artwork")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
}
