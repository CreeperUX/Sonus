//! Compares two copies of the frozen Go's database table by table (`sonus-server scan-compare-copies`, step 7b's
//! verification, `docs/scanner.md` §4.9): the copy the frozen Go fully rescanned and the copy the Rust scanner
//! fully scanned, both made from the same source; or a database before and after a scan (the zero-change run).
//!
//! Every table is compared row by row, every column exactly, except where two scans cannot agree to the letter:
//! - **times stamped by the scan** (`time.Now()` in Go, as `folder.updated_at`, `album.imported_at`, a new track's
//!   `created_at`): each cell is classed as unchanged from the source, stamped inside that copy's own scan (between
//!   its `LastScanStartTime` and the library's `updated_at`), or another value; the two copies must class every
//!   cell the same (and other values must be equal);
//! - **what Go itself leaves to chance**: `search_participants` (Go joins the names in its map's random role order:
//!   compared as words), `folder.image_files` (Go lists the names in map order) and a track's `lyrics` when it has
//!   several (Go collects them from a map: its own two runs disagree): compared as unordered lists; and the order of
//!   the performers in a `participants` column (they come from `performer:<instrument>` keys, also a map);
//! - **ids Go draws at random**: a track inserted by the scan gets a random id in each copy (in `media_file` and its
//!   join tables); it must be new in both. An album's `updated_at` is its newest track's, which is a stamp when a
//!   track was just marked missing.
//!
//! Rows are matched by natural keys (a track by its path, its participants and genres through that path, so the
//! random ids of new tracks do not matter); a track, album or artist the source has must keep its rowid. The FTS5
//! indexes are compared by what they hold: every token instance (`fts5vocab`, `instance`), attributed to its track,
//! album or artist, must be the same in both copies.
//!
//! `ANALYZE` is counted apart: the frozen Go's `navidrome scan --full` analyzes the database itself, the Rust scan only
//! marks it pending for Go's own process (`docs/scanner.md` §1.1), so `sqlite_stat1` and the `DBAnalyze*` and
//! `LastDBAnalyzeAt` properties are listed, not counted as differences.
//!
//! The databases are only read (the private snapshot of `tempdb::ReadOnlyInputDb`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use chrono::{DateTime, Duration, Utc};
use rusqlite::Connection;
use rusqlite::types::ValueRef;

use super::tempdb::ReadOnlyInputDb;
use crate::gotime;

/// How two cells of a column are compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    Exact,
    /// A time the scan may stamp with its own `now`.
    Stamp,
    /// Space-separated words, in any order.
    Words,
    /// A JSON array, in any order.
    JsonSet,
    /// `media_file.id`: kept when the source has the track, random (and new in both) when the scan inserted it.
    NewId,
    /// A participants column: exactly, except the performers' order (Go collects them from a map).
    Participants,
}

fn rule(table: &str, col: &str) -> Rule {
    match (table, col) {
        ("folder", "updated_at" | "created_at")
        | ("media_file", "created_at" | "updated_at" | "birth_time")
        | ("album", "imported_at" | "updated_at")
        | ("artist", "updated_at" | "created_at")
        | ("library", "last_scan_at" | "updated_at")
        | ("artwork_queue", "retry_at" | "enqueued_at")
        | ("playlist", "updated_at")
        | ("property", "value") => Rule::Stamp,
        ("media_file" | "album", "search_participants") => Rule::Words,
        ("folder", "image_files") | ("media_file", "lyrics") => Rule::JsonSet,
        ("media_file", "id") | ("media_file_artists" | "media_file_tags", "media_file_id") => Rule::NewId,
        ("media_file" | "album", "participants") => Rule::Participants,
        _ => Rule::Exact,
    }
}

