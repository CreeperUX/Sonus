//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! Read-only directory tree walker matching `scanner/walk_dir_tree.go`, `folder_entry.go`,
//! `ignore_checker.go` (with `github.com/sabhiram/go-gitignore`), `model/file_types.go` and
//! `resources/mime_types.yaml`, plus DFF inclusion (owner decision) and strict symlink containment
//! within the library root (security boundary).
//!
//! What a walk returns is what the frozen Go's full scan leaves in the `folder` table: every folder it
//! reaches, then one pass of its garbage collector (`persistence/folder_repository.go:purgeEmpty`), which
//! deletes the folders that have no audio, playlist or image files and that no other folder names as
//! its parent.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

use chrono::{DateTime, Local, Timelike, Utc};
use md5::{Digest, Md5};
use regex::{NoExpand, Regex};

use super::config::{FolderIdStyle, ScannerConfig};
use super::metadata::{FileMeta, folder_id};

/// Maximum symlink indirections allowed when following links (matches Go `maxSymlinkHops = 40`).
pub const MAX_SYMLINK_HOPS: usize = 40;

const IGNORED_DIRS: &[&str] = &["$RECYCLE.BIN", "#snapshot", "@Recycle", "@eaDir", "@Recently-Snapshot", ".git", ".streams", "lost+found"];

/// The `audio/*` extensions of the frozen Navidrome's `resources/mime_types.yaml`, without the playlist types
/// it excludes (`.m3u` is `audio/x-mpegurl`, `.pls` is `audio/x-scpls`), plus the `audio/*` entries of Go's
/// built-in MIME table (`mime/type.go`, `builtinTypesLower`, Go 1.27) that the yaml lacks: `.weba`. Go's
/// `mime.TypeByExtension` also reads the operating system's tables (`/etc/mime.types` and the like on Linux,
/// the registry on Windows); this list does not (see `docs/scanner.md` §1.2).
pub const GO_AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "ogg", "oga", "opus", "aac", "alac", "m4a", "m4b", "flac", "wav", "wma", "ape", "mpc", "shn", "aif", "aiff", "dsf", "wv", "wvp", "tak", "mka",
    "weba",
];

/// The `image/*` extensions of the same yaml, plus those of Go's built-in MIME table (measured: the frozen Go
/// lists `cover.svg`, `folder.avif`, `back.tif`, `fav.ico`, `art.apng` and `scan.jfif` as images).
pub const GO_IMAGE_EXTENSIONS: &[&str] =
    &["gif", "jpg", "jpeg", "webp", "png", "bmp", "jxl", "heic", "heif", "apng", "avif", "ico", "jfif", "pjp", "pjpeg", "svg", "tif", "tiff", "xbm"];

/// Which audio formats a scan walks and imports.
///
/// - Default: Go's list plus `.dff` (owner decision). `.tak` is in Go's list, so Go counts it in its folder
///   (and in the folder's hash), but TagLib cannot open it, so Go never imports it: neither does this scan.
///   `.tta` is not in Go's list at all.
/// - `with_tak_tta`: also walk `.tta` and import `.tak`/`.tta` with the pure-Rust parsers (whether they
///   join the library is the owner's call, `docs/scanner.md` §7 decision 8).
/// - `go_formats_only`: walk exactly what Go walks (no `.dff`), so a run can demand zero differences.
/// - `go_reads_dff`: the Go database to compare with was made by a Navidrome that reads `.dff` (its
///   `resources/mime_types.yaml` overlaid with `.dff: audio/x-dff`; go-taglib reads DSDIFF), so DFF is held
///   to Go's values like any other format instead of being a new one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FormatPolicy {
    pub with_tak_tta: bool,
    pub go_formats_only: bool,
    pub go_reads_dff: bool,
}

impl FormatPolicy {
    /// Whether a lowercase extension (without the dot) is an audio file for this scan.
    pub fn is_audio_ext(&self, ext: &str) -> bool {
        GO_AUDIO_EXTENSIONS.contains(&ext) || (!self.go_formats_only && (ext == "dff" || (self.with_tak_tta && ext == "tta")))
    }

    /// Whether an audio file with this extension gets a `media_file` row.
    pub fn imports_ext(&self, ext: &str) -> bool {
        self.is_audio_ext(ext) && (ext != "tak" || self.with_tak_tta)
    }

