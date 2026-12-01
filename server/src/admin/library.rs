//! The single media library (`GET/PATCH /sonus/v1/library`, the roadmap's decision 4: one library, renamed only) and
//! the missing files' list (`GET /sonus/v1/missing`; deleting them is `maintenance.rs`).
//!
//! Writes to Navidrome's `library` table as its `libraryRepository` does for a name: the name and `updated_at`
//! (`gotime::now_local`, Go's `time.Now()` text); Navidrome's own cache of libraries keeps paths only
//! (`persistence/library_repository.go`), so it reads the new name at once.
//!
//! Ported in part from Navidrome (GPL-3.0), © the Navidrome authors (`persistence/library_repository.go`,
//! `persistence/mediafile_repository.go`).

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::Fault;
use super::query::{Order, Page, like_contains};
use crate::db::Db;
use crate::gotime;

const MAX_NAME_CHARS: usize = 255;

/// A time Navidrome stored, for JSON: RFC 3339, null when empty or Go's zero time (never).
pub fn time_json(raw: Option<String>) -> Value {
    match raw.filter(|s| !s.is_empty() && !s.starts_with("0001-01-01") && !s.starts_with("0000-")) {
        Some(text) => json!(gotime::stored_to_json(&text).unwrap_or(text)),
        None => Value::Null,
    }
}

/// The library's row as the admin pages show it.
fn library_json(conn: &Connection) -> rusqlite::Result<Option<Value>> {
    conn.query_row(
        "SELECT id, name, path, total_songs, total_albums, total_artists, total_folders, total_files, total_missing_files, \
                total_size, total_duration, last_scan_at, last_scan_started_at, full_scan_in_progress, updated_at \
         FROM library ORDER BY id LIMIT 1",
        [],
        |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "name": r.get::<_, String>(1)?,
                "path": r.get::<_, String>(2)?,
                "totalSongs": r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                "totalAlbums": r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                "totalArtists": r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                "totalFolders": r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                "totalFiles": r.get::<_, Option<i64>>(7)?.unwrap_or(0),
                "totalMissingFiles": r.get::<_, Option<i64>>(8)?.unwrap_or(0),
                "totalSize": r.get::<_, Option<i64>>(9)?.unwrap_or(0),
                "totalDuration": r.get::<_, Option<f64>>(10)?.unwrap_or(0.0),
                "lastScanAt": time_json(r.get(11)?),
                "lastScanStartedAt": time_json(r.get(12)?),
                "fullScanInProgress": r.get::<_, Option<bool>>(13)?.unwrap_or(false),
                "updatedAt": time_json(r.get(14)?),
            }))
        },
    )
    .optional()
}

pub fn get_library(db: &Db) -> Result<Value, Fault> {
    db.read_blocking(library_json)?.ok_or(Fault::NotFound("Library not found"))
}

/// The numbers the `libraryUpdated` event carries (§5.1).
pub fn library_update_json(db: &Db) -> Result<Value, Fault> {
    let found = db.read_blocking(|conn| {
        conn.query_row("SELECT total_songs, total_albums, total_artists, total_missing_files, updated_at FROM library ORDER BY id LIMIT 1", [], |r| {
            Ok(json!({
                "totalSongs": r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                "totalAlbums": r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                "totalArtists": r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                "totalMissingFiles": r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                "updatedAt": time_json(r.get(4)?),
            }))
        })
        .optional()
    })?;
    found.ok_or(Fault::NotFound("Library not found"))
}

/// The library's id (the single one), for scan targets.
pub fn library_id(db: &Db) -> Result<Option<i64>, Fault> {
    Ok(db.read_blocking(|conn| conn.query_row("SELECT id FROM library ORDER BY id LIMIT 1", [], |r| r.get(0)).optional())?)
}

/// The acting admin, read again inside the write: one demoted or deleted while the request ran writes nothing.
pub fn actor_still_admin(conn: &Connection, actor_id: &str) -> rusqlite::Result<bool> {
    Ok(conn.query_row("SELECT is_admin FROM user WHERE id = ?1", [actor_id], |r| r.get::<_, bool>(0)).optional()?.unwrap_or(false))
}

