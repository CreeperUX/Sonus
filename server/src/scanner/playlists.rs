//! Phase 4: playlist files imported as the frozen Go imports them (step 7d, decision 4): `scanner/phase_4_playlists.go`,
//! `core/playlists/import.go`, `parse_m3u.go`, `parse_nsp.go` (the rules in [`super::criteria`]) and the playlist
//! repository's `Put`, `updateTracks`, `refreshCounters`.
//!
//! - Only with `AutoImportPlaylists` (the default). With no admin user, `PlaylistsImportPending = 1` and nothing is
//!   imported; a later scan with an admin imports the playlists of every folder, then clears the flag.
//! - The folders: not missing, with playlists, and touched by this scan (`updated_at` after the library's last scan),
//!   or all of them when an import is pending. In each, the files `.m3u`, `.m3u8`, `.nsp` not starting with a dot, in
//!   name order.
//! - An `.m3u` is imported again on every scan that touches its folder (tracks added since then get in); an `.nsp`
//!   is skipped when its file has not changed (`imported_hash`). A playlist whose `sync` is off is left as it is.
//! - Every playlist taken (written, skipped as unchanged, or left with `sync` off) is queued for its cover and counts
//!   as a change (the scan's garbage collection and statistics run).

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use unicode_normalization::UnicodeNormalization;

use super::criteria;
use super::walk::{GO_AUDIO_EXTENSIONS, GO_IMAGE_EXTENSIONS};
use super::write::{ScanOptions, ScanReport, enqueue, now, property_put, sql, tx};
use crate::library::search::go_lower;

/// `consts.PlaylistsImportPendingFlagKey`.
const PENDING: &str = "PlaylistsImportPending";
/// An `.nsp` is read up to this many bytes (`io.LimitReader`).
const NSP_LIMIT: usize = 100 * 1024;
/// What is read of an `.nsp` file to give [`NSP_LIMIT`] bytes of text: decoding never shrinks UTF-8 and at most halves
/// UTF-16, and a sequence cut at the end only reaches past the limit.
const NSP_RAW_LIMIT: usize = 2 * NSP_LIMIT + 8;
/// What is read of an `.m3u` file. Go reads one line at a time and has no limit; a file larger than this is read up to
/// its last whole line in it (listed in `differs_from_go`). Far past any real playlist, and decoding may triple it.
const M3U_LIMIT: usize = 16 * 1024 * 1024;
/// Lines resolved per database lookup (`slice.CollectChunks(..., 100)`).
const LINES_PER_LOOKUP: usize = 100;

/// What phase 4 did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PlaylistsReport {
    /// Playlists taken (Go's `refreshed`): imported, skipped as unchanged, or left as they are with `sync` off.
    pub refreshed: usize,
    /// Of those, the ones written (inserted or updated).
    pub written: usize,
    /// Files whose import failed (Go logs them and goes on), with why.
    pub failed: Vec<(String, String)>,
    /// No admin user: the import was deferred (`PlaylistsImportPending = 1`).
    pub deferred: bool,
}

/// One folder with playlists (`folderRepository.GetTouchedWithPlaylists` / `GetAllWithPlaylists`).
struct Folder {
    /// As Go has it: the library's path in the database, the folder's path and name. Stored in `playlist.path`, and
    /// what relative entries resolve against.
    abs: String,
    /// The same folder under the music folder this scan reads (`--music`, which `--allow-other-music` lets differ):
    /// where its files are read.
    fs: PathBuf,
}

/// Why a playlist file was not imported.
enum Unimported {
    /// As Go fails it (the report's failed list).
    Failed(String),
    /// Not opened here, where Go reads it (also `differs_from_go`): not a regular file or a folder (a FIFO, a device,
    /// a socket: Go would read it, perhaps forever), or a link out of the music folder (not followed, as the walk does
    /// not follow one: decision 6e).
    NotRead(String),
}

impl From<String> for Unimported {
    fn from(why: String) -> Self {
        Self::Failed(why)
    }
}

/// The library as the path resolver matches it.
struct Lib {
    id: i64,
    clean_path: String,
}

/// A playlist row as `updatePlaylist` reads it back (`findByPathNormalized`).
struct Stored {
    id: String,
    name: String,
    comment: String,
    owner_id: String,
    public: bool,
    sync: bool,
    uploaded_image: String,
    imported_hash: String,
}

/// A playlist read from its file (`newSyncedPlaylist`, then `parseM3U` or `parseNSP`).
struct Parsed {
    name: String,
    comment: String,
    path: String,
    public: Option<bool>,
    external_image_url: String,
    imported_hash: String,
    /// `Some` for an `.nsp` (a smart playlist): its rules as Go writes them, or Go's marshal error.
    rules: Option<Result<String, String>>,
    /// The tracks: media file id, duration, size.
    tracks: Vec<(String, f64, i64)>,
    /// Where the result may not be Go's (the report's `differs_from_go`).
    differs: Vec<String>,
    /// What Go logs and goes on from.
    warnings: Vec<String>,
}

