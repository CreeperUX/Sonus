//! Table-by-table, row-by-row, column-by-column comparison engine between a frozen Go Navidrome
//! SQLite DB (read-only) and the Rust scanner's temporary SQLite DB.
//!
//! Every difference is one of:
//! - `IdDiff`: a deterministic Option A ID differs (`folder.id`/`parent_id`, `media_file.pid`/`album_id`/
//!   `artist_id`/`album_artist_id`/`folder_id`, `album.id`/`album_artist_id`/`folder_ids`, `artist.id`,
//!   `tag.id`, join-table rows).
//! - `Fatal`: a row exists on one side only, or a key is duplicated.
//! - `ColumnDiff`: any other value differs. There are no tolerances: durations, bit rates and bit depths
//!   must be what Go wrote.
//! - `Expected`: the difference matches one entry of [`ALLOW_LIST`] (a table, a column and a cause), and
//!   the cause's condition was checked for that row. Nothing else is ever expected.
//!
//! The exit code is strict by default: anything but `Expected` fails ([`ExitPolicy::Strict`]).
//! [`ExitPolicy::Lenient`] (`--lenient`) is the step-1 behaviour: only IDs and rows fail. A file whose reading
//! panicked fails the run under both.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::tempdb::{GOVIEW_ALBUM_TABLE, ScanStats, folder_row_key};
use super::walk::FormatPolicy;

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

/// Why a difference may be expected. Each cause is checked against the row before it is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Cause {
    /// The row exists only because of files Go never imports (`.dff`; `.tak`/`.tta` with `--with-tak-tta`).
    NewFormatRow,
    /// An aggregate of a row Go also has grows by what the new-format files add; the same aggregate
    /// computed without them equals Go's value exactly.
    NewFormatAggregate,
    /// `media_file.codec`: Go's row is `""` (written before the `codec` column existed and never rescanned),
    /// Rust's is a codec TagLib writes (`MP3`, `AAC`, `ALAC`, `WMA*`, `MPC*`) for a file of that format. Checked
    /// per row by [`stale_codec_applies`]; accepted only with `--allow-stale-codec`.
    StaleCodec,
    /// The file has no birth time on disk: Go wrote the time of its own scan there, which no later scan
    /// can reproduce. Checked per row by [`media_birth_time_cause`].
    BirthTimeUnknown,
    /// The file on disk was born after Go first stored its row (it replaced the file Go read, e.g. a tag
    /// editor rewrote it through a temporary file and a rename): Go never updates `birth_time` or
    /// `created_at` after the first insert (`selectUpdateColumns`), so its row keeps the old file's.
    ReplacedSinceImport,
    /// `album.created_at` of an album spread over several folders: Go keeps the value from whichever of those
    /// folders it stored first, and its folder workers run concurrently; Go's value is the oldest birth time
    /// of the album's tracks in one of its folders.
    FolderOrder,
}

impl Cause {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NewFormatRow => "new-format-row",
            Self::NewFormatAggregate => "new-format-aggregate",
            Self::StaleCodec => "stale-codec",
            Self::BirthTimeUnknown => "birth-time-unknown",
            Self::ReplacedSinceImport => "replaced-since-import",
            Self::FolderOrder => "folder-order",
        }
    }
}

/// One allowed (table, column, cause).
#[derive(Debug, Clone, Copy)]
pub struct AllowRule {
    pub table: &'static str,
    pub column: &'static str,
    pub cause: Cause,
    pub why: &'static str,
}

const NEW_ROW: &str = "only exists because of files Go never imports (DFF, owner decision 2026-11-29; TAK/TTA only with --with-tak-tta)";
const NEW_AGG: &str = "aggregate grows by what new-format files add; the same aggregate without them equals Go's value";

/// The complete list of differences `scan-compare` accepts. Everything else fails the run (strict).
/// For the owner to review (`docs/scanner.md` §7, decision 9).
pub const ALLOW_LIST: &[AllowRule] = &[
    AllowRule { table: "media_file", column: "<row>", cause: Cause::NewFormatRow, why: NEW_ROW },
    AllowRule { table: "media_file_artists", column: "<link>", cause: Cause::NewFormatRow, why: NEW_ROW },
    AllowRule { table: "media_file_tags", column: "<link>", cause: Cause::NewFormatRow, why: NEW_ROW },
    AllowRule { table: "album", column: "<row>", cause: Cause::NewFormatRow, why: NEW_ROW },
    AllowRule { table: "album_artists", column: "<link>", cause: Cause::NewFormatRow, why: NEW_ROW },
    AllowRule { table: "album_tags", column: "<link>", cause: Cause::NewFormatRow, why: NEW_ROW },
    AllowRule { table: "artist", column: "<row>", cause: Cause::NewFormatRow, why: NEW_ROW },
    AllowRule { table: "library_artist", column: "<row>", cause: Cause::NewFormatRow, why: NEW_ROW },
    AllowRule { table: "tag/library_tag", column: "<row>", cause: Cause::NewFormatRow, why: NEW_ROW },
    AllowRule { table: "folder", column: "<row>", cause: Cause::NewFormatRow, why: NEW_ROW },
    AllowRule { table: "folder", column: "num_audio_files", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "folder", column: "hash", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "album", column: "song_count", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "album", column: "duration", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "album", column: "size", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "album", column: "discs", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "album", column: "folder_ids", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "album", column: "min_year", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "album", column: "max_year", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "album", column: "min_original_year", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "album", column: "max_original_year", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "album", column: "created_at", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "album", column: "updated_at", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "library_artist", column: "stats", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "tag/library_tag", column: "album_count", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "tag/library_tag", column: "media_file_count", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "library", column: "total_songs", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "library", column: "total_albums", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "library", column: "total_artists", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "library", column: "total_folders", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "library", column: "total_files", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "library", column: "total_size", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule { table: "library", column: "total_duration", cause: Cause::NewFormatAggregate, why: NEW_AGG },
    AllowRule {
        table: "media_file",
        column: "codec",
        cause: Cause::StaleCodec,
        why: "only with --allow-stale-codec: Go's row was inserted, and its file last changed, before Go's database gained the codec column, and was never rescanned; Go's scan of the file now writes Rust's value",
    },
    AllowRule {
        table: "media_file",
        column: "birth_time",
        cause: Cause::BirthTimeUnknown,
        why: "no birth time on disk; Go wrote its scan time (within minutes of the row's created_at)",
    },
    AllowRule {
        table: "media_file",
        column: "birth_time",
        cause: Cause::ReplacedSinceImport,
        why: "the file was born after Go first stored the row; Go never updates birth_time after the first insert",
    },
    AllowRule {
        table: "album",
        column: "created_at",
        cause: Cause::BirthTimeUnknown,
        why: "Go's value is the birth time Go stored for one of the album's folders, where a track has no birth time on disk",
    },
    AllowRule {
        table: "album",
        column: "created_at",
        cause: Cause::ReplacedSinceImport,
        why: "Go's value is the birth time Go stored for one of the album's folders, where a track was replaced since",
    },
    AllowRule {
        table: "album",
        column: "created_at",
        cause: Cause::FolderOrder,
        why: "an album in several folders: Go keeps the created_at of the folder it stored first (its folder workers run concurrently)",
    },
];

/// Whether `(table, column, cause)` is on [`ALLOW_LIST`].
pub fn is_allowed(table: &str, column: &str, cause: Cause) -> bool {
    ALLOW_LIST.iter().any(|r| r.table == table && r.column == column && r.cause == cause)
}

/// Options of a comparison.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompareOptions {
    /// `--allow-stale-codec`: accept [`Cause::StaleCodec`] after its per-row check. Off by default until the
    /// owner decides the allow-list (`docs/scanner.md` §7, decision 9).
    pub allow_stale_codec: bool,
}

/// The goose version of the migration that added `media_file.codec`
/// (`db/migrations/20260307175815_add_codec_and_update_transcodings.go`).
pub const CODEC_MIGRATION_VERSION: i64 = 20_260_307_175_815;

/// How far apart Go's `birth_time` and `created_at` of a file without a birth time may be: Go wrote
/// `time.Now()` into the first when it read the file and into the second when it stored the row.
pub const UNKNOWN_BIRTH_SLACK_SECONDS: i64 = 10 * 60;

/// [`Cause::StaleCodec`]'s per-row check. Go's codec is empty, Rust's is one TagLib writes for the suffix, and
/// Go inserted the row (`created_at`) and last saw the file change (`updated_at`, its mtime) before its database
/// gained the codec column (`codec_migration`, `goose_db_version.tstamp`, UTC): no scan since has re-read it.
/// Without a migration time, or with a time that does not parse, it never applies.
pub fn stale_codec_applies(
    go_codec: &str,
    go_created_at: &str,
    go_updated_at: &str,
    rust_suffix: &str,
    rust_codec: &str,
    codec_migration: Option<&str>,
) -> bool {
    let Some(migrated) = codec_migration.and_then(crate::gotime::parse) else { return false };
    go_codec.is_empty()
        && taglib_codec_for(rust_suffix, rust_codec)
        && [go_created_at, go_updated_at].iter().all(|t| crate::gotime::parse(t).is_some_and(|t| t < migrated))
}

/// Whether Go's last scan (`property` `LastScanType` and `LastScanStartTime`) was a full scan that began after the
/// codec migration. A full scan re-reads every file whatever its time (`scanner/phase_1_folders.go`,
/// `|| p.state.fullScan`), so an empty codec left after it is TagLib's own (`docs/scanner.md` §2.3, cause B). A full
/// scan whose start does not parse counts too: nothing shows it came first.
pub fn full_scan_since_migration(last_scan_type: Option<&str>, last_scan_start: Option<&str>, codec_migration: Option<&str>) -> bool {
    let Some(migrated) = codec_migration.and_then(crate::gotime::parse) else { return false };
    last_scan_type.is_some_and(|t| t.starts_with("full")) && last_scan_start.and_then(crate::gotime::parse).is_none_or(|started| started > migrated)
}

/// Go folders where an old track (inserted and last changed before the codec migration) has a codec anyway: Go
/// re-read that folder after the migration, so an empty codec there is TagLib's own. `rows` are
/// `(folder_id, codec, created_at, updated_at)`.
pub fn folders_reread_since_migration<'a>(rows: impl IntoIterator<Item = (&'a str, &'a str, &'a str, &'a str)>, codec_migration: &str) -> BTreeSet<String> {
    let Some(migrated) = crate::gotime::parse(codec_migration) else { return BTreeSet::new() };
    let old = |t: &str| crate::gotime::parse(t).is_some_and(|t| t < migrated);
    rows.into_iter().filter(|(_, codec, created, updated)| !codec.is_empty() && old(created) && old(updated)).map(|(folder, ..)| folder.to_string()).collect()
}

