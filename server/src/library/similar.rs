//! Songs like a song (`getSimilarSongs2`, what the clients' "start radio" plays), worked out from this library alone
//! (`docs/navidrome-retirement.md`, 3.3). Navidrome asks Deezer for related artists and their best known songs and looks
//! for those here; on the owner's library that adds next to nothing to what the library itself says.
//!
//! A song counts for each thing it shares with the one asked about: an artist, a genre, a playlist the user may see. A
//! genre or playlist counts for less the more songs it holds, so one huge playlist does not drown the rest. Songs the
//! user likes or plays count a little more. Then songs are drawn at random, a higher count more likely, and no artist
//! gets more than a third while there are others. Nothing shared at all: songs from the whole library.

use std::collections::HashMap;

use rusqlite::params_from_iter;
use rusqlite::types::Value;

use super::browse::{int_or, required};
use super::catalog;
use super::json::Json;
use super::query::{self, Cond, ListOptions, QueryError};
use super::{NOT_FOUND, Reply, Scope, entities};

/// How many songs are answered with when the client does not say, and at most (Navidrome's numbers).
const DEFAULT_COUNT: i64 = 50;
const MAX_COUNT: i64 = 500;

/// How many songs of an album, artist or playlist stand for it.
const SEEDS: usize = 5;

const SAME_ARTIST: f64 = 3.0;
const SAME_GENRE: f64 = 2.0;
const SAME_PLAYLIST: f64 = 2.0;
/// Within three years of the song.
const SAME_TIME: f64 = 0.5;
const LIKED: f64 = 0.6;
const PLAYED: f64 = 0.4;

/// Names that stand for no artist in particular.
const NOBODY: &str = "'[Unknown Artist]', 'Various Artists'";

/// `getSimilarSongs2`.
pub fn get_similar_songs2(scope: &Scope) -> Result<Reply, QueryError> {
    let id = match required(scope.params, "id") {
        Ok(id) => id,
        Err(reply) => return Ok(reply),
    };
    let count = int_or(scope.params, "count", DEFAULT_COUNT).clamp(0, MAX_COUNT) as usize;
    let Some(seeds) = seeds(scope, id)? else { return Ok(Reply::error(NOT_FOUND, "data not found")) };
    let picked = if count == 0 { Vec::new() } else { similar(scope, &seeds, count, &mut Random::new())? };
    let songs = load(scope, &picked)?;
    if let Some(left) = scope.leave_if(!entities::songs_are_answerable(&songs), "a song whose content type Go takes from the system") {
        return Ok(left);
    }
    let mut j = Json::new();
    j.key("similarSongs2");
    j.begin_object();
    j.array_ne("song", &songs, |j, song| entities::song(j, song, &scope.context));
    j.end_object();
    Ok(Reply::ok(j.finish()))
}

fn marks(n: usize) -> String {
    vec!["?"; n].join(",")
}

