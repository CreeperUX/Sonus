//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! Where each kind of item gets its picture from (`core/artwork/resolve.go`, `folders_artist.go`, `playlist_cover.go`):
//!
//! - an album: `CoverArtPriority`, over the image files of its folders, the picture in its songs, and outside;
//! - an artist: the uploaded picture, then `ArtistArtPriority`, over the artist's folder and those above it, the folders of
//!   their albums, `ArtistImageFolder`, and outside;
//! - a playlist: the uploaded picture, an image beside its file under the same name, the image its file names; else four of
//!   its albums' covers put together (the caller's to do);
//! - a song: the picture in its file, and nothing else.
//!
//! (A radio has only an uploaded picture; Sonus has no radios.)
//!
//! The rows are read first (`album`, `artist`, …), then the files are looked at without the database (`next`). A walk stops
//! where outside is asked and can go on from there: who may be asked, and how, is the caller's to say.
//!
//! Every file is under the library's folder, or one of those the owner's settings name (the data folder, where uploads
//! are; `ArtistImageFolder`), or beside or named by a playlist's file.

use std::io::ErrorKind;
use std::path::Path;
use std::time::UNIX_EPOCH;

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params_from_iter};

use crate::config::LibraryOptions;
use crate::library::query::{QueryError, Viewer};
use crate::library::stream::inside_library;
use crate::scanner::config::FolderIdStyle;
use crate::scanner::metadata::folder_id;
use crate::scanner::tags::pictures::{self, NoPicture};
use crate::scanner::walk::is_image_file;

use super::folders::{self, compare_image_files, glob, json_strings};
use super::{Outcome, Trace, max_image_bytes};

/// A picture that was found.
#[derive(Debug, PartialEq)]
pub struct Picture {
    pub bytes: Vec<u8>,
    /// `item_artwork.source`: `folder`, `embedded`, `upload`.
    pub source: &'static str,
    /// The file it is, or is in, and that file's time (nanoseconds since 1970).
    pub path: String,
    pub mtime: i64,
}

/// Where a walk got to.
#[derive(Debug, PartialEq)]
pub enum Next {
    Found(Picture),
    /// Outside is to be asked now; `next` again goes on after it.
    Outside,
    /// There is nothing more to look at.
    Over,
    /// A picture was found and cannot be taken: in what step, and why. To be tried again later.
    Broken(&'static str, String),
}

/// One walk through the places a picture may be in.
#[derive(Debug, Default)]
pub struct Walk {
    /// The places still to look in, last first. None: it has not begun.
    left: Option<Vec<String>>,
    pub trace: Trace,
    /// Something that should have been readable was not: the end of the walk then says nothing for certain.
    pub unreadable: bool,
}

/// What one place held.
enum Tried {
    Found(Picture),
    Miss,
    Unreadable,
    Broken(&'static str, String),
}

impl Walk {
    /// The next place of a priority setting.
    fn place(&mut self, priority: &str) -> Option<String> {
        let places = || priority.to_lowercase().split(',').rev().map(|place| place.trim().to_string()).filter(|place| !place.is_empty()).collect();
        self.left.get_or_insert_with(places).pop()
    }