/// The cause of a `media_file.birth_time` difference, if one applies.
/// - The file has no birth time on disk (`unknown_on_disk`): Go's value must be its scan time, so within
///   [`UNKNOWN_BIRTH_SLACK_SECONDS`] of Go's `created_at` → [`Cause::BirthTimeUnknown`].
/// - Otherwise the file must have been born after Go stored the row and after Go's own `birth_time` →
///   [`Cause::ReplacedSinceImport`].
pub fn media_birth_time_cause(go_birth: &str, go_created_at: &str, rust_birth: &str, unknown_on_disk: bool) -> Option<Cause> {
    let parse = crate::gotime::parse;
    let (go_birth, go_created) = (parse(go_birth)?, parse(go_created_at)?);
    if unknown_on_disk {
        return ((go_birth - go_created).num_seconds().abs() <= UNKNOWN_BIRTH_SLACK_SECONDS).then_some(Cause::BirthTimeUnknown);
    }
    let rust_birth = parse(rust_birth)?;
    (go_birth < rust_birth && go_created < rust_birth).then_some(Cause::ReplacedSinceImport)
}

/// The cause of an `album.created_at` difference, if one applies. Go's value must be the oldest birth time Go
/// stored for the album's tracks in one of its folders (`go_folder_min`, by folder ID). For such a folder:
/// - Rust computes the same value for it, and the album has tracks in several folders → [`Cause::FolderOrder`]
///   (Go kept the folder it stored first);
/// - else a track of the album in that folder has a `birth_time` cause (`folder_causes`) → that cause.
pub fn album_created_at_cause(
    go_created: &str,
    go_folder_min: &BTreeMap<String, String>,
    rust_folder_min: &BTreeMap<String, String>,
    folder_causes: &BTreeMap<String, Cause>,
) -> Option<Cause> {
    let same = |a: &str, b: &str| a == b || matches!((crate::gotime::parse(a), crate::gotime::parse(b)), (Some(x), Some(y)) if x == y);
    go_folder_min.iter().filter(|(_, min)| same(min, go_created)).find_map(|(folder, _)| {
        if go_folder_min.len() > 1 && rust_folder_min.get(folder).is_some_and(|r| same(r, go_created)) {
            Some(Cause::FolderOrder)
        } else {
            folder_causes.get(folder).copied()
        }
    })
}

/// How differences turn into the exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitPolicy {
    /// Default: anything not on the allow-list fails.
    Strict,
    /// `--lenient`: only ID differences and missing/extra/duplicate rows fail.
    Lenient,
}

#[derive(Debug, Clone)]
pub struct DiffEntry {
    pub severity: Severity,
    pub cause: Option<Cause>,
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
    pub options: CompareOptions,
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

    /// Whether the run passes under `policy`. A file whose reading panicked (a parser bug) fails either way,
    /// even when Go has no row for it.
    pub fn passes(&self, policy: ExitPolicy) -> bool {
        self.stats.panicked_files == 0 && self.is_id_clean() && (policy == ExitPolicy::Lenient || self.total_column_diffs() == 0)
    }

    /// How many track birth times were accepted as replaced since Go's import: a cause that excuses a newer birth
    /// time, so a scanner that read birth times too new would show here first.
    pub fn birth_times_replaced(&self) -> usize {
        self.diffs.iter().filter(|d| d.table == "media_file" && d.cause == Some(Cause::ReplacedSinceImport)).count()
    }

    /// Allow-list entries that matched, with counts.
    pub fn expected_by_rule(&self) -> BTreeMap<(String, String, Cause), usize> {
        let mut out = BTreeMap::new();
        for d in self.diffs.iter().filter(|d| d.severity == Severity::Expected) {
            if let Some(c) = d.cause {
                *out.entry((d.table.clone(), d.column.clone(), c)).or_insert(0) += 1;
            }
        }
        out
    }

    pub fn to_json(&self, policy: ExitPolicy) -> Value {
        let mut by_col: BTreeMap<String, usize> = BTreeMap::new();
        for d in &self.diffs {
            *by_col.entry(format!("{}.{} [{}]", d.table, d.column, d.severity.as_str())).or_insert(0) += 1;
        }
        json!({
            "ok": self.passes(policy),
            "exit_policy": match policy { ExitPolicy::Strict => "strict", ExitPolicy::Lenient => "lenient" },
            "summary": {
                "library_id": self.stats.library_id,
                "folder_id_style": format!("{:?}", self.stats.folder_id_style),
                "with_tak_tta": self.stats.policy.with_tak_tta,
                "go_formats_only": self.stats.policy.go_formats_only,
                "go_reads_dff": self.stats.policy.go_reads_dff,
                "allow_stale_codec": self.options.allow_stale_codec,
                "folders_scanned": self.stats.folders_scanned,
                "files_discovered": self.stats.files_discovered,
                "tracks_imported": self.stats.tracks_imported,
                "tracks_failed": self.stats.tracks_failed,
                "tracks_panicked": self.stats.panicked_files,
                "birth_times_replaced_since_import": self.birth_times_replaced(),
                "not_imported": self.stats.not_imported.len(),
                "albums_created": self.stats.albums_created,
                "artists_created": self.stats.artists_created,
                "tags_created": self.stats.tags_created,
                "skipped_symlinks": self.stats.skipped_symlinks,
                "non_utf8_names": self.stats.non_utf8_names,
                "purged_empty_folders": self.stats.purged_empty_folders,
                "birth_time_unknown": self.stats.birth_time_unknown.len(),
                "audio_files_by_extension": self.stats.audio_by_ext,
                "other_files_by_extension": self.stats.other_by_ext,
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
            "allow_list": ALLOW_LIST.iter().map(|r| json!({"table": r.table, "column": r.column, "cause": r.cause.as_str(), "why": r.why})).collect::<Vec<_>>(),
            "expected_by_rule": self.expected_by_rule().iter().map(|((t, c, cause), n)| json!({"table": t, "column": c, "cause": cause.as_str(), "count": n})).collect::<Vec<_>>(),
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
            "not_imported_files": self.stats.not_imported,
            "warnings": self.stats.warnings,
            "diffs": self.diffs.iter().map(|d| json!({
                "severity": d.severity.as_str(),
                "cause": d.cause.map(Cause::as_str),
                "table": d.table,
                "row": d.row_key,
                "column": d.column,
                "go": d.go_value,
                "rust": d.rust_value,
                "reason": d.reason,
            })).collect::<Vec<_>>(),
        })
    }

    pub fn format_text(&self, max_diffs: usize, policy: ExitPolicy) -> String {
        let mut out = String::new();
        out.push_str("=== Sonus Rust Scanner vs Go Navidrome DB Comparison ===\n");
        out.push_str(&format!(
            "Library ID: {} | Folder ID style: {:?} | formats: {}\n",
            self.stats.library_id,
            self.stats.folder_id_style,
            if self.stats.policy.go_formats_only {
                "Go's only"
            } else if self.stats.policy.with_tak_tta {
                "Go's + DFF + TAK/TTA"
            } else {
                "Go's + DFF"
            }
        ));
        out.push_str(&format!(
            "Scanned: {} folders, {} audio files discovered, {} imported, {} failed, {} counted but not imported (as Go), {} skipped symlinks, {} names not valid Unicode\n",
            self.stats.folders_scanned,
            self.stats.files_discovered,
            self.stats.tracks_imported,
            self.stats.tracks_failed,
            self.stats.not_imported.len(),
            self.stats.skipped_symlinks,
            self.stats.non_utf8_names
        ));
        if self.stats.panicked_files > 0 {
            out.push_str(&format!("PANICKED: reading {} file(s) panicked (listed below); the run fails\n", self.stats.panicked_files));
        }
        let by_ext = |m: &BTreeMap<String, usize>| {
            if m.is_empty() {
                "none".to_string()
            } else {
                m.iter().map(|(e, n)| format!("{}={n}", if e.is_empty() { "(none)" } else { e })).collect::<Vec<_>>().join(", ")
            }
        };
        out.push_str(&format!("Audio files by extension: {}\n", by_ext(&self.stats.audio_by_ext)));
        out.push_str(&format!("Other files (not audio, image or playlist) by extension: {}\n", by_ext(&self.stats.other_by_ext)));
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
        let replaced = self.birth_times_replaced();
        out.push_str(&format!(
            "VERDICT ({}): {}{}\n",
            if policy == ExitPolicy::Strict { "strict" } else { "lenient" },
            if self.passes(policy) {
                "PASS (no differences beyond the allow-list)"
            } else if self.stats.panicked_files > 0 {
                "FAIL (reading a file panicked)"
            } else if self.is_id_clean() {
                "FAIL (column differences)"
            } else {
                "FAIL (ID or row differences)"
            },
            if replaced > 0 { format!("; {replaced} birth times accepted as replaced since import") } else { String::new() }
        ));

        let expected = self.expected_by_rule();
        if !expected.is_empty() {
            out.push_str("\n--- Allow-listed (EXPECTED) differences, by rule ---\n");
            for ((tbl, col, cause), cnt) in &expected {
                out.push_str(&format!("  {tbl}.{col} [{}] ({cnt}x)\n", cause.as_str()));
            }
        }

        if !self.diffs.is_empty() {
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
                    "  [{}{}] {}.{} @ {} | go={} | rust={} ({})\n",
                    d.severity.as_str(),
                    d.cause.map(|c| format!(":{}", c.as_str())).unwrap_or_default(),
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
            out.push_str("\n--- Files whose tags could not be read ---\n");
            for (p, err) in &self.stats.failed_files {
                out.push_str(&format!("  {p}: {err}\n"));
            }
        }
        if !self.stats.not_imported.is_empty() {
            out.push_str("\n--- Audio files counted but not imported (as Go does) ---\n");
            for p in &self.stats.not_imported {
                out.push_str(&format!("  {p}\n"));
            }
        }
        if !self.stats.warnings.is_empty() {
            out.push_str("\n--- Walk warnings ---\n");
            for w in &self.stats.warnings {
                out.push_str(&format!("  {w}\n"));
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

/// Rows keyed by `key_fn`, plus every key that occurs more than once (a duplicate is reported, never
/// silently replaced by the later row).
fn query_rows_by_key(
    conn: &Connection,
    sql: &str,
    params: &[&dyn rusqlite::ToSql],
    key_fn: impl Fn(&RowMap) -> String,
) -> Result<(BTreeMap<String, RowMap>, Vec<String>), String> {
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
    let mut dups = Vec::new();
    for r in rows {
        let map = r.map_err(|e| e.to_string())?;
        let key = key_fn(&map);
        match out.entry(key) {
            std::collections::btree_map::Entry::Occupied(e) => dups.push(e.key().clone()),
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(map);
            }
        }
    }
    Ok((out, dups))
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

/// Collects differences for one table.
struct Diffs<'a> {
    out: &'a mut Vec<DiffEntry>,
    table: &'static str,
}

impl Diffs<'_> {
    fn push(&mut self, severity: Severity, row: &str, column: &str, go: &str, rust: &str, reason: impl Into<String>) {
        self.out.push(DiffEntry {
            severity,
            cause: None,
            table: self.table.into(),
            row_key: row.into(),
            column: column.into(),
            go_value: go.into(),
            rust_value: rust.into(),
            reason: reason.into(),
        });
    }

    /// An allow-listed difference: `Expected` only when `(table, column, cause)` is on [`ALLOW_LIST`].
    fn expected(&mut self, cause: Cause, row: &str, column: &str, go: &str, rust: &str, reason: impl Into<String>) {
        let allowed = is_allowed(self.table, column, cause);
        self.out.push(DiffEntry {
            severity: if allowed { Severity::Expected } else { Severity::ColumnDiff },
            cause: allowed.then_some(cause),
            table: self.table.into(),
            row_key: row.into(),
            column: column.into(),
            go_value: go.into(),
            rust_value: rust.into(),
            reason: reason.into(),
        });
    }

    fn duplicates(&mut self, side: &str, dups: &[String]) {
        for k in dups {
            self.push(
                Severity::Fatal,
                k,
                "<row>",
                if side == "Go" { "<DUPLICATE>" } else { "" },
                if side == "Go" { "" } else { "<DUPLICATE>" },
                format!("key occurs more than once in the {side} DB"),
            );
        }
    }
}

/// What the new-format files (Go never imports them) touch, worked out from the Rust DB.
#[derive(Default)]
struct NewFormatCtx {
    /// Lowercase suffixes treated as new formats.
    suffixes: BTreeSet<String>,
    track_paths: BTreeSet<String>,
    /// Albums whose every track is a new-format track.
    only_albums: BTreeSet<String>,
    /// Albums with both kinds of tracks (their Go view is in `sonus_goview_album`).
    shared_albums: BTreeSet<String>,
    only_artists: BTreeSet<String>,
    shared_artists: BTreeSet<String>,
    only_tags: BTreeSet<String>,
    shared_tags: BTreeSet<String>,
}

impl NewFormatCtx {
    fn suffix_list(&self) -> String {
        if self.suffixes.is_empty() { "''".to_string() } else { self.suffixes.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>().join(",") }
    }
}

fn collect_new_format(rust_conn: &Connection, lib_id: i32, policy: FormatPolicy) -> Result<NewFormatCtx, String> {
    let mut ctx = NewFormatCtx::default();
    for ext in ["dff", "tak", "tta"] {
        if policy.imports_ext(ext) && policy.is_new_format_ext(ext) {
            ctx.suffixes.insert(ext.into());
        }
    }
    let is_new = |suffix: &str| ctx.suffixes.contains(&suffix.to_ascii_lowercase());

    let mut album_kinds: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    let mut artist_kinds: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    let mut tag_kinds: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    let mut paths = BTreeSet::new();
    let mark = |m: &mut BTreeMap<String, (bool, bool)>, id: String, new: bool| {
        let e = m.entry(id).or_insert((false, false));
        if new {
            e.0 = true;
        } else {
            e.1 = true;
        }
    };
    {
        let mut stmt = rust_conn.prepare("SELECT path, album_id, suffix FROM media_file WHERE library_id = ?1 AND missing = 0").map_err(|e| e.to_string())?;
        for r in
            stmt.query_map([lib_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))).map_err(|e| e.to_string())?
        {
            let (p, aid, suffix) = r.map_err(|e| e.to_string())?;
            let new = is_new(&suffix);
            if new {
                paths.insert(p);
            }
            mark(&mut album_kinds, aid, new);
        }
    }
    {
        let mut stmt = rust_conn
            .prepare("SELECT mf.suffix, mfa.artist_id FROM media_file_artists mfa JOIN media_file mf ON mf.id = mfa.media_file_id WHERE mf.library_id = ?1")
            .map_err(|e| e.to_string())?;
        for r in stmt.query_map([lib_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))).map_err(|e| e.to_string())? {
            let (suffix, aid) = r.map_err(|e| e.to_string())?;
            mark(&mut artist_kinds, aid, is_new(&suffix));
        }
    }
    {
        let mut stmt = rust_conn
            .prepare(
                "SELECT mf.suffix, jt.value FROM media_file mf, json_tree(mf.tags, '$') jt WHERE mf.library_id = ?1 AND jt.atom IS NOT NULL AND jt.key = 'id'",
            )
            .map_err(|e| e.to_string())?;
        for r in stmt.query_map([lib_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))).map_err(|e| e.to_string())? {
            let (suffix, tid) = r.map_err(|e| e.to_string())?;
            mark(&mut tag_kinds, tid, is_new(&suffix));
        }
    }
    ctx.track_paths = paths;
    for (id, (new, old)) in album_kinds {
        match (new, old) {
            (true, false) => ctx.only_albums.insert(id),
            (true, true) => ctx.shared_albums.insert(id),
            _ => false,
        };
    }
    for (id, (new, old)) in artist_kinds {
        match (new, old) {
            (true, false) => ctx.only_artists.insert(id),
            (true, true) => ctx.shared_artists.insert(id),
            _ => false,
        };
    }
    for (id, (new, old)) in tag_kinds {
        match (new, old) {
            (true, false) => ctx.only_tags.insert(id),
            (true, true) => ctx.shared_tags.insert(id),
            _ => false,
        };
    }
    Ok(ctx)
}

