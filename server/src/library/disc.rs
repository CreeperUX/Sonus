//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! A disc's cover (`dc-<album>:<disc>`), which Navidrome keeps no state for and finds at every request
//! (`core/artwork/disc.go`, `folders_album.go`, `sources.go`): the album's folder images (and its root folder's, when
//! the album lives in disc folders), walked in `DiscArtPriority` order, a numbered file for this very disc first; the
//! disc's subtitle as a file name; the picture embedded in the disc's first song. Nothing found: the album's cover.
//!
//! Every file is under the album's library folder, named by the scanner's rows (folders and their image files),
//! never by the client.

use std::collections::HashSet;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension};

use super::query::{QueryError, Viewer};
use super::stream::inside_library;
use crate::artwork::find::slashes;
use crate::artwork::folders::{self, glob, json_strings};
use crate::gotime;
use crate::scanner::tags::pictures::{self, NoPicture};

/// `DiscArtworkID`.
pub fn disc_id(album_id: &str, disc: i64) -> String {
    format!("{album_id}:{disc}")
}

/// `ParseDiscArtworkID`: the album's id and the disc's number.
pub fn parse_disc_id(id: &str) -> Option<(&str, i64)> {
    let (album, number) = id.split_once(':')?;
    if number.is_empty() {
        return None;
    }
    // strconv.Atoi: an optional sign, then digits
    let digits = number.strip_prefix(['+', '-']).unwrap_or(number);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((album, number.parse().ok()?))
}

/// What a disc's cover is read from (`discArtworkReader`).
#[derive(Debug)]
pub struct DiscReader {
    pub album_id: String,
    pub disc: i64,
    /// Library-relative image files of the album's folders, in Navidrome's order.
    img_files: Vec<String>,
    disc_folders: HashSet<String>,
    multi_folder: bool,
    first_track: String,
    subtitle: String,
    root: PathBuf,
    /// `cacheTime`: the newest of the album's times and its folders' image times.
    pub cache_time: DateTime<Utc>,
}

