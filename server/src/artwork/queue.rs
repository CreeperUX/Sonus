//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! The items whose picture is to be looked for (`artwork_queue`: `persistence/artwork_queue_repository.go`). While Navidrome
//! runs its worker reads the table every five seconds; without it, this server's does (worker.rs).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::{Connection, params};
use tracing::warn;

use super::Kind;
use crate::db::Db;
use crate::gotime;

/// `ArtworkPriorityRecheck`: items nobody asked for.
pub const RECHECK: i64 = 0;
/// `ArtworkPriorityBackfill`: what the owner has looked for again.
pub const BACKFILL: i64 = 10;
/// `ArtworkPriorityScan`: what a scan or a change calls for, and what was found and cannot be read any more.
pub const SCAN: i64 = 50;
/// `ArtworkPriorityBump`: what somebody is looking at.
pub const BUMP: i64 = 100;

/// `Enqueue`: the item is looked for anew, whatever became of it before.
pub fn start_over(conn: &Connection, kind: Kind, id: &str, priority: i64) -> rusqlite::Result<()> {
    let sql = "INSERT INTO artwork_queue (item_kind, item_id, image_type, priority, attempts, retry_at, enqueued_at) VALUES (?1, ?2, 'primary', ?3, 0, ?4, ?4) \
               ON CONFLICT (item_kind, item_id, image_type) DO UPDATE SET priority = MAX(priority, excluded.priority), retry_at = excluded.retry_at, \
               attempts = 0, enqueued_at = excluded.enqueued_at, trace = '[]'";
    conn.prepare_cached(sql)?.execute(params![kind.prefix(), id, priority, gotime::now_local()])?;
    Ok(())
}

/// `EnqueuePreservingBackoff`: an item that waits for its next try goes on waiting.
fn ask(conn: &Connection, kind: Kind, id: &str, priority: i64) -> rusqlite::Result<()> {
    let sql = "INSERT INTO artwork_queue (item_kind, item_id, image_type, priority, attempts, retry_at, enqueued_at) VALUES (?1, ?2, 'primary', ?3, 0, ?4, ?4) \
               ON CONFLICT (item_kind, item_id, image_type) DO UPDATE SET priority = MAX(priority, excluded.priority)";
    conn.prepare_cached(sql)?.execute(params![kind.prefix(), id, priority, gotime::now_local()])?;
    Ok(())
}

/// More than an item is ever put off: half a day and two fifths of it.
const LONGEST_WAIT: TimeDelta = TimeDelta::hours(17);

/// An item in the queue.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: Kind,
    pub id: String,
    pub attempts: u32,
    /// As it is stored: who changes the row meanwhile (a scan that queues the item anew) changes this, too.
    retry_at: String,
    pub enqueued_at: DateTime<Utc>,
}

/// `DequeueBatch`: the next items of these kinds whose time has come, at most `count`: the most urgent first, then the
/// longest waiting. They stay in the queue until they are done.
pub fn next(conn: &Connection, kinds: &[Kind], count: usize, now: DateTime<Utc>) -> rusqlite::Result<Vec<Item>> {
    let marks = vec!["?"; kinds.len()].join(", ");
    let sql = format!(
        "SELECT item_kind, item_id, attempts, CAST(retry_at AS TEXT), CAST(enqueued_at AS TEXT) FROM artwork_queue \
         WHERE item_kind IN ({marks}) AND image_type = 'primary' ORDER BY priority DESC, enqueued_at"
    );
    let mut statement = conn.prepare_cached(&sql)?;
    let mut rows = statement.query(rusqlite::params_from_iter(kinds.iter().map(|kind| kind.prefix())))?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        let (kind, retry_at, enqueued_at): (String, String, String) = (row.get(0)?, row.get(3)?, row.get(4)?);
        let Some(kind) = Kind::of(&kind) else { continue };
        // (times are read, not compared as text: the hour of a time zone's change is an hour like any other)
        // (one further off than anything is ever put off was written by a clock that was wrong)
        if gotime::parse(&retry_at).is_some_and(|at| at > now && at < now + LONGEST_WAIT) {
            continue;
        }
        let enqueued_at = gotime::parse(&enqueued_at).unwrap_or(now);
        items.push(Item { kind, id: row.get(1)?, attempts: row.get(2)?, retry_at, enqueued_at });
        if items.len() == count {
            break;
        }
    }
    Ok(items)
}

/// `DeleteIfUnchanged`: the item is done, unless it was queued anew meanwhile.
pub fn done(conn: &Connection, item: &Item) -> rusqlite::Result<()> {
    let sql = "DELETE FROM artwork_queue WHERE item_kind = ?1 AND item_id = ?2 AND image_type = 'primary' AND retry_at = ?3";
    conn.prepare_cached(sql)?.execute(params![item.kind.prefix(), item.id, item.retry_at])?;
    Ok(())
}

/// `MarkFailedIfUnchanged`: the item is tried again at `at`, unless it was queued anew meanwhile.
pub fn later(conn: &Connection, item: &Item, at: DateTime<Utc>, trace: &str) -> rusqlite::Result<()> {
    let sql = "UPDATE artwork_queue SET attempts = attempts + 1, retry_at = ?4, trace = ?5 \
               WHERE item_kind = ?1 AND item_id = ?2 AND image_type = 'primary' AND retry_at = ?3";
    let at = gotime::format(&at.with_timezone(&chrono::Local));
    conn.prepare_cached(sql)?.execute(params![item.kind.prefix(), item.id, item.retry_at, at, trace])?;
    Ok(())
}

