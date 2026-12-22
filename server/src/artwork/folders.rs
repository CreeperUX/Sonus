//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! The library's folders and the image files in them, as the scanner's rows name them (`core/artwork/folders_album.go`):
//! which folders are an album's, in what order their images count, and Go's file name patterns.

use std::cmp::Ordering;
use std::collections::HashSet;

use chrono::{DateTime, Utc};
use rusqlite::Connection;

use crate::gotime;
use crate::library::natural;
use crate::library::query::QueryError;

/// A JSON list of strings, as Go keeps one in a column; None: something else.
pub fn json_strings(text: &str) -> Option<Vec<String>> {
    serde_json::from_str(if text.is_empty() { "[]" } else { text }).ok()
}

/// A folder of the library, as the scanner notes it.
pub struct Folder {
    pub id: String,
    pub parent_id: String,
    path: String,
    name: String,
    num_audio_files: i64,
    image_files: Vec<String>,
    pub images_updated_at: Option<DateTime<Utc>>,
    library_id: i64,
}

impl Folder {
    /// The folder's library-relative path (`path.Join(f.Path, f.Name)` without a leading slash).
    pub fn rel(&self) -> String {
        join_rel(&self.path, &self.name)
    }
}

/// Go's `path.Join` of two parts, cleaned, without a leading slash.
pub fn join_rel(a: &str, b: &str) -> String {
    let joined = format!("{a}/{b}");
    let mut parts: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

const FOLDER_COLUMNS: &str = "id, parent_id, path, name, num_audio_files, image_files, images_updated_at, library_id";

fn folder_from(r: &rusqlite::Row) -> rusqlite::Result<Option<Folder>> {
    let images: String = r.get(5)?;
    let updated: Option<String> = r.get(6)?;
    let Some(image_files) = json_strings(&images) else { return Ok(None) };
    let images_updated_at = match updated.as_deref() {
        None => None,
        Some(text) => match gotime::parse(text) {
            Some(time) => Some(time),
            None => return Ok(None),
        },
    };
    Ok(Some(Folder {
        id: r.get(0)?,
        parent_id: r.get(1)?,
        path: r.get(2)?,
        name: r.get(3)?,
        num_audio_files: r.get(4)?,
        image_files,
        images_updated_at,
        library_id: r.get(7)?,
    }))
}

/// Folders by id; Err(()) for a row this server does not read as Go does.
pub fn load(conn: &Connection, ids: &[String], missing_too: bool) -> Result<Result<Vec<Folder>, ()>, QueryError> {
    if ids.is_empty() {
        return Ok(Ok(Vec::new()));
    }
    let marks = vec!["?"; ids.len()].join(",");
    let missing = if missing_too { "" } else { " AND missing = 0" };
    let sql = format!("SELECT {FOLDER_COLUMNS} FROM folder WHERE id IN ({marks}){missing}");
    let mut statement = conn.prepare(&sql)?;
    let rows: Vec<Option<Folder>> = statement.query_map(rusqlite::params_from_iter(ids), folder_from)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows.into_iter().collect::<Option<Vec<_>>>().ok_or(()))
}

/// `compareImageFiles`: by name without extension (natural order), then shallower first, then the whole path.
pub fn compare_image_files(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let stem = |p: &str| {
        let base = p.rsplit('/').next().unwrap_or(p);
        base.rfind('.').map(|at| base[..at].to_string()).unwrap_or_else(|| base.to_string())
    };
    natural::compare_fold(&stem(&a), &stem(&b)).then_with(|| a.matches('/').count().cmp(&b.matches('/').count())).then_with(|| natural::compare_fold(&a, &b))
}

/// `loadAlbumFoldersPaths`: the folders with these ids that are there, and their common parent when it is the album's root
/// (its songs live in folders of their discs). Err(()): a row this server does not read as Go does.
pub fn of_album(conn: &Connection, folder_ids: &[String]) -> Result<Result<Vec<Folder>, ()>, QueryError> {
    let Ok(mut album_folders) = load(conn, folder_ids, false)? else { return Ok(Err(())) };
    let ids: HashSet<&str> = folder_ids.iter().map(String::as_str).collect();
    let parent_id = match album_folders.first() {
        Some(first)
            if !first.parent_id.is_empty() && !ids.contains(first.parent_id.as_str()) && album_folders.iter().all(|f| f.parent_id == first.parent_id) =>
        {
            Some(first.parent_id.clone())
        }
        _ => None,
    };
    let any_images = album_folders.iter().any(|f| !f.image_files.is_empty());
    if let Some(parent_id) = parent_id.filter(|_| !(album_folders.len() < 2 && any_images)) {
        let Ok(found) = load(conn, &[parent_id], true)? else { return Ok(Err(())) };
        if let Some(parent) = found.into_iter().next().filter(|parent| !parent.parent_id.is_empty()) {
            // HasAudioOutsideFolders: the parent holds no other album's audio
            let other_audio = parent.num_audio_files > 0 || {
                let rel = parent.rel();
                let escaped = rel.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
                let marks = vec!["?"; folder_ids.len()].join(",");
                let sql = format!(
                    "SELECT EXISTS (SELECT 1 FROM folder WHERE library_id = ? AND missing = 0 AND num_audio_files > 0 AND id NOT IN ({marks}) \
                     AND (path = ? OR path LIKE ? ESCAPE '\\'))"
                );
                let mut args: Vec<rusqlite::types::Value> = vec![parent.library_id.into()];
                args.extend(folder_ids.iter().map(|id| rusqlite::types::Value::Text(id.clone())));
                args.push(rel.clone().into());
                args.push(format!("{escaped}/%").into());
                conn.prepare(&sql)?.query_row(rusqlite::params_from_iter(args), |r| r.get::<_, bool>(0))?
            };
            if !other_audio {
                album_folders.push(parent);
            }
        }
    }
    Ok(Ok(album_folders))
}

