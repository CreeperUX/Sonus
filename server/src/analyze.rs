//! Ported from Navidrome (GPL-3.0), © the Navidrome authors: `db/optimize.go`, `cmd/root.go::scheduleDBAnalyzer`.
//!
//! The statistics SQLite plans its queries by, made anew with a full `ANALYZE` where no Navidrome does it: looked at every
//! half hour and right after a full scan, never while one runs, and due when the scanner asked for it (`DBAnalyzePending`),
//! or a day after the last time. One that fails is tried again later, each time later. Not `PRAGMA optimize`, which looks at
//! a part of the rows only and misjudges indexes with few different values.
//!
//! One index after another: the write lock is held for the time one takes (the longest is in the log), and let go for as
//! long between two, so that others write in between. Reading waits for nothing.

use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use tracing::{debug, info};

use crate::db::Db;
use crate::gotime;

/// `consts.DBAnalyzeCheckSchedule`.
pub const EVERY: Duration = Duration::from_secs(30 * 60);
/// `consts.DBAnalyzeMaxAge`.
const MAX_AGE: TimeDelta = TimeDelta::hours(24);

/// `consts.DBAnalyzePendingKey`: "1" when a refresh was asked for (the scanner does, for a full scan or a first one).
const PENDING: &str = "DBAnalyzePending";
/// `consts.LastDBAnalyzeAtKey`.
const LAST: &str = "LastDBAnalyzeAt";
/// `consts.LastDBAnalyzeAttemptAtKey`: when it failed last.
const LAST_ATTEMPT: &str = "LastDBAnalyzeAttemptAt";
/// `consts.DBAnalyzeFailureCountKey`: how often in a row.
const FAILURES: &str = "DBAnalyzeFailureCount";

/// `analyzeTargetsSQL`: every index, and the tables that have none over all their rows. One `ANALYZE` for each makes the
/// same rows as one for everything.
const TARGETS: &str = "
SELECT i.name FROM sqlite_schema i JOIN pragma_table_list t ON t.schema = 'main' AND t.name = i.tbl_name
WHERE i.type = 'index' AND t.wr = 0 AND EXISTS (SELECT 1 FROM pragma_index_list(t.name) l WHERE l.partial = 0)
UNION ALL
SELECT t.name FROM pragma_table_list t
WHERE t.schema = 'main' AND t.type IN ('table', 'shadow') AND t.name NOT LIKE 'sqlite_%'
  AND (t.wr = 1 OR NOT EXISTS (SELECT 1 FROM pragma_index_list(t.name) l WHERE l.partial = 0))";

/// `analyzeMaxYield`: a little more than SQLite's longest sleep while it waits for the lock, so that whoever waits gets it.
const MAX_YIELD: Duration = Duration::from_millis(150);

/// `OptimizeIfNeeded`: makes the statistics anew when that is due, and lets `db` see them. `stop`: whether to leave it for
/// another time, asked before each step. Whether it was done. Blocking.
pub fn if_due(db: &Db, now: DateTime<Utc>, stop: &dyn Fn() -> bool) -> Result<bool, String> {
    if !db.read_blocking(|conn| is_due(conn, now)).map_err(|e| format!("read when the statistics were made: {e}"))? {
        return Ok(false);
    }
    let started = Instant::now();
    let done = db.apart(|conn| {
        analyze(conn, now, stop).map_err(|why| match record_failure(conn, now) {
            Ok(()) => why,
            Err(e) => format!("{why}; and that could not be noted: {e}"),
        })
    })?;
    let Some(Steps { count, longest }) = done else { return Ok(false) };
    // connections read the statistics when they are opened
    db.renew();
    info!(ms = started.elapsed().as_millis() as u64, steps = count, longest_ms = longest.as_millis() as u64, "the database's statistics were made anew");
    Ok(true)
}