    /// Notes what a place held. Some: the walk stops here.
    fn note(&mut self, candidate: &str, tried: Tried) -> Option<Next> {
        match tried {
            Tried::Found(picture) => {
                self.trace.add(candidate, Outcome::Hit, picture.path.clone());
                Some(Next::Found(picture))
            }
            Tried::Broken(stage, why) => {
                self.trace.add(candidate, Outcome::Hit, "");
                Some(Next::Broken(stage, why))
            }
            Tried::Miss => {
                self.trace.add(candidate, Outcome::Miss, "");
                None
            }
            Tried::Unreadable => {
                self.trace.add(candidate, Outcome::Unreadable, "");
                self.unreadable = true;
                None
            }
        }
    }
}

// ---------------------------------------------------------------- files

/// A file's time in nanoseconds since 1970, as Go's `ModTime().UnixNano()`; 0 when it cannot be told.
fn mtime(path: &Path) -> i64 {
    let since = std::fs::metadata(path).and_then(|meta| meta.modified()).ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok());
    since.and_then(|since| i64::try_from(since.as_nanos()).ok()).unwrap_or(0)
}

/// `filepath.Join` of a folder and a path in it: how a picture's file is noted.
fn absolute(root: &str, rel: &str) -> String {
    let joined = format!("{}/{rel}", root.trim_end_matches(['/', '\\']));
    if cfg!(windows) { joined.replace('/', "\\") } else { joined }
}

/// The picture file at `path`. `missing`: what it means that it is not there.
fn picture_file(path: String, source: &'static str, limit: u64, missing: Tried) -> Tried {
    let file = Path::new(&path);
    match std::fs::File::open(file) {
        Err(e) if e.kind() == ErrorKind::NotFound => return missing,
        Err(_) => return Tried::Unreadable,
        Ok(_) => {}
    }
    match std::fs::metadata(file) {
        Ok(meta) if meta.len() > limit => Tried::Broken("read", format!("image exceeds size cap {limit}")),
        _ => match std::fs::read(file) {
            Ok(bytes) => Tried::Found(Picture { bytes, source, mtime: mtime(file), path }),
            Err(e) => Tried::Broken("read", e.to_string()),
        },
    }
}

/// `resolveLocalFile`: a picture file named by a setting, an upload or a playlist.
fn local_file(path: Option<String>, source: &'static str, limit: u64) -> Tried {
    match path.filter(|path| is_image_file(path)) {
        Some(path) => picture_file(path, source, limit, Tried::Miss),
        None => Tried::Miss,
    }
}

/// The first of these library-relative image files that can be read. The scanner saw them: that one is gone is not that
/// there never was one.
fn first_readable<'a>(root: &str, files: impl Iterator<Item = &'a String>, limit: u64) -> Tried {
    let mut found = Tried::Miss;
    for file in files.filter(|file| inside_library(file)) {
        match picture_file(absolute(root, file), "folder", limit, Tried::Unreadable) {
            Tried::Unreadable => found = Tried::Unreadable,
            tried => return tried,
        }
    }
    found
}

/// `fromExternalFile`: the image of these files whose name matches.
fn image_of(root: &str, files: &[String], pattern: &str, limit: u64) -> Tried {
    let matches = |file: &&String| {
        let name = file.rsplit('/').next().unwrap_or(file);
        glob(pattern, &name.to_lowercase()) == Some(true) && is_image_file(name)
    };
    first_readable(root, files.iter().filter(matches), limit)
}

/// `resolveEmbedded`: the picture in a song's file.
fn embedded(root: &str, song: &str, limit: u64) -> Tried {
    if song.is_empty() {
        return Tried::Miss;
    }
    if !inside_library(song) {
        return Tried::Unreadable;
    }
    let path = absolute(root, song);
    match pictures::picture(Path::new(&path), limit) {
        Ok(bytes) => Tried::Found(Picture { bytes, source: "embedded", mtime: mtime(Path::new(&path)), path }),
        Err(NoPicture::None) => Tried::Miss,
        Err(NoPicture::TooLarge) => Tried::Broken("read", format!("image exceeds size cap {limit}")),
        Err(NoPicture::Unreadable(_)) => Tried::Unreadable,
    }
}

/// The names in a folder, sorted, as Go's `os.ReadDir` gives them; whether each is a folder.
fn names_in(folder: &str) -> Vec<(String, bool)> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut names: Vec<(String, bool)> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            Some((entry.file_name().into_string().ok()?, entry.file_type().is_ok_and(|kind| kind.is_dir())))
        })
        .collect();
    names.sort();
    names
}

/// A file name without its extension (`utils.BaseName`).
fn stem(name: &str) -> &str {
    name.rfind('.').map_or(name, |at| &name[..at])
}