/// The SQL key of a table's rows; `None` compares whole rows.
fn key_sql(table: &str, cols: &[String]) -> Option<String> {
    let path_of = |col: &str| format!("(SELECT quote(m.library_id) || ':' || quote(m.path) FROM media_file m WHERE m.id = {table}.{col})");
    Some(match table {
        "media_file" => "quote(library_id) || ':' || quote(path)".to_string(),
        "library_tag" => "quote(tag_id) || '|' || quote(library_id)".to_string(),
        "library_artist" => "quote(library_id) || '|' || quote(artist_id)".to_string(),
        "media_file_artists" => format!("{} || '|' || quote(artist_id) || '|' || quote(role) || '|' || quote(sub_role)", path_of("media_file_id")),
        "media_file_tags" => format!("{} || '|' || quote(tag_id)", path_of("media_file_id")),
        "album_artists" => "quote(album_id) || '|' || quote(artist_id) || '|' || quote(role) || '|' || quote(sub_role)".to_string(),
        "album_tags" => "quote(album_id) || '|' || quote(tag_id)".to_string(),
        "annotation" | "bookmark" => "quote(user_id) || '|' || quote(item_id) || '|' || quote(item_type)".to_string(),
        "item_artwork" | "artwork_queue" => "quote(item_kind) || '|' || quote(item_id) || '|' || quote(image_type)".to_string(),
        "playlist_tracks" => "quote(playlist_id) || '|' || quote(id)".to_string(),
        "user_props" => "quote(user_id) || '|' || quote(key)".to_string(),
        _ if cols.iter().any(|c| c == "id") => "quote(id)".to_string(),
        _ => return None,
    })
}

/// Tables whose rowid a scan must keep (their FTS index is keyed by it).
const ROWID_TABLES: &[&str] = &["media_file", "album", "artist"];

/// FTS5 tables and the table and key their documents belong to.
const FTS: &[(&str, &str, &str)] =
    &[("media_file_fts", "media_file", "quote(library_id) || ':' || quote(path)"), ("album_fts", "album", "quote(id)"), ("artist_fts", "artist", "quote(id)")];

/// A cell as stored: its type and value, exactly.
fn cell(v: ValueRef<'_>) -> String {
    match v {
        ValueRef::Null => "n:".to_string(),
        ValueRef::Integer(i) => format!("i:{i}"),
        ValueRef::Real(f) => format!("r:{f:?}"),
        ValueRef::Text(t) => format!("t:{}", String::from_utf8_lossy(t)),
        ValueRef::Blob(b) => format!("b:{}", crate::secrets::hex(b)),
    }
}

fn shown(c: &str) -> String {
    let s = c.get(2..).unwrap_or(c);
    let s = if c.starts_with("n:") { "NULL" } else { s };
    if s.chars().count() > 120 { format!("{}…", s.chars().take(120).collect::<String>()) } else { s.to_string() }
}

struct Table {
    cols: Vec<String>,
    /// key -> (rowid, cells by column index)
    rows: BTreeMap<String, (Option<i64>, Vec<String>)>,
    duplicate_keys: usize,
}

fn columns(conn: &Connection, table: &str) -> Result<Vec<String>, String> {
    let mut stmt = conn.prepare(&format!("SELECT name FROM pragma_table_info('{table}') ORDER BY cid")).map_err(|e| format!("{table}: {e}"))?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(|e| format!("{table}: {e}"))?;
    rows.collect::<Result<_, _>>().map_err(|e| format!("{table}: {e}"))
}

fn has_rowid(conn: &Connection, table: &str) -> bool {
    conn.prepare(&format!("SELECT rowid FROM \"{table}\" LIMIT 0")).is_ok()
}

