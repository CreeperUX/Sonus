//! The admin's view of every playlist (`/sonus/v1/playlists`): list them across users (with the `.m3u` file a
//! playlist comes from and whether it syncs with it), change name, comment, `public`, `sync` and owner, export as
//! M3U8, delete. Smart playlists' rules are not edited here (later), nor are tracks: Sonus clients change those over
//! Subsonic (`library/writes.rs`).
//!
//! Writes to Navidrome's `playlist` table as its playlist service and repository do for an admin's REST update
//! (`core/playlists/rest_adapter.go`: `updatePlaylistEntity`): only `public`/`sync` changing is a partial write of
//! those columns that leaves `updated_at` alone (`applyFlagsOnly`, so covers stay cached); a name, comment or owner
//! changing is the repository's whole `Put` (every column written back, `updated_at` now, then `refreshCounters`),
//! as `library/writes.rs` writes it. `sync` only changes for a playlist with a file (`path`). A delete removes the
//! row (its tracks go with it: ON DELETE CASCADE) and an uploaded cover's file, never `annotation` or
//! `artwork_queue` rows (Go's GC tidies those).
//!
//! Ported in part from Navidrome (GPL-3.0), © the Navidrome authors (`core/playlists/rest_adapter.go`,
//! `core/playlists/playlists.go`, `persistence/playlist_repository.go`, `model/playlist.go` and
//! `model/mediafile.go` `ToM3U8`, `server/nativeapi/playlists.go` `handleExportPlaylist`, `model/image.go`,
//! `utils/str/content_disposition.go`).

use std::path::{Path, PathBuf};

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::{Value, json};
use tracing::warn;

use super::Fault;
use super::library::time_json;
use super::query::{Order, Page, like_contains};
use crate::db::Db;
use crate::gotime;

const MAX_NAME_CHARS: usize = 255;
const MAX_COMMENT_CHARS: usize = 4096;

pub const PLAYLIST_SORTS: &[(&str, &str)] = &[
    ("name", "pl.name COLLATE NOCASE"),
    ("ownerName", "u.user_name COLLATE NOCASE"),
    ("songCount", "pl.song_count"),
    ("duration", "pl.duration"),
    ("updatedAt", "pl.updated_at"),
    ("public", "pl.public"),
    ("sync", "pl.sync"),
];

pub const DEFAULT_PLAYLIST_SORT: &str = "pl.name COLLATE NOCASE";

const COLUMNS: &str = "pl.id, pl.name, pl.comment, pl.owner_id, coalesce(u.user_name, ''), pl.public, pl.song_count, pl.duration, pl.size, \
                       pl.path, pl.sync, CAST(pl.rules AS BLOB), pl.created_at, pl.updated_at";

/// What a playlist's `rules` are, as Navidrome reads them (`dbPlaylist.PostScan`, `criteria.UnmarshalJSON`,
/// `Playlist.IsSmartPlaylist`). Navidrome writes them as the bytes `json.Marshal` gives (a blob); older rows may hold
/// text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rules {
    /// None, empty, or JSON `null`: not a smart playlist.
    None,
    /// A top-level `all` or `any` with rules in it: a smart playlist.
    Smart,
    /// Something Navidrome cannot read (it fails to load the playlist).
    Unreadable,
}

pub fn rules_kind(raw: Option<&[u8]>) -> Rules {
    let Some(raw) = raw.filter(|r| !r.is_empty()) else { return Rules::None };
    match serde_json::from_slice::<Value>(raw) {
        Ok(Value::Null) => Rules::None,
        Ok(Value::Object(map)) => criteria_kind(&map),
        _ => Rules::Unreadable,
    }
}

/// `criteria.UnmarshalJSON`: Go's decoder matches field names without regard to case; `all` and `any` both present
/// (even as `[]` or `null`) is refused, and so is neither with an expression in it (`expressions` checks them as
/// `unmarshalConjunctionType` does); `refreshDelay` must be a duration (`utils.ParseDuration`); the other fields must
/// have their types. One difference: of two spellings of one name (`"all"` and `"ALL"` in one object) Go takes the
/// later in the text, this the one that sorts last (serde_json keeps an object's keys sorted). Go writes the rules it
/// parsed itself, with one spelling each, so only a row written by hand can tell.
fn criteria_kind(map: &serde_json::Map<String, Value>) -> Rules {
    let field = |name: &str| map.iter().filter(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value).next_back();
    let (all, any) = (field("all"), field("any"));
    if all.is_some() && any.is_some() {
        return Rules::Unreadable;
    }
    let list = |value: Option<&Value>| match value {
        None | Some(Value::Null) => Some(0),
        Some(value) => expressions(value),
    };
    let (Some(alls), Some(anys)) = (list(all), list(any)) else { return Rules::Unreadable };
    let texts_ok = ["sort", "order"].iter().all(|name| field(name).is_none_or(|v| v.is_string() || v.is_null()));
    let numbers_ok = ["limit", "limitPercent", "offset"].iter().all(|name| field(name).is_none_or(|v| v.is_i64() || v.is_null()));
    let delay_ok = match field("refreshDelay") {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => text.is_empty() || go_duration(text).is_some(),
        Some(_) => false,
    };
    if alls + anys == 0 || !texts_ok || !numbers_ok || !delay_ok { Rules::Unreadable } else { Rules::Smart }
}

