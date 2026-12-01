//! Ported from Navidrome (GPL-3.0), © the Navidrome authors: how the frozen Go reads `media_file` and `album` rows back
//! (`persistence/mediafile_repository.go::PostScan`, `album_repository.go::PostScan`, go-sqlite3's time parsing) and
//! compares them (`model/mediafile.go::Equals`, `model/album.go::Equals`, both `gohugoio/hashstructure` hashes).
//!
//! A full scan into Go's database works on rows as Go reads them: phase 2 moves a row loaded from the database, phase
//! 3 aggregates an album from its tracks as loaded. What Go loads is not what it wrote: participants come back with
//! their ids and names only (no sort names, so names-based columns written from them differ from the first write), a
//! track's `genre` is set from its tags, and every time is parsed and written again in go-sqlite3's format.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, FixedOffset, Local, Offset, Utc};
use rusqlite::{Connection, Row};
use serde_json::Value;

use super::metadata::{Artist, MediaFile, Participant, Participants, Tag, Tags};
use crate::gotime;

/// A time as go-sqlite3 hands it to Go: the instant and the offset written in the text (UTC when there is none). Go
/// writes such a time back in its canonical form, and `hashstructure` tells two times apart by instant and offset
/// (`time.Time.MarshalBinary`), which the canonical text holds exactly.
pub fn canonical_time(text: &str) -> Option<String> {
    let instant = gotime::parse(text)?;
    Some(gotime::format(&instant.with_timezone(&stored_offset(text))))
}

/// The offset a stored time was written with (`+00:00` for `Z` or none).
pub fn stored_offset(text: &str) -> FixedOffset {
    let utc = FixedOffset::east_opt(0).unwrap_or_else(|| Utc.fix());
    let trimmed = text.trim_end_matches('Z');
    let Some(at) = trimmed.rfind(['+', '-']).filter(|at| *at > 10) else { return utc };
    let Some((hours, minutes)) = trimmed[at + 1..].split_once(':') else { return utc };
    let (Ok(h), Ok(m)) = (hours.parse::<i32>(), minutes.parse::<i32>()) else { return utc };
    let seconds = h * 3600 + m * 60;
    FixedOffset::east_opt(if trimmed.as_bytes()[at] == b'-' { -seconds } else { seconds }).unwrap_or(utc)
}

/// Whether a stored time is Go's zero time (what go-sqlite3 also gives for a text it cannot parse).
pub fn is_zero_text(text: &str) -> bool {
    gotime::parse(text).is_none_or(|t| crate::scanner::tempdb::is_go_zero(&t))
}

/// A time read from Go's database: its stored text and, when it parses, its instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTime {
    pub text: String,
    pub at: Option<DateTime<Utc>>,
}

impl StoredTime {
    pub fn new(text: String) -> Self {
        let at = gotime::parse(&text);
        Self { text, at }
    }

    /// Go's zero time, or a text go-sqlite3 cannot parse (it then gives the zero time).
    pub fn is_zero(&self) -> bool {
        self.at.is_none_or(|t| crate::scanner::tempdb::is_go_zero(&t))
    }

    /// How Go writes this time back.
    pub fn canonical(&self) -> String {
        if self.is_zero() { gotime::ZERO.to_string() } else { canonical_time(&self.text).unwrap_or_else(|| self.text.clone()) }
    }

    fn instant(&self) -> DateTime<Utc> {
        self.at.unwrap_or(DateTime::<Utc>::MIN_UTC)
    }

    /// `model/mediafile.go::newer`: `t1` when it is after `t2`, else `t2` (a tie keeps `t2`).
    pub fn newer(t1: Option<StoredTime>, t2: &StoredTime) -> StoredTime {
        match t1 {
            Some(t1) if !t1.is_zero() && (t2.is_zero() || t1.instant() > t2.instant()) => t1,
            _ => t2.clone(),
        }
    }

