//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! The items whose picture is to be looked for (`artwork_queue`: `persistence/artwork_queue_repository.go`). Navidrome's
//! worker reads the table every five seconds; what is written here is its work until this server has a worker of its own.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::{Connection, params};
use tracing::warn;

use super::Kind;
use crate::db::Db;
use crate::gotime;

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
    }
}
