//! CLI subcommands for `sonus-server`:
//! - `sonus-server scan-compare --db <navidrome.db> --music <dir> [--config <navidrome.toml>] [--library-id <1>] [--path-sep auto|unix|windows] [--threads <N>] [--json] [--lenient] [--go-formats-only] [--with-tak-tta] [--go-reads-dff] [--max-diffs <N>] [--keep-temp-db <new-file>]`
//! - `sonus-server inspect-tags <audio-file> [--config <navidrome.toml>] [--library-id <1>]`
//! - `sonus-server scan-copy`, `scan`, `scan-compare-copies`: step 7b's full scan into a copy (`scancmd`).
//! - `sonus-server watch`: step 7d's folder watcher on its own (`watchcmd`).
//!
//! Both subcommands are strictly read-only on their inputs (database and music folder). The only file
//! `scan-compare` ever creates outside its private temporary directory is `--keep-temp-db`, which must be
//! a new file outside the input database's folder and the music folder.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::json;

use super::compare::{ExitPolicy, compare_databases};
use super::config::{FolderIdStyle, ScannerConfig};
use super::mappings::TagMappings;
use super::metadata::{FileMeta, Metadata, folder_id};
use super::tags::extract_from_path;
use super::tempdb::{ReadOnlyInputDb, make_temp_dir_outside, scan_into_temp_db};
use super::walk::FormatPolicy;

pub const CMD_SCAN_COMPARE: &str = "scan-compare";
pub const CMD_INSPECT_TAGS: &str = "inspect-tags";

pub fn is_command(arg: &OsString) -> bool {
    arg == CMD_SCAN_COMPARE || arg == CMD_INSPECT_TAGS || super::scancmd::is_command(arg) || arg == super::watchcmd::CMD_WATCH
}

/// Runs a scanner CLI subcommand. Returns `Ok((stdout, exit_code))` or `Err(stderr_message)`.
pub fn run(command: &OsString, args: Vec<OsString>, env: &dyn Fn(&str) -> Option<String>) -> Result<(String, u8), String> {
    if command == CMD_SCAN_COMPARE {
        run_scan_compare(args, env)
    } else if command == CMD_INSPECT_TAGS {
        run_inspect_tags(args, env)
    } else if super::scancmd::is_command(command) {
        super::scancmd::run(command, args, env)
    } else if command == super::watchcmd::CMD_WATCH {
        super::watchcmd::run(args, env)
    } else {
        Err(format!("unknown scanner subcommand: {}", command.to_string_lossy()))
    }
}

fn scan_compare_usage() -> String {
    "Usage: sonus-server scan-compare --db <navidrome.db> --music <music-dir> [options]\n\
     Options:\n\
       --db <path>             Path to a copy of the Navidrome SQLite database (read-only); for a real library, a copy the\n\
                               frozen Go has just fully rescanned (docs/scanner.md 4.7): every column, codec included, must match\n\
       --music <dir>           Path to the corresponding music folder (read-only)\n\
       --config <toml>         Optional Navidrome TOML config file\n\
       --library-id <id>       Library ID in DB to compare (default: 1)\n\
       --path-sep <mode>       Folder ID separator: auto | unix | windows (default: auto)\n\
       --threads <n>           Worker threads for tag reading (default: CPU count)\n\
       --json                  Output machine-readable JSON report\n\
       --lenient               Exit 0 when only column values differ (the old default; IDs and rows still count)\n\
       --strict                Accepted for compatibility: strict is the default\n\
       --go-formats-only       Walk only what the frozen Go walks (no .dff), so zero differences can be required\n\
       --with-tak-tta          Also import .tak and walk/import .tta (not yet decided by the owner; off by default)\n\
       --go-reads-dff          The Go DB comes from a Navidrome that reads .dff (mime_types.yaml overlay): hold DFF to Go\n\
       --max-diffs <n>         Max detailed diffs to print in text mode (default: 100)\n\
       --keep-temp-db <path>   Keep the Rust scan database at <path>: a new file, outside the input DB's folder and --music\n\
       --help, -h              Show this help message\n\
     Exit codes: 0 = no differences except allow-listed EXPECTED ones; 1 = differences; 2 = could not compare."
        .to_string()
}