    /// `model/mediafile.go::older`: skips a zero time; else `t2` when `t1` is after it (a tie keeps `t1`).
    pub fn older(t1: Option<StoredTime>, t2: &StoredTime) -> Option<StoredTime> {
        match t1 {
            None => Some(t2.clone()),
            Some(t1) if t1.is_zero() => Some(t2.clone()),
            Some(t1) if t2.is_zero() => Some(t1),
            Some(t1) => Some(if t1.instant() > t2.instant() { t2.clone() } else { t1 }),
        }
    }

    fn local(&self) -> DateTime<Local> {
        self.at.map(|t| t.with_timezone(&Local)).unwrap_or_else(|| DateTime::<Utc>::MIN_UTC.with_timezone(&Local))
    }
}

/// A `media_file` row as Go loads it (`dbMediaFile` and its `PostScan`).
#[derive(Debug, Clone)]
pub struct DbTrack {
    pub rowid: i64,
    pub mf: MediaFile,
    /// `PostScan` sets `Genre` from the tags (the first genre), so a row Go writes back from what it loaded carries it.
    pub genre: String,
    pub probe_data: String,
    pub birth_time: StoredTime,
    pub created_at: StoredTime,
    pub updated_at: StoredTime,
}

/// The `media_file` columns [`DbTrack`] reads, in [`read_track`]'s order.
pub const TRACK_COLUMNS: &str = "rowid, id, pid, library_id, folder_id, path, title, album, artist_id, artist, album_artist_id, album_artist, album_id, \
     has_cover_art, track_number, disc_number, disc_subtitle, year, date, original_year, original_date, release_year, release_date, size, suffix, \
     duration, bit_rate, sample_rate, bit_depth, channels, codec, probe_data, sort_title, sort_album_name, sort_artist_name, \
     sort_album_artist_name, order_title, order_album_name, order_artist_name, order_album_artist_name, compilation, comment, lyrics, bpm, \
     explicit_status, catalog_num, mbz_recording_id, mbz_release_track_id, mbz_album_id, mbz_release_group_id, mbz_artist_id, \
     mbz_album_artist_id, mbz_album_type, mbz_album_comment, rg_album_gain, rg_album_peak, rg_track_gain, rg_track_peak, tags, participants, \
     missing, birth_time, created_at, updated_at";

fn text(row: &Row<'_>, i: usize) -> rusqlite::Result<String> {
    use rusqlite::types::ValueRef;
    Ok(match row.get_ref(i)? {
        ValueRef::Text(t) | ValueRef::Blob(t) => String::from_utf8_lossy(t).into_owned(),
        ValueRef::Integer(n) => n.to_string(),
        ValueRef::Real(f) => f.to_string(),
        ValueRef::Null => String::new(),
    })
}

fn int(row: &Row<'_>, i: usize) -> rusqlite::Result<i64> {
    use rusqlite::types::ValueRef;
    Ok(match row.get_ref(i)? {
        ValueRef::Integer(n) => n,
        ValueRef::Real(f) => f as i64,
        ValueRef::Text(t) => String::from_utf8_lossy(t).trim().parse().unwrap_or(0),
        _ => 0,
    })
}

fn int32(row: &Row<'_>, i: usize) -> rusqlite::Result<i32> {
    Ok(i32::try_from(int(row, i)?).unwrap_or(0))
}

fn opt_int(row: &Row<'_>, i: usize) -> rusqlite::Result<Option<i32>> {
    use rusqlite::types::ValueRef;
    Ok(match row.get_ref(i)? {
        ValueRef::Null => None,
        _ => Some(int32(row, i)?),
    })
}

fn real(row: &Row<'_>, i: usize) -> rusqlite::Result<f64> {
    use rusqlite::types::ValueRef;
    Ok(match row.get_ref(i)? {
        ValueRef::Integer(n) => n as f64,
        ValueRef::Real(f) => f,
        _ => 0.0,
    })
}

fn opt_real(row: &Row<'_>, i: usize) -> rusqlite::Result<Option<f64>> {
    use rusqlite::types::ValueRef;
    Ok(match row.get_ref(i)? {
        ValueRef::Null => None,
        _ => Some(real(row, i)?),
    })
}

