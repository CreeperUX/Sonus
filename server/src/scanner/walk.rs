//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! Read-only directory tree walker matching `scanner/walk_dir_tree.go`, `folder_entry.go`,
//! `ignore_checker.go`, and `model/file_types.go`, plus DFF inclusion (owner decision) and
//! strict symlink containment within the library root (security boundary).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Local, Timelike, Utc};
use md5::{Digest, Md5};

use super::config::{FolderIdStyle, ScannerConfig};
use super::metadata::{FileMeta, folder_id};

/// Maximum symlink indirections allowed when following links (matches Go `maxSymlinkHops = 40`).
pub const MAX_SYMLINK_HOPS: usize = 40;

const IGNORED_DIRS: &[&str] = &["$RECYCLE.BIN", "#snapshot", "@Recycle", "@eaDir", "@Recently-Snapshot", ".git", ".streams", "lost+found"];

/// Supported audio file extensions (Navidrome `mime_types.yaml` + `.dff`).
pub fn is_audio_file(name: &str) -> bool {
    let ext = Path::new(name).extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "mp3"
            | "mp2"
            | "mpga"
            | "ogg"
            | "oga"
            | "opus"
            | "aac"
            | "m4a"
            | "m4b"
            | "m4p"
            | "m4r"
            | "alac"
            | "flac"
            | "wav"
            | "aif"
            | "aiff"
            | "aifc"
            | "wma"
            | "ape"
            | "wv"
            | "wvp"
            | "mpc"
            | "dsf"
            | "dff"
            | "tta"
            | "tak"
            | "shn"
            | "spx"
    )
}

pub fn is_image_file(name: &str) -> bool {
    let ext = Path::new(name).extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "avif" | "tif" | "tiff" | "svg")
}

pub fn is_valid_playlist(name: &str) -> bool {
    let ext = Path::new(name).extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "m3u" | "m3u8" | "nsp")
}

pub fn is_dir_ignored(name: &str) -> bool {
    IGNORED_DIRS.iter().any(|d| d.eq_ignore_ascii_case(name))
}

/// Ported from `scanner/walk_dir_tree.go:isDotEntry`.
/// `".hidden"` is hidden; `"."`, `".."`, `"...Album"` are NOT hidden.
pub fn is_dot_entry(name: &str) -> bool {
    name != "." && name.starts_with('.') && !name.starts_with("..")
}

pub fn is_ignored_entry(name: &str, is_dir: bool, ignore_dot_folders: bool) -> bool {
    if is_dir && is_dir_ignored(name) {
        return true;
    }
    is_dot_entry(name) && (!is_dir || ignore_dot_folders)
}

/// Discovered audio file inside a walked folder.
#[derive(Debug, Clone)]
pub struct WalkedAudioFile {
    /// Library-relative slash path (`"Kenji Mori/Twin Discs/CD1/01 - Side A Opening.m4a"`).
    pub rel_path: String,
    /// Actual filesystem path (already verified inside canonical library root).
    pub fs_path: PathBuf,
    /// File name inside the folder.
    pub name: String,
    pub meta: FileMeta,
}

/// Discovered folder matching Navidrome's `model.Folder` + `folderEntry`.
#[derive(Debug, Clone)]
pub struct WalkedFolder {
    pub id: String,
    pub library_id: i32,
    /// Slash-form parent directory path (`""` for root `"."`, `"."` for top-level child, `"A/B"` for `"A/B/C"`).
    pub path: String,
    /// Folder basename (`"."` for root).
    pub name: String,
    /// Library-relative full slash path (`"."` for root, `"A/B/C"` for child).
    pub rel_path: String,
    pub parent_id: String,
    pub num_audio_files: i32,
    pub num_playlists: i32,
    pub num_sub_folders: usize,
    pub image_files: Vec<String>,
    pub images_updated_at: Option<DateTime<Local>>,
    pub mod_time: DateTime<Local>,
    pub hash: String,
    pub audio_files: Vec<WalkedAudioFile>,
}