fn run_scan_compare(args: Vec<OsString>, env: &dyn Fn(&str) -> Option<String>) -> Result<(String, u8), String> {
    let mut db_path: Option<PathBuf> = None;
    let mut music_path: Option<PathBuf> = None;
    let mut config_path: Option<PathBuf> = None;
    let mut library_id: i32 = 1;
    let mut folder_id_style = FolderIdStyle::Auto;
    let mut threads: usize = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let mut json_mode = false;
    let mut exit_policy = ExitPolicy::Strict;
    let mut policy = FormatPolicy::default();
    let mut max_diffs: usize = 100;
    let mut keep_temp_db: Option<PathBuf> = None;

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].to_string_lossy();
        match arg.as_ref() {
            "--help" | "-h" => return Ok((scan_compare_usage(), 0)),
            "--db" => {
                i += 1;
                db_path = Some(PathBuf::from(args.get(i).ok_or("--db requires a path")?));
            }
            "--music" => {
                i += 1;
                music_path = Some(PathBuf::from(args.get(i).ok_or("--music requires a path")?));
            }
            "--config" => {
                i += 1;
                config_path = Some(PathBuf::from(args.get(i).ok_or("--config requires a path")?));
            }
            "--library-id" => {
                i += 1;
                let v = args.get(i).ok_or("--library-id requires an integer")?.to_string_lossy();
                library_id = v.parse::<i32>().map_err(|_| format!("invalid --library-id: {v}"))?;
            }
            "--path-sep" => {
                i += 1;
                let v = args.get(i).ok_or("--path-sep requires auto|unix|windows")?.to_string_lossy();
                folder_id_style = match v.to_ascii_lowercase().as_str() {
                    "auto" => FolderIdStyle::Auto,
                    "unix" => FolderIdStyle::Unix,
                    "windows" => FolderIdStyle::Windows,
                    _ => return Err(format!("invalid --path-sep: {v} (expected auto|unix|windows)")),
                };
            }
            "--threads" => {
                i += 1;
                let v = args.get(i).ok_or("--threads requires an integer")?.to_string_lossy();
                threads = v.parse::<usize>().map_err(|_| format!("invalid --threads: {v}"))?.max(1);
            }
            "--json" => json_mode = true,
            "--strict" => exit_policy = ExitPolicy::Strict,
            "--lenient" => exit_policy = ExitPolicy::Lenient,
            "--go-formats-only" => policy.go_formats_only = true,
            "--with-tak-tta" => policy.with_tak_tta = true,
            "--go-reads-dff" => policy.go_reads_dff = true,
            "--max-diffs" => {
                i += 1;
                let v = args.get(i).ok_or("--max-diffs requires an integer")?.to_string_lossy();
                max_diffs = v.parse::<usize>().map_err(|_| format!("invalid --max-diffs: {v}"))?;
            }
            "--keep-temp-db" => {
                i += 1;
                keep_temp_db = Some(PathBuf::from(args.get(i).ok_or("--keep-temp-db requires a path")?));
            }
            other => return Err(format!("unknown argument: {other}\n\n{}", scan_compare_usage())),
        }
        i += 1;
    }
    if policy.go_formats_only && (policy.with_tak_tta || policy.go_reads_dff) {
        return Err("--go-formats-only contradicts --with-tak-tta and --go-reads-dff".to_string());
    }

    let db_path = db_path.ok_or_else(|| format!("missing required --db\n\n{}", scan_compare_usage()))?;
    let music_path = music_path.ok_or_else(|| format!("missing required --music\n\n{}", scan_compare_usage()))?;

    let mut cfg = ScannerConfig::load(config_path.as_deref(), env)?;
    cfg.folder_id_style = folder_id_style;

    // Nothing is ever written inside these: the input database's folder and the music folder.
    let db_dir = fs::canonicalize(&db_path)
        .map_err(|e| format!("input database {}: {e}", db_path.display()))?
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("input database has no folder: {}", db_path.display()))?;
    let music_dir = fs::canonicalize(&music_path).map_err(|e| format!("music folder {}: {e}", music_path.display()))?;
    let forbidden = [db_dir.clone(), music_dir.clone()];

    // The only file created outside the private temp dir: checked, then created new (never replaced).
    let keep = match &keep_temp_db {
        Some(p) => Some(create_keep_db_file(p, &db_path, &forbidden)?),
        None => None,
    };

    // Open input DB strictly read-only (never writes a byte to input DB or its folder)
    let input_db = ReadOnlyInputDb::open(&db_path, &forbidden)?;

    // Create temp DB outside input DB and music folder
    let (temp_dir_guard, temp_db_path) = match keep {
        Some(p) => (None, p),
        None => {
            let dir = make_temp_dir_outside("sonus-scan-compare", &forbidden)?;
            let p = dir.join("rust-scan.db");
            (Some(dir), p)
        }
    };

    // Guard ensuring temp dir is cleaned up on all exit paths
    struct TempDirCleanup(Option<PathBuf>);
    impl Drop for TempDirCleanup {
        fn drop(&mut self) {
            if let Some(d) = self.0.take() {
                let _ = fs::remove_dir_all(d);
            }
        }
    }
    let _cleanup = TempDirCleanup(temp_dir_guard);

    let mut temp_conn = Connection::open(&temp_db_path).map_err(|e| format!("create temp DB {}: {e}", temp_db_path.display()))?;

    let stats = scan_into_temp_db(&input_db.conn, &mut temp_conn, &music_path, library_id, &cfg, threads, policy)?;
    let report = compare_databases(&input_db.conn, &temp_conn, stats)?;

    let exit_code = if report.passes(exit_policy) { 0 } else { 1 };

    let output = if json_mode {
        serde_json::to_string_pretty(&report.to_json(exit_policy)).map_err(|e| e.to_string())?
    } else {
        report.format_text(max_diffs, exit_policy)
    };
    Ok((output, exit_code))
}