    /// Formats the Go side never imports, so their rows (and what they add to albums, artists, tags,
    /// folders and the library's totals) only exist on the Rust side.
    pub fn is_new_format_ext(&self, ext: &str) -> bool {
        match ext {
            "dff" => !self.go_reads_dff,
            "tak" | "tta" => true,
            _ => false,
        }
    }

    /// Whether Go counts a file with this extension in its folder (and the folder's hash).
    pub fn go_counts_ext(&self, ext: &str) -> bool {
        GO_AUDIO_EXTENSIONS.contains(&ext) || (self.go_reads_dff && ext == "dff")
    }
}

fn lower_ext(name: &str) -> String {
    // Go's `filepath.Ext`: the suffix from the last dot of the final element.
    match name.rfind('.') {
        Some(i) => name[i + 1..].to_ascii_lowercase(),
        None => String::new(),
    }
}

/// Audio file by Go's list plus `.dff` (the default policy).
pub fn is_audio_file(name: &str) -> bool {
    FormatPolicy::default().is_audio_ext(&lower_ext(name))
}

pub fn is_image_file(name: &str) -> bool {
    GO_IMAGE_EXTENSIONS.contains(&lower_ext(name).as_str())
}

pub fn is_valid_playlist(name: &str) -> bool {
    matches!(lower_ext(name).as_str(), "m3u" | "m3u8" | "nsp")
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

/// Whether a scan of the library at `music` walks `dir` (there already, or once it is made): the folder is the
/// library's or inside it, as written or with its links resolved, and nothing keeps a scan from it (a folder on the way
/// that every scan skips, or the `.ndignore` files there now, for FLAC and Ogg files alike). For the folders this server
/// fills itself: files it writes there would come into the library as songs. A folder mounted twice, in the library and
/// elsewhere, is not recognized: its two paths have nothing in common.
pub fn walks_into(music: &Path, dir: &Path, ignore_dot_folders: bool) -> bool {
    let inside = |music: PathBuf, dir: PathBuf| {
        let Ok(rest) = dir.strip_prefix(&music) else { return false };
        let parts: Vec<String> = rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        if parts.iter().any(|part| is_ignored_entry(part, true, ignore_dot_folders)) {
            return false;
        }
        let mut ndignore = NdignoreCache::default();
        !["aB/x.flac", "aB/x.ogg"].iter().all(|file| ndignore.ignores(&music, &[parts.join("/").as_str(), file].join("/")))
    };
    let absolute = |p: &Path| {
        let p = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
        super::live::lexical_clean(&p).unwrap_or(p)
    };
    // as written too: Navidrome follows a link in the library, whose real folder is elsewhere
    inside(real_path(music), real_path(dir)) || inside(absolute(music), absolute(dir))
}

/// `path` with its links resolved as far as it exists; what is not there yet is kept as it is written.
fn real_path(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    for there in path.ancestors() {
        if let Ok(real) = fs::canonicalize(there) {
            return match path.strip_prefix(there) {
                Ok(rest) if !rest.as_os_str().is_empty() => real.join(rest),
                _ => real,
            };
        }
    }
    path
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
    /// The directory entry's own modification time (a symbolic link's, not its target's): what Go's quick scan
    /// compares with the row's `updated_at` to decide whether to read the file again (`af.Info()`).
    pub entry_mod_time: DateTime<Local>,
    /// False for files Go counts in the folder but never imports (`.tak` unless `with_tak_tta`).
    pub import: bool,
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
    /// When the folder holds files of formats Go never counts (`.dff`, `.tta`): its audio-file count and
    /// hash as Go computes them, without those files.
    pub go_view: Option<(i32, String)>,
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
    /// Directory entries whose names are not valid Unicode (Go reads them; this scan cannot yet).
    pub non_utf8_names: usize,
    /// Entries that could not be stat-ed: this walk skips the entry, Go skips its whole folder (and so the folders below
    /// it, which its scan then marks missing: `walk_dir_tree.go::loadDir`).
    pub unreadable_entries: usize,
    /// Symbolic links Go follows and this walk does not: with `FollowSymlinks` on, a target outside the library root or a
    /// directory cycle; with it off, a directory link on Windows (it may be a junction, which Go walks as a folder). A
    /// dangling link, a link loop or too many hops Go skips too (`isDirOrSymlinkToDir`, `resolveEntryName`): those are
    /// only in `skipped_symlinks`.
    pub symlinks_not_followed: usize,
    /// Folders the frozen Go's garbage collector would delete after its full scan.
    pub purged_empty_folders: usize,
    /// Audio files found, by lowercase extension.
    pub audio_by_ext: BTreeMap<String, usize>,
    /// Files that are neither audio, image nor playlist (and not hidden), by lowercase extension (`""` when
    /// there is none): what is in the library folder but never imported (`.ncm`, `.cue`, `.iso`, ...).
    pub other_by_ext: BTreeMap<String, usize>,
}

// ---------------------------------------------------------------- .ndignore (go-gitignore)

/// One compiled `.ndignore` line, as `github.com/sabhiram/go-gitignore` compiles it (`getPatternFromLine`).
#[derive(Debug, Clone)]
struct IgnorePattern {
    regex: Regex,
    negate: bool,
}

static RX_ESCAPED_LEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\#|\!)").expect("regex"));
static RX_DIR_GLOB_EXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([^/+])/.*\*\.").expect("regex"));
static RX_DOT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.").expect("regex"));
static RX_SLASH_STARSTAR_SLASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/\*\*/").expect("regex"));
static RX_STARSTAR_SLASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*\*/").expect("regex"));
static RX_SLASH_STARSTAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/\*\*").expect("regex"));
static RX_ESCAPED_STAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\\*").expect("regex"));
static RX_STAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*").expect("regex"));

/// Port of go-gitignore's `getPatternFromLine`, quirks included (`?` matches a literal `?`, other regex
/// characters pass through, a pattern that does not compile is dropped).
fn compile_ignore_line(line: &str) -> Option<IgnorePattern> {
    const MAGIC_STAR: &str = "#$~";
    let line = line.trim_end_matches('\r');
    if line.starts_with('#') {
        return None;
    }
    let mut line = line.trim_matches(' ').to_string();
    if line.is_empty() {
        return None;
    }
    let mut negate = false;
    if let Some(rest) = line.strip_prefix('!') {
        negate = true;
        line = rest.to_string();
    }
    if RX_ESCAPED_LEAD.is_match(&line) {
        line = line[1..].to_string();
    }
    if RX_DIR_GLOB_EXT.is_match(&line) && !line.starts_with('/') {
        line = format!("/{line}");
    }
    line = RX_DOT.replace_all(&line, NoExpand(r"\.")).into_owned();
    if line.starts_with("/**/") {
        line = line[1..].to_string();
    }
    line = RX_SLASH_STARSTAR_SLASH.replace_all(&line, NoExpand("(/|/.+/)")).into_owned();
    line = RX_STARSTAR_SLASH.replace_all(&line, NoExpand(&format!("(|.{MAGIC_STAR}/)"))).into_owned();
    line = RX_SLASH_STARSTAR.replace_all(&line, NoExpand(&format!("(|/.{MAGIC_STAR})"))).into_owned();
    line = RX_ESCAPED_STAR.replace_all(&line, NoExpand(&format!(r"\{MAGIC_STAR}"))).into_owned();
    line = RX_STAR.replace_all(&line, NoExpand("([^/]*)")).into_owned();
    line = line.replace('?', r"\?");
    line = line.replace(MAGIC_STAR, "*");
    let mut expr = if line.ends_with('/') { format!("{line}(|.*)$") } else { format!("{line}(|/.*)$") };
    expr = match expr.strip_prefix('/') {
        Some(rest) => format!("^(|/){rest}"),
        None => format!("^(|.*/){expr}"),
    };
    Regex::new(&expr).ok().map(|regex| IgnorePattern { regex, negate })
}

/// The `.ndignore` lines in effect: every file from the library root down to the current folder, flattened
/// in that order and matched against library-relative paths (`scanner/ignore_checker.go`).
#[derive(Debug, Default)]
struct IgnoreChecker {
    stack: Vec<Vec<IgnorePattern>>,
    /// The library's folder, canonical: a `.ndignore` that is a link is read only when it leads to a file inside it.
    root: Option<PathBuf>,
    /// `.ndignore` links to a file outside the library, not read here: Go reads them.
    links_not_followed: usize,
}

impl IgnoreChecker {
    fn in_library(root: PathBuf) -> IgnoreChecker {
        IgnoreChecker { root: Some(root), ..IgnoreChecker::default() }
    }

    /// Loads `<dir>/.ndignore` (an empty file means `**/*`) and pushes its lines. Read within bounds and without
    /// blocking (`read_capped`); a link is followed, as Go follows it, but only to a plain file inside the library.
    fn push(&mut self, dir_fs: &Path) {
        let p = dir_fs.join(".ndignore");
        let read = |file: &Path| super::playlists::read_capped(file, NDIGNORE_LIMIT).map(|(bytes, _)| ndignore_patterns(&bytes)).unwrap_or_default();
        let patterns = match fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_file() => read(&p),
            Ok(m) if m.file_type().is_symlink() => match fs::canonicalize(&p) {
                Ok(real) if real.is_file() && self.root.as_ref().is_none_or(|root| real.starts_with(root)) => read(&real),
                // a link to a folder, or to nothing: Go finds no file to read either
                Ok(real) if !real.is_file() => Vec::new(),
                Err(_) => Vec::new(),
                _ => {
                    self.links_not_followed += 1;
                    Vec::new()
                }
            },
            _ => Vec::new(),
        };
        self.stack.push(patterns);
    }

    fn pop(&mut self) {
        self.stack.pop();
    }

    /// go-gitignore's `MatchesPath`: the last matching line decides, but a negation only clears a match.
    fn should_ignore(&self, rel_path: &str) -> bool {
        if rel_path.is_empty() || rel_path == "." {
            return false;
        }
        let mut matched = false;
        for p in self.stack.iter().flatten() {
            if p.regex.is_match(rel_path) {
                if !p.negate {
                    matched = true;
                } else if matched {
                    matched = false;
                }
            }
        }
        matched
    }
}

