//! Players (`/sonus/v1/players`): the devices and browsers Navidrome registers for each user's Subsonic requests.
//! An admin sees and changes every one, any other user their own. The name and `reportRealPath` can change; a player's
//! transcoding is shown only, and an old limit can be cleared (`docs/sonus-admin.md` §10, decision 4). The players
//! the gateway's own scan requests register (client `sonus-admin`, `scan.rs`) are not shown, nor changed here.
//!
//! Writes to Navidrome's `player` table as its `playerRepository.Update`/`Delete` do for the owner (`updateOwned`,
//! `deleteOwned`: by id, and by user for a non-admin, in one statement), and only the columns named: never
//! `user_id`, `client`, `user_agent`, `ip`, `last_seen` or `scrobble_enabled`.
//!
//! Ported in part from Navidrome (GPL-3.0), © the Navidrome authors (`persistence/player_repository.go`,
//! `ui/src/player/PlayerEdit.jsx` for what the old UI let change).

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::{Value, json};

use super::Fault;
use super::library::time_json;
use super::query::{Order, Page, like_contains};
use crate::db::Db;

const MAX_NAME_CHARS: usize = 255;

/// The players the gateway's own scan requests register (`scan.rs`): client `sonus-admin`, no user agent (the
/// gateway sends none, and Navidrome names a player's browser after it), an admin's. Hidden and not changed here.
/// Anyone may call their client `sonus-admin`; a player of a non-admin's, or one with a browser, still shows.
/// (`p`: the `player` table's alias in every statement here.)
pub const SCAN_PLAYER: &str =
    "(p.client = 'sonus-admin' AND coalesce(p.user_agent, '') = '' AND EXISTS (SELECT 1 FROM user a WHERE a.id = p.user_id AND a.is_admin))";

pub const PLAYER_SORTS: &[(&str, &str)] = &[
    ("name", "p.name COLLATE NOCASE"),
    ("userName", "u.user_name COLLATE NOCASE"),
    ("client", "p.client COLLATE NOCASE"),
    ("lastSeen", "p.last_seen"),
    ("ip", "p.ip"),
];

/// Without `sort`: the most recently seen first.
pub const DEFAULT_PLAYER_SORT: &str = "p.last_seen";

/// Who is asking: players are an admin's to see all of, everyone else's own.
pub struct Viewer<'a> {
    pub user_id: &'a str,
    pub is_admin: bool,
}

// (several of the table's columns may hold NULL: read as Navidrome's model reads them, empty)
const COLUMNS: &str = "p.id, p.name, p.user_id, coalesce(u.user_name, ''), p.client, coalesce(p.user_agent, ''), coalesce(p.ip, ''), p.last_seen, \
                       coalesce(p.transcoding_id, ''), coalesce(p.max_bit_rate, 0), p.report_real_path, coalesce(p.scrobble_enabled, 1), t.name, t.target_format";

const FROM: &str = "FROM player p LEFT JOIN user u ON u.id = p.user_id LEFT JOIN transcoding t ON t.id = p.transcoding_id";

fn player_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "name": r.get::<_, String>(1)?,
        "userId": r.get::<_, String>(2)?,
        "userName": r.get::<_, String>(3)?,
        "client": r.get::<_, String>(4)?,
        "userAgent": r.get::<_, String>(5)?,
        "ip": r.get::<_, String>(6)?,
        "lastSeen": time_json(r.get(7)?),
        "transcodingId": r.get::<_, String>(8)?,
        "maxBitRate": r.get::<_, i64>(9)?,
        "reportRealPath": r.get::<_, bool>(10)?,
        "scrobbleEnabled": r.get::<_, bool>(11)?,
        // what the transcoding is, for showing it (decision 4); null when none or not a known one
        "transcodingName": r.get::<_, Option<String>>(12)?,
        "transcodingFormat": r.get::<_, Option<String>>(13)?,
    }))
}

