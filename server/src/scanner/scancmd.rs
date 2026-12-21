//! The step 7b commands of `sonus-server` (`docs/scanner.md` §4.9):
//! - `scan-copy --from <navidrome.db> --to <new file>`: a marked copy to scan (`copydb::make_copy`);
//! - `scan --db <copy> --music <dir> --full [--go-reads-dff] [--config <toml>] [--threads <n>] [--json]`: Go's full scan
//!   written into that copy (`write::full_scan`), never into anything else (`copydb::open_for_scan`);
//! - `scan-compare-copies --source <db> --go <copy> --rust <copy>` (or `--before <db> --after <copy>`): two copies
//!   compared table by table (`dbcompare`).
//!
//! The production switch is not here: nothing in the server runs this scan (that is step 7e, off by default).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use rusqlite::OptionalExtension;
use serde_json::json;

use super::config::ScannerConfig;
use super::copydb::{make_copy, open_for_scan_with, take_folder_hashes_from_go};
use super::dbcompare::{Mode, compare_copies, render, to_json};
use super::write::{AnalyzeMarks, ScanOptions, ScanReport, scan};

pub const CMD_SCAN_COPY: &str = "scan-copy";
pub const CMD_SCAN: &str = "scan";
pub const CMD_SCAN_COMPARE_COPIES: &str = "scan-compare-copies";

pub fn is_command(arg: &OsString) -> bool {
    arg == CMD_SCAN_COPY || arg == CMD_SCAN || arg == CMD_SCAN_COMPARE_COPIES
}

/// Runs one of these commands: `Ok((stdout, exit code))` or `Err(message)` (exit code 2).
pub fn run(command: &OsString, args: Vec<OsString>, env: &dyn Fn(&str) -> Option<String>) -> Result<(String, u8), String> {
    if command == CMD_SCAN_COPY {
        run_copy(args)
    } else if command == CMD_SCAN {
        run_scan(args, env)
    } else {
        run_compare(args)
    }
}

pub(crate) fn value(args: &[OsString], i: &mut usize, flag: &str) -> Result<OsString, String> {
    *i += 1;
    args.get(*i).cloned().ok_or_else(|| format!("{flag} requires a value"))
}

const COPY_USAGE: &str = "Usage: sonus-server scan-copy --from <navidrome.db> --to <new file>\n\
    Copies the database (read-only, with SQLite's backup API) into a new file outside its folder, not named navidrome.db,\n\
    and marks the copy as one `sonus-server scan` may write into. The source is never written.";

fn run_copy(args: Vec<OsString>) -> Result<(String, u8), String> {
    let (mut from, mut to) = (None, None);
    let mut i = 0;
    while i < args.len() {
        match args[i].to_string_lossy().as_ref() {
            "--help" | "-h" => return Ok((COPY_USAGE.to_string(), 0)),
            "--from" => from = Some(PathBuf::from(value(&args, &mut i, "--from")?)),
            "--to" => to = Some(PathBuf::from(value(&args, &mut i, "--to")?)),
            other => return Err(format!("unknown argument: {other}\n\n{COPY_USAGE}")),
        }
        i += 1;
    }
    let from = from.ok_or_else(|| format!("missing --from\n\n{COPY_USAGE}"))?;
    let to = to.ok_or_else(|| format!("missing --to\n\n{COPY_USAGE}"))?;
    let info = make_copy(&from, &to)?;
    Ok((format!("copied {} to {} ({} bytes), marked for `sonus-server scan`", info.source.display(), info.copy.display(), info.bytes), 0))
}