/// `optimizeDue`.
fn is_due(conn: &Connection, now: DateTime<Utc>) -> rusqlite::Result<bool> {
    if waits_after_failure(conn, now)? {
        return Ok(false);
    }
    if property(conn, PENDING)?.as_deref() == Some("1") {
        return Ok(true);
    }
    // (one that cannot be read, or from the future, says nothing)
    Ok(property(conn, LAST)?.and_then(|last| time(&last)).is_none_or(|last| last > now || now - last >= MAX_AGE))
}

/// `analyzeRetryBackoffActive`.
fn waits_after_failure(conn: &Connection, now: DateTime<Utc>) -> rusqlite::Result<bool> {
    let failures = failures(conn)?;
    if failures < 1 {
        return Ok(false);
    }
    let last = property(conn, LAST_ATTEMPT)?.and_then(|last| time(&last));
    Ok(last.is_some_and(|last| last <= now && now - last < retry_delay(failures)))
}

/// `analyzeRetryDelay`.
fn retry_delay(failures: i64) -> TimeDelta {
    match failures {
        1 => TimeDelta::minutes(30),
        2 => TimeDelta::hours(1),
        3 => TimeDelta::hours(2),
        _ => TimeDelta::hours(24),
    }
}

/// How many steps it took, and how long the longest had the write lock.
#[derive(Debug, Default)]
struct Steps {
    count: usize,
    longest: Duration,
}

/// `optimizeAt`. None: it was stopped; it is asked for still.
fn analyze(conn: &mut Connection, now: DateTime<Utc>, stop: &dyn Fn() -> bool) -> Result<Option<Steps>, String> {
    put(conn, PENDING, "1").map_err(|e| format!("mark the statistics as due: {e}"))?;
    let targets: Vec<String> = conn
        .prepare(TARGETS)
        .and_then(|mut targets| targets.query_map([], |r| r.get(0))?.collect())
        .map_err(|e| format!("list what the statistics are made of: {e}"))?;
    let mut steps = Steps::default();
    for target in targets {
        if stop() {
            return Ok(None);
        }
        let started = Instant::now();
        conn.execute_batch(&format!("ANALYZE \"{}\"", target.replace('"', "\"\""))).map_err(|e| format!("make the statistics of {target}: {e}"))?;
        let took = started.elapsed();
        debug!(target, ms = took.as_millis() as u64, "statistics");
        steps.count += 1;
        steps.longest = steps.longest.max(took);
        std::thread::sleep(took.min(MAX_YIELD));
    }
    let noted = in_one(conn, |tx| {
        put(tx, LAST, &gotime::to_json(&now))?;
        put(tx, PENDING, "0")?;
        put(tx, FAILURES, "0")
    });
    noted.map_err(|e| format!("note that the statistics were made: {e}"))?;
    Ok(Some(steps))
}

/// `recordAnalyzeFailure`.
fn record_failure(conn: &mut Connection, now: DateTime<Utc>) -> rusqlite::Result<()> {
    in_one(conn, |tx| {
        let failures = failures(tx)?.max(0);
        put(tx, PENDING, "1")?;
        put(tx, FAILURES, &(failures + 1).to_string())?;
        put(tx, LAST_ATTEMPT, &gotime::to_json(&now))
    })
}

fn in_one(conn: &mut Connection, write: impl FnOnce(&Transaction) -> rusqlite::Result<()>) -> rusqlite::Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    write(&tx)?;
    tx.commit()
}

fn failures(conn: &Connection) -> rusqlite::Result<i64> {
    Ok(property(conn, FAILURES)?.and_then(|count| count.parse().ok()).unwrap_or(0))
}

/// Go's `time.RFC3339Nano`.
fn time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text).ok().map(|time| time.to_utc())
}

fn property(conn: &Connection, name: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM property WHERE id = ?1", [name], |r| r.get(0)).optional()
}