/// Runs the complete table-by-table, row-by-row, column-by-column comparison.
pub fn compare_databases(go_conn: &Connection, rust_conn: &Connection, stats: ScanStats, options: CompareOptions) -> Result<CompareReport, String> {
    let lib_id = stats.library_id;
    let mut diffs = Vec::<DiffEntry>::new();
    let mut tables = Vec::<TableSummary>::new();
    let nf = collect_new_format(rust_conn, lib_id, stats.policy)?;

    compare_folder(go_conn, rust_conn, lib_id, &stats, &mut diffs, &mut tables)?;
    compare_media_file(go_conn, rust_conn, lib_id, &Rules { stats: &stats, nf: &nf, options }, &mut diffs, &mut tables)?;
    compare_album(go_conn, rust_conn, lib_id, &stats, &nf, &mut diffs, &mut tables)?;
    compare_artist(go_conn, rust_conn, lib_id, &nf, &mut diffs, &mut tables)?;
    compare_library_artist(go_conn, rust_conn, lib_id, &nf, &mut diffs, &mut tables)?;
    compare_tags(go_conn, rust_conn, lib_id, &nf, &mut diffs, &mut tables)?;
    compare_join_tables(go_conn, rust_conn, lib_id, &nf, &mut diffs, &mut tables)?;
    compare_library(go_conn, rust_conn, lib_id, &stats, &nf, &mut diffs, &mut tables)?;

    Ok(CompareReport { stats, options, tables, diffs })
}

/// A value of Go's `property` table.
fn go_property(go_conn: &Connection, id: &str) -> Option<String> {
    go_conn.query_row("SELECT value FROM property WHERE id = ?1", [id], |r| r.get_ref(0).map(value_to_string)).ok()
}

/// When Go's database applied the codec migration (`goose_db_version.tstamp`), if it did.
fn codec_migration_time(go_conn: &Connection) -> Option<String> {
    go_conn
        .query_row("SELECT tstamp FROM goose_db_version WHERE version_id = ?1 AND is_applied = 1 ORDER BY id LIMIT 1", [CODEC_MIGRATION_VERSION], |r| {
            r.get_ref(0).map(value_to_string)
        })
        .ok()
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

fn compare_folder(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    stats: &ScanStats,
    out: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    let start = out.len();
    let sql = "SELECT id, path, name, parent_id, num_audio_files, num_playlists, image_files, missing, hash
               FROM folder WHERE library_id = ?1 AND missing = 0";
    let key_fn = |r: &RowMap| folder_row_key(&r["path"], &r["name"]);
    let (go_rows, go_dups) = query_rows_by_key(go_conn, sql, &[&lib_id], key_fn)?;
    let (rust_rows, rust_dups) = query_rows_by_key(rust_conn, sql, &[&lib_id], key_fn)?;
    let mut d = Diffs { out, table: "folder" };
    d.duplicates("Go", &go_dups);
    d.duplicates("Rust", &rust_dups);

    let all_keys: BTreeSet<&String> = go_rows.keys().chain(rust_rows.keys()).collect();
    for key in all_keys {
        let goview = stats.goview_folders.get(key.as_str());
        match (go_rows.get(key), rust_rows.get(key)) {
            (Some(g), Some(r)) => {
                for id_col in ["id", "parent_id"] {
                    if g[id_col] != r[id_col] {
                        d.push(Severity::IdDiff, key, id_col, &g[id_col], &r[id_col], "folder deterministic ID mismatch");
                    }
                }
                if g["num_audio_files"] != r["num_audio_files"] {
                    if goview.is_some_and(|gv| gv.num_audio_files.to_string() == g["num_audio_files"]) {
                        d.expected(
                            Cause::NewFormatAggregate,
                            key,
                            "num_audio_files",
                            &g["num_audio_files"],
                            &r["num_audio_files"],
                            "Rust also counts the folder's new-format files; without them the count is Go's",
                        );
                    } else {
                        d.push(Severity::ColumnDiff, key, "num_audio_files", &g["num_audio_files"], &r["num_audio_files"], "audio file count mismatch");
                    }
                }
                if g["hash"] != r["hash"] {
                    if goview.is_some_and(|gv| gv.hash == g["hash"]) {
                        d.expected(
                            Cause::NewFormatAggregate,
                            key,
                            "hash",
                            &g["hash"],
                            &r["hash"],
                            "the hash lists the new-format files; without them it is Go's",
                        );
                    } else {
                        d.push(
                            Severity::ColumnDiff,
                            key,
                            "hash",
                            &g["hash"],
                            &r["hash"],
                            "folder hash mismatch (Go would re-import the whole folder on its next scan)",
                        );
                    }
                }
                if g["num_playlists"] != r["num_playlists"] {
                    d.push(Severity::ColumnDiff, key, "num_playlists", &g["num_playlists"], &r["num_playlists"], "playlist count mismatch");
                }
                if !json_string_set_eq(&g["image_files"], &r["image_files"]) {
                    d.push(Severity::ColumnDiff, key, "image_files", &g["image_files"], &r["image_files"], "image file list mismatch");
                }
            }
            (Some(g), None) => d.push(Severity::Fatal, key, "<row>", &g["id"], "<MISSING>", "folder present in Go DB but missing in Rust scan"),
            (None, Some(r)) => {
                // Go's garbage collector deletes a folder with nothing it counts that is nobody's parent:
                // a folder holding only new-format files.
                let go_would_purge =
                    goview.is_some_and(|gv| gv.num_audio_files == 0) && r["num_playlists"] == "0" && json_string_set_eq(&r["image_files"], "[]");
                if go_would_purge {
                    d.expected(Cause::NewFormatRow, key, "<row>", "<MISSING>", &r["id"], "a folder holding only new-format files (Go deletes it as empty)");
                } else {
                    d.push(Severity::Fatal, key, "<row>", "<MISSING>", &r["id"], "folder present only in Rust scan");
                }
            }
            (None, None) => {}
        }
    }

    push_table_summary(tables, out, start, "folder", go_rows.len(), rust_rows.len());
    Ok(())
}

const MEDIA_FILE_SQL: &str = "SELECT path, pid, album_id, artist_id, album_artist_id, folder_id,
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
                      search_participants, search_normalized, codec, bpm, bit_depth,
                      updated_at, birth_time, created_at
               FROM media_file WHERE library_id = ?1 AND missing = 0";

/// Codecs TagLib (go-taglib's `extract_codec`) writes, by suffix.
fn taglib_codec_for(suffix: &str, codec: &str) -> bool {
    match suffix {
        "mp3" | "mp2" | "mp1" => matches!(codec, "MP1" | "MP2" | "MP3"),
        "m4a" | "m4b" | "mp4" | "alac" => matches!(codec, "AAC" | "ALAC"),
        "aac" => codec == "AAC",
        "wma" => matches!(codec, "WMA1" | "WMA2" | "WMA9Pro" | "WMA9Lossless"),
        "mpc" => matches!(codec, "MPC7" | "MPC8"),
        _ => false,
    }
}

/// What a table's comparison checks its causes against.
struct Rules<'a> {
    stats: &'a ScanStats,
    nf: &'a NewFormatCtx,
    options: CompareOptions,
}

