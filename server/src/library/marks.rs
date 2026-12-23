//! `getSonusMarks`: what the user liked, rated and played since a time (docs/protocol/connect.md, Marks). A client that has
//! the library in memory follows with it what happened on the user's other devices, without reading the library again.

use chrono::Local;
use rusqlite::Row;

use super::browse::int_or;
use super::json::Json;
use super::query::{self, QueryResult};
use super::{Reply, Scope};
use crate::gotime;

/// A play is written with the time it began, some time after that; and clocks are not alike. What was asked for before does
/// no harm: an answer says how things are, not what changed.
const MARGIN_MS: i64 = 24 * 3600 * 1000;

struct Mark {
    id: String,
    starred: bool,
    starred_at: String,
    rating: i64,
    rated_at: String,
    play_count: i64,
    play_date: String,
}

impl Mark {
    fn from(row: &Row) -> rusqlite::Result<Mark> {
        Ok(Mark {
            id: query::text(row, 0),
            starred: query::truthy(row.get_ref(1)?),
            starred_at: query::text(row, 2),
            rating: query::integer(row.get_ref(3)?),
            rated_at: query::text(row, 4),
            play_count: query::integer(row.get_ref(5)?),
            play_date: query::text(row, 6),
        })
    }

    /// Whether something of it may be later than `from` (ms): also when no time says when.
    fn since(&self, from: i64) -> bool {
        let times = [&self.starred_at, &self.rated_at, &self.play_date];
        times.iter().filter_map(|time| gotime::parse(time)).map(|time| time.timestamp_millis()).max().is_none_or(|last| last >= from)
    }

    fn write(&self, j: &mut Json) {
        j.begin_object();
        j.string("id", &self.id);
        if self.starred {
            j.time_some("starred", gotime::stored_to_json(&self.starred_at).as_deref());
        }
        j.int_ne("userRating", self.rating);
        j.int_ne("playCount", self.play_count);
        if self.play_count > 0 {
            j.time_some("played", gotime::stored_to_json(&self.play_date).as_deref());
        }
        j.end_object();
    }
}

/// The songs, albums and artists the user may see whose like, rating or plays changed since `since` (ms; none: all that ever
/// had one), each as it is now, and the time to ask from the next time.
pub fn get_marks(scope: &Scope) -> QueryResult<Reply> {
    let since = int_or(scope.params, "since", 0);
    let now = Local::now().timestamp_millis();
    let mut j = Json::new();
    let mut lists = Vec::new();
    for (name, table) in [("song", "media_file"), ("album", "album"), ("artist", "artist")] {
        // (an annotation of a radio station is kept as a song's: it has no row in media_file)
        let visible = match (scope.viewer.library_filter(table), table) {
            (None, _) => String::new(),
            (Some(_), "artist") => " AND EXISTS (SELECT 1 FROM library_artist la JOIN user_library ul ON ul.library_id = la.library_id \
                                     WHERE la.artist_id = t.id AND ul.user_id = ?1)"
                .to_string(),
            (Some(_), _) => " AND t.library_id IN (SELECT ul.library_id FROM user_library ul WHERE ul.user_id = ?1)".to_string(),
        };
        let mut statement = scope.conn.prepare_cached(&format!(
            "SELECT a.item_id, a.starred, a.starred_at, a.rating, a.rated_at, a.play_count, a.play_date \
             FROM annotation a JOIN {table} t ON t.id = a.item_id \
             WHERE a.user_id = ?1 AND a.item_type = '{table}'{visible} ORDER BY a.item_id"
        ))?;
        let marks = statement.query_map([&scope.viewer.id], Mark::from)?.collect::<rusqlite::Result<Vec<_>>>()?;
        lists.push((name, marks));
    }
    j.object("sonusMarks", |j| {
        j.int("now", now);
        for (name, marks) in &lists {
            j.array(name, marks.iter().filter(|mark| since <= 0 || mark.since(since.saturating_sub(MARGIN_MS))), |j, mark| mark.write(j));
        }
    });
    Ok(Reply::ok(j.finish()))
}