/// What the walk found.
#[derive(Debug, PartialEq)]
pub enum Selected {
    Picture(Vec<u8>),
    /// Nothing: the album's cover is served instead.
    Exhausted,
    Navidromes(&'static str),
}

/// `newDiscArtworkReader`. None: the album is not there for this user (Navidrome's 70). Err: Navidrome's to answer.
pub fn load(conn: &Connection, viewer: &Viewer, album_id: &str, disc: i64) -> Result<Result<Option<DiscReader>, &'static str>, QueryError> {
    // the album as the user may read it
    let mut sql = "SELECT album.folder_ids, album.discs, album.updated_at, album.imported_at, album.library_id, library.path FROM album \
                   LEFT JOIN library ON library.id = album.library_id WHERE album.id = ?"
        .to_string();
    let mut args = vec![rusqlite::types::Value::Text(album_id.to_string())];
    if let Some(filter) = viewer.library_filter("album") {
        sql.push_str(" AND ");
        sql.push_str(&filter.sql);
        args.extend(filter.args);
    }
    type AlbumRow = (String, String, Option<String>, Option<String>, i64, Option<String>);
    let row: Option<AlbumRow> = conn
        .prepare(&sql)?
        .query_row(rusqlite::params_from_iter(args), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
        .optional()?;
    let Some((folder_ids, discs, updated_at, imported_at, _library_id, root)) = row else { return Ok(Ok(None)) };
    let Some(folder_ids) = json_strings(&folder_ids) else { return Ok(Err("an album's folders this server does not read as Go does")) };
    let discs: serde_json::Value = serde_json::from_str(if discs.is_empty() { "{}" } else { &discs }).unwrap_or(serde_json::Value::Null);
    let subtitle = discs.get(disc.to_string()).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let time = |text: &Option<String>| match text {
        None => Ok(None),
        Some(text) => gotime::parse(text).map(Some).ok_or(()),
    };
    let (Ok(updated_at), Ok(imported_at)) = (time(&updated_at), time(&imported_at)) else {
        return Ok(Err("an album's times this server does not read as Go does"));
    };
    let Some(root) = root else { return Ok(Err("an album without its library")) };

    // loadAlbumFoldersPaths: the album's folders (not missing), and their common parent when it is the album's root
    let Ok(album_folders) = folders::of_album(conn, &folder_ids)? else { return Ok(Err("a folder row this server does not read as Go does")) };
    let mut images_at = album_folders.iter().filter_map(|folder| folder.images_updated_at).max();
    let img_files = folders::images(&album_folders);

    // the disc's songs: its folders and its first song
    let mut sql = "SELECT media_file.path, media_file.folder_id FROM media_file WHERE album_id = ? AND disc_number = ?".to_string();
    let mut args: Vec<rusqlite::types::Value> = vec![album_id.to_string().into(), disc.into()];
    if let Some(filter) = viewer.library_filter("media_file") {
        sql.push_str(" AND ");
        sql.push_str(&filter.sql);
        args.extend(filter.args);
    }
    sql.push_str(" ORDER BY track_number ASC, media_file.rowid");
    let songs: Vec<(String, String)> =
        conn.prepare(&sql)?.query_map(rusqlite::params_from_iter(args), |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let first_track = songs.iter().map(|(path, _)| slashes(path.clone())).find(|path| !path.is_empty()).unwrap_or_default();
    let mut song_folders: Vec<String> = Vec::new();
    for (_, folder) in &songs {
        if !song_folders.contains(folder) {
            song_folders.push(folder.clone());
        }
    }
    let Ok(disc_folder_rows) = folders::load(conn, &song_folders, true)? else { return Ok(Err("a folder row this server does not read as Go does")) };
    let mut disc_folders = HashSet::new();
    for folder in &disc_folder_rows {
        disc_folders.insert(folder.rel());
        images_at = images_at.max(folder.images_updated_at);
    }
    let Some(cache_time) = [updated_at, imported_at, images_at].into_iter().flatten().max() else {
        return Ok(Err("a disc with no time at all: Navidrome's zero time"));
    };
    Ok(Ok(Some(DiscReader {
        album_id: album_id.to_string(),
        disc,
        img_files,
        disc_folders,
        multi_folder: folder_ids.len() > 1,
        first_track,
        subtitle,
        root: PathBuf::from(root),
        cache_time,
    })))
}

/// `extractDiscNumber`: the number right after the pattern's literal start.
fn disc_number_in(pattern: &str, name: &str) -> Option<i64> {
    let meta = pattern.find(['*', '?', '['])?;
    let rest = name.strip_prefix(&pattern[..meta])?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

/// The most a picture read here may be.
const MAX_PICTURE_BYTES: u64 = 64 << 20;

impl DiscReader {
    fn open(&self, rel: &str) -> Result<Vec<u8>, &'static str> {
        if !inside_library(rel) {
            return Err("an image path that leaves the library's folder");
        }
        let path = self.root.join(rel);
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() && meta.len() <= MAX_PICTURE_BYTES => std::fs::read(&path).map_err(|_| "a disc image that cannot be read"),
            _ => Err("a disc image that cannot be opened: Navidrome goes on with the next candidate"),
        }
    }

    /// `selectImage`: the first candidate of `priority` with a picture.
    pub fn select(&self, priority: &str) -> Selected {
        for pattern in priority.to_lowercase().split(',') {
            let pattern = pattern.trim();
            if pattern.is_empty() || pattern == "external" {
                continue;
            }
            let found = match pattern {
                "embedded" => {
                    if self.first_track.is_empty() {
                        continue;
                    }
                    if !inside_library(&self.first_track) {
                        return Selected::Navidromes("a song path that leaves the library's folder");
                    }
                    match pictures::picture(&self.root.join(&self.first_track), MAX_PICTURE_BYTES) {
                        Ok(bytes) => Some(Ok(bytes)),
                        Err(NoPicture::None) => None,
                        Err(NoPicture::TooLarge) => return Selected::Navidromes("an embedded picture over the size this server reads: Navidrome's"),
                        Err(NoPicture::Unreadable(_)) => {
                            return Selected::Navidromes("a song file whose pictures cannot be read here: Navidrome asks TagLib and ffmpeg");
                        }
                    }
                }
                "discsubtitle" => {
                    if self.subtitle.is_empty() {
                        continue;
                    }
                    self.img_files.iter().find(|file| stem(file).eq_ignore_ascii_case(&self.subtitle)).map(|file| self.open(file))
                }
                _ if self.img_files.is_empty() => continue,
                _ => self.matching(pattern),
            };
            match found {
                Some(Ok(bytes)) => return Selected::Picture(bytes),
                Some(Err(why)) => return Selected::Navidromes(why),
                None => {}
            }
        }
        Selected::Exhausted
    }

    /// `fromExternalFile`: a file numbered for this disc first, else the first that matches (in a multi-folder album,
    /// only in this disc's folders).
    fn matching(&self, pattern: &str) -> Option<Result<Vec<u8>, &'static str>> {
        let literal = !pattern.contains(['*', '?', '[']);
        let mut fallbacks = Vec::new();
        for file in &self.img_files {
            let name = file.rsplit('/').next().unwrap_or(file).to_lowercase();
            if glob(pattern, &name) != Some(true) {
                continue;
            }
            if !literal {
                if let Some(number) = disc_number_in(pattern, &name) {
                    if number != self.disc {
                        continue;
                    }
                    return Some(self.open(file));
                }
            }
            let dir = file.rfind('/').map(|at| &file[..at]).unwrap_or(".");
            if self.multi_folder && !self.disc_folders.contains(dir) {
                continue;
            }
            fallbacks.push(file);
        }
        fallbacks.first().map(|file| self.open(file))
    }
}