impl WalkedFolder {
    pub fn is_empty(&self) -> bool {
        self.audio_files.is_empty() && self.image_files.is_empty() && self.num_playlists == 0 && self.num_sub_folders == 0
    }
}

#[derive(Debug, Default)]
pub struct WalkResult {
    pub folders: Vec<WalkedFolder>,
    pub warnings: Vec<String>,
    pub skipped_symlinks: usize,
}

/// Simple `.ndignore` matcher supporting empty-file (`**/*`), `#` comments, `*`, `?`, `**`,
/// trailing `/` (directory-only), and `!` negation.
#[derive(Debug, Clone)]
struct IgnoreLayer {
    base_rel: String,
    ignore_all: bool,
    rules: Vec<IgnoreRule>,
}

#[derive(Debug, Clone)]
struct IgnoreRule {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    pattern: String,
}

impl IgnoreLayer {
    fn from_ndignore_file(dir_fs: &Path, base_rel: &str) -> Option<Self> {
        let p = dir_fs.join(".ndignore");
        let meta = fs::metadata(&p).ok()?;
        if !meta.is_file() {
            return None;
        }
        let content = fs::read_to_string(&p).ok()?;
        let mut rules = Vec::new();
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (negated, rest) = match line.strip_prefix('!') {
                Some(r) => (true, r),
                None => (false, line),
            };
            let (dir_only, rest) = match rest.strip_suffix('/') {
                Some(r) => (true, r),
                None => (false, rest),
            };
            let (anchored, pat) = match rest.strip_prefix('/') {
                Some(r) => (true, r),
                None => (rest.contains('/'), rest),
            };
            if !pat.is_empty() {
                rules.push(IgnoreRule { negated, dir_only, anchored, pattern: pat.to_string() });
            }
        }
        let ignore_all = rules.is_empty();
        Some(Self { base_rel: base_rel.to_string(), ignore_all, rules })
    }

    fn matches(&self, rel_path: &str, name: &str, is_dir: bool) -> Option<bool> {
        // Compute path relative to this layer's base directory
        let sub = if self.base_rel == "." { rel_path } else { rel_path.strip_prefix(&format!("{}/", self.base_rel))? };
        if self.ignore_all {
            return Some(true);
        }
        let mut decision: Option<bool> = None;
        for rule in &self.rules {
            if rule.dir_only && !is_dir {
                continue;
            }
            let target = if rule.anchored { sub } else { name };
            if glob_match(&rule.pattern, target) || (!rule.anchored && glob_match(&rule.pattern, sub)) {
                decision = Some(!rule.negated);
            }
        }
        decision
    }
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob_match_slice(&p, &t)
}

fn glob_match_slice(p: &[char], t: &[char]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;
    let mut double_star = false;

    while ti < t.len() {
        if pi + 1 < p.len() && p[pi] == '*' && p[pi + 1] == '*' {
            star_pi = Some(pi + 2);
            star_ti = ti;
            double_star = true;
            pi += 2;
            if pi < p.len() && p[pi] == '/' {
                pi += 1;
                star_pi = Some(pi);
            }
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi + 1);
            star_ti = ti;
            double_star = false;
            pi += 1;
        } else if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            if !double_star && t[star_ti] == '/' {
                return false;
            }
            star_ti += 1;
            ti = star_ti;
            pi = sp;
        } else {
            return false;
        }
    }
    while pi < p.len() && (p[pi] == '*' || p[pi] == '/') {
        if p[pi] == '*' {
            pi += 1;
        } else {
            break;
        }
    }
    pi == p.len()
}

