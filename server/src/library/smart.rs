//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! Smart playlists: lists of songs picked by rules (`playlist.rules`, the format of `.nsp` files, which
//! `scanner/criteria.rs` reads). The rules become a query here (`persistence/criteria_sql.go`), and a playlist whose songs
//! were looked up too long ago is filled anew when its owner reads it (`persistence/smart_playlist_repository.go`).
//!
//! Which fields and operators there are is decided by the tables below and the server's own tag names; a rule's values only
//! ever reach the database as parameters.
//!
//! Unlike Navidrome's, a playlist whose rules cannot be turned into a query keeps the songs it had: Navidrome empties it
//! first and finds out afterwards.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use rusqlite::types::Value as Sql;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Map, Value};
use tracing::{debug, warn};
use unicode_normalization::UnicodeNormalization;

use crate::config::LibraryOptions;
use crate::db::Db;
use crate::gotime;
use crate::scanner::criteria::{Criteria, Expression, to_bool};
use crate::scanner::mappings::{TagMappings, TagType};

use super::catalog::{self, Playlist};
use super::query::{Cond, QueryError, QueryResult, ROLES, Viewer};
use super::writes::refresh_counters;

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
    /// The joins the conditions need.
    joins: HashSet<Join>,
}

impl Rules<'_> {
    /// `exprSQL`.
    fn part(&mut self, rule: &Expression) -> Built<Part> {
        let (op, values) = match rule {
            Expression::All(list) => {
                let parts = list.iter().map(|rule| self.part(rule)).collect::<Built<Vec<_>>>()?;
                let conds = merge(parts, true);
                return Ok(Part::Plain(if conds.is_empty() { Cond::new("(1=1)", Vec::new()) } else { Cond::and(conds) }));
            }
            Expression::Any(list) => {
                let parts = list.iter().map(|rule| self.part(rule)).collect::<Built<Vec<_>>>()?;
                let conds = merge(parts, false);
                return Ok(Part::Plain(if conds.is_empty() { Cond::new("(1=0)", Vec::new()) } else { Cond::or(conds) }));
            }
            Expression::Op(op, values) => (*op, values),
        };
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

/// Turns rules into a query. Nothing is asked of the database.
fn build(criteria: &Criteria, fields: &Fields, viewer: &Viewer) -> Built<Query> {
    let mut rules = Rules { fields, viewer, joins: HashSet::new() };
    let mut filter = finish(rules.part(&criteria.expression)?);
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

/// The rules as a playlist's row has them, with the playlists they name by a relative path found from the playlist's own
/// file (`NormalizedRules`).
fn rules_of(playlist: &Playlist) -> Built<Criteria> {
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
    let mut criteria = Criteria::from_json(&playlist.rules)?;
    resolve(&mut criteria.expression, &playlist.path);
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

/// Fills a smart playlist anew when that is due, before its owner reads it, the smart playlists its rules name first. In
/// one transaction: when it fails, every playlist keeps the songs it had. Blocking.
pub fn refresh_when_due(db: &Db, options: &LibraryOptions, fields: &Fields, user_id: &str, id: &str) {
    // looked at first without the write lock, which most reads then never need
    let due = db.read_blocking(|conn| {
        let Some(viewer) = Viewer::load(conn, user_id)? else { return Ok(false) };
        let found = catalog::playlists(conn, &viewer, options, Some(id), None).unwrap_or_default();
        Ok(found.first().is_some_and(|p| !p.rules.is_empty() && rules_of(p).is_ok_and(|criteria| is_due(p, &criteria, options, &viewer))))
    });
    if !matches!(due, Ok(true)) {
        return;
    }
    let filled = db.write_blocking(|tx| {
        let Some(viewer) = Viewer::load(tx, user_id)? else { return Ok(()) };
        refresh(tx, options, fields, &viewer, id, &mut HashSet::new()).map_err(|e| match e {
            QueryError::Sqlite(e) => e,
            QueryError::Unreadable(what) => rusqlite::Error::ToSqlConversionFailure(what.into()),
        })
    });
    if let Err(e) = filled {
        warn!(playlist = id, error = %e, "a smart playlist could not be filled anew: it keeps the songs it had");
    }
}

/// `refreshSmartPlaylistTree`.
fn refresh(conn: &Connection, options: &LibraryOptions, fields: &Fields, viewer: &Viewer, id: &str, visited: &mut HashSet<String>) -> QueryResult<()> {
    if !visited.insert(id.to_string()) {
        return Ok(());
    }
    let found = catalog::playlists(conn, viewer, options, Some(id), None)?;
    let Some(playlist) = found.first().filter(|playlist| !playlist.rules.is_empty()) else { return Ok(()) };
    let criteria = match rules_of(playlist) {
        Ok(criteria) if is_due(playlist, &criteria, options, viewer) => criteria,
        _ => return Ok(()),
    };
    let query = match build(&criteria, fields, viewer) {
        Ok(query) => query,
        Err(why) => {
            warn!(playlist = id, why, "a smart playlist's rules cannot be followed: it keeps the songs it had");
            return Ok(());
        }
    };
    conn.execute("DELETE FROM playlist_tracks WHERE playlist_id = ?1", [id])?;
    for child in children(conn, viewer, &criteria)? {
        refresh(conn, options, fields, viewer, &child, visited)?;
    }
    let limit = limit(conn, &criteria, &query)?;
    let mut sql = format!(
        "INSERT INTO playlist_tracks (id, playlist_id, media_file_id) \
         SELECT row_number() over (order by {order}) as id, ? as playlist_id, media_file.id as media_file_id {from} WHERE {filter} ORDER BY {order}",
        order = query.order_by,
        from = query.from.sql,
        filter = query.filter.sql
    );
    if limit > 0 {
        sql.push_str(&format!(" LIMIT {limit} OFFSET {}", criteria.offset.max(0)));
    }
    let args = std::iter::once(Sql::Text(id.to_string())).chain(query.from.args).chain(query.filter.args);
    let songs = conn.prepare(&sql)?.execute(params_from_iter(args))?;
    refresh_counters(conn, id)?;
    conn.execute("UPDATE playlist SET evaluated_at = updated_at WHERE id = ?1", [id])?;
    debug!(playlist = id, songs, "filled a smart playlist anew");
    Ok(())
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
fn limit(conn: &Connection, criteria: &Criteria, query: &Query) -> QueryResult<i64> {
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
        build(&Criteria::from_json(rules)?, &fields(), &viewer(true))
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
        let mine = build(&Criteria::from_json(r#"{"all":[{"inPlaylist":{"id":"p"}}]}"#).unwrap(), &fields(), &viewer(false)).unwrap();
        assert!(mine.filter.sql.contains("(playlist.public = ? OR playlist.owner_id = ?)"), "{}", mine.filter.sql);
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
        assert!(query(&deep).is_err(), "no deeper than SQLite and the stack bear");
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
}
