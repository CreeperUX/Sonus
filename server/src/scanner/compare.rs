//! Table-by-table, row-by-row, column-by-column comparison engine between a frozen Go Navidrome
//! SQLite DB (read-only) and the Rust scanner's temporary SQLite DB.
//!
//! Classifies every discrepancy as:
//! - `IdDiff` (FATAL): any mismatch in deterministic Option A IDs (`folder.id`, `folder.parent_id`,
//!   `media_file.pid`, `media_file.album_id`, `media_file.artist_id`, `media_file.album_artist_id`,
//!   `media_file.folder_id`, `album.id`, `album.album_artist_id`, `album.folder_ids`, `artist.id`,
//!   `tag.id`, or join-table ID sets).
//! - `Fatal`: missing/extra non-DFF rows.
//! - `ColumnDiff`: unexpected value difference on a non-ID column.
//! - `Expected`: known, documented intentional/library differences (e.g. newly ingested `.dff` files,
//!   TagLib reporting `bit_depth = 16` for lossy M4A AAC vs lofty `NULL`, ±0.02s duration / ±2 kbps
//!   bitrate rounding, historical empty `codec` column, or OS-dependent `folder.hash`).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::tempdb::ScanStats;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    IdDiff,
    Fatal,
    ColumnDiff,
    Expected,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IdDiff => "ID_DIFF",
            Self::Fatal => "FATAL",
            Self::ColumnDiff => "COLUMN_DIFF",
            Self::Expected => "EXPECTED",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DiffEntry {
    pub severity: Severity,
    pub table: String,
    pub row_key: String,
    pub column: String,
    pub go_value: String,
    pub rust_value: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct TableSummary {
    pub table: String,
    pub go_rows: usize,
    pub rust_rows: usize,
    pub id_diffs: usize,
    pub fatal_diffs: usize,
    pub column_diffs: usize,
    pub expected_diffs: usize,
}

#[derive(Debug, Clone)]
pub struct CompareReport {
    pub stats: ScanStats,
    pub tables: Vec<TableSummary>,
    pub diffs: Vec<DiffEntry>,
}

impl CompareReport {
    pub fn total_id_diffs(&self) -> usize {
        self.diffs.iter().filter(|d| d.severity == Severity::IdDiff).count()
    }

    pub fn total_fatal_diffs(&self) -> usize {
        self.diffs.iter().filter(|d| d.severity == Severity::Fatal).count()
    }

    pub fn total_column_diffs(&self) -> usize {
        self.diffs.iter().filter(|d| d.severity == Severity::ColumnDiff).count()
    }

    pub fn total_expected_diffs(&self) -> usize {
        self.diffs.iter().filter(|d| d.severity == Severity::Expected).count()
    }

    pub fn is_id_clean(&self) -> bool {
        self.total_id_diffs() == 0 && self.total_fatal_diffs() == 0
    }

    pub fn to_json(&self) -> Value {
        let mut by_col: BTreeMap<String, usize> = BTreeMap::new();
        for d in &self.diffs {
            *by_col.entry(format!("{}.{} [{}]", d.table, d.column, d.severity.as_str())).or_insert(0) += 1;
        }
        json!({
            "ok": self.is_id_clean(),
            "summary": {
                "library_id": self.stats.library_id,
                "folder_id_style": format!("{:?}", self.stats.folder_id_style),
                "folders_scanned": self.stats.folders_scanned,
                "files_discovered": self.stats.files_discovered,
                "tracks_imported": self.stats.tracks_imported,
                "tracks_failed": self.stats.tracks_failed,
                "albums_created": self.stats.albums_created,
                "artists_created": self.stats.artists_created,
                "tags_created": self.stats.tags_created,
                "skipped_symlinks": self.stats.skipped_symlinks,
                "id_diffs": self.total_id_diffs(),
                "fatal_diffs": self.total_fatal_diffs(),
                "column_diffs": self.total_column_diffs(),
                "expected_diffs": self.total_expected_diffs(),
                "timing_ms": {
                    "walk": self.stats.walk_elapsed.as_secs_f64() * 1000.0,
                    "read_tags": self.stats.read_tags_elapsed.as_secs_f64() * 1000.0,
                    "persist": self.stats.persist_elapsed.as_secs_f64() * 1000.0,
                    "total": self.stats.total_elapsed.as_secs_f64() * 1000.0,
                }
            },
            "tables": self.tables.iter().map(|t| json!({
                "table": t.table,
                "go_rows": t.go_rows,
                "rust_rows": t.rust_rows,
                "id_diffs": t.id_diffs,
                "fatal_diffs": t.fatal_diffs,
                "column_diffs": t.column_diffs,
                "expected_diffs": t.expected_diffs,
            })).collect::<Vec<_>>(),
            "diff_counts_by_column": by_col,
            "failed_files": self.stats.failed_files.iter().map(|(p, e)| json!({"path": p, "error": e})).collect::<Vec<_>>(),
            "diffs": self.diffs.iter().map(|d| json!({
                "severity": d.severity.as_str(),
                "table": d.table,
                "row": d.row_key,
                "column": d.column,
                "go": d.go_value,
                "rust": d.rust_value,
                "reason": d.reason,
            })).collect::<Vec<_>>(),
        })
    }

    pub fn format_text(&self, max_diffs: usize) -> String {
        let mut out = String::new();
        out.push_str("=== Sonus Rust Scanner vs Go Navidrome DB Comparison ===\n");
        out.push_str(&format!("Library ID: {} | Folder ID style: {:?}\n", self.stats.library_id, self.stats.folder_id_style));
        out.push_str(&format!(
            "Scanned: {} folders, {} audio files discovered, {} imported, {} failed/skipped, {} skipped symlinks\n",
            self.stats.folders_scanned, self.stats.files_discovered, self.stats.tracks_imported, self.stats.tracks_failed, self.stats.skipped_symlinks
        ));
        out.push_str(&format!(
            "Timing: total={:.1}ms (walk={:.1}ms, tags={:.1}ms, persist={:.1}ms)\n\n",
            self.stats.total_elapsed.as_secs_f64() * 1000.0,
            self.stats.walk_elapsed.as_secs_f64() * 1000.0,
            self.stats.read_tags_elapsed.as_secs_f64() * 1000.0,
            self.stats.persist_elapsed.as_secs_f64() * 1000.0,
        ));

        out.push_str(&format!("{:<20} {:>7} {:>7} {:>8} {:>7} {:>8} {:>9}\n", "TABLE", "GO", "RUST", "ID_DIFF", "FATAL", "COL_DIFF", "EXPECTED"));
        out.push_str(&"-".repeat(72));
        out.push('\n');
        for t in &self.tables {
            out.push_str(&format!(
                "{:<20} {:>7} {:>7} {:>8} {:>7} {:>8} {:>9}\n",
                t.table, t.go_rows, t.rust_rows, t.id_diffs, t.fatal_diffs, t.column_diffs, t.expected_diffs
            ));
        }
        out.push_str(&"-".repeat(72));
        out.push('\n');
        out.push_str(&format!(
            "TOTALS: id_diffs={}, fatal_diffs={}, column_diffs={}, expected_diffs={}\n",
            self.total_id_diffs(),
            self.total_fatal_diffs(),
            self.total_column_diffs(),
            self.total_expected_diffs()
        ));
        out.push_str(&format!(
            "VERDICT: {}\n",
            if self.is_id_clean() { "PASS (zero deterministic ID differences)" } else { "FAIL (deterministic ID or fatal row differences detected)" }
        ));

        if !self.diffs.is_empty() {
            // Group summary by (table, column, severity, reason)
            let mut grouped: BTreeMap<(String, String, String, String), usize> = BTreeMap::new();
            for d in &self.diffs {
                *grouped.entry((d.severity.as_str().to_string(), d.table.clone(), d.column.clone(), d.reason.clone())).or_insert(0) += 1;
            }
            out.push_str("\n--- Difference Summary by Column ---\n");
            for ((sev, tbl, col, reason), cnt) in grouped {
                out.push_str(&format!("  [{sev}] {tbl}.{col} ({cnt}x): {reason}\n"));
            }

            out.push_str(&format!("\n--- Detailed Differences (showing up to {max_diffs} of {}) ---\n", self.diffs.len()));
            for d in self.diffs.iter().take(max_diffs) {
                out.push_str(&format!(
                    "  [{}] {}.{} @ {} | go={} | rust={} ({})\n",
                    d.severity.as_str(),
                    d.table,
                    d.column,
                    d.row_key,
                    truncate_display(&d.go_value, 120),
                    truncate_display(&d.rust_value, 120),
                    d.reason
                ));
            }
            if self.diffs.len() > max_diffs {
                out.push_str(&format!("  ... ({} more omitted)\n", self.diffs.len() - max_diffs));
            }
        }

        if !self.stats.failed_files.is_empty() {
            out.push_str("\n--- Files Skipped / Failed Tag Extraction ---\n");
            for (p, err) in &self.stats.failed_files {
                out.push_str(&format!("  {p}: {err}\n"));
            }
        }
        out
    }
}

fn truncate_display(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let prefix: String = s.chars().take(max_chars).collect();
    format!("{prefix}...")
}

type RowMap = BTreeMap<String, String>;

fn query_rows_by_key(
    conn: &Connection,
    sql: &str,
    params: &[&dyn rusqlite::ToSql],
    key_fn: impl Fn(&RowMap) -> String,
) -> Result<BTreeMap<String, RowMap>, String> {
    let mut stmt = conn.prepare(sql).map_err(|e| format!("prepare `{sql}`: {e}"))?;
    let col_names: Vec<String> = stmt.column_names().iter().map(|s| (*s).to_string()).collect();
    let rows = stmt
        .query_map(params, |row| {
            let mut map = BTreeMap::new();
            for (i, col) in col_names.iter().enumerate() {
                let v = value_to_string(row.get_ref(i)?);
                map.insert(col.clone(), v);
            }
            Ok(map)
        })
        .map_err(|e| format!("query `{sql}`: {e}"))?;

    let mut out = BTreeMap::new();
    for r in rows {
        let map = r.map_err(|e| e.to_string())?;
        let key = key_fn(&map);
        out.insert(key, map);
    }
    Ok(out)
}

fn value_to_string(v: rusqlite::types::ValueRef<'_>) -> String {
    match v {
        rusqlite::types::ValueRef::Null => "<NULL>".to_string(),
        rusqlite::types::ValueRef::Integer(i) => i.to_string(),
        rusqlite::types::ValueRef::Real(f) => format!("{f}"),
        rusqlite::types::ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
        rusqlite::types::ValueRef::Blob(b) => format!("<BLOB:{}B>", b.len()),
    }
}

/// Runs the complete table-by-table, row-by-row, column-by-column comparison.
pub fn compare_databases(go_conn: &Connection, rust_conn: &Connection, stats: ScanStats) -> Result<CompareReport, String> {
    let lib_id = stats.library_id;
    let mut diffs = Vec::<DiffEntry>::new();
    let mut tables = Vec::<TableSummary>::new();

    // 1. folder (keyed by path + "/" + name)
    compare_folder(go_conn, rust_conn, lib_id, &mut diffs, &mut tables)?;

    // 2. media_file (keyed by path) + collect Go/Rust expected-delta paths (DFF/TAK/TTA & Go-imported corrupt 0s files)
    let failed_paths: BTreeSet<String> = stats.failed_files.iter().map(|(p, _)| p.clone()).collect();
    let (extra_rust_paths, go_corrupt_paths) = compare_media_file(go_conn, rust_conn, lib_id, &failed_paths, &mut diffs, &mut tables)?;

    // Collect IDs introduced or touched by expected format/corrupt deltas so downstream album/artist/tag
    // counts aren't misclassified as ID/fatal bugs while all real mismatches stay FATAL/ID_DIFF.
    let delta_ctx = collect_expected_delta_ids(go_conn, rust_conn, lib_id, &extra_rust_paths, &go_corrupt_paths)?;

    // 3. album (keyed by id)
    compare_album(go_conn, rust_conn, lib_id, &delta_ctx, &mut diffs, &mut tables)?;

    // 4. artist (keyed by id, scoped to library_artist)
    compare_artist(go_conn, rust_conn, lib_id, &delta_ctx, &mut diffs, &mut tables)?;

    // 5. library_artist (keyed by artist_id)
    compare_library_artist(go_conn, rust_conn, lib_id, &delta_ctx, &mut diffs, &mut tables)?;

    // 6. tag & library_tag (scoped to library_tag)
    compare_tags(go_conn, rust_conn, lib_id, &delta_ctx, &mut diffs, &mut tables)?;

    // 7. Join tables: media_file_artists, album_artists, media_file_tags, album_tags
    compare_join_tables(go_conn, rust_conn, lib_id, &extra_rust_paths, &go_corrupt_paths, &delta_ctx, &mut diffs, &mut tables)?;

    // 8. library aggregate stats
    let has_expected_track_deltas = !extra_rust_paths.is_empty() || !go_corrupt_paths.is_empty();
    compare_library(go_conn, rust_conn, lib_id, has_expected_track_deltas, &mut diffs, &mut tables)?;

    Ok(CompareReport { stats, tables, diffs })
}

#[derive(Default)]
struct DffContext {
    album_ids: BTreeSet<String>,
    artist_ids: BTreeSet<String>,
    tag_ids: BTreeSet<String>,
    /// Albums/artists/tags that ALSO contain shared tracks, so their aggregate counts/sizes change
    shared_album_ids: BTreeSet<String>,
    shared_artist_ids: BTreeSet<String>,
    shared_tag_ids: BTreeSet<String>,
    /// Albums/artists/tags present in Go solely because Go imported 0-second corrupt/empty files
    go_corrupt_album_ids: BTreeSet<String>,
    go_corrupt_artist_ids: BTreeSet<String>,
    go_corrupt_tag_ids: BTreeSet<String>,
}

fn collect_expected_delta_ids(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    extra_rust_paths: &BTreeSet<String>,
    go_corrupt_paths: &BTreeSet<String>,
) -> Result<DffContext, String> {
    let mut ctx = DffContext::default();

    if !extra_rust_paths.is_empty() {
        let mut non_extra_albums = BTreeSet::new();
        let mut extra_albums = BTreeSet::new();
        let mut non_extra_artists = BTreeSet::new();
        let mut extra_artists = BTreeSet::new();
        let mut non_extra_tags = BTreeSet::new();
        let mut extra_tags = BTreeSet::new();

        {
            let mut stmt = rust_conn.prepare("SELECT path, album_id FROM media_file WHERE library_id = ?1").map_err(|e| e.to_string())?;
            for r in stmt.query_map([lib_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))).map_err(|e| e.to_string())? {
                let (p, aid) = r.map_err(|e| e.to_string())?;
                if extra_rust_paths.contains(&p) {
                    extra_albums.insert(aid);
                } else {
                    non_extra_albums.insert(aid);
                }
            }
        }
        {
            let mut stmt = rust_conn
                .prepare(
                    "SELECT mf.path, mfa.artist_id FROM media_file_artists mfa
                     JOIN media_file mf ON mf.id = mfa.media_file_id
                     WHERE mf.library_id = ?1",
                )
                .map_err(|e| e.to_string())?;
            for r in stmt.query_map([lib_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))).map_err(|e| e.to_string())? {
                let (p, aid) = r.map_err(|e| e.to_string())?;
                if extra_rust_paths.contains(&p) {
                    extra_artists.insert(aid);
                } else {
                    non_extra_artists.insert(aid);
                }
            }
        }
        {
            let mut stmt = rust_conn
                .prepare(
                    "SELECT mf.path, jt.value FROM media_file mf, json_tree(mf.tags, '$') jt
                     WHERE mf.library_id = ?1 AND jt.atom IS NOT NULL AND jt.key = 'id'",
                )
                .map_err(|e| e.to_string())?;
            for r in stmt.query_map([lib_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))).map_err(|e| e.to_string())? {
                let (p, tid) = r.map_err(|e| e.to_string())?;
                if extra_rust_paths.contains(&p) {
                    extra_tags.insert(tid);
                } else {
                    non_extra_tags.insert(tid);
                }
            }
        }

        for id in extra_albums {
            if non_extra_albums.contains(&id) {
                ctx.shared_album_ids.insert(id);
            } else {
                ctx.album_ids.insert(id);
            }
        }
        for id in extra_artists {
            if non_extra_artists.contains(&id) {
                ctx.shared_artist_ids.insert(id);
            } else {
                ctx.artist_ids.insert(id);
            }
        }
        for id in extra_tags {
            if non_extra_tags.contains(&id) {
                ctx.shared_tag_ids.insert(id);
            } else {
                ctx.tag_ids.insert(id);
            }
        }
    }

    if !go_corrupt_paths.is_empty() {
        let mut ok_albums = BTreeSet::new();
        let mut bad_albums = BTreeSet::new();
        let mut ok_artists = BTreeSet::new();
        let mut bad_artists = BTreeSet::new();
        let mut ok_tags = BTreeSet::new();
        let mut bad_tags = BTreeSet::new();

        {
            let mut stmt = go_conn.prepare("SELECT path, album_id FROM media_file WHERE library_id = ?1 AND missing = 0").map_err(|e| e.to_string())?;
            for r in stmt.query_map([lib_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))).map_err(|e| e.to_string())? {
                let (p, aid) = r.map_err(|e| e.to_string())?;
                if go_corrupt_paths.contains(&p) {
                    bad_albums.insert(aid);
                } else {
                    ok_albums.insert(aid);
                }
            }
        }
        {
            let mut stmt = go_conn
                .prepare(
                    "SELECT mf.path, mfa.artist_id FROM media_file_artists mfa
                     JOIN media_file mf ON mf.id = mfa.media_file_id
                     WHERE mf.library_id = ?1 AND mf.missing = 0",
                )
                .map_err(|e| e.to_string())?;
            for r in stmt.query_map([lib_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))).map_err(|e| e.to_string())? {
                let (p, aid) = r.map_err(|e| e.to_string())?;
                if go_corrupt_paths.contains(&p) {
                    bad_artists.insert(aid);
                } else {
                    ok_artists.insert(aid);
                }
            }
        }
        {
            let mut stmt = go_conn
                .prepare(
                    "SELECT mf.path, jt.value FROM media_file mf, json_tree(mf.tags, '$') jt
                     WHERE mf.library_id = ?1 AND mf.missing = 0 AND jt.atom IS NOT NULL AND jt.key = 'id'",
                )
                .map_err(|e| e.to_string())?;
            for r in stmt.query_map([lib_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))).map_err(|e| e.to_string())? {
                let (p, tid) = r.map_err(|e| e.to_string())?;
                if go_corrupt_paths.contains(&p) {
                    bad_tags.insert(tid);
                } else {
                    ok_tags.insert(tid);
                }
            }
        }
        for id in bad_albums {
            if ok_albums.contains(&id) {
                ctx.shared_album_ids.insert(id);
            } else {
                ctx.go_corrupt_album_ids.insert(id);
            }
        }
        for id in bad_artists {
            if ok_artists.contains(&id) {
                ctx.shared_artist_ids.insert(id);
            } else {
                ctx.go_corrupt_artist_ids.insert(id);
            }
        }
        for id in bad_tags {
            if ok_tags.contains(&id) {
                ctx.shared_tag_ids.insert(id);
            } else {
                ctx.go_corrupt_tag_ids.insert(id);
            }
        }
    }

    Ok(ctx)
}

