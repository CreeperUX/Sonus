//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! Smart playlists: lists of songs picked by rules (`playlist.rules`, the format of `.nsp` files, which
//! `scanner/criteria.rs` reads). The rules become a query here (`persistence/criteria_sql.go`), and a playlist whose songs
//! were looked up too long ago is filled anew when its owner reads it (`persistence/smart_playlist_repository.go`).
//!
//! Which fields and operators there are is decided by the tables below and the server's own tag names; a rule's values only
//! ever reach the database as parameters.
//!
//! Two things differ from Navidrome on purpose. A playlist whose rules cannot be followed keeps the songs it had: Navidrome
//! empties it first and finds out afterwards. And the songs are looked up before anything is written, within a time: other
//! writers do not wait for somebody's rules.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::types::Value as Sql;
use rusqlite::{Connection, ErrorCode, params_from_iter};
use serde_json::{Map, Value};
use tracing::{debug, warn};
use unicode_normalization::UnicodeNormalization;

use crate::config::LibraryOptions;
use crate::db::{Db, DbError};
use crate::gotime;
use crate::scanner::criteria::{Criteria, Expression, to_bool};
use crate::scanner::mappings::{TagMappings, TagType};

use super::catalog::{self, Playlist};
use super::query::{Cond, QueryError, QueryResult, ROLES, Viewer};
use super::writes::refresh_counters;

pub mod edit;

// ---------------------------------------------------------------- the fields

/// What a rule may name (`criteria.FieldInfo` with `smartPlaylistField`).
#[derive(Debug, Clone, PartialEq)]
struct Field {
    /// The canonical name: an alias stands for another field.
    name: String,
    at: At,
    numeric: bool,
    boolean: bool,
    /// Whether `isMissing` and `isPresent` work on a column.
    nullable: bool,
}

/// Where a field's value is.
#[derive(Debug, Clone, PartialEq)]
enum At {
    Column {
        expr: &'static str,
        /// What a song without an annotation counts as (`0`, `false`); none: nothing.
        default: Option<&'static str>,
        join: Join,
    },
    /// A tag, in the song's `tags`.
    Tag,
    /// An artist's role, in `media_file_artists`.
    Role,
    /// Only something to sort by.
    Random,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Join {
    None,
    AlbumAnnotation,
    ArtistAnnotation,
    Album,
}

/// `smartPlaylistFields` with `fieldMap`: name, column, flags (`n`: a number, `b`: true or false, `?`: may be missing).
const COLUMNS: &[(&str, &str, &str)] = &[
    ("title", "media_file.title", ""),
    ("album", "media_file.album", "?"),
    ("hascoverart", "media_file.has_cover_art", "b"),
    ("tracknumber", "media_file.track_number", ""),
    ("discnumber", "media_file.disc_number", ""),
    ("year", "media_file.year", ""),
    ("date", "media_file.date", ""),
    ("originalyear", "media_file.original_year", ""),
    ("originaldate", "media_file.original_date", ""),
    ("releaseyear", "media_file.release_year", ""),
    ("releasedate", "media_file.release_date", ""),
    ("size", "media_file.size", ""),
    ("compilation", "media_file.compilation", "b"),
    ("missing", "media_file.missing", "b"),
    ("explicitstatus", "media_file.explicit_status", "?"),
    ("dateadded", "media_file.created_at", ""),
    ("datemodified", "media_file.updated_at", ""),
    ("discsubtitle", "media_file.disc_subtitle", "?"),
    ("comment", "media_file.comment", "?"),
    ("lyrics", "media_file.lyrics", "?"),
    ("sorttitle", "media_file.sort_title", "?"),
    ("sortalbum", "media_file.sort_album_name", "?"),
    ("sortartist", "media_file.sort_artist_name", "?"),
    ("sortalbumartist", "media_file.sort_album_artist_name", "?"),
    ("albumcomment", "media_file.mbz_album_comment", "?"),
    ("catalognumber", "media_file.catalog_num", "?"),
    ("filepath", "media_file.path", ""),
    ("filetype", "media_file.suffix", ""),
    ("codec", "media_file.codec", ""),
    ("duration", "media_file.duration", ""),
    ("bitrate", "media_file.bit_rate", ""),
    ("bitdepth", "media_file.bit_depth", "n?"),
    ("samplerate", "media_file.sample_rate", ""),
    ("bpm", "media_file.bpm", "n?"),
    ("channels", "media_file.channels", ""),
    ("loved", "annotation.starred", "b"),
    ("dateloved", "annotation.starred_at", ""),
    ("lastplayed", "annotation.play_date", ""),
    ("daterated", "annotation.rated_at", ""),
    ("playcount", "annotation.play_count", ""),
    ("rating", "annotation.rating", ""),
    ("averagerating", "media_file.average_rating", "n"),
    ("albumrating", "album_annotation.rating", ""),
    ("albumloved", "album_annotation.starred", "b"),
    ("albumplaycount", "album_annotation.play_count", ""),
    ("albumlastplayed", "album_annotation.play_date", ""),
    ("albumdateloved", "album_annotation.starred_at", ""),
    ("albumdaterated", "album_annotation.rated_at", ""),
    ("albumdateadded", "album.created_at", ""),
    ("albumdatemodified", "album.updated_at", ""),
    ("albumduration", "album.duration", ""),
    ("albumsongcount", "album.song_count", ""),
    ("albumsize", "album.size", ""),
    ("artistrating", "artist_annotation.rating", ""),
    ("artistloved", "artist_annotation.starred", "b"),
    ("artistplaycount", "artist_annotation.play_count", ""),
    ("artistlastplayed", "artist_annotation.play_date", ""),
    ("artistdateloved", "artist_annotation.starred_at", ""),
    ("artistdaterated", "artist_annotation.rated_at", ""),
    ("mbz_album_id", "media_file.mbz_album_id", "?"),
    ("mbz_album_artist_id", "media_file.mbz_album_artist_id", "?"),
    ("mbz_artist_id", "media_file.mbz_artist_id", "?"),
    ("mbz_recording_id", "media_file.mbz_recording_id", "?"),
    ("mbz_release_track_id", "media_file.mbz_release_track_id", "?"),
    ("mbz_release_group_id", "media_file.mbz_release_group_id", "?"),
    ("rgalbumgain", "media_file.rg_album_gain", "n?"),
    ("rgalbumpeak", "media_file.rg_album_peak", "n?"),
    ("rgtrackgain", "media_file.rg_track_gain", "n?"),
    ("rgtrackpeak", "media_file.rg_track_peak", "n?"),
    ("library_id", "media_file.library_id", "n"),
];

/// Other names of the fields above.
const ALIASES: &[(&str, &str)] = &[
    ("replaygain_album_gain", "rgalbumgain"),
    ("replaygain_album_peak", "rgalbumpeak"),
    ("replaygain_track_gain", "rgtrackgain"),
    ("replaygain_track_peak", "rgtrackpeak"),
];

/// The fields rules may name: the columns, the artists' roles and the tags this server reads.
#[derive(Debug)]
pub struct Fields(HashMap<String, Field>);

impl Fields {
    /// `fieldMap` after `AddRoles`, `AddTagNames` and `AddNumericTags`.
    pub fn new(tags: &TagMappings) -> Fields {
        let mut map: HashMap<String, Field> = HashMap::new();
        for (name, expr, flags) in COLUMNS {
            let (table, column) = expr.split_once('.').expect("a column of a table");
            let join = match table {
                "album_annotation" => Join::AlbumAnnotation,
                "artist_annotation" => Join::ArtistAnnotation,
                "album" => Join::Album,
                _ => Join::None,
            };
            let default = match column {
                "starred" => Some("false"),
                "play_count" | "rating" => Some("0"),
                _ => None,
            };
            let (numeric, boolean, nullable) = (flags.contains('n'), flags.contains('b'), flags.contains('?'));
            map.insert(name.to_string(), Field { name: name.to_string(), at: At::Column { expr, default, join }, numeric, boolean, nullable });
        }
        for (alias, name) in ALIASES {
            map.insert(alias.to_string(), map[*name].clone());
        }
        let bare = |name: &str, at: At| Field { name: name.to_string(), at, numeric: false, boolean: false, nullable: false };
        map.insert("random".into(), bare("random", At::Random));
        map.insert("albumtype".into(), bare("releasetype", At::Tag));
        for role in ROLES {
            map.entry(role.to_string()).or_insert_with(|| bare(role, At::Role));
        }
        // the one column that has a tag's name beside its own
        if tags.all.contains_key("recordingdate") {
            map.insert("recordingdate".into(), map["date"].clone());
        }
        for (name, conf) in &tags.all {
            let name = name.to_lowercase();
            let field = map.entry(name.clone()).or_insert_with(|| bare(&name, At::Tag));
            if matches!(conf.tag_type, TagType::Integer | TagType::Float) {
                field.numeric = true;
            }
        }
        Fields(map)
    }

    fn get(&self, name: &str) -> Option<&Field> {
        self.0.get(&name.to_lowercase())
    }
}

// ---------------------------------------------------------------- rules to a query

/// How deep groups may be nested, and how many rules there may be: SQLite bounds an expression's depth, and so does this
/// server's stack.
const MAX_DEPTH: usize = 50;
const MAX_RULES: usize = 5000;

/// Err: why rules cannot be turned into a query, in words for whoever wrote them.
type Built<T> = Result<T, String>;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Compare {
    Is,
    IsNot,
    Above,
    AtLeast,
    Below,
    AtMost,
}

impl Compare {
    fn sql(self) -> &'static str {
        match self {
            Compare::Is => "=",
            Compare::IsNot => "<>",
            Compare::Above => ">",
            Compare::AtLeast => ">=",
            Compare::Below => "<",
            Compare::AtMost => "<=",
        }
    }

    fn is_equality(self) -> bool {
        matches!(self, Compare::Is | Compare::IsNot)
    }

    fn holds(self, a: f64, b: f64) -> bool {
        match self {
            Compare::Is => a == b,
            Compare::IsNot => a != b,
            Compare::Above => a > b,
            Compare::AtLeast => a >= b,
            Compare::Below => a < b,
            Compare::AtMost => a <= b,
        }
    }