/// Checks `--keep-temp-db` and creates it as a new, empty file (`create_new`: an existing file is an
/// error, never deleted or overwritten). Refused: the input database itself or its `-wal`/`-shm`/`-journal`,
/// anything inside the input database's folder, anything inside the music folder, and on Windows a name with a
/// `:` (`file.db:stream` would write an alternate data stream of an existing file). Not checked: a parent
/// folder reached through a junction or symbolic link is resolved, so the check applies to where it leads.
pub fn create_keep_db_file(keep: &Path, input_db: &Path, forbidden: &[PathBuf]) -> Result<PathBuf, String> {
    let name = keep.file_name().ok_or_else(|| format!("--keep-temp-db needs a file name: {}", keep.display()))?;
    if cfg!(windows) && name.to_string_lossy().contains(':') {
        return Err(format!("--keep-temp-db {}: a ':' in the file name names an alternate data stream on Windows", keep.display()));
    }
    let parent = match keep.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let canon_parent = fs::canonicalize(&parent).map_err(|e| format!("--keep-temp-db folder {}: {e}", parent.display()))?;
    let target = canon_parent.join(name);

    let canon_db = fs::canonicalize(input_db).map_err(|e| format!("input database {}: {e}", input_db.display()))?;
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut s = canon_db.as_os_str().to_os_string();
        s.push(suffix);
        if target.as_os_str() == s {
            return Err(format!(
                "--keep-temp-db {} is the input database{}",
                keep.display(),
                if suffix.is_empty() { String::new() } else { format!("'s {suffix}") }
            ));
        }
    }
    for f in forbidden {
        let canon_f = fs::canonicalize(f).unwrap_or_else(|_| f.clone());
        if target.starts_with(&canon_f) {
            return Err(format!("--keep-temp-db {} is inside {}, which scan-compare never writes to", keep.display(), f.display()));
        }
    }
    fs::OpenOptions::new().write(true).create_new(true).open(&target).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            format!("--keep-temp-db {} already exists; name a new file (it is never overwritten)", keep.display())
        } else {
            format!("--keep-temp-db {}: {e}", keep.display())
        }
    })?;
    Ok(target)
}