fn push_table_summary(tables: &mut Vec<TableSummary>, diffs: &[DiffEntry], start_idx: usize, table: &str, go_rows: usize, rust_rows: usize) {
    let slice = &diffs[start_idx..];
    tables.push(TableSummary {
        table: table.to_string(),
        go_rows,
        rust_rows,
        id_diffs: slice.iter().filter(|d| d.severity == Severity::IdDiff).count(),
        fatal_diffs: slice.iter().filter(|d| d.severity == Severity::Fatal).count(),
        column_diffs: slice.iter().filter(|d| d.severity == Severity::ColumnDiff).count(),
        expected_diffs: slice.iter().filter(|d| d.severity == Severity::Expected).count(),
    });
}

fn compare_folder(go_conn: &Connection, rust_conn: &Connection, lib_id: i32, diffs: &mut Vec<DiffEntry>, tables: &mut Vec<TableSummary>) -> Result<(), String> {
    let start = diffs.len();
    let sql = "SELECT id, path, name, parent_id, num_audio_files, num_playlists, image_files, missing, hash
               FROM folder WHERE library_id = ?1 AND missing = 0";
    let key_fn = |r: &RowMap| format!("{}/{}", r["path"], r["name"]);
    let go_rows = query_rows_by_key(go_conn, sql, &[&lib_id], key_fn)?;
    let rust_rows = query_rows_by_key(rust_conn, sql, &[&lib_id], key_fn)?;

    let all_keys: BTreeSet<&String> = go_rows.keys().chain(rust_rows.keys()).collect();
    for key in all_keys {
        match (go_rows.get(key), rust_rows.get(key)) {
            (Some(g), Some(r)) => {
                for id_col in ["id", "parent_id"] {
                    if g[id_col] != r[id_col] {
                        diffs.push(DiffEntry {
                            severity: Severity::IdDiff,
                            table: "folder".into(),
                            row_key: key.clone(),
                            column: id_col.into(),
                            go_value: g[id_col].clone(),
                            rust_value: r[id_col].clone(),
                            reason: "folder deterministic ID mismatch".into(),
                        });
                    }
                }
                if g["num_audio_files"] != r["num_audio_files"] {
                    let g_n: i64 = g["num_audio_files"].parse().unwrap_or(0);
                    let r_n: i64 = r["num_audio_files"].parse().unwrap_or(0);
                    let sev = if r_n > g_n { Severity::Expected } else { Severity::ColumnDiff };
                    diffs.push(DiffEntry {
                        severity: sev,
                        table: "folder".into(),
                        row_key: key.clone(),
                        column: "num_audio_files".into(),
                        go_value: g["num_audio_files"].clone(),
                        rust_value: r["num_audio_files"].clone(),
                        reason: if sev == Severity::Expected {
                            "Rust counts newly supported audio formats (e.g. .dff) in folder".into()
                        } else {
                            "audio file count mismatch".into()
                        },
                    });
                }
                if g["num_playlists"] != r["num_playlists"] {
                    diffs.push(DiffEntry {
                        severity: Severity::ColumnDiff,
                        table: "folder".into(),
                        row_key: key.clone(),
                        column: "num_playlists".into(),
                        go_value: g["num_playlists"].clone(),
                        rust_value: r["num_playlists"].clone(),
                        reason: "playlist count mismatch".into(),
                    });
                }
                if !json_string_set_eq(&g["image_files"], &r["image_files"]) {
                    diffs.push(DiffEntry {
                        severity: Severity::ColumnDiff,
                        table: "folder".into(),
                        row_key: key.clone(),
                        column: "image_files".into(),
                        go_value: g["image_files"].clone(),
                        rust_value: r["image_files"].clone(),
                        reason: "image file list mismatch".into(),
                    });
                }
            }
            (Some(g), None) => {
                diffs.push(DiffEntry {
                    severity: Severity::Fatal,
                    table: "folder".into(),
                    row_key: key.clone(),
                    column: "<row>".into(),
                    go_value: g["id"].clone(),
                    rust_value: "<MISSING>".into(),
                    reason: "folder present in Go DB but missing in Rust scan".into(),
                });
            }
            (None, Some(r)) => {
                // Could be a DFF-only folder
                let has_audio: i64 = r["num_audio_files"].parse().unwrap_or(0);
                let sev = if has_audio > 0 { Severity::Expected } else { Severity::ColumnDiff };
                diffs.push(DiffEntry {
                    severity: sev,
                    table: "folder".into(),
                    row_key: key.clone(),
                    column: "<row>".into(),
                    go_value: "<MISSING>".into(),
                    rust_value: r["id"].clone(),
                    reason: "folder present only in Rust scan (e.g. DFF-only folder or newly non-empty)".into(),
                });
            }
            (None, None) => {}
        }
    }

    push_table_summary(tables, diffs, start, "folder", go_rows.len(), rust_rows.len());
    Ok(())
}