    /// squirrel's `Eq`, `NotEq`, `Gt`, … of one column.
    fn build(self, column: &str, value: &Value) -> Built<Cond> {
        let not = if self == Compare::IsNot { "NOT " } else { "" };
        match value {
            Value::Null if self.is_equality() => Ok(Cond::new(format!("{column} IS {not}NULL"), Vec::new())),
            Value::Array(list) if self.is_equality() => {
                if list.is_empty() {
                    return Ok(Cond::new(if self == Compare::Is { "(1=0)" } else { "(1=1)" }, Vec::new()));
                }
                let values = list.iter().map(sql_value).collect::<Built<Vec<_>>>()?;
                Ok(Cond::new(format!("{column} {not}IN ({})", vec!["?"; values.len()].join(",")), values))
            }
            Value::Null | Value::Array(_) => Err("nothing is above or below a list or null".into()),
            value => Ok(Cond::compare(column, self.sql(), sql_value(value)?)),
        }
    }
}

/// A rule's value as Go's driver binds it: every number a float.
fn sql_value(value: &Value) -> Built<Sql> {
    match value {
        Value::Null => Ok(Sql::Null),
        Value::Bool(b) => Ok(Sql::Integer(i64::from(*b))),
        Value::Number(n) => Ok(Sql::Real(n.as_f64().unwrap_or_default())),
        Value::String(s) => Ok(Sql::Text(s.clone())),
        Value::Array(_) | Value::Object(_) => Err("a value cannot be a list of lists or an object".into()),
    }
}

/// Go's `fmt.Sprint` of a value.
fn sprint(value: &Value) -> String {
    match value {
        Value::Null => "<nil>".into(),
        Value::Bool(b) => b.to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => sprint_float(n.as_f64().unwrap_or_default()),
        Value::Array(list) => format!("[{}]", list.iter().map(sprint).collect::<Vec<_>>().join(" ")),
        Value::Object(map) => format!("map[{}]", map.iter().map(|(k, v)| format!("{k}:{}", sprint(v))).collect::<Vec<_>>().join(" ")),
    }
}

/// `%v` of a float64: the shortest digits, with an exponent below 1e-4 and from 1e6 on.
fn sprint_float(f: f64) -> String {
    let short = format!("{f:e}");
    let (digits, exponent) = short.split_once('e').unwrap_or((&short, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if f != 0.0 && !(-4..6).contains(&exponent) {
        let sign = if exponent < 0 { '-' } else { '+' };
        return format!("{digits}e{sign}{:02}", exponent.abs());
    }
    format!("{f}")
}

/// Part of a query: a plain condition, or one on a tag or role, kept apart so that several on one tag become one lookup.
#[derive(Debug, Clone)]
enum Part {
    Plain(Cond),
    /// On a tag's or role's values; without a condition: that there is any value.
    Inside {
        role: bool,
        name: String,
        cond: Option<Cond>,
        not: bool,
    },
}

/// `jsonCondBatchSize`: how many conditions one lookup takes (SQLite bounds an expression's depth).
const BATCH: usize = 350;

/// One lookup of a tag or role.
fn inside(role: bool, name: &str, cond: Option<&Cond>, not: bool) -> Cond {
    let not = if not { "not " } else { "" };
    let mut args = if role { vec![Sql::Text(name.to_string())] } else { Vec::new() };
    args.extend(cond.iter().flat_map(|c| c.args.iter().cloned()));
    let path = name.replace('\'', "''");
    let sql = match (role, cond) {
        (true, None) => format!("{not}exists (select 1 from media_file_artists mfa where mfa.media_file_id = media_file.id and mfa.role = ?)"),
        (true, Some(cond)) => format!(
            "{not}exists (select 1 from media_file_artists mfa join artist on artist.id = mfa.artist_id \
             where mfa.media_file_id = media_file.id and mfa.role = ? and {})",
            cond.sql
        ),
        (false, None) => format!("{not}exists (select 1 from json_tree(media_file.tags, '$.{path}') where key='value')"),
        (false, Some(cond)) => format!("{not}exists (select 1 from json_tree(media_file.tags, '$.{path}') where key='value' and {})", cond.sql),
    };
    Cond { sql, args }
}

/// `mergeJsonConds` and `mergeNegatedJsonConds`: several conditions on one tag or role, of the kind the group can put
/// together, become one lookup per `BATCH`. Those come last, by name.
fn merge(parts: Vec<Part>, negated: bool) -> Vec<Cond> {
    let key = |part: &Part| match part {
        Part::Inside { role, name, cond: Some(_), not } if *not == negated => Some((*role, name.clone())),
        _ => None,
    };
    let mut times: HashMap<(bool, String), usize> = HashMap::new();
    for key in parts.iter().filter_map(key) {
        *times.entry(key).or_default() += 1;
    }
    let mut conds = Vec::new();
    let mut together: BTreeMap<(bool, String), Vec<Cond>> = BTreeMap::new();
    for part in parts {
        match (key(&part).filter(|key| times[key] > 1), part) {
            (Some(key), Part::Inside { cond: Some(cond), .. }) => together.entry(key).or_default().push(cond),
            (_, part) => conds.push(finish(part)),
        }
    }
    for ((role, name), list) in together {
        conds.extend(list.chunks(BATCH).map(|batch| inside(role, &name, Some(&Cond::or(batch.to_vec())), negated)));
    }
    conds
}

fn finish(part: Part) -> Cond {
    match part {
        Part::Plain(cond) => cond,
        Part::Inside { role, name, cond, not } => inside(role, &name, cond.as_ref(), not),
    }
}

/// Turns one user's rules into conditions.
struct Rules<'a> {
    fields: &'a Fields,
    viewer: &'a Viewer,
    /// Playlists that count as empty: the ones being filled.
    empty: &'a [&'a str],
    /// How many rules there were so far.
    count: usize,
    /// The joins the conditions need.
    joins: HashSet<Join>,
}