/// Navidrome's criteria operators (`model/criteria/json.go` `unmarshalExpression`).
const OPERATORS: [&str; 17] = [
    "is",
    "isnot",
    "gt",
    "lt",
    "contains",
    "notcontains",
    "startswith",
    "endswith",
    "intherange",
    "before",
    "after",
    "inthelast",
    "notinthelast",
    "inplaylist",
    "notinplaylist",
    "ismissing",
    "ispresent",
];

/// `unmarshalConjunctionType`: a list of objects (a `null` among them is nothing), each key (any case) an operator
/// with an object (or `null`), or a nested `all`/`any` with a list like this one (or `null`). Some: how many
/// expressions; None: what Go refuses.
fn expressions(value: &Value) -> Option<usize> {
    let Value::Array(items) = value else { return None };
    let mut found = 0;
    for item in items {
        match item {
            Value::Null => {}
            Value::Object(map) => {
                for (key, value) in map {
                    let key = key.to_lowercase();
                    let fine = if OPERATORS.contains(&key.as_str()) {
                        value.is_object() || value.is_null()
                    } else if key == "all" || key == "any" {
                        value.is_null() || expressions(value).is_some()
                    } else {
                        false
                    };
                    if !fine {
                        return None;
                    }
                    found += 1;
                }
            }
            _ => return None,
        }
    }
    Some(found)
}

/// `utils.ParseDuration`: Go's `time.ParseDuration` with days (`d`) and weeks (`w`) too, not negative. Some: its
/// nanoseconds.
fn go_duration(text: &str) -> Option<f64> {
    // `-?\d+(?:\.\d+)?[dw]` → hours, as Go expands them
    let mut expanded = String::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let mut j = i + usize::from(bytes[i] == b'-');
        let digits = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > digits && j < bytes.len() && bytes[j] == b'.' && bytes.get(j + 1).is_some_and(u8::is_ascii_digit) {
            j += 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
        }
        if j > digits && j < bytes.len() && matches!(bytes[j], b'd' | b'w') {
            let value: f64 = text[start..j].parse().ok()?;
            let hours = value * if bytes[j] == b'w' { 24.0 * 7.0 } else { 24.0 };
            expanded.push_str(&format!("{hours}h"));
            i = j + 1;
        } else {
            let ch = text[start..].chars().next()?;
            expanded.push(ch);
            i = start + ch.len_utf8();
        }
    }
    // time.ParseDuration: [-+]?([0-9]*(\.[0-9]*)?[a-z]+)+, or "0"
    let (negative, rest) = match expanded.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, expanded.strip_prefix('+').unwrap_or(&expanded)),
    };
    if rest == "0" {
        return Some(0.0);
    }
    if rest.is_empty() {
        return None;
    }
    let mut total = 0f64;
    let mut rest = rest;
    while !rest.is_empty() {
        let number_end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let number = &rest[..number_end];
        if number.is_empty() || number == "." || number.matches('.').count() > 1 {
            return None;
        }
        let value: f64 = if number.starts_with('.') { format!("0{number}").parse().ok()? } else { number.trim_end_matches('.').parse().ok()? };
        rest = &rest[number_end..];
        let (unit, scale) = [("ns", 1e0), ("us", 1e3), ("µs", 1e3), ("μs", 1e3), ("ms", 1e6), ("s", 1e9), ("m", 6e10), ("h", 3.6e12)]
            .into_iter()
            .filter(|(unit, _)| rest.starts_with(unit))
            .max_by_key(|(unit, _)| unit.len())?;
        rest = &rest[unit.len()..];
        total += value * scale;
    }
    if negative && total > 0.0 { None } else { Some(total) }
}

const FROM: &str = "FROM playlist pl LEFT JOIN user u ON u.id = pl.owner_id";