/// The `tags` column back to `model.Tags` (`unmarshalTags`: each name's values in the stored order).
pub fn parse_tags(json: &str) -> Tags {
    let mut out = Tags::default();
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(json) {
        for (name, list) in map {
            let values: Vec<String> =
                list.as_array().map(|a| a.iter().filter_map(|t| t.get("value").and_then(Value::as_str).map(str::to_string)).collect()).unwrap_or_default();
            out.0.insert(name, values);
        }
    }
    out
}

/// The `participants` column back to `model.Participants` (`unmarshalParticipants`: id, name and sub-role only).
pub fn parse_participants(json: &str) -> Participants {
    let mut out = Participants::default();
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(json) {
        for (role, list) in map {
            let items: Vec<Participant> = list
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|p| {
                            let s = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                            Participant {
                                artist: Artist {
                                    id: s("id"),
                                    name: s("name"),
                                    sort_artist_name: String::new(),
                                    order_artist_name: String::new(),
                                    mbz_artist_id: String::new(),
                                },
                                sub_role: s("subRole"),
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            out.0.insert(role, items);
        }
    }
    out
}

/// One `media_file` row selected with [`TRACK_COLUMNS`].
pub fn read_track(row: &Row<'_>) -> rusqlite::Result<DbTrack> {
    let birth_time = StoredTime::new(text(row, 61)?);
    let created_at = StoredTime::new(text(row, 62)?);
    let updated_at = StoredTime::new(text(row, 63)?);
    let tags = parse_tags(&text(row, 58)?);
    let genre = tags.values("genre").first().cloned().unwrap_or_default();
    let mf = MediaFile {
        id: text(row, 1)?,
        pid: text(row, 2)?,
        library_id: int32(row, 3)?,
        folder_id: text(row, 4)?,
        path: text(row, 5)?,
        title: text(row, 6)?,
        album: text(row, 7)?,
        artist_id: text(row, 8)?,
        artist: text(row, 9)?,
        album_artist_id: text(row, 10)?,
        album_artist: text(row, 11)?,
        album_id: text(row, 12)?,
        has_cover_art: int(row, 13)? != 0,
        track_number: int32(row, 14)?,
        disc_number: int32(row, 15)?,
        disc_subtitle: text(row, 16)?,
        year: int32(row, 17)?,
        date: text(row, 18)?,
        original_year: int32(row, 19)?,
        original_date: text(row, 20)?,
        release_year: int32(row, 21)?,
        release_date: text(row, 22)?,
        size: int(row, 23)?,
        suffix: text(row, 24)?,
        // Go reads the REAL into a float32 field.
        duration: real(row, 25)? as f32,
        bit_rate: int32(row, 26)?,
        sample_rate: int32(row, 27)?,
        bit_depth: opt_int(row, 28)?,
        channels: int32(row, 29)?,
        codec: text(row, 30)?,
        sort_title: text(row, 32)?,
        sort_album_name: text(row, 33)?,
        sort_artist_name: text(row, 34)?,
        sort_album_artist_name: text(row, 35)?,
        order_title: text(row, 36)?,
        order_album_name: text(row, 37)?,
        order_artist_name: text(row, 38)?,
        order_album_artist_name: text(row, 39)?,
        compilation: int(row, 40)? != 0,
        comment: text(row, 41)?,
        lyrics: text(row, 42)?,
        bpm: opt_int(row, 43)?,
        explicit_status: text(row, 44)?,
        catalog_num: text(row, 45)?,
        mbz_recording_id: text(row, 46)?,
        mbz_release_track_id: text(row, 47)?,
        mbz_album_id: text(row, 48)?,
        mbz_release_group_id: text(row, 49)?,
        mbz_artist_id: text(row, 50)?,
        mbz_album_artist_id: text(row, 51)?,
        mbz_album_type: text(row, 52)?,
        mbz_album_comment: text(row, 53)?,
        rg_album_gain: opt_real(row, 54)?,
        rg_album_peak: opt_real(row, 55)?,
        rg_track_gain: opt_real(row, 56)?,
        rg_track_peak: opt_real(row, 57)?,
        tags,
        participants: parse_participants(&text(row, 59)?),
        missing: int(row, 60)? != 0,
        birth_time: birth_time.local(),
        created_at: created_at.local(),
        updated_at: updated_at.local(),
    };
    Ok(DbTrack { rowid: int(row, 0)?, mf, genre, probe_data: text(row, 31)?, birth_time, created_at, updated_at })
}

/// `media_file` rows matching `where_sql` (its parameters `params`), in the order `order_sql` gives.
pub fn load_tracks(conn: &Connection, where_sql: &str, params: &[&dyn rusqlite::ToSql], order_sql: &str) -> rusqlite::Result<Vec<DbTrack>> {
    let sql = format!("SELECT {TRACK_COLUMNS} FROM media_file WHERE {where_sql} {order_sql}");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params, read_track)?;
    rows.collect()
}

/// `0` for a nil pointer, as `hashstructure`'s `ZeroNil` and `IgnoreZeroValue` compare it.
fn zn_i(v: Option<i32>) -> i32 {
    v.unwrap_or(0)
}

fn zn_f(v: Option<f64>) -> u64 {
    v.unwrap_or(0.0).to_bits()
}

/// `model.Tags.Hash`: the sorted tag ids.
fn tags_key(t: &Tags) -> Vec<String> {
    let mut ids: Vec<String> = t.0.iter().flat_map(|(name, values)| values.iter().map(move |v| Tag::new(name, v).id)).collect();
    ids.sort();
    ids
}

/// `model.Participants.Hash`: per role the sorted `subRole:id`, roles sorted.
fn participants_key(p: &Participants) -> Vec<String> {
    let mut out: Vec<String> =
        p.0.iter()
            .filter(|(_, list)| !list.is_empty())
            .map(|(role, list)| {
                let mut ids: Vec<String> = list.iter().map(|x| format!("{}:{}", x.sub_role, x.artist.id)).collect();
                ids.sort();
                format!("{role}:{}", ids.join("/"))
            })
            .collect();
    out.sort();
    out
}

/// `model.MediaFile.Equals` for two rows as loaded: every field not marked `hash:"ignore"` (so not the id, pid, path,
/// folder, album id, times, missing flag or probe data), plus the tags and the participants by id and role.
pub fn track_equals(a: &DbTrack, b: &DbTrack) -> bool {
    let (x, y) = (&a.mf, &b.mf);
    x.title == y.title
        && x.album == y.album
        && x.artist_id == y.artist_id
        && x.artist == y.artist
        && x.album_artist_id == y.album_artist_id
        && x.album_artist == y.album_artist
        && x.has_cover_art == y.has_cover_art
        && x.track_number == y.track_number
        && x.disc_number == y.disc_number
        && x.disc_subtitle == y.disc_subtitle
        && x.year == y.year
        && x.date == y.date
        && x.original_year == y.original_year
        && x.original_date == y.original_date
        && x.release_year == y.release_year
        && x.release_date == y.release_date
        && x.size == y.size
        && x.suffix == y.suffix
        && x.duration.to_bits() == y.duration.to_bits()
        && x.bit_rate == y.bit_rate
        && x.sample_rate == y.sample_rate
        && zn_i(x.bit_depth) == zn_i(y.bit_depth)
        && x.channels == y.channels
        && x.codec == y.codec
        && a.genre == b.genre
        && x.tags.values("genre") == y.tags.values("genre")
        && x.sort_title == y.sort_title
        && x.sort_album_name == y.sort_album_name
        && x.sort_artist_name == y.sort_artist_name
        && x.sort_album_artist_name == y.sort_album_artist_name
        && x.order_title == y.order_title
        && x.order_album_name == y.order_album_name
        && x.order_artist_name == y.order_artist_name
        && x.order_album_artist_name == y.order_album_artist_name
        && x.compilation == y.compilation
        && x.comment == y.comment
        && x.lyrics == y.lyrics
        && zn_i(x.bpm) == zn_i(y.bpm)
        && x.explicit_status == y.explicit_status
        && x.catalog_num == y.catalog_num
        && x.mbz_recording_id == y.mbz_recording_id
        && x.mbz_release_track_id == y.mbz_release_track_id
        && x.mbz_album_id == y.mbz_album_id
        && x.mbz_release_group_id == y.mbz_release_group_id
        && x.mbz_artist_id == y.mbz_artist_id
        && x.mbz_album_artist_id == y.mbz_album_artist_id
        && x.mbz_album_type == y.mbz_album_type
        && x.mbz_album_comment == y.mbz_album_comment
        && zn_f(x.rg_album_gain) == zn_f(y.rg_album_gain)
        && zn_f(x.rg_album_peak) == zn_f(y.rg_album_peak)
        && zn_f(x.rg_track_gain) == zn_f(y.rg_track_gain)
        && zn_f(x.rg_track_peak) == zn_f(y.rg_track_peak)
        && tags_key(&x.tags) == tags_key(&y.tags)
        && participants_key(&x.participants) == participants_key(&y.participants)
}

/// `utils.BaseName`: the file name without its extension (`path.Ext`: from the last dot of the last element).
pub fn base_name(path: &str) -> &str {
    let file = path.rsplit('/').next().unwrap_or(path);
    match file.rfind('.') {
        Some(at) => &file[..at],
        None => file,
    }
}

/// The `model.Album` fields `Equals` hashes, as compared values (`hashstructure` with `IgnoreZeroValue` and `ZeroNil`;
/// `Duration` floored first; `FolderIDs` tagged `hash:"set"`). Not hashed: tags, participants, genre, the external
/// information, `imported_at`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumKey {
    pub id: String,
    pub library_id: i32,
    pub name: String,
    pub embed_art_path: String,
    pub album_artist_id: String,
    pub album_artist: String,
    pub max_year: i32,
    pub min_year: i32,
    pub date: String,
    pub max_original_year: i32,
    pub min_original_year: i32,
    pub original_date: String,
    pub release_date: String,
    pub compilation: bool,
    pub comment: String,
    pub song_count: i32,
    pub duration_floor_bits: u32,
    pub size: i64,
    pub discs: BTreeMap<i32, String>,
    pub sort_album_name: String,
    pub sort_album_artist_name: String,
    pub order_album_name: String,
    pub order_album_artist_name: String,
    pub catalog_num: String,
    pub mbz_album_id: String,
    pub mbz_album_artist_id: String,
    pub mbz_album_type: String,
    pub mbz_album_comment: String,
    pub mbz_release_group_id: String,
    pub folder_ids: BTreeSet<String>,
    pub explicit_status: String,
    pub rg_album_gain_bits: u64,
    pub rg_album_peak_bits: u64,
    pub missing: bool,
    /// Canonical text (instant and offset), `""` for the zero time.
    pub created_at: String,
    pub updated_at: String,
}