/// A page of players and how many there are: every one for an admin (`user_id` narrows), the viewer's own otherwise.
pub fn list_players(
    db: &Db,
    viewer: &Viewer,
    user_id: Option<&str>,
    page: Page,
    sort_sql: &'static str,
    order: Order,
    q: Option<&str>,
) -> Result<(Vec<Value>, i64), Fault> {
    let owner = if viewer.is_admin {
        user_id.map(str::to_string)
    } else {
        match user_id {
            Some(other) if other != viewer.user_id => return Err(Fault::Forbidden("forbidden", "Players of other users are an admin's to see".into())),
            _ => Some(viewer.user_id.to_string()),
        }
    };
    let mut conditions = vec![format!("NOT {SCAN_PLAYER}")];
    let mut args: Vec<SqlValue> = Vec::new();
    if let Some(owner) = owner {
        conditions.push("p.user_id = ?".into());
        args.push(owner.into());
    }
    if let Some(q) = q {
        conditions.push("(p.name LIKE ? ESCAPE '\\' OR p.client LIKE ? ESCAPE '\\' OR u.user_name LIKE ? ESCAPE '\\' OR p.ip LIKE ? ESCAPE '\\')".into());
        let pattern = like_contains(q);
        args.extend(std::iter::repeat_n(SqlValue::from(pattern), 4));
    }
    let filter = conditions.join(" AND ");
    let found = db.read_blocking(|conn| {
        let total: i64 = conn.query_row(&format!("SELECT count(*) {FROM} WHERE {filter}"), params_from_iter(args.iter()), |r| r.get(0))?;
        // sort_sql and the order come from static tables, never from the request
        let sql = format!("SELECT {COLUMNS} {FROM} WHERE {filter} ORDER BY {sort_sql} {}, p.id ASC LIMIT ? OFFSET ?", order.sql());
        let mut all = args.clone();
        all.push(page.limit.into());
        all.push(page.offset.into());
        let mut statement = conn.prepare(&sql)?;
        let rows = statement.query_map(params_from_iter(all.iter()), player_json)?;
        Ok((rows.collect::<rusqlite::Result<Vec<_>>>()?, total))
    })?;
    Ok(found)
}

fn get_player(conn: &Connection, id: &str) -> rusqlite::Result<Option<Value>> {
    conn.query_row(&format!("SELECT {COLUMNS} {FROM} WHERE p.id = ?1"), [id], player_json).optional()
}

/// What a request may change.
#[derive(Debug, Default)]
pub struct PlayerChange {
    pub name: Option<String>,
    pub report_real_path: Option<bool>,
    /// `transcoding_id = ''` and `max_bit_rate = 0`.
    pub clear_transcoding: bool,
}

impl PlayerChange {
    pub fn fields(&self) -> Vec<&'static str> {
        [("name", self.name.is_some()), ("reportRealPath", self.report_real_path.is_some()), ("clearTranscoding", self.clear_transcoding)]
            .into_iter()
            .filter_map(|(field, sent)| sent.then_some(field))
            .collect()
    }
}

/// Whether the player is there, and whose (`sonus-admin` players are not shown, so not there either).
fn owner_of(conn: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(&format!("SELECT p.user_id FROM player AS p WHERE p.id = ?1 AND NOT {SCAN_PLAYER}"), [id], |r| r.get(0)).optional()
}