impl Rules<'_> {
    /// `exprSQL`.
    fn part(&mut self, rule: &Expression, depth: usize) -> Built<Part> {
        if depth > MAX_DEPTH {
            return Err(format!("groups are nested more than {MAX_DEPTH} deep"));
        }
        let (op, values) = match rule {
            Expression::All(list) => {
                let parts = list.iter().map(|rule| self.part(rule, depth + 1)).collect::<Built<Vec<_>>>()?;
                let conds = merge(parts, true);
                return Ok(Part::Plain(if conds.is_empty() { Cond::new("(1=1)", Vec::new()) } else { Cond::and(conds) }));
            }
            Expression::Any(list) => {
                let parts = list.iter().map(|rule| self.part(rule, depth + 1)).collect::<Built<Vec<_>>>()?;
                let conds = merge(parts, false);
                return Ok(Part::Plain(if conds.is_empty() { Cond::new("(1=0)", Vec::new()) } else { Cond::or(conds) }));
            }
            Expression::Op(op, values) => (*op, values),
        };
        self.count += 1;
        if self.count > MAX_RULES {
            return Err(format!("there are more than {MAX_RULES} rules"));
        }
        match op {
            "is" => self.compare(values, Compare::Is),
            "isNot" => self.compare(values, Compare::IsNot),
            "gt" | "after" => self.compare(values, Compare::Above),
            "lt" | "before" => self.compare(values, Compare::Below),
            "contains" => self.like(values, |text| format!("%{text}%"), false),
            "notContains" => self.like(values, |text| format!("%{text}%"), true),
            "startsWith" => self.like(values, |text| format!("{text}%"), false),
            "endsWith" => self.like(values, |text| format!("%{text}"), false),
            "inTheRange" => self.range(values),
            "inTheLast" => self.period(values, false),
            "notInTheLast" => self.period(values, true),
            "inPlaylist" => self.in_playlist(values, false),
            "notInPlaylist" => self.in_playlist(values, true),
            "isMissing" => self.missing(values, true),
            "isPresent" => self.missing(values, false),
            other => Err(format!("there is no rule \"{other}\"")),
        }
    }

    /// The one field a rule names, with its value.
    fn one<'v>(&mut self, values: &'v Map<String, Value>) -> Built<(Field, &'v Value)> {
        let mut all = values.iter();
        let (Some((name, value)), None) = (all.next(), all.next()) else { return Err("a rule names exactly one field".into()) };
        let field = self.fields.get(name).ok_or_else(|| format!("there is no field \"{name}\""))?.clone();
        if let At::Column { join, .. } = field.at {
            self.joins.insert(join);
        }
        Ok((field, value))
    }

    /// `comparisonExpr` and `isNotExpr`.
    fn compare(&mut self, values: &Map<String, Value>, compare: Compare) -> Built<Part> {
        let (field, value) = self.one(values)?;
        if let Some((role, column)) = value_column(&field) {
            // "is not": none of its values is, not that one of them is another
            let (compare, not) = if compare == Compare::IsNot { (Compare::Is, true) } else { (compare, false) };
            return Ok(Part::Inside { role, name: field.name, cond: Some(compare.build(column, value)?), not });
        }
        let (expr, default) = column(&field)?;
        let Some(default) = default else { return Ok(Part::Plain(compare.build(expr, value)?)) };
        // annotationCond: a song without an annotation counts as the default (0 or false), said in a way that an index
        // can still be used, when the value has an order to go by
        let known = if default == "false" { to_bool(value).filter(|_| compare.is_equality()).map(|b| f64::from(u8::from(b))) } else { number(value) };
        let Some(known) = known else { return Ok(Part::Plain(compare.build(&format!("COALESCE({expr}, {default})"), value)?)) };
        let bare = compare.build(expr, value)?;
        Ok(Part::Plain(if compare.holds(0.0, known) { Cond::or(vec![bare, Cond::new(format!("{expr} IS NULL"), Vec::new())]) } else { bare }))
    }

    /// `likeExpr`.
    fn like(&mut self, values: &Map<String, Value>, pattern: impl Fn(&str) -> String, negate: bool) -> Built<Part> {
        let (field, value) = self.one(values)?;
        let pattern = Sql::Text(pattern(&sprint(value)));
        if let Some((role, column)) = value_column(&field) {
            return Ok(Part::Inside { role, name: field.name, cond: Some(Cond::new(format!("{column} LIKE ?"), vec![pattern])), not: negate });
        }
        let (expr, default) = column(&field)?;
        let column = default.map(|default| format!("COALESCE({expr}, {default})")).unwrap_or_else(|| expr.to_string());
        Ok(Part::Plain(Cond::new(format!("{column} {}LIKE ?", if negate { "NOT " } else { "" }), vec![pattern])))
    }

    /// `rangeExpr`: both ends are part of it.
    fn range(&mut self, values: &Map<String, Value>) -> Built<Part> {
        let (field, value) = self.one(values)?;
        if value_column(&field).is_some() {
            return Err(format!("a range does not work on \"{}\": a song may have several", field.name));
        }
        let Some([least, most]) = value.as_array().map(Vec::as_slice) else { return Err("a range is two values, the least and the most".into()) };
        let mut end = |value: &Value, compare| {
            let one = Map::from_iter([(field.name.clone(), value.clone())]);
            Ok::<_, String>(finish(self.compare(&one, compare)?))
        };
        Ok(Part::Plain(Cond::and(vec![end(least, Compare::AtLeast)?, end(most, Compare::AtMost)?])))
    }

    /// `periodExpr`: within so many days, or not (never counts as not).
    fn period(&mut self, values: &Map<String, Value>, negate: bool) -> Built<Part> {
        let (field, value) = self.one(values)?;
        let (expr, _) = column(&field)?;
        let days: i64 = sprint(value).parse().map_err(|_| "a number of days is a whole number".to_string())?;
        let back = days.checked_mul(24).and_then(chrono::TimeDelta::try_hours);
        let first = back.and_then(|back| chrono::Local::now().checked_sub_signed(back)).ok_or("that many days ago is too far")?;
        let first = Sql::Text(first.format("%Y-%m-%d").to_string());
        Ok(Part::Plain(if negate {
            Cond::or(vec![Cond::compare(expr, "<", first), Cond::new(format!("{expr} IS NULL"), Vec::new())])
        } else {
            Cond::compare(expr, ">", first)
        }))
    }

    /// `inList`: the songs of another playlist the user may see, by its id or its file's path.
    fn in_playlist(&mut self, values: &Map<String, Value>, negate: bool) -> Built<Part> {
        let text = |key: &str| values.get(key).and_then(Value::as_str).filter(|text| !text.is_empty());
        let which = match (text("id"), text("path")) {
            (Some(id), _) => Cond::eq("pl.playlist_id", Sql::Text(id.into())),
            (None, Some(path)) => Cond::is_in("playlist.path", path_variants(path).into_iter().map(Sql::Text).collect()),
            (None, None) => return Err("which other playlist is not said (its id or path)".into()),
        };
        let mut conds = vec![which];
        if !self.viewer.is_admin {
            conds.push(Cond::or(vec![Cond::eq("playlist.public", Sql::Integer(1)), Cond::eq("playlist.owner_id", Sql::Text(self.viewer.id.clone()))]));
        }
        if !self.empty.is_empty() {
            let empty = self.empty.iter().map(|id| Sql::Text(id.to_string())).collect::<Vec<_>>();
            conds.push(Cond::new(format!("pl.playlist_id NOT IN ({})", vec!["?"; empty.len()].join(",")), empty));
        }
        let which = Cond::and(conds);
        let not = if negate { "NOT " } else { "" };
        let sql = format!(
            "media_file.id {not}IN (SELECT media_file_id FROM playlist_tracks pl LEFT JOIN playlist on pl.playlist_id = playlist.id WHERE {})",
            which.sql
        );
        Ok(Part::Plain(Cond { sql, args: which.args }))
    }

    /// `missingExpr`.
    fn missing(&mut self, values: &Map<String, Value>, absence: bool) -> Built<Part> {
        let (field, value) = self.one(values)?;
        let Value::Bool(said) = value else { return Err("whether something is there is true or false".into()) };
        let missing = absence == *said;
        if let Some((role, _)) = value_column(&field) {
            return Ok(Part::Inside { role, name: field.name, cond: None, not: missing });
        }
        let (expr, _) = column(&field)?;
        if !field.nullable {
            return Err(format!("\"{}\" is always there: it cannot be missing", field.name));
        }
        // a number is missing when it is NULL; a text also when it is empty (lyrics: an empty list)
        let mut conds = vec![Cond::new(format!("{expr} IS {}NULL", if missing { "" } else { "NOT " }), Vec::new())];
        let empties: &[&str] = match field.name.as_str() {
            _ if field.numeric || field.boolean => &[],
            "lyrics" => &["", "[]"],
            _ => &[""],
        };
        conds.extend(empties.iter().map(|empty| Cond::compare(expr, if missing { "=" } else { "<>" }, Sql::Text(empty.to_string()))));
        Ok(Part::Plain(if missing { Cond::or(conds) } else { Cond::and(conds) }))
    }

    /// `OrderByFields` with `sortExpr`: the ORDER BY; what cannot be sorted by is left out, and nothing left is the title.
    fn order_by(&mut self, criteria: &Criteria) -> String {
        let descending = criteria.order.trim().eq_ignore_ascii_case("desc");
        let sort = if criteria.sort.is_empty() { "title" } else { &criteria.sort };
        let mut parts = Vec::new();
        for name in sort.split(',').map(str::trim).filter(|name| !name.is_empty()) {
            let (name, down) = match name.strip_prefix(['+', '-']) {
                Some(rest) => (rest.trim(), name.starts_with('-')),
                None => (name, false),
            };
            let Some(field) = self.fields.get(name) else { continue };
            let direction = if down != descending { "desc" } else { "asc" };
            let path = field.name.replace('\'', "''");
            let expr = match &field.at {
                At::Random => {
                    parts.push(format!("random() {direction}"));
                    continue;
                }
                At::Tag => format!("COALESCE(json_extract(media_file.tags, '$.{path}[0].value'), '')"),
                At::Role => format!("COALESCE(json_extract(media_file.participants, '$.{path}[0].name'), '')"),
                At::Column { expr, default, join } => {
                    self.joins.insert(*join);
                    default.map(|default| format!("COALESCE({expr}, {default})")).unwrap_or_else(|| expr.to_string())
                }
            };
            parts.push(if field.numeric { format!("CAST({expr} AS REAL) {direction}") } else { format!("{expr} {direction}") });
        }
        if parts.is_empty() { "media_file.title asc".into() } else { parts.join(", ") }
    }
}

/// A tag's or role's values inside their lookup: whether it is a role, and the column they are in. None: a column's field.
fn value_column(field: &Field) -> Option<(bool, &'static str)> {
    match field.at {
        At::Role => Some((true, "artist.name")),
        At::Tag if field.numeric => Some((false, "CAST(value AS REAL)")),
        At::Tag => Some((false, "value")),
        At::Column { .. } | At::Random => None,
    }
}

/// The column of a field that is one, and what stands in for a missing annotation.
fn column(field: &Field) -> Built<(&'static str, Option<&'static str>)> {
    match field.at {
        At::Column { expr, default, .. } => Ok((expr, default)),
        At::Tag | At::Role => Err(format!("this rule does not work on \"{}\"", field.name)),
        At::Random => Err("\"random\" is only something to sort by".into()),
    }
}

/// `toFloat`: a number, or a text that is one.
fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

/// `pathVariants`: file systems disagree on the Unicode form of a name.
fn path_variants(path: &str) -> Vec<String> {
    let mut variants = vec![path.to_string()];
    for other in [path.nfc().collect::<String>(), path.nfd().collect()] {
        if other != path {
            variants.push(other);
        }
    }
    variants
}

/// The query of one user's rules.
struct Query {
    /// Everything from `FROM` to before `WHERE`.
    from: Cond,
    /// The same with only the joins the conditions need, for counting.
    count_from: Cond,
    filter: Cond,
    order_by: String,
}

/// Turns rules into a query. Nothing is asked of the database. `empty`: playlists that count as empty.
fn build(criteria: &Criteria, fields: &Fields, viewer: &Viewer, empty: &[&str]) -> Built<Query> {
    let mut rules = Rules { fields, viewer, empty, count: 0, joins: HashSet::new() };
    let mut filter = finish(rules.part(&criteria.expression, 1)?);
    if let Some(library) = viewer.library_filter("media_file") {
        filter = Cond { sql: format!("{} AND {}", library.sql, filter.sql), args: library.args.into_iter().chain(filter.args).collect() };
    }
    let count_from = from(&rules.joins, viewer);
    let order_by = rules.order_by(criteria);
    Ok(Query { from: from(&rules.joins, viewer), count_from, filter, order_by })
}

/// `applyJoins`: the songs with the user's annotations, and what else the rules need.
fn from(joins: &HashSet<Join>, viewer: &Viewer) -> Cond {
    let user = || Sql::Text(viewer.id.clone());
    let mut args = vec![user()];
    let mut sql = String::from(
        "FROM media_file LEFT JOIN annotation on \
         (annotation.item_id = media_file.id AND annotation.item_type = 'media_file' AND annotation.user_id = ?)",
    );
    for (join, kind) in [(Join::AlbumAnnotation, "album"), (Join::ArtistAnnotation, "artist")] {
        if joins.contains(&join) {
            sql.push_str(&format!(
                " LEFT JOIN annotation AS {kind}_annotation ON ({kind}_annotation.item_id = media_file.{kind}_id \
                 AND {kind}_annotation.item_type = '{kind}' AND {kind}_annotation.user_id = ?)"
            ));
            args.push(user());
        }
    }
    if joins.contains(&Join::Album) {
        sql.push_str(" LEFT JOIN album ON album.id = media_file.album_id");
    }
    Cond { sql, args }
}

// ---------------------------------------------------------------- filling a playlist