fn compare_media_file(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    rules: &Rules<'_>,
    out: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    let Rules { stats, nf, options } = *rules;
    let start = out.len();
    let codec_migration = codec_migration_time(go_conn);
    let key_fn = |r: &RowMap| r["path"].clone();
    let (go_rows, go_dups) = query_rows_by_key(go_conn, MEDIA_FILE_SQL, &[&lib_id], key_fn)?;
    let (rust_rows, rust_dups) = query_rows_by_key(rust_conn, MEDIA_FILE_SQL, &[&lib_id], key_fn)?;
    // What refutes StaleCodec for a row (a later full scan, or a folder Go re-read).
    let full_scan_since = full_scan_since_migration(
        go_property(go_conn, "LastScanType").as_deref(),
        go_property(go_conn, "LastScanStartTime").as_deref(),
        codec_migration.as_deref(),
    );
    let reread_folders = codec_migration.as_deref().map_or_else(BTreeSet::new, |m| {
        folders_reread_since_migration(
            go_rows.values().map(|g| (g["folder_id"].as_str(), g["codec"].as_str(), g["created_at"].as_str(), g["updated_at"].as_str())),
            m,
        )
    });
    let mut d = Diffs { out, table: "media_file" };
    d.duplicates("Go", &go_dups);
    d.duplicates("Rust", &rust_dups);
    let failed: BTreeMap<&str, &str> = stats.failed_files.iter().map(|(p, e)| (p.as_str(), e.as_str())).collect();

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
        "bit_rate",
        "bit_depth",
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
        "updated_at",
    ];
    const FLOAT_COLS: &[&str] = &["duration", "rg_album_gain", "rg_album_peak", "rg_track_gain", "rg_track_peak"];

    let all_keys: BTreeSet<&String> = go_rows.keys().chain(rust_rows.keys()).collect();
    for path in all_keys {
        match (go_rows.get(path), rust_rows.get(path)) {
            (Some(g), Some(r)) => {
                for &col in ID_COLS {
                    if g[col] != r[col] {
                        d.push(Severity::IdDiff, path, col, &g[col], &r[col], "deterministic ID mismatch");
                    }
                }
                for &col in EXACT_COLS {
                    if g[col] != r[col] {
                        d.push(Severity::ColumnDiff, path, col, &g[col], &r[col], "value mismatch");
                    }
                }
                for &col in FLOAT_COLS {
                    if !float_eq(&g[col], &r[col]) {
                        d.push(Severity::ColumnDiff, path, col, &g[col], &r[col], "value mismatch");
                    }
                }
                if g["codec"] != r["codec"] {
                    let stale = stale_codec_applies(&g["codec"], &g["created_at"], &g["updated_at"], &r["suffix"], &r["codec"], codec_migration.as_deref());
                    let refuted = if !stale {
                        None
                    } else if full_scan_since {
                        Some("Go's last scan was full and began after the codec migration: it re-read this file, so the empty codec is TagLib's")
                    } else if reread_folders.contains(&g["folder_id"]) {
                        Some("Go re-read this folder after the codec migration (an older track in it has a codec), so the empty codec is TagLib's")
                    } else {
                        None
                    };
                    if let Some(why) = refuted {
                        d.push(Severity::ColumnDiff, path, "codec", &g["codec"], &r["codec"], why);
                    } else if stale && options.allow_stale_codec {
                        d.expected(Cause::StaleCodec, path, "codec", &g["codec"], &r["codec"], "Go's row predates the codec column and was never rescanned");
                    } else if stale {
                        d.push(
                            Severity::ColumnDiff,
                            path,
                            "codec",
                            &g["codec"],
                            &r["codec"],
                            "Go's row predates the codec column (--allow-stale-codec accepts this, pending the owner's decision)",
                        );
                    } else {
                        d.push(Severity::ColumnDiff, path, "codec", &g["codec"], &r["codec"], "codec mismatch");
                    }
                }
                if g["birth_time"] != r["birth_time"] {
                    match media_birth_time_cause(&g["birth_time"], &g["created_at"], &r["birth_time"], stats.birth_time_unknown.contains(path.as_str())) {
                        Some(Cause::BirthTimeUnknown) => d.expected(
                            Cause::BirthTimeUnknown,
                            path,
                            "birth_time",
                            &g["birth_time"],
                            &r["birth_time"],
                            "no birth time on disk; Go's is its scan time",
                        ),
                        Some(cause) => {
                            d.expected(cause, path, "birth_time", &g["birth_time"], &r["birth_time"], "the file was born after Go first stored the row")
                        }
                        None => d.push(Severity::ColumnDiff, path, "birth_time", &g["birth_time"], &r["birth_time"], "value mismatch"),
                    }
                }
                // search_participants: compare as whitespace-separated word set (Go map order is random)
                if !word_set_eq(&g["search_participants"], &r["search_participants"]) {
                    d.push(
                        Severity::ColumnDiff,
                        path,
                        "search_participants",
                        &g["search_participants"],
                        &r["search_participants"],
                        "participant search words mismatch",
                    );
                }
                if !semantic_json_eq(&g["tags"], &r["tags"]) {
                    let sev = if json_tag_ids_differ(&g["tags"], &r["tags"]) { Severity::IdDiff } else { Severity::ColumnDiff };
                    d.push(sev, path, "tags", &g["tags"], &r["tags"], "tags JSON mismatch");
                }
                if !track_participants_eq(&g["participants"], &r["participants"]) {
                    d.push(
                        Severity::ColumnDiff,
                        path,
                        "participants",
                        &g["participants"],
                        &r["participants"],
                        "participants JSON mismatch (order counts, except performers)",
                    );
                }
                if !semantic_lyrics_eq(&g["lyrics"], &r["lyrics"]) {
                    d.push(Severity::ColumnDiff, path, "lyrics", &g["lyrics"], &r["lyrics"], "lyrics JSON mismatch");
                }
            }
            (Some(g), None) => {
                let why = match failed.get(path.as_str()) {
                    Some(e) => format!("track exists in Go DB; Rust could not read it: {e}"),
                    None => "track exists in Go DB but missing in Rust scan".to_string(),
                };
                d.push(Severity::Fatal, path, "<row>", &g["pid"], "<MISSING>", why);
            }
            (None, Some(r)) => {
                if nf.track_paths.contains(path.as_str()) {
                    d.expected(Cause::NewFormatRow, path, "<row>", "<NOT_IMPORTED_BY_GO>", &r["pid"], format!("a .{} track", r["suffix"]));
                } else {
                    d.push(Severity::Fatal, path, "<row>", "<MISSING>", &r["pid"], "track only in Rust scan");
                }
            }
            (None, None) => {}
        }
    }

    push_table_summary(tables, out, start, "media_file", go_rows.len(), rust_rows.len());
    Ok(())
}

const ALBUM_COLS: &str = "id, name, embed_art_path, album_artist, album_artist_id,
                      min_year, max_year, compilation, song_count, duration, genre, full_text, size,
                      date, min_original_year, max_original_year, original_date, release_date,
                      order_album_name, order_album_artist_name, sort_album_name, sort_album_artist_name,
                      catalog_num, comment, mbz_album_id, mbz_album_artist_id, mbz_album_type,
                      mbz_album_comment, mbz_release_group_id, discs, tags, participants, folder_ids,
                      explicit_status, search_participants, search_normalized, rg_album_gain, rg_album_peak,
                      created_at, updated_at";

/// Album columns the new-format tracks of a shared album may change (the rest must stay Go's).
const ALBUM_AGGREGATES: &[&str] =
    &["song_count", "duration", "size", "discs", "folder_ids", "min_year", "max_year", "min_original_year", "max_original_year", "created_at", "updated_at"];

/// Compares two album rows column by column; returns the columns that differ.
fn album_row_diffs(g: &RowMap, r: &RowMap) -> Vec<&'static str> {
    const EXACT: &[&str] = &[
        "name",
        "embed_art_path",
        "album_artist",
        "album_artist_id",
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
        "created_at",
        "updated_at",
    ];
    let mut out: Vec<&'static str> = EXACT.iter().copied().filter(|c| g[*c] != r[*c]).collect();
    if !json_string_set_eq(&g["folder_ids"], &r["folder_ids"]) {
        out.push("folder_ids");
    }
    if !semantic_json_eq(&g["discs"], &r["discs"]) {
        out.push("discs");
    }
    if !semantic_json_eq(&g["tags"], &r["tags"]) {
        out.push("tags");
    }
    if !semantic_participants_eq(&g["participants"], &r["participants"]) {
        out.push("participants");
    }
    if !word_set_eq(&g["search_participants"], &r["search_participants"]) {
        out.push("search_participants");
    }
    for c in ["duration", "rg_album_gain", "rg_album_peak"] {
        if !float_eq(&g[c], &r[c]) {
            out.push(c);
        }
    }
    out
}