fn load_table(conn: &Connection, table: &str) -> Result<Table, String> {
    let cols = columns(conn, table)?;
    let key = key_sql(table, &cols);
    let quoted: Vec<String> = cols.iter().map(|c| format!("\"{c}\"")).collect();
    let rowid = if ROWID_TABLES.contains(&table) && has_rowid(conn, table) { "rowid" } else { "NULL" };
    let key_expr = key.clone().unwrap_or_else(|| "NULL".to_string());
    let text = format!("SELECT {key_expr}, {rowid}, {} FROM \"{table}\"", quoted.join(", "));
    let mut stmt = conn.prepare(&text).map_err(|e| format!("{table}: {e}"))?;
    let mut rows = stmt.query([]).map_err(|e| format!("{table}: {e}"))?;
    let mut out = BTreeMap::new();
    let mut duplicate_keys = 0usize;
    let mut whole_row_counts: BTreeMap<String, usize> = BTreeMap::new();
    while let Some(r) = rows.next().map_err(|e| format!("{table}: {e}"))? {
        let cells: Vec<String> = (0..cols.len()).map(|i| r.get_ref(i + 2).map(cell)).collect::<Result<_, _>>().map_err(|e| format!("{table}: {e}"))?;
        let rid: Option<i64> = r.get(1).map_err(|e| format!("{table}: {e}"))?;
        let k = if key.is_some() {
            r.get::<_, Option<String>>(0).map_err(|e| format!("{table}: {e}"))?.unwrap_or_else(|| "NULL".to_string())
        } else {
            // Whole rows: identical rows are told apart by their count.
            let whole = cells.join("\u{1f}");
            let n = whole_row_counts.entry(whole.clone()).or_insert(0);
            *n += 1;
            format!("{whole}#{n}")
        };
        if out.insert(k, (rid, cells)).is_some() {
            duplicate_keys += 1;
        }
    }
    Ok(Table { cols, rows: out, duplicate_keys })
}

fn tables(conn: &Connection) -> Result<BTreeSet<String>, String> {
    let mut stmt = conn
        .prepare("SELECT name, sql FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_autoindex%'")
        .map_err(|e| format!("list tables: {e}"))?;
    let rows: Vec<(String, Option<String>)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| format!("list tables: {e}"))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("list tables: {e}"))?;
    let fts: Vec<String> =
        rows.iter().filter(|(_, sql)| sql.as_deref().is_some_and(|s| s.to_ascii_lowercase().contains("virtual table"))).map(|(n, _)| n.clone()).collect();
    Ok(rows
        .into_iter()
        .map(|(n, _)| n)
        .filter(|n| n != super::copydb::MARKER_TABLE && !fts.iter().any(|f| n == f || n.starts_with(&format!("{f}_"))))
        .collect())
}

/// A copy's scan window: from its `LastScanStartTime` to the library's last update, two seconds either side.
fn scan_window(conn: &Connection) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let start: String = conn.query_row("SELECT value FROM property WHERE id = 'LastScanStartTime'", [], |r| r.get(0)).ok()?;
    let start = parse_any(&start)?;
    let (a, b): (Option<String>, Option<String>) = conn.query_row("SELECT last_scan_at, updated_at FROM library", [], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
    let end = [a, b].into_iter().flatten().filter_map(|t| parse_any(&t)).max()?;
    Some((start - Duration::seconds(2), end + Duration::seconds(2)))
}

fn parse_any(text: &str) -> Option<DateTime<Utc>> {
    gotime::parse(text).or_else(|| DateTime::parse_from_rfc3339(text).ok().map(|t| t.with_timezone(&Utc)))
}

/// How a `Stamp` cell reads in its copy.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Class {
    Unchanged,
    Stamped,
    Value(String),
}

fn class(value: &str, source: Option<&String>, window: Option<(DateTime<Utc>, DateTime<Utc>)>) -> Class {
    if source.is_some_and(|s| s == value) {
        return Class::Unchanged;
    }
    if let (Some((from, to)), Some(text)) = (window, value.strip_prefix("t:")) {
        if parse_any(text).is_some_and(|t| t >= from && t <= to) {
            return Class::Stamped;
        }
    }
    Class::Value(value.to_string())
}

fn words(c: &str) -> Vec<&str> {
    let mut w: Vec<&str> = c.get(2..).unwrap_or("").split_whitespace().collect();
    w.sort_unstable();
    w
}

/// A participants column with its performers sorted (by id and sub-role), everything else as it is.
fn performers_sorted(c: &str) -> Option<String> {
    let mut v: serde_json::Value = serde_json::from_str(c.get(2..)?).ok()?;
    if let Some(list) = v.get_mut("performer").and_then(serde_json::Value::as_array_mut) {
        list.sort_by_key(serde_json::Value::to_string);
    }
    Some(v.to_string())
}

