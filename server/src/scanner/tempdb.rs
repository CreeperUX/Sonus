//! Read-only input DB handle and temporary SQLite DB builder for `scan-compare`.
//!
//! Guarantees:
//! - NEVER modifies the input Navidrome database (opens via `SQLITE_OPEN_READ_ONLY` +
//!   `PRAGMA query_only = ON`, using `immutable=1` when no `-wal` exists, or reading a
//!   temp copy of the WAL snapshot when `-wal` exists).
//! - NEVER modifies the music folder.
//! - Clones the input DB schema DDL into a brand-new temporary SQLite DB, populates it
//!   from the pure-Rust scanner, and runs Navidrome's exact aggregate refresh SQL.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags, params};

use super::album::{Album, to_album};
use super::config::{FolderIdStyle, ScannerConfig};
use super::mappings::TagMappings;
use super::metadata::{Artist, MediaFile, Metadata, Participants, Tag, folder_id};
use super::tags::extract_from_path;
use super::walk::{WalkedAudioFile, WalkedFolder, walk_library};
use crate::gotime;

/// Summary metrics returned after scanning into a temporary SQLite DB.
#[derive(Debug, Clone)]
pub struct ScanStats {
    pub library_id: i32,
    pub folder_id_style: FolderIdStyle,
    pub folders_scanned: usize,
    pub files_discovered: usize,
    pub tracks_imported: usize,
    pub tracks_failed: usize,
    pub albums_created: usize,
    pub artists_created: usize,
    pub tags_created: usize,
    pub skipped_symlinks: usize,
    pub walk_elapsed: Duration,
    pub read_tags_elapsed: Duration,
    pub persist_elapsed: Duration,
    pub total_elapsed: Duration,
    pub warnings: Vec<String>,
    pub failed_files: Vec<(String, String)>,
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Strictly read-only handle to an input Navidrome DB.
/// If a `-wal` sidecar exists beside `input_db`, copies the snapshot into a private temp dir
/// so SQLite never writes `-shm` or checkpoints the input directory.
/// Field order matters: `conn` drops first so the SQLite handle closes before `_snapshot_dir` is removed.
pub struct ReadOnlyInputDb {
    pub conn: Connection,
    _snapshot_dir: Option<TempDirGuard>,
}

impl ReadOnlyInputDb {
    pub fn open(input_db: &Path) -> Result<Self, String> {
        if !input_db.is_file() {
            return Err(format!("input database does not exist: {}", input_db.display()));
        }
        let wal_path = PathBuf::from(format!("{}-wal", input_db.display()));
        let shm_path = PathBuf::from(format!("{}-shm", input_db.display()));

        if wal_path.exists() {
            let tmp_dir = make_temp_dir("sonus-scan-ro")?;
            let copy_db = tmp_dir.join("input.db");
            fs::copy(input_db, &copy_db).map_err(|e| format!("copy input DB snapshot {}: {e}", input_db.display()))?;
            fs::copy(&wal_path, tmp_dir.join("input.db-wal")).map_err(|e| format!("copy WAL snapshot: {e}"))?;
            if shm_path.exists() {
                let _ = fs::copy(&shm_path, tmp_dir.join("input.db-shm"));
            }
            let conn = Connection::open_with_flags(&copy_db, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
                .map_err(|e| format!("open WAL snapshot read-only: {e}"))?;
            conn.execute_batch("PRAGMA query_only = ON;").map_err(|e| format!("PRAGMA query_only: {e}"))?;
            Ok(Self { conn, _snapshot_dir: Some(TempDirGuard(tmp_dir)) })
        } else {
            let uri = sqlite_ro_immutable_uri(input_db);
            let conn = Connection::open_with_flags(uri, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX)
                .map_err(|e| format!("open input DB read-only {}: {e}", input_db.display()))?;
            conn.execute_batch("PRAGMA query_only = ON;").map_err(|e| format!("PRAGMA query_only: {e}"))?;
            Ok(Self { conn, _snapshot_dir: None })
        }
    }
}

fn sqlite_ro_immutable_uri(path: &Path) -> String {
    let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut s = abs.to_string_lossy().replace('\\', "/");
    // Strip Windows extended-length prefix `//?/C:/...` → `/C:/...`
    if let Some(stripped) = s.strip_prefix("//?/") {
        s = format!("/{stripped}");
    } else if !s.starts_with('/') {
        s = format!("/{s}");
    }
    // Percent-encode `?` and `#` and `%` for SQLite URI
    let encoded = s.replace('%', "%25").replace('?', "%3F").replace('#', "%23");
    format!("file:{encoded}?mode=ro&immutable=1")
}

pub fn make_temp_dir(prefix: &str) -> Result<PathBuf, String> {
    let rand = crate::id::random_hex(8).map_err(|e| format!("random temp dir name: {e}"))?;
    let dir = std::env::temp_dir().join(format!("{prefix}-{rand}"));
    fs::create_dir_all(&dir).map_err(|e| format!("create temp dir {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Detects whether the input Navidrome DB's `folder.id` hashes were generated on Unix (`/`) or Windows (`\`).
pub fn detect_folder_id_style(input_conn: &Connection, library_id: i32, configured: FolderIdStyle) -> FolderIdStyle {
    if configured != FolderIdStyle::Auto {
        return configured;
    }
    let Ok(mut stmt) = input_conn.prepare("SELECT id, path, name FROM folder WHERE library_id = ?1 AND path != '' AND path != '.' LIMIT 20") else {
        return FolderIdStyle::os_default();
    };
    let Ok(rows) = stmt.query_map([library_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))) else {
        return FolderIdStyle::os_default();
    };
    for r in rows.flatten() {
        let (stored_id, path, name) = r;
        let rel = format!("{path}/{name}");
        if folder_id(library_id, &rel, FolderIdStyle::Unix) == stored_id {
            return FolderIdStyle::Unix;
        }
        if folder_id(library_id, &rel, FolderIdStyle::Windows) == stored_id {
            return FolderIdStyle::Windows;
        }
    }
    FolderIdStyle::os_default()
}

/// Copies table, virtual table, index, and trigger DDL from `input_conn` into a fresh `temp_conn`.
pub fn clone_schema(input_conn: &Connection, temp_conn: &Connection) -> Result<(), String> {
    temp_conn
        .execute_batch(
            "PRAGMA journal_mode = MEMORY;
             PRAGMA synchronous = OFF;
             PRAGMA foreign_keys = OFF;
             PRAGMA temp_store = MEMORY;",
        )
        .map_err(|e| format!("temp DB pragmas: {e}"))?;

    // Collect DDL in safe order: tables (incl. FTS virtual tables), indexes, triggers.
    let mut stmt = input_conn
        .prepare(
            "SELECT type, name, sql FROM sqlite_master
             WHERE sql IS NOT NULL
               AND name NOT LIKE 'sqlite_%'
             ORDER BY CASE type
               WHEN 'table' THEN 0
               WHEN 'index' THEN 1
               WHEN 'trigger' THEN 2
               ELSE 3
             END, name",
        )
        .map_err(|e| format!("read input schema: {e}"))?;

    let rows: Vec<(String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(|e| format!("query schema: {e}"))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("collect schema: {e}"))?;

    // Skip FTS5 internal shadow tables (auto-created by CREATE VIRTUAL TABLE ... USING fts5)
    let fts_bases: Vec<String> =
        rows.iter().filter(|(ty, _, sql)| ty == "table" && sql.to_ascii_lowercase().contains("virtual table")).map(|(_, name, _)| name.clone()).collect();

    for (ty, name, sql) in rows {
        if ty == "table" && is_fts_shadow_table(&name, &fts_bases) {
            continue;
        }
        temp_conn.execute_batch(&sql).map_err(|e| format!("clone schema DDL for {ty} {name}: {e}"))?;
    }

    Ok(())
}

fn is_fts_shadow_table(name: &str, fts_bases: &[String]) -> bool {
    const SUFFIXES: &[&str] = &["_data", "_idx", "_content", "_docsize", "_config"];
    for base in fts_bases {
        for s in SUFFIXES {
            if name == format!("{base}{s}") {
                return true;
            }
        }
    }
    false
}

/// Scans `music_folder` using pure Rust and writes all scanned entities into `temp_conn`.
pub fn scan_into_temp_db(
    input_conn: &Connection,
    temp_conn: &mut Connection,
    music_folder: &Path,
    library_id: i32,
    cfg: &ScannerConfig,
    threads: usize,
) -> Result<ScanStats, String> {
    let total_start = Instant::now();

    // Clone schema + copy library row
    clone_schema(input_conn, temp_conn)?;
    copy_library_row(input_conn, temp_conn, library_id, music_folder)?;

    let style = detect_folder_id_style(input_conn, library_id, cfg.folder_id_style);
    let mut effective_cfg = cfg.clone();
    effective_cfg.folder_id_style = style;
    let mappings = TagMappings::from_config(&effective_cfg);

    // 1. Walk directory tree (strictly read-only)
    let walk_start = Instant::now();
    let walk = walk_library(music_folder, library_id, &effective_cfg, style)?;
    let walk_elapsed = walk_start.elapsed();

    let total_files: usize = walk.folders.iter().map(|f| f.audio_files.len()).sum();

    // Flatten audio work items (folder_idx, file_idx) for parallel pure-Rust tag extraction
    let work_items: Vec<(usize, &WalkedAudioFile)> = walk.folders.iter().enumerate().flat_map(|(fi, f)| f.audio_files.iter().map(move |af| (fi, af))).collect();

    // 2. Extract tags & map MediaFiles (parallel when threads > 1 and files > 8)
    let read_start = Instant::now();
    let worker_count = threads.max(1).min(work_items.len().max(1));
    let mut extracted_tracks: Vec<(usize, MediaFile)> = Vec::with_capacity(work_items.len());
    let mut failed_files: Vec<(String, String)> = Vec::new();

    if worker_count == 1 || work_items.len() <= 8 {
        for (folder_idx, af) in &work_items {
            let fid = &walk.folders[*folder_idx].id;
            match extract_from_path(&af.fs_path) {
                Ok(info) => {
                    let md = Metadata::new(&af.rel_path, &info, af.meta.clone(), &mappings);
                    let mf = md.to_media_file(library_id, fid, &effective_cfg, &mappings);
                    extracted_tracks.push((*folder_idx, mf));
                }
                Err(err) => {
                    failed_files.push((af.rel_path.clone(), err));
                }
            }
        }
    } else {
        type WorkerBatch = (Vec<(usize, MediaFile)>, Vec<(String, String)>);
        let chunk_size = work_items.len().div_ceil(worker_count);
        let results: Vec<WorkerBatch> = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for chunk in work_items.chunks(chunk_size) {
                let folders_ref = &walk.folders;
                let cfg_ref = &effective_cfg;
                let mappings_ref = &mappings;
                handles.push(scope.spawn(move || {
                    let mut ok_out = Vec::with_capacity(chunk.len());
                    let mut err_out = Vec::new();
                    for &(folder_idx, af) in chunk {
                        let fid = &folders_ref[folder_idx].id;
                        match extract_from_path(&af.fs_path) {
                            Ok(info) => {
                                let md = Metadata::new(&af.rel_path, &info, af.meta.clone(), mappings_ref);
                                let mf = md.to_media_file(library_id, fid, cfg_ref, mappings_ref);
                                ok_out.push((folder_idx, mf));
                            }
                            Err(err) => {
                                err_out.push((af.rel_path.clone(), err));
                            }
                        }
                    }
                    (ok_out, err_out)
                }));
            }
            handles.into_iter().map(|h| h.join().unwrap_or_default()).collect()
        });
        for (ok_part, err_part) in results {
            extracted_tracks.extend(ok_part);
            failed_files.extend(err_part);
        }
    }
    let read_tags_elapsed = read_start.elapsed();

    // Sort deterministically by path for reproducible artist/album aggregation
    extracted_tracks.sort_by(|a, b| a.1.path.cmp(&b.1.path));

    // 3. Aggregate albums (across ALL folders — mirrors phase_1 + phase_3_refresh_albums)
    let persist_start = Instant::now();
    let mut tracks_by_album: BTreeMap<String, Vec<MediaFile>> = BTreeMap::new();
    let mut all_participants = Participants::default();
    let mut unique_tags: BTreeMap<String, Tag> = BTreeMap::new();
    let mut all_tracks: Vec<MediaFile> = Vec::with_capacity(extracted_tracks.len());

    for (_, mf) in extracted_tracks {
        for t in mf.tags.flatten_all() {
            unique_tags.entry(t.id.clone()).or_insert(t);
        }
        all_participants.merge(&mf.participants);
        tracks_by_album.entry(mf.album_id.clone()).or_default().push(mf.clone());
        all_tracks.push(mf);
    }

    let albums: Vec<Album> = tracks_by_album.values().filter_map(|group| to_album(group, |k| mappings.is_album_level_tag(k))).collect();
    let artists: Vec<Artist> = all_participants.all_artists();

    // 4. Persist into temp SQLite DB in one transaction + run Navidrome's exact stats refresh SQL
    persist_all(temp_conn, library_id, &walk.folders, &unique_tags, &artists, &albums, &all_tracks, effective_cfg.append_subtitle)?;
    let persist_elapsed = persist_start.elapsed();

    Ok(ScanStats {
        library_id,
        folder_id_style: style,
        folders_scanned: walk.folders.len(),
        files_discovered: total_files,
        tracks_imported: all_tracks.len(),
        tracks_failed: failed_files.len(),
        albums_created: albums.len(),
        artists_created: artists.len(),
        tags_created: unique_tags.len(),
        skipped_symlinks: walk.skipped_symlinks,
        walk_elapsed,
        read_tags_elapsed,
        persist_elapsed,
        total_elapsed: total_start.elapsed(),
        warnings: walk.warnings,
        failed_files,
    })
}

fn copy_library_row(input_conn: &Connection, temp_conn: &Connection, library_id: i32, music_folder: &Path) -> Result<(), String> {
    let now = gotime::now_local();
    let name: String =
        input_conn.query_row("SELECT name FROM library WHERE id = ?1", [library_id], |r| r.get(0)).unwrap_or_else(|_| "Music Library".to_string());
    let path_str = music_folder.to_string_lossy().to_string();
    temp_conn
        .execute(
            "INSERT OR REPLACE INTO library
             (id, name, path, remote_path, last_scan_at, updated_at, created_at,
              last_scan_started_at, full_scan_in_progress, total_songs, total_albums,
              total_artists, total_folders, total_files, total_missing_files,
              total_size, total_duration, default_new_users)
             VALUES (?1, ?2, ?3, '', ?4, ?4, ?4, ?5, 0, 0, 0, 0, 0, 0, 0, 0, 0.0, 1)",
            params![library_id, name, path_str, now, gotime::ZERO],
        )
        .map_err(|e| format!("insert library row: {e}"))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn persist_all(
    conn: &mut Connection,
    library_id: i32,
    folders: &[WalkedFolder],
    tags: &BTreeMap<String, Tag>,
    artists: &[Artist],
    albums: &[Album],
    tracks: &[MediaFile],
    append_subtitle: bool,
) -> Result<(), String> {
    let tx = conn.transaction().map_err(|e| format!("begin tx: {e}"))?;
    let now = gotime::now_local();

    // 1. Folders
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO folder
                 (id, library_id, path, name, missing, parent_id, num_audio_files, num_playlists,
                  image_files, images_updated_at, updated_at, created_at, hash)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11)",
            )
            .map_err(|e| format!("prepare folder insert: {e}"))?;
        for f in folders {
            let img_json = serde_json::to_string(&f.image_files).unwrap_or_else(|_| "[]".to_string());
            let img_ts = f.images_updated_at.as_ref().map(gotime::format).unwrap_or_else(|| gotime::ZERO.to_string());
            stmt.execute(params![f.id, f.library_id, f.path, f.name, f.parent_id, f.num_audio_files, f.num_playlists, img_json, img_ts, now, f.hash,])
                .map_err(|e| format!("insert folder {}: {e}", f.rel_path))?;
        }
    }