fn compare_media_file(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    failed_paths: &BTreeSet<String>,
    diffs: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
    let start = diffs.len();
    let sql = "SELECT path, pid, album_id, artist_id, album_artist_id, folder_id,
                      title, album, artist, album_artist, has_cover_art, track_number, disc_number,
                      year, size, suffix, duration, bit_rate, genre, compilation, full_text,
                      date, original_year, original_date, release_year, release_date,
                      order_album_name, order_album_artist_name, order_artist_name, order_title,
                      sort_album_name, sort_artist_name, sort_album_artist_name, sort_title,
                      disc_subtitle, catalog_num, comment,
                      mbz_recording_id, mbz_album_id, mbz_artist_id, mbz_album_artist_id,
                      mbz_album_type, mbz_album_comment, mbz_release_track_id, mbz_release_group_id,
                      channels, lyrics, sample_rate, tags, participants, explicit_status,
                      rg_album_gain, rg_album_peak, rg_track_gain, rg_track_peak,
                      search_participants, search_normalized, codec, bpm, bit_depth
               FROM media_file WHERE library_id = ?1 AND missing = 0";
    let key_fn = |r: &RowMap| r["path"].clone();
    let go_rows = query_rows_by_key(go_conn, sql, &[&lib_id], key_fn)?;
    let rust_rows = query_rows_by_key(rust_conn, sql, &[&lib_id], key_fn)?;

    let mut extra_rust_paths = BTreeSet::new();
    let mut go_corrupt_paths = BTreeSet::new();
    let all_keys: BTreeSet<&String> = go_rows.keys().chain(rust_rows.keys()).collect();

    const ID_COLS: &[&str] = &["pid", "album_id", "artist_id", "album_artist_id", "folder_id"];
    const EXACT_COLS: &[&str] = &[
        "title",
        "album",
        "artist",
        "album_artist",
        "has_cover_art",
        "track_number",
        "disc_number",
        "year",
        "size",
        "suffix",
        "genre",
        "compilation",
        "full_text",
        "date",
        "original_year",
        "original_date",
        "release_year",
        "release_date",
        "order_album_name",
        "order_album_artist_name",
        "order_artist_name",
        "order_title",
        "sort_album_name",
        "sort_artist_name",
        "sort_album_artist_name",
        "sort_title",
        "disc_subtitle",
        "catalog_num",
        "comment",
        "mbz_recording_id",
        "mbz_album_id",
        "mbz_artist_id",
        "mbz_album_artist_id",
        "mbz_album_type",
        "mbz_album_comment",
        "mbz_release_track_id",
        "mbz_release_group_id",
        "channels",
        "sample_rate",
        "explicit_status",
        "search_normalized",
        "bpm",
    ];
    const FLOAT_COLS: &[&str] = &["rg_album_gain", "rg_album_peak", "rg_track_gain", "rg_track_peak"];

    for path in all_keys {
        match (go_rows.get(path), rust_rows.get(path)) {
            (Some(g), Some(r)) => {
                for &col in ID_COLS {
                    if g[col] != r[col] {
                        diffs.push(DiffEntry {
                            severity: Severity::IdDiff,
                            table: "media_file".into(),
                            row_key: path.clone(),
                            column: col.into(),
                            go_value: g[col].clone(),
                            rust_value: r[col].clone(),
                            reason: "deterministic ID mismatch".into(),
                        });
                    }
                }
                for &col in EXACT_COLS {
                    if g[col] != r[col] {
                        diffs.push(DiffEntry {
                            severity: Severity::ColumnDiff,
                            table: "media_file".into(),
                            row_key: path.clone(),
                            column: col.into(),
                            go_value: g[col].clone(),
                            rust_value: r[col].clone(),
                            reason: "value mismatch".into(),
                        });
                    }
                }
                // search_participants: compare as whitespace-separated word set (Go map order is random)
                if !word_set_eq(&g["search_participants"], &r["search_participants"]) {
                    diffs.push(DiffEntry {
                        severity: Severity::ColumnDiff,
                        table: "media_file".into(),
                        row_key: path.clone(),
                        column: "search_participants".into(),
                        go_value: g["search_participants"].clone(),
                        rust_value: r["search_participants"].clone(),
                        reason: "participant search words mismatch".into(),
                    });
                }
                // tags JSON (including tag IDs!)
                if !semantic_json_eq(&g["tags"], &r["tags"]) {
                    let sev = if json_tag_ids_differ(&g["tags"], &r["tags"]) { Severity::IdDiff } else { Severity::ColumnDiff };
                    diffs.push(DiffEntry {
                        severity: sev,
                        table: "media_file".into(),
                        row_key: path.clone(),
                        column: "tags".into(),
                        go_value: g["tags"].clone(),
                        rust_value: r["tags"].clone(),
                        reason: "tags JSON mismatch".into(),
                    });
                }
                // participants JSON (including artist IDs!)
                if !semantic_participants_eq(&g["participants"], &r["participants"]) {
                    diffs.push(DiffEntry {
                        severity: Severity::ColumnDiff,
                        table: "media_file".into(),
                        row_key: path.clone(),
                        column: "participants".into(),
                        go_value: g["participants"].clone(),
                        rust_value: r["participants"].clone(),
                        reason: "participants JSON mismatch".into(),
                    });
                }
                // lyrics JSON (semantic, order-insensitive across language tracks)
                if !semantic_lyrics_eq(&g["lyrics"], &r["lyrics"]) {
                    diffs.push(DiffEntry {
                        severity: Severity::ColumnDiff,
                        table: "media_file".into(),
                        row_key: path.clone(),
                        column: "lyrics".into(),
                        go_value: g["lyrics"].clone(),
                        rust_value: r["lyrics"].clone(),
                        reason: "lyrics JSON mismatch".into(),
                    });
                }
                // duration (±0.02s tolerance)
                compare_float_col(
                    diffs,
                    "media_file",
                    path,
                    "duration",
                    &g["duration"],
                    &r["duration"],
                    0.021,
                    "TagLib vs lofty duration rounding within ±0.02s",
                );
                // bit_rate (±2 kbps tolerance)
                let g_br: i64 = g["bit_rate"].parse().unwrap_or(0);
                let r_br: i64 = r["bit_rate"].parse().unwrap_or(0);
                if g_br != r_br {
                    let delta = (g_br - r_br).abs();
                    let sev = if delta <= 2 || (g_br <= 4 && r_br <= 4) { Severity::Expected } else { Severity::ColumnDiff };
                    diffs.push(DiffEntry {
                        severity: sev,
                        table: "media_file".into(),
                        row_key: path.clone(),
                        column: "bit_rate".into(),
                        go_value: g["bit_rate"].clone(),
                        rust_value: r["bit_rate"].clone(),
                        reason: if sev == Severity::Expected {
                            format!("bitrate calculation delta {delta} kbps (TagLib vs lofty)")
                        } else {
                            format!("bitrate delta {delta} kbps")
                        },
                    });
                }
                // bit_depth (M4A AAC: TagLib=16 vs lofty=NULL is expected)
                if g["bit_depth"] != r["bit_depth"] {
                    let is_aac_bd = r["codec"] == "AAC" && g["bit_depth"] == "16" && r["bit_depth"] == "<NULL>";
                    diffs.push(DiffEntry {
                        severity: if is_aac_bd { Severity::Expected } else { Severity::ColumnDiff },
                        table: "media_file".into(),
                        row_key: path.clone(),
                        column: "bit_depth".into(),
                        go_value: g["bit_depth"].clone(),
                        rust_value: r["bit_depth"].clone(),
                        reason: if is_aac_bd { "TagLib reports 16 for lossy AAC; lofty reports NULL".into() } else { "bit_depth mismatch".into() },
                    });
                }
                // codec
                if g["codec"] != r["codec"] {
                    let hist = g["codec"].is_empty() && !r["codec"].is_empty();
                    diffs.push(DiffEntry {
                        severity: if hist { Severity::Expected } else { Severity::ColumnDiff },
                        table: "media_file".into(),
                        row_key: path.clone(),
                        column: "codec".into(),
                        go_value: g["codec"].clone(),
                        rust_value: r["codec"].clone(),
                        reason: if hist { "historical Go DB scanned before codec column populated".into() } else { "codec mismatch".into() },
                    });
                }
                // ReplayGain floats
                for &col in FLOAT_COLS {
                    compare_float_col(diffs, "media_file", path, col, &g[col], &r[col], 1e-6, "floating-point representation delta");
                }
            }
            (Some(g), None) => {
                let is_go_zero_corrupt = failed_paths.contains(path)
                    && g["duration"].parse::<f64>().unwrap_or(1.0) == 0.0
                    && g["bit_rate"] == "0"
                    && g["sample_rate"] == "0"
                    && g["channels"] == "0";
                if is_go_zero_corrupt {
                    go_corrupt_paths.insert(path.clone());
                    diffs.push(DiffEntry {
                        severity: Severity::Expected,
                        table: "media_file".into(),
                        row_key: path.clone(),
                        column: "<row>".into(),
                        go_value: g["pid"].clone(),
                        rust_value: "<REJECTED_CORRUPT>".into(),
                        reason: "Go TagLib imported 0-second corrupt/empty file; Rust safely rejected it".into(),
                    });
                } else {
                    diffs.push(DiffEntry {
                        severity: Severity::Fatal,
                        table: "media_file".into(),
                        row_key: path.clone(),
                        column: "<row>".into(),
                        go_value: g["pid"].clone(),
                        rust_value: "<MISSING>".into(),
                        reason: "track exists in Go DB but missing in Rust scan".into(),
                    });
                }
            }
            (None, Some(r)) => {
                if matches!(r["suffix"].as_str(), "dff" | "tak" | "tta") {
                    extra_rust_paths.insert(path.clone());
                    let reason = match r["suffix"].as_str() {
                        "dff" => "DFF is newly ingested by Rust scanner (owner decision)",
                        "tak" => "TAK is supported by pure-Rust parser (go-taglib cannot read TAK)",
                        _ => "TTA is supported by pure-Rust parser (not in Go default mime_types.yaml)",
                    };
                    diffs.push(DiffEntry {
                        severity: Severity::Expected,
                        table: "media_file".into(),
                        row_key: path.clone(),
                        column: "<row>".into(),
                        go_value: "<NOT_SUPPORTED_IN_GO>".into(),
                        rust_value: r["pid"].clone(),
                        reason: reason.into(),
                    });
                } else {
                    diffs.push(DiffEntry {
                        severity: Severity::Fatal,
                        table: "media_file".into(),
                        row_key: path.clone(),
                        column: "<row>".into(),
                        go_value: "<MISSING>".into(),
                        rust_value: r["pid"].clone(),
                        reason: "extra non-DFF/TAK/TTA track in Rust scan not present in Go DB".into(),
                    });
                }
            }
            (None, None) => {}
        }
    }

    push_table_summary(tables, diffs, start, "media_file", go_rows.len(), rust_rows.len());
    Ok((extra_rust_paths, go_corrupt_paths))
}