fn json_set(c: &str) -> Option<Vec<String>> {
    let v: Vec<serde_json::Value> = serde_json::from_str(c.get(2..)?).ok()?;
    let mut v: Vec<String> = v.iter().map(serde_json::Value::to_string).collect();
    v.sort();
    Some(v)
}

/// One difference.
#[derive(Debug, Clone)]
pub struct Diff {
    pub table: String,
    pub key: String,
    pub column: String,
    pub left: String,
    pub right: String,
    /// `ANALYZE`'s state, which a Rust scan leaves to Go's process: listed, not counted.
    pub analysis: bool,
}

/// The properties `db.Optimize` (ANALYZE) writes, keyed as `quote(id)`.
const ANALYZE_PROPS: &[&str] = &["'DBAnalyzePending'", "'LastDBAnalyzeAt'", "'DBAnalyzeFailureCount'"];

fn is_analysis(table: &str, key: &str) -> bool {
    table == "sqlite_stat1" || (table == "property" && ANALYZE_PROPS.contains(&key))
}

/// One table's comparison.
#[derive(Debug, Clone, Default)]
pub struct TableSummary {
    pub table: String,
    pub left_rows: usize,
    pub right_rows: usize,
    pub only_left: usize,
    pub only_right: usize,
    pub cell_diffs: usize,
    pub stamped: usize,
    /// Differences in `ANALYZE`'s state (not counted).
    pub analysis: usize,
}

/// The whole comparison.
#[derive(Debug, Clone, Default)]
pub struct CopiesReport {
    pub tables: Vec<TableSummary>,
    pub diffs: Vec<Diff>,
    pub left_window: Option<(String, String)>,
    pub right_window: Option<(String, String)>,
}

impl CopiesReport {
    pub fn total_differences(&self) -> usize {
        self.tables.iter().map(|t| t.only_left + t.only_right + t.cell_diffs).sum()
    }
}

/// Whether the left database is the source itself (the zero-change run: the right one is that database after a scan).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Two scans of copies of `source`: they must agree.
    Pair,
    /// `left` is the database before the scan: the right one may differ only by stamped times.
    Before,
}