fn ids(scope: &Scope, sql: &str, args: Vec<Value>) -> Result<Vec<String>, QueryError> {
    let mut statement = scope.conn.prepare_cached(sql)?;
    let found = statement.query_map(params_from_iter(args), |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(found)
}

/// The songs an id stands for: the song itself, or some of an album's, an artist's or a playlist's. None: the user has
/// nothing by that id.
fn seeds(scope: &Scope, id: &str) -> Result<Option<Vec<String>>, QueryError> {
    let library = scope.viewer.library_filter("media_file");
    let some_of = |what: Cond, limit: usize| {
        let mut args = what.args;
        let mut sql = format!("SELECT media_file.id FROM media_file WHERE {}", what.sql);
        if let Some(library) = &library {
            sql.push_str(&format!(" AND {}", library.sql));
            args.extend(library.args.iter().cloned());
        }
        sql.push_str(&format!(" ORDER BY random() LIMIT {limit}"));
        ids(scope, &sql, args)
    };
    let id_value = || Value::Text(id.to_string());
    let mut kinds = vec![
        (Cond::eq("media_file.id", id_value()), 1),
        (Cond::eq("missing = 0 AND album_id", id_value()), SEEDS),
        (
            Cond::new(
                "missing = 0 AND media_file.id IN (SELECT media_file_id FROM media_file_artists WHERE artist_id = ? AND role IN ('artist', 'albumartist'))",
                vec![id_value()],
            ),
            SEEDS,
        ),
    ];
    if !catalog::playlists(scope.conn, scope.viewer, scope.options, Some(id), None)?.is_empty() {
        kinds.push((Cond::new("missing = 0 AND media_file.id IN (SELECT media_file_id FROM playlist_tracks WHERE playlist_id = ?)", vec![id_value()]), SEEDS));
    }
    for (what, limit) in kinds {
        let found = some_of(what, limit)?;
        if !found.is_empty() {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// What one of the user's songs is weighed with.
struct Known {
    artist: String,
    year: i64,
    played: bool,
    liked: bool,
    disliked: bool,
}

/// What a thing `n` of `all` songs share says of them: 1 for the rarest, towards 0 for what everything has.
fn rarity(n: i64, all: usize) -> f64 {
    (1.0 - (n.max(1) as f64).ln() / ((all + 1) as f64).ln()).clamp(0.1, 1.0)
}

/// Up to `count` ids of songs like the seeds, in the order drawn.
fn similar(scope: &Scope, seeds: &[String], count: usize, random: &mut Random) -> Result<Vec<String>, QueryError> {
    let seed_args = || seeds.iter().map(|id| Value::Text(id.clone())).collect::<Vec<_>>();
    let seed_marks = marks(seeds.len());

    // every song the user may see
    let mut args = vec![Value::Text(scope.viewer.id.clone())];
    let mut sql = String::from(
        "SELECT media_file.id, media_file.artist_id, media_file.year, coalesce(a.play_count, 0), coalesce(a.starred, 0), coalesce(a.rating, 0) FROM media_file \
         LEFT JOIN annotation a ON a.item_id = media_file.id AND a.item_type = 'media_file' AND a.user_id = ? WHERE missing = 0",
    );
    if let Some(library) = scope.viewer.library_filter("media_file") {
        sql.push_str(&format!(" AND {}", library.sql));
        args.extend(library.args);
    }
    let mut statement = scope.conn.prepare_cached(&sql)?;
    let known = statement
        .query_map(params_from_iter(args), |r| {
            let (plays, starred, rating): (i64, bool, i64) = (r.get(3)?, r.get(4)?, r.get(5)?);
            let song = Known {
                artist: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                year: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                played: plays > 0,
                liked: starred || rating >= 4,
                disliked: rating == 1,
            };
            Ok((r.get::<_, String>(0)?, song))
        })?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    let mut shared: HashMap<String, f64> = HashMap::new();
    let mut add = |songs: Vec<String>, worth: f64| {
        for id in songs {
            *shared.entry(id).or_default() += worth;
        }
    };

    add(
        ids(
            scope,
            &format!(
                "SELECT DISTINCT media_file_id FROM media_file_artists WHERE role IN ('artist', 'albumartist') AND artist_id IN \
                 (SELECT x.artist_id FROM media_file_artists x JOIN artist ON artist.id = x.artist_id \
                  WHERE x.role IN ('artist', 'albumartist') AND x.media_file_id IN ({seed_marks}) AND artist.name NOT IN ({NOBODY}))"
            ),
            seed_args(),
        )?,
        SAME_ARTIST,
    );
    let (playlists, theirs) = {
        let visible = catalog::playlist_filter(scope.viewer);
        let mut args = seed_args();
        args.extend(visible.args);
        (
            format!(
                "SELECT DISTINCT playlist_id FROM playlist_tracks WHERE media_file_id IN ({seed_marks}) AND playlist_id IN (SELECT id FROM playlist WHERE {})",
                visible.sql
            ),
            args,
        )
    };
    let genres = format!(
        "SELECT DISTINCT t.tag_id FROM media_file_tags t JOIN tag ON tag.id = t.tag_id WHERE tag.tag_name = 'genre' AND t.media_file_id IN ({seed_marks})"
    );
    for (groups, args, songs_of, worth) in [
        (genres, seed_args(), "SELECT DISTINCT media_file_id FROM media_file_tags WHERE tag_id = ?", SAME_GENRE),
        (playlists, theirs, "SELECT DISTINCT media_file_id FROM playlist_tracks WHERE playlist_id = ?", SAME_PLAYLIST),
    ] {
        for group in ids(scope, &groups, args)? {
            let songs = ids(scope, songs_of, vec![Value::Text(group)])?;
            let worth = worth * rarity(songs.len() as i64, known.len());
            add(songs, worth);
        }
    }

    let years: Vec<i64> = seeds.iter().filter_map(|id| known.get(id)).map(|song| song.year).filter(|year| *year > 0).collect();
    let mut weighed: Vec<(&str, &str, f64)> = Vec::new();
    for (id, song) in known.iter().filter(|(id, _)| !seeds.contains(id)) {
        // nothing shared with anything: any song is as good as another
        let mut worth = if shared.is_empty() { 1.0 } else { shared.get(id).copied().unwrap_or(0.0) };
        if worth <= 0.0 {
            continue;
        }
        if song.year > 0 && years.iter().any(|year| (year - song.year).abs() <= 3) {
            worth += SAME_TIME;
        }
        worth += if song.liked { LIKED } else { 0.0 } + if song.played { PLAYED } else { 0.0 };
        weighed.push((id, &song.artist, if song.disliked { worth * 0.2 } else { worth }));
    }
    if weighed.is_empty() {
        // only the song itself shares anything with it
        weighed = known.iter().filter(|(id, _)| !seeds.contains(id)).map(|(id, song)| (id.as_str(), song.artist.as_str(), 1.0)).collect();
    }
    Ok(draw(weighed, count, random))
}

/// Draws `count` songs, each `(id, artist, worth)`, without putting any back, the chance growing with the square of the
/// worth; one artist gets at most a third of them as long as others are left.
fn draw(mut songs: Vec<(&str, &str, f64)>, count: usize, random: &mut Random) -> Vec<String> {
    // the same numbers give the same songs, whatever order the database (a hash map) had them in
    songs.sort_by(|a, b| a.0.cmp(b.0));
    // Efraimidis and Spirakis: the largest of u^(1/w) are such a draw
    let mut drawn: Vec<(f64, &str, &str)> = songs.into_iter().map(|(id, artist, worth)| (random.unit().powf(1.0 / (worth * worth)), id, artist)).collect();
    drawn.sort_by(|a, b| b.0.total_cmp(&a.0));
    let most = (count / 3).max(1);
    let mut taken: HashMap<&str, usize> = HashMap::new();
    let (mut picked, mut over) = (Vec::with_capacity(count), Vec::new());
    for (_, id, artist) in drawn {
        let of_theirs = taken.entry(artist).or_default();
        if *of_theirs < most {
            *of_theirs += 1;
            picked.push(id.to_string());
        } else {
            over.push(id.to_string());
        }
        if picked.len() == count {
            break;
        }
    }
    let missing = count - picked.len();
    picked.extend(over.into_iter().take(missing));
    picked
}

/// The songs by these ids, in their order.
fn load(scope: &Scope, picked: &[String]) -> Result<Vec<query::Song>, QueryError> {
    if picked.is_empty() {
        return Ok(Vec::new());
    }
    let filter = Cond::is_in("media_file.id", picked.iter().map(|id| Value::Text(id.clone())).collect());
    let mut songs = query::songs(scope.conn, scope.viewer, scope.options, &ListOptions { filter: Some(filter), ..ListOptions::default() })?;
    let place: HashMap<&str, usize> = picked.iter().enumerate().map(|(at, id)| (id.as_str(), at)).collect();
    songs.sort_by_key(|song| place.get(song.id.as_str()).copied().unwrap_or(usize::MAX));
    Ok(songs)
}

/// Random numbers for a draw (splitmix64): nothing secret hangs on them.
struct Random(u64);

impl Random {
    fn new() -> Random {
        let mut seed = [0u8; 8];
        if getrandom::fill(&mut seed).is_err() {
            seed = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0)).to_le_bytes();
        }
        Random(u64::from_le_bytes(seed))
    }

    /// Between 0 and 1, neither of them.
    fn unit(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (((z ^ (z >> 31)) >> 12) as f64 + 0.5) / (1u64 << 52) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_many_songs_share_says_less() {
        assert_eq!(rarity(1, 2000), 1.0);
        assert!(rarity(20, 2000) > rarity(700, 2000));
        assert!(rarity(700, 2000) < 0.2);
        assert_eq!(rarity(2000, 2000), 0.1, "never nothing");
        assert_eq!(rarity(5, 1), 0.1, "a library of one song");
    }

    #[test]
    fn a_higher_worth_is_drawn_more_often_and_no_artist_takes_over() {
        // twenty songs of one artist worth much, twenty of twenty others worth little
        let ids: Vec<(String, String, f64)> =
            (0..40).map(|i| if i < 20 { (format!("a{i:02}"), "one".to_string(), 3.0) } else { (format!("b{i:02}"), format!("artist {i}"), 1.0) }).collect();
        let songs = || ids.iter().map(|(id, artist, worth)| (id.as_str(), artist.as_str(), *worth)).collect::<Vec<_>>();
        let mut random = Random(7);
        let mut firsts = 0;
        for _ in 0..200 {
            let drawn = draw(songs(), 12, &mut random);
            assert_eq!(drawn.len(), 12);
            assert_eq!(drawn.iter().collect::<std::collections::HashSet<_>>().len(), 12, "none twice");
            assert!(drawn.iter().filter(|id| id.starts_with('a')).count() <= 4, "a third at most");
            firsts += usize::from(drawn[0].starts_with('a'));
        }
        assert!(firsts > 150, "worth nine times the chance: first in {firsts} of 200");
        // not enough others: the artist's own fill it up
        let few: Vec<_> = songs().into_iter().take(22).collect();
        let drawn = draw(few, 12, &mut random);
        assert_eq!(drawn.len(), 12);
        assert_eq!(draw(songs().into_iter().take(3).collect(), 12, &mut random).len(), 3, "no more than there are");
        assert!(draw(Vec::new(), 12, &mut random).is_empty());
        assert_eq!(draw(songs(), 12, &mut Random(1)), draw(songs(), 12, &mut Random(1)), "the numbers alone decide");
    }

    #[test]
    fn random_numbers_are_spread_between_0_and_1() {
        let mut random = Random(0);
        let all: Vec<f64> = (0..10_000).map(|_| random.unit()).collect();
        assert!(all.iter().all(|n| *n > 0.0 && *n < 1.0));
        let mean = all.iter().sum::<f64>() / all.len() as f64;
        assert!((mean - 0.5).abs() < 0.02, "{mean}");
    }
}