fn compare_album(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    dff_ctx: &DffContext,
    diffs: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    let start = diffs.len();
    let sql = "SELECT id, name, embed_art_path, album_artist, album_artist_id,
                      min_year, max_year, compilation, song_count, duration, genre, full_text, size,
                      date, min_original_year, max_original_year, original_date, release_date,
                      order_album_name, order_album_artist_name, sort_album_name, sort_album_artist_name,
                      catalog_num, comment, mbz_album_id, mbz_album_artist_id, mbz_album_type,
                      mbz_album_comment, mbz_release_group_id, discs, tags, participants, folder_ids,
                      explicit_status, search_participants, search_normalized, rg_album_gain, rg_album_peak
               FROM album WHERE library_id = ?1 AND missing = 0";
    let key_fn = |r: &RowMap| r["id"].clone();
    let go_rows = query_rows_by_key(go_conn, sql, &[&lib_id], key_fn)?;
    let rust_rows = query_rows_by_key(rust_conn, sql, &[&lib_id], key_fn)?;

    const EXACT_COLS: &[&str] = &[
        "name",
        "embed_art_path",
        "album_artist",
        "min_year",
        "max_year",
        "compilation",
        "song_count",
        "genre",
        "full_text",
        "size",
        "date",
        "min_original_year",
        "max_original_year",
        "original_date",
        "release_date",
        "order_album_name",
        "order_album_artist_name",
        "sort_album_name",
        "sort_album_artist_name",
        "catalog_num",
        "comment",
        "mbz_album_id",
        "mbz_album_artist_id",
        "mbz_album_type",
        "mbz_album_comment",
        "mbz_release_group_id",
        "explicit_status",
        "search_normalized",
    ];

    let all_keys: BTreeSet<&String> = go_rows.keys().chain(rust_rows.keys()).collect();
    for id in all_keys {
        match (go_rows.get(id), rust_rows.get(id)) {
            (Some(g), Some(r)) => {
                let dff_shared = dff_ctx.shared_album_ids.contains(id);
                if g["album_artist_id"] != r["album_artist_id"] {
                    diffs.push(DiffEntry {
                        severity: Severity::IdDiff,
                        table: "album".into(),
                        row_key: format!("{id} ({})", g["name"]),
                        column: "album_artist_id".into(),
                        go_value: g["album_artist_id"].clone(),
                        rust_value: r["album_artist_id"].clone(),
                        reason: "album_artist_id mismatch".into(),
                    });
                }
                if !json_string_set_eq(&g["folder_ids"], &r["folder_ids"]) {
                    diffs.push(DiffEntry {
                        severity: if dff_shared { Severity::Expected } else { Severity::IdDiff },
                        table: "album".into(),
                        row_key: format!("{id} ({})", g["name"]),
                        column: "folder_ids".into(),
                        go_value: g["folder_ids"].clone(),
                        rust_value: r["folder_ids"].clone(),
                        reason: "album folder_ids mismatch".into(),
                    });
                }
                for &col in EXACT_COLS {
                    if g[col] != r[col] {
                        let sev = if dff_shared { Severity::Expected } else { Severity::ColumnDiff };
                        diffs.push(DiffEntry {
                            severity: sev,
                            table: "album".into(),
                            row_key: format!("{id} ({})", g["name"]),
                            column: col.into(),
                            go_value: g[col].clone(),
                            rust_value: r[col].clone(),
                            reason: if sev == Severity::Expected {
                                "album aggregates differ due to newly supported formats (DFF/TAK/TTA) or rejected corrupt files".into()
                            } else {
                                "value mismatch".into()
                            },
                        });
                    }
                }
                if !semantic_json_eq(&g["discs"], &r["discs"]) {
                    diffs.push(DiffEntry {
                        severity: if dff_shared { Severity::Expected } else { Severity::ColumnDiff },
                        table: "album".into(),
                        row_key: format!("{id} ({})", g["name"]),
                        column: "discs".into(),
                        go_value: g["discs"].clone(),
                        rust_value: r["discs"].clone(),
                        reason: "discs JSON mismatch".into(),
                    });
                }
                if !semantic_json_eq(&g["tags"], &r["tags"]) {
                    diffs.push(DiffEntry {
                        severity: if dff_shared { Severity::Expected } else { Severity::ColumnDiff },
                        table: "album".into(),
                        row_key: format!("{id} ({})", g["name"]),
                        column: "tags".into(),
                        go_value: g["tags"].clone(),
                        rust_value: r["tags"].clone(),
                        reason: "tags JSON mismatch".into(),
                    });
                }
                if !semantic_participants_eq(&g["participants"], &r["participants"]) {
                    diffs.push(DiffEntry {
                        severity: if dff_shared { Severity::Expected } else { Severity::ColumnDiff },
                        table: "album".into(),
                        row_key: format!("{id} ({})", g["name"]),
                        column: "participants".into(),
                        go_value: g["participants"].clone(),
                        rust_value: r["participants"].clone(),
                        reason: "participants JSON mismatch".into(),
                    });
                }
                if !word_set_eq(&g["search_participants"], &r["search_participants"]) {
                    diffs.push(DiffEntry {
                        severity: if dff_shared { Severity::Expected } else { Severity::ColumnDiff },
                        table: "album".into(),
                        row_key: format!("{id} ({})", g["name"]),
                        column: "search_participants".into(),
                        go_value: g["search_participants"].clone(),
                        rust_value: r["search_participants"].clone(),
                        reason: "participant search words mismatch".into(),
                    });
                }
                compare_float_col(
                    diffs,
                    "album",
                    &format!("{id} ({})", g["name"]),
                    "duration",
                    &g["duration"],
                    &r["duration"],
                    if dff_shared { f64::INFINITY } else { 0.1 },
                    if dff_shared { "album duration includes newly supported format tracks" } else { "sum of per-track duration rounding deltas" },
                );
                for col in ["rg_album_gain", "rg_album_peak"] {
                    compare_float_col(diffs, "album", &format!("{id} ({})", g["name"]), col, &g[col], &r[col], 1e-6, "floating-point delta");
                }
            }
            (Some(g), None) => {
                let is_go_corrupt = dff_ctx.go_corrupt_album_ids.contains(id);
                diffs.push(DiffEntry {
                    severity: if is_go_corrupt { Severity::Expected } else { Severity::IdDiff },
                    table: "album".into(),
                    row_key: format!("{id} ({})", g["name"]),
                    column: "id".into(),
                    go_value: id.clone(),
                    rust_value: "<MISSING>".into(),
                    reason: if is_go_corrupt {
                        "album present in Go solely due to 0-second corrupt/empty file rejected by Rust".into()
                    } else {
                        "album ID exists in Go DB but missing in Rust DB".into()
                    },
                });
            }
            (None, Some(r)) => {
                let is_dff = dff_ctx.album_ids.contains(id);
                diffs.push(DiffEntry {
                    severity: if is_dff { Severity::Expected } else { Severity::IdDiff },
                    table: "album".into(),
                    row_key: format!("{id} ({})", r["name"]),
                    column: "id".into(),
                    go_value: "<MISSING>".into(),
                    rust_value: id.clone(),
                    reason: if is_dff {
                        "album created solely by newly supported format file(s) (DFF/TAK/TTA)".into()
                    } else {
                        "album ID exists in Rust DB but not in Go DB".into()
                    },
                });
            }
            (None, None) => {}
        }
    }

    push_table_summary(tables, diffs, start, "album", go_rows.len(), rust_rows.len());
    Ok(())
}