/// Phase 4 into `conn` (after phase 3, before the final steps).
pub(crate) fn phase_playlists(conn: &mut Connection, opts: &ScanOptions<'_>, report: &mut ScanReport) -> Result<(), String> {
    if !opts.cfg.auto_import_playlists {
        return Ok(());
    }
    // `FindFirstAdmin`, at phase time
    let admin: Option<String> = conn
        .query_row("SELECT id FROM user WHERE is_admin = 1 ORDER BY updated_at LIMIT 1", [], |r| r.get(0))
        .optional()
        .map_err(sql("find the first admin"))?;
    let Some(admin) = admin.filter(|a| !a.is_empty()) else {
        let t = tx(conn)?;
        property_put(&t, PENDING, "1")?;
        t.commit().map_err(sql("defer the playlist import"))?;
        report.playlists.deferred = true;
        report.warnings.push("playlists not imported: there is no admin user yet (PlaylistsImportPending = 1, as Go)".to_string());
        return Ok(());
    };
    let pending: bool = conn
        .query_row("SELECT value FROM property WHERE id = ?1", [PENDING], |r| r.get::<_, String>(0))
        .optional()
        .map_err(sql("read the pending playlist import"))?
        .is_some_and(|v| v == "1");
    let touched = if pending { "" } else { " AND folder.updated_at > library.last_scan_at" };
    let music = fs::canonicalize(opts.music).map_err(|e| format!("the music folder {}: {e}", opts.music.display()))?;
    let folders: Vec<Folder> = {
        let mut stmt = conn
            .prepare(&format!(
                "SELECT library.path, folder.path, folder.name FROM folder JOIN library ON library.id = folder.library_id
                 WHERE folder.missing = false AND folder.num_playlists > 0{touched} ORDER BY folder.rowid"
            ))
            .map_err(sql("read the folders with playlists"))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
            .map_err(sql("read the folders with playlists"))?;
        let mut out = Vec::new();
        for row in rows {
            let (lib, path, name) = row.map_err(sql("read the folders with playlists"))?;
            let abs = gopath::join(&[&lib, &path, &name]);
            match folder_under_music(&music, &path, &name) {
                Ok(fs) => out.push(Folder { abs, fs }),
                // Go's `os.ReadDir` fails too: it logs it and goes on
                Err(None) => report.warnings.push(format!("playlists: cannot read the folder {abs}")),
                Err(Some(why)) => report.differs_from_go.push(format!("playlists in {abs} not read: {why}; Go reads them")),
            }
        }
        out
    };
    let libs: Vec<Lib> = {
        let mut stmt = conn.prepare("SELECT id, path FROM library").map_err(sql("read the libraries"))?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(sql("read the libraries"))?;
        let mut out = Vec::new();
        for row in rows {
            let (id, path) = row.map_err(sql("read the libraries"))?;
            out.push(Lib { id, clean_path: gopath::clean(&path) });
        }
        // `newLibraryMatcher`: the longest path first
        out.sort_by_key(|l| std::cmp::Reverse(l.clean_path.len()));
        out
    };
    let audio = |name: &str| {
        let ext = gopath::ext_lower(name);
        GO_AUDIO_EXTENSIONS.contains(&ext.as_str()) || (opts.go_reads_dff && ext == "dff")
    };
    for folder in &folders {
        let Ok(entries) = fs::read_dir(&folder.fs) else {
            report.warnings.push(format!("playlists: cannot read the folder {}", folder.abs));
            continue;
        };
        let mut names: Vec<String> = Vec::new();
        for entry in entries.flatten() {
            match entry.file_name().into_string() {
                Ok(name) => names.push(name),
                Err(raw) => report.differs_from_go.push(format!("a playlist folder entry whose name is not UTF-8 ({raw:?}): Go reads it, this scan skips it")),
            }
        }
        names.sort();
        for name in names {
            if name.starts_with('.') || !matches!(gopath::ext_lower(&name).as_str(), "m3u" | "m3u8" | "nsp") {
                continue;
            }
            let path = gopath::join(&[&folder.abs, &name]);
            let parsed = match parse_file(conn, &folder.abs, &folder.fs, &music, &name, &libs, &audio, opts) {
                Ok(mut p) => {
                    report.differs_from_go.append(&mut p.differs);
                    report.warnings.append(&mut p.warnings);
                    p
                }
                Err(Unimported::Failed(e)) => {
                    report.playlists.failed.push((path, e));
                    continue;
                }
                Err(Unimported::NotRead(e)) => {
                    report.differs_from_go.push(format!("{path}: {e}"));
                    report.playlists.failed.push((path, e));
                    continue;
                }
            };
            match update_playlist(conn, parsed, &admin, opts) {
                Ok((id, written)) => {
                    // Go only warns when the artwork cannot be queued
                    if let Err(e) = enqueue(conn, &[("pl", id)]) {
                        report.warnings.push(format!("{path}: could not queue the playlist's artwork: {e}"));
                    }
                    report.playlists.refreshed += 1;
                    report.playlists.written += usize::from(written);
                }
                Err(e) => report.playlists.failed.push((path, e)),
            }
        }
    }
    // `phasePlaylists.finalize`
    if report.playlists.refreshed > 0 {
        report.changes_detected = true;
    }
    if pending {
        conn.execute("DELETE FROM property WHERE id = ?1", [PENDING]).map_err(sql("clear the pending playlist import"))?;
    }
    Ok(())
}