/// The rules of a playlist that comes from the file at `path` (empty: from none), with the playlists they name by a relative
/// path found from there (`NormalizedRules`).
fn read_rules(rules: &str, path: &str) -> Built<Criteria> {
    fn resolve(rule: &mut Expression, from: &str) {
        match rule {
            Expression::All(list) | Expression::Any(list) => list.iter_mut().for_each(|rule| resolve(rule, from)),
            Expression::Op("inPlaylist" | "notInPlaylist", values) => {
                if let Some(Value::String(path)) = values.get_mut("path") {
                    if !path.is_empty() {
                        *path = resolve_path(path, from);
                    }
                }
            }
            Expression::Op(..) => {}
        }
    }
    let mut criteria = Criteria::from_json(rules)?;
    resolve(&mut criteria.expression, path);
    Ok(criteria)
}

/// A playlist's path in another's rules: an absolute one cleaned, a relative one from the folder of the file at `from`.
fn resolve_path(path: &str, from: &str) -> String {
    let slashes = |text: &str| if cfg!(windows) { text.replace('\\', "/") } else { text.to_string() };
    let (path, from) = (slashes(path), slashes(from));
    let absolute = path.starts_with('/') || (cfg!(windows) && path.as_bytes().get(1) == Some(&b':'));
    let whole = match (absolute, from.rsplit_once('/')) {
        (true, _) => path,
        (false, Some((folder, _))) => format!("{folder}/{path}"),
        // a playlist made here has no file to go by
        (false, None) => return path,
    };
    // filepath.Clean
    let rooted = whole.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in whole.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            ".." if rooted => {}
            part => parts.push(part),
        }
    }
    let clean = format!("{}{}", if rooted { "/" } else { "" }, parts.join("/"));
    if cfg!(windows) { clean.replace('/', "\\") } else { clean }
}

/// The playlist's own refresh delay, when its rules set one.
fn own_delay(criteria: &Criteria) -> Option<Duration> {
    u64::try_from(criteria.refresh_delay_ns).ok().filter(|ns| *ns > 0).map(Duration::from_nanos)
}

/// The refresh delay a playlist's rules set themselves; Err: rules that cannot be read.
pub fn delay_of(rules: &str) -> Result<Option<Duration>, String> {
    Ok(own_delay(&Criteria::from_json(rules)?))
}

/// Whether it is time to look a playlist's songs up again (`shouldRefreshSmartPlaylist`): its owner reads it, and what it
/// holds is older than its own delay, or the server's.
fn is_due(playlist: &Playlist, criteria: &Criteria, options: &LibraryOptions, viewer: &Viewer) -> bool {
    if playlist.owner_id != viewer.id {
        return false;
    }
    let delay = own_delay(criteria).unwrap_or(options.smart_playlist_refresh_delay);
    match gotime::parse(&playlist.evaluated_at) {
        // (a time still to come is not past its delay either, as in Go)
        Some(filled) => (chrono::Utc::now() - filled).to_std().is_ok_and(|age| age >= delay),
        None => true,
    }
}

/// How many playlists one read fills at most, the ones its rules name included; the rest are taken as they are.
const MAX_PLAYLISTS: usize = 100;
/// How long the songs of one read's playlists may take to look up.
const FILL_TIME: Duration = Duration::from_secs(10);
/// How long a playlist that took too long is left alone.
const REST: Duration = Duration::from_secs(10 * 60);
/// How long a filled playlist waits for the database to be written down; then it keeps the songs it had.
const WRITE_WAIT: Duration = Duration::from_secs(2);
/// How many reads fill playlists at once.
const TURNS: usize = 2;
/// How many playlists are remembered at most, to rest or for what was said of them.
const REMEMBERED: usize = 1000;

/// Fills smart playlists anew when their owners read them.
///
/// The songs are looked up first, without holding anybody up, and then written down in a short transaction of their own per
/// playlist, provided nobody changed or filled it meanwhile. Looking them up is bounded in time: rules may ask for a lot.
pub struct Fills {
    /// `FILL_TIME`; another in tests.
    time: Duration,
    turns: Arc<tokio::sync::Semaphore>,
    /// How many users try rules out or save them at once (edit.rs), and each of them one at a time: apart from the turns
    /// above, so that nobody's rules keep others from their playlists.
    trying: Arc<tokio::sync::Semaphore>,
    trying_by: Mutex<HashMap<String, Arc<tokio::sync::Semaphore>>>,
    /// The playlists whose rules (their hash) took too long, until when they are left alone.
    rests: Mutex<HashMap<String, (u64, Instant)>>,
    /// The rules (their hash) that cannot be followed, by playlist: said once each.
    said: Mutex<HashMap<String, u64>>,
}

impl Default for Fills {
    fn default() -> Self {
        let turns = || Arc::new(tokio::sync::Semaphore::new(TURNS));
        Fills { time: FILL_TIME, turns: turns(), trying: turns(), trying_by: Mutex::default(), rests: Mutex::default(), said: Mutex::default() }
    }
}

/// Rules are remembered by their hash: they may be long.
fn hash(rules: &str) -> u64 {
    xxhash_rust::xxh3::xxh3_64(rules.as_bytes())
}

/// Puts an entry into one of the maps above, which start over when they are full.
fn remember<T>(map: &Mutex<HashMap<String, T>>, id: &str, what: T) {
    let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= REMEMBERED {
        map.clear();
    }
    map.insert(id.to_string(), what);
}

/// One read's work.
struct Filling<'a> {
    db: &'a Db,
    options: &'a LibraryOptions,
    fields: &'a Fields,
    viewer: Viewer,
    fills: &'a Fills,
    /// When looking up has to be over.
    until: Instant,
    /// Set when nobody waits for it any more.
    gone: Option<&'a Arc<AtomicBool>>,
}

/// A playlist being filled: what its row said, and the playlists its rules name, which come first.
struct Open {
    id: String,
    rules: String,
    evaluated_at: String,
    criteria: Criteria,
    query: Query,
    named: std::vec::IntoIter<String>,
}

impl Fills {
    /// Before the owner of a smart playlist reads it: its songs looked up anew, when that is due, those of the smart
    /// playlists its rules name first. Whatever goes wrong, a playlist keeps the songs it had.
    pub async fn when_due(self: &Arc<Self>, db: &Arc<Db>, options: &Arc<LibraryOptions>, fields: &Arc<Fields>, user_id: &str, id: &str) {
        let run = |turn: Option<tokio::sync::OwnedSemaphorePermit>| {
            let (fills, db, options, fields, user_id, id) = (self.clone(), db.clone(), options.clone(), fields.clone(), user_id.to_string(), id.to_string());
            tokio::task::spawn_blocking(move || {
                // (held until the work is over, also when the client has gone)
                let fill = turn.is_some();
                let viewer = match db.read_blocking(|conn| Viewer::load(conn, &user_id)) {
                    Ok(Some(viewer)) => viewer,
                    _ => return false,
                };
                let filling = Filling { db: &db, options: &options, fields: &fields, viewer, fills: &fills, until: Instant::now() + fills.time, gone: None };
                if fill {
                    filling.fill(vec![id.clone()], None);
                }
                !fill && matches!(filling.open(&id, &[]), Ok(Some(_)))
            })
        };
        // most reads find nothing to do, and need no turn
        if !run(None).await.unwrap_or(false) {
            return;
        }
        let Ok(Ok(turn)) = tokio::time::timeout(FILL_TIME, self.turns.clone().acquire_owned()).await else { return };
        let _ = run(Some(turn)).await;
    }

    /// Whether a playlist with these rules is left alone: they took too long a while ago.
    fn rests(&self, id: &str, rules: &str) -> bool {
        let rests = self.rests.lock().unwrap_or_else(|e| e.into_inner());
        rests.get(id).is_some_and(|(slow, until)| *slow == hash(rules) && Instant::now() < *until)
    }

    /// Says once per playlist and rules why its songs were not looked up anew.
    fn say(&self, id: &str, rules: &str, why: &str) {
        let rules = hash(rules);
        if self.said.lock().unwrap_or_else(|e| e.into_inner()).get(id) != Some(&rules) {
            warn!(playlist = id, why, "a smart playlist's rules cannot be followed: it keeps the songs it had");
            remember(&self.said, id, rules);
        }
    }
}

/// A row that cannot be read, among SQLite's errors.
fn sqlite(e: QueryError) -> rusqlite::Error {
    match e {
        QueryError::Sqlite(e) => e,
        QueryError::Unreadable(what) => rusqlite::Error::ToSqlConversionFailure(what.into()),
    }
}