fn playlist_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "name": r.get::<_, String>(1)?,
        "comment": r.get::<_, String>(2)?,
        "ownerId": r.get::<_, String>(3)?,
        "ownerName": r.get::<_, String>(4)?,
        "public": r.get::<_, bool>(5)?,
        "songCount": r.get::<_, i64>(6)?,
        "duration": r.get::<_, f64>(7)?,
        "size": r.get::<_, i64>(8)?,
        "path": r.get::<_, String>(9)?,
        "sync": r.get::<_, bool>(10)?,
        "isSmart": rules_kind(r.get::<_, Option<Vec<u8>>>(11)?.as_deref()) == Rules::Smart,
        "createdAt": time_json(r.get(12)?),
        "updatedAt": time_json(r.get(13)?),
    }))
}

/// Narrows the list.
#[derive(Debug, Default)]
pub struct PlaylistFilter {
    pub owner_id: Option<String>,
    /// Only those that sync with their file (true), or that do not (false).
    pub synced: Option<bool>,
}

pub fn list_playlists(db: &Db, filter: &PlaylistFilter, page: Page, sort_sql: &'static str, order: Order, q: Option<&str>) -> Result<(Vec<Value>, i64), Fault> {
    let mut conditions: Vec<&str> = vec!["1 = 1"];
    let mut args: Vec<SqlValue> = Vec::new();
    if let Some(owner) = &filter.owner_id {
        conditions.push("pl.owner_id = ?");
        args.push(owner.clone().into());
    }
    if let Some(synced) = filter.synced {
        conditions.push("pl.sync = ?");
        args.push(synced.into());
    }
    if let Some(q) = q {
        conditions.push("(pl.name LIKE ? ESCAPE '\\' OR pl.comment LIKE ? ESCAPE '\\' OR pl.path LIKE ? ESCAPE '\\' OR u.user_name LIKE ? ESCAPE '\\')");
        args.extend(std::iter::repeat_n(SqlValue::from(like_contains(q)), 4));
    }
    let filter = conditions.join(" AND ");
    let found = db.read_blocking(|conn| {
        let total: i64 = conn.query_row(&format!("SELECT count(*) {FROM} WHERE {filter}"), params_from_iter(args.iter()), |r| r.get(0))?;
        // sort_sql and the order come from static tables, never from the request
        let sql = format!("SELECT {COLUMNS} {FROM} WHERE {filter} ORDER BY {sort_sql} {}, pl.id ASC LIMIT ? OFFSET ?", order.sql());
        let mut all = args.clone();
        all.push(page.limit.into());
        all.push(page.offset.into());
        let mut statement = conn.prepare(&sql)?;
        let rows = statement.query_map(params_from_iter(all.iter()), playlist_json)?;
        Ok((rows.collect::<rusqlite::Result<Vec<_>>>()?, total))
    })?;
    Ok(found)
}

fn get_playlist(conn: &Connection, id: &str) -> rusqlite::Result<Option<Value>> {
    conn.query_row(&format!("SELECT {COLUMNS} {FROM} WHERE pl.id = ?1"), [id], playlist_json).optional()
}

/// What a request sent (Go's `sentFields`: a field the body did not name is not changed).
#[derive(Debug, Default, Clone)]
pub struct PlaylistChange {
    pub name: Option<String>,
    pub comment: Option<String>,
    pub public: Option<bool>,
    pub sync: Option<bool>,
    pub owner_id: Option<String>,
}

impl PlaylistChange {
    pub fn fields(&self) -> Vec<&'static str> {
        [
            ("name", self.name.is_some()),
            ("comment", self.comment.is_some()),
            ("public", self.public.is_some()),
            ("sync", self.sync.is_some()),
            ("ownerId", self.owner_id.is_some()),
        ]
        .into_iter()
        .filter_map(|(field, sent)| sent.then_some(field))
        .collect()
    }
}

/// A name or comment as sent (Go stores and compares them as they come: no trimming), checked.
fn check_text(field: &'static str, raw: &str, most: usize, lines: bool) -> Result<String, Fault> {
    let text = raw.to_string();
    if text.chars().count() > most {
        return Err(Fault::Validation(field, format!("{field} must be at most {most} characters")));
    }
    if text.chars().any(|c| c.is_control() && !(lines && matches!(c, '\n' | '\r' | '\t'))) {
        return Err(Fault::Validation(field, format!("{field} must not contain control characters")));
    }
    Ok(text)
}

/// The playlist as `Get` loads it, for what `Put` writes back.
struct Current {
    name: String,
    comment: String,
    owner_id: String,
    public: bool,
    path: String,
    sync: bool,
    rules: Rules,
}