/// Whether `rel_path` (library-relative, `/`-separated) is ignored by these `.ndignore` contents, given from
/// the library root down. For tests and `inspect`-style tooling.
pub fn ndignore_matches(ndignore_files: &[&str], rel_path: &str) -> bool {
    let mut checker = IgnoreChecker::default();
    for content in ndignore_files {
        let lines: Vec<&str> = content.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
        let patterns =
            if lines.is_empty() { compile_ignore_line("**/*").into_iter().collect() } else { lines.into_iter().filter_map(compile_ignore_line).collect() };
        checker.stack.push(patterns);
    }
    checker.should_ignore(rel_path)
}

/// An `.ndignore` file's patterns: `bufio.Scanner` lines, each trimmed of white space, blank lines and comments
/// dropped; none left means `**/*`.
fn ndignore_patterns(bytes: &[u8]) -> Vec<IgnorePattern> {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    if lines.is_empty() { compile_ignore_line("**/*").into_iter().collect() } else { lines.into_iter().filter_map(compile_ignore_line).collect() }
}

/// As much of an `.ndignore` the folder watcher reads.
const NDIGNORE_LIMIT: usize = 1 << 20;

/// The `.ndignore` files the folder watcher reads, each folder's once per batch (`clear` between batches) and never
/// through a link: a `.ndignore` that is a link, or one in a folder reached through a link, counts as none (Go reads
/// them; the watcher only decides whether to scan, and the scan itself reads them as Go does).
#[derive(Debug, Default)]
pub struct NdignoreCache {
    folders: HashMap<PathBuf, Vec<IgnorePattern>>,
}