/// `folderImages`: the library-relative image files of folders, in the order they count.
pub fn images(folders: &[Folder]) -> Vec<String> {
    let mut files: Vec<String> = folders
        .iter()
        .flat_map(|folder| {
            let rel = folder.rel();
            folder.image_files.iter().map(move |image| join_rel(&rel, image))
        })
        .collect();
    files.sort_by(|a, b| compare_image_files(a, b));
    files
}

/// Go's `filepath.Match` for a file name (no separators in it): `*`, `?`, `[…]` with ranges and `^`. None: a
/// malformed pattern.
pub fn glob(pattern: &str, name: &str) -> Option<bool> {
    fn class(pattern: &[char], c: char) -> Result<(bool, usize), ()> {
        // pattern starts after '['; returns (matched, length consumed including ']')
        let mut i = 0;
        let negated = pattern.first() == Some(&'^');
        if negated {
            i += 1;
        }
        let mut matched = false;
        let mut first = true;
        loop {
            let Some(&lo) = pattern.get(i) else { return Err(()) };
            if lo == ']' && !first {
                return Ok((matched != negated, i + 1));
            }
            first = false;
            if lo == '\\' {
                return Err(());
            }
            i += 1;
            let mut hi = lo;
            if pattern.get(i) == Some(&'-') && pattern.get(i + 1).is_some_and(|&c| c != ']') {
                hi = pattern[i + 1];
                if hi == '\\' {
                    return Err(());
                }
                i += 2;
            }
            if lo <= c && c <= hi {
                matched = true;
            }
        }
    }
    fn go(p: &[char], n: &[char]) -> Result<bool, ()> {
        match p.first() {
            None => Ok(n.is_empty()),
            Some('*') => {
                let rest = &p[1..];
                for skip in 0..=n.len() {
                    if go(rest, &n[skip..])? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Some('?') => Ok(!n.is_empty() && go(&p[1..], &n[1..])?),
            Some('[') => {
                let Some(&c) = n.first() else {
                    class(&p[1..], ' ')?;
                    return Ok(false);
                };
                let (matched, used) = class(&p[1..], c)?;
                Ok(matched && go(&p[1 + used..], &n[1..])?)
            }
            Some('\\') => Err(()),
            Some(&c) => Ok(n.first() == Some(&c) && go(&p[1..], &n[1..])?),
        }
    }
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    go(&p, &n).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_match_as_go_matches_them() {
        assert_eq!(glob("disc*.*", "disc1.jpg"), Some(true));
        assert_eq!(glob("disc*.*", "disc.jpg"), Some(true));
        assert_eq!(glob("disc*.*", "cover.jpg"), Some(false));
        assert_eq!(glob("cd?.png", "cd2.png"), Some(true));
        assert_eq!(glob("cd?.png", "cd12.png"), Some(false));
        assert_eq!(glob("[ab]*.jpg", "back.jpg"), Some(true));
        assert_eq!(glob("[^ab]*.jpg", "back.jpg"), Some(false));
        assert_eq!(glob("[a-c]x", "bx"), Some(true));
        assert_eq!(glob("cover.jpg", "cover.jpg"), Some(true));
        assert_eq!(glob("[a", "a"), None);
    }

    #[test]
    fn image_files_in_navidromes_order() {
        let mut files = vec!["a/cover.2.jpg", "a/b/cover.jpg", "a/Cover.jpg", "a/cover.10.jpg", "a/back.jpg"];
        files.sort_by(|a, b| compare_image_files(a, b));
        assert_eq!(files, ["a/back.jpg", "a/Cover.jpg", "a/b/cover.jpg", "a/cover.2.jpg", "a/cover.10.jpg"]);
        assert_eq!(join_rel("Artist", "Album"), "Artist/Album");
        assert_eq!(join_rel("", "Album"), "Album");
        assert_eq!(join_rel("/a/", "b/"), "a/b");
    }
}