/// The image in `folder` called `name`, in any letter case.
fn image_named(folder: &str, name: &str) -> Option<String> {
    let wanted = name.to_lowercase();
    let found = names_in(folder).into_iter().find(|(file, is_folder)| !is_folder && stem(file).to_lowercase() == wanted && is_image_file(file));
    found.map(|(file, _)| absolute(folder, &file))
}

// ---------------------------------------------------------------- the rows

/// What was read of an item: None when it is not there for this user; Err for rows this server does not read as Go does.
pub type Loaded<T> = Result<Result<Option<T>, &'static str>, QueryError>;

const ODD_FOLDER: &str = "a folder row this server does not read as Go does";
const ODD_ALBUM: &str = "an album's folders this server does not read as Go does";

/// `sql` with the viewer's library filter on `table` added.
fn for_viewer(viewer: &Viewer, table: &str, sql: &str, id: &str) -> (String, Vec<Value>) {
    let mut args = vec![Value::Text(id.to_string())];
    match viewer.library_filter(table) {
        None => (sql.to_string(), args),
        Some(filter) => {
            args.extend(filter.args);
            (format!("{sql} AND {}", filter.sql), args)
        }
    }
}

/// Where an album's cover may be.
#[derive(Debug)]
pub struct Album {
    pub name: String,
    pub artist: String,
    pub mbz_id: String,
    root: String,
    images: Vec<String>,
    /// The song whose picture stands for the album's.
    song: String,
}

pub fn album(conn: &Connection, viewer: &Viewer, id: &str) -> Loaded<Album> {
    let sql = "SELECT album.name, album.album_artist, coalesce(album.mbz_album_id, ''), album.folder_ids, album.embed_art_path, library.path \
               FROM album LEFT JOIN library ON library.id = album.library_id WHERE album.id = ?";
    let (sql, args) = for_viewer(viewer, "album", sql, id);
    type Row = (String, String, String, String, String, Option<String>);
    let row: Option<Row> =
        conn.prepare_cached(&sql)?.query_row(params_from_iter(args), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).optional()?;
    let Some((name, artist, mbz_id, folder_ids, song, root)) = row else { return Ok(Ok(None)) };
    let Some(root) = root else { return Ok(Err("an album without its library")) };
    let Some(folder_ids) = json_strings(&folder_ids) else { return Ok(Err(ODD_ALBUM)) };
    let Ok(album_folders) = folders::of_album(conn, &folder_ids)? else { return Ok(Err(ODD_FOLDER)) };
    Ok(Ok(Some(Album { name, artist, mbz_id, root, images: folders::images(&album_folders), song: song.replace('\\', "/") })))
}

impl Album {
    pub fn next(&self, walk: &mut Walk, options: &LibraryOptions) -> Next {
        let limit = max_image_bytes(options);
        while let Some(place) = walk.place(&options.cover_art_priority) {
            let tried = match place.as_str() {
                "external" => return Next::Outside,
                "embedded" => embedded(&self.root, &self.song, limit),
                _ if self.images.is_empty() => {
                    walk.trace.add(place, Outcome::Skipped, "no images in album folder");
                    continue;
                }
                pattern => image_of(&self.root, &self.images, pattern, limit),
            };
            if let Some(next) = walk.note(&place, tried) {
                return next;
            }
        }
        Next::Over
    }
}

/// Where an artist's picture may be.
#[derive(Debug)]
pub struct Artist {
    pub id: String,
    pub name: String,
    pub mbz_id: String,
    upload: Option<String>,
    /// Of the albums that are this artist's alone; None: there are none.
    albums: Option<ArtistAlbums>,
}

#[derive(Debug)]
struct ArtistAlbums {
    root: String,
    images: Vec<String>,
    /// The artist's folder in the library ("": the library's own).
    folder: Option<String>,
}

/// `UploadedImagePath`.
fn upload_path(options: &LibraryOptions, entity: &str, file: &str) -> Option<String> {
    (!file.is_empty()).then(|| absolute(&options.data_folder, &format!("artwork/{entity}/{file}")))
}