impl NdignoreCache {
    /// Forgets what was read: the next batch reads the files again.
    pub fn clear(&mut self) {
        self.folders.clear();
    }

    /// Whether the `.ndignore` files on the way to `rel_path` (library-relative, `/`-separated, clean) ignore it: Go's
    /// `IgnoreChecker.PushAllParents(rel_path)` then `ShouldIgnore(rel_path)`, as the folder watcher asks for each
    /// change (`scanner/watcher.go::shouldIgnoreFolderPath`). The root's file is read, then each folder's on the way
    /// down, the path's own last part included (a file there has no `.ndignore`). The root is never ignored.
    pub fn ignores(&mut self, library_root: &Path, rel_path: &str) -> bool {
        if rel_path.is_empty() || rel_path == "." {
            return false;
        }
        let mut checker = IgnoreChecker::default();
        checker.stack.push(self.patterns(library_root, false));
        let mut current = library_root.to_path_buf();
        let mut through_link = false;
        for part in rel_path.split('/').filter(|p| !p.is_empty() && *p != ".") {
            current.push(part);
            through_link = through_link || fs::symlink_metadata(&current).is_ok_and(|m| m.file_type().is_symlink());
            let patterns = self.patterns(&current, through_link);
            checker.stack.push(patterns);
        }
        checker.should_ignore(rel_path)
    }