fn compare_artist(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    dff_ctx: &DffContext,
    diffs: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    let start = diffs.len();
    let sql = "SELECT a.id, a.name, a.full_text, a.order_artist_name, a.sort_artist_name,
                      a.mbz_artist_id, a.search_normalized
               FROM artist a
               JOIN library_artist la ON la.artist_id = a.id
               WHERE la.library_id = ?1 AND a.missing = 0";
    let key_fn = |r: &RowMap| r["id"].clone();
    let go_rows = query_rows_by_key(go_conn, sql, &[&lib_id], key_fn)?;
    let rust_rows = query_rows_by_key(rust_conn, sql, &[&lib_id], key_fn)?;

    let all_keys: BTreeSet<&String> = go_rows.keys().chain(rust_rows.keys()).collect();
    for id in all_keys {
        match (go_rows.get(id), rust_rows.get(id)) {
            (Some(g), Some(r)) => {
                for col in ["name", "full_text", "order_artist_name", "sort_artist_name", "mbz_artist_id", "search_normalized"] {
                    if g[col] != r[col] {
                        diffs.push(DiffEntry {
                            severity: Severity::ColumnDiff,
                            table: "artist".into(),
                            row_key: format!("{id} ({})", g["name"]),
                            column: col.into(),
                            go_value: g[col].clone(),
                            rust_value: r[col].clone(),
                            reason: "value mismatch".into(),
                        });
                    }
                }
            }
            (Some(g), None) => {
                let is_go_corrupt = dff_ctx.go_corrupt_artist_ids.contains(id);
                diffs.push(DiffEntry {
                    severity: if is_go_corrupt { Severity::Expected } else { Severity::IdDiff },
                    table: "artist".into(),
                    row_key: format!("{id} ({})", g["name"]),
                    column: "id".into(),
                    go_value: id.clone(),
                    rust_value: "<MISSING>".into(),
                    reason: if is_go_corrupt {
                        "artist present in Go solely due to 0-second corrupt/empty file rejected by Rust".into()
                    } else {
                        "artist ID exists in Go DB but missing in Rust DB".into()
                    },
                });
            }
            (None, Some(r)) => {
                let is_dff = dff_ctx.artist_ids.contains(id);
                diffs.push(DiffEntry {
                    severity: if is_dff { Severity::Expected } else { Severity::IdDiff },
                    table: "artist".into(),
                    row_key: format!("{id} ({})", r["name"]),
                    column: "id".into(),
                    go_value: "<MISSING>".into(),
                    rust_value: id.clone(),
                    reason: if is_dff {
                        "artist introduced solely by newly supported format file(s) (DFF/TAK/TTA)".into()
                    } else {
                        "artist ID exists in Rust DB but not in Go DB".into()
                    },
                });
            }
            (None, None) => {}
        }
    }

    push_table_summary(tables, diffs, start, "artist", go_rows.len(), rust_rows.len());
    Ok(())
}