fn run_inspect_tags(args: Vec<OsString>, env: &dyn Fn(&str) -> Option<String>) -> Result<(String, u8), String> {
    let mut file_path: Option<PathBuf> = None;
    let mut config_path: Option<PathBuf> = None;
    let mut library_id: i32 = 1;
    let mut rel_override: Option<String> = None;

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].to_string_lossy();
        match arg.as_ref() {
            "--help" | "-h" => {
                return Ok(("Usage: sonus-server inspect-tags <audio-file> [--config <toml>] [--library-id <1>] [--rel-path <path>]".to_string(), 0));
            }
            "--config" => {
                i += 1;
                config_path = Some(PathBuf::from(args.get(i).ok_or("--config requires a path")?));
            }
            "--library-id" => {
                i += 1;
                let v = args.get(i).ok_or("--library-id requires an integer")?.to_string_lossy();
                library_id = v.parse::<i32>().map_err(|_| format!("invalid --library-id: {v}"))?;
            }
            "--rel-path" => {
                i += 1;
                rel_override = Some(args.get(i).ok_or("--rel-path requires a string")?.to_string_lossy().into_owned());
            }
            other if other.starts_with('-') => return Err(format!("unknown flag: {other}")),
            _ => {
                file_path = Some(PathBuf::from(&args[i]));
            }
        }
        i += 1;
    }

    let path = file_path.ok_or("inspect-tags requires an audio file path")?;
    let cfg = ScannerConfig::load(config_path.as_deref(), env)?;
    let mappings = TagMappings::from_config(&cfg);
    let info = extract_from_path(&path)?;

    let fs_meta = fs::metadata(&path).map_err(|e| format!("stat {}: {e}", path.display()))?;
    let mod_t = fs_meta.modified().ok().map(chrono::DateTime::<chrono::Local>::from).unwrap_or_else(chrono::Local::now);
    let (birth_time, birth_time_known) = super::walk::go_birth_time(fs_meta.created().ok());
    let file_meta = FileMeta { size: fs_meta.len() as i64, mod_time: mod_t, birth_time, birth_time_known };

    let rel = rel_override.unwrap_or_else(|| Path::new(&path).file_name().and_then(|s| s.to_str()).unwrap_or("track").to_string());
    let dir_rel = match rel.rfind('/') {
        Some(idx) => &rel[..idx],
        None => ".",
    };
    let fid = folder_id(library_id, dir_rel, cfg.folder_id_style);
    let md = Metadata::new(&rel, &info, file_meta, &mappings);
    let mf = md.to_media_file(library_id, &fid, &cfg, &mappings);

    let out = json!({
        "file": path.display().to_string(),
        "rel_path": mf.path,
        "ids": {
            "pid": mf.pid,
            "album_id": mf.album_id,
            "artist_id": mf.artist_id,
            "album_artist_id": mf.album_artist_id,
            "folder_id": mf.folder_id,
        },
        "audio_properties": {
            "duration": mf.duration,
            "bit_rate": mf.bit_rate,
            "bit_depth": mf.bit_depth,
            "sample_rate": mf.sample_rate,
            "channels": mf.channels,
            "codec": mf.codec,
            "suffix": mf.suffix,
            "size": mf.size,
            "has_cover_art": mf.has_cover_art,
        },
        "fields": {
            "title": mf.title,
            "album": mf.album,
            "artist": mf.artist,
            "album_artist": mf.album_artist,
            "track_number": mf.track_number,
            "disc_number": mf.disc_number,
            "disc_subtitle": mf.disc_subtitle,
            "year": mf.year,
            "date": mf.date,
            "original_year": mf.original_year,
            "original_date": mf.original_date,
            "release_year": mf.release_year,
            "release_date": mf.release_date,
            "compilation": mf.compilation,
            "comment": mf.comment,
            "bpm": mf.bpm,
            "explicit_status": mf.explicit_status,
            "rg_track_gain": mf.rg_track_gain,
            "rg_track_peak": mf.rg_track_peak,
            "rg_album_gain": mf.rg_album_gain,
            "rg_album_peak": mf.rg_album_peak,
            "mbz_recording_id": mf.mbz_recording_id,
            "mbz_release_track_id": mf.mbz_release_track_id,
            "mbz_album_id": mf.mbz_album_id,
            "mbz_release_group_id": mf.mbz_release_group_id,
            "tags": serde_json::from_str::<serde_json::Value>(&mf.tags.to_db_json()).unwrap_or_default(),
            "participants": serde_json::from_str::<serde_json::Value>(&mf.participants.to_db_json()).unwrap_or_default(),
            "lyrics": serde_json::from_str::<serde_json::Value>(&mf.lyrics).unwrap_or_default(),
        },
        "raw_tags": info.tags,
    });
    Ok((serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?, 0))
}