/// `updatePlaylistEntity` for an admin.
pub fn update_playlist(db: &Db, actor_id: &str, id: &str, change: PlaylistChange) -> Result<Value, Fault> {
    let name = change.name.as_deref().map(|n| check_text("name", n, MAX_NAME_CHARS, false)).transpose()?;
    if name.as_deref().is_some_and(|n| n.trim().is_empty()) {
        return Err(Fault::Validation("name", "Name is required".into()));
    }
    let comment = change.comment.as_deref().map(|c| check_text("comment", c, MAX_COMMENT_CHARS, true)).transpose()?;
    let (id, actor) = (id.to_string(), actor_id.to_string());
    let (public, sync, owner_id) = (change.public, change.sync, change.owner_id);

    enum Outcome {
        Updated(Value),
        NotAdmin,
        NotFound,
        NoFile,
        NoOwner,
        Unreadable,
    }

    let outcome = db.write_blocking_if(
        move |tx| {
            if !super::library::actor_still_admin(tx, &actor)? {
                return Ok(Outcome::NotAdmin);
            }
            let current: Option<Current> = tx
                .query_row("SELECT name, comment, owner_id, public, path, sync, CAST(rules AS BLOB) FROM playlist WHERE id = ?1", [&id], |r| {
                    Ok(Current {
                        name: r.get(0)?,
                        comment: r.get(1)?,
                        owner_id: r.get(2)?,
                        public: r.get(3)?,
                        path: r.get(4)?,
                        sync: r.get(5)?,
                        rules: rules_kind(r.get::<_, Option<Vec<u8>>>(6)?.as_deref()),
                    })
                })
                .optional()?;
            let Some(current) = current else { return Ok(Outcome::NotFound) };
            // Navidrome cannot load such a playlist at all (its every change fails): nor is it changed here
            if current.rules == Rules::Unreadable {
                return Ok(Outcome::Unreadable);
            }
            // a playlist that is not a file's cannot sync with one (Go would leave it quietly: here it is said)
            if sync == Some(true) && current.path.is_empty() {
                return Ok(Outcome::NoFile);
            }
            let owner_changed = owner_id.as_deref().is_some_and(|o| !o.is_empty() && o != current.owner_id);
            if owner_changed {
                let exists: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM user WHERE id = ?1)", [owner_id.as_deref()], |r| r.get(0))?;
                if !exists {
                    return Ok(Outcome::NoOwner);
                }
            }
            let name_changed = name.as_deref().is_some_and(|n| n != current.name);
            let comment_changed = comment.as_deref().is_some_and(|c| c != current.comment);
            let sync_changes = sync.is_some_and(|s| !current.path.is_empty() && s != current.sync);
            if name_changed || comment_changed || owner_changed {
                // `applyContentUpdate`: the repository's whole Put
                let next_name = if name_changed { name.clone().unwrap_or_default() } else { current.name.clone() };
                let next_comment = if comment_changed { comment.clone().unwrap_or_default() } else { current.comment.clone() };
                let next_owner = if owner_changed { owner_id.clone().unwrap_or_default() } else { current.owner_id.clone() };
                let next_public = public.unwrap_or(current.public);
                let next_sync = if sync_changes { sync.unwrap_or(current.sync) } else { current.sync };
                if current.rules == Rules::Smart {
                    put_smart_playlist(tx, &id, &next_name, &next_comment, &next_owner, next_public, next_sync)?;
                } else {
                    put_playlist(tx, &id, &next_name, &next_comment, &next_owner, next_public, next_sync)?;
                }
            } else {
                // `applyFlagsOnly`: only the flags that change, `updated_at` left alone
                let mut sets: Vec<&str> = Vec::new();
                let mut args: Vec<SqlValue> = Vec::new();
                if sync_changes {
                    sets.push("sync = ?");
                    args.push(sync.unwrap_or(current.sync).into());
                }
                if let Some(public) = public.filter(|p| *p != current.public) {
                    sets.push("public = ?");
                    args.push(public.into());
                }
                if !sets.is_empty() {
                    args.push(id.clone().into());
                    tx.execute(&format!("UPDATE playlist SET {} WHERE id = ?", sets.join(", ")), params_from_iter(args.iter()))?;
                }
            }
            Ok(Outcome::Updated(get_playlist(tx, &id)?.expect("the playlist updated")))
        },
        |o| matches!(o, Outcome::Updated(_)),
    )?;
    match outcome {
        Outcome::Updated(playlist) => Ok(playlist),
        Outcome::NotAdmin => Err(Fault::Forbidden("forbidden", "Admin privileges required".into())),
        Outcome::NotFound => Err(Fault::NotFound("Playlist not found")),
        Outcome::NoFile => Err(Fault::Validation("sync", "Only a playlist imported from a file can sync with it".into())),
        Outcome::NoOwner => Err(Fault::Validation("ownerId", "No such user".into())),
        Outcome::Unreadable => Err(Fault::Conflict("unreadable_rules", "This playlist's rules cannot be read (Navidrome cannot load it either)".into())),
    }
}