/// `math.Floor` on the float32, as `Album.Equals` normalizes `Duration`.
pub fn floor_bits(d: f32) -> u32 {
    (f64::from(d).floor() as f32).to_bits()
}

/// A time for [`AlbumKey`]: `""` when zero (`IgnoreZeroValue` skips it), else its canonical text.
pub fn key_time(t: &StoredTime) -> String {
    if t.is_zero() { String::new() } else { t.canonical() }
}

/// The stored album as Go loads it for phase 3, keyed for `Equals`.
pub fn load_album_key(conn: &Connection, id: &str) -> rusqlite::Result<Option<AlbumKey>> {
    use rusqlite::OptionalExtension;
    conn.query_row(
        "SELECT id, library_id, name, embed_art_path, album_artist_id, album_artist, max_year, min_year, date, max_original_year,
                min_original_year, original_date, release_date, compilation, comment, song_count, duration, size, discs, sort_album_name,
                sort_album_artist_name, order_album_name, order_album_artist_name, catalog_num, mbz_album_id, mbz_album_artist_id,
                mbz_album_type, mbz_album_comment, mbz_release_group_id, folder_ids, explicit_status, rg_album_gain, rg_album_peak, missing,
                created_at, updated_at
         FROM album WHERE id = ?1",
        [id],
        |r| {
            let discs: BTreeMap<i32, String> = match serde_json::from_str::<Value>(&text(r, 18)?) {
                Ok(Value::Object(m)) => m.into_iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str().unwrap_or("").to_string()))).collect(),
                _ => BTreeMap::new(),
            };
            let folder_ids: BTreeSet<String> = match serde_json::from_str::<Value>(&text(r, 29)?) {
                Ok(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
                _ => BTreeSet::new(),
            };
            Ok(AlbumKey {
                id: text(r, 0)?,
                library_id: int32(r, 1)?,
                name: text(r, 2)?,
                embed_art_path: text(r, 3)?,
                album_artist_id: text(r, 4)?,
                album_artist: text(r, 5)?,
                max_year: int32(r, 6)?,
                min_year: int32(r, 7)?,
                date: text(r, 8)?,
                max_original_year: int32(r, 9)?,
                min_original_year: int32(r, 10)?,
                original_date: text(r, 11)?,
                release_date: text(r, 12)?,
                compilation: int(r, 13)? != 0,
                comment: text(r, 14)?,
                song_count: int32(r, 15)?,
                duration_floor_bits: floor_bits(real(r, 16)? as f32),
                size: int(r, 17)?,
                discs,
                sort_album_name: text(r, 19)?,
                sort_album_artist_name: text(r, 20)?,
                order_album_name: text(r, 21)?,
                order_album_artist_name: text(r, 22)?,
                catalog_num: text(r, 23)?,
                mbz_album_id: text(r, 24)?,
                mbz_album_artist_id: text(r, 25)?,
                mbz_album_type: text(r, 26)?,
                mbz_album_comment: text(r, 27)?,
                mbz_release_group_id: text(r, 28)?,
                folder_ids,
                explicit_status: text(r, 30)?,
                rg_album_gain_bits: zn_f(opt_real(r, 31)?),
                rg_album_peak_bits: zn_f(opt_real(r, 32)?),
                missing: int(r, 33)? != 0,
                created_at: key_time(&StoredTime::new(text(r, 34)?)),
                updated_at: key_time(&StoredTime::new(text(r, 35)?)),
            })
        },
    )
    .optional()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_written_back_as_go_parses_them() {
        assert_eq!(canonical_time("2026-01-01 08:00:00.120+08:00").unwrap(), "2026-01-01 08:00:00.12+08:00");
        assert_eq!(canonical_time("2026-01-01T00:00:00Z").unwrap(), "2026-01-01 00:00:00+00:00");
        assert_eq!(canonical_time("2026-01-01 00:00:00").unwrap(), "2026-01-01 00:00:00+00:00");
        assert_eq!(canonical_time("2026-01-01 00:00:00-05:30").unwrap(), "2026-01-01 00:00:00-05:30");
        assert!(StoredTime::new("0000-00-00 00:00:00".into()).is_zero());
        assert!(StoredTime::new(gotime::ZERO.into()).is_zero());
        assert!(!StoredTime::new("2026-01-01 00:00:00+00:00".into()).is_zero());
    }

    #[test]
    fn newer_and_older_break_ties_as_go_does() {
        let a = StoredTime::new("2026-01-01 08:00:00+08:00".into());
        let b = StoredTime::new("2026-01-01 00:00:00+00:00".into());
        assert_eq!(StoredTime::newer(Some(a.clone()), &b).text, b.text, "a tie keeps t2");
        assert_eq!(StoredTime::older(Some(a.clone()), &b).unwrap().text, a.text, "a tie keeps t1");
        let zero = StoredTime::new(gotime::ZERO.into());
        assert_eq!(StoredTime::older(Some(zero.clone()), &b).unwrap().text, b.text);
        assert_eq!(StoredTime::older(Some(b.clone()), &zero).unwrap().text, b.text);
    }

    #[test]
    fn base_name_drops_the_last_extension_of_the_file_only() {
        assert_eq!(base_name("a.b/01 Song.flac"), "01 Song");
        assert_eq!(base_name("a/01 Song"), "01 Song");
        assert_eq!(base_name("a/01.Song.mp3"), "01.Song");
    }
}