/// The item is asked for again at `at`, and this was no try of its own, unless it was queued anew meanwhile.
pub fn wait(conn: &Connection, item: &Item, at: DateTime<Utc>, trace: &str) -> rusqlite::Result<()> {
    let sql = "UPDATE artwork_queue SET retry_at = ?4, trace = ?5 WHERE item_kind = ?1 AND item_id = ?2 AND image_type = 'primary' AND retry_at = ?3";
    let at = gotime::format(&at.with_timezone(&chrono::Local));
    conn.prepare_cached(sql)?.execute(params![item.kind.prefix(), item.id, item.retry_at, at, trace])?;
    Ok(())
}

/// `EnqueueAllMissing`: queues the items of a kind nothing is noted of, unless they are queued.
pub fn missing(conn: &Connection, kind: Kind, priority: i64) -> rusqlite::Result<usize> {
    let sql = format!(
        "INSERT INTO artwork_queue (item_kind, item_id, image_type, priority, attempts, retry_at, enqueued_at) \
         SELECT ?1, id, 'primary', ?2, 0, ?3, ?3 FROM {} \
         WHERE id NOT IN (SELECT item_id FROM item_artwork WHERE item_kind = ?1) ON CONFLICT (item_kind, item_id, image_type) DO NOTHING",
        kind.table()
    );
    conn.execute(&sql, params![kind.prefix(), priority, gotime::now_local()])
}

/// An item somebody looked at whose picture has to be looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub kind: Kind,
    pub id: String,
    pub priority: i64,
}

/// How long wanted items are gathered: a page of covers asks for all of its at once.
const GATHER: Duration = Duration::from_millis(200);
/// How long writing them waits for other writers. What is not written is wanted again when somebody looks again.
const WAIT: Duration = Duration::from_secs(5);

/// What was asked for and is not written yet. The answers do not wait for it.
#[derive(Default)]
pub struct Wants(Mutex<BTreeMap<(Kind, String), i64>>);

impl Wants {
    /// Takes note of `wanted`; a moment later all that came together is written in one go.
    pub fn add(self: &Arc<Self>, db: &Arc<Db>, wanted: Vec<Wanted>) {
        if wanted.is_empty() {
            return;
        }
        let first = {
            let mut waiting = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let first = waiting.is_empty();
            for Wanted { kind, id, priority } in wanted {
                let noted = waiting.entry((kind, id)).or_insert(priority);
                *noted = priority.max(*noted);
            }
            first
        };
        if !first {
            return; // the one who came first writes
        }
        let (wants, db) = (self.clone(), db.clone());
        tokio::spawn(async move {
            tokio::time::sleep(GATHER).await;
            let _ = tokio::task::spawn_blocking(move || wants.write(&db)).await;
        });
    }

    fn write(&self, db: &Db) {
        let items = std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()));
        let written = db.write_blocking_within(WAIT, |tx| items.iter().try_for_each(|((kind, id), priority)| ask(tx, *kind, id, *priority)));
        if let Err(e) = written {
            warn!(error = %e, items = items.len(), "covers that are to be looked for could not be noted: they are asked for again");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asking_again_and_starting_over() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE artwork_queue (item_kind TEXT NOT NULL, item_id TEXT NOT NULL, image_type TEXT NOT NULL DEFAULT 'primary', \
             priority INTEGER NOT NULL DEFAULT 0, attempts INTEGER NOT NULL DEFAULT 0, retry_at TIMESTAMP NOT NULL, enqueued_at TIMESTAMP NOT NULL, \
             trace jsonb NOT NULL DEFAULT '[]', PRIMARY KEY (item_kind, item_id, image_type)) WITHOUT ROWID;
             INSERT INTO artwork_queue VALUES ('al', '1', 'primary', 50, 3, 'later', 'before', '[1]');",
        )
        .unwrap();
        let row = |id: &str| {
            conn.query_row("SELECT priority, attempts, retry_at = 'later', trace FROM artwork_queue WHERE item_kind = 'al' AND item_id = ?1", [id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, bool>(2)?, r.get::<_, String>(3)?))
            })
            .unwrap()
        };
        ask(&conn, Kind::Album, "1", BUMP).unwrap();
        assert_eq!(row("1"), (100, 3, true, "[1]".into()), "its turn comes sooner, its next try does not");
        ask(&conn, Kind::Album, "1", SCAN).unwrap();
        assert_eq!(row("1").0, 100);
        ask(&conn, Kind::Album, "2", SCAN).unwrap();
        assert_eq!(row("2"), (50, 0, false, "[]".into()));
        start_over(&conn, Kind::Album, "1", SCAN).unwrap();
        assert_eq!(row("1"), (100, 0, false, "[]".into()));
        // the most urgent first; what was queued anew while it was looked for is neither done nor put off
        let now = Utc::now() + TimeDelta::seconds(1);
        let due = |now| next(&conn, &[Kind::Album], 9, now).unwrap();
        let items = due(now);
        assert_eq!(items.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["1", "2"]);
        std::thread::sleep(std::time::Duration::from_millis(5));
        start_over(&conn, Kind::Album, "1", SCAN).unwrap();
        for item in &items {
            later(&conn, item, now + TimeDelta::hours(1), "[2]").unwrap();
        }
        assert_eq!((row("1").1, row("2").1), (0, 1));
        assert_eq!(due(now).len(), 1, "the other's time has not come");
        done(&conn, &items[0]).unwrap();
        assert_eq!(due(now).len(), 1);
        let again = due(now + TimeDelta::hours(2)).pop().unwrap();
        wait(&conn, &again, now + TimeDelta::days(9), "[3]").unwrap();
        assert_eq!(row("2"), (50, 1, false, "[3]".into()), "no try of its own");
        assert_eq!(due(now).len(), 2, "nothing is put off for days: that clock was wrong");
        done(&conn, &due(now)[0]).unwrap();
        assert_eq!(due(now).len(), 1);
    }
}