/// `playlistRepository.Put` of a playlist that is there, as `library/writes.rs` (`put_playlist`) writes it: every
/// column back from the model (the counters as loaded, float32 for duration), `updated_at` now (`created_at` never
/// on an update), then `refreshCounters`.
fn put_playlist(conn: &Connection, id: &str, name: &str, comment: &str, owner_id: &str, public: bool, sync: bool) -> rusqlite::Result<()> {
    #[allow(clippy::type_complexity)]
    let (duration, size, count, path, uploaded_image, external_image_url, imported_hash, evaluated_at): (
        f64,
        i64,
        i64,
        String,
        String,
        String,
        String,
        Option<String>,
    ) = conn.query_row(
        "SELECT duration, size, song_count, path, coalesce(uploaded_image, ''), coalesce(external_image_url, ''), imported_hash, evaluated_at \
         FROM playlist WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
    )?;
    conn.execute(
        "UPDATE playlist SET id = ?1, name = ?2, comment = ?3, duration = ?4, size = ?5, song_count = ?6, owner_id = ?7, public = ?8, path = ?9, \
         sync = ?10, uploaded_image = ?11, external_image_url = ?12, updated_at = ?13, imported_hash = ?14, evaluated_at = ?15 WHERE id = ?1",
        params![
            id,
            name,
            comment,
            f64::from(duration as f32),
            size,
            count,
            owner_id,
            public,
            path,
            sync,
            uploaded_image,
            external_image_url,
            gotime::now_local(),
            imported_hash,
            evaluated_at
        ],
    )?;
    refresh_counters(conn, id)
}

/// `playlistRepository.Put` of a smart playlist that is there: every column back but its counters (`PostMapArgs`
/// drops `song_count`, `duration` and `size`: the evaluation owns them), its rules as they are stored (Go writes them
/// back as `json.Marshal` gives them, the bytes it stored them as), `updated_at` now; no `refreshCounters` (Go returns
/// before it for a smart playlist).
fn put_smart_playlist(conn: &Connection, id: &str, name: &str, comment: &str, owner_id: &str, public: bool, sync: bool) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE playlist SET id = ?1, name = ?2, comment = ?3, owner_id = ?4, public = ?5, sync = ?6, updated_at = ?7 WHERE id = ?1",
        params![id, name, comment, owner_id, public, sync, gotime::now_local()],
    )?;
    Ok(())
}

/// `refreshCounters`: the playlist's length, size and number of songs from its tracks that are there (Navidrome
/// reads the sums into float32s, and writes those), and `updated_at` now.
fn refresh_counters(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    let (duration, size, count): (f64, f64, f64) = conn.query_row(
        "SELECT coalesce(sum(duration), 0), coalesce(sum(size), 0), count(*) FROM media_file JOIN playlist_tracks f ON f.media_file_id = media_file.id \
         WHERE playlist_id = ?1",
        [id],
        |r| Ok((float(r.get_ref(0)?), float(r.get_ref(1)?), float(r.get_ref(2)?))),
    )?;
    let f32_ = |x: f64| f64::from(x as f32);
    conn.execute(
        "UPDATE playlist SET duration = ?1, size = ?2, song_count = ?3, updated_at = ?4 WHERE id = ?5",
        params![f32_(duration), f32_(size), f32_(count), gotime::now_local(), id],
    )?;
    Ok(())
}

fn float(value: rusqlite::types::ValueRef) -> f64 {
    match value {
        rusqlite::types::ValueRef::Integer(i) => i as f64,
        rusqlite::types::ValueRef::Real(f) => f,
        _ => 0.0,
    }
}