/// Renames the library: the name as sent (as Go stores it: not empty or blank, no control characters, unique as the
/// table's constraint wants it) and `updated_at`; its path never changes here.
pub fn rename_library(db: &Db, actor_id: &str, raw: &str) -> Result<Value, Fault> {
    let name = raw.to_string();
    if name.trim().is_empty() {
        return Err(Fault::Validation("name", "Name is required".into()));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(Fault::Validation("name", format!("Name must be at most {MAX_NAME_CHARS} characters")));
    }
    if name.chars().any(char::is_control) {
        return Err(Fault::Validation("name", "Name must not contain control characters".into()));
    }
    let now = gotime::now_local();

    enum Outcome {
        Renamed(Value),
        NotFound,
        Taken,
        NotAdmin,
    }

    let actor = actor_id.to_string();
    let outcome = db.write_blocking_if(
        move |tx| {
            if !actor_still_admin(tx, &actor)? {
                return Ok(Outcome::NotAdmin);
            }
            let Some(id): Option<i64> = tx.query_row("SELECT id FROM library ORDER BY id LIMIT 1", [], |r| r.get(0)).optional()? else {
                return Ok(Outcome::NotFound);
            };
            let taken: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM library WHERE name = ?1 AND id != ?2)", params![name, id], |r| r.get(0))?;
            if taken {
                return Ok(Outcome::Taken);
            }
            tx.execute("UPDATE library SET name = ?1, updated_at = ?2 WHERE id = ?3", params![name, now, id])?;
            Ok(Outcome::Renamed(library_json(tx)?.expect("the library renamed")))
        },
        |o| matches!(o, Outcome::Renamed(_)),
    )?;
    match outcome {
        Outcome::Renamed(library) => Ok(library),
        Outcome::NotFound => Err(Fault::NotFound("Library not found")),
        Outcome::Taken => Err(Fault::Conflict("conflict", "Another library has this name".into())),
        Outcome::NotAdmin => Err(Fault::Forbidden("forbidden", "Admin privileges required".into())),
    }
}

// ---------------------------------------------------------------- missing files

pub const MISSING_SORTS: &[(&str, &str)] = &[
    ("path", "path"),
    ("title", "title COLLATE NOCASE"),
    ("album", "album COLLATE NOCASE"),
    ("artist", "artist COLLATE NOCASE"),
    ("updatedAt", "updated_at"),
    ("size", "size"),
];

pub const DEFAULT_MISSING_SORT: &str = "path";

/// The songs whose files are gone (`media_file.missing = 1`), a page of them and how many there are.
pub fn list_missing(db: &Db, page: Page, sort_sql: &'static str, order: Order, q: Option<&str>) -> Result<(Vec<Value>, i64), Fault> {
    let pattern = q.map(like_contains);
    let filter =
        "missing = 1 AND (?1 IS NULL OR path LIKE ?1 ESCAPE '\\' OR title LIKE ?1 ESCAPE '\\' OR album LIKE ?1 ESCAPE '\\' OR artist LIKE ?1 ESCAPE '\\')";
    let found = db.read_blocking(|conn| {
        let total: i64 = conn.query_row(&format!("SELECT count(*) FROM media_file WHERE {filter}"), [&pattern], |r| r.get(0))?;
        // sort_sql and the order come from static tables (MISSING_SORTS, Order::sql), never from the request
        let sql = format!(
            "SELECT id, path, title, album, artist, size, duration, suffix, bit_rate, updated_at FROM media_file WHERE {filter} \
             ORDER BY {sort_sql} {}, id ASC LIMIT ?2 OFFSET ?3",
            order.sql()
        );
        let mut statement = conn.prepare(&sql)?;
        let rows = statement.query_map(params![pattern, page.limit, page.offset], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "path": r.get::<_, String>(1)?,
                "title": r.get::<_, String>(2)?,
                "album": r.get::<_, String>(3)?,
                "artist": r.get::<_, String>(4)?,
                "size": r.get::<_, i64>(5)?,
                "duration": r.get::<_, f64>(6)?,
                "suffix": r.get::<_, String>(7)?,
                "bitRate": r.get::<_, i64>(8)?,
                "updatedAt": time_json(r.get(9)?),
            }))
        })?;
        Ok((rows.collect::<rusqlite::Result<Vec<_>>>()?, total))
    })?;
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_times_read_as_rfc3339_and_never_as_null() {
        assert_eq!(time_json(None), Value::Null);
        assert_eq!(time_json(Some(String::new())), Value::Null);
        assert_eq!(time_json(Some("0001-01-01 00:00:00+00:00".into())), Value::Null);
        assert_eq!(time_json(Some("2026-11-24 21:01:53.5980136+01:00".into())), json!("2026-11-24T21:01:53.5980136+01:00"));
    }
}