fn compare_album(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    stats: &ScanStats,
    nf: &NewFormatCtx,
    out: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    let start = out.len();
    let sql = format!("SELECT {ALBUM_COLS} FROM album WHERE library_id = ?1 AND missing = 0");
    let key_fn = |r: &RowMap| r["id"].clone();
    let (go_rows, go_dups) = query_rows_by_key(go_conn, &sql, &[&lib_id], key_fn)?;
    let (rust_rows, rust_dups) = query_rows_by_key(rust_conn, &sql, &[&lib_id], key_fn)?;
    let (goview_rows, _) = query_rows_by_key(rust_conn, &format!("SELECT {ALBUM_COLS} FROM {GOVIEW_ALBUM_TABLE} WHERE library_id = ?1"), &[&lib_id], key_fn)?;
    let mut d = Diffs { out, table: "album" };
    d.duplicates("Go", &go_dups);
    d.duplicates("Rust", &rust_dups);

    // For every album, the oldest birth time of its tracks in each of its folders, as Rust computes it and as Go
    // stored it (Go's created_at is one of the latter), and the folders where a track's birth_time differs for
    // a checked reason (no birth time on disk, replaced since Go stored it).
    type ByAlbum = BTreeMap<String, BTreeMap<String, String>>;
    // (path, album_id, folder_id, birth_time, created_at)
    type BirthRow = (String, String, String, String, String);
    let read_births = |conn: &Connection| -> Result<Vec<BirthRow>, String> {
        let mut stmt = conn
            .prepare("SELECT path, album_id, folder_id, birth_time, created_at FROM media_file WHERE library_id = ?1 AND missing = 0")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([lib_id], |row| {
                let text = |i: usize| row.get_ref(i).map(value_to_string);
                Ok((text(0)?, text(1)?, text(2)?, text(3)?, text(4)?))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    };
    let fold_min = |rows: &[BirthRow], skip: &dyn Fn(&str) -> bool| -> ByAlbum {
        let mut out = ByAlbum::new();
        for (p, aid, fid, birth, _) in rows {
            if skip(p) {
                continue;
            }
            let slot = out.entry(aid.clone()).or_default().entry(fid.clone()).or_insert_with(|| birth.clone());
            if gotime_before(birth, slot) {
                *slot = birth.clone();
            }
        }
        out
    };
    let rust_births = read_births(rust_conn)?;
    let go_births = read_births(go_conn)?;
    let rust_folder_min = fold_min(&rust_births, &|p| nf.track_paths.contains(p));
    let go_folder_min = fold_min(&go_births, &|_| false);
    let rust_birth_by_path: HashMap<&str, &str> = rust_births.iter().map(|(p, _, _, b, _)| (p.as_str(), b.as_str())).collect();
    let mut folder_causes: BTreeMap<String, BTreeMap<String, Cause>> = BTreeMap::new();
    for (p, aid, fid, go_birth, go_created) in &go_births {
        let Some(rust_birth) = rust_birth_by_path.get(p.as_str()) else { continue };
        if go_birth == rust_birth {
            continue;
        }
        if let Some(cause) = media_birth_time_cause(go_birth, go_created, rust_birth, stats.birth_time_unknown.contains(p)) {
            let slot = folder_causes.entry(aid.clone()).or_default().entry(fid.clone()).or_insert(cause);
            if cause == Cause::BirthTimeUnknown {
                *slot = cause;
            }
        }
    }
    let empty_mins = BTreeMap::new();
    let empty_causes = BTreeMap::new();

    let all_keys: BTreeSet<&String> = go_rows.keys().chain(rust_rows.keys()).collect();
    for id in all_keys {
        match (go_rows.get(id), rust_rows.get(id)) {
            (Some(g), Some(r)) => {
                let row = format!("{id} ({})", g["name"]);
                // A shared album: Go's row must equal the Go view exactly; the real row may then differ from
                // the Go view only in aggregate columns.
                let goview = if nf.shared_albums.contains(id.as_str()) { goview_rows.get(id) } else { None };
                let reference = goview.unwrap_or(r);
                for col in album_row_diffs(g, reference) {
                    let sev = match col {
                        "album_artist_id" | "folder_ids" => Severity::IdDiff,
                        _ => Severity::ColumnDiff,
                    };
                    let created_cause = (col == "created_at")
                        .then(|| {
                            album_created_at_cause(
                                &g[col],
                                go_folder_min.get(id.as_str()).unwrap_or(&empty_mins),
                                rust_folder_min.get(id.as_str()).unwrap_or(&empty_mins),
                                folder_causes.get(id.as_str()).unwrap_or(&empty_causes),
                            )
                        })
                        .flatten();
                    if let Some(cause) = created_cause {
                        let why = match cause {
                            Cause::FolderOrder => "Go's is the oldest birth time of the album's tracks in another of its folders",
                            Cause::BirthTimeUnknown => "Go's is the birth time it stored for a folder where a track has no birth time on disk",
                            _ => "Go's is the birth time it stored for a folder where a track was replaced since",
                        };
                        d.expected(cause, &row, col, &g[col], &reference[col], why);
                    } else {
                        d.push(
                            sev,
                            &row,
                            col,
                            &g[col],
                            &reference[col],
                            if goview.is_some() { "value mismatch (Go view, new-format tracks left out)" } else { "value mismatch" },
                        );
                    }
                }
                if let Some(gv) = goview {
                    for col in album_row_diffs(gv, r) {
                        if ALBUM_AGGREGATES.contains(&col) {
                            d.expected(Cause::NewFormatAggregate, &row, col, &g[col], &r[col], "grows by the album's new-format tracks");
                        } else {
                            d.push(Severity::ColumnDiff, &row, col, &g[col], &r[col], "the album's new-format tracks change a column that is not an aggregate");
                        }
                    }
                }
            }
            (Some(g), None) => {
                d.push(Severity::IdDiff, &format!("{id} ({})", g["name"]), "<row>", id, "<MISSING>", "album ID exists in Go DB but missing in Rust DB")
            }
            (None, Some(r)) => {
                let row = format!("{id} ({})", r["name"]);
                if nf.only_albums.contains(id.as_str()) {
                    d.expected(Cause::NewFormatRow, &row, "<row>", "<MISSING>", id, "an album of new-format tracks only");
                } else {
                    d.push(Severity::IdDiff, &row, "<row>", "<MISSING>", id, "album ID exists in Rust DB but not in Go DB");
                }
            }
            (None, None) => {}
        }
    }

    push_table_summary(tables, out, start, "album", go_rows.len(), rust_rows.len());
    Ok(())
}

fn compare_artist(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    nf: &NewFormatCtx,
    out: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    let start = out.len();
    let sql = "SELECT a.id, a.name, a.full_text, a.order_artist_name, a.sort_artist_name,
                      a.mbz_artist_id, a.search_normalized
               FROM artist a
               JOIN library_artist la ON la.artist_id = a.id
               WHERE la.library_id = ?1 AND a.missing = 0";
    let key_fn = |r: &RowMap| r["id"].clone();
    let (go_rows, go_dups) = query_rows_by_key(go_conn, sql, &[&lib_id], key_fn)?;
    let (rust_rows, rust_dups) = query_rows_by_key(rust_conn, sql, &[&lib_id], key_fn)?;
    let mut d = Diffs { out, table: "artist" };
    d.duplicates("Go", &go_dups);
    d.duplicates("Rust", &rust_dups);

    let all_keys: BTreeSet<&String> = go_rows.keys().chain(rust_rows.keys()).collect();
    for id in all_keys {
        match (go_rows.get(id), rust_rows.get(id)) {
            (Some(g), Some(r)) => {
                for col in ["name", "full_text", "order_artist_name", "sort_artist_name", "mbz_artist_id", "search_normalized"] {
                    if g[col] != r[col] {
                        d.push(Severity::ColumnDiff, &format!("{id} ({})", g["name"]), col, &g[col], &r[col], "value mismatch");
                    }
                }
            }
            (Some(g), None) => {
                d.push(Severity::IdDiff, &format!("{id} ({})", g["name"]), "<row>", id, "<MISSING>", "artist ID exists in Go DB but missing in Rust DB")
            }
            (None, Some(r)) => {
                let row = format!("{id} ({})", r["name"]);
                if nf.only_artists.contains(id.as_str()) {
                    d.expected(Cause::NewFormatRow, &row, "<row>", "<MISSING>", id, "credited on new-format tracks only");
                } else {
                    d.push(Severity::IdDiff, &row, "<row>", "<MISSING>", id, "artist ID exists in Rust DB but not in Go DB");
                }
            }
            (None, None) => {}
        }
    }

    push_table_summary(tables, out, start, "artist", go_rows.len(), rust_rows.len());
    Ok(())
}

/// Navidrome's `RefreshStats` counters for `library_artist`, computed on the Rust DB, optionally leaving
/// out tracks with the given suffixes (the Go view).
fn artist_stats(conn: &Connection, lib_id: i32, exclude_suffixes: &str) -> Result<BTreeMap<String, String>, String> {
    let filter = format!("mf.library_id = {lib_id} AND lower(mf.suffix) NOT IN ({exclude_suffixes})");
    let sql = format!(
        "WITH artist_role_counters AS (
            SELECT mfa.artist_id, mfa.role, count(DISTINCT mf.album_id) AS album_count, count(DISTINCT mf.id) AS count, sum(mf.size) AS size
            FROM media_file_artists mfa JOIN media_file mf ON mfa.media_file_id = mf.id WHERE {filter}
            GROUP BY mfa.artist_id, mfa.role
        ),
        artist_total_counters AS (
            SELECT mfa.artist_id, 'total' AS role, count(DISTINCT mf.album_id) AS album_count, count(DISTINCT mf.id) AS count, sum(mf.size) AS size
            FROM media_file_artists mfa JOIN media_file mf ON mfa.media_file_id = mf.id WHERE {filter}
            GROUP BY mfa.artist_id
        ),
        artist_participant_counter AS (
            SELECT mfa.artist_id, 'maincredit' AS role, count(DISTINCT mf.album_id) AS album_count, count(DISTINCT mf.id) AS count, sum(mf.size) AS size
            FROM media_file_artists mfa JOIN media_file mf ON mfa.media_file_id = mf.id WHERE {filter} AND mfa.role IN ('albumartist', 'artist')
            GROUP BY mfa.artist_id
        ),
        combined AS (
            SELECT * FROM artist_role_counters UNION ALL SELECT * FROM artist_total_counters UNION ALL SELECT * FROM artist_participant_counter
        )
        SELECT artist_id, json_group_object(role, json_object('a', album_count, 'm', count, 's', size)) FROM combined GROUP BY artist_id"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| format!("artist stats: {e}"))?;
    let rows =
        stmt.query_map([], |r| Ok((r.get_ref(0).map(value_to_string)?, r.get_ref(1).map(value_to_string)?))).map_err(|e| format!("artist stats: {e}"))?;
    let mut out = BTreeMap::new();
    for r in rows {
        let (k, v) = r.map_err(|e| e.to_string())?;
        out.insert(k, v);
    }
    Ok(out)
}

fn compare_library_artist(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    nf: &NewFormatCtx,
    out: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    let start = out.len();
    let sql = "SELECT artist_id, stats FROM library_artist WHERE library_id = ?1";
    let key_fn = |r: &RowMap| r["artist_id"].clone();
    let (go_rows, go_dups) = query_rows_by_key(go_conn, sql, &[&lib_id], key_fn)?;
    let (rust_rows, rust_dups) = query_rows_by_key(rust_conn, sql, &[&lib_id], key_fn)?;
    let goview_stats = if nf.shared_artists.is_empty() { BTreeMap::new() } else { artist_stats(rust_conn, lib_id, &nf.suffix_list())? };
    let mut d = Diffs { out, table: "library_artist" };
    d.duplicates("Go", &go_dups);
    d.duplicates("Rust", &rust_dups);

    let all_keys: BTreeSet<&String> = go_rows.keys().chain(rust_rows.keys()).collect();
    for id in all_keys {
        match (go_rows.get(id), rust_rows.get(id)) {
            (Some(g), Some(r)) => {
                if !semantic_json_eq(&g["stats"], &r["stats"]) {
                    let goview_matches =
                        nf.shared_artists.contains(id.as_str()) && goview_stats.get(id.as_str()).is_some_and(|gv| semantic_json_eq(&g["stats"], gv));
                    if goview_matches {
                        d.expected(Cause::NewFormatAggregate, id, "stats", &g["stats"], &r["stats"], "counts grow by the artist's new-format tracks");
                    } else {
                        d.push(Severity::ColumnDiff, id, "stats", &g["stats"], &r["stats"], "artist stats JSON mismatch");
                    }
                }
            }
            (Some(_), None) => d.push(Severity::IdDiff, id, "<row>", id, "<MISSING>", "library_artist missing in Rust DB"),
            (None, Some(_)) => {
                if nf.only_artists.contains(id.as_str()) {
                    d.expected(Cause::NewFormatRow, id, "<row>", "<MISSING>", id, "credited on new-format tracks only");
                } else {
                    d.push(Severity::IdDiff, id, "<row>", "<MISSING>", id, "extra library_artist in Rust DB");
                }
            }
            (None, None) => {}
        }
    }

    push_table_summary(tables, out, start, "library_artist", go_rows.len(), rust_rows.len());
    Ok(())
}

/// Navidrome's `UpdateCounts` for genre tags on the Rust DB, leaving out tracks with the given suffixes (the
/// album count uses the Go view of shared albums).
fn tag_counts(conn: &Connection, lib_id: i32, exclude_suffixes: &str) -> Result<BTreeMap<String, (i64, i64)>, String> {
    let mut out: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    let mf_sql = format!(
        "SELECT jt.value, count(DISTINCT mf.id) FROM media_file mf JOIN json_tree(mf.tags, '$.genre') AS jt ON jt.atom IS NOT NULL AND jt.key = 'id'
         WHERE mf.library_id = {lib_id} AND lower(mf.suffix) NOT IN ({exclude_suffixes}) GROUP BY jt.value"
    );
    let al_sql = format!(
        "SELECT jt.value, count(DISTINCT al.id) FROM (
            SELECT id, tags FROM album WHERE library_id = {lib_id} AND id NOT IN (SELECT id FROM {GOVIEW_ALBUM_TABLE})
              AND id IN (SELECT album_id FROM media_file WHERE lower(suffix) NOT IN ({exclude_suffixes}))
            UNION ALL SELECT id, tags FROM {GOVIEW_ALBUM_TABLE} WHERE library_id = {lib_id}
         ) al JOIN json_tree(al.tags, '$.genre') AS jt ON jt.atom IS NOT NULL AND jt.key = 'id' GROUP BY jt.value"
    );
    for (sql, is_album) in [(mf_sql, false), (al_sql, true)] {
        let mut stmt = conn.prepare(&sql).map_err(|e| format!("tag counts: {e}"))?;
        let rows = stmt.query_map([], |r| Ok((r.get_ref(0).map(value_to_string)?, r.get::<_, i64>(1)?))).map_err(|e| format!("tag counts: {e}"))?;
        for r in rows {
            let (id, n) = r.map_err(|e| e.to_string())?;
            let e = out.entry(id).or_insert((0, 0));
            if is_album {
                e.0 = n;
            } else {
                e.1 = n;
            }
        }
    }
    Ok(out)
}

fn compare_tags(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    nf: &NewFormatCtx,
    out: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    let start = out.len();
    let sql = "SELECT t.id, t.tag_name, t.tag_value, lt.album_count, lt.media_file_count
               FROM tag t
               JOIN library_tag lt ON lt.tag_id = t.id
               WHERE lt.library_id = ?1";
    let key_fn = |r: &RowMap| r["id"].clone();
    let (go_rows, go_dups) = query_rows_by_key(go_conn, sql, &[&lib_id], key_fn)?;
    let (rust_rows, rust_dups) = query_rows_by_key(rust_conn, sql, &[&lib_id], key_fn)?;
    let goview_counts = if nf.shared_tags.is_empty() { BTreeMap::new() } else { tag_counts(rust_conn, lib_id, &nf.suffix_list())? };
    let mut d = Diffs { out, table: "tag/library_tag" };
    d.duplicates("Go", &go_dups);
    d.duplicates("Rust", &rust_dups);

    let all_keys: BTreeSet<&String> = go_rows.keys().chain(rust_rows.keys()).collect();
    for id in all_keys {
        match (go_rows.get(id), rust_rows.get(id)) {
            (Some(g), Some(r)) => {
                let row = format!("{id} ({}={})", g["tag_name"], g["tag_value"]);
                for col in ["tag_name", "tag_value", "album_count", "media_file_count"] {
                    if g[col] == r[col] {
                        continue;
                    }
                    let gv = goview_counts.get(id.as_str()).map(|(a, m)| if col == "album_count" { a.to_string() } else { m.to_string() });
                    let is_count = matches!(col, "album_count" | "media_file_count");
                    if is_count && nf.shared_tags.contains(id.as_str()) && gv.as_deref() == Some(g[col].as_str()) {
                        d.expected(Cause::NewFormatAggregate, &row, col, &g[col], &r[col], "counts grow by new-format tracks");
                    } else {
                        d.push(Severity::ColumnDiff, &row, col, &g[col], &r[col], "tag column mismatch");
                    }
                }
            }
            (Some(g), None) => d.push(
                Severity::IdDiff,
                &format!("{id} ({}={})", g["tag_name"], g["tag_value"]),
                "<row>",
                id,
                "<MISSING>",
                "tag ID exists in Go DB but missing in Rust DB",
            ),
            (None, Some(r)) => {
                let row = format!("{id} ({}={})", r["tag_name"], r["tag_value"]);
                if nf.only_tags.contains(id.as_str()) {
                    d.expected(Cause::NewFormatRow, &row, "<row>", "<MISSING>", id, "a tag of new-format tracks only");
                } else {
                    d.push(Severity::IdDiff, &row, "<row>", "<MISSING>", id, "extra tag ID in Rust DB");
                }
            }
            (None, None) => {}
        }
    }

    push_table_summary(tables, out, start, "tag/library_tag", go_rows.len(), rust_rows.len());
    Ok(())
}

fn compare_join_tables(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    nf: &NewFormatCtx,
    out: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    let path_of = |key: &str| key.split('|').next().unwrap_or("").to_string();
    compare_set_table(
        go_conn,
        rust_conn,
        "media_file_artists",
        "SELECT mf.path || '|' || mfa.artist_id || '|' || mfa.role || '|' || mfa.sub_role
         FROM media_file_artists mfa
         JOIN media_file mf ON mf.id = mfa.media_file_id
         WHERE mf.library_id = ?1 AND mf.missing = 0",
        lib_id,
        |key| nf.track_paths.contains(&path_of(key)),
        out,
        tables,
    )?;
    compare_set_table(
        go_conn,
        rust_conn,
        "album_artists",
        "SELECT aa.album_id || '|' || aa.artist_id || '|' || aa.role || '|' || aa.sub_role
         FROM album_artists aa
         JOIN album al ON al.id = aa.album_id
         WHERE al.library_id = ?1 AND al.missing = 0",
        lib_id,
        |key| nf.only_albums.contains(&path_of(key)),
        out,
        tables,
    )?;
    compare_set_table(
        go_conn,
        rust_conn,
        "media_file_tags",
        "SELECT mf.path || '|' || mft.tag_id
         FROM media_file_tags mft
         JOIN media_file mf ON mf.id = mft.media_file_id
         WHERE mf.library_id = ?1 AND mf.missing = 0",
        lib_id,
        |key| nf.track_paths.contains(&path_of(key)),
        out,
        tables,
    )?;
    compare_set_table(
        go_conn,
        rust_conn,
        "album_tags",
        "SELECT at.album_id || '|' || at.tag_id
         FROM album_tags at
         JOIN album al ON al.id = at.album_id
         WHERE al.library_id = ?1 AND al.missing = 0",
        lib_id,
        |key| nf.only_albums.contains(&path_of(key)),
        out,
        tables,
    )?;
    Ok(())
}

/// Set comparison of join rows. A row only in Rust is expected only when `is_new_format_row` says it belongs
/// to a new-format track or an album of new-format tracks only; nothing only in Go is ever expected.
#[allow(clippy::too_many_arguments)]
fn compare_set_table(
    go_conn: &Connection,
    rust_conn: &Connection,
    table: &'static str,
    sql: &str,
    lib_id: i32,
    is_new_format_row: impl Fn(&str) -> bool,
    out: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    let start = out.len();
    let fetch = |conn: &Connection| -> Result<(BTreeSet<String>, Vec<String>), String> {
        let mut stmt = conn.prepare(sql).map_err(|e| format!("prepare {table}: {e}"))?;
        // Go stores Linux file names as their bytes, which need not be UTF-8: read them lossily, never fail.
        let rows = stmt.query_map([lib_id], |r| r.get_ref(0).map(value_to_string)).map_err(|e| format!("query {table}: {e}"))?;
        let mut set = BTreeSet::new();
        let mut dups = Vec::new();
        for r in rows {
            let k = r.map_err(|e| e.to_string())?;
            if !set.insert(k.clone()) {
                dups.push(k);
            }
        }
        Ok((set, dups))
    };
    let (go_set, go_dups) = fetch(go_conn)?;
    let (rust_set, rust_dups) = fetch(rust_conn)?;
    let mut d = Diffs { out, table };
    d.duplicates("Go", &go_dups);
    d.duplicates("Rust", &rust_dups);

    for k in go_set.difference(&rust_set) {
        d.push(Severity::IdDiff, k, "<link>", "present", "<MISSING>", "join row present in Go DB but missing in Rust DB");
    }
    for k in rust_set.difference(&go_set) {
        if is_new_format_row(k) {
            d.expected(Cause::NewFormatRow, k, "<link>", "<MISSING>", "present", "join row of a new-format track or album");
        } else {
            d.push(Severity::IdDiff, k, "<link>", "<MISSING>", "present", "extra join row in Rust DB");
        }
    }

    push_table_summary(tables, out, start, table, go_set.len(), rust_set.len());
    Ok(())
}

/// The library's totals as Go computes them, on the Rust DB with the new-format files left out.
fn goview_library_totals(rust_conn: &Connection, lib_id: i32, stats: &ScanStats, nf: &NewFormatCtx) -> Result<BTreeMap<&'static str, String>, String> {
    let ex = nf.suffix_list();
    let one = |sql: String| -> Result<String, String> {
        rust_conn.query_row(&sql, [], |r| r.get_ref(0).map(value_to_string)).map_err(|e| format!("library totals: {e}"))
    };
    let go_albums = format!(
        "SELECT id, size, duration FROM album WHERE library_id = {lib_id} AND missing = 0 AND id NOT IN (SELECT id FROM {GOVIEW_ALBUM_TABLE})
           AND id IN (SELECT album_id FROM media_file WHERE lower(suffix) NOT IN ({ex}))
         UNION ALL SELECT id, size, duration FROM {GOVIEW_ALBUM_TABLE} WHERE library_id = {lib_id}"
    );
    let mut out = BTreeMap::new();
    out.insert("total_songs", one(format!("SELECT count(*) FROM media_file WHERE library_id = {lib_id} AND missing = 0 AND lower(suffix) NOT IN ({ex})"))?);
    out.insert("total_albums", one(format!("SELECT count(*) FROM ({go_albums})"))?);
    out.insert(
        "total_artists",
        one(format!(
            "SELECT count(DISTINCT mfa.artist_id) FROM media_file_artists mfa JOIN media_file mf ON mf.id = mfa.media_file_id
             WHERE mf.library_id = {lib_id} AND lower(mf.suffix) NOT IN ({ex})"
        ))?,
    );
    out.insert("total_size", one(format!("SELECT ifnull(sum(size), 0) FROM ({go_albums})"))?);
    out.insert("total_duration", one(format!("SELECT ifnull(sum(duration), 0.0) FROM ({go_albums})"))?);
    // Folders and files: the Rust rows with each folder's Go-view audio count; folders Go deletes as empty
    // (only new-format files) drop out.
    let mut stmt = rust_conn
        .prepare("SELECT path, name, num_audio_files, num_playlists, json_array_length(image_files) FROM folder WHERE library_id = ?1 AND missing = 0")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([lib_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?)))
        .map_err(|e| e.to_string())?;
    let (mut folders, mut files) = (0i64, 0i64);
    for r in rows {
        let (path, name, audio, playlists, images) = r.map_err(|e| e.to_string())?;
        let audio = stats.goview_folders.get(&folder_row_key(&path, &name)).map_or(audio, |gv| i64::from(gv.num_audio_files));
        if audio > 0 {
            folders += 1;
        }
        files += audio + playlists + images;
    }
    out.insert("total_folders", folders.to_string());
    out.insert("total_files", files.to_string());
    Ok(out)
}