/// Deletes the playlist (its tracks with it) and its uploaded cover's file, when the file is where Navidrome keeps
/// them. Ok: the playlist's name, for the log.
pub fn delete_playlist(db: &Db, actor_id: &str, id: &str, data_folder: &Path) -> Result<String, Fault> {
    let (id_owned, actor) = (id.to_string(), actor_id.to_string());
    let found = db.write_blocking_if(
        move |tx| {
            if !super::library::actor_still_admin(tx, &actor)? {
                return Ok(Err(()));
            }
            let found: Option<(String, String)> = tx
                .query_row("SELECT name, coalesce(uploaded_image, '') FROM playlist WHERE id = ?1", [&id_owned], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            if found.is_some() {
                tx.execute("DELETE FROM playlist WHERE id = ?1", [&id_owned])?;
            }
            Ok(Ok(found))
        },
        |found| matches!(found, Ok(Some(_))),
    )?;
    let Ok(found) = found else { return Err(Fault::Forbidden("forbidden", "Admin privileges required".into())) };
    let Some((name, image)) = found else { return Err(Fault::NotFound("Playlist not found")) };
    // Navidrome removes the file before the row; here after, so a failed delete leaves the cover (a file left over is
    // the lesser harm), and only a file strictly inside its folder
    if !image.is_empty() {
        remove_uploaded_image(data_folder, "playlist", &image);
    }
    Ok(name)
}

/// `model.UploadedImagePath`: `{DataFolder}/artwork/{entity}/{file}`; removed only when it is a plain file whose real
/// path is inside that folder (no separators or `..` in the name, no link out of it).
pub fn remove_uploaded_image(data_folder: &Path, entity: &str, file: &str) {
    let folder = data_folder.join("artwork").join(entity);
    let plain_name = !file.is_empty() && file != "." && file != ".." && !file.contains(['/', '\\', '\0']) && !file.contains(':');
    if !plain_name {
        warn!(entity, file, "an uploaded image's name that is not a plain file name: not removed");
        return;
    }
    let path = folder.join(file);
    let (Ok(real_folder), Ok(real_path)) = (std::fs::canonicalize(&folder), std::fs::canonicalize(&path)) else { return };
    let inside = real_path.parent() == Some(real_folder.as_path()) && std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file());
    if !inside {
        warn!(entity, file, "an uploaded image outside its folder, or not a plain file: not removed");
        return;
    }
    if let Err(e) = std::fs::remove_file(&real_path) {
        warn!(entity, file, error = %e, "could not remove an uploaded image");
    }
}

/// An M3U8 export: its file name and its text.
pub struct Export {
    pub content_disposition: String,
    pub text: String,
}

/// `handleExportPlaylist`: the playlist's songs that are there, in order, as Extended M3U (`ToM3U8(name, true)`:
/// absolute paths). A smart playlist's songs are as last evaluated (Go evaluates it first).
pub fn export_playlist(db: &Db, id: &str) -> Result<Export, Fault> {
    let found = db.read_blocking(|conn| {
        let Some(name): Option<String> = conn.query_row("SELECT name FROM playlist WHERE id = ?1", [id], |r| r.get(0)).optional()? else {
            return Ok(None);
        };
        let mut statement = conn.prepare(
            "SELECT mf.duration, mf.artist, mf.title, mf.path, coalesce(library.path, '') FROM playlist_tracks pt \
             JOIN media_file mf ON mf.id = pt.media_file_id LEFT JOIN library ON library.id = mf.library_id \
             WHERE pt.playlist_id = ?1 AND mf.missing = 0 ORDER BY pt.id",
        )?;
        let rows = statement
            .query_map([id], |r| Ok((r.get::<_, f64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?)))?;
        Ok(Some((name, rows.collect::<rusqlite::Result<Vec<_>>>()?)))
    })?;
    let Some((name, tracks)) = found else { return Err(Fault::NotFound("Playlist not found")) };
    let mut text = String::from("#EXTM3U\n");
    text.push_str(&format!("#PLAYLIST:{name}\n"));
    for (duration, artist, title, path, library_path) in tracks {
        // `%.f` of a float32: rounded to a whole number, halves to even, as Rust formats it too
        text.push_str(&format!("#EXTINF:{:.0},{artist} - {title}\n", f64::from(duration as f32)));
        text.push_str(&go_join(&library_path, &path));
        text.push('\n');
    }
    Ok(Export { content_disposition: content_disposition_attachment(&format!("{name}.m3u")), text })
}