/// Compares `left` and `right` (both copies of `source`, or `source` and a scanned copy of it).
pub fn compare_copies(source: &Path, left: &Path, right: &Path, mode: Mode) -> Result<CopiesReport, String> {
    let s = ReadOnlyInputDb::open(source, &[])?;
    let l = ReadOnlyInputDb::open(left, &[])?;
    let r = ReadOnlyInputDb::open(right, &[])?;
    let lw = if mode == Mode::Before { None } else { scan_window(&l.conn) };
    let rw = scan_window(&r.conn);
    let mut report = CopiesReport {
        left_window: lw.map(|(a, b)| (a.to_rfc3339(), b.to_rfc3339())),
        right_window: rw.map(|(a, b)| (a.to_rfc3339(), b.to_rfc3339())),
        ..CopiesReport::default()
    };
    let all: BTreeSet<String> = tables(&l.conn)?.union(&tables(&r.conn)?).cloned().collect();
    let source_tables = tables(&s.conn)?;
    let source_track_ids: BTreeSet<String> = {
        let mut stmt = s.conn.prepare("SELECT id FROM media_file").map_err(|e| format!("source tracks: {e}"))?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(|e| format!("source tracks: {e}"))?;
        rows.collect::<Result<_, _>>().map_err(|e| format!("source tracks: {e}"))?
    };
    for table in &all {
        let lt = load_table(&l.conn, table);
        let rt = load_table(&r.conn, table);
        let (lt, rt) = match (lt, rt) {
            (Ok(a), Ok(b)) => (a, b),
            (a, b) => {
                report.tables.push(TableSummary {
                    table: table.clone(),
                    only_left: usize::from(a.is_ok()),
                    only_right: usize::from(b.is_ok()),
                    ..Default::default()
                });
                report.diffs.push(Diff {
                    table: table.clone(),
                    key: String::new(),
                    column: "(table)".into(),
                    left: format!("{:?}", a.err()),
                    right: format!("{:?}", b.err()),
                    analysis: false,
                });
                continue;
            }
        };
        let st = if source_tables.contains(table) { Some(load_table(&s.conn, table)?) } else { None };
        compare_table(table, &lt, &rt, st.as_ref(), &source_track_ids, lw, rw, mode, &mut report);
    }
    for (fts, owner, key) in FTS {
        compare_fts(&l.conn, &r.conn, fts, owner, key, &mut report)?;
    }
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn compare_table(
    table: &str,
    l: &Table,
    r: &Table,
    s: Option<&Table>,
    source_track_ids: &BTreeSet<String>,
    lw: Option<(DateTime<Utc>, DateTime<Utc>)>,
    rw: Option<(DateTime<Utc>, DateTime<Utc>)>,
    mode: Mode,
    report: &mut CopiesReport,
) {
    let mut sum = TableSummary { table: table.to_string(), left_rows: l.rows.len(), right_rows: r.rows.len(), ..Default::default() };
    let push = |report: &mut CopiesReport, key: &str, column: &str, left: String, right: String| {
        report.diffs.push(Diff { table: table.to_string(), key: key.to_string(), column: column.to_string(), left, right, analysis: is_analysis(table, key) });
    };
    if l.cols != r.cols {
        push(report, "", "(columns)", l.cols.join(","), r.cols.join(","));
        sum.cell_diffs += 1;
    }
    if l.duplicate_keys + r.duplicate_keys > 0 {
        push(report, "", "(duplicate keys)", l.duplicate_keys.to_string(), r.duplicate_keys.to_string());
        sum.cell_diffs += 1;
    }
    let source_ids = source_track_ids;
    for (key, (lrid, lcells)) in &l.rows {
        let Some((rrid, rcells)) = r.rows.get(key) else {
            if is_analysis(table, key) {
                sum.analysis += 1;
            } else {
                sum.only_left += 1;
            }
            push(report, key, "(row)", "present".into(), "absent".into());
            continue;
        };
        let srow = s.and_then(|s| s.rows.get(key));
        if let (Some((srid, _)), true) = (srow, ROWID_TABLES.contains(&table)) {
            if srid.is_some() && (lrid != srid || rrid != srid) {
                sum.cell_diffs += 1;
                push(report, key, "rowid", format!("{lrid:?} (source {srid:?})"), format!("{rrid:?}"));
            }
        }
        for (i, col) in l.cols.iter().enumerate() {
            let (Some(lc), Some(rc)) = (lcells.get(i), r.cols.iter().position(|c| c == col).and_then(|j| rcells.get(j))) else { continue };
            if lc == rc {
                continue;
            }
            let source_cell = srow.and_then(|(_, cells)| s.and_then(|s| s.cols.iter().position(|c| c == col)).and_then(|j| cells.get(j)));
            let same = match rule(table, col) {
                Rule::Exact => false,
                Rule::Words => words(lc) == words(rc),
                Rule::JsonSet => json_set(lc).is_some() && json_set(lc) == json_set(rc),
                Rule::Participants => performers_sorted(lc).is_some() && performers_sorted(lc) == performers_sorted(rc),
                Rule::NewId => {
                    let (a, b) = (lc.get(2..).unwrap_or(""), rc.get(2..).unwrap_or(""));
                    !source_ids.contains(a) && !source_ids.contains(b) && lc.starts_with("t:") && rc.starts_with("t:")
                }
                Rule::Stamp => {
                    let stamped = match mode {
                        Mode::Pair => {
                            let (a, b) = (class(lc, source_cell, lw), class(rc, source_cell, rw));
                            a == b && a == Class::Stamped
                        }
                        Mode::Before => class(rc, Some(lc), rw) == Class::Stamped,
                    };
                    if stamped {
                        sum.stamped += 1;
                    }
                    stamped
                }
            };
            if !same {
                if is_analysis(table, key) {
                    sum.analysis += 1;
                } else {
                    sum.cell_diffs += 1;
                }
                push(report, key, col, shown(lc), shown(rc));
            }
        }
    }
    for key in r.rows.keys() {
        if !l.rows.contains_key(key) {
            if is_analysis(table, key) {
                sum.analysis += 1;
            } else {
                sum.only_right += 1;
            }
            push(report, key, "(row)", "absent".into(), "present".into());
        }
    }
    report.tables.push(sum);
}

/// Every token instance of an FTS5 table, by the key of the row it indexes (`orphan rowid N` for none).
fn fts_instances(conn: &Connection, fts: &str, owner: &str, key: &str) -> Result<BTreeSet<(String, String, String, i64)>, String> {
    let keys: BTreeMap<i64, String> = {
        let mut stmt = conn.prepare(&format!("SELECT rowid, {key} FROM {owner}")).map_err(|e| format!("{owner}: {e}"))?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(|e| format!("{owner}: {e}"))?;
        rows.collect::<Result<_, _>>().map_err(|e| format!("{owner}: {e}"))?
    };
    let vocab = format!("temp.sonus_vocab_{fts}");
    conn.execute_batch(&format!("PRAGMA query_only = OFF; DROP TABLE IF EXISTS {vocab}; CREATE VIRTUAL TABLE {vocab} USING fts5vocab(main, '{fts}', 'instance'); PRAGMA query_only = ON;"))
        .map_err(|e| format!("{fts}: fts5vocab: {e}"))?;
    let mut stmt = conn.prepare(&format!("SELECT term, doc, col, offset FROM {vocab}")).map_err(|e| format!("{fts}: {e}"))?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?)))
        .map_err(|e| format!("{fts}: {e}"))?;
    let mut out = BTreeSet::new();
    let mut seen: BTreeMap<(String, String, String), i64> = BTreeMap::new();
    for row in rows {
        let (term, doc, col, offset) = row.map_err(|e| format!("{fts}: {e}"))?;
        let k = keys.get(&doc).cloned().unwrap_or_else(|| format!("orphan rowid {doc}"));
        // Go writes search_participants in its map's random role order: there a term's position is not compared,
        // only how often it occurs (its n-th occurrence is -n).
        let offset = if col == "search_participants" {
            let n = seen.entry((k.clone(), col.clone(), term.clone())).or_insert(0);
            *n += 1;
            -*n
        } else {
            offset
        };
        out.insert((k, col, term, offset));
    }
    Ok(out)
}