fn compare_library_artist(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    dff_ctx: &DffContext,
    diffs: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    let start = diffs.len();
    let sql = "SELECT artist_id, stats FROM library_artist WHERE library_id = ?1";
    let key_fn = |r: &RowMap| r["artist_id"].clone();
    let go_rows = query_rows_by_key(go_conn, sql, &[&lib_id], key_fn)?;
    let rust_rows = query_rows_by_key(rust_conn, sql, &[&lib_id], key_fn)?;

    let all_keys: BTreeSet<&String> = go_rows.keys().chain(rust_rows.keys()).collect();
    for id in all_keys {
        match (go_rows.get(id), rust_rows.get(id)) {
            (Some(g), Some(r)) => {
                if !semantic_json_eq(&g["stats"], &r["stats"]) {
                    let sev = if dff_ctx.shared_artist_ids.contains(id) { Severity::Expected } else { Severity::ColumnDiff };
                    diffs.push(DiffEntry {
                        severity: sev,
                        table: "library_artist".into(),
                        row_key: id.clone(),
                        column: "stats".into(),
                        go_value: g["stats"].clone(),
                        rust_value: r["stats"].clone(),
                        reason: if sev == Severity::Expected {
                            "artist stats differ due to newly supported formats (DFF/TAK/TTA) or rejected corrupt files".into()
                        } else {
                            "artist stats JSON mismatch".into()
                        },
                    });
                }
            }
            (Some(_), None) => {
                let is_go_corrupt = dff_ctx.go_corrupt_artist_ids.contains(id);
                diffs.push(DiffEntry {
                    severity: if is_go_corrupt { Severity::Expected } else { Severity::IdDiff },
                    table: "library_artist".into(),
                    row_key: id.clone(),
                    column: "artist_id".into(),
                    go_value: id.clone(),
                    rust_value: "<MISSING>".into(),
                    reason: if is_go_corrupt {
                        "library_artist present in Go solely due to 0-second corrupt/empty file rejected by Rust".into()
                    } else {
                        "library_artist missing in Rust DB".into()
                    },
                });
            }
            (None, Some(_)) => {
                let is_dff = dff_ctx.artist_ids.contains(id);
                diffs.push(DiffEntry {
                    severity: if is_dff { Severity::Expected } else { Severity::IdDiff },
                    table: "library_artist".into(),
                    row_key: id.clone(),
                    column: "artist_id".into(),
                    go_value: "<MISSING>".into(),
                    rust_value: id.clone(),
                    reason: if is_dff {
                        "library_artist introduced by newly supported format file(s) (DFF/TAK/TTA)".into()
                    } else {
                        "extra library_artist in Rust DB".into()
                    },
                });
            }
            (None, None) => {}
        }
    }

    push_table_summary(tables, diffs, start, "library_artist", go_rows.len(), rust_rows.len());
    Ok(())
}