/// Go's `filepath.Join` of a library's path and a song's (`MediaFile.AbsolutePath`): joined with the platform's
/// separator, then `filepath.Clean`ed (repeated separators, `.` and `..` resolved lexically).
fn go_join(base: &str, rest: &str) -> String {
    let joined = match (base.is_empty(), rest.is_empty()) {
        (true, true) => return String::new(),
        (true, false) => rest.to_string(),
        (false, true) => base.to_string(),
        (false, false) => format!("{base}/{rest}"),
    };
    let separator = std::path::MAIN_SEPARATOR;
    let normalized = if separator == '\\' { joined.replace('/', "\\") } else { joined };
    let rooted = normalized.starts_with(separator);
    let (prefix, body) = if separator == '\\' {
        // a drive ("C:") stays in front
        match normalized.find(':') {
            Some(1) => (normalized[..2].to_string(), normalized[2..].to_string()),
            _ => (String::new(), normalized.clone()),
        }
    } else {
        (String::new(), normalized.clone())
    };
    let rooted = rooted || body.starts_with(separator);
    let mut parts: Vec<&str> = Vec::new();
    for part in body.split(separator) {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|p| *p != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let mut out = prefix;
    if rooted {
        out.push(separator);
    }
    out.push_str(&parts.join(&separator.to_string()));
    if out.is_empty() { ".".into() } else { out }
}

/// `str.ContentDispositionAttachment`: `attachment; filename="…"` with the name in ASCII, and the name itself as
/// `filename*` when it is not ASCII; control and bidirectional control characters dropped.
fn content_disposition_attachment(file: &str) -> String {
    let (stem, ext) = split_filename(file);
    let ascii = join_filename(&to_ascii(&stem), &to_ascii(&ext));
    // Go's %q of printable ASCII: quotes and backslashes escaped
    let mut header = format!("attachment; filename=\"{}\"", ascii.replace('\\', "\\\\").replace('"', "\\\""));
    let name = join_filename(&stem, &ext);
    if !name.is_ascii() {
        // mime.FormatMediaType's RFC 2231 form: token characters but `*`, `'` and `%` as they are, the rest %XX
        header.push_str("; filename*=utf-8''");
        for b in name.bytes() {
            if b.is_ascii_alphanumeric() || b"!#$&+-.^_`{|}~".contains(&b) {
                header.push(b as char);
            } else {
                header.push_str(&format!("%{b:02X}"));
            }
        }
    }
    header
}

/// `str.SanitizeFilename`: the characters a file name cannot have, as `_`.
fn sanitize_filename(name: &str) -> String {
    name.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c }).collect()
}

/// `splitFilename`: sanitized, control and bidirectional control characters dropped; the extension (Go's
/// `path.Ext`, kept only up to 16 bytes) apart; the stem cut to what leaves the whole at most 255 bytes.
fn split_filename(file: &str) -> (String, String) {
    let name: String = sanitize_filename(file).chars().filter(|c| !c.is_control() && !is_bidi_control(*c)).collect();
    let mut ext = name.rfind('.').map(|at| name[at..].to_string()).unwrap_or_default();
    if ext.len() > 16 {
        ext.clear();
    }
    let mut stem = name[..name.len() - ext.len()].to_string();
    let limit = 255 - ext.len();
    if stem.len() > limit {
        let mut cut = limit;
        while cut > 0 && !stem.is_char_boundary(cut) {
            cut -= 1;
        }
        stem.truncate(cut);
    }
    (stem, ext)
}

/// `joinFilename`: the stem trimmed (`download` when nothing is left), spaces and dots at the end dropped.
fn join_filename(stem: &str, ext: &str) -> String {
    let stem = match stem.trim() {
        "" => "download",
        stem => stem,
    };
    let joined = format!("{stem}{ext}");
    match joined.trim_end_matches([' ', '.']) {
        "" => "download".to_string(),
        joined => joined.to_string(),
    }
}

/// `toASCII`: typographic quotes and dashes as ASCII (`str.Clear`), sanitized, commas as `_`, then printable ASCII
/// only. Simplified: Go also transliterates accented letters (`sanitize.Accents`: `é` → `e`) where this drops them;
/// `filename*`, which browsers prefer, carries the name as it is either way.
fn to_ascii(text: &str) -> String {
    let cleared: String = text
        .chars()
        .map(|c| match c {
            '‘' | '’' | '‛' | '′' => '\'',
            '＂' | '〃' | 'ˮ' | 'ײ' | '᳓' | '″' | '‶' | '˶' | 'ʺ' | '“' | '”' | '˝' | '‟' => '"',
            '‐' | '–' | '—' | '−' | '―' => '-',
            c => c,
        })
        .collect();
    sanitize_filename(&cleared).chars().filter_map(|c| if c == ',' { Some('_') } else { (' '..='~').contains(&c).then_some(c) }).collect()
}

fn is_bidi_control(c: char) -> bool {
    matches!(c as u32, 0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069)
}

