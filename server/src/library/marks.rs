//! `getSonusMarks`: what the user liked, rated and played since the last time a client asked (docs/protocol/connect.md,
//! Marks). A client that has the library in memory follows with it what happened on the user's other devices, without
//! reading the library again.

use std::collections::HashSet;

use chrono::Local;
use rusqlite::{OptionalExtension, Row, params};

use super::browse::parse_int;
use super::json::Json;
use super::query::{self, Annotations, QueryResult};
use super::{Reply, Scope};
use crate::gotime;

/// Clocks are not alike, and without the history of plays only the time a play began tells of it. An answer that holds more
/// than what changed does no harm: it says how things are.
const MARGIN_MS: i64 = 24 * 3600 * 1000;

/// What an answer gave to be asked with the next time: the time, and the last play that was written.
struct Since {
    time: i64,
    play: Option<i64>,
}

impl Since {
    fn parse(text: &str) -> Option<Since> {
        let (time, play) = text.split_once('.').map_or((text, None), |(time, play)| (time, parse_int(play)));
        parse_int(time).filter(|time| *time > 0).map(|time| Since { time, play })
    }
}

struct Mark {
    id: String,
    now: Annotations,
    /// The latest of its times; none: no time says when.
    last: Option<i64>,
}

impl Mark {
    fn from(row: &Row) -> rusqlite::Result<Mark> {
        let times = ["starred_at", "rated_at", "play_date"].map(|column| query::text(row, column));
        let last = times.iter().filter_map(|time| gotime::parse(time)).map(|time| time.timestamp_millis()).max();
        Ok(Mark { id: query::text(row, "item_id"), now: query::annotations(row), last })
    }

    fn write(&self, j: &mut Json) {
        j.begin_object();
        j.string("id", &self.id);
        if self.now.starred {
            j.time_some("starred", self.now.starred_at.as_deref());
        }
        j.int_ne("userRating", self.now.rating);
        j.int_ne("playCount", self.now.play_count);
        if self.now.play_count > 0 {
            j.time_some("played", self.now.play_date.as_deref());
        }
        j.end_object();
    }
}

/// The songs, albums and artists the user may see whose like, rating or plays changed since `since` (what the last answer
/// gave as `next`, or a time in ms; without it all that ever had one), each as it is now.
pub fn get_marks(scope: &Scope) -> QueryResult<Reply> {
    let since = std::str::from_utf8(scope.params.get("since")).ok().and_then(Since::parse);
    let (user, conn) = (&scope.viewer.id, scope.conn);
    // (all of it is read in one transaction: what is written meanwhile is for the next time)
    let last_play = conn.query_row("SELECT id FROM scrobbles WHERE user_id = ?1 ORDER BY id DESC LIMIT 1", [user], |row| row.get::<_, i64>(0));
    let next = format!("{}.{}", Local::now().timestamp_millis(), last_play.optional()?.unwrap_or(0));
    let mut lists = Vec::new();
    for (name, table, played) in [
        ("song", "media_file", "SELECT s.media_file_id FROM scrobbles s WHERE s.user_id = ?1 AND s.id > ?2"),
        ("album", "album", "SELECT m.album_id FROM scrobbles s JOIN media_file m ON m.id = s.media_file_id WHERE s.user_id = ?1 AND s.id > ?2"),
        (
            "artist",
            "artist",
            "SELECT a.artist_id FROM scrobbles s JOIN media_file_artists a ON a.media_file_id = s.media_file_id AND a.role = 'artist' WHERE s.user_id = ?1 AND s.id > ?2",
        ),
    ] {
        // (an annotation of a radio station is kept as a song's: it has no row in media_file)
        let visible = match (scope.viewer.library_filter(table), table) {
            (None, _) => String::new(),
            (Some(_), "artist") => " AND EXISTS (SELECT 1 FROM library_artist la JOIN user_library ul ON ul.library_id = la.library_id \
                                     WHERE la.artist_id = artist.id AND ul.user_id = ?1)"
                .to_string(),
            (Some(_), _) => format!(" AND {table}.library_id IN (SELECT ul.library_id FROM user_library ul WHERE ul.user_id = ?1)"),
        };
        let mut statement = conn.prepare_cached(&format!(
            "SELECT annotation.item_id AS item_id, {} FROM annotation JOIN {table} ON {table}.id = annotation.item_id \
             WHERE annotation.user_id = ?1 AND annotation.item_type = '{table}'{visible} ORDER BY annotation.item_id",
            query::annotation_columns(table, scope.options)
        ))?;
        let mut marks = statement.query_map([user], Mark::from)?.collect::<rusqlite::Result<Vec<_>>>()?;
        if let Some(since) = &since {
            // a play is written with the time it began, which may be long before
            let played: HashSet<String> = match since.play {
                Some(play) => conn.prepare_cached(played)?.query_map(params![user, play], |row| Ok(query::text(row, 0)))?.collect::<rusqlite::Result<_>>()?,
                None => HashSet::new(),
            };
            let from = since.time.saturating_sub(MARGIN_MS);
            marks.retain(|mark| played.contains(&mark.id) || mark.last.is_none_or(|last| last >= from));
        }
        lists.push((name, marks));
    }
    let mut j = Json::new();
    j.object("sonusMarks", |j| {
        j.string("next", &next);
        for (name, marks) in &lists {
            j.array(name, marks, |j, mark| mark.write(j));
        }
    });
    Ok(Reply::ok(j.finish()))
}