    fn patterns(&mut self, dir: &Path, through_link: bool) -> Vec<IgnorePattern> {
        if through_link {
            return Vec::new();
        }
        self.folders
            .entry(dir.to_path_buf())
            .or_insert_with(|| {
                let p = dir.join(".ndignore");
                // a plain file, not a link to one, read within bounds and without blocking (a FIFO put in its place
                // after the check cannot hold the watcher)
                if fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_file()) {
                    super::playlists::read_capped(&p, NDIGNORE_LIMIT).map(|(b, _)| ndignore_patterns(&b)).unwrap_or_default()
                } else {
                    Vec::new()
                }
            })
            .clone()
    }
}

// ---------------------------------------------------------------- the walk

/// Walks `library_root` read-only in post-order matching Navidrome's `walkDirTree`, enforcing
/// strict symlink containment inside `library_root`, with the default [`FormatPolicy`].
pub fn walk_library(library_root: &Path, library_id: i32, cfg: &ScannerConfig, style: FolderIdStyle) -> Result<WalkResult, String> {
    walk_library_with(library_root, library_id, cfg, style, FormatPolicy::default())
}

/// [`walk_library`] with an explicit [`FormatPolicy`].
pub fn walk_library_with(library_root: &Path, library_id: i32, cfg: &ScannerConfig, style: FolderIdStyle, policy: FormatPolicy) -> Result<WalkResult, String> {
    let mut result = walk_library_all(library_root, library_id, cfg, style, policy)?;
    let before = result.folders.len();
    // A fresh scan: no `media_file` row points at a folder without audio files yet.
    result.folders = purge_empty_folders(std::mem::take(&mut result.folders), &HashSet::new());
    result.purged_empty_folders = before - result.folders.len();
    Ok(result)
}

/// The walk without the garbage collector's pass: every folder Go's full scan stores, empty ones included (a scan
/// into Go's database stores them and then runs the collector in SQL, `scanner::write`).
pub fn walk_library_all(library_root: &Path, library_id: i32, cfg: &ScannerConfig, style: FolderIdStyle, policy: FormatPolicy) -> Result<WalkResult, String> {
    let canonical_root = fs::canonicalize(library_root).map_err(|e| format!("cannot canonicalize music folder {}: {e}", library_root.display()))?;
    if !canonical_root.is_dir() {
        return Err(format!("music folder is not a directory: {}", library_root.display()));
    }

    let mut result = WalkResult::default();
    let mut visited_dirs = HashSet::<PathBuf>::new();
    visited_dirs.insert(canonical_root.clone());
    let mut ignore = IgnoreChecker::in_library(canonical_root.clone());
    let ctx = WalkCtx { canonical_root: &canonical_root, library_id, cfg, style, policy };

    walk_dir(&ctx, library_root, ".", &mut visited_dirs, &mut ignore, &mut result);
    result.symlinks_not_followed += ignore.links_not_followed;
    Ok(result)
}

/// Go's `walkDirTree` over target folders (a selective scan, `ScanFolders`), library-relative and `/`-separated: each
/// target is walked with the `.ndignore` rules of the root and of every folder down to it (`PushAllParents`), its
/// folders in the same order as a whole walk gives them. A target that is not a folder inside the library is skipped
/// (its stored folders, not seen, are then marked missing, as in Go); `"."` walks the whole library.
pub fn walk_library_targets(
    library_root: &Path,
    library_id: i32,
    cfg: &ScannerConfig,
    style: FolderIdStyle,
    policy: FormatPolicy,
    targets: &[String],
) -> Result<WalkResult, String> {
    let canonical_root = fs::canonicalize(library_root).map_err(|e| format!("cannot canonicalize music folder {}: {e}", library_root.display()))?;
    if !canonical_root.is_dir() {
        return Err(format!("music folder is not a directory: {}", library_root.display()));
    }
    let mut result = WalkResult::default();
    let ctx = WalkCtx { canonical_root: &canonical_root, library_id, cfg, style, policy };
    for target in targets {
        let mut visited_dirs = HashSet::<PathBuf>::new();
        visited_dirs.insert(canonical_root.clone());
        let mut ignore = IgnoreChecker::in_library(canonical_root.clone());
        if target == "." {
            walk_dir(&ctx, library_root, ".", &mut visited_dirs, &mut ignore, &mut result);
            result.symlinks_not_followed += ignore.links_not_followed;
            continue;
        }
        let parts: Vec<&str> = target.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
        let target_fs = parts.iter().fold(library_root.to_path_buf(), |dir, part| dir.join(part));
        let resolved = fs::canonicalize(&target_fs).ok().filter(|c| c.is_dir());
        let Some(canonical_target) = resolved.clone().filter(|c| c.starts_with(&canonical_root)) else {
            if resolved.is_some() {
                // a folder that resolves outside the library (a link on the way): Go walks it, this walk does not, and
                // the folders stored under it are marked missing
                result.symlinks_not_followed += 1;
                result.warnings.push(format!("target folder {target}: resolves outside the library (a link Go follows), skipped"));
            } else {
                result.warnings.push(format!("target folder {target}: not a folder in the library, skipped"));
            }
            continue;
        };
        visited_dirs.insert(canonical_target);
        // the rules of the root and of each folder above the target (the target's own come with its walk)
        ignore.push(library_root);
        let mut dir = library_root.to_path_buf();
        for part in &parts[..parts.len().saturating_sub(1)] {
            dir = dir.join(part);
            ignore.push(&dir);
        }
        walk_dir(&ctx, &target_fs, target, &mut visited_dirs, &mut ignore, &mut result);
        result.symlinks_not_followed += ignore.links_not_followed;
    }
    Ok(result)
}