fn put(conn: &Connection, name: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute("INSERT INTO property (id, value) VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET value = excluded.value", [name, value]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;

    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    fn database(name: &str) -> (Folder, Arc<Db>) {
        let folder = std::env::temp_dir().join(format!("sonus-analyze-{name}-{}", crate::id::random_hex(6).unwrap()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("navidrome.db");
        crate::schema::create(&file, "/music").unwrap();
        (Folder(folder), Db::open(&file).unwrap())
    }

    fn songs(db: &Db, count: usize) {
        let insert = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1)
             INSERT INTO media_file (id, path, title, album_id, artist_id, library_id)
             SELECT printf('song%08d', i), printf('Artist %d/Album %d/%d.flac', i / 100, i / 10, i), 'Title ' || i, 'album' || (i / 10), 'artist' || (i / 100), 1 FROM n";
        db.write_blocking(|tx| {
            tx.execute_batch("PRAGMA defer_foreign_keys = ON")?;
            tx.execute(insert, [count as i64])
        })
        .unwrap();
    }

    fn set(db: &Db, name: &str, value: Option<&str>) {
        db.write_blocking(|tx| match value {
            Some(value) => put(tx, name, value),
            None => tx.execute("DELETE FROM property WHERE id = ?1", [name]).map(|_| ()),
        })
        .unwrap();
    }

    fn get(db: &Db, name: &str) -> Option<String> {
        db.read_blocking(|conn| property(conn, name)).unwrap()
    }

    fn at(text: &str) -> DateTime<Utc> {
        time(text).unwrap()
    }

    /// `optimize_test.go`'s cases.
    #[test]
    fn when_the_statistics_are_due() {
        let (_folder, db) = database("due");
        let now = at("2026-12-23T12:00:00Z");
        let due = || db.read_blocking(|conn| is_due(conn, now)).unwrap();
        assert!(due(), "never made");
        for (last, expected) in [
            ("2026-12-23T11:59:59.123456789Z", false),
            ("2026-12-22T12:00:00.1Z", false),
            ("2026-12-22T12:00:00Z", true),
            ("2026-12-22T14:00:00+01:00", false),
            ("2026-12-23T12:00:01Z", true),
            ("yesterday", true),
        ] {
            set(&db, LAST, Some(last));
            assert_eq!(due(), expected, "{last}");
        }
        set(&db, LAST, Some("2026-12-23T11:00:00Z"));
        set(&db, PENDING, Some("1"));
        assert!(due(), "asked for");
        for (failures, minutes, expected) in [
            ("1", 29, false),
            ("1", 30, true),
            ("2", 59, false),
            ("2", 60, true),
            ("3", 119, false),
            ("3", 120, true),
            ("4", 23 * 60, false),
            ("4", 24 * 60, true),
            ("99", 23 * 60, false),
            ("0", 1, true),
            ("many", 1, true),
            ("1", -5, true),
        ] {
            set(&db, FAILURES, Some(failures));
            set(&db, LAST_ATTEMPT, Some(&gotime::to_json(&(now - TimeDelta::minutes(minutes)))));
            assert_eq!(due(), expected, "{failures} failures, {minutes} minutes ago");
        }
    }

    #[test]
    fn step_by_step_the_statistics_are_those_of_a_whole_analyze() {
        let (_folder, db) = database("same");
        songs(&db, 3000);
        db.read_blocking(|conn| conn.query_row("SELECT count(*) FROM media_file", [], |r| r.get::<_, i64>(0))).unwrap();
        let now = at("2026-12-23T12:00:00.5Z");
        set(&db, PENDING, Some("1"));
        set(&db, FAILURES, Some("2"));
        assert_eq!(if_due(&db, now, &|| false), Ok(true));
        assert_eq!((get(&db, PENDING).as_deref(), get(&db, FAILURES).as_deref()), (Some("0"), Some("0")));
        assert_eq!(get(&db, LAST).as_deref(), Some("2026-12-23T12:00:00.5Z"), "as Go writes it");
        assert_eq!(if_due(&db, now, &|| false), Ok(false), "not twice");

        let statistics = |conn: &Connection| {
            conn.prepare("SELECT tbl || '|' || coalesce(idx, '') || '|' || stat FROM sqlite_stat1 ORDER BY 1")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()
        };
        let ours = db.read_blocking(statistics).unwrap();
        assert!(ours.iter().any(|line| line.starts_with("media_file|") && line.contains("|3000 ")), "{ours:?}");
        // (the marks themselves are rows of `property`: made before both)
        for name in [LAST, PENDING, FAILURES] {
            assert!(get(&db, name).is_some());
        }
        db.apart(|conn| conn.execute_batch("DROP TABLE sqlite_stat1; ANALYZE").map_err(|e| e.to_string())).unwrap();
        let whole = db.read_blocking(statistics).unwrap();
        let but_property = |lines: &[String]| lines.iter().filter(|line| !line.starts_with("property|")).cloned().collect::<Vec<_>>();
        assert_eq!(but_property(&ours), but_property(&whole));
    }

    #[test]
    fn the_servers_connections_plan_by_the_new_statistics() {
        let (_folder, db) = database("plan");
        songs(&db, 2000);
        // both columns have an index of their own; which one is worth using only the statistics tell
        db.write_blocking(|tx| {
            tx.execute_batch(
                "CREATE TABLE sonus_t (few INTEGER, many INTEGER); CREATE INDEX sonus_few ON sonus_t (few); CREATE INDEX sonus_many ON sonus_t (many);
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000) INSERT INTO sonus_t SELECT i % 2, i FROM n;",
            )
        })
        .unwrap();
        let plan = || {
            let sql = "EXPLAIN QUERY PLAN SELECT * FROM sonus_t WHERE few = 1 AND many = 7";
            db.read_blocking(|conn| conn.query_row(sql, [], |r| r.get::<_, String>(3))).unwrap()
        };
        plan();
        assert_eq!(if_due(&db, Utc::now(), &|| false), Ok(true));
        assert!(plan().contains("sonus_many"), "{}", plan());
    }

    #[test]
    fn a_failure_is_counted_and_a_stop_is_none() {
        let (_folder, db) = database("failure");
        let now = at("2026-12-23T12:00:00Z");
        let steps = std::cell::Cell::new(0);
        let stopped = if_due(&db, now, &|| {
            steps.set(steps.get() + 1);
            steps.get() > 3
        });
        assert_eq!(stopped, Ok(false));
        assert_eq!((get(&db, PENDING).as_deref(), get(&db, FAILURES), get(&db, LAST)), (Some("1"), None, None), "asked for still");

        // an index whose order this program does not know
        db.write_blocking(|tx| {
            tx.execute_batch("CREATE TABLE sonus_odd (a TEXT); CREATE INDEX sonus_odd_a ON sonus_odd (a COLLATE NATSORT); INSERT INTO sonus_odd VALUES ('x'), ('y')")?;
            tx.execute_batch("PRAGMA writable_schema = ON; UPDATE sqlite_schema SET sql = replace(sql, 'NATSORT', 'NOSORT') WHERE name = 'sonus_odd_a'; PRAGMA writable_schema = OFF")
        })
        .unwrap();
        db.renew();
        let why = if_due(&db, now, &|| false).unwrap_err();
        assert!(why.contains("sonus_odd_a"), "{why}");
        assert_eq!((get(&db, PENDING).as_deref(), get(&db, FAILURES).as_deref()), (Some("1"), Some("1")));
        assert_eq!(get(&db, LAST_ATTEMPT).as_deref(), Some("2026-12-23T12:00:00Z"));
        assert_eq!(if_due(&db, now + TimeDelta::minutes(10), &|| false), Ok(false), "not at once again");
        assert!(if_due(&db, now + TimeDelta::minutes(31), &|| false).is_err());
        assert_eq!(get(&db, FAILURES).as_deref(), Some("2"));
    }
}