    // 2. Tags & library_tag
    {
        let mut t_stmt =
            tx.prepare("INSERT OR IGNORE INTO tag (id, tag_name, tag_value) VALUES (?1, ?2, ?3)").map_err(|e| format!("prepare tag insert: {e}"))?;
        let mut lt_stmt = tx
            .prepare(
                "INSERT OR IGNORE INTO library_tag (tag_id, library_id, album_count, media_file_count)
                 VALUES (?1, ?2, 0, 0)",
            )
            .map_err(|e| format!("prepare library_tag insert: {e}"))?;
        for t in tags.values() {
            t_stmt.execute(params![t.id, t.tag_name, t.tag_value]).map_err(|e| format!("insert tag: {e}"))?;
            lt_stmt.execute(params![t.id, library_id]).map_err(|e| format!("insert library_tag: {e}"))?;
        }
    }

    // 3. Artists & library_artist
    {
        let mut a_stmt = tx
            .prepare(
                "INSERT INTO artist
                 (id, name, full_text, biography, small_image_url, medium_image_url, large_image_url,
                  external_url, external_info_updated_at, order_artist_name, sort_artist_name,
                  mbz_artist_id, missing, similar_artists, updated_at, created_at, average_rating,
                  search_normalized, uploaded_image)
                 VALUES (?1, ?2, ?3, '', '', '', '', '', NULL, ?4, ?5, ?6, 0, '[]', ?7, ?7, 0.0, ?8, '')",
            )
            .map_err(|e| format!("prepare artist insert: {e}"))?;
        let mut la_stmt = tx
            .prepare("INSERT OR IGNORE INTO library_artist (library_id, artist_id, stats) VALUES (?1, ?2, '{}')")
            .map_err(|e| format!("prepare library_artist insert: {e}"))?;
        for a in artists {
            a_stmt
                .execute(params![a.id, a.name, a.full_text(), a.order_artist_name, a.sort_artist_name, a.mbz_artist_id, now, a.search_normalized(),])
                .map_err(|e| format!("insert artist {}: {e}", a.name))?;
            la_stmt.execute(params![library_id, a.id]).map_err(|e| format!("insert library_artist: {e}"))?;
        }
    }