/// One pass of Go's `folderRepository.purgeEmpty` over a fresh full scan: drops folders with no audio,
/// playlist or image files that are nobody's parent and that no track row points at
/// (`folder_ids_with_tracks`: always empty after a fresh scan; in a database that has been scanned before,
/// missing tracks keep their folder, which step 2 must pass in). The parent set is taken before anything is
/// dropped, as SQLite evaluates the statement's `id not in (select parent_id from folder)` once, so a chain of
/// empty folders loses only its last link.
pub fn purge_empty_folders(folders: Vec<WalkedFolder>, folder_ids_with_tracks: &HashSet<String>) -> Vec<WalkedFolder> {
    let parents: HashSet<String> = folders.iter().map(|f| f.parent_id.clone()).collect();
    folders
        .into_iter()
        .filter(|f| {
            f.num_audio_files != 0 || f.num_playlists != 0 || !f.image_files.is_empty() || parents.contains(&f.id) || folder_ids_with_tracks.contains(&f.id)
        })
        .collect()
}

struct WalkCtx<'a> {
    canonical_root: &'a Path,
    library_id: i32,
    cfg: &'a ScannerConfig,
    style: FolderIdStyle,
    policy: FormatPolicy,
}

fn walk_dir(ctx: &WalkCtx<'_>, dir_fs: &Path, rel_path: &str, visited_dirs: &mut HashSet<PathBuf>, ignore: &mut IgnoreChecker, result: &mut WalkResult) {
    ignore.push(dir_fs);
    walk_dir_inner(ctx, dir_fs, rel_path, visited_dirs, ignore, result);
    ignore.pop();
}