const SCAN_USAGE: &str = "Usage: sonus-server scan --db <copy> --music <music-dir> [--full] [--target <folder>]... [options]\n\
    Writes a scan of <music-dir> into <copy>, exactly as the frozen Navidrome's `navidrome scan` writes it (steps 7b, 7c):\n\
    quick by default (folders whose hash changed, and in them files not stored, newer than their row, or missing),\n\
    full with --full, of the whole library or of the --target folders (a selective scan).\n\
    <copy> must be a copy made by `sonus-server scan-copy`, not open anywhere, not navidrome.db: the live database is\n\
    always refused. The music folder is only read.\n\
    Options:\n\
      --full              A full scan: every folder and file read again\n\
      --target <folder>   Scan only this folder and the ones below it (library-relative, or a path inside --music);\n\
                          repeatable; Go's `navidrome scan --target 1:<folder>`\n\
      --go-reads-dff      The Navidrome this database belongs to reads .dff (decision 7's mime_types.yaml overlay)\n\
      --config <toml>     Navidrome's config file (PID, tag and scanner settings); ND_* variables apply on top\n\
      --allow-other-music Scan --music although it is not the library's path in the database\n\
      --allow-pid-change  Scan with PID settings other than the ones the database records (Go then recomputes every id)\n\
      --threads <n>       Threads reading tags (default: CPU count)\n\
      --json              Machine-readable report\n\
    Without --config, Navidrome's own config file is read (ND_CONFIGFILE, else ./navidrome.<ext>; TOML only).\n\
    Exit codes: 0 = scanned as Go would; 1 = scanned, but the result may not be Go's (a reader panicked; a file the database\n\
    has a row for could not be read, its row left as it was; names that are not UTF-8; symbolic links Go follows and this\n\
    scan does not; entries that could not be read; a new file that could not be read, unless Go's own last scan of its\n\
    folder, unchanged since, did not insert it either: all listed); 2 = refused or failed, or such an unreadable file\n\
    changed since its row was written (the copy may be half-written or stale: make a new one).";

fn run_scan(args: Vec<OsString>, env: &dyn Fn(&str) -> Option<String>) -> Result<(String, u8), String> {
    let (mut db, mut music, mut config) = (None, None, None);
    let (mut full, mut go_reads_dff, mut json_mode) = (false, false, false);
    let (mut allow_other_music, mut allow_pid_change) = (false, false);
    let mut targets: Vec<PathBuf> = Vec::new();
    let mut threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let mut i = 0;
    while i < args.len() {
        match args[i].to_string_lossy().as_ref() {
            "--help" | "-h" => return Ok((SCAN_USAGE.to_string(), 0)),
            "--db" => db = Some(PathBuf::from(value(&args, &mut i, "--db")?)),
            "--music" => music = Some(PathBuf::from(value(&args, &mut i, "--music")?)),
            "--config" => config = Some(PathBuf::from(value(&args, &mut i, "--config")?)),
            "--threads" => {
                let v = value(&args, &mut i, "--threads")?.to_string_lossy().into_owned();
                threads = v.parse::<usize>().map_err(|_| format!("invalid --threads: {v}"))?.max(1);
            }
            "--full" => full = true,
            "--target" => targets.push(PathBuf::from(value(&args, &mut i, "--target")?)),
            "--go-reads-dff" => go_reads_dff = true,
            "--json" => json_mode = true,
            "--allow-other-music" => allow_other_music = true,
            "--allow-pid-change" => allow_pid_change = true,
            other => return Err(format!("unknown argument: {other}\n\n{SCAN_USAGE}")),
        }
        i += 1;
    }
    let db = db.ok_or_else(|| format!("missing --db\n\n{SCAN_USAGE}"))?;
    let music = music.ok_or_else(|| format!("missing --music\n\n{SCAN_USAGE}"))?;
    let Prepared { mut conn, cfg, config, music, bases } = prepare(&db, &music, config, Checks { go_reads_dff, allow_other_music, allow_pid_change }, env)?;
    let bases: Vec<&Path> = bases.iter().map(PathBuf::as_path).collect();
    let targets = targets.iter().map(|t| library_relative(&bases, t)).collect::<Result<Vec<String>, String>>()?;
    let folder_hashes_from_go = take_folder_hashes_from_go(&conn)?;
    let report = scan(
        &mut conn,
        &ScanOptions {
            music: &music,
            full,
            targets: &targets,
            cfg: &cfg,
            threads,
            go_reads_dff,
            folder_hashes_from_go,
            analyze: AnalyzeMarks::Command,
            artist_images_in: None,
            progress: None,
        },
    )?;
    conn.close().map_err(|(_, e)| format!("close {}: {e}", db.display()))?;
    let config_line = config.as_ref().map_or_else(|| "none (defaults and ND_* variables)".to_string(), |c| c.display().to_string());
    let settings = cfg.summary();
    let out = if json_mode {
        let mut v = report_json(&report);
        v["config"] = json!(config.as_ref().map(|c| c.display().to_string()));
        v["settings"] = settings.iter().map(|(k, val)| ((*k).to_string(), json!(val))).collect::<serde_json::Map<_, _>>().into();
        serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?
    } else {
        let settings = settings.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(" ");
        format!("Navidrome config: {config_line}\nsettings: {settings}\n{}", report_text(&report))
    };
    Ok((out, exit_code(&report)))
}