/// A folder (its `folder.path` and `folder.name`, relative to the library) under the music folder this scan reads:
/// plain names only, and still inside it once links are followed. `Err(None)` when it cannot be read (gone),
/// `Err(Some(why))` when it is not inside.
fn folder_under_music(music: &Path, path: &str, name: &str) -> Result<PathBuf, Option<String>> {
    let mut out = music.to_path_buf();
    for part in [path, name] {
        for c in Path::new(part).components() {
            match c {
                Component::Normal(p) => out.push(p),
                Component::CurDir => {}
                _ => return Err(Some(format!("the folder {part:?} is not a plain name inside the library"))),
            }
        }
    }
    let real = fs::canonicalize(&out).map_err(|_| None)?;
    if !real.starts_with(music) {
        return Err(Some(format!("the folder leads out of the music folder, to {}", real.display())));
    }
    Ok(real)
}

/// At most `limit` bytes of a regular file (`path`: canonical, checked to be inside the music folder), and whether it
/// has more. On Unix the file opened must be the very one checked (its device and inode): a link swapped in between is
/// not read. It is opened without blocking and with no controlling terminal, so a FIFO or a device put in its place
/// cannot hold the scan (and its lock); once it is known to be a regular file, reads block again as Go's do (a FUSE
/// file system sees the flag at the open).
pub(crate) fn read_capped(path: &Path, limit: usize) -> Result<(Vec<u8>, bool), String> {
    #[cfg(unix)]
    let checked = {
        use std::os::unix::fs::MetadataExt;
        let m = fs::metadata(path).map_err(|e| e.to_string())?;
        (m.dev(), m.ino())
    };
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    let file = options.open(path).map_err(|e| e.to_string())?;
    let opened = file.metadata().map_err(|e| e.to_string())?;
    if !opened.is_file() {
        return Err("not a regular file".to_string());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        use std::os::unix::io::AsRawFd;
        if (opened.dev(), opened.ino()) != checked {
            return Err("the file changed between its check and its opening: not read".to_string());
        }
        let fd = file.as_raw_fd();
        // SAFETY: fcntl(2) on a descriptor this function owns and keeps open until it returns.
        #[allow(unsafe_code)]
        let cleared = unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            flags >= 0 && libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) == 0
        };
        if !cleared {
            return Err(std::io::Error::last_os_error().to_string());
        }
    }
    let mut buf = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut buf).map_err(|e| e.to_string())?;
    let more = buf.len() > limit;
    buf.truncate(limit);
    Ok((buf, more))
}

/// `newSyncedPlaylist` and `parsePlaylist`: the file read through `ioutils.UTF8Reader`, its fingerprint the xxh3 of
/// what the parser read (`fingerprint`: the 128-bit sum, big-endian, as an id). `folder` is the folder as Go has it
/// (the stored path, what entries resolve against), `folder_fs` the same folder where this scan reads it, inside
/// `music` (canonical).
#[allow(clippy::too_many_arguments)]
fn parse_file(
    conn: &Connection,
    folder: &str,
    folder_fs: &Path,
    music: &Path,
    name: &str,
    libs: &[Lib],
    audio: &dyn Fn(&str) -> bool,
    opts: &ScanOptions<'_>,
) -> Result<Parsed, Unimported> {
    let path = gopath::join(&[folder, name]);
    let file = folder_fs.join(name);
    // `os.Stat`: a link is followed; one that leads nowhere fails the import
    let meta = fs::metadata(&file).map_err(|e| format!("{path}: {e}"))?;
    let stem = &name[..name.len() - gopath::ext(name).len()];
    let mut pls = Parsed {
        name: stem.to_string(),
        comment: format!("Auto-imported from '{name}'"),
        path: path.clone(),
        public: None,
        external_image_url: String::new(),
        imported_hash: String::new(),
        rules: None,
        tracks: Vec::new(),
        differs: Vec::new(),
        warnings: Vec::new(),
    };
    let nsp = gopath::ext_lower(name) == "nsp";
    // `os.Open` then reads: a folder named like a playlist opens, and its first read fails. Only a regular file is read
    // here, and only as far as Go's reader goes (`.nsp`) or a limit (`.m3u`); anything else is not opened at all.
    let (raw, more, read_error) = if meta.is_dir() {
        (Vec::new(), false, Some("is a directory".to_string()))
    } else if !meta.is_file() {
        return Err(Unimported::NotRead("not a regular file (a FIFO, a device or a socket): not opened".to_string()));
    } else {
        match fs::canonicalize(&file) {
            Ok(real) if !real.starts_with(music) => {
                return Err(Unimported::NotRead(format!("a link out of the music folder, to {}: not followed", real.display())));
            }
            Ok(real) => match read_capped(&real, if nsp { NSP_RAW_LIMIT } else { M3U_LIMIT }) {
                Ok((bytes, more)) => (bytes, more, None),
                Err(e) => (Vec::new(), false, Some(e)),
            },
            Err(e) => (Vec::new(), false, Some(e.to_string())),
        }
    };
    let mut text = utf8_reader(&raw);
    let not_utf8 = |bytes: &[u8]| matches!(std::str::from_utf8(bytes), Err(e) if e.error_len().is_some());
    if nsp {
        if let Some(e) = read_error {
            return Err(Unimported::Failed(format!("reading SmartPlaylist: {e}")));
        }
        let consumed = &text[..text.len().min(NSP_LIMIT)];
        if not_utf8(consumed) {
            pls.differs.push(format!("{path}: {AFTER_BOM}"));
        }
        let nsp = criteria::parse_nsp(String::from_utf8_lossy(consumed).as_bytes())?;
        if !nsp.name.is_empty() {
            pls.name = nsp.name;
        }
        if !nsp.comment.is_empty() {
            pls.comment = nsp.comment;
        }
        pls.public = Some(nsp.public.unwrap_or(opts.cfg.default_playlist_public));
        pls.rules = Some(nsp.rules);
        pls.imported_hash = fingerprint(consumed);
    } else {
        if more {
            // the lines that are whole in what was read
            text.truncate(text.iter().rposition(|&b| b == b'\n' || b == b'\r').map_or(0, |i| i + 1));
            pls.differs.push(format!(
                "{path}: larger than {} MiB: this scan reads the lines in its first {} MiB, Go reads on",
                M3U_LIMIT >> 20,
                M3U_LIMIT >> 20
            ));
        }
        if not_utf8(&text) {
            pls.differs.push(format!("{path}: {AFTER_BOM}"));
        }
        parse_m3u(conn, &mut pls, folder, &text, libs, audio, opts)?;
        pls.imported_hash = fingerprint(&text);
    }
    Ok(pls)
}