/// `utils.BaseName`: the file name without its extension.
fn stem(file: &str) -> &str {
    let base = file.rsplit('/').next().unwrap_or(file);
    base.rfind('.').map(|at| &base[..at]).unwrap_or(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disc_ids_are_read_as_navidrome_reads_them() {
        assert_eq!(parse_disc_id("5MBp09M784e3YBEhG2QWzJ:1"), Some(("5MBp09M784e3YBEhG2QWzJ", 1)));
        assert_eq!(parse_disc_id("a:+2"), Some(("a", 2)));
        assert_eq!(parse_disc_id("a:b:1"), None, "SplitN: the disc part is 'b:1'");
        for bad in ["a", "a:", "a:x", "a:1.5", ":"] {
            assert_eq!(parse_disc_id(bad), None, "{bad}");
        }
        assert_eq!(parse_disc_id(":1"), Some(("", 1)));
    }

    #[test]
    fn a_files_disc_number() {
        assert_eq!(disc_number_in("disc*.*", "disc2.jpg"), Some(2));
        assert_eq!(disc_number_in("disc*.*", "disc.jpg"), None);
        assert_eq!(disc_number_in("cover.*", "cover.jpg"), None);
    }

    /// A FLAC file with no audio: STREAMINFO, then one PICTURE block (a front cover of picture bytes).
    fn flac_with_picture(picture: &[u8]) -> Vec<u8> {
        let mut out = b"fLaC".to_vec();
        // STREAMINFO (not last), 34 bytes: block sizes 4096, no frame sizes, 44100 Hz, 2 channels, 16 bits, no samples
        out.extend_from_slice(&[0x00, 0, 0, 34, 0x10, 0x00, 0x10, 0x00, 0, 0, 0, 0, 0, 0]);
        out.extend_from_slice(&[0x0A, 0xC4, 0x42, 0xF0, 0, 0, 0, 0]);
        out.extend_from_slice(&[0; 16]);
        // PICTURE (last): type 3 (front cover), "image/jpeg", no description, 1 × 1, 24 bits, no palette
        let mut block = Vec::new();
        block.extend_from_slice(&3u32.to_be_bytes());
        block.extend_from_slice(&10u32.to_be_bytes());
        block.extend_from_slice(b"image/jpeg");
        block.extend_from_slice(&0u32.to_be_bytes());
        for value in [1u32, 1, 24, 0] {
            block.extend_from_slice(&value.to_be_bytes());
        }
        block.extend_from_slice(&(picture.len() as u32).to_be_bytes());
        block.extend_from_slice(picture);
        let length = block.len() as u32;
        out.push(0x80 | 6);
        out.extend_from_slice(&length.to_be_bytes()[1..]);
        out.extend_from_slice(&block);
        out
    }

    #[test]
    fn an_embedded_picture_is_bounded() {
        let dir = std::env::temp_dir().join(format!("sonus-embedded-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let picture: Vec<u8> = [&[0xFF, 0xD8, 0xFF, 0xE0][..], &[7u8; 996][..]].concat();
        let song = dir.join("one.flac");
        std::fs::write(&song, flac_with_picture(&picture)).unwrap();
        assert_eq!(pictures::picture(&song, 2000), Ok(picture.clone()), "within the limit: the picture's bytes");
        assert_eq!(pictures::picture(&song, 999), Err(NoPicture::TooLarge), "over it: Navidrome's");
        let bare = dir.join("bare.flac");
        let mut no_picture = flac_with_picture(&[]);
        no_picture.truncate(42);
        no_picture[4] |= 0x80; // STREAMINFO is the last block
        std::fs::write(&bare, no_picture).unwrap();
        assert_eq!(pictures::picture(&bare, 2000), Err(NoPicture::None), "no picture");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