/// The folder that holds all of these (`commonDir`).
fn common_folder(folders: &[String]) -> String {
    let mut common: Vec<&str> = folders.first().map(|folder| folder.split('/').filter(|part| !part.is_empty()).collect()).unwrap_or_default();
    for folder in folders {
        let same = common.iter().zip(folder.split('/')).take_while(|(a, b)| **a == *b).count();
        common.truncate(same);
    }
    common.join("/")
}

/// The folder above; None: above the library's own.
fn above(folder: &str) -> Option<&str> {
    if folder.is_empty() { None } else { Some(folder.rsplit_once('/').map_or("", |(above, _)| above)) }
}

pub fn artist(conn: &Connection, viewer: &Viewer, options: &LibraryOptions, id: &str) -> Loaded<Artist> {
    // selectArtist: an artist of a library, one of the user's
    let sql = "SELECT artist.name, coalesce(artist.mbz_artist_id, ''), coalesce(artist.uploaded_image, '') FROM artist \
               JOIN library_artist ON library_artist.artist_id = artist.id WHERE artist.id = ?";
    let (sql, args) = for_viewer(viewer, "library_artist", sql, id);
    let row: Option<(String, String, String)> =
        conn.prepare_cached(&format!("{sql} LIMIT 1"))?.query_row(params_from_iter(args), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let Some((name, mbz_id, upload)) = row else { return Ok(Ok(None)) };
    // SoleAlbumArtistFilter
    let sql = "SELECT album.folder_ids, album.library_id, library.path FROM album JOIN library ON library.id = album.library_id \
               WHERE album.id IN (SELECT album_id FROM album_artists WHERE artist_id = ? AND role = 'albumartist') \
               AND json_array_length(album.participants, '$.albumartist') = 1";
    let (sql, args) = for_viewer(viewer, "album", sql, id);
    let rows: Vec<(String, i32, String)> =
        conn.prepare_cached(&sql)?.query_map(params_from_iter(args), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut albums = None;
    if let Some((_, library, root)) = rows.first() {
        let Some(of_albums) = rows.iter().map(|(ids, _, _)| json_strings(ids)).collect::<Option<Vec<_>>>() else { return Ok(Err(ODD_ALBUM)) };
        let Ok(all) = folders::load(conn, &of_albums.concat(), false)? else { return Ok(Err(ODD_FOLDER)) };
        // loadArtistAlbumRoots: one per album, the folder that holds those of all its discs
        let mut roots: Vec<String> = of_albums
            .iter()
            .map(|ids| ids.iter().filter_map(|id| all.iter().find(|folder| folder.id == *id)).map(|folder| folder.rel()).collect::<Vec<_>>())
            .filter(|folders| !folders.is_empty())
            .map(|folders| common_folder(&folders))
            .collect();
        roots.sort();
        roots.dedup();
        // loadArtistFolder: two albums meet in the artist's folder; a single one is in it
        let folder = match roots.as_slice() {
            [] => None,
            [one] => above(one).map(str::to_string),
            several => Some(common_folder(several)),
        };
        // only one the scanner knows
        let folder = match folder {
            Some(folder) => {
                let id = folder_id(*library, if folder.is_empty() { "." } else { &folder }, FolderIdStyle::Auto);
                conn.prepare_cached("SELECT 1 FROM folder WHERE id = ? AND missing = 0")?.exists([id])?.then_some(folder)
            }
            None => None,
        };
        albums = Some(ArtistAlbums { root: root.clone(), images: folders::images(&all), folder });
    }
    Ok(Ok(Some(Artist { id: id.to_string(), name, mbz_id, upload: upload_path(options, "artist", &upload), albums })))
}

/// `fs.Glob` in a folder of the library: the library-relative image files, in the order they count.
fn matching(root: &str, folder: &str, pattern: &str) -> Vec<String> {
    let join = |folder: &str, name: &str| if folder.is_empty() { name.to_string() } else { format!("{folder}/{name}") };
    let mut found = vec![folder.to_string()];
    for part in pattern.split('/').filter(|part| !part.is_empty() && *part != ".") {
        let mut deeper = Vec::new();
        for folder in &found {
            if part == ".." {
                deeper.extend(above(folder).map(str::to_string));
            } else if part.contains(['*', '?', '[', '\\']) {
                let names = names_in(&absolute(root, folder)).into_iter().map(|(name, _)| name);
                deeper.extend(names.filter(|name| glob(part, name) == Some(true)).map(|name| join(folder, &name)));
            } else if Path::new(&absolute(root, &join(folder, part))).exists() {
                deeper.push(join(folder, part));
            }
        }
        found = deeper;
    }
    found.retain(|path| is_image_file(path));
    found.sort_by(|a, b| compare_image_files(a, b));
    found
}

/// `maxArtistFolderTraversalDepth`: how many folders are looked in, the artist's own and those above it.
const ARTIST_FOLDERS: usize = 3;

/// `fromArtistFolder`: the artist's folder, then those above it, up to the library's own.
fn in_artist_folder(root: &str, folder: &str, pattern: &str, limit: u64) -> Tried {
    let mut found = Tried::Miss;
    for folder in std::iter::successors(Some(folder), |folder| above(folder)).take(ARTIST_FOLDERS) {
        match first_readable(root, matching(root, folder, pattern).iter(), limit) {
            Tried::Miss => {}
            Tried::Unreadable => found = Tried::Unreadable,
            tried => return tried,
        }
    }
    found
}

impl Artist {
    pub fn next(&self, walk: &mut Walk, options: &LibraryOptions) -> Next {
        let limit = max_image_bytes(options);
        if walk.left.is_none() {
            if let Some(next) = walk.note("upload", local_file(self.upload.clone(), "upload", limit)) {
                return next;
            }
            if walk.unreadable {
                // it comes before everything else, which would be taken as if there were none
                walk.left = Some(Vec::new());
            }
        }
        while let Some(place) = walk.place(&options.artist_art_priority) {
            let tried = match (place.as_str(), &self.albums) {
                ("external", _) => return Next::Outside,
                ("image-folder", _) => {
                    let folder = &options.artist_image_folder;
                    let names = [&self.mbz_id, &self.name].into_iter().filter(|name| !name.is_empty() && !folder.is_empty());
                    local_file(names.into_iter().find_map(|name| image_named(folder, name)), "folder", limit)
                }
                (_, None) => {
                    walk.trace.add(place, Outcome::Skipped, "artist has no albums");
                    continue;
                }
                (pattern, Some(albums)) => match (pattern.strip_prefix("album/"), &albums.folder) {
                    (Some(pattern), _) => image_of(&albums.root, &albums.images, pattern, limit),
                    (None, Some(folder)) => in_artist_folder(&albums.root, folder, pattern, limit),
                    (None, None) => {
                        walk.trace.add(place, Outcome::Skipped, "no artist folder");
                        continue;
                    }
                },
            };
            if let Some(next) = walk.note(&place, tried) {
                return next;
            }
        }
        Next::Over
    }
}

/// Where a playlist's own picture may be. Without one it gets its albums' covers put together.
#[derive(Debug)]
pub struct Playlist {
    upload: Option<String>,
    /// The playlist's file, empty for one made here.
    file: String,
    /// The image its file names: a path or an address.
    image: String,
}

pub fn playlist(conn: &Connection, viewer: &Viewer, options: &LibraryOptions, id: &str) -> Loaded<Playlist> {
    let seen = crate::library::catalog::playlist_filter(viewer);
    let mut args = vec![Value::Text(id.to_string())];
    args.extend(seen.args);
    let sql = format!("SELECT coalesce(uploaded_image, ''), path, coalesce(external_image_url, '') FROM playlist WHERE id = ? AND {}", seen.sql);
    let row: Option<(String, String, String)> =
        conn.prepare_cached(&sql)?.query_row(params_from_iter(args), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    Ok(Ok(row.map(|(upload, file, image)| Playlist { upload: upload_path(options, "playlist", &upload), file, image })))
}

/// `classifyPlaylistImage`: the path of an image named by a playlist; None: an address, which is not asked for.
fn local_image(image: &str) -> Option<String> {
    let scheme = image.split_once(':').map(|(scheme, _)| scheme.to_ascii_lowercase());
    match scheme.as_deref() {
        _ if image.is_empty() => None,
        Some("http" | "https") => None,
        Some("file") => {
            // file:///a/b%20c: the path after the host
            let rest = &image["file:".len()..];
            let path = rest.strip_prefix("//").map_or(rest, |rest| rest.find('/').map_or("", |at| &rest[at..]));
            let path = path.split(['?', '#']).next().unwrap_or_default();
            Some(percent_decode(path)).filter(|path| !path.is_empty())
        }
        _ => Some(image.to_string()),
    }
}

/// `%20` and the like; what is no such code stays as it is.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let code = bytes.get(at + 1..at + 3).and_then(|hex| std::str::from_utf8(hex).ok()).filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()));
        match code.and_then(|hex| u8::from_str_radix(hex, 16).ok()).filter(|_| bytes[at] == b'%') {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Playlist {
    /// The playlist's own picture, or none. Nothing is noted of the way, as in Navidrome, but what could not be read.
    pub fn next(&self, walk: &mut Walk, options: &LibraryOptions) -> Next {
        let limit = max_image_bytes(options);
        let beside = || {
            let file = Path::new(&self.file);
            image_named(file.parent()?.to_str()?, stem(file.file_name()?.to_str()?))
        };
        let places: [(&dyn Fn() -> Option<String>, &'static str); 3] =
            [(&|| self.upload.clone(), "upload"), (&beside, "folder"), (&|| local_image(&self.image), "folder")];
        for (path, source) in places {
            match local_file(path(), source, limit) {
                Tried::Found(picture) => return Next::Found(picture),
                Tried::Broken(stage, why) => return Next::Broken(stage, why),
                Tried::Miss => {}
                Tried::Unreadable => {
                    // it comes before the albums' covers, which would replace it
                    walk.trace.add(source, Outcome::Unreadable, "");
                    walk.unreadable = true;
                    return Next::Over;
                }
            }
        }
        Next::Over
    }
}

/// Where a song's own picture may be: in its file.
#[derive(Debug)]
pub struct Song {
    root: String,
    path: String,
    has_picture: bool,
}

pub fn song(conn: &Connection, viewer: &Viewer, id: &str) -> Loaded<Song> {
    let sql = "SELECT library.path, media_file.path, media_file.has_cover_art FROM media_file LEFT JOIN library ON library.id = media_file.library_id \
               WHERE media_file.id = ?";
    let (sql, args) = for_viewer(viewer, "media_file", sql, id);
    let row: Option<(Option<String>, String, bool)> =
        conn.prepare_cached(&sql)?.query_row(params_from_iter(args), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    match row {
        None => Ok(Ok(None)),
        Some((None, _, _)) => Ok(Err("a song without its library")),
        Some((Some(root), path, has_picture)) => Ok(Ok(Some(Song { root, path: path.replace('\\', "/"), has_picture }))),
    }
}

impl Song {
    pub fn next(&self, walk: &mut Walk, options: &LibraryOptions) -> Next {
        if !options.enable_media_file_cover_art {
            walk.trace.add("embedded", Outcome::Skipped, "EnableMediaFileCoverArt is off");
        } else if !self.has_picture {
            walk.trace.add("embedded", Outcome::Miss, "the track has no embedded cover art");
        } else if let Some(next) = walk.note("embedded", embedded(&self.root, &self.path, max_image_bytes(options))) {
            return next;
        }
        Next::Over
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_albums_meet_in() {
        let common = |folders: &[&str]| common_folder(&folders.iter().map(|folder| folder.to_string()).collect::<Vec<_>>());
        assert_eq!(common(&["A/One/CD1", "A/One/CD2"]), "A/One");
        assert_eq!(common(&["A/Album", "A/Album2"]), "A", "whole names only");
        assert_eq!(common(&["A/One"]), "A/One");
        assert_eq!(common(&["A", "B"]), "");
        assert_eq!(common(&["", "A"]), "");
        assert_eq!((above("A/B"), above("A"), above("")), (Some("A"), Some(""), None));
    }

    #[test]
    fn an_image_a_playlist_names() {
        assert_eq!(local_image(""), None);
        assert_eq!(local_image("https://example.com/a.jpg"), None);
        assert_eq!(local_image("HTTP://example.com/a.jpg"), None);
        assert_eq!(local_image("/music/a b.jpg").as_deref(), Some("/music/a b.jpg"));
        assert_eq!(local_image("C:\\music\\a.jpg").as_deref(), Some("C:\\music\\a.jpg"));
        assert_eq!(local_image("file:///music/a%20b%C3%A9.jpg?x").as_deref(), Some("/music/a bé.jpg"));
        assert_eq!(local_image("file://host/a%zz.jpg").as_deref(), Some("/a%zz.jpg"));
        assert_eq!(local_image("file://host"), None);
    }

    /// A folder for the test, with these files in it.
    fn folder(files: &[&str]) -> String {
        let dir = std::env::temp_dir().join(format!("sonus-find-{}", crate::id::random_hex(8).unwrap()));
        for file in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, file).unwrap();
        }
        dir.to_str().unwrap().to_string()
    }

    fn found(tried: Tried) -> Option<String> {
        match tried {
            Tried::Found(picture) => Some(String::from_utf8(picture.bytes).unwrap()),
            Tried::Miss => None,
            Tried::Unreadable => Some("unreadable".into()),
            Tried::Broken(_, why) => Some(why),
        }
    }

    #[test]
    fn an_artists_folder_and_those_above_it() {
        let root = folder(&["artist.jpg", "A/artist.txt", "A/artist.2.png", "A/artist.png", "A/B/C/artist.jpg", "A/B/C/D/x.jpg", "A/images/artist.jpg"]);
        let find = |at: &str, pattern: &str| found(in_artist_folder(&root, at, pattern, 100));
        assert_eq!(find("A/B/C", "artist.*").as_deref(), Some("A/B/C/artist.jpg"));
        assert_eq!(find("A/B", "artist.*").as_deref(), Some("A/artist.png"), "the one above; without a number first; no text file");
        assert_eq!(find("A/B/C/D", "artist.png"), None, "three folders at most");
        assert_eq!(find("", "artist.*").as_deref(), Some("artist.jpg"));
        assert_eq!(find("A", "images/artist.*").as_deref(), Some("A/images/artist.jpg"));
        assert_eq!(find("A", "[a"), None);
        assert_eq!(found(in_artist_folder(&root, "", "artist.*", 3)).as_deref(), Some("image exceeds size cap 3"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_image_that_can_be_read_and_the_one_of_a_name() {
        let root = folder(&["A/cover.2.jpg", "A/Beyoncé.JPG", "A/beyoncé.txt"]);
        let files = ["A/cover.jpg".to_string(), "A/cover.2.jpg".into(), "../cover.jpg".into()];
        assert_eq!(found(image_of(&root, &files, "cover.*", 100)).as_deref(), Some("A/cover.2.jpg"), "the first is gone");
        assert_eq!(found(image_of(&root, &files[..1], "cover.*", 100)).as_deref(), Some("unreadable"));
        assert_eq!(found(image_of(&root, &files, "folder.*", 100)), None);
        assert_eq!(image_named(&absolute(&root, "A"), "BEYONCÉ"), Some(absolute(&root, "A/Beyoncé.JPG")));
        assert_eq!(image_named(&absolute(&root, "none"), "x"), None);
        std::fs::remove_dir_all(root).unwrap();
    }
}