fn compare_fts(l: &Connection, r: &Connection, fts: &str, owner: &str, key: &str, report: &mut CopiesReport) -> Result<(), String> {
    let a = fts_instances(l, fts, owner, key)?;
    let b = fts_instances(r, fts, owner, key)?;
    let mut sum = TableSummary { table: format!("{fts} (token instances)"), left_rows: a.len(), right_rows: b.len(), ..Default::default() };
    for x in a.difference(&b) {
        sum.only_left += 1;
        if sum.only_left <= 20 {
            report.diffs.push(Diff {
                table: fts.into(),
                key: x.0.clone(),
                column: format!("{}: {}", x.1, x.2),
                left: format!("offset {}", x.3),
                right: "absent".into(),
                analysis: false,
            });
        }
    }
    for x in b.difference(&a) {
        sum.only_right += 1;
        if sum.only_right <= 20 {
            report.diffs.push(Diff {
                table: fts.into(),
                key: x.0.clone(),
                column: format!("{}: {}", x.1, x.2),
                left: "absent".into(),
                right: format!("offset {}", x.3),
                analysis: false,
            });
        }
    }
    report.tables.push(sum);
    Ok(())
}

/// The report as text.
pub fn render(report: &CopiesReport, left: &str, right: &str, max_diffs: usize) -> String {
    let mut out = String::new();
    out.push_str(&format!("left:  {left}\nright: {right}\n"));
    if let Some((a, b)) = &report.left_window {
        out.push_str(&format!("left scan window:  {a} .. {b}\n"));
    }
    if let Some((a, b)) = &report.right_window {
        out.push_str(&format!("right scan window: {a} .. {b}\n"));
    }
    out.push_str(&format!("\n{:<40} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}\n", "table", "left", "right", "onlyL", "onlyR", "cells", "stamped", "analyze"));
    for t in &report.tables {
        out.push_str(&format!(
            "{:<40} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}\n",
            t.table, t.left_rows, t.right_rows, t.only_left, t.only_right, t.cell_diffs, t.stamped, t.analysis
        ));
    }
    let analysis: Vec<&Diff> = report.diffs.iter().filter(|d| d.analysis).collect();
    out.push_str(&format!(
        "\nANALYZE's state (sqlite_stat1, DBAnalyze*, LastDBAnalyzeAt: Go's CLI analyzes, a Rust scan leaves it pending to Go's process), not counted: {}\n",
        analysis.len()
    ));
    for d in analysis.iter().filter(|d| d.table == "property") {
        out.push_str(&format!("  {} [{}] {}: {} | {}\n", d.table, d.key, d.column, d.left, d.right));
    }
    out.push_str(&format!("\ndifferences: {}\n", report.total_differences()));
    let counted: Vec<&Diff> = report.diffs.iter().filter(|d| !d.analysis).collect();
    for d in counted.iter().take(max_diffs) {
        out.push_str(&format!("  {} [{}] {}: {} | {}\n", d.table, d.key, d.column, d.left, d.right));
    }
    if counted.len() > max_diffs {
        out.push_str(&format!("  ... and {} more\n", counted.len() - max_diffs));
    }
    out
}