    // 4. Albums + album_artists + album_tags
    {
        let mut al_stmt = tx
            .prepare(
                "INSERT INTO album
                 (id, name, embed_art_path, album_artist, min_year, max_year, compilation, song_count,
                  duration, genre, created_at, updated_at, full_text, album_artist_id, size,
                  description, small_image_url, medium_image_url, large_image_url, external_url,
                  external_info_updated_at, date, min_original_year, max_original_year, original_date,
                  release_date, releases, order_album_name, order_album_artist_name, sort_album_name,
                  sort_album_artist_name, catalog_num, comment, mbz_album_id, mbz_album_artist_id,
                  mbz_album_type, mbz_album_comment, discs, library_id, imported_at, missing,
                  mbz_release_group_id, tags, participants, folder_ids, explicit_status,
                  average_rating, search_participants, search_normalized, rg_album_gain, rg_album_peak)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, '', ?10, ?11, ?12, ?13, ?14,
                         '', '', '', '', '', NULL, ?15, ?16, ?17, ?18, ?19, 0, ?20, ?21, ?22, ?23,
                         ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34, ?35, ?36, ?37,
                         ?38, 0.0, ?39, ?40, ?41, ?42)",
            )
            .map_err(|e| format!("prepare album insert: {e}"))?;
        let mut aa_stmt = tx
            .prepare(
                "INSERT OR IGNORE INTO album_artists (album_id, artist_id, role, sub_role)
                 VALUES (?1, ?2, ?3, ?4)",
            )
            .map_err(|e| format!("prepare album_artists insert: {e}"))?;
        let mut at_stmt =
            tx.prepare("INSERT OR IGNORE INTO album_tags (album_id, tag_id) VALUES (?1, ?2)").map_err(|e| format!("prepare album_tags insert: {e}"))?;