/// Navidrome's `updateOwned`: the named columns of the player, by id and, for a non-admin, by owner in the same
/// statement; nothing updated is a 403 for someone else's player and a 404 for none.
pub fn update_player(db: &Db, viewer: &Viewer, id: &str, change: PlayerChange) -> Result<Value, Fault> {
    let name = match change.name {
        Some(raw) => {
            let name = raw.trim().to_string();
            if name.is_empty() {
                return Err(Fault::Validation("name", "Name is required".into()));
            }
            if name.chars().count() > MAX_NAME_CHARS {
                return Err(Fault::Validation("name", format!("Name must be at most {MAX_NAME_CHARS} characters")));
            }
            if name.chars().any(char::is_control) {
                return Err(Fault::Validation("name", "Name must not contain control characters".into()));
            }
            Some(name)
        }
        None => None,
    };
    let mut sets: Vec<&str> = Vec::new();
    let mut args: Vec<SqlValue> = Vec::new();
    if let Some(name) = name {
        sets.push("name = ?");
        args.push(name.into());
    }
    if let Some(report) = change.report_real_path {
        sets.push("report_real_path = ?");
        args.push(report.into());
    }
    if change.clear_transcoding {
        sets.push("transcoding_id = ''");
        sets.push("max_bit_rate = 0");
    }
    let (viewer_id, is_admin, id) = (viewer.user_id.to_string(), viewer.is_admin, id.to_string());

    enum Outcome {
        Updated(Value),
        NotFound,
        NotYours,
    }

    let outcome = db.write_blocking_if(
        move |tx| {
            // a non-admin's write is held to their own players in the statement itself
            let mut filter = format!("p.id = ? AND NOT {SCAN_PLAYER}");
            args.push(id.clone().into());
            if !is_admin {
                filter.push_str(" AND p.user_id = ?");
                args.push(viewer_id.clone().into());
            }
            let changed = if sets.is_empty() {
                // nothing to change: what there is, under the same rule
                tx.query_row(&format!("SELECT count(*) FROM player AS p WHERE {filter}"), params_from_iter(args.iter()), |r| r.get::<_, i64>(0))? as usize
            } else {
                tx.execute(&format!("UPDATE player AS p SET {} WHERE {filter}", sets.join(", ")), params_from_iter(args.iter()))?
            };
            if changed == 0 {
                return Ok(if owner_of(tx, &id)?.is_some() { Outcome::NotYours } else { Outcome::NotFound });
            }
            Ok(Outcome::Updated(get_player(tx, &id)?.expect("the player updated")))
        },
        |o| matches!(o, Outcome::Updated(_)),
    )?;
    match outcome {
        Outcome::Updated(player) => Ok(player),
        Outcome::NotFound => Err(Fault::NotFound("Player not found")),
        Outcome::NotYours => Err(Fault::Forbidden("forbidden", "This player is another user's".into())),
    }
}

/// Navidrome's `deleteOwned`.
pub fn delete_player(db: &Db, viewer: &Viewer, id: &str) -> Result<(), Fault> {
    let (viewer_id, is_admin, id) = (viewer.user_id.to_string(), viewer.is_admin, id.to_string());

    enum Outcome {
        Deleted,
        NotFound,
        NotYours,
    }

    let outcome = db.write_blocking_if(
        move |tx| {
            let deleted = if is_admin {
                tx.execute(&format!("DELETE FROM player AS p WHERE p.id = ?1 AND NOT {SCAN_PLAYER}"), [&id])?
            } else {
                tx.execute(&format!("DELETE FROM player AS p WHERE p.id = ?1 AND NOT {SCAN_PLAYER} AND p.user_id = ?2"), params![id, viewer_id])?
            };
            if deleted > 0 {
                return Ok(Outcome::Deleted);
            }
            Ok(if owner_of(tx, &id)?.is_some() { Outcome::NotYours } else { Outcome::NotFound })
        },
        |o| matches!(o, Outcome::Deleted),
    )?;
    match outcome {
        Outcome::Deleted => Ok(()),
        Outcome::NotFound => Err(Fault::NotFound("Player not found")),
        Outcome::NotYours => Err(Fault::Forbidden("forbidden", "This player is another user's".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hidden_players_are_the_scan_requests_client() {
        assert!(SCAN_PLAYER.contains(&format!("'{}'", crate::scan::ADMIN_CLIENT)));
    }
}