fn compare_library(
    go_conn: &Connection,
    rust_conn: &Connection,
    lib_id: i32,
    stats: &ScanStats,
    nf: &NewFormatCtx,
    out: &mut Vec<DiffEntry>,
    tables: &mut Vec<TableSummary>,
) -> Result<(), String> {
    let start = out.len();
    let sql = "SELECT id, total_songs, total_albums, total_artists, total_folders,
                      total_files, total_missing_files, total_size, total_duration
               FROM library WHERE id = ?1";
    let key_fn = |r: &RowMap| r["id"].clone();
    let (go_rows, _) = query_rows_by_key(go_conn, sql, &[&lib_id], key_fn)?;
    let (rust_rows, _) = query_rows_by_key(rust_conn, sql, &[&lib_id], key_fn)?;
    let has_new = !nf.track_paths.is_empty() || !stats.goview_folders.is_empty();
    let goview = if has_new { goview_library_totals(rust_conn, lib_id, stats, nf)? } else { BTreeMap::new() };
    let mut d = Diffs { out, table: "library" };

    if let (Some(g), Some(r)) = (go_rows.get(&lib_id.to_string()), rust_rows.get(&lib_id.to_string())) {
        let row = lib_id.to_string();
        for col in ["total_songs", "total_albums", "total_artists", "total_folders", "total_files", "total_missing_files", "total_size", "total_duration"] {
            let same = if col == "total_duration" { float_eq(&g[col], &r[col]) } else { g[col] == r[col] };
            if same {
                continue;
            }
            let goview_same = goview.get(col).is_some_and(|gv| if col == "total_duration" { float_eq(&g[col], gv) } else { &g[col] == gv });
            if goview_same {
                d.expected(Cause::NewFormatAggregate, &row, col, &g[col], &r[col], "totals grow by the new-format files");
            } else {
                d.push(Severity::ColumnDiff, &row, col, &g[col], &r[col], "library aggregate stat mismatch");
            }
        }
    }

    push_table_summary(tables, out, start, "library", go_rows.len(), rust_rows.len());
    Ok(())
}