/// Where Navidrome keeps uploaded images under its data folder.
pub fn artwork_folder(data_folder: &Path, entity: &str) -> PathBuf {
    data_folder.join("artwork").join(entity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_paths_join_and_clean_as_go_does() {
        let s = std::path::MAIN_SEPARATOR.to_string();
        let want = |text: &str| text.replace('/', &s);
        if s == "/" {
            assert_eq!(go_join("/music", "Artist/Album/01.flac"), "/music/Artist/Album/01.flac");
            assert_eq!(go_join("/music/", "./Artist//Album/../01.flac"), "/music/Artist/01.flac");
            assert_eq!(go_join("/", "../x"), "/x");
        } else {
            assert_eq!(go_join("C:\\music", "Artist/Album/01.flac"), want("C:/music/Artist/Album/01.flac"));
            assert_eq!(go_join("C:\\music\\", "./Artist//Album/../01.flac"), want("C:/music/Artist/01.flac"));
        }
        assert_eq!(go_join("music", "../../x"), want("../x"));
        assert_eq!(go_join("", ""), "");
    }

    #[test]
    fn the_download_is_named_as_go_names_it() {
        assert_eq!(content_disposition_attachment("Road Trip.m3u"), "attachment; filename=\"Road Trip.m3u\"");
        assert_eq!(content_disposition_attachment("a\"b\\c.m3u"), "attachment; filename=\"a_b_c.m3u\"", "quotes and backslashes sanitized, as in Go");
        // the name as Go writes it: no ASCII left of the stem is "download"; sanitized; commas; quotes cleared
        assert_eq!(content_disposition_attachment("夜曲\u{202E}.m3u"), "attachment; filename=\"download.m3u\"; filename*=utf-8''%E5%A4%9C%E6%9B%B2.m3u");
        assert_eq!(
            content_disposition_attachment("AC/DC: “Best”, Vol. 1.m3u"),
            "attachment; filename=\"AC_DC_ _Best__ Vol. 1.m3u\"; filename*=utf-8''AC_DC_%20%E2%80%9CBest%E2%80%9D%2C%20Vol.%201.m3u"
        );
        assert_eq!(content_disposition_attachment("  .m3u"), "attachment; filename=\"download.m3u\"");
        assert_eq!(content_disposition_attachment(&format!("{}.m3u", "x".repeat(300))).len(), "attachment; filename=\"\"".len() + 255);
    }

    #[test]
    fn rules_are_a_smart_playlists_as_go_reads_them() {
        let kind = |text: &str| rules_kind(Some(text.as_bytes()));
        assert_eq!(rules_kind(None), Rules::None);
        assert_eq!(kind(""), Rules::None);
        assert_eq!(kind("null"), Rules::None);
        assert_eq!(kind(r#"{"all":[{"is":{"loved":true}}]}"#), Rules::Smart);
        assert_eq!(kind(r#"{"ANY":[{"is":{"loved":true}}],"Limit":10,"refreshDelay":"1d12h"}"#), Rules::Smart, "names without regard to case");
        assert_eq!(kind(r#"{"all":[null,{"Is":{"loved":true}},{"any":[{"lt":{"rating":3}}]}]}"#), Rules::Smart, "nulls skipped, keys in any case, nesting");
        for bad in [
            r#"{"all":[{}]}"#,
            r#"{"all":[{"sounds":{"loved":true}}]}"#,
            r#"{"all":[{"is":true}]}"#,
            r#"{"all":[{"any":[{"bogus":{}}]}]}"#,
            r#"{"all":[]}"#,
            r#"{"all":null}"#,
            r#"{"all":[{"is":{}}],"Any":[]}"#,
            r#"{"all":[{"is":{}}],"refreshDelay":"soon"}"#,
            r#"{"all":[{"is":{}}],"refreshDelay":"-1h"}"#,
            r#"{"all":[{"is":{}}],"limit":"10"}"#,
            r#"{"all":"x"}"#,
            "not json",
            "[]",
        ] {
            assert_eq!(kind(bad), Rules::Unreadable, "{bad}");
        }
        assert_eq!(go_duration("1w"), Some(7.0 * 24.0 * 3.6e12));
        assert_eq!(go_duration("1.5h30m"), Some(1.5 * 3.6e12 + 30.0 * 6e10));
        assert_eq!(go_duration("0"), Some(0.0));
        assert_eq!(go_duration("10"), None, "a bare number is no duration");
    }

    #[test]
    fn an_uploaded_image_is_removed_only_inside_its_folder() {
        let dir = std::env::temp_dir().join(format!("sonus-artwork-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let folder = artwork_folder(&dir, "playlist");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("cover.jpg"), b"x").unwrap();
        std::fs::write(dir.join("outside.jpg"), b"x").unwrap();
        remove_uploaded_image(&dir, "playlist", "../outside.jpg");
        remove_uploaded_image(&dir, "playlist", "..");
        assert!(dir.join("outside.jpg").exists(), "never outside the folder");
        remove_uploaded_image(&dir, "playlist", "cover.jpg");
        assert!(!folder.join("cover.jpg").exists());
        remove_uploaded_image(&dir, "playlist", "gone.jpg");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