/// `scan`'s exit code for a scan that ran (see its usage).
pub(crate) fn exit_code(report: &ScanReport) -> u8 {
    if !report.failed_changed.is_empty() {
        2
    } else {
        u8::from(report.panicked_files > 0 || !report.failed_with_rows.is_empty() || !report.differs_from_go.is_empty())
    }
}

/// What `scan` may relax.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Checks {
    pub go_reads_dff: bool,
    pub allow_other_music: bool,
    pub allow_pid_change: bool,
}

/// A copy opened for a scan of `music`, every refusal of `scan` passed (none of them writes anything).
pub(crate) struct Prepared {
    pub conn: rusqlite::Connection,
    pub cfg: ScannerConfig,
    /// Navidrome's config file the settings came from.
    pub config: Option<PathBuf>,
    /// `--music`, canonical.
    pub music: PathBuf,
    /// What an absolute `--target` is made relative to: the library's path as the database has it (and `--music` as
    /// given and canonical, with `--allow-other-music`).
    pub bases: Vec<PathBuf>,
}

/// Opens `db` (a `scan-copy` copy) for a scan of `music` after `scan`'s checks: the settings Navidrome would use, the
/// temporary folder and the copy outside the music, the library's own folder, the PIDs it records, its DFF tracks,
/// and `write::check_before_scan`.
pub(crate) fn prepare(db: &Path, music: &Path, config: Option<PathBuf>, checks: Checks, env: &dyn Fn(&str) -> Option<String>) -> Result<Prepared, String> {
    let Checks { go_reads_dff, allow_other_music, allow_pid_change } = checks;
    let given_music = std::path::absolute(music).unwrap_or_else(|_| music.to_path_buf());
    let music = std::fs::canonicalize(music).map_err(|e| format!("--music {}: {e}", music.display()))?;
    // Without --config, Navidrome's own file as Navidrome finds it (ND_CONFIGFILE, ./navidrome.toml): its scanner
    // settings must not be skipped (PurgeMissing, PlaylistsPath, FollowSymlinks, the PIDs).
    let config = config.or_else(|| ScannerConfig::navidrome_file(env));
    let cfg = ScannerConfig::load(config.as_deref(), env)?;
    // SQLite's own temporary files (sorts, temporary indexes) go to SQLITE_TMPDIR / TMPDIR (TEMP on Windows): never
    // into the music folder, whose times are part of Go's folder hashes.
    for tmp in [env("SQLITE_TMPDIR").map(PathBuf::from), Some(std::env::temp_dir())].into_iter().flatten() {
        if std::fs::canonicalize(&tmp).is_ok_and(|t| t.starts_with(&music)) {
            return Err(format!("the temporary folder {} is inside --music: point SQLITE_TMPDIR / TMPDIR (TEMP on Windows) elsewhere", tmp.display()));
        }
    }
    // The copy's own -wal and -shm would change the music folder (its times, Go's folder hashes).
    if std::fs::canonicalize(db).is_ok_and(|d| d.starts_with(&music)) {
        return Err(format!("--db {} is inside --music: put the copy outside the music folder, which a scan only reads", db.display()));
    }
    let conn = open_for_scan_with(db, env, config.as_slice())?;
    // The library Go scans is the one its database names: another folder would mark the library missing and re-key it.
    let library_path: String = conn.query_row("SELECT path FROM library", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    // an absolute target is rebased on the library's path as the database has it (Go's `libraryRelativePath`), or, when
    // the library is scanned from elsewhere (--allow-other-music), on --music
    let library_base = std::path::absolute(&library_path).unwrap_or_else(|_| PathBuf::from(&library_path));
    let bases = if allow_other_music { vec![library_base, given_music, music.clone()] } else { vec![library_base] };
    if !allow_other_music && std::fs::canonicalize(&library_path).ok().as_ref() != Some(&music) {
        return Err(format!(
            "--music {} is not the library's path in the database ({library_path}): scan the folder the database describes, or pass \
             --allow-other-music when it is the same library seen from elsewhere",
            music.display()
        ));
    }
    // PID settings other than the recorded ones are a PID change: every album and track id recomputed.
    for (key, configured) in [("PIDTrack", &cfg.pid_track), ("PIDAlbum", &cfg.pid_album)] {
        let stored: Option<String> = conn.query_row("SELECT value FROM property WHERE id = ?1", [key], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
        if let Some(stored) = stored.filter(|s| !s.is_empty() && s != configured) {
            if !allow_pid_change {
                return Err(format!(
                    "the database records {key} = {stored:?}, these settings give {configured:?} (pass Navidrome's config with --config): \
                     scanning would recompute every id; pass --allow-pid-change only to do just that"
                ));
            }
        }
    }
    // A database whose Go read DFF must be scanned with --go-reads-dff, or its DFF tracks would be marked missing.
    let dff_rows: i64 = conn.query_row("SELECT count(*) FROM media_file WHERE lower(suffix) = 'dff'", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    if dff_rows > 0 && !go_reads_dff {
        return Err(format!(
            "the database has {dff_rows} DFF tracks, so its Navidrome reads .dff (decision 7): pass --go-reads-dff, or they would be marked missing"
        ));
    }
    // every refusal before the mark is taken: a refused scan writes nothing
    super::write::check_before_scan(&conn, &cfg)?;
    Ok(Prepared { conn, cfg, config, music, bases })
}

/// A `--target` as Go takes it. An absolute path is made relative to the music folder lexically, as Go's
/// `libraryRelativePath` does (`filepath.Rel`: a folder deleted since is still a target, its folders then marked
/// missing). A relative one Go takes as written, its walk (`fs.Stat` on an `os.DirFS`) refusing what is not a clean,
/// `/`-separated path while its folder lookup cleans it: so only a clean one is taken here (`"."` the root), anything
/// else refused rather than scanned otherwise than Go would. Two refusals where Go goes on, kept as refusals: an empty
/// target (Go's `filepath.Clean` makes it `"."`, the whole library: more likely a mistake than a wish here) and an
/// absolute target with `.` or `..` in it (Go cleans it first). On Windows a relative target must be plain names only:
/// `C:foo` or `D:` (a drive prefix, not absolute) is refused too.
fn library_relative(musics: &[&Path], target: &Path) -> Result<String, String> {
    use std::path::Component;
    // Go's `ParseTargets` trims the white space around `<library id>:<folder>`
    let trimmed = target.to_str().ok_or_else(|| format!("--target {}: not valid UTF-8", target.display()))?.trim_end();
    let target = Path::new(trimmed);
    if target.is_absolute() {
        let relative = musics
            .iter()
            .find_map(|m| target.strip_prefix(m).ok())
            .ok_or_else(|| format!("--target {} is not inside the library's folder", target.display()))?;
        let mut parts = Vec::new();
        for c in relative.components() {
            match c {
                Component::Normal(p) => parts.push(p.to_string_lossy().into_owned()),
                _ => return Err(format!("--target {}: give a plain path inside --music (no '.' or '..')", target.display())),
            }
        }
        return Ok(if parts.is_empty() { ".".to_string() } else { parts.join("/") });
    }
    let text = target.to_string_lossy();
    if text == "." {
        return Ok(".".to_string());
    }
    if text.is_empty() {
        return Err("--target is empty: Navidrome would take it as '.', the whole library; give '.' for that".to_string());
    }
    let plain = target.components().all(|c| matches!(c, Component::Normal(_)));
    if !plain || text.contains('\\') || text.split('/').any(|p| p.is_empty() || p == "." || p == "..") {
        return Err(format!(
            "--target {text}: give the folder as Navidrome takes it, relative to the library and clean ('Artist/Album': no '.', '..', \
             empty or trailing parts, no backslash), or '.' for the whole library"
        ));
    }
    Ok(text.into_owned())
}

pub(crate) fn report_json(r: &ScanReport) -> serde_json::Value {
    json!({
        "libraryId": r.library_id,
        "scanType": r.scan_type,
        "full": r.full,
        "changesDetected": r.changes_detected,
        "resumed": r.resumed,
        "folders": { "walked": r.folders_walked, "scanned": r.folders_scanned, "new": r.folders_new, "markedMissing": r.folders_marked_missing,
                     "newEmptySkipped": r.folders_new_empty_skipped },
        "tracks": { "updated": r.tracks_updated, "inserted": r.tracks_inserted, "markedMissing": r.tracks_marked_missing,
                    "unchanged": r.files_unchanged, "purgedMissing": r.purged_missing,
                    "failed": r.failed_files.iter().map(|(p, why)| json!({"path": p, "why": why})).collect::<Vec<_>>(),
                    "panicked": r.panicked_files, "notImported": r.not_imported, "failedWithRows": r.failed_with_rows, "failedChanged": r.failed_changed },
        "differsFromGo": r.differs_from_go,
        "moves": r.moves.iter().map(|m| json!({"id": m.id, "from": m.from, "to": m.to, "how": m.how})).collect::<Vec<_>>(),
        "albums": { "inserted": r.albums_inserted, "updated": r.albums_updated, "idChanged": r.album_ids_changed,
                    "refreshed": r.albums_refreshed, "unchanged": r.albums_unchanged },
        "artists": { "inserted": r.artists_inserted, "updated": r.artists_updated },
        "playlists": { "refreshed": r.playlists.refreshed, "written": r.playlists.written, "deferred": r.playlists.deferred,
                       "failed": r.playlists.failed.iter().map(|(p, why)| json!({"path": p, "why": why})).collect::<Vec<_>>() },
        "gc": { "albums": r.gc_albums, "artists": r.gc_artists, "folders": r.gc_folders, "tags": r.gc_tags,
                "annotations": r.gc_annotations, "bookmarks": r.gc_bookmarks, "playlistsRenumbered": r.gc_playlists_renumbered,
                "artistImagesLeft": r.artist_images_left },
        "artworkEnqueuedMissing": r.artwork_enqueued_missing,
        "warnings": r.warnings,
        "elapsedMs": r.elapsed.iter().map(|(k, d)| json!({"phase": k, "ms": d.as_millis()})).collect::<Vec<_>>(),
        "totalMs": r.total_elapsed.as_millis(),
    })
}

pub(crate) fn report_text(r: &ScanReport) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "Scan ({}) of library {}{}; {}\n",
        r.scan_type,
        r.library_id,
        if r.resumed { " (resuming an interrupted scan)" } else { "" },
        if r.changes_detected { "changes detected" } else { "no changes detected (no garbage collection, statistics or totals)" }
    ));
    s.push_str(&format!(
        "folders: {} walked, {} scanned, {} new, {} marked missing, {} new empty ones not stored\n",
        r.folders_walked, r.folders_scanned, r.folders_new, r.folders_marked_missing, r.folders_new_empty_skipped
    ));
    s.push_str(&format!(
        "tracks: {} updated in place, {} inserted, {} unchanged (not read), {} marked missing, {} purged, {} failed to read ({} panicked), {} counted but not imported\n",
        r.tracks_updated,
        r.tracks_inserted,
        r.files_unchanged,
        r.tracks_marked_missing,
        r.purged_missing,
        r.failed_files.len(),
        r.panicked_files,
        r.not_imported.len()
    ));
    for (p, why) in &r.failed_files {
        s.push_str(&format!("  failed: {p}: {why}\n"));
    }
    if !r.differs_from_go.is_empty() {
        s.push_str(&format!("this result may not be what Go writes ({}):\n", r.differs_from_go.len()));
        for d in &r.differs_from_go {
            s.push_str(&format!("  {d}\n"));
        }
    }
    if !r.failed_changed.is_empty() {
        s.push_str(&format!("files the database has a row for that could not be read and do not match it (exit 2): {}\n", r.failed_changed.len()));
        for p in &r.failed_changed {
            s.push_str(&format!("  {p}\n"));
        }
    }
    if !r.failed_with_rows.is_empty() {
        s.push_str(&format!("files the database has a row for that could not be read (rows left as they were): {}\n", r.failed_with_rows.len()));
        for p in &r.failed_with_rows {
            s.push_str(&format!("  {p}\n"));
        }
    }
    s.push_str(&format!("moves: {}\n", r.moves.len()));
    for m in &r.moves {
        s.push_str(&format!("  {} ({}): {} -> {}\n", m.id, m.how, m.from, m.to));
    }
    s.push_str(&format!(
        "albums: {} inserted, {} updated in phase 1 ({} with a changed id), {} refreshed and {} unchanged in phase 3\n",
        r.albums_inserted, r.albums_updated, r.album_ids_changed, r.albums_refreshed, r.albums_unchanged
    ));
    s.push_str(&format!("artists: {} inserted, {} updated\n", r.artists_inserted, r.artists_updated));
    s.push_str(&format!(
        "playlists: {} taken, {} written, {} failed{}\n",
        r.playlists.refreshed,
        r.playlists.written,
        r.playlists.failed.len(),
        if r.playlists.deferred { "; the import waits for an admin user (PlaylistsImportPending)" } else { "" }
    ));
    for (p, why) in &r.playlists.failed {
        s.push_str(&format!("  failed: {p}: {why}\n"));
    }
    s.push_str(&format!(
        "garbage collection: {} albums, {} artists, {} folders, {} tags, {} annotations, {} bookmarks, {} playlists renumbered\n",
        r.gc_albums, r.gc_artists, r.gc_folders, r.gc_tags, r.gc_annotations, r.gc_bookmarks, r.gc_playlists_renumbered
    ));
    if !r.artist_images_left.is_empty() {
        s.push_str(&format!("uploaded images of deleted artists, left in place (Go would delete them): {}\n", r.artist_images_left.join(", ")));
    }
    s.push_str(&format!("artwork queued for items without any: {}\n", r.artwork_enqueued_missing));
    for (k, d) in &r.elapsed {
        s.push_str(&format!("{k}: {} ms\n", d.as_millis()));
    }
    s.push_str(&format!("total: {} ms\n", r.total_elapsed.as_millis()));
    if !r.warnings.is_empty() {
        s.push_str(&format!("warnings ({}):\n", r.warnings.len()));
        for w in &r.warnings {
            s.push_str(&format!("  {w}\n"));
        }
    }
    s
}