/// Bytes after a UTF-8 byte-order mark that are not UTF-8.
const AFTER_BOM: &str = "bytes that are not UTF-8 after a UTF-8 byte-order mark: Go keeps them as they are in what it reads, this scan reads them as U+FFFD";

/// `fingerprint`: `id.Encode(xxh3.Sum128().Bytes())`.
fn fingerprint(bytes: &[u8]) -> String {
    crate::id::encode(xxhash_rust::xxh3::xxh3_128(bytes))
}

/// `ioutils.UTF8Reader` (`unicode.BOMOverride(unicode.UTF8.NewDecoder())`): after a UTF-8 byte-order mark the rest as
/// it is (`transform.Nop`: bytes that are not UTF-8 stay); UTF-16 with its mark decoded; anything else read as UTF-8,
/// each maximal ill-formed subsequence replaced by one U+FFFD (x/text's decoder, "the W3C standard way", which
/// `from_utf8_lossy` follows too).
pub fn utf8_reader(raw: &[u8]) -> Vec<u8> {
    if let Some(rest) = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return rest.to_vec();
    }
    let utf16 = |rest: &[u8], le: bool| -> Vec<u8> {
        let units: Vec<u16> = rest
            .chunks(2)
            .map(|c| {
                if c.len() < 2 {
                    0xFFFD
                } else if le {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units).into_bytes()
    };
    if let Some(rest) = raw.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, true);
    }
    if let Some(rest) = raw.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, false);
    }
    String::from_utf8_lossy(raw).into_owned().into_bytes()
}

/// `bufio.Scanner`'s largest token (`MaxScanTokenSize`): a line this long or longer ends the reading there
/// (`LinesFrom` does not look at the scanner's error).
const MAX_LINE: usize = 64 * 1024;

/// `slice.LinesFrom` with its `scanLines`: lines ended by `\n`, `\r\n` or a lone `\r`; the last one without an end too.
/// Reading stops at a line of [`MAX_LINE`] bytes or more (the second value is then true).
fn lines(text: &str) -> (Vec<&str>, bool) {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        if i - start >= MAX_LINE {
            return (out, true);
        }
        match b[i] {
            b'\n' => {
                out.push(&text[start..i]);
                i += 1;
                start = i;
            }
            b'\r' => {
                out.push(&text[start..i]);
                i += if b.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
                start = i;
            }
            _ => i += 1,
        }
    }
    if b.len() - start >= MAX_LINE {
        return (out, true);
    }
    if start < b.len() {
        out.push(&text[start..]);
    }
    (out, false)
}