impl Filling<'_> {
    /// `refreshSmartPlaylistTree`, without calling itself: a chain of playlists may be long.
    ///
    /// `ids`: the playlists to fill, one after the other. `held`: one whose rules are being changed. It is not filled, and
    /// neither are the playlists that need its songs, whichever way: what it will hold is not known yet. True: there were
    /// such playlists, which stay as they are.
    fn fill(&self, ids: Vec<String>, held: Option<&str>) -> bool {
        let mut seen: HashSet<String> = HashSet::new();
        // the held one, and those that need it
        let mut waiting: HashSet<String> = held.iter().map(|id| id.to_string()).collect();
        let mut open: Vec<Open> = Vec::new();
        let (mut ids, mut next) = (ids.into_iter(), None::<String>);
        loop {
            if self.is_over() {
                break;
            }
            if let Some(id) = next.take() {
                let above: Vec<String> = open.iter().map(|playlist| playlist.id.clone()).collect();
                match self.open(&id, &above) {
                    Ok(Some(playlist)) => open.push(playlist),
                    Ok(None) => {}
                    Err(e) => warn!(playlist = id, error = %e, "a smart playlist could not be read"),
                }
            }
            let Some(playlist) = open.last_mut() else {
                next = ids.next().filter(|id| !waiting.contains(id) && seen.len() < MAX_PLAYLISTS && seen.insert(id.clone()));
                if next.is_none() && ids.len() == 0 {
                    break;
                }
                continue;
            };
            if let Some(named) = playlist.named.next() {
                // (one still open further up may turn out to need it, too)
                let further_up = || open[..open.len() - 1].iter().any(|playlist| playlist.id == named);
                if waiting.contains(&named) || (held.is_some() && further_up()) {
                    waiting.extend(open.iter().map(|playlist| playlist.id.clone()));
                } else if seen.len() < MAX_PLAYLISTS && seen.insert(named.clone()) {
                    next = Some(named);
                }
                continue;
            }
            let playlist = open.pop().expect("the last one");
            if waiting.contains(&playlist.id) {
                continue;
            }
            // the ones before it took all the time: it was not slow itself, and comes first at another read
            if self.is_over() {
                break;
            }
            let picked = look_up(self.db, &playlist.query, &playlist.criteria, self.until, self.gone);
            let Err(e) = picked.and_then(|picked| self.write_down(&playlist, &picked)) else { continue };
            match code(&e) {
                // nobody waits any more: that says nothing about its rules
                Some(ErrorCode::OperationInterrupted) if self.has_gone() => break,
                // out of time: not this one again for a while. What names it is filled at the next read, with the songs
                // this one has
                Some(ErrorCode::OperationInterrupted) => {
                    warn!(playlist = playlist.id, "a smart playlist's rules take too long: it keeps the songs it had, for {} min", REST.as_secs() / 60);
                    remember(&self.fills.rests, &playlist.id, (hash(&playlist.rules), Instant::now() + REST));
                    break;
                }
                // somebody else is writing: the others would wait, too
                Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => {
                    debug!(playlist = playlist.id, "the database is busy: a smart playlist is filled at another read");
                    break;
                }
                // the disk or the database, whatever the rules
                Some(
                    ErrorCode::DiskFull
                    | ErrorCode::SystemIoFailure
                    | ErrorCode::DatabaseCorrupt
                    | ErrorCode::NotADatabase
                    | ErrorCode::ReadOnly
                    | ErrorCode::OutOfMemory
                    | ErrorCode::CannotOpen,
                )
                | None => {
                    warn!(playlist = playlist.id, error = %brief(&e), "a smart playlist could not be filled anew: it keeps the songs it had");
                }
                // a query SQLite refuses (too many conditions, a text too long)
                Some(_) => self.fills.say(&playlist.id, &playlist.rules, &brief(&e)),
            }
        }
        waiting.len() > usize::from(held.is_some())
    }

    fn has_gone(&self) -> bool {
        self.gone.is_some_and(|gone| gone.load(Ordering::Relaxed))
    }

    /// Nothing more is looked up: the time is over, or nobody waits.
    fn is_over(&self) -> bool {
        self.has_gone() || Instant::now() >= self.until
    }

    /// A playlist whose songs are due to be looked up (`shouldRefreshSmartPlaylist`), with its query; None: it stays as it
    /// is. `above`: the playlists being filled that led here, which hold nothing until they are filled (Navidrome has
    /// emptied them by then).
    fn open(&self, id: &str, above: &[String]) -> Result<Option<Open>, DbError> {
        self.db.read_blocking(|conn| {
            let found = catalog::playlists(conn, &self.viewer, self.options, Some(id), None).map_err(sqlite)?;
            let Some(playlist) = found.into_iter().next().filter(|playlist| !playlist.rules.is_empty()) else { return Ok(None) };
            let Ok(criteria) = read_rules(&playlist.rules, &playlist.path) else { return Ok(None) };
            if !is_due(&playlist, &criteria, self.options, &self.viewer) || self.fills.rests(id, &playlist.rules) {
                return Ok(None);
            }
            let empty: Vec<&str> = above.iter().map(String::as_str).chain([id]).collect();
            let query = match build(&criteria, self.fields, &self.viewer, &empty) {
                Ok(query) => query,
                Err(why) => {
                    self.fills.say(id, &playlist.rules, &why);
                    return Ok(None);
                }
            };
            let named = children(conn, &self.viewer, &criteria).map_err(sqlite)?.into_iter();
            Ok(Some(Open { id: playlist.id, rules: playlist.rules, evaluated_at: playlist.evaluated_at, criteria, query, named }))
        })
    }

    /// Writes a playlist's songs down, with their number and length and the time. Nothing, when the playlist was changed or
    /// filled since it was read.
    fn write_down(&self, playlist: &Open, picked: &[Picked]) -> Result<(), DbError> {
        self.db.write_blocking_within(WRITE_WAIT, |tx| {
            let now = catalog::playlists(tx, &self.viewer, self.options, Some(&playlist.id), None).map_err(sqlite)?;
            if !now.first().is_some_and(|now| now.rules == playlist.rules && now.evaluated_at == playlist.evaluated_at && now.owner_id == self.viewer.id) {
                return Ok(());
            }
            put_songs(tx, &playlist.id, picked)?;
            debug!(playlist = playlist.id, songs = picked.len(), "filled a smart playlist anew");
            Ok(())
        })
    }
}

/// A song the rules pick.
struct Picked {
    place: i64,
    song: String,
    /// Its file is there: a missing song is kept in the playlist, and not shown.
    there: bool,
    duration: f64,
}

/// The songs the rules pick, looked up without the write lock and within the time there is, or until nobody waits for them
/// any more (`gone`).
fn look_up(db: &Db, query: &Query, criteria: &Criteria, until: Instant, gone: Option<&Arc<AtomicBool>>) -> Result<Vec<Picked>, DbError> {
    db.read_blocking(|conn| {
        within(conn, until, gone, || {
            let limit = limit(conn, criteria, query)?;
            let mut sql = format!(
                "SELECT row_number() over (order by {order}) as id, media_file.id as media_file_id, coalesce(media_file.missing, 0) = 0, \
                 cast(coalesce(media_file.duration, 0) as real) {from} WHERE {filter} ORDER BY {order}",
                order = query.order_by,
                from = query.from.sql,
                filter = query.filter.sql
            );
            if limit > 0 {
                sql.push_str(&format!(" LIMIT {limit} OFFSET {}", criteria.offset.max(0)));
            }
            let args = query.from.args.iter().chain(&query.filter.args);
            let picked = |r: &rusqlite::Row| Ok(Picked { place: r.get(0)?, song: r.get(1)?, there: r.get(2)?, duration: r.get(3)? });
            conn.prepare(&sql)?.query_map(params_from_iter(args), picked)?.collect()
        })
    })
}

/// The playlist's songs replaced by these, with their number and length, and now as the time it was filled.
fn put_songs(tx: &Connection, id: &str, picked: &[Picked]) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM playlist_tracks WHERE playlist_id = ?1", [id])?;
    let mut insert = tx.prepare("INSERT INTO playlist_tracks (id, playlist_id, media_file_id) VALUES (?1, ?2, ?3)")?;
    for picked in picked {
        insert.execute((picked.place, id, &picked.song))?;
    }
    refresh_counters(tx, id).map_err(sqlite)?;
    tx.execute("UPDATE playlist SET evaluated_at = updated_at WHERE id = ?1", [id])?;
    Ok(())
}

/// What SQLite says of a query that was stopped.
fn interrupted() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT), Some("out of time".into()))
}

/// An error in few words: some of SQLite's carry the whole query.
fn brief(e: &DbError) -> String {
    match e {
        DbError::Sqlite(rusqlite::Error::SqlInputError { msg, .. }) => msg.clone(),
        e => e.to_string().chars().take(300).collect(),
    }
}

fn code(e: &DbError) -> Option<ErrorCode> {
    match e {
        DbError::Sqlite(e) => e.sqlite_error_code(),
        DbError::Task => None,
    }
}

/// Runs a query that is stopped when its time is over, or when nobody waits for it any more (`SQLITE_INTERRUPT`).
fn within<T>(conn: &Connection, until: Instant, gone: Option<&Arc<AtomicBool>>, query: impl FnOnce() -> rusqlite::Result<T>) -> rusqlite::Result<T> {
    let (stop, gone) = (conn.get_interrupt_handle(), gone.cloned());
    let left = move || {
        let left = until.saturating_duration_since(Instant::now());
        match &gone {
            Some(gone) if gone.load(Ordering::Relaxed) => Duration::ZERO,
            // looked at now and then
            Some(_) => left.min(Duration::from_millis(100)),
            None => left,
        }
    };
    if left().is_zero() {
        return Err(interrupted());
    }
    let (over, wait) = std::sync::mpsc::channel::<()>();
    let clock = std::thread::Builder::new().name("smart-playlist-clock".into()).spawn(move || {
        // again and again until the query is over: SQLite forgets an interrupt that comes between two statements
        while wait.recv_timeout(left().max(Duration::from_millis(20))) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            if left().is_zero() {
                stop.interrupt();
            }
        }
    });
    // no clock, no query: nothing would end it
    let clock = clock.map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
    let result = query();
    // the clock is gone before the connection is used for anything else
    drop(over);
    let _ = clock.join();
    result
}