/// Whether Go timestamp `a` is before `b` (both as Go writes them: `2006-01-02 15:04:05.999999999-07:00`).
fn gotime_before(a: &str, b: &str) -> bool {
    match (crate::gotime::parse(a), crate::gotime::parse(b)) {
        (Some(x), Some(y)) => x < y,
        _ => a < b,
    }
}

/// Two REAL (or NULL) column values are equal, allowing only for how a float prints (`3` vs `3.0`).
fn float_eq(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(x), Ok(y)) => (x - y).abs() < 1e-9 * x.abs().max(1.0),
        _ => false,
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

/// A track's participants: Go writes each role's list in tag order, so order counts, except for `performer`,
/// whose entries Go builds from a map (no order). An album's participants merge its tracks' in an order that
/// depends on Go's concurrency, and compare as sets ([`semantic_participants_eq`]).
fn track_participants_eq(a: &str, b: &str) -> bool {
    type Ordered = BTreeMap<String, Vec<(String, String, String)>>;
    let normalize = |s: &str| -> Option<Ordered> {
        let v: Value = serde_json::from_str(s).ok()?;
        let field = |item: &Value, k: &str| item.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let mut out = BTreeMap::new();
        for (role, arr) in v.as_object()? {
            let mut list: Vec<(String, String, String)> = arr.as_array()?.iter().map(|i| (field(i, "id"), field(i, "name"), field(i, "subRole"))).collect();
            if role == "performer" {
                list.sort();
            }
            out.insert(role.clone(), list);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_expected_cause_used_in_code_is_on_the_allow_list() {
        // The pairs `Diffs::expected` is called with in this file.
        for (t, c, cause) in [
            ("folder", "num_audio_files", Cause::NewFormatAggregate),
            ("folder", "hash", Cause::NewFormatAggregate),
            ("folder", "<row>", Cause::NewFormatRow),
            ("media_file", "codec", Cause::StaleCodec),
            ("media_file", "birth_time", Cause::BirthTimeUnknown),
            ("media_file", "birth_time", Cause::ReplacedSinceImport),
            ("album", "created_at", Cause::ReplacedSinceImport),
            ("album", "created_at", Cause::FolderOrder),
            ("media_file", "<row>", Cause::NewFormatRow),
            ("album", "created_at", Cause::BirthTimeUnknown),
            ("album", "<row>", Cause::NewFormatRow),
            ("artist", "<row>", Cause::NewFormatRow),
            ("library_artist", "<row>", Cause::NewFormatRow),
            ("library_artist", "stats", Cause::NewFormatAggregate),
            ("tag/library_tag", "<row>", Cause::NewFormatRow),
            ("tag/library_tag", "album_count", Cause::NewFormatAggregate),
            ("media_file_artists", "<link>", Cause::NewFormatRow),
            ("album_tags", "<link>", Cause::NewFormatRow),
            ("library", "total_duration", Cause::NewFormatAggregate),
        ] {
            assert!(is_allowed(t, c, cause), "{t}.{c} {cause:?}");
        }
        for col in ALBUM_AGGREGATES {
            assert!(is_allowed("album", col, Cause::NewFormatAggregate), "album.{col}");
        }
        // Nothing about titles, artists, participants, bit rates or durations of a track is ever expected.
        for col in ["title", "artist", "album_artist", "participants", "tags", "bit_rate", "bit_depth", "duration", "sample_rate", "has_cover_art"] {
            for cause in
                [Cause::NewFormatRow, Cause::NewFormatAggregate, Cause::StaleCodec, Cause::BirthTimeUnknown, Cause::ReplacedSinceImport, Cause::FolderOrder]
            {
                assert!(!is_allowed("media_file", col, cause), "media_file.{col} must never be allow-listed");
            }
        }
    }

    const MIGRATED: &str = "2026-03-10 08:00:00";

    #[test]
    fn stale_codec_needs_a_row_older_than_the_codec_migration() {
        let old = "2026-01-02 10:00:00.5+01:00";
        let new = "2026-03-11 10:00:00+01:00";
        assert!(stale_codec_applies("", old, old, "mp3", "MP3", Some(MIGRATED)));
        assert!(stale_codec_applies("", old, old, "m4a", "ALAC", Some(MIGRATED)));
        // Rejected: no migration recorded, or a time that does not parse.
        assert!(!stale_codec_applies("", old, old, "mp3", "MP3", None));
        assert!(!stale_codec_applies("", old, old, "mp3", "MP3", Some("yesterday")));
        assert!(!stale_codec_applies("", "", old, "mp3", "MP3", Some(MIGRATED)));
        // Rejected: inserted after the migration (Go's scan wrote the codec then), or the file changed after it.
        assert!(!stale_codec_applies("", new, old, "mp3", "MP3", Some(MIGRATED)));
        assert!(!stale_codec_applies("", old, new, "mp3", "MP3", Some(MIGRATED)));
        // Rejected: Go has a codec, or Rust's is not one TagLib writes for that suffix.
        assert!(!stale_codec_applies("MP2", old, old, "mp3", "MP3", Some(MIGRATED)));
        assert!(!stale_codec_applies("", old, old, "flac", "FLAC", Some(MIGRATED)));
        assert!(!stale_codec_applies("", old, old, "mp3", "AAC", Some(MIGRATED)));
        // The migration's UTC time against Go's local times: 08:30+01:00 is 07:30 UTC, before 08:00 UTC.
        assert!(stale_codec_applies("", "2026-03-10 08:30:00+01:00", old, "mp3", "MP3", Some(MIGRATED)));
        assert!(!stale_codec_applies("", "2026-03-10 09:30:00+01:00", old, "mp3", "MP3", Some(MIGRATED)));
    }

    #[test]
    fn a_full_scan_or_a_reread_folder_after_the_migration_refutes_stale_codec() {
        let before = "2026-03-01T10:00:00+01:00";
        let after = "2026-04-01T10:00:00+02:00";
        assert!(full_scan_since_migration(Some("full"), Some(after), Some(MIGRATED)));
        assert!(full_scan_since_migration(Some("full-selective"), Some(after), Some(MIGRATED)));
        assert!(full_scan_since_migration(Some("full"), Some("not a time"), Some(MIGRATED)), "an unreadable start is no proof it came first");
        assert!(!full_scan_since_migration(Some("full"), Some(before), Some(MIGRATED)));
        assert!(!full_scan_since_migration(Some("quick"), Some(after), Some(MIGRATED)));
        assert!(!full_scan_since_migration(None, None, Some(MIGRATED)));
        assert!(!full_scan_since_migration(Some("full"), Some(after), None));

        let old = "2026-01-02 10:00:00+01:00";
        let new = "2026-03-11 10:00:00+01:00";
        let rows = [
            ("f1", "MP3", old, old), // an old row with a codec: f1 was re-read
            ("f1", "", old, old),
            ("f2", "", old, old),
            ("f3", "MP3", new, new), // a new row with a codec says nothing
            ("f4", "MP3", old, new), // nor one whose file changed since
        ];
        let got = folders_reread_since_migration(rows, MIGRATED);
        assert_eq!(got.into_iter().collect::<Vec<_>>(), vec!["f1".to_string()]);
        assert!(folders_reread_since_migration(rows, "garbage").is_empty());
    }

    #[test]
    fn birth_time_causes_are_checked_per_row() {
        let created = "2026-05-01 12:00:00.123+02:00";
        // No birth time on disk: Go's must be its scan time, minutes from its created_at.
        assert_eq!(media_birth_time_cause("2026-05-01 11:58:00+02:00", created, "2026-11-30 09:00:00+01:00", true), Some(Cause::BirthTimeUnknown));
        assert_eq!(media_birth_time_cause("2026-05-01 12:09:59+02:00", created, "x", true), Some(Cause::BirthTimeUnknown));
        assert_eq!(media_birth_time_cause("2026-05-01 11:40:00+02:00", created, "x", true), None);
        assert_eq!(media_birth_time_cause("2019-01-01 00:00:00+01:00", created, "x", true), None);
        // Replaced: the file on disk was born after Go stored the row.
        assert_eq!(media_birth_time_cause("2020-01-01 00:00:00+01:00", created, "2026-06-01 00:00:00+02:00", false), Some(Cause::ReplacedSinceImport));
        // Not replaced: born before Go stored the row, or Go's birth time is the newer one.
        assert_eq!(media_birth_time_cause("2020-01-01 00:00:00+01:00", created, "2021-01-01 00:00:00+01:00", false), None);
        assert_eq!(media_birth_time_cause("2026-07-01 00:00:00+02:00", created, "2026-06-01 00:00:00+02:00", false), None);
        assert_eq!(media_birth_time_cause("garbage", created, "2026-06-01 00:00:00+02:00", false), None);
    }

    fn mins(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect()
    }

    #[test]
    fn album_created_at_is_one_of_gos_folder_minimums() {
        let (a, b) = ("2020-01-01 00:00:00+01:00", "2021-01-01 00:00:00+01:00");
        let none = BTreeMap::new();
        // FolderOrder: Go kept folder f2's minimum, which Rust computes too; the album has two folders.
        let go = mins(&[("f1", a), ("f2", b)]);
        assert_eq!(album_created_at_cause(b, &go, &go, &none), Some(Cause::FolderOrder));
        // Rejected: Go's value is no folder's minimum.
        assert_eq!(album_created_at_cause("2022-01-01 00:00:00+01:00", &go, &go, &none), None);
        // Rejected: a single folder can have no folder-order difference.
        let one = mins(&[("f1", b)]);
        assert_eq!(album_created_at_cause(b, &one, &mins(&[("f1", a)]), &none), None);
        // Rejected: Rust computes something else for the folder Go kept, and nothing explains it.
        assert_eq!(album_created_at_cause(b, &go, &mins(&[("f1", a), ("f2", a)]), &none), None);
        // BirthTimeUnknown / ReplacedSinceImport: Go's minimum for the folder holds a track with that cause.
        let causes: BTreeMap<String, Cause> = [("f1".to_string(), Cause::BirthTimeUnknown)].into_iter().collect();
        assert_eq!(album_created_at_cause(b, &one, &mins(&[("f1", a)]), &causes), Some(Cause::BirthTimeUnknown));
        let causes: BTreeMap<String, Cause> = [("f1".to_string(), Cause::ReplacedSinceImport)].into_iter().collect();
        assert_eq!(album_created_at_cause(b, &one, &mins(&[("f1", a)]), &causes), Some(Cause::ReplacedSinceImport));
        // ... but only for the folder whose minimum Go's value is.
        let causes: BTreeMap<String, Cause> = [("f9".to_string(), Cause::BirthTimeUnknown)].into_iter().collect();
        assert_eq!(album_created_at_cause(b, &one, &mins(&[("f1", a)]), &causes), None);
        // The same instant written with another offset is the same value.
        assert_eq!(album_created_at_cause("2020-12-31 23:00:00Z", &go, &go, &none), Some(Cause::FolderOrder));
    }

    #[test]
    fn track_participants_compare_in_order_except_performers() {
        let ab = r#"{"artist":[{"id":"1","name":"A"},{"id":"2","name":"B"}]}"#;
        let ba = r#"{"artist":[{"id":"2","name":"B"},{"id":"1","name":"A"}]}"#;
        assert!(track_participants_eq(ab, ab));
        assert!(!track_participants_eq(ab, ba));
        assert!(semantic_participants_eq(ab, ba), "albums still compare as sets");
        let p1 = r#"{"performer":[{"id":"1","name":"A","subRole":"guitar"},{"id":"2","name":"B","subRole":"bass"}]}"#;
        let p2 = r#"{"performer":[{"id":"2","name":"B","subRole":"bass"},{"id":"1","name":"A","subRole":"guitar"}]}"#;
        assert!(track_participants_eq(p1, p2));
        let p3 = r#"{"performer":[{"id":"2","name":"B","subRole":"drums"},{"id":"1","name":"A","subRole":"guitar"}]}"#;
        assert!(!track_participants_eq(p1, p3));
    }

    fn stats(panicked: usize) -> ScanStats {
        use std::time::Duration;
        ScanStats {
            library_id: 1,
            folder_id_style: crate::scanner::config::FolderIdStyle::Unix,
            folders_scanned: 0,
            files_discovered: panicked,
            tracks_imported: 0,
            tracks_failed: panicked,
            albums_created: 0,
            artists_created: 0,
            tags_created: 0,
            skipped_symlinks: 0,
            non_utf8_names: 0,
            purged_empty_folders: 0,
            not_imported: Vec::new(),
            birth_time_unknown: BTreeSet::new(),
            audio_by_ext: BTreeMap::new(),
            other_by_ext: BTreeMap::new(),
            goview_folders: BTreeMap::new(),
            policy: FormatPolicy::default(),
            walk_elapsed: Duration::ZERO,
            read_tags_elapsed: Duration::ZERO,
            persist_elapsed: Duration::ZERO,
            total_elapsed: Duration::ZERO,
            warnings: Vec::new(),
            failed_files: (0..panicked).map(|i| (format!("{i}.mp3"), format!("{}: boom", crate::scanner::tempdb::PANICKED))).collect(),
            panicked_files: panicked,
        }
    }

    #[test]
    fn a_panic_fails_the_run_under_either_policy() {
        let clean = CompareReport { stats: stats(0), options: CompareOptions::default(), tables: Vec::new(), diffs: Vec::new() };
        assert!(clean.passes(ExitPolicy::Strict) && clean.passes(ExitPolicy::Lenient));
        // Even with no row in Go's database to miss (a file Go never imported), a panic is never silent.
        let panicked = CompareReport { stats: stats(1), ..clean };
        assert!(!panicked.passes(ExitPolicy::Strict) && !panicked.passes(ExitPolicy::Lenient));
        assert!(panicked.format_text(10, ExitPolicy::Lenient).contains("FAIL (reading a file panicked)"));
        assert_eq!(panicked.to_json(ExitPolicy::Strict)["summary"]["tracks_panicked"], 1);

        // Birth times accepted as replaced since Go's import are counted on the verdict line and in the summary.
        let entry = |table: &str| DiffEntry {
            severity: Severity::Expected,
            cause: Some(Cause::ReplacedSinceImport),
            table: table.into(),
            row_key: "A/01.mp3".into(),
            column: "birth_time".into(),
            go_value: String::new(),
            rust_value: String::new(),
            reason: String::new(),
        };
        let replaced = CompareReport {
            stats: stats(0),
            options: CompareOptions::default(),
            tables: Vec::new(),
            diffs: vec![entry("media_file"), entry("media_file"), entry("album")],
        };
        assert_eq!(replaced.birth_times_replaced(), 2);
        assert!(
            replaced
                .format_text(10, ExitPolicy::Strict)
                .contains("PASS (no differences beyond the allow-list); 2 birth times accepted as replaced since import")
        );
        assert_eq!(replaced.to_json(ExitPolicy::Strict)["summary"]["birth_times_replaced_since_import"], 2);
    }

    #[test]
    fn floats_compare_exactly_up_to_formatting() {
        assert!(float_eq("3", "3.0"));
        assert!(float_eq("5.019999980926514", "5.019999980926514"));
        assert!(!float_eq("5.02", "5.03"));
        assert!(!float_eq("4.05", "4.04"));
        assert!(!float_eq("<NULL>", "0"));
    }
}