/// The report as JSON.
pub fn to_json(report: &CopiesReport) -> serde_json::Value {
    serde_json::json!({
        "differences": report.total_differences(),
        "leftWindow": report.left_window,
        "rightWindow": report.right_window,
        "tables": report.tables.iter().map(|t| serde_json::json!({
            "table": t.table, "leftRows": t.left_rows, "rightRows": t.right_rows, "onlyLeft": t.only_left,
            "onlyRight": t.only_right, "cellDiffs": t.cell_diffs, "stamped": t.stamped, "analysis": t.analysis,
        })).collect::<Vec<_>>(),
        "diffs": report.diffs.iter().map(|d| serde_json::json!({
            "table": d.table, "key": d.key, "column": d.column, "left": d.left, "right": d.right, "analysis": d.analysis,
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamped_cells_are_classed_against_the_source_and_the_window() {
        let t0 = Utc::now();
        let w = Some((t0 - Duration::seconds(5), t0 + Duration::seconds(5)));
        let now = format!("t:{}", gotime::format(&t0));
        let old = "t:2020-01-01 00:00:00+00:00".to_string();
        assert_eq!(class(&old, Some(&old), w), Class::Unchanged);
        assert_eq!(class(&now, Some(&old), w), Class::Stamped);
        assert_eq!(class(&now, None, None), Class::Value(now.clone()));
        assert_eq!(class(&old, None, w), Class::Value(old.clone()));
    }

    #[test]
    fn go_chance_columns_compare_as_sets() {
        assert_eq!(words("t:b a c"), words("t:c b a"));
        assert_ne!(words("t:a a"), words("t:a"));
        assert_eq!(json_set(r#"t:["b","a"]"#), json_set(r#"t:["a","b"]"#));
        let a = r#"t:{"artist":[{"id":"1"},{"id":"2"}],"performer":[{"id":"3"},{"id":"4"}]}"#;
        let b = r#"t:{"artist":[{"id":"1"},{"id":"2"}],"performer":[{"id":"4"},{"id":"3"}]}"#;
        let c = r#"t:{"artist":[{"id":"2"},{"id":"1"}],"performer":[{"id":"3"},{"id":"4"}]}"#;
        assert_eq!(performers_sorted(a), performers_sorted(b), "performers in any order");
        assert_ne!(performers_sorted(a), performers_sorted(c), "every other role in its order");
    }
}