fn compare_tags(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    dff_ctx: &DffContext,
    diffs: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    let start = diffs.len();
    let sql = "SELECT t.id, t.tag_name, t.tag_value, lt.album_count, lt.media_file_count
               FROM tag t
               JOIN library_tag lt ON lt.tag_id = t.id
               WHERE lt.library_id = ?1";
    let key_fn = |r: &RowMap| r["id"].clone();
    let go_rows = query_rows_by_key(go_conn, sql, &[&lib_id], key_fn)?;
    let rust_rows = query_rows_by_key(rust_conn, sql, &[&lib_id], key_fn)?;

    let all_keys: BTreeSet<&String> = go_rows.keys().chain(rust_rows.keys()).collect();
    for id in all_keys {
        match (go_rows.get(id), rust_rows.get(id)) {
            (Some(g), Some(r)) => {
                for col in ["tag_name", "tag_value", "album_count", "media_file_count"] {
                    if g[col] != r[col] {
                        let sev = if dff_ctx.shared_tag_ids.contains(id) && matches!(col, "album_count" | "media_file_count") {
                            Severity::Expected
                        } else {
                            Severity::ColumnDiff
                        };
                        diffs.push(DiffEntry {
                            severity: sev,
                            table: "tag/library_tag".into(),
                            row_key: format!("{id} ({}={})", g["tag_name"], g["tag_value"]),
                            column: col.into(),
                            go_value: g[col].clone(),
                            rust_value: r[col].clone(),
                            reason: "tag column mismatch".into(),
                        });
                    }
                }
            }
            (Some(g), None) => {
                let is_go_corrupt = dff_ctx.go_corrupt_tag_ids.contains(id);
                diffs.push(DiffEntry {
                    severity: if is_go_corrupt { Severity::Expected } else { Severity::IdDiff },
                    table: "tag/library_tag".into(),
                    row_key: format!("{id} ({}={})", g["tag_name"], g["tag_value"]),
                    column: "id".into(),
                    go_value: id.clone(),
                    rust_value: "<MISSING>".into(),
                    reason: if is_go_corrupt {
                        "tag present in Go solely due to 0-second corrupt/empty file rejected by Rust".into()
                    } else {
                        "tag ID exists in Go DB but missing in Rust DB".into()
                    },
                });
            }
            (None, Some(r)) => {
                let is_dff = dff_ctx.tag_ids.contains(id);
                diffs.push(DiffEntry {
                    severity: if is_dff { Severity::Expected } else { Severity::IdDiff },
                    table: "tag/library_tag".into(),
                    row_key: format!("{id} ({}={})", r["tag_name"], r["tag_value"]),
                    column: "id".into(),
                    go_value: "<MISSING>".into(),
                    rust_value: id.clone(),
                    reason: if is_dff {
                        "tag introduced solely by newly supported format file(s) (DFF/TAK/TTA)".into()
                    } else {
                        "extra tag ID in Rust DB".into()
                    },
                });
            }
            (None, None) => {}
        }
    }

    push_table_summary(tables, diffs, start, "tag/library_tag", go_rows.len(), rust_rows.len());
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn compare_join_tables(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    extra_rust_paths: &BTreeSet<String>,
    go_corrupt_paths: &BTreeSet<String>,
    dff_ctx: &DffContext,
    diffs: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    // media_file_artists mapped by track path
    compare_set_table(
        go_conn,
        rust_conn,
        "media_file_artists",
        "SELECT mf.path || '|' || mfa.artist_id || '|' || mfa.role || '|' || mfa.sub_role
         FROM media_file_artists mfa
         JOIN media_file mf ON mf.id = mfa.media_file_id
         WHERE mf.library_id = ?1 AND mf.missing = 0",
        lib_id,
        |key| {
            let p = key.split('|').next().unwrap_or("");
            go_corrupt_paths.contains(p)
        },
        |key| {
            let p = key.split('|').next().unwrap_or("");
            extra_rust_paths.contains(p)
        },
        diffs,
        tables,
    )?;

    // album_artists
    compare_set_table(
        go_conn,
        rust_conn,
        "album_artists",
        "SELECT aa.album_id || '|' || aa.artist_id || '|' || aa.role || '|' || aa.sub_role
         FROM album_artists aa
         JOIN album al ON al.id = aa.album_id
         WHERE al.library_id = ?1 AND al.missing = 0",
        lib_id,
        |key| {
            let aid = key.split('|').next().unwrap_or("");
            dff_ctx.go_corrupt_album_ids.contains(aid) || dff_ctx.shared_album_ids.contains(aid)
        },
        |key| {
            let aid = key.split('|').next().unwrap_or("");
            dff_ctx.album_ids.contains(aid) || dff_ctx.shared_album_ids.contains(aid)
        },
        diffs,
        tables,
    )?;

    // media_file_tags mapped by track path
    compare_set_table(
        go_conn,
        rust_conn,
        "media_file_tags",
        "SELECT mf.path || '|' || mft.tag_id
         FROM media_file_tags mft
         JOIN media_file mf ON mf.id = mft.media_file_id
         WHERE mf.library_id = ?1 AND mf.missing = 0",
        lib_id,
        |key| {
            let p = key.split('|').next().unwrap_or("");
            go_corrupt_paths.contains(p)
        },
        |key| {
            let p = key.split('|').next().unwrap_or("");
            extra_rust_paths.contains(p)
        },
        diffs,
        tables,
    )?;

    // album_tags
    compare_set_table(
        go_conn,
        rust_conn,
        "album_tags",
        "SELECT at.album_id || '|' || at.tag_id
         FROM album_tags at
         JOIN album al ON al.id = at.album_id
         WHERE al.library_id = ?1 AND al.missing = 0",
        lib_id,
        |key| {
            let aid = key.split('|').next().unwrap_or("");
            dff_ctx.go_corrupt_album_ids.contains(aid) || dff_ctx.shared_album_ids.contains(aid)
        },
        |key| {
            let aid = key.split('|').next().unwrap_or("");
            dff_ctx.album_ids.contains(aid) || dff_ctx.shared_album_ids.contains(aid)
        },
        diffs,
        tables,
    )?;

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn compare_set_table(
    go_conn: &Connection,
    rust_conn: &Connection,
    table: &str,
    sql: &str,
    lib_id: i32,
    is_expected_go_only: impl Fn(&str) -> bool,
    is_expected_rust_only: impl Fn(&str) -> bool,
    diffs: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    let start = diffs.len();
    let fetch = |conn: &Connection| -> Result<BTreeSet<String>, String> {
        let mut stmt = conn.prepare(sql).map_err(|e| format!("prepare {table}: {e}"))?;
        let rows = stmt.query_map([lib_id], |r| r.get::<_, String>(0)).map_err(|e| format!("query {table}: {e}"))?;
        let mut set = BTreeSet::new();
        for r in rows {
            set.insert(r.map_err(|e| e.to_string())?);
        }
        Ok(set)
    };
    let go_set = fetch(go_conn)?;
    let rust_set = fetch(rust_conn)?;

    for k in go_set.difference(&rust_set) {
        let exp = is_expected_go_only(k);
        diffs.push(DiffEntry {
            severity: if exp { Severity::Expected } else { Severity::IdDiff },
            table: table.into(),
            row_key: k.clone(),
            column: "<link>".into(),
            go_value: "present".into(),
            rust_value: "<MISSING>".into(),
            reason: if exp {
                "join row from Go-imported 0-second corrupt/empty file rejected by Rust".into()
            } else {
                "join row present in Go DB but missing in Rust DB".into()
            },
        });
    }
    for k in rust_set.difference(&go_set) {
        let exp = is_expected_rust_only(k);
        diffs.push(DiffEntry {
            severity: if exp { Severity::Expected } else { Severity::IdDiff },
            table: table.into(),
            row_key: k.clone(),
            column: "<link>".into(),
            go_value: "<MISSING>".into(),
            rust_value: "present".into(),
            reason: if exp { "join row from newly supported format track (DFF/TAK/TTA)".into() } else { "extra join row in Rust DB".into() },
        });
    }

    push_table_summary(tables, diffs, start, table, go_set.len(), rust_set.len());
    Ok(())
}

fn compare_library(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    has_dff: bool,
    diffs: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    let start = diffs.len();
    let sql = "SELECT id, total_songs, total_albums, total_artists, total_folders,
                      total_files, total_missing_files, total_size, total_duration
               FROM library WHERE id = ?1";
    let key_fn = |r: &RowMap| r["id"].clone();
    let go_rows = query_rows_by_key(go_conn, sql, &[&lib_id], key_fn)?;
    let rust_rows = query_rows_by_key(rust_conn, sql, &[&lib_id], key_fn)?;

    if let (Some(g), Some(r)) = (go_rows.get(&lib_id.to_string()), rust_rows.get(&lib_id.to_string())) {
        for col in ["total_songs", "total_albums", "total_artists", "total_folders", "total_files", "total_missing_files", "total_size"] {
            if g[col] != r[col] {
                diffs.push(DiffEntry {
                    severity: if has_dff { Severity::Expected } else { Severity::ColumnDiff },
                    table: "library".into(),
                    row_key: lib_id.to_string(),
                    column: col.into(),
                    go_value: g[col].clone(),
                    rust_value: r[col].clone(),
                    reason: if has_dff {
                        "library totals differ due to newly supported formats (DFF/TAK/TTA) or rejected corrupt files".into()
                    } else {
                        "library aggregate stat mismatch".into()
                    },
                });
            }
        }
        compare_float_col(
            diffs,
            "library",
            &lib_id.to_string(),
            "total_duration",
            &g["total_duration"],
            &r["total_duration"],
            if has_dff { f64::INFINITY } else { 0.5 },
            if has_dff {
                "total_duration differs due to newly supported formats (DFF/TAK/TTA) or rejected corrupt files"
            } else {
                "sum of per-track duration rounding deltas"
            },
        );
    }

    push_table_summary(tables, diffs, start, "library", go_rows.len(), rust_rows.len());
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn compare_float_col(diffs: &mut Vec<DiffEntry>, table: &str, row_key: &str, col: &str, go_s: &str, rust_s: &str, tol: f64, tol_reason: &str) {
    if go_s == rust_s {
        return;
    }
    let g_opt = go_s.parse::<f64>().ok();
    let r_opt = rust_s.parse::<f64>().ok();
    match (g_opt, r_opt) {
        (Some(gv), Some(rv)) => {
            let delta = (gv - rv).abs();
            if delta < 1e-6 {
                return;
            }
            let sev = if delta <= tol { Severity::Expected } else { Severity::ColumnDiff };
            diffs.push(DiffEntry {
                severity: sev,
                table: table.into(),
                row_key: row_key.into(),
                column: col.into(),
                go_value: go_s.into(),
                rust_value: rust_s.into(),
                reason: if sev == Severity::Expected { tol_reason.into() } else { format!("float delta {delta:.4}") },
            });
        }
        _ => {
            diffs.push(DiffEntry {
                severity: Severity::ColumnDiff,
                table: table.into(),
                row_key: row_key.into(),
                column: col.into(),
                go_value: go_s.into(),
                rust_value: rust_s.into(),
                reason: "null/non-null float mismatch".into(),
            });
        }
    }
}

fn word_set_eq(a: &str, b: &str) -> bool {
    let sa: BTreeSet<&str> = a.split_whitespace().collect();
    let sb: BTreeSet<&str> = b.split_whitespace().collect();
    sa == sb
}

fn json_string_set_eq(a: &str, b: &str) -> bool {
    let parse = |s: &str| -> Option<BTreeSet<String>> {
        let v: Value = serde_json::from_str(s).ok()?;
        let arr = v.as_array()?;
        Some(arr.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
    };
    match (parse(a), parse(b)) {
        (Some(sa), Some(sb)) => sa == sb,
        _ => a == b,
    }
}

fn semantic_json_eq(a: &str, b: &str) -> bool {
    match (serde_json::from_str::<Value>(a), serde_json::from_str::<Value>(b)) {
        (Ok(va), Ok(vb)) => va == vb,
        _ => a == b,
    }
}

fn json_tag_ids_differ(a: &str, b: &str) -> bool {
    // Only an ID_DIFF if the SAME (tag_name, tag_value) maps to a DIFFERENT tag ID hash.
    let extract_val_to_id = |s: &str| -> Option<HashMap<(String, String), String>> {
        let v: Value = serde_json::from_str(s).ok()?;
        let obj = v.as_object()?;
        let mut out = HashMap::new();
        for (k, arr) in obj {
            for e in arr.as_array()? {
                if let (Some(id), Some(val)) = (e.get("id").and_then(Value::as_str), e.get("value").and_then(Value::as_str)) {
                    out.insert((k.clone(), val.to_string()), id.to_string());
                }
            }
        }
        Some(out)
    };
    match (extract_val_to_id(a), extract_val_to_id(b)) {
        (Some(ma), Some(mb)) => ma.iter().any(|(k, id_a)| mb.get(k).is_some_and(|id_b| id_b != id_a)),
        _ => false,
    }
}

type NormalizedParticipants = BTreeMap<String, BTreeSet<(String, String, String)>>;

fn semantic_participants_eq(a: &str, b: &str) -> bool {
    let normalize = |s: &str| -> Option<NormalizedParticipants> {
        let v: Value = serde_json::from_str(s).ok()?;
        let obj = v.as_object()?;
        let mut out = BTreeMap::new();
        for (role, arr) in obj {
            let mut set = BTreeSet::new();
            for item in arr.as_array()? {
                let id = item.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                let name = item.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                let sub = item.get("subRole").and_then(Value::as_str).unwrap_or("").to_string();
                set.insert((id, name, sub));
            }
            out.insert(role.clone(), set);
        }
        Some(out)
    };
    match (normalize(a), normalize(b)) {
        (Some(na), Some(nb)) => na == nb,
        _ => a == b,
    }
}

fn semantic_lyrics_eq(a: &str, b: &str) -> bool {
    let normalize = |s: &str| -> Option<BTreeSet<String>> {
        let v: Value = serde_json::from_str(s).ok()?;
        let arr = v.as_array()?;
        let mut set = BTreeSet::new();
        for item in arr {
            set.insert(canonical_json(item));
        }
        Some(set)
    };
    match (normalize(a), normalize(b)) {
        (Some(na), Some(nb)) => na == nb,
        _ => a == b,
    }
}

fn canonical_json(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut sorted = Map::new();
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            for k in keys {
                sorted.insert(k.clone(), serde_json::from_str(&canonical_json(&m[k])).unwrap_or(m[k].clone()));
            }
            serde_json::to_string(&Value::Object(sorted)).unwrap_or_default()
        }
        Value::Array(arr) => {
            let items: Vec<String> = arr.iter().map(canonical_json).collect();
            format!("[{}]", items.join(","))
        }
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}