/// `parseM3U`: `#PLAYLIST:` names it, `#EXTALBUMARTURL:` gives its picture, other `#` lines and blank ones are
/// skipped; a `file://` line is unescaped; lines that are not audio files are dropped; the rest resolved against the
/// playlist's folder and the library, and looked up in `media_file` (NFC and NFD, as written and lower-cased, the
/// path compared without case for ASCII), in their order, duplicates kept.
fn parse_m3u(
    conn: &Connection,
    pls: &mut Parsed,
    folder: &str,
    text: &[u8],
    libs: &[Lib],
    audio: &dyn Fn(&str) -> bool,
    opts: &ScanOptions<'_>,
) -> Result<(), String> {
    let text = String::from_utf8_lossy(text);
    let (all, too_long) = lines(&text);
    if too_long {
        pls.differs.push(format!(
            "{}: a line of 64 KiB or more: Go stops reading the playlist there, as this scan does, but its fingerprint covers what it had read ahead",
            pls.path
        ));
    }
    for chunk in all.chunks(LINES_PER_LOOKUP) {
        let mut filtered: Vec<String> = Vec::new();
        for line in chunk {
            let line = line.trim();
            if let Some(after) = line.strip_prefix("#PLAYLIST:") {
                pls.name = after.to_string();
                continue;
            }
            if let Some(after) = line.strip_prefix("#EXTALBUMARTURL:") {
                pls.external_image_url = resolve_image_url(after, folder, libs, opts);
                continue;
            }
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let line = match line.strip_prefix("file://") {
                Some(after) => path_unescape(after).unwrap_or_default(),
                None => line.to_string(),
            };
            if !audio(&line) {
                continue;
            }
            filtered.push(line);
        }
        // `resolvePaths`: library-qualified (`<id>:<relative path>`), those outside every library dropped
        let resolved: Vec<String> = filtered
            .iter()
            .filter_map(|line| {
                let abs = if gopath::is_abs(line) { gopath::clean(line) } else { gopath::clean(&gopath::join(&[folder, line])) };
                let lib = find_library(libs, &abs)?;
                Some(format!("{}:{}", lib.id, gopath::to_slash(&gopath::rel_under(&lib.clean_path, &abs))))
            })
            .collect();
        let mut candidates: Vec<String> = Vec::new();
        for path in &resolved {
            let nfc: String = path.nfc().collect();
            let nfd: String = path.nfd().collect();
            for c in [nfc.clone(), nfd.clone(), go_lower(&nfc), go_lower(&nfd)] {
                if !candidates.contains(&c) {
                    candidates.push(c);
                }
            }
        }
        let found = match find_by_paths(conn, &candidates) {
            Ok(found) => found,
            Err(e) => {
                // Go logs it and goes on with the next lines
                pls.warnings.push(format!("{}: reading files from the database: {e}", pls.path));
                continue;
            }
        };
        // the found rows by `<library id>:<lower-cased NFC path>`, a later row winning
        let mut existing: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for (i, (_, lib, path, _, _)) in found.iter().enumerate() {
            let nfc: String = path.nfc().collect();
            existing.insert(format!("{lib}:{}", go_lower(&nfc)), i);
        }
        for path in &resolved {
            let nfc: String = path.nfc().collect();
            if let Some(&i) = existing.get(&go_lower(&nfc)) {
                let (id, _, _, duration, size) = &found[i];
                pls.tracks.push((id.clone(), *duration, *size));
            }
        }
    }
    if pls.name.is_empty() {
        pls.name = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    }
    Ok(())
}

/// `libraryMatcher.findLibrary`: the first (longest) library path the absolute path is in, at a path boundary.
fn find_library<'a>(libs: &'a [Lib], abs: &str) -> Option<&'a Lib> {
    libs.iter().find(|l| abs.starts_with(&l.clean_path) && (abs.len() == l.clean_path.len() || abs[l.clean_path.len()..].starts_with(gopath::SEP)))
}

/// A file `FindByPaths` found: its id, library id, path, duration and size.
type Found = (String, i64, String, f64, i64);

/// `mediaFileRepository.FindByPaths`: one `IN` list per library for the qualified candidates, and every candidate as
/// it is too (a path may start with digits and a colon), compared `collate nocase`; missing files included.
fn find_by_paths(conn: &Connection, candidates: &[String]) -> Result<Vec<Found>, String> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut by_library: std::collections::BTreeMap<i64, Vec<&str>> = std::collections::BTreeMap::new();
    for c in candidates {
        if let Some((id, rest)) = c.split_once(':') {
            if let Some(lib) = go_atoi(id) {
                by_library.entry(lib).or_default().push(rest);
            }
        }
    }
    let mut terms: Vec<String> = Vec::new();
    let mut args: Vec<rusqlite::types::Value> = Vec::new();
    for (lib, paths) in &by_library {
        terms.push(format!("(path collate nocase IN ({}) AND library_id = ?)", vec!["?"; paths.len()].join(",")));
        args.extend(paths.iter().map(|p| rusqlite::types::Value::Text((*p).to_string())));
        args.push(rusqlite::types::Value::Integer(*lib));
    }
    terms.push(format!("path collate nocase IN ({})", vec!["?"; candidates.len()].join(",")));
    args.extend(candidates.iter().map(|p| rusqlite::types::Value::Text(p.clone())));
    let text = format!("SELECT id, library_id, path, duration, size FROM media_file WHERE ({})", terms.join(" OR "));
    let mut stmt = conn.prepare(&text).map_err(sql("find the playlist's files"))?;
    let rows = stmt
        .query_map(params_from_iter(args), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, f64>(3)?, r.get::<_, i64>(4)?))
        })
        .map_err(sql("find the playlist's files"))?;
    rows.collect::<Result<_, _>>().map_err(sql("find the playlist's files"))
}