const COMPARE_USAGE: &str = "Usage: sonus-server scan-compare-copies --source <db> --go <copy> --rust <copy> [--json] [--max-diffs <n>]\n\
           sonus-server scan-compare-copies --before <db> --after <copy> [--json] [--max-diffs <n>]\n\
    Compares two copies of Navidrome's database table by table (only reading them): the copy the frozen Go fully\n\
    rescanned and the copy `sonus-server scan` fully scanned, both made from <source>; or a database before and after\n\
    a scan (times the scan stamps aside, everything must be unchanged).\n\
    Exit codes: 0 = no differences; 1 = differences; 2 = could not compare.";

fn run_compare(args: Vec<OsString>) -> Result<(String, u8), String> {
    let (mut source, mut go, mut rust, mut before, mut after) = (None, None, None, None, None);
    let mut json_mode = false;
    let mut max_diffs = 200usize;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_string_lossy().as_ref() {
            "--help" | "-h" => return Ok((COMPARE_USAGE.to_string(), 0)),
            "--source" => source = Some(PathBuf::from(value(&args, &mut i, "--source")?)),
            "--go" => go = Some(PathBuf::from(value(&args, &mut i, "--go")?)),
            "--rust" => rust = Some(PathBuf::from(value(&args, &mut i, "--rust")?)),
            "--before" => before = Some(PathBuf::from(value(&args, &mut i, "--before")?)),
            "--after" => after = Some(PathBuf::from(value(&args, &mut i, "--after")?)),
            "--json" => json_mode = true,
            "--max-diffs" => {
                let v = value(&args, &mut i, "--max-diffs")?.to_string_lossy().into_owned();
                max_diffs = v.parse().map_err(|_| format!("invalid --max-diffs: {v}"))?;
            }
            other => return Err(format!("unknown argument: {other}\n\n{COMPARE_USAGE}")),
        }
        i += 1;
    }
    let (source, left, right, mode) = match (source, go, rust, before, after) {
        (Some(s), Some(g), Some(r), None, None) => (s, g, r, Mode::Pair),
        (None, None, None, Some(b), Some(a)) => (b.clone(), b, a, Mode::Before),
        _ => return Err(format!("give --source, --go and --rust, or --before and --after\n\n{COMPARE_USAGE}")),
    };
    let report = compare_copies(&source, &left, &right, mode)?;
    let code = u8::from(report.total_differences() > 0);
    let out = if json_mode {
        serde_json::to_string_pretty(&to_json(&report)).map_err(|e| e.to_string())?
    } else {
        render(&report, &left.display().to_string(), &right.display().to_string(), max_diffs)
    };
    Ok((out, code))
}
