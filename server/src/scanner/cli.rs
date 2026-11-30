//! CLI subcommands for `sonus-server`:
//! - `sonus-server scan-compare --db <navidrome.db> --music <dir> [--config <navidrome.toml>] [--library-id <1>] [--path-sep auto|unix|windows] [--threads <N>] [--json] [--strict] [--max-diffs <N>] [--keep-temp-db <path>]`
//! - `sonus-server inspect-tags <audio-file> [--config <navidrome.toml>] [--library-id <1>]`
//!
//! Both subcommands are strictly read-only on their inputs (database and music folder).

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::json;

use super::compare::compare_databases;
use super::config::{FolderIdStyle, ScannerConfig};
use super::mappings::TagMappings;
use super::metadata::{FileMeta, Metadata, folder_id};
use super::tags::extract_from_path;
use super::tempdb::{ReadOnlyInputDb, make_temp_dir, scan_into_temp_db};

pub const CMD_SCAN_COMPARE: &str = "scan-compare";
pub const CMD_INSPECT_TAGS: &str = "inspect-tags";

pub fn is_command(arg: &OsString) -> bool {
    arg == CMD_SCAN_COMPARE || arg == CMD_INSPECT_TAGS
}

/// Runs a scanner CLI subcommand. Returns `Ok((stdout, exit_code))` or `Err(stderr_message)`.
pub fn run(command: &OsString, args: Vec<OsString>, env: &dyn Fn(&str) -> Option<String>) -> Result<(String, u8), String> {
    if command == CMD_SCAN_COMPARE {
        run_scan_compare(args, env)
    } else if command == CMD_INSPECT_TAGS {
        run_inspect_tags(args, env)
    } else {
        Err(format!("unknown scanner subcommand: {}", command.to_string_lossy()))
    }
}

fn scan_compare_usage() -> String {
    "Usage: sonus-server scan-compare --db <navidrome.db> --music <music-dir> [options]\n\
     Options:\n\
       --db <path>             Path to a copy of the Navidrome SQLite database (read-only)\n\
       --music <dir>           Path to the corresponding music folder (read-only)\n\
       --config <toml>         Optional Navidrome TOML config file\n\
       --library-id <id>       Library ID in DB to compare (default: 1)\n\
       --path-sep <mode>       Folder ID separator: auto | unix | windows (default: auto)\n\
       --threads <n>           Worker threads for tag reading (default: CPU count)\n\
       --json                  Output machine-readable JSON report\n\
       --strict                Exit non-zero on any unexpected column diff (not only ID/fatal diffs)\n\
       --max-diffs <n>         Max detailed diffs to print in text mode (default: 100)\n\
       --keep-temp-db <path>   Write temporary Rust scan DB to <path> and keep it after exit\n\
       --help, -h              Show this help message"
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
    let mut strict = false;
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
            "--strict" => strict = true,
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

    let db_path = db_path.ok_or_else(|| format!("missing required --db\n\n{}", scan_compare_usage()))?;
    let music_path = music_path.ok_or_else(|| format!("missing required --music\n\n{}", scan_compare_usage()))?;

    let mut cfg = ScannerConfig::load(config_path.as_deref(), env)?;
    cfg.folder_id_style = folder_id_style;

    // Open input DB strictly read-only (never writes a byte to input DB or its folder)
    let input_db = ReadOnlyInputDb::open(&db_path)?;

    // Create temp DB outside input DB and music folder
    let (temp_dir_guard, temp_db_path) = match keep_temp_db {
        Some(p) => {
            if p.exists() {
                fs::remove_file(&p).map_err(|e| format!("remove existing {}: {e}", p.display()))?;
            }
            (None, p)
        }
        None => {
            let dir = make_temp_dir("sonus-scan-compare")?;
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

    let stats = scan_into_temp_db(&input_db.conn, &mut temp_conn, &music_path, library_id, &cfg, threads)?;
    let report = compare_databases(&input_db.conn, &temp_conn, stats)?;

    let exit_code = if !report.is_id_clean() || (strict && report.total_column_diffs() > 0) { 1 } else { 0 };

    let output = if json_mode { serde_json::to_string_pretty(&report.to_json()).map_err(|e| e.to_string())? } else { report.format_text(max_diffs) };
    Ok((output, exit_code))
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
    let birth_t = fs_meta.created().ok().map(chrono::DateTime::<chrono::Local>::from).unwrap_or(mod_t);
    let file_meta = FileMeta { size: fs_meta.len() as i64, mod_time: mod_t, birth_time: birth_t };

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