/// Walks `library_root` read-only in post-order matching Navidrome's `walkDirTree`, enforcing
/// strict symlink containment inside `library_root`.
pub fn walk_library(library_root: &Path, library_id: i32, cfg: &ScannerConfig, style: FolderIdStyle) -> Result<WalkResult, String> {
    let canonical_root = fs::canonicalize(library_root).map_err(|e| format!("cannot canonicalize music folder {}: {e}", library_root.display()))?;
    if !canonical_root.is_dir() {
        return Err(format!("music folder is not a directory: {}", library_root.display()));
    }

    let mut result = WalkResult::default();
    let mut visited_dirs = HashSet::<PathBuf>::new();
    visited_dirs.insert(canonical_root.clone());
    let mut ignore_stack = Vec::<IgnoreLayer>::new();

    walk_dir(&canonical_root, library_root, ".", library_id, cfg, style, &mut visited_dirs, &mut ignore_stack, &mut result);

    Ok(result)
}

#[allow(clippy::too_many_arguments)]
fn walk_dir(
    canonical_root: &Path,
    dir_fs: &Path,
    rel_path: &str,
    library_id: i32,
    cfg: &ScannerConfig,
    style: FolderIdStyle,
    visited_dirs: &mut HashSet<PathBuf>,
    ignore_stack: &mut Vec<IgnoreLayer>,
    result: &mut WalkResult,
) {
    let pushed_ignore = if let Some(layer) = IgnoreLayer::from_ndignore_file(dir_fs, rel_path) {
        ignore_stack.push(layer);
        true
    } else {
        false
    };

    let dir_meta = match fs::metadata(dir_fs) {
        Ok(m) => m,
        Err(e) => {
            result.warnings.push(format!("stat dir {rel_path}: {e}"));
            if pushed_ignore {
                ignore_stack.pop();
            }
            return;
        }
    };
    let mut folder_mod_time = sys_to_local(dir_meta.modified().ok());

    let read_dir = match fs::read_dir(dir_fs) {
        Ok(rd) => rd,
        Err(e) => {
            result.warnings.push(format!("read dir {rel_path}: {e}"));
            if pushed_ignore {
                ignore_stack.pop();
            }
            return;
        }
    };

    let mut entries: Vec<(String, PathBuf, fs::FileType)> = Vec::new();
    for entry_res in read_dir {
        let Ok(entry) = entry_res else { continue };
        let Ok(name) = entry.file_name().into_string() else { continue };
        let Ok(ft) = entry.file_type() else { continue };
        entries.push((name, entry.path(), ft));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut children: Vec<(String, PathBuf)> = Vec::new();
    let mut audio_files = Vec::<WalkedAudioFile>::new();
    let mut image_entries = BTreeMap::<String, (u64, DateTime<Local>)>::new();
    let mut playlist_entries = BTreeMap::<String, (u64, DateTime<Local>)>::new();
    let mut audio_hash_entries = BTreeMap::<String, (u64, DateTime<Local>)>::new();
    let mut images_updated_at: Option<DateTime<Local>> = None;

    for (name, full_path, ft) in entries {
        let entry_rel = if rel_path == "." { name.clone() } else { format!("{rel_path}/{name}") };

        let is_symlink = ft.is_symlink();
        let (resolved_path, target_meta, is_dir) = if is_symlink {
            if !cfg.follow_symlinks {
                result.skipped_symlinks += 1;
                continue;
            }
            match resolve_safe_symlink(&full_path, canonical_root) {
                Ok((canon, meta)) => {
                    let is_d = meta.is_dir();
                    (canon, meta, is_d)
                }
                Err(reason) => {
                    result.skipped_symlinks += 1;
                    result.warnings.push(format!("skipping symlink {entry_rel}: {reason}"));
                    continue;
                }
            }
        } else {
            let Ok(meta) = fs::metadata(&full_path) else {
                result.warnings.push(format!("stat {entry_rel}: unreadable"));
                continue;
            };
            let is_d = meta.is_dir();
            (full_path.clone(), meta, is_d)
        };

        if should_ignore(ignore_stack, &entry_rel, &name, is_dir) {
            continue;
        }
        if is_ignored_entry(&name, is_dir, cfg.ignore_dot_folders) {
            continue;
        }

        if is_dir {
            let canon_dir = match fs::canonicalize(&resolved_path) {
                Ok(c) => c,
                Err(_) => continue,
            };
            if !canon_dir.starts_with(canonical_root) {
                result.skipped_symlinks += 1;
                result.warnings.push(format!("skipping directory outside library root: {entry_rel}"));
                continue;
            }
            if !visited_dirs.insert(canon_dir) {
                result.skipped_symlinks += 1;
                result.warnings.push(format!("skipping symlink directory cycle: {entry_rel}"));
                continue;
            }
            if fs::read_dir(&resolved_path).is_ok() {
                children.push((entry_rel, resolved_path));
            }
        } else {
            let mod_t = sys_to_local(target_meta.modified().ok());
            let birth_t = target_meta.created().ok().map(|t| sys_to_local(Some(t))).unwrap_or(mod_t);
            if mod_t > folder_mod_time {
                folder_mod_time = mod_t;
            }
            // Classify by target filename if symlink (matches Go resolveEntryName)
            let classify_name = if is_symlink { resolved_path.file_name().and_then(|s| s.to_str()).unwrap_or(&name).to_string() } else { name.clone() };

            let sz = target_meta.len();
            if is_audio_file(&classify_name) {
                audio_hash_entries.insert(name.clone(), (sz, mod_t));
                audio_files.push(WalkedAudioFile {
                    rel_path: entry_rel,
                    fs_path: resolved_path,
                    name,
                    meta: FileMeta { size: sz as i64, mod_time: mod_t, birth_time: birth_t },
                });
            } else if is_valid_playlist(&classify_name) {
                playlist_entries.insert(name, (sz, mod_t));
            } else if is_image_file(&classify_name) {
                image_entries.insert(name, (sz, mod_t));
                let candidate = if mod_t > folder_mod_time { mod_t } else { folder_mod_time };
                images_updated_at = Some(match images_updated_at {
                    Some(prev) if prev > candidate => prev,
                    _ => candidate,
                });
            }
        }
    }

    let num_sub_folders = children.len();
    for (child_rel, child_fs) in children {
        walk_dir(canonical_root, &child_fs, &child_rel, library_id, cfg, style, visited_dirs, ignore_stack, result);
    }

    let (parent_dir, folder_name, parent_id) = split_folder_rel(rel_path, library_id, style);
    let fid = folder_id(library_id, rel_path, style);
    let hash = compute_folder_hash(
        folder_mod_time,
        playlist_entries.len(),
        num_sub_folders,
        images_updated_at,
        &audio_hash_entries,
        &image_entries,
        &playlist_entries,
    );
    let mut image_files: Vec<String> = image_entries.keys().cloned().collect();
    image_files.sort();

    let walked = WalkedFolder {
        id: fid,
        library_id,
        path: parent_dir,
        name: folder_name,
        rel_path: rel_path.to_string(),
        parent_id,
        num_audio_files: audio_files.len() as i32,
        num_playlists: playlist_entries.len() as i32,
        num_sub_folders,
        image_files,
        images_updated_at,
        mod_time: folder_mod_time,
        hash,
        audio_files,
    };

    // Match phase_1_folders.go: skip completely empty leaf folders (no files & no subfolders)
    if !walked.is_empty() {
        result.folders.push(walked);
    }

    if pushed_ignore {
        ignore_stack.pop();
    }
}

fn should_ignore(stack: &[IgnoreLayer], rel_path: &str, name: &str, is_dir: bool) -> bool {
    let mut ignored = false;
    for layer in stack {
        if let Some(decision) = layer.matches(rel_path, name, is_dir) {
            ignored = decision;
        }
    }
    ignored
}

/// Resolves a symlink chain with hop limit `MAX_SYMLINK_HOPS` and verifies the canonical target
/// stays strictly inside `canonical_root` (preventing symlink-escape reads).
fn resolve_safe_symlink(path: &Path, canonical_root: &Path) -> Result<(PathBuf, fs::Metadata), String> {
    let mut cur = path.to_path_buf();
    for _ in 0..MAX_SYMLINK_HOPS {
        let meta = fs::symlink_metadata(&cur).map_err(|e| format!("lstat failed: {e}"))?;
        if !meta.file_type().is_symlink() {
            break;
        }
        let target = fs::read_link(&cur).map_err(|e| format!("readlink failed: {e}"))?;
        cur = if target.is_absolute() { target } else { cur.parent().unwrap_or(canonical_root).join(target) };
    }
    let final_lstat = fs::symlink_metadata(&cur).map_err(|e| format!("target unreadable: {e}"))?;
    if final_lstat.file_type().is_symlink() {
        return Err(format!("exceeded {MAX_SYMLINK_HOPS} symlink hops"));
    }
    let canon = fs::canonicalize(&cur).map_err(|e| format!("canonicalize target failed: {e}"))?;
    if !canon.starts_with(canonical_root) {
        return Err("symlink escapes library root".to_string());
    }
    let meta = fs::metadata(&canon).map_err(|e| format!("stat target failed: {e}"))?;
    Ok((canon, meta))
}

fn split_folder_rel(rel_path: &str, library_id: i32, style: FolderIdStyle) -> (String, String, String) {
    if rel_path == "." || rel_path.is_empty() {
        return (String::new(), ".".to_string(), String::new());
    }
    match rel_path.rfind('/') {
        Some(idx) => {
            let dir = &rel_path[..idx];
            let name = &rel_path[idx + 1..];
            let pid = folder_id(library_id, dir, style);
            (dir.to_string(), name.to_string(), pid)
        }
        None => {
            let pid = folder_id(library_id, ".", style);
            (".".to_string(), rel_path.to_string(), pid)
        }
    }
}

fn sys_to_local(st: Option<SystemTime>) -> DateTime<Local> {
    st.map(DateTime::<Local>::from).unwrap_or_else(Local::now)
}

/// Formats UTC time matching Go's `time.Time.UTC().String()` (`2006-01-02 15:04:05.999999999 +0000 UTC`).
fn go_utc_string(t: Option<DateTime<Local>>) -> String {
    match t {
        None => "0001-01-01 00:00:00 +0000 UTC".to_string(),
        Some(dt) => {
            let u: DateTime<Utc> = dt.with_timezone(&Utc);
            let mut s = u.format("%Y-%m-%d %H:%M:%S").to_string();
            let nanos = u.nanosecond() % 1_000_000_000;
            if nanos != 0 {
                let digits = format!("{nanos:09}");
                s.push('.');
                s.push_str(digits.trim_end_matches('0'));
            }
            s.push_str(" +0000 UTC");
            s
        }
    }
}

fn compute_folder_hash(
    mod_time: DateTime<Local>,
    num_playlists: usize,
    num_sub_folders: usize,
    images_updated_at: Option<DateTime<Local>>,
    audio: &BTreeMap<String, (u64, DateTime<Local>)>,
    images: &BTreeMap<String, (u64, DateTime<Local>)>,
    playlists: &BTreeMap<String, (u64, DateTime<Local>)>,
) -> String {
    let mut h = Md5::new();
    let head = format!("{}:{}:{}:{}", go_utc_string(Some(mod_time)), num_playlists, num_sub_folders, go_utc_string(images_updated_at));
    h.update(head.as_bytes());
    for map in [audio, images, playlists] {
        for (k, (sz, mt)) in map {
            h.update(k.as_bytes());
            h.update(format!(":{sz}:{}", go_utc_string(Some(*mt))).as_bytes());
        }
    }
    let digest: [u8; 16] = h.finalize().into();
    crate::secrets::hex(&digest)
}