        for al in albums {
            al_stmt
                .execute(params![
                    al.id,
                    al.name,
                    al.embed_art_path,
                    al.album_artist,
                    al.min_year,
                    al.max_year,
                    al.compilation,
                    al.song_count,
                    f64::from(al.duration),
                    gotime::format(&al.created_at),
                    gotime::format(&al.updated_at),
                    al.full_text(),
                    al.album_artist_id,
                    al.size,
                    al.date,
                    al.min_original_year,
                    al.max_original_year,
                    al.original_date,
                    al.release_date,
                    al.order_album_name,
                    al.order_album_artist_name,
                    al.sort_album_name,
                    al.sort_album_artist_name,
                    al.catalog_num,
                    al.comment,
                    al.mbz_album_id,
                    al.mbz_album_artist_id,
                    al.mbz_album_type,
                    al.mbz_album_comment,
                    al.discs_json(),
                    al.library_id,
                    gotime::format(&al.imported_at),
                    al.missing,
                    al.mbz_release_group_id,
                    al.tags.to_db_json(),
                    al.participants.to_db_json(),
                    al.folder_ids_json(),
                    al.explicit_status,
                    al.search_participants(),
                    al.search_normalized(),
                    al.rg_album_gain,
                    al.rg_album_peak,
                ])
                .map_err(|e| format!("insert album {}: {e}", al.name))?;

            for (role, list) in &al.participants.0 {
                for p in list {
                    aa_stmt.execute(params![al.id, p.artist.id, role, p.sub_role]).map_err(|e| format!("insert album_artists: {e}"))?;
                }
            }
            for g in al.tags.values("genre") {
                let tid = Tag::new("genre", g).id;
                at_stmt.execute(params![al.id, tid]).map_err(|e| format!("insert album_tags: {e}"))?;
            }
        }
    }

    // 5. MediaFiles + media_file_artists + media_file_tags
    {
        let mut mf_stmt = tx
            .prepare(
                "INSERT INTO media_file
                 (id, path, title, album, artist, artist_id, album_artist, album_id, has_cover_art,
                  track_number, disc_number, year, size, suffix, duration, bit_rate, genre,
                  compilation, created_at, updated_at, full_text, album_artist_id, date,
                  original_year, original_date, release_year, release_date, order_album_name,
                  order_album_artist_name, order_artist_name, sort_album_name, sort_artist_name,
                  sort_album_artist_name, sort_title, disc_subtitle, catalog_num, comment,
                  order_title, mbz_recording_id, mbz_album_id, mbz_artist_id, mbz_album_artist_id,
                  mbz_album_type, mbz_album_comment, mbz_release_track_id, channels, lyrics,
                  sample_rate, library_id, folder_id, pid, missing, mbz_release_group_id, tags,
                  participants, explicit_status, birth_time, rg_album_gain, rg_album_peak,
                  rg_track_gain, rg_track_peak, average_rating, search_participants,
                  search_normalized, codec, probe_data, bpm, bit_depth)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, '',
                         ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31,
                         ?32, ?33, ?34, ?35, ?36, ?37, ?38, ?39, ?40, ?41, ?42, ?43, ?44, ?45, ?46,
                         ?47, ?48, ?49, ?50, ?51, ?52, ?53, ?54, ?55, ?56, ?57, ?58, ?59, ?60, 0.0,
                         ?61, ?62, ?63, '', ?64, ?65)",
            )
            .map_err(|e| format!("prepare media_file insert: {e}"))?;
        let mut mfa_stmt = tx
            .prepare(
                "INSERT OR IGNORE INTO media_file_artists (media_file_id, artist_id, role, sub_role)
                 VALUES (?1, ?2, ?3, ?4)",
            )
            .map_err(|e| format!("prepare media_file_artists insert: {e}"))?;
        let mut mft_stmt = tx
            .prepare("INSERT OR IGNORE INTO media_file_tags (media_file_id, tag_id) VALUES (?1, ?2)")
            .map_err(|e| format!("prepare media_file_tags insert: {e}"))?;

        for m in tracks {
            mf_stmt
                .execute(params![
                    m.id,
                    m.path,
                    m.title,
                    m.album,
                    m.artist,
                    m.artist_id,
                    m.album_artist,
                    m.album_id,
                    m.has_cover_art,
                    m.track_number,
                    m.disc_number,
                    m.year,
                    m.size,
                    m.suffix,
                    f64::from(m.duration),
                    m.bit_rate,
                    m.compilation,
                    gotime::format(&m.created_at),
                    gotime::format(&m.updated_at),
                    m.full_text(append_subtitle),
                    m.album_artist_id,
                    m.date,
                    m.original_year,
                    m.original_date,
                    m.release_year,
                    m.release_date,
                    m.order_album_name,
                    m.order_album_artist_name,
                    m.order_artist_name,
                    m.sort_album_name,
                    m.sort_artist_name,
                    m.sort_album_artist_name,
                    m.sort_title,
                    m.disc_subtitle,
                    m.catalog_num,
                    m.comment,
                    m.order_title,
                    m.mbz_recording_id,
                    m.mbz_album_id,
                    m.mbz_artist_id,
                    m.mbz_album_artist_id,
                    m.mbz_album_type,
                    m.mbz_album_comment,
                    m.mbz_release_track_id,
                    m.channels,
                    m.lyrics,
                    m.sample_rate,
                    m.library_id,
                    m.folder_id,
                    m.pid,
                    m.missing,
                    m.mbz_release_group_id,
                    m.tags.to_db_json(),
                    m.participants.to_db_json(),
                    m.explicit_status,
                    gotime::format(&m.birth_time),
                    m.rg_album_gain,
                    m.rg_album_peak,
                    m.rg_track_gain,
                    m.rg_track_peak,
                    m.search_participants(),
                    m.search_normalized(append_subtitle),
                    m.codec,
                    m.bpm,
                    m.bit_depth,
                ])
                .map_err(|e| format!("insert media_file {}: {e}", m.path))?;

            for (role, list) in &m.participants.0 {
                for p in list {
                    mfa_stmt.execute(params![m.id, p.artist.id, role, p.sub_role]).map_err(|e| format!("insert media_file_artists: {e}"))?;
                }
            }
            for g in m.tags.values("genre") {
                let tid = Tag::new("genre", g).id;
                mft_stmt.execute(params![m.id, tid]).map_err(|e| format!("insert media_file_tags: {e}"))?;
            }
        }
    }

    // 6. Exact Navidrome RefreshStats SQL for library_artist (persistence/artist_repository.go:494-553)
    tx.execute_batch(
        "WITH artist_role_counters AS (
            SELECT mfa.artist_id, mf.library_id, mfa.role,
                   count(DISTINCT mf.album_id) AS album_count,
                   count(DISTINCT mf.id) AS count,
                   sum(mf.size) AS size
            FROM media_file_artists mfa
            JOIN media_file mf ON mfa.media_file_id = mf.id
            GROUP BY mfa.artist_id, mf.library_id, mfa.role
        ),
        artist_total_counters AS (
            SELECT mfa.artist_id, mf.library_id, 'total' AS role,
                   count(DISTINCT mf.album_id) AS album_count,
                   count(DISTINCT mf.id) AS count,
                   sum(mf.size) AS size
            FROM media_file_artists mfa
            JOIN media_file mf ON mfa.media_file_id = mf.id
            GROUP BY mfa.artist_id, mf.library_id
        ),
        artist_participant_counter AS (
            SELECT mfa.artist_id, mf.library_id, 'maincredit' AS role,
                   count(DISTINCT mf.album_id) AS album_count,
                   count(DISTINCT mf.id) AS count,
                   sum(mf.size) AS size
            FROM media_file_artists mfa
            JOIN media_file mf ON mfa.media_file_id = mf.id
            WHERE mfa.role IN ('albumartist', 'artist')
            GROUP BY mfa.artist_id, mf.library_id
        ),
        combined_counters AS (
            SELECT artist_id, library_id, role, album_count, count, size FROM artist_role_counters
            UNION ALL
            SELECT artist_id, library_id, role, album_count, count, size FROM artist_total_counters
            UNION ALL
            SELECT artist_id, library_id, role, album_count, count, size FROM artist_participant_counter
        ),
        library_artist_counters AS (
            SELECT artist_id, library_id,
                   json_group_object(role, json_object('a', album_count, 'm', count, 's', size)) AS counters
            FROM combined_counters
            GROUP BY artist_id, library_id
        )
        UPDATE library_artist
        SET stats = coalesce((SELECT counters FROM library_artist_counters lac
                              WHERE lac.artist_id = library_artist.artist_id
                                AND lac.library_id = library_artist.library_id), '{}');",
    )
    .map_err(|e| format!("refresh library_artist stats: {e}"))?;

    // 7. Exact Navidrome UpdateCounts SQL for library_tag (persistence/tag_repository.go:54-63)
    for table in ["album", "media_file"] {
        let sql = format!(
            "INSERT INTO library_tag (tag_id, library_id, {table}_count)
             SELECT jt.value AS tag_id, {table}.library_id, count(DISTINCT {table}.id) AS {table}_count
             FROM {table}
             JOIN json_tree({table}.tags, '$.genre') AS jt ON jt.atom IS NOT NULL AND jt.key = 'id'
             JOIN tag ON tag.id = jt.value
             GROUP BY jt.value, {table}.library_id
             ON CONFLICT (tag_id, library_id)
             DO UPDATE SET {table}_count = excluded.{table}_count;"
        );
        tx.execute_batch(&sql).map_err(|e| format!("update library_tag counts for {table}: {e}"))?;
    }

    // 8. Exact Navidrome library RefreshStats (persistence/library_repository.go:186-240)
    tx.execute(
        "UPDATE library SET
            total_songs = (SELECT count(*) FROM media_file WHERE library_id = ?1 AND missing = 0),
            total_albums = (SELECT count(*) FROM album WHERE library_id = ?1 AND missing = 0),
            total_artists = (SELECT count(*) FROM library_artist la JOIN artist a ON la.artist_id = a.id
                             WHERE la.library_id = ?1 AND a.missing = 0),
            total_folders = (SELECT count(*) FROM folder WHERE library_id = ?1 AND missing = 0 AND num_audio_files > 0),
            total_files = (SELECT ifnull(sum(num_audio_files + num_playlists + json_array_length(image_files)), 0)
                           FROM folder WHERE library_id = ?1 AND missing = 0),
            total_missing_files = (SELECT count(*) FROM media_file WHERE library_id = ?1 AND missing = 1),
            total_size = (SELECT ifnull(sum(size), 0) FROM album WHERE library_id = ?1 AND missing = 0),
            total_duration = (SELECT ifnull(sum(duration), 0.0) FROM album WHERE library_id = ?1 AND missing = 0),
            updated_at = ?2,
            last_scan_at = ?2
         WHERE id = ?1",
        params![library_id, now],
    )
    .map_err(|e| format!("refresh library stats: {e}"))?;

    tx.commit().map_err(|e| format!("commit temp DB tx: {e}"))?;
    Ok(())
}

/// Helper to load `path -> id` map from `media_file` for a given library.
pub fn media_file_path_to_id(conn: &Connection, library_id: i32) -> Result<HashMap<String, String>, String> {
    let mut stmt = conn.prepare("SELECT path, id FROM media_file WHERE library_id = ?1 AND missing = 0").map_err(|e| format!("prepare path->id query: {e}"))?;
    let rows = stmt.query_map([library_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(|e| format!("query path->id: {e}"))?;
    let mut map = HashMap::new();
    for r in rows {
        let (p, id) = r.map_err(|e| e.to_string())?;
        map.insert(p, id);
    }
    Ok(map)
}