fn walk_dir_inner(ctx: &WalkCtx<'_>, dir_fs: &Path, rel_path: &str, visited_dirs: &mut HashSet<PathBuf>, ignore: &mut IgnoreChecker, result: &mut WalkResult) {
    let dir_meta = match fs::metadata(dir_fs) {
        Ok(m) => m,
        Err(e) => {
            result.warnings.push(format!("stat dir {rel_path}: {e}"));
            return;
        }
    };
    let mut folder_mod_time = sys_to_local(dir_meta.modified().ok());

    let read_dir = match fs::read_dir(dir_fs) {
        Ok(rd) => rd,
        Err(e) => {
            result.warnings.push(format!("read dir {rel_path}: {e}"));
            return;
        }
    };

    let mut entries: Vec<(String, PathBuf, fs::FileType)> = Vec::new();
    for entry_res in read_dir {
        let entry = match entry_res {
            Ok(e) => e,
            Err(e) => {
                // Stop at the first error: on Windows the iterator may return it for ever (Go retries, then bails).
                result.unreadable_entries += 1;
                result.warnings.push(format!("read the entries of {rel_path}: {e}"));
                break;
            }
        };
        let name = match entry.file_name().into_string() {
            Ok(n) => n,
            Err(raw) => {
                result.non_utf8_names += 1;
                result.warnings.push(format!("skipping a name that is not valid Unicode in {rel_path}: {}", raw.to_string_lossy()));
                continue;
            }
        };
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(e) => {
                result.unreadable_entries += 1;
                result.warnings.push(format!("type of {rel_path}/{name}: {e}"));
                continue;
            }
        };
        entries.push((name, entry.path(), ft));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut children: Vec<(String, PathBuf)> = Vec::new();
    let mut audio_files = Vec::<WalkedAudioFile>::new();
    let mut image_entries = BTreeMap::<String, (u64, DateTime<Local>)>::new();
    let mut playlist_entries = BTreeMap::<String, (u64, DateTime<Local>)>::new();
    let mut audio_hash_entries = BTreeMap::<String, (u64, DateTime<Local>)>::new();
    let mut go_audio_hash_entries = BTreeMap::<String, (u64, DateTime<Local>)>::new();
    let mut images_updated_at: Option<DateTime<Local>> = None;

    for (name, full_path, ft) in entries {
        let entry_rel = if rel_path == "." { name.clone() } else { format!("{rel_path}/{name}") };

        // Go checks `.ndignore` before it looks at what the entry is.
        if ignore.should_ignore(&entry_rel) {
            continue;
        }

        let is_symlink = ft.is_symlink();
        let (resolved_path, target_meta, is_dir) = if is_symlink {
            if !ctx.cfg.follow_symlinks {
                result.skipped_symlinks += 1;
                // A Windows junction (std cannot tell it from a directory link) Go walks as a folder even then.
                #[cfg(windows)]
                if std::os::windows::fs::FileTypeExt::is_symlink_dir(&ft) {
                    result.symlinks_not_followed += 1;
                }
                continue;
            }
            match resolve_safe_symlink(&full_path, ctx.canonical_root) {
                Ok((canon, meta)) => {
                    let is_d = meta.is_dir();
                    (canon, meta, is_d)
                }
                Err(reason) => {
                    // An entry Go skips by its name either way (a dot file, such as a `.ndignore` link, which the
                    // ignore checker has already counted): not a link Go follows and this walk does not.
                    let target_is_dir = fs::metadata(&full_path).is_ok_and(|m| m.is_dir());
                    if reason == ESCAPES_ROOT && is_ignored_entry(&name, target_is_dir, ctx.cfg.ignore_dot_folders) {
                        continue;
                    }
                    result.skipped_symlinks += 1;
                    if reason == ESCAPES_ROOT {
                        result.symlinks_not_followed += 1;
                    }
                    result.warnings.push(format!("skipping symlink {entry_rel}: {reason}"));
                    continue;
                }
            }
        } else {
            let Ok(meta) = fs::metadata(&full_path) else {
                result.warnings.push(format!("stat {entry_rel}: unreadable"));
                result.unreadable_entries += 1;
                continue;
            };
            let is_d = meta.is_dir();
            (full_path.clone(), meta, is_d)
        };

        if is_ignored_entry(&name, is_dir, ctx.cfg.ignore_dot_folders) {
            continue;
        }

        if is_dir {
            let canon_dir = match fs::canonicalize(&resolved_path) {
                Ok(c) => c,
                Err(e) => {
                    result.unreadable_entries += 1;
                    result.warnings.push(format!("resolve {entry_rel}: {e}"));
                    continue;
                }
            };
            if !canon_dir.starts_with(ctx.canonical_root) {
                result.skipped_symlinks += 1;
                result.symlinks_not_followed += 1;
                result.warnings.push(format!("skipping directory outside library root: {entry_rel}"));
                continue;
            }
            if !visited_dirs.insert(canon_dir) {
                result.skipped_symlinks += 1;
                result.symlinks_not_followed += 1;
                result.warnings.push(format!("skipping symlink directory cycle: {entry_rel}"));
                continue;
            }
            if fs::read_dir(&resolved_path).is_ok() {
                children.push((entry_rel, resolved_path));
            } else {
                // Go takes a folder it cannot open as a file of its parent (its time counts in the parent's hash)
                result.unreadable_entries += 1;
                result.warnings.push(format!("open folder {entry_rel}: unreadable"));
            }
        } else {
            // The track itself (size, mtime, birth time in media_file) is the link's target: Go reads it with
            // `fs.Stat`. The folder's modification time and hash use the directory entry's own `Info()`, which
            // for a symbolic link is the link (lstat), not its target.
            let mod_t = sys_to_local(target_meta.modified().ok());
            let (birth_time, birth_time_known) = go_birth_time(target_meta.created().ok());
            let (entry_sz, entry_mod_t) = if is_symlink {
                match fs::symlink_metadata(&full_path) {
                    Ok(l) => (l.len(), sys_to_local(l.modified().ok())),
                    Err(_) => (target_meta.len(), mod_t),
                }
            } else {
                (target_meta.len(), mod_t)
            };
            if entry_mod_t > folder_mod_time {
                folder_mod_time = entry_mod_t;
            }
            // Classify by target filename if symlink (matches Go resolveEntryName)
            let classify_name = if is_symlink { resolved_path.file_name().and_then(|s| s.to_str()).unwrap_or(&name).to_string() } else { name.clone() };
            let ext = lower_ext(&classify_name);

            let sz = target_meta.len();
            if ctx.policy.is_audio_ext(&ext) {
                *result.audio_by_ext.entry(ext.clone()).or_default() += 1;
                audio_hash_entries.insert(name.clone(), (entry_sz, entry_mod_t));
                if ctx.policy.go_counts_ext(&ext) {
                    go_audio_hash_entries.insert(name.clone(), (entry_sz, entry_mod_t));
                }
                audio_files.push(WalkedAudioFile {
                    rel_path: entry_rel,
                    fs_path: resolved_path,
                    name,
                    meta: FileMeta { size: sz as i64, mod_time: mod_t, birth_time, birth_time_known },
                    entry_mod_time: entry_mod_t,
                    import: ctx.policy.imports_ext(&ext),
                });
            } else if is_valid_playlist(&classify_name) {
                playlist_entries.insert(name, (entry_sz, entry_mod_t));
            } else if GO_IMAGE_EXTENSIONS.contains(&ext.as_str()) {
                image_entries.insert(name, (entry_sz, entry_mod_t));
                let candidate = if entry_mod_t > folder_mod_time { entry_mod_t } else { folder_mod_time };
                images_updated_at = Some(match images_updated_at {
                    Some(prev) if prev > candidate => prev,
                    _ => candidate,
                });
            } else {
                *result.other_by_ext.entry(ext).or_default() += 1;
            }
        }
    }

    let num_sub_folders = children.len();
    for (child_rel, child_fs) in children {
        walk_dir(ctx, &child_fs, &child_rel, visited_dirs, ignore, result);
    }

    let (parent_dir, folder_name, parent_id) = split_folder_rel(rel_path, ctx.library_id, ctx.style);
    let fid = folder_id(ctx.library_id, rel_path, ctx.style);
    let hash = compute_folder_hash(
        folder_mod_time,
        playlist_entries.len(),
        num_sub_folders,
        images_updated_at,
        &audio_hash_entries,
        &image_entries,
        &playlist_entries,
    );
    let go_view = (go_audio_hash_entries.len() != audio_hash_entries.len()).then(|| {
        let go_hash = compute_folder_hash(
            folder_mod_time,
            playlist_entries.len(),
            num_sub_folders,
            images_updated_at,
            &go_audio_hash_entries,
            &image_entries,
            &playlist_entries,
        );
        (i32::try_from(go_audio_hash_entries.len()).unwrap_or(i32::MAX), go_hash)
    });
    let mut image_files: Vec<String> = image_entries.keys().cloned().collect();
    image_files.sort();

    result.folders.push(WalkedFolder {
        id: fid,
        library_id: ctx.library_id,
        path: parent_dir,
        name: folder_name,
        rel_path: rel_path.to_string(),
        parent_id,
        num_audio_files: i32::try_from(audio_files.len()).unwrap_or(i32::MAX),
        num_playlists: i32::try_from(playlist_entries.len()).unwrap_or(i32::MAX),
        num_sub_folders,
        image_files,
        images_updated_at,
        mod_time: folder_mod_time,
        hash,
        audio_files,
        go_view,
    });
}

/// Why [`resolve_safe_symlink`] refuses a link whose target is outside the library root (Go follows it).
const ESCAPES_ROOT: &str = "symlink escapes library root";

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
        return Err(ESCAPES_ROOT.to_string());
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

/// A file's birth time as Go reads it (`core/storage/local/local.go::BirthTime`): the filesystem's, or, when the
/// filesystem keeps none, the time the file is read (`time.Now()`). The flag says whether the filesystem had one.
pub fn go_birth_time(created: Option<SystemTime>) -> (DateTime<Local>, bool) {
    match created {
        Some(t) => (DateTime::<Local>::from(t), true),
        None => (Local::now(), false),
    }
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