/// `refreshChildPlaylists`: the playlists the rules name that the user may see.
fn children(conn: &Connection, viewer: &Viewer, criteria: &Criteria) -> QueryResult<Vec<String>> {
    fn named(rule: &Expression, ids: &mut Vec<Sql>, paths: &mut Vec<Sql>) {
        match rule {
            Expression::All(list) | Expression::Any(list) => list.iter().for_each(|rule| named(rule, ids, paths)),
            Expression::Op("inPlaylist" | "notInPlaylist", values) => {
                let text = |key: &str| values.get(key).and_then(Value::as_str).filter(|text| !text.is_empty());
                ids.extend(text("id").map(|id| Sql::Text(id.into())));
                paths.extend(text("path").into_iter().flat_map(path_variants).map(Sql::Text));
            }
            Expression::Op(..) => {}
        }
    }
    let (mut ids, mut paths) = (Vec::new(), Vec::new());
    named(&criteria.expression, &mut ids, &mut paths);
    if ids.is_empty() && paths.is_empty() {
        return Ok(Vec::new());
    }
    let which = Cond::and(vec![Cond::or(vec![Cond::is_in("playlist.id", ids), Cond::is_in("playlist.path", paths)]), catalog::playlist_filter(viewer)]);
    let mut statement = conn.prepare(&format!("SELECT playlist.id FROM playlist WHERE {}", which.sql))?;
    let found = statement.query_map(params_from_iter(which.args), |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(found)
}

/// `EffectiveLimit`: the limit set, or that part of the songs that match, at least one; 0: no limit.
fn limit(conn: &Connection, criteria: &Criteria, query: &Query) -> rusqlite::Result<i64> {
    if criteria.limit != 0 || criteria.limit_percent <= 0 {
        return Ok(criteria.limit.max(0));
    }
    let args = query.count_from.args.iter().chain(&query.filter.args);
    let count = format!("SELECT count(*) {} WHERE {}", query.count_from.sql, query.filter.sql);
    let all: i64 = conn.prepare(&count)?.query_row(params_from_iter(args), |r| r.get(0))?;
    Ok(if all <= 0 { 0 } else { (all * criteria.limit_percent / 100).max(1) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewer(is_admin: bool) -> Viewer {
        Viewer { id: "me".into(), name: "me".into(), is_admin, libraries: vec![1], all_libraries: 1 }
    }

    fn fields() -> Fields {
        Fields::new(&crate::admin::maintenance::default_mappings())
    }

    fn query(rules: &str) -> Built<Query> {
        build(&Criteria::from_json(rules)?, &fields(), &viewer(true), &[])
    }

    fn filter(rules: &str) -> (String, Vec<Sql>) {
        let query = query(rules).unwrap_or_else(|e| panic!("{rules}: {e}"));
        (query.filter.sql, query.filter.args)
    }

    #[test]
    fn rules_become_conditions_as_navidromes_do() {
        let text = |s: &str| Sql::Text(s.into());
        assert_eq!(
            filter(r#"{"all":[{"is":{"title":"A"}},{"gt":{"year":1999}}]}"#),
            ("(media_file.title = ? AND media_file.year > ?)".into(), vec![text("A"), Sql::Real(1999.0)])
        );
        assert_eq!(filter(r#"{"any":[{"is":{"title":null}},{"isNot":{"title":["A","B"]}}]}"#).0, "(media_file.title IS NULL OR media_file.title NOT IN (?,?))");
        // a song without an annotation counts as never played, not loved, not rated
        assert_eq!(filter(r#"{"all":[{"lt":{"playcount":"3"}}]}"#).0, "((annotation.play_count < ? OR annotation.play_count IS NULL))");
        assert_eq!(filter(r#"{"all":[{"gt":{"playcount":3}}]}"#).0, "(annotation.play_count > ?)");
        assert_eq!(filter(r#"{"all":[{"is":{"loved":false}}]}"#).0, "((annotation.starred = ? OR annotation.starred IS NULL))");
        assert_eq!(filter(r#"{"all":[{"contains":{"playcount":1}}]}"#), ("(COALESCE(annotation.play_count, 0) LIKE ?)".into(), vec![text("%1%")]));
        // several on one tag are one lookup; "is not" means none of the song's values is
        let (sql, args) = filter(r#"{"any":[{"is":{"genre":"Rock"}},{"startsWith":{"genre":"Po"}},{"is":{"title":"A"}}]}"#);
        assert_eq!(
            sql,
            "(media_file.title = ? OR exists (select 1 from json_tree(media_file.tags, '$.genre') where key='value' and (value = ? OR value LIKE ?)))"
        );
        assert_eq!(args, [text("A"), text("Rock"), text("Po%")]);
        assert!(filter(r#"{"all":[{"isNot":{"composer":"X"}}]}"#).0.starts_with("(not exists (select 1 from media_file_artists"));
        // a bpm is a number, wherever it is
        assert_eq!(filter(r#"{"all":[{"isMissing":{"bpm":true}}]}"#).0, "((media_file.bpm IS NULL))");
        assert_eq!(
            filter(r#"{"all":[{"isPresent":{"lyrics":"true"}}]}"#).0,
            "((media_file.lyrics IS NOT NULL AND media_file.lyrics <> ? AND media_file.lyrics <> ?))"
        );
        // another's private playlists are nobody else's to look into
        let mine = build(&Criteria::from_json(r#"{"all":[{"inPlaylist":{"id":"p"}}]}"#).unwrap(), &fields(), &viewer(false), &["me", "above"]).unwrap();
        assert!(mine.filter.sql.contains("(playlist.public = ? OR playlist.owner_id = ?)"), "{}", mine.filter.sql);
        assert!(mine.filter.sql.contains("pl.playlist_id NOT IN (?,?)"), "the ones being filled hold nothing: {}", mine.filter.sql);
    }

    #[test]
    fn rules_that_cannot_be_followed_say_why() {
        for (rules, why) in [
            (r#"{"all":[{"is":{"nonsense":1}}]}"#, "no field"),
            (r#"{"all":[{"is":{"random":1}}]}"#, "sort by"),
            (r#"{"all":[{"gt":{"year":[1,2]}}]}"#, "nothing is above"),
            (r#"{"all":[{"inTheRange":{"genre":["a","b"]}}]}"#, "a range does not work"),
            (r#"{"all":[{"inTheRange":{"year":[1]}}]}"#, "two values"),
            (r#"{"all":[{"inTheLast":{"lastplayed":"soon"}}]}"#, "whole number"),
            (r#"{"all":[{"inTheLast":{"lastplayed":99999999999999}}]}"#, "whole number"),
            (r#"{"all":[{"inTheLast":{"lastplayed":"99999999999999"}}]}"#, "too far"),
            (r#"{"all":[{"isMissing":{"title":true}}]}"#, "cannot be missing"),
            (r#"{"all":[{"inPlaylist":{"id":""}}]}"#, "not said"),
            (r#"{"all":[]}"#, "missing rules"),
            ("nonsense", "not JSON"),
        ] {
            let said = query(rules).map(|q| q.filter.sql).expect_err(rules);
            assert!(said.contains(why), "{rules}: {said}");
        }
        let deep = format!("{}{}{}", r#"{"all":["#.repeat(60), r#"{"is":{"title":"A"}}"#, "]}".repeat(60));
        assert!(query(&deep).map(|q| q.filter.sql).expect_err("deep").contains("50 deep"), "no deeper than SQLite and the stack bear");
        let many = format!(r#"{{"any":[{}]}}"#, vec![r#"{"is":{"title":"A"}}"#; 5001].join(","));
        assert!(query(&many).map(|q| q.filter.sql).expect_err("many").contains("5000 rules"));
    }

    #[test]
    fn songs_are_sorted_by_what_is_known() {
        let order = |rules: &str| query(rules).unwrap().order_by;
        let by = |sort: &str, order_: &str| order(&format!(r#"{{"all":[{{"is":{{"title":"A"}}}}],"sort":"{sort}","order":"{order_}"}}"#));
        assert_eq!(by("", ""), "media_file.title asc");
        assert_eq!(by("nonsense", "desc"), "media_file.title asc", "nothing to sort by: the title, whatever the order");
        assert_eq!(by("+year, -playcount", ""), "media_file.year asc, COALESCE(annotation.play_count, 0) desc");
        assert_eq!(by("-year,title", "desc"), "media_file.year asc, media_file.title desc");
        assert_eq!(by("bpm", ""), "CAST(media_file.bpm AS REAL) asc");
        assert_eq!(by("genre", ""), "COALESCE(json_extract(media_file.tags, '$.genre[0].value'), '') asc");
        assert_eq!(by("random", ""), "random() asc");
        assert!(query(r#"{"all":[{"is":{"title":"A"}}],"sort":"albumrating"}"#).unwrap().from.sql.contains("album_annotation"), "what is sorted by is joined");
    }

    #[test]
    fn values_are_written_as_go_writes_them() {
        for (value, written) in [
            ("1999.0", "1999"),
            ("999999", "999999"),
            ("1000000", "1e+06"),
            ("1234567", "1.234567e+06"),
            ("0.0001", "0.0001"),
            ("0.00001", "1e-05"),
            ("-3.25", "-3.25"),
            ("0", "0"),
            ("[1,\"a\",null]", "[1 a <nil>]"),
            ("true", "true"),
        ] {
            assert_eq!(sprint(&serde_json::from_str(value).unwrap()), written);
        }
    }

    #[test]
    fn a_playlists_file_is_found_from_the_one_that_names_it() {
        let slashes = |text: String| text.replace('\\', "/");
        assert_eq!(slashes(resolve_path("../lists/./child.nsp", "/music/other/me.nsp")), "/music/lists/child.nsp");
        assert_eq!(slashes(resolve_path("/music//a/../b.nsp", "/x/y.nsp")), "/music/b.nsp");
        assert_eq!(slashes(resolve_path("../../../b.nsp", "/x/y.nsp")), "/b.nsp");
        assert_eq!(slashes(resolve_path("b.nsp", "")), "b.nsp", "made here, it has no folder");
    }

    /// A library made for the test: `songs` songs by one artist, and the user "me".
    struct Library {
        dir: std::path::PathBuf,
        db: Arc<Db>,
        options: Arc<LibraryOptions>,
        fields: Arc<Fields>,
    }

    impl Library {
        fn new(songs: usize) -> Library {
            let dir = std::env::temp_dir().join(format!("sonus-smart-{}", crate::id::random_hex(8).unwrap()));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("navidrome.db");
            crate::schema::create(&file, "/music").unwrap();
            let db = Db::open(&file).unwrap();
            db.write_blocking(|tx| {
                tx.execute(
                    "INSERT INTO user (id, user_name, name, email, password, is_admin, created_at, updated_at) VALUES ('me', 'me', 'me', '', '', 1, '', '')",
                    [],
                )?;
                let mut add =
                    tx.prepare("INSERT INTO media_file (id, title, path, suffix, duration, library_id, tags) VALUES (?1, ?1, ?1, 'mp3', 60, 1, ?2)")?;
                for i in 0..songs {
                    add.execute((format!("song-{i:05}"), r#"{"genre":[{"id":"g","value":"Rock"}]}"#))?;
                }
                Ok(())
            })
            .unwrap();
            Library { dir, db, options: Arc::default(), fields: Arc::new(fields()) }
        }

        fn playlist(&self, id: &str, rules: &str) {
            self.db.write_blocking(|tx| tx.execute("INSERT INTO playlist (id, name, owner_id, rules) VALUES (?1, ?1, 'me', ?2)", (id, rules))).unwrap();
        }

        async fn read(&self, fills: &Arc<Fills>, id: &str) -> Vec<String> {
            fills.when_due(&self.db, &self.options, &self.fields, "me", id).await;
            let songs = self.db.read_blocking(|conn| {
                conn.prepare("SELECT media_file_id FROM playlist_tracks WHERE playlist_id = ?1 ORDER BY id")?.query_map([id], |r| r.get(0))?.collect()
            });
            songs.unwrap()
        }
    }

    impl Drop for Library {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[tokio::test]
    async fn a_long_chain_of_playlists_ends() {
        let library = Library::new(3);
        library
            .db
            .write_blocking(|tx| {
                let mut add = tx.prepare("INSERT INTO playlist (id, name, owner_id, rules) VALUES (?1, ?1, 'me', ?2)")?;
                for i in 0..5000 {
                    add.execute((format!("p{i}"), format!(r#"{{"any":[{{"inPlaylist":{{"id":"p{}"}}}},{{"is":{{"title":"song-00001"}}}}]}}"#, i + 1)))?;
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(library.read(&Arc::default(), "p0").await, ["song-00001"]);
        let filled: i64 =
            library.db.read_blocking(|conn| conn.query_row("SELECT count(*) FROM playlist WHERE evaluated_at IS NOT NULL", [], |r| r.get(0))).unwrap();
        assert_eq!(filled, MAX_PLAYLISTS as i64);
    }

    #[tokio::test]
    async fn rules_that_take_too_long_are_stopped_and_left_alone_for_a_while() {
        let library = Library::new(2000);
        library.playlist("quick", r#"{"all":[{"is":{"title":"song-00007"}}]}"#);
        // eight hundred lookups for each of two thousand songs, none of which decides anything
        let naming = |other: &str| {
            let lookups = vec![r#"{"contains":{"genre":""}}"#; 800].join(",");
            format!(r#"{{"any":[{{"all":[{lookups}]}},{{"inPlaylist":{{"id":"{other}"}}}}]}}"#)
        };
        library.playlist("slow", &naming("quick"));
        library.playlist("slower", &naming("slow"));
        library
            .db
            .write_blocking(|tx| tx.execute("INSERT INTO playlist_tracks (id, playlist_id, media_file_id) VALUES (1, 'slower', 'song-00001')", []))
            .unwrap();
        let fills = Arc::new(Fills { time: Duration::from_millis(300), ..Fills::default() });
        let started = Instant::now();
        assert_eq!(library.read(&fills, "slower").await, ["song-00001"], "the songs it had");
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        let rests = |id: &str| {
            let rules: String = library.db.read_blocking(|conn| conn.query_row("SELECT rules FROM playlist WHERE id = ?1", [id], |r| r.get(0))).unwrap();
            fills.rests(id, &rules)
        };
        // the one that is slow rests, not what names it; the first of them took no time and is done
        assert!(rests("slow") && !rests("slower"));
        assert_eq!(library.read(&fills, "quick").await, ["song-00007"]);
        // the next read goes on without it, to what is slow itself here, and then nobody waits any more
        library.read(&fills, "slower").await;
        assert!(rests("slower"));
        let started = Instant::now();
        library.read(&fills, "slower").await;
        assert!(started.elapsed() < Duration::from_millis(250), "{:?}", started.elapsed());
        // other rules are another matter
        library.db.write_blocking(|tx| tx.execute(r#"UPDATE playlist SET rules = '{"all":[{"is":{"title":"song-00003"}}]}' WHERE id = 'slower'"#, [])).unwrap();
        assert_eq!(library.read(&fills, "slower").await, ["song-00003"]);
    }

    #[tokio::test]
    async fn no_time_left_is_no_query_and_a_turn_lasts_as_long_as_its_work() {
        let library = Library::new(2000);
        let past = library.db.read_blocking(|conn| within(conn, Instant::now(), None, || Ok(())));
        assert_eq!(past.err().and_then(|e| code(&e)), Some(ErrorCode::OperationInterrupted));
        // stopped however often a statement starts anew
        let started = Instant::now();
        let busy = library.db.read_blocking(|conn| {
            within(conn, Instant::now() + Duration::from_millis(100), None, || {
                loop {
                    conn.query_row("SELECT count(*) FROM media_file a, media_file b WHERE a.title < b.title", [], |r| r.get::<_, i64>(0))?;
                }
                #[allow(unreachable_code)]
                Ok(())
            })
        });
        assert_eq!(busy.err().and_then(|e| code(&e)), Some(ErrorCode::OperationInterrupted));
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());

        library.playlist("slow", &format!(r#"{{"all":[{}]}}"#, vec![r#"{"contains":{"genre":""}}"#; 800].join(",")));
        let fills = Arc::new(Fills { time: Duration::from_millis(1500), ..Fills::default() });
        // the client leaves at once
        let client = {
            let (fills, db, options, fields) = (fills.clone(), library.db.clone(), library.options.clone(), library.fields.clone());
            tokio::spawn(async move { fills.when_due(&db, &options, &fields, "me", "slow").await })
        };
        let free = async |n: usize| {
            tokio::time::timeout(Duration::from_secs(30), async {
                while fills.turns.available_permits() != n {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("a turn taken, or given back");
        };
        free(TURNS - 1).await;
        client.abort();
        assert!(client.await.is_err_and(|e| e.is_cancelled()), "it was still being looked up");
        assert_eq!(fills.turns.available_permits(), TURNS - 1, "the turn is not free before the work is over");
        free(TURNS).await;
    }

    #[tokio::test]
    async fn a_playlist_does_not_wait_long_for_other_writers() {
        let library = Library::new(3);
        library.playlist("mine", r#"{"all":[{"is":{"filetype":"mp3"}}],"sort":"title"}"#);
        library.playlist("wrong", r#"{"all":[{"is":{"nonsense":1}}]}"#);
        let other = Connection::open(library.db.path()).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let fills: Arc<Fills> = Arc::default();
        let started = Instant::now();
        assert!(library.read(&fills, "mine").await.is_empty(), "not filled yet");
        assert!(started.elapsed() < Duration::from_secs(6), "{:?}", started.elapsed());
        // rules that cannot be followed ask for no lock at all
        let started = Instant::now();
        library.read(&fills, "wrong").await;
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        other.execute_batch("ROLLBACK").unwrap();
        assert_eq!(library.read(&fills, "mine").await.len(), 3);
    }

    #[tokio::test]
    async fn rules_that_take_too_long_are_not_saved() {
        let library = Library::new(2000);
        library.playlist("mine", r#"{"all":[{"is":{"title":"song-00007"}}]}"#);
        let slow = format!(r#"{{"all":[{}]}}"#, vec![r#"{"contains":{"genre":""}}"#; 800].join(","));
        let fills = Arc::new(Fills { time: Duration::from_millis(300), ..Fills::default() });
        assert_eq!(library.read(&fills, "mine").await, ["song-00007"]);
        let ask = async |method: &'static str, query: String| {
            let params = crate::subsonic::params::Params::parse(query.as_bytes(), None).unwrap();
            fills.edit(&library.db, &library.options, &library.fields, "me", method, &params).await
        };
        let started = Instant::now();
        for (method, query) in [
            ("previewSonusSmartPlaylist", format!("rules={slow}")),
            ("saveSonusSmartPlaylist", format!("id=mine&name=other&rules={slow}")),
            ("saveSonusSmartPlaylist", format!("name=new&rules={slow}")),
        ] {
            assert_eq!(ask(method, query).await, Err(edit::Refused::TooLong), "{method}");
        }
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
        let all: String = library
            .db
            .read_blocking(|conn| conn.query_row("SELECT group_concat(name || length(rules) || song_count) FROM playlist", [], |r| r.get(0)))
            .unwrap();
        assert_eq!(all, format!("mine{}1", r#"{"all":[{"is":{"title":"song-00007"}}]}"#.len()));
        // more songs than a preview names are counted all the same
        let preview = ask("previewSonusSmartPlaylist", r#"rules={"all":[{"is":{"filetype":"mp3"}}]}"#.into()).await.unwrap();
        assert!(preview.starts_with(r#""sonusSmartPreview":{"songCount":2000,"duration":120000,"songId":["#), "{}", &preview[..90]);
        assert_eq!(preview.matches("song-").count(), 500);
        assert_eq!((fills.turns.available_permits(), fills.trying.available_permits()), (TURNS, TURNS));
    }

    #[tokio::test]
    async fn trying_rules_out_keeps_nobody_from_their_playlists() {
        let library = Library::new(2000);
        library.playlist("mine", r#"{"all":[{"is":{"title":"song-00007"}}]}"#);
        let slow = format!(r#"rules={{"all":[{}]}}"#, vec![r#"{"contains":{"genre":""}}"#; 800].join(","));
        let fills = Arc::<Fills>::default();
        let ask = |query: String| {
            let (fills, db, options, fields) = (fills.clone(), library.db.clone(), library.options.clone(), library.fields.clone());
            tokio::spawn(async move {
                let params = crate::subsonic::params::Params::parse(query.as_bytes(), None).unwrap();
                fills.edit(&db, &options, &fields, "me", "previewSonusSmartPlaylist", &params).await
            })
        };
        // one user's questions wait for each other, and take none of the turns for filling
        let (first, second) = (ask(slow.clone()), ask(slow));
        tokio::time::timeout(Duration::from_secs(10), async {
            while fills.trying.available_permits() == TURNS {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("one is asked");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!((fills.turns.available_permits(), fills.trying.available_permits()), (TURNS, TURNS - 1));
        assert_eq!(library.read(&fills, "mine").await, ["song-00007"]);
        // a client that leaves stops its question long before its time is over
        first.abort();
        second.abort();
        let started = Instant::now();
        assert_eq!(
            ask(r#"rules={"all":[{"is":{"title":"song-00003"}}]}"#.into()).await.unwrap().unwrap(),
            r#""sonusSmartPreview":{"songCount":1,"duration":60,"songId":["song-00003"]}"#
        );
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    }

    #[tokio::test]
    async fn the_playlists_rules_name_are_filled_before_they_are_tried_or_saved() {
        let library = Library::new(5);
        library.playlist("named", r#"{"all":[{"is":{"title":"song-00002"}}]}"#);
        let fills = Arc::<Fills>::default();
        let rules = r#"rules={"any":[{"inPlaylist":{"id":"named"}},{"is":{"title":"song-00004"}}],"refreshDelay":"24h"}"#;
        for (method, query) in [("previewSonusSmartPlaylist", rules.to_string()), ("saveSonusSmartPlaylist", format!("name=new&{rules}"))] {
            library.db.write_blocking(|tx| tx.execute_batch("DELETE FROM playlist_tracks; UPDATE playlist SET evaluated_at = NULL")).unwrap();
            let params = crate::subsonic::params::Params::parse(query.as_bytes(), None).unwrap();
            let said = fills.edit(&library.db, &library.options, &library.fields, "me", method, &params).await.unwrap();
            assert!(method.starts_with("save") || said.contains(r#""songId":["song-00002","song-00004"]"#), "{said}");
        }
        let saved: i64 = library.db.read_blocking(|conn| conn.query_row("SELECT song_count FROM playlist WHERE name = 'new'", [], |r| r.get(0))).unwrap();
        assert_eq!(saved, 2);
        // two that name each other: what the old rules had picked is not picked by way of the other one
        library.playlist("one", r#"{"any":[{"inPlaylist":{"id":"other"}},{"is":{"title":"song-00001"}}],"sort":"title"}"#);
        library.playlist("other", r#"{"any":[{"inPlaylist":{"id":"one"}},{"is":{"title":"song-00002"}}],"sort":"title"}"#);
        assert_eq!(library.read(&fills, "one").await, ["song-00001", "song-00002"]);
        library.db.write_blocking(|tx| tx.execute("UPDATE playlist SET evaluated_at = NULL", [])).unwrap();
        let query = r#"id=one&rules={"any":[{"inPlaylist":{"id":"other"}},{"is":{"title":"song-00003"}}],"sort":"title"}"#;
        let params = crate::subsonic::params::Params::parse(query.as_bytes(), None).unwrap();
        fills.edit(&library.db, &library.options, &library.fields, "me", "saveSonusSmartPlaylist", &params).await.unwrap();
        assert_eq!(library.read(&fills, "one").await, ["song-00002", "song-00003"]);
    }

    #[tokio::test]
    async fn a_playlist_that_needs_the_one_being_changed_stays_as_it_is() {
        let library = Library::new(6);
        let fills = Arc::<Fills>::default();
        library.playlist("held", r#"{"any":[{"is":{"title":"song-00001"}}]}"#);
        // needs it directly, by way of that one, and as what it is not
        library.playlist("near", r#"{"any":[{"inPlaylist":{"id":"held"}},{"is":{"title":"song-00002"}}],"sort":"title","refreshDelay":"24h"}"#);
        library.playlist("far", r#"{"any":[{"inPlaylist":{"id":"near"}},{"is":{"title":"song-00003"}}],"sort":"title","refreshDelay":"24h"}"#);
        library.playlist("not", r#"{"all":[{"notInPlaylist":{"id":"held"}}],"sort":"title","refreshDelay":"24h"}"#);
        library.playlist("other", r#"{"any":[{"is":{"title":"song-00005"}}],"refreshDelay":"24h"}"#);
        let near = ["song-00001", "song-00002"];
        assert_eq!(library.read(&fills, "near").await, near);
        assert_eq!(library.read(&fills, "far").await, ["song-00001", "song-00002", "song-00003"]);
        let not = library.read(&fills, "not").await;
        assert_eq!(not.len(), 5);
        library.db.write_blocking(|tx| tx.execute("UPDATE playlist SET evaluated_at = NULL", [])).unwrap();

        let ask = async |method: &'static str, rules: &str| {
            let params = crate::subsonic::params::Params::parse(format!("id=held&rules={rules}").as_bytes(), None).unwrap();
            fills.edit(&library.db, &library.options, &library.fields, "me", method, &params).await
        };
        let held = |id: &str| -> Vec<String> {
            let rows = library.db.read_blocking(|conn| {
                conn.prepare("SELECT media_file_id FROM playlist_tracks WHERE playlist_id = ?1 ORDER BY id")?.query_map([id], |r| r.get(0))?.collect()
            });
            rows.unwrap()
        };
        let names = |more: &str| {
            let named = ["far", "near", "not", "other"].map(|id| format!(r#"{{"inPlaylist":{{"id":"{id}"}}}}"#)).join(",");
            format!(r#"{{"any":[{named},{{"is":{{"title":"song-00004"}}}}]{more}}}"#)
        };
        // tried out, or refused: the others hold what they held, and only the one that needs nothing is filled
        for (method, rules, fine) in [("previewSonusSmartPlaylist", names(""), true), ("saveSonusSmartPlaylist", names("").replace("title", "nonsense"), false)]
        {
            assert_eq!(ask(method, &rules).await.is_ok(), fine, "{method}");
            assert_eq!((held("near"), held("far").len(), held("not")), (near.map(String::from).to_vec(), 3, not.clone()), "{method}");
        }
        assert_eq!(held("other"), ["song-00005"]);
        // saved: due at once, so that the next read goes the whole round, as Navidrome's
        ask("saveSonusSmartPlaylist", &names(r#","sort":"title","refreshDelay":"24h""#)).await.unwrap();
        let read = library.read(&fills, "held").await;
        assert_eq!(read, ["song-00000", "song-00001", "song-00002", "song-00003", "song-00004", "song-00005"], "what is not in an empty one is everything");
        assert_eq!(held("near"), ["song-00002"], "filled while the held one is empty");
        let due: i64 = library.db.read_blocking(|conn| conn.query_row("SELECT count(*) FROM playlist WHERE evaluated_at IS NULL", [], |r| r.get(0))).unwrap();
        assert_eq!(due, 0);
    }

    #[tokio::test]
    async fn a_round_that_needs_the_one_being_changed_stays_as_it_is_too() {
        let library = Library::new(6);
        let fills = Arc::<Fills>::default();
        // "round" comes to "back" before it comes to "held", whichever is asked for first: each way once
        library.playlist("held", r#"{"any":[{"is":{"title":"song-00001"}}]}"#);
        for (round, back) in [("round", "back"), ("round-z", "z-back")] {
            library.playlist(round, &format!(r#"{{"any":[{{"inPlaylist":{{"id":"{back}"}}}},{{"inPlaylist":{{"id":"held"}}}}]}}"#));
            library.playlist(back, &format!(r#"{{"any":[{{"inPlaylist":{{"id":"{round}"}}}},{{"is":{{"title":"song-00002"}}}}]}}"#));
            library.read(&fills, round).await;
            library.db.write_blocking(|tx| tx.execute("UPDATE playlist SET evaluated_at = NULL", [])).unwrap();
            assert_eq!(library.read(&fills, back).await.len(), 2, "both songs, by way of the other");
        }
        library.db.write_blocking(|tx| tx.execute("UPDATE playlist SET evaluated_at = NULL", [])).unwrap();
        let all = || -> Vec<(String, String)> {
            let rows = library.db.read_blocking(|conn| {
                conn.prepare("SELECT playlist_id, media_file_id FROM playlist_tracks ORDER BY playlist_id, id")?
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect()
            });
            rows.unwrap()
        };
        let before = all();
        let query = r#"id=held&rules={"any":[{"inPlaylist":{"id":"round"}},{"inPlaylist":{"id":"round-z"}}]}"#;
        let params = crate::subsonic::params::Params::parse(query.as_bytes(), None).unwrap();
        fills.edit(&library.db, &library.options, &library.fields, "me", "previewSonusSmartPlaylist", &params).await.unwrap();
        assert_eq!(all(), before);
    }

    #[tokio::test]
    async fn a_client_that_leaves_says_nothing_about_a_playlists_rules() {
        let library = Library::new(2000);
        let rules = format!(r#"{{"all":[{}]}}"#, vec![r#"{"contains":{"genre":""}}"#; 800].join(","));
        library.playlist("slow", &rules);
        let (fills, gone) = (Fills::default(), Arc::new(AtomicBool::new(false)));
        let viewer = library.db.read_blocking(|conn| Viewer::load(conn, "me")).unwrap().unwrap();
        let filling = Filling {
            db: &library.db,
            options: &library.options,
            fields: &library.fields,
            viewer,
            fills: &fills,
            until: Instant::now() + FILL_TIME,
            gone: Some(&gone),
        };
        let started = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| filling.fill(vec!["slow".into()], None));
            std::thread::sleep(Duration::from_millis(100));
            gone.store(true, Ordering::Relaxed);
        });
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        assert!(!fills.rests("slow", &rules));
    }

    #[test]
    fn a_playlist_changed_meanwhile_is_left_alone() {
        let library = Library::new(3);
        library.playlist("mine", r#"{"all":[{"is":{"filetype":"mp3"}}],"sort":"title"}"#);
        let fills = Fills::default();
        let viewer = library.db.read_blocking(|conn| Viewer::load(conn, "me")).unwrap().unwrap();
        let filling = Filling {
            db: &library.db,
            options: &library.options,
            fields: &library.fields,
            viewer,
            fills: &fills,
            until: Instant::now() + FILL_TIME,
            gone: None,
        };
        let playlist = filling.open("mine", &[]).unwrap().unwrap();
        let songs = look_up(filling.db, &playlist.query, &playlist.criteria, filling.until, None).unwrap();
        assert_eq!(songs.len(), 3);
        library.db.write_blocking(|tx| tx.execute(r#"UPDATE playlist SET rules = '{"all":[{"is":{"title":"song-00001"}}]}' WHERE id = 'mine'"#, [])).unwrap();
        filling.write_down(&playlist, &songs).unwrap();
        let rows =
            |library: &Library| library.db.read_blocking(|conn| conn.query_row("SELECT count(*) FROM playlist_tracks", [], |r| r.get::<_, i64>(0))).unwrap();
        assert_eq!(rows(&library), 0, "the songs of the old rules are nobody's");
        filling.fill(vec!["mine".into()], None);
        assert_eq!(rows(&library), 1);
    }
}