/// `strconv.Atoi`: an optional sign and decimal digits, nothing else.
fn go_atoi(s: &str) -> Option<i64> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// `url.PathUnescape`: `%XX` decoded; a bad escape is an error (the line becomes empty).
fn path_unescape(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = |c: u8| (c as char).to_digit(16);
            let (Some(h), Some(l)) = (b.get(i + 1).and_then(|&c| hex(c)), b.get(i + 2).and_then(|&c| hex(c))) else { return None };
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// `resolveImageURL`: an http(s) URL kept only with `EnableM3UExternalAlbumArt`; a local path (`file://`, absolute,
/// or relative to the playlist's folder) kept, absolute and clean, when it is an image inside the library.
fn resolve_image_url(value: &str, folder: &str, libs: &[Lib], opts: &ScanOptions<'_>) -> String {
    let value = value.trim();
    if value.is_empty() {
        return String::new();
    }
    if value.starts_with("http://") || value.starts_with("https://") {
        return if opts.cfg.m3u_external_art() { value.to_string() } else { String::new() };
    }
    let local = if let Some(after) = value.strip_prefix("file://") {
        match path_unescape(after) {
            Some(p) => gopath::clean(&p),
            None => return String::new(),
        }
    } else if gopath::is_abs(value) {
        gopath::clean(value)
    } else {
        gopath::clean(&gopath::join(&[folder, value]))
    };
    if !GO_IMAGE_EXTENSIONS.contains(&gopath::ext_lower(&local).as_str()) || find_library(libs, &local).is_none() {
        return String::new();
    }
    local
}

/// `updatePlaylist` and the repository's `Put`: the playlist written (or left as it is) in one transaction; its id
/// (empty for one Go leaves unsaved: `sync` off) and whether it was written.
fn update_playlist(conn: &mut Connection, mut pls: Parsed, admin: &str, opts: &ScanOptions<'_>) -> Result<(String, bool), String> {
    let t = tx(conn)?;
    let stored = find_by_path_normalized(&t, &pls.path)?;
    let smart = pls.rules.is_some();
    if let Some(s) = &stored {
        if !s.sync {
            // "Playlist already imported and not synced": nothing written, the unsaved playlist's empty id queued
            return Ok((String::new(), false));
        }
        if smart && !pls.imported_hash.is_empty() && pls.imported_hash == s.imported_hash {
            return Ok((s.id.clone(), false));
        }
    }
    let stamp = now();
    let (id, is_new) = match &stored {
        Some(s) => {
            pls.name = s.name.clone();
            pls.comment = s.comment.clone();
            pls.public = Some(s.public);
            (s.id.clone(), false)
        }
        None => {
            if !smart {
                pls.public = Some(opts.cfg.default_playlist_public);
            }
            (crate::id::new_random().map_err(|e| format!("a playlist id: {e}"))?, true)
        }
    };
    let owner = stored.as_ref().map_or_else(|| admin.to_string(), |s| s.owner_id.clone());
    let uploaded = stored.as_ref().map(|s| s.uploaded_image.clone()).unwrap_or_default();
    let public = pls.public.unwrap_or(false);
    // `refreshStats` before the write (the counters `refreshCounters` then writes again)
    let mut duration: f32 = 0.0;
    let mut size: i64 = 0;
    for (_, d, s) in &pls.tracks {
        duration += *d as f32;
        size += s;
    }
    let count = pls.tracks.len() as i64;
    let rules: Option<Vec<u8>> = match &pls.rules {
        Some(Ok(r)) => Some(r.clone().into_bytes()),
        Some(Err(e)) => return Err(format!("invalid criteria expression: {e}")),
        None => None,
    };
    // `toSQLArgs` + `PostMapArgs`: a smart playlist writes its rules and not its counters, another one the reverse;
    // `created_at` only on insert; `evaluated_at` NULL (re-evaluated on read)
    let mut cols: Vec<(&str, rusqlite::types::Value)> = vec![
        ("name", pls.name.clone().into()),
        ("comment", pls.comment.clone().into()),
        ("owner_id", owner.into()),
        ("public", public.into()),
        ("path", pls.path.clone().into()),
        ("sync", true.into()),
        ("uploaded_image", uploaded.into()),
        ("external_image_url", pls.external_image_url.clone().into()),
        ("updated_at", stamp.clone().into()),
        ("imported_hash", pls.imported_hash.clone().into()),
        ("evaluated_at", rusqlite::types::Value::Null),
    ];
    match &rules {
        Some(r) => cols.push(("rules", rusqlite::types::Value::Blob(r.clone()))),
        None => {
            cols.push(("duration", f64::from(duration).into()));
            cols.push(("size", size.into()));
            cols.push(("song_count", count.into()));
        }
    }
    if is_new {
        cols.push(("id", id.clone().into()));
        cols.push(("created_at", stamp.into()));
        let names: Vec<&str> = cols.iter().map(|(c, _)| *c).collect();
        let marks = vec!["?"; cols.len()].join(",");
        t.execute(&format!("INSERT INTO playlist ({}) VALUES ({marks})", names.join(",")), params_from_iter(cols.into_iter().map(|(_, v)| v)))
            .map_err(sql("insert a playlist"))?;
    } else {
        let sets: Vec<String> = cols.iter().map(|(c, _)| format!("{c} = ?")).collect();
        let mut values: Vec<rusqlite::types::Value> = cols.into_iter().map(|(_, v)| v).collect();
        values.push(id.clone().into());
        t.execute(&format!("UPDATE playlist SET {} WHERE id = ?", sets.join(", ")), params_from_iter(values)).map_err(sql("update a playlist"))?;
    }
    if !smart {
        // `updateTracks` only when there are tracks (an empty file leaves the old ones), then `refreshCounters`
        if !pls.tracks.is_empty() {
            t.execute("DELETE FROM playlist_tracks WHERE playlist_id = ?1", [&id]).map_err(sql("replace a playlist's tracks"))?;
            for (n, chunk) in pls.tracks.chunks(200).enumerate() {
                let rows = vec!["(?,?,?)"; chunk.len()].join(",");
                let mut values: Vec<rusqlite::types::Value> = Vec::with_capacity(chunk.len() * 3);
                for (i, (mf, _, _)) in chunk.iter().enumerate() {
                    values.push(id.clone().into());
                    values.push(mf.clone().into());
                    values.push(((n * 200 + i + 1) as i64).into());
                }
                t.execute(&format!("INSERT INTO playlist_tracks (playlist_id, media_file_id, id) VALUES {rows}"), params_from_iter(values))
                    .map_err(sql("replace a playlist's tracks"))?;
            }
        }
        refresh_counters(&t, &id)?;
    }
    t.commit().map_err(sql("write a playlist"))?;
    Ok((id, true))
}

/// `refreshCounters`: the sums read into `float32`s, as Go's struct has them (a large size loses precision), then
/// written with the time.
fn refresh_counters(t: &Connection, id: &str) -> Result<(), String> {
    let (duration, size, count): (f64, rusqlite::types::Value, i64) = t
        .query_row(
            "SELECT coalesce(sum(duration), 0) as duration, coalesce(sum(size), 0) as size, count(*) as count FROM media_file JOIN playlist_tracks f on f.media_file_id = media_file.id WHERE (playlist_id = ?1)",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(sql("count a playlist's tracks"))?;
    // `database/sql` into a `float32`: `strconv.ParseFloat(<the value as text>, 32)`
    let to_f32 = |text: String| text.parse::<f32>().unwrap_or_default();
    let size: f32 = match size {
        rusqlite::types::Value::Integer(i) => to_f32(i.to_string()),
        rusqlite::types::Value::Real(f) => to_f32(f.to_string()),
        _ => 0.0,
    };
    let duration = to_f32(duration.to_string());
    let count = to_f32(count.to_string());
    t.execute(
        "UPDATE playlist SET duration = ?1, size = ?2, song_count = ?3, updated_at = ?4 WHERE id = ?5",
        params![f64::from(duration), f64::from(size), f64::from(count), now(), id],
    )
    .map_err(sql("count a playlist's tracks"))?;
    Ok(())
}

/// `findByPathNormalized`: the playlist at this path, else at its NFD form (or NFC, when that is the same).
fn find_by_path_normalized(t: &Connection, path: &str) -> Result<Option<Stored>, String> {
    if let Some(s) = find_by_path(t, path)? {
        return Ok(Some(s));
    }
    let nfd: String = path.nfd().collect();
    let alt = if nfd == path { path.nfc().collect() } else { nfd };
    if alt != path { find_by_path(t, &alt) } else { Ok(None) }
}

/// `FindByPath`: the first playlist (joined to its owner) at exactly this path.
fn find_by_path(t: &Connection, path: &str) -> Result<Option<Stored>, String> {
    t.query_row(
        "SELECT playlist.id, playlist.name, playlist.comment, playlist.owner_id, playlist.public, playlist.sync, ifnull(playlist.uploaded_image, ''), playlist.imported_hash
         FROM playlist JOIN user ON user.id = owner_id WHERE playlist.path = ?1 LIMIT 1",
        [path],
        |r| {
            Ok(Stored {
                id: r.get(0)?,
                name: r.get(1)?,
                comment: r.get(2)?,
                owner_id: r.get(3)?,
                public: r.get(4)?,
                sync: r.get(5)?,
                uploaded_image: r.get(6)?,
                imported_hash: r.get(7)?,
            })
        },
    )
    .optional()
    .map_err(sql("find a playlist by path"))
}

/// Go's `path/filepath` on the platform this runs on (production is Linux; Windows only for checks on this machine).
pub mod gopath {
    #[cfg(not(windows))]
    pub const SEP: char = '/';
    #[cfg(windows)]
    pub const SEP: char = '\\';

    fn is_sep(c: char) -> bool {
        c == '/' || (cfg!(windows) && c == '\\')
    }

    /// The volume name (`C:` on Windows; none elsewhere) and the rest.
    fn split_volume(p: &str) -> (&str, &str) {
        if cfg!(windows) {
            let b = p.as_bytes();
            if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
                return p.split_at(2);
            }
        }
        ("", p)
    }

    /// `filepath.IsAbs`.
    pub fn is_abs(p: &str) -> bool {
        let (vol, rest) = split_volume(p);
        if cfg!(windows) { !vol.is_empty() && rest.starts_with(is_sep) } else { rest.starts_with('/') }
    }

    /// `filepath.Clean`: lexical, `.` and `..` resolved, separators made single and the platform's own.
    pub fn clean(p: &str) -> String {
        let (vol, rest) = split_volume(p);
        if rest.is_empty() {
            return format!("{vol}.");
        }
        let rooted = rest.starts_with(is_sep);
        let mut parts: Vec<&str> = Vec::new();
        for part in rest.split(is_sep) {
            match part {
                "" | "." => {}
                ".." => {
                    if parts.last().is_some_and(|l| *l != "..") {
                        parts.pop();
                    } else if !rooted {
                        parts.push("..");
                    }
                }
                _ => parts.push(part),
            }
        }
        let body = parts.join(&SEP.to_string());
        let out = if rooted {
            format!("{SEP}{body}")
        } else if body.is_empty() {
            ".".to_string()
        } else {
            body
        };
        format!("{vol}{out}")
    }

    /// `filepath.Join`: the non-empty parts joined and cleaned.
    pub fn join(parts: &[&str]) -> String {
        let kept: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
        if kept.is_empty() {
            return String::new();
        }
        clean(&kept.join(&SEP.to_string()))
    }

    /// `filepath.Rel` for a path known to be `base` or inside it: the rest, `.` for the base itself.
    pub fn rel_under(base: &str, abs: &str) -> String {
        if abs.len() == base.len() {
            return ".".to_string();
        }
        let rest = &abs[base.len()..];
        rest.trim_start_matches(is_sep).to_string()
    }

    /// `filepath.ToSlash`.
    pub fn to_slash(p: &str) -> String {
        if cfg!(windows) { p.replace('\\', "/") } else { p.to_string() }
    }

    /// `filepath.Ext`: from the last dot of the final element.
    pub fn ext(p: &str) -> &str {
        let last = p.rfind(is_sep).map_or(p, |i| &p[i + 1..]);
        last.rfind('.').map_or("", |i| &last[i..])
    }

    /// The extension without its dot, lower-cased (Go's `mime.TypeByExtension` tries the lower case too).
    pub fn ext_lower(p: &str) -> String {
        ext(p).trim_start_matches('.').to_ascii_lowercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_read_only_inside_the_music_folder() {
        let dir = std::env::temp_dir().join(format!("sonus-7d-under-{}", crate::id::random_hex(6).unwrap()));
        fs::create_dir_all(dir.join("music").join("A").join("B")).unwrap();
        let music = fs::canonicalize(dir.join("music")).unwrap();
        // the root as Go stores it ("", "."), a folder (".", "A"), a nested one ("A", "B")
        assert_eq!(folder_under_music(&music, "", ".").unwrap(), music);
        assert_eq!(folder_under_music(&music, ".", "A").unwrap(), music.join("A"));
        assert_eq!(folder_under_music(&music, "A", "B").unwrap(), music.join("A").join("B"));
        // gone: unreadable, as for Go
        assert_eq!(folder_under_music(&music, ".", "Gone"), Err(None));
        // not a plain name inside the library
        assert!(matches!(folder_under_music(&music, "..", "music"), Err(Some(_))));
        assert!(matches!(folder_under_music(&music, "A", ".."), Err(Some(_))));
        let abs = dir.join("music").join("A").to_string_lossy().into_owned();
        assert!(matches!(folder_under_music(&music, &abs, "B"), Err(Some(_))));
        #[cfg(unix)]
        {
            fs::create_dir_all(dir.join("outside")).unwrap();
            std::os::unix::fs::symlink(dir.join("outside"), music.join("Out")).unwrap();
            assert!(matches!(folder_under_music(&music, ".", "Out"), Err(Some(_))), "a link out of it");
        }
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn readers_as_go() {
        assert_eq!(lines("a\nb\r\nc\rd"), (vec!["a", "b", "c", "d"], false));
        assert_eq!(lines("a\n"), (vec!["a"], false));
        // bufio.Scanner's limit: a line of 64 KiB stops the reading, one byte less does not
        let long = format!("a\n{}\nb\n", "x".repeat(MAX_LINE));
        assert_eq!(lines(&long), (vec!["a"], true));
        let fits = format!("a\n{}\r\nb", "x".repeat(MAX_LINE - 1));
        assert_eq!(lines(&fits).0.len(), 3);
        assert_eq!(lines(&"x".repeat(MAX_LINE)), (vec![], true));
        assert_eq!(utf8_reader(&[0xFF, 0xFE, b'a', 0]), b"a".to_vec());
        // after a UTF-8 mark the bytes as they are, invalid ones too (transform.Nop)
        assert_eq!(utf8_reader(&[0xEF, 0xBB, 0xBF, b'a', 0xFF]), vec![b'a', 0xFF]);
        // otherwise one U+FFFD per maximal ill-formed subsequence (x/text's decoder): a truncated sequence is one
        assert_eq!(utf8_reader(&[b'a', 0xE2, 0x82]), [b"a".as_slice(), "\u{FFFD}".as_bytes()].concat());
        // a Windows-1252 "é…" then a line end: E9 85 starts a three-byte sequence the line end cuts short, so one
        assert_eq!(utf8_reader(&[0xE9, 0x85, 0x0D]), ["\u{FFFD}".as_bytes(), b"\r".as_slice()].concat());
        // a byte that starts nothing, then a cut sequence: two
        assert_eq!(utf8_reader(&[0x85, 0xE2, 0x82]), ["\u{FFFD}", "\u{FFFD}"].concat().into_bytes());
        assert_eq!(path_unescape("a%20b"), Some("a b".to_string()));
        assert_eq!(path_unescape("a%2"), None);
        assert_eq!(go_atoi("+1"), Some(1));
        assert_eq!(go_atoi("1999 A"), None);
        assert_eq!(gopath::ext("dir.v2/file"), "");
        assert_eq!(gopath::ext("a/b.MP3"), ".MP3");
        #[cfg(not(windows))]
        {
            assert_eq!(gopath::clean("/music/./a/../b//c/"), "/music/b/c");
            assert_eq!(gopath::join(&["/music", "", "x.m3u"]), "/music/x.m3u");
            assert_eq!(gopath::clean("../a"), "../a");
        }
    }
}
