//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! A cover's bytes (`getCoverArt`: `server/subsonic/media_retrieval.go`, `core/artwork/artwork.go`, `server/imghttp`).
//! First what is noted: the picture the artwork state names (`item_artwork`, `artwork`), from where that state says it is:
//! its own file, the image store, or, resized, the cache of resized pictures. Where nothing is noted yet, the picture is
//! looked for in the files right now (artwork/find.rs; nobody outside is asked) and shown, and the item is queued so that
//! it is settled (artwork/queue.rs); so is one whose noted picture cannot be shown any more. Nothing is noted here itself.
//!
//! Left to Navidrome: a radio's picture, and new sizes while it encodes them as WebP (`EnableWebPEncoding`); and what every
//! method leaves to it (mod.rs: an error in another format than JSON, a database that cannot be read). Without Navidrome a
//! radio has the placeholder (radios are gone), and new sizes are JPEG or PNG whatever that setting says.

use std::path::{Path, PathBuf};

use hyper::header::{self, HeaderName, HeaderValue};
use rusqlite::OptionalExtension;
use rusqlite::types::Value;
use sha1::{Digest, Sha1};

use crate::artwork::{Kind, find, max_image_bytes, queue, read_file};
use crate::config::LibraryOptions;
use crate::gotime;
use crate::scanner::walk::is_image_file;
use crate::subsonic::respond::GENERIC;

use super::browse::{int_or, string};
use super::query::{self, Cond, ListOptions, QueryError, Song, Viewer};
use super::writes::{self, Item};
use super::{NOT_FOUND, Reply, Scope, filecache::Cache};

/// A cover art id as Navidrome's `model.ParseArtworkID` reads it.
#[derive(Debug, PartialEq)]
struct CoverId<'a> {
    kind: &'a str,
    id: &'a str,
    /// The picture's hash the client asks for (`al-<id>_<hash>`), empty when the id has none.
    hash: &'a str,
}

/// `isImageHash`: 16 lowercase hexadecimal digits.
fn is_image_hash(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn parse_cover_id(text: &str) -> Option<CoverId<'_>> {
    let (kind, rest) = text.split_once('-')?;
    if !["al", "mf", "pl", "ar", "dc", "ra"].contains(&kind) {
        return None;
    }
    let (id, suffix) = rest.split_once('_').unwrap_or((rest, ""));
    Some(CoverId { kind, id, hash: if is_image_hash(suffix) { suffix } else { "" } })
}

/// A picture's state as Navidrome keeps it (`item_artwork` with the picture's row in `artwork`).
#[derive(Debug, Clone, Default, PartialEq)]
struct State {
    hash: String,
    source: String,
    source_path: String,
    ref_mtime: i64,
    updated_at: String,
    mime: String,
    /// Settled absent (Navidrome's empty hash): a placeholder; a hash Navidrome does not know is not this.
    absent: bool,
}

/// Whether new sizes are encoded as WebP: only Navidrome does that.
fn encodes_webp(options: &LibraryOptions) -> bool {
    options.enable_webp_encoding && !options.alone
}

/// `formatQualityTag`.
fn quality_tag(options: &LibraryOptions) -> String {
    if encodes_webp(options) { format!("webp{}", options.cover_art_quality) } else { format!("q{}", options.cover_art_quality) }
}

/// `representationTag`: what versions a resized picture, and the key it is cached under.
fn representation_tag(hash: &str, size: i64, square: bool, options: &LibraryOptions) -> String {
    format!("{hash}.{size}.{square}.{}", quality_tag(options))
}

/// Makes covers in the clients' sizes for the R2 mirror ahead of anybody asking (`mirror/sync.rs`): the very pictures
/// `getCoverArt` gives, under the same tags.
pub struct CoverSizes {
    options: std::sync::Arc<LibraryOptions>,
    images: Option<std::sync::Arc<Cache>>,
}

impl CoverSizes {
    pub fn new(options: std::sync::Arc<LibraryOptions>, images: Option<std::sync::Arc<Cache>>) -> CoverSizes {
        CoverSizes { options, images }
    }

    pub fn tag(&self, hash: &str, size: i64) -> String {
        representation_tag(hash, size, false, &self.options)
    }

    /// The cover (`file`: its original) at this size: made before, or now. None: it cannot be made here. It is not kept
    /// in the cache of resized covers, whose size is the owner's for what is looked at. Blocking.
    pub fn make(&self, hash: &str, file: &Path, size: i64) -> Option<(Vec<u8>, &'static str)> {
        let etag = self.tag(hash, size);
        let kept = resized(&self.options, &etag).or_else(|| self.images.as_ref()?.get(&format!("h-{etag}")).and_then(|path| read_picture(&path)));
        let bytes = match kept {
            Some(bytes) => bytes,
            None => {
                if encodes_webp(&self.options) {
                    return None;
                }
                let original = read_picture(file).filter(|bytes| bytes.len() as u64 <= max_image_bytes(&self.options))?;
                let quality = u8::try_from(self.options.cover_art_quality.clamp(1, 100)).unwrap_or(75);
                match super::resize::resize(&original, u32::try_from(size).ok()?, false, quality) {
                    super::resize::Resized::Bytes(bytes) => bytes,
                    super::resize::Resized::Original => original,
                }
            }
        };
        let content_type = sniff(&bytes)?;
        Some((bytes, content_type))
    }
}

/// Where Navidrome's cache of resized pictures keeps an entry (`spreadFS.KeyMapper`): by the SHA-1 of its key.
fn cache_path(options: &LibraryOptions, key: &str) -> PathBuf {
    let digest: String = Sha1::digest(key.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    cache_root(options).join(&digest[0..2]).join(&digest[2..4]).join(digest)
}

fn cache_root(options: &LibraryOptions) -> PathBuf {
    let folder = if options.cache_folder.is_empty() { Path::new(&options.data_folder).join("cache") } else { PathBuf::from(&options.cache_folder) };
    folder.join("images")
}

/// Whether Navidrome keeps a cache of resized pictures at all (`ImageCacheSize`; `0` turns it off).
fn cache_enabled(options: &LibraryOptions) -> bool {
    let digits: String = options.image_cache_size.trim().chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    digits.parse::<f64>().map(|size| size > 0.0).unwrap_or(true)
}

/// Where Navidrome's image store keeps a picture (`ImageStore.path`, `extForMime`).
fn store_path(options: &LibraryOptions, hash: &str, mime: &str) -> PathBuf {
    artwork_file(Path::new(&options.data_folder), hash, mime)
}

/// `ImageStore.path` in the data folder; `hash` has at least 4 characters.
pub fn artwork_file(data_folder: &Path, hash: &str, mime: &str) -> PathBuf {
    let extension = match mime {
        "image/jpeg" => ".jpg",
        "image/png" => ".png",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        _ => ".img",
    };
    data_folder.join("artwork").join("hashed").join(&hash[0..2]).join(&hash[2..4]).join(format!("{hash}{extension}"))
}

/// A file's change time in nanoseconds since 1970, as Go's `ModTime().UnixNano()`.
fn mtime_nanos(path: &Path) -> Option<i64> {
    Some(find::mtime(&std::fs::metadata(path).ok()?))
}

/// The most a picture read into memory may be.
const MAX_PICTURE_BYTES: u64 = 64 << 20;

fn read_picture(path: &Path) -> Option<Vec<u8>> {
    read_file(path, MAX_PICTURE_BYTES).filter(|bytes| !bytes.is_empty())
}

/// `openOriginal`: the picture's bytes, only while the file they came from is as it was when Navidrome hashed it.
fn original(options: &LibraryOptions, state: &State) -> Option<Vec<u8>> {
    let source = Path::new(&state.source_path);
    if state.source == "folder" || state.source == "upload" {
        // the picture is a file of its own
        if state.ref_mtime != 0 && mtime_nanos(source)? != state.ref_mtime {
            return None;
        }
        return read_picture(source);
    }
    // the picture is in Navidrome's store; the file it was taken from still dates it
    if !state.source_path.is_empty() && state.ref_mtime != 0 && mtime_nanos(source)? != state.ref_mtime {
        return None;
    }
    read_picture(&store_path(options, &state.hash, &state.mime))
}

/// A resized picture from Navidrome's cache: only an entry Navidrome finished writing (it marks those).
fn resized(options: &LibraryOptions, key: &str) -> Option<Vec<u8>> {
    if !cache_enabled(options) {
        return None;
    }
    let path = cache_path(options, &format!("h-{key}"));
    let mut marker = path.clone().into_os_string();
    marker.push(".complete");
    if !Path::new(&marker).is_file() {
        return None;
    }
    read_picture(&path)
}

/// The content type Go's `http.DetectContentType` gives a picture's first bytes. None: no picture it knows.
fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 14 && bytes.starts_with(b"RIFF") && &bytes[8..14] == b"WEBPVP" {
        return Some("image/webp");
    }
    if bytes.starts_with(b"BM") {
        return Some("image/bmp");
    }
    if bytes.starts_with(&[0, 0, 1, 0]) || bytes.starts_with(&[0, 0, 2, 0]) {
        return Some("image/x-icon");
    }
    None
}

/// The content type a picture is sent with. A file that is none, whatever it is called, is sent as bytes and nothing else
/// (Go would say `text/html` of a page).
pub fn content_type(bytes: &[u8]) -> &'static str {
    sniff(bytes).unwrap_or("application/octet-stream")
}

/// `ifNoneMatch` (`server/imghttp`): RFC 9110's weak comparison.
fn if_none_match(header: &str, etag: &str) -> bool {
    let header = header.trim();
    if header.is_empty() {
        return false;
    }
    header == "*" || header.split(',').any(|tag| tag.trim().trim_start_matches("W/").trim_matches('"') == etag)
}

/// `Exists` of the item's repository: the item is there, for this user.
fn item_exists(scope: &Scope, id: &CoverId) -> Result<bool, QueryError> {
    let viewer: &Viewer = scope.viewer;
    let user = Value::Text(viewer.id.clone());
    let key = Value::Text(id.id.to_string());
    let (sql, args): (String, Vec<Value>) = match id.kind {
        "al" | "mf" => {
            let table = if id.kind == "al" { "album" } else { "media_file" };
            let mut sql = format!("SELECT count(distinct {table}.id) as count FROM {table} WHERE {table}.id = ?");
            let mut args = vec![key];
            if let Some(restricted) = viewer.library_filter(table) {
                sql.push_str(" AND ");
                sql.push_str(&restricted.sql);
                args.extend(restricted.args);
            }
            (sql, args)
        }
        "pl" if viewer.is_admin => ("SELECT count(*) as exist FROM playlist WHERE id = ?".into(), vec![key]),
        "pl" => ("SELECT count(*) as exist FROM playlist WHERE (id = ? AND (public = ? OR owner_id = ?))".into(), vec![key, Value::Integer(1), user]),
        _ if viewer.is_admin => (
            "SELECT count(distinct artist.id) as exist FROM artist JOIN library_artist on library_artist.artist_id = artist.id WHERE artist.id = ?".into(),
            vec![key],
        ),
        _ => (
            "SELECT count(distinct artist.id) as exist FROM artist JOIN library_artist on library_artist.artist_id = artist.id JOIN user_library on \
             user_library.library_id = library_artist.library_id AND user_library.user_id = ? WHERE artist.id = ?"
                .into(),
            vec![user, key],
        ),
    };
    let count: i64 = scope.conn.prepare_cached(&sql)?.query_row(rusqlite::params_from_iter(args), |r| r.get(0))?;
    Ok(count > 0)
}

/// The picture's state: `artworkRepository.GetItemArtwork`, then `GetImage`.
fn state_of(scope: &Scope, id: &CoverId) -> Result<Option<State>, QueryError> {
    let row = scope
        .conn
        .prepare_cached("SELECT hash, source, source_path, ref_mtime, updated_at FROM item_artwork WHERE image_type = ? AND item_id = ? AND item_kind = ?")?
        .query_row(("primary", id.id, id.kind), |r| {
            Ok(State {
                hash: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                source: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                source_path: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                ref_mtime: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                updated_at: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                mime: String::new(),
                absent: false,
            })
        })
        .optional()?;
    let Some(mut state) = row else { return Ok(None) };
    if !is_image_hash(&state.hash) {
        // no picture (an empty hash), or not a hash Navidrome makes
        state.absent = state.hash.is_empty();
        state.hash.clear();
        return Ok(Some(state));
    }
    let mime: Option<String> = scope.conn.prepare_cached("SELECT mime FROM artwork WHERE hash = ?")?.query_row([&state.hash], |r| r.get(0)).optional()?;
    match mime {
        Some(mime) => state.mime = mime,
        None => state.hash.clear(),
    }
    Ok(Some(state))
}

/// Navidrome's placeholder covers (`resources/`), served as they are.
const ALBUM_PLACEHOLDER: &[u8] = include_bytes!("../assets/album-placeholder.webp");
const ARTIST_PLACEHOLDER: &[u8] = include_bytes!("../assets/artist-placeholder.webp");

/// `placeholderImage`: never cached, no validators (`imghttp.WriteImageHeaders`).
fn placeholder(kind: &str) -> Reply {
    let body = if kind == "ar" { ARTIST_PLACEHOLDER } else { ALBUM_PLACEHOLDER };
    Reply::Bytes { content_type: "image/webp", body: body.to_vec(), headers: vec![(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))] }
}

fn not_found() -> Reply {
    Reply::error(NOT_FOUND, "Artwork not found")
}

/// A cover to resize once the database is let go (mod.rs): the original's bytes and what the answer carries.
pub struct PendingResize {
    pub original: Vec<u8>,
    pub size: u32,
    pub square: bool,
    pub quality: u8,
    /// The cache key (`h-` and the representation tag).
    pub key: String,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    /// The original picture's hash when the R2 mirror keeps it (empty: a disc's, or one not settled yet): the resized one is
    /// offered to it.
    pub cover: String,
}

/// `getCoverArt`: an item's picture, as it is or resized; a placeholder for an item without one.
pub fn get_cover_art(scope: &Scope) -> Result<Reply, QueryError> {
    let params = scope.params;
    let text = match string(params, "id") {
        Ok(Some(text)) if !text.is_empty() => text,
        // no id: the album placeholder
        Ok(_) => return Ok(placeholder("al")),
        // no item's
        Err(_) => return Ok(not_found()),
    };
    let size = int_or(params, "size", 0).max(0);
    let square = std::str::from_utf8(params.get("square")).map(|v| ["true", "on", "1"].contains(&v.to_lowercase().as_str())).unwrap_or(false);
    match parse_cover_id(text) {
        Some(id) if id.id.is_empty() => Ok(placeholder(id.kind)),
        // the hash the client asked for decides the caching of whatever picture answers, as in imghttp
        Some(id) => serve(scope, id.kind, id.id, size, square, id.hash),
        None => serve_item(scope, text, size, square),
    }
}

/// An item's own id, without its kind (`GetEntityByID`, `CoverArtID`).
fn serve_item(scope: &Scope, item: &str, size: i64, square: bool) -> Result<Reply, QueryError> {
    let kind = match writes::find(scope.conn, scope.viewer, item)? {
        None => return Ok(not_found()),
        Some(Item::Artist) => "ar",
        Some(Item::Album) => "al",
        Some(Item::Playlist) => "pl",
        Some(Item::Song) => match song(scope, item)? {
            Some(s) if s.has_cover_art && scope.options.enable_media_file_cover_art => "mf",
            Some(s) => return serve(scope, cover_kind(&s), &cover_item(&s), size, square, ""),
            None => "ra",
        },
    };
    serve(scope, kind, item, size, square, "")
}

/// `Artwork.Get` for one id: a settled picture, a disc's (looked for now), a song's falling back to its disc's or
/// album's, or a placeholder.
fn serve(scope: &Scope, kind: &str, item: &str, size: i64, square: bool, requested: &str) -> Result<Reply, QueryError> {
    let options = scope.options;
    if kind == "ra" {
        return Ok(Reply::left("a radio's cover", placeholder(kind)));
    }
    if kind == "dc" {
        return serve_disc(scope, item, size, square, requested);
    }
    if kind == "mf" && !options.enable_media_file_cover_art {
        // a song's own picture is not shown: its disc's or album's
        return serve_song_fallback(scope, item, size, square, requested);
    }
    let id = CoverId { kind, id: item, hash: requested };
    let Some(state) = state_of(scope, &id)? else {
        return serve_unsettled(scope, kind, item, size, square, requested);
    };
    if state.absent {
        // settled absent: the kind's placeholder; a song's falls back to its disc's and album's cover
        return if kind == "mf" { serve_song_fallback(scope, item, size, square, requested) } else { Ok(placeholder(kind)) };
    }
    if !item_exists(scope, &id)? {
        // serveHash: the picture of an item this user does not see is never served
        return Ok(placeholder(kind));
    }
    let file_backed = state.source == "folder" || state.source == "upload";
    // `dangling`: what is noted cannot be shown; it is looked for anew, and until then there is the placeholder
    let dangling = || {
        want(scope, kind, item, queue::SCAN);
        Ok(placeholder(kind))
    };
    if state.hash.is_empty() || (file_backed && !is_image_file(&state.source_path)) {
        return dangling();
    }
    let etag = if size == 0 && !square { state.hash.clone() } else { representation_tag(&state.hash, size, square, options) };
    let headers = image_headers(&etag, gotime::parse(&state.updated_at), requested, &state.hash);
    let original = || original(options, &state);
    match source(scope, &etag, size, square, headers, &original, Some(&state.hash)) {
        Served::Reply(reply) => Ok(reply),
        Served::Missing | Served::TooBig => dangling(),
    }
}

/// Queues an item, once the answer is sent.
fn want(scope: &Scope, kind: &str, item: &str, priority: i64) {
    if let Some(kind) = Kind::of(kind) {
        scope.wanted.borrow_mut().push(queue::Wanted { kind, id: item.to_string(), priority });
    }
}

/// `provisional`, `provisionalEmbedded`: an item nothing is noted of. Its picture is looked for in the files, and shown if
/// there is one; either way the item is queued. A song without one that can be shown has its disc's or album's.
fn serve_unsettled(scope: &Scope, kind: &str, item: &str, size: i64, square: bool, requested: &str) -> Result<Reply, QueryError> {
    let song = if kind == "mf" { song(scope, item)? } else { None };
    let instead = |song: &Option<Song>| match song {
        Some(s) => serve(scope, cover_kind(s), &cover_item(s), size, square, requested),
        None => Ok(placeholder(kind)),
    };
    if kind == "mf" {
        match &song {
            None => return Ok(not_found()),
            Some(s) if !s.has_cover_art => return instead(&song),
            Some(_) => {}
        }
    }
    let Some(of) = Kind::of(kind) else { return Ok(not_found()) };
    if !scope.has_turn {
        // (what is not there takes no turn)
        return Ok(if item_exists(scope, &CoverId { kind, id: item, hash: "" })? { Reply::Turn } else { not_found() });
    }
    let found = match find::local(scope.conn, scope.viewer, scope.options, of, item)? {
        Ok(None) => return Ok(not_found()),
        Ok(Some(found)) => found,
        Err(why) => {
            tracing::warn!(kind, item, why, "a cover cannot be looked for");
            return instead(&song);
        }
    };
    if !matches!(found.broken, Some((find::AWAY, _))) {
        want(scope, kind, item, queue::BUMP);
    }
    let Some(picture) = found.picture else { return instead(&song) };
    let hash = crate::artwork::hash(&picture.bytes);
    let etag = if size == 0 && !square { hash.clone() } else { representation_tag(&hash, size, square, scope.options) };
    let made = (picture.mtime > 0).then(|| chrono::DateTime::from_timestamp_nanos(picture.mtime));
    let headers = image_headers(&etag, made, requested, &hash);
    let bytes = std::cell::RefCell::new(Some(picture.bytes));
    // (not one of the mirror's until it is settled)
    match source(scope, &etag, size, square, headers, &|| bytes.take(), None) {
        Served::Reply(reply) => Ok(reply),
        Served::Missing | Served::TooBig => instead(&song),
    }
}

/// What `serveSource` made of a picture.
enum Served {
    Reply(Reply),
    /// No bytes to open.
    Missing,
    /// Over `MaxImageSize` for a resize.
    TooBig,
}

/// `serveSource`: the picture as it is, or resized under its own validator (cached by Navidrome or here, else made).
/// `cover`: the picture's hash, when it is one the R2 mirror keeps (a settled picture; a disc's is not): a client
/// that may be sent there is, when the mirror has this picture at this size, and a size made here is offered to it.
fn source(
    scope: &Scope,
    etag: &str,
    size: i64,
    square: bool,
    headers: Vec<(HeaderName, HeaderValue)>,
    open: &dyn Fn() -> Option<Vec<u8>>,
    cover: Option<&str>,
) -> Served {
    let options = scope.options;
    let not_modified = || scope.if_none_match.is_some_and(|sent| if_none_match(sent, etag));
    let as_is = size == 0 && !square;
    // (what the client has already is still a 304 from here: cheaper than a trip to the mirror)
    if let (Some(hash), Some(mirror), true) = (cover, scope.mirror, scope.redirect && !not_modified()) {
        let key = if as_is { format!("a/{hash}") } else { crate::mirror::resized_key(etag) };
        if let Some(link) = mirror.link(&key, None, scope.http_method) {
            return Served::Reply(Reply::Redirect { link, headers: Vec::new() });
        }
    }
    let bytes = if as_is {
        if !scope.has_turn {
            return Served::Reply(Reply::Turn);
        }
        match open() {
            Some(bytes) => bytes,
            None => return Served::Missing,
        }
    } else {
        let key = format!("h-{etag}");
        // made before, by Navidrome or here
        match resized(options, etag).or_else(|| scope.images.and_then(|cache| cache.get(&key)).and_then(|path| read_picture(&path))) {
            Some(bytes) => {
                if let (Some(hash), Some(mirror), Some(content_type)) = (cover, scope.mirror, sniff(&bytes)) {
                    mirror.offer_resized(etag, hash, &bytes, content_type);
                }
                bytes
            }
            None => {
                if let Some(left) = scope.leave_if(encodes_webp(options), "WebP encoding is on: Navidrome's encoder") {
                    return Served::Reply(left);
                }
                if !scope.has_turn {
                    return Served::Reply(Reply::Turn);
                }
                let Some(original) = open() else { return Served::Missing };
                if original.len() as u64 > max_image_bytes(options) {
                    return Served::TooBig;
                }
                if not_modified() {
                    return Served::Reply(Reply::NotModified { headers });
                }
                let quality = u8::try_from(options.cover_art_quality.clamp(1, 100)).unwrap_or(75);
                let size = u32::try_from(size).unwrap_or(u32::MAX);
                let cover = cover.unwrap_or_default().to_string();
                return Served::Reply(Reply::Resize(Box::new(PendingResize { original, size, square, quality, key, headers, cover })));
            }
        }
    };
    if not_modified() {
        return Served::Reply(Reply::NotModified { headers });
    }
    Served::Reply(Reply::Bytes { content_type: content_type(&bytes), body: bytes, headers })
}

/// `imghttp.WriteImageHeaders` for a picture that is no placeholder: the validator, its time, and immutable only for
/// the client that asked for this very picture's hash.
fn image_headers(etag: &str, updated: Option<chrono::DateTime<chrono::Utc>>, requested: &str, hash: &str) -> Vec<(HeaderName, HeaderValue)> {
    // (a disc's validator has the settings' own words in it: one no header can carry is left out)
    let validator = HeaderValue::from_bytes(format!("\"{etag}\"").as_bytes()).ok();
    let mut headers: Vec<_> = validator.into_iter().map(|validator| (header::ETAG, validator)).collect();
    if let Some(updated) = updated.and_then(|updated| HeaderValue::from_str(&updated.format("%a, %d %b %Y %H:%M:%S GMT").to_string()).ok()) {
        headers.push((header::LAST_MODIFIED, updated));
    }
    let caching = if !requested.is_empty() && requested == hash { "public, max-age=31536000, immutable" } else { "public, no-cache" };
    headers.push((header::CACHE_CONTROL, HeaderValue::from_static(caching)));
    headers
}

/// A song as the user may read it: whether it has a picture of its own, its disc and its album.
fn song(scope: &Scope, id: &str) -> Result<Option<Song>, QueryError> {
    let list = ListOptions { filter: Some(Cond::eq("media_file.id", Value::Text(id.to_string()))), ..ListOptions::default() };
    Ok(query::songs(scope.conn, scope.viewer, scope.options, &list)?.into_iter().next())
}

/// `MediaFile.DiscCoverArtID`: the disc's cover when the song has a disc number, else the album's.
fn cover_kind(song: &Song) -> &'static str {
    if song.disc_number > 0 { "dc" } else { "al" }
}

fn cover_item(song: &Song) -> String {
    if song.disc_number > 0 { super::disc::disc_id(&song.album_id, song.disc_number) } else { song.album_id.clone() }
}

/// A song without a picture of its own shown: its disc's or album's (`serveMediaFile`).
fn serve_song_fallback(scope: &Scope, item: &str, size: i64, square: bool, requested: &str) -> Result<Reply, QueryError> {
    match song(scope, item)? {
        None => Ok(not_found()),
        Some(s) => serve(scope, cover_kind(&s), &cover_item(&s), size, square, requested),
    }
}

/// `serveDisc`: the disc's own picture, looked for now and validated by the album's and its folders' times; none:
/// the album's cover.
fn serve_disc(scope: &Scope, item: &str, size: i64, square: bool, requested: &str) -> Result<Reply, QueryError> {
    let options = scope.options;
    let Some((album_id, number)) = super::disc::parse_disc_id(item) else {
        return Ok(Reply::error(GENERIC, format!("Internal Server Error: invalid disc artwork id '{item}': invalid disc artwork id")));
    };
    let reader = match super::disc::load(scope.conn, scope.viewer, album_id, number)? {
        Ok(Some(reader)) => reader,
        Ok(None) => return Ok(not_found()),
        Err(why) => {
            tracing::warn!(album_id, number, why, "a disc's cover cannot be looked for: its album's is shown");
            return serve(scope, "al", album_id, size, square, requested);
        }
    };
    let nanos = reader.cache_time.timestamp_nanos_opt().unwrap_or_default();
    // the cache key: the id, the newest time of the album and its images, and the priority
    let key = format!("{item}|{nanos}|{}", options.disc_art_priority);
    let etag = representation_tag(&key, size, square, options);
    let headers = image_headers(&etag, Some(reader.cache_time), requested, "");
    match source(scope, &etag, size, square, headers, &|| reader.select(&options.disc_art_priority), None) {
        Served::Reply(reply) => Ok(reply),
        // nothing for the disc (or too big to resize): the album's cover
        Served::Missing | Served::TooBig => serve(scope, "al", album_id, size, square, requested),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_ids_are_read_as_navidrome_reads_them() {
        assert_eq!(
            parse_cover_id("al-7sUNA4P7FqEWNSryFglgb4_9046b47ac73f2574"),
            Some(CoverId { kind: "al", id: "7sUNA4P7FqEWNSryFglgb4", hash: "9046b47ac73f2574" })
        );
        assert_eq!(parse_cover_id("mf-abc"), Some(CoverId { kind: "mf", id: "abc", hash: "" }));
        assert_eq!(parse_cover_id("pl-abc_0"), Some(CoverId { kind: "pl", id: "abc", hash: "" }), "an old id's time stamp is no hash");
        assert_eq!(parse_cover_id("al-abc_9046B47AC73F2574").unwrap().hash, "", "a hash is lowercase");
        assert_eq!(parse_cover_id("ar-a-b_c_d"), Some(CoverId { kind: "ar", id: "a-b", hash: "" }));
        assert_eq!(parse_cover_id("dc-abc:1"), Some(CoverId { kind: "dc", id: "abc:1", hash: "" }), "a disc: looked for here (disc.rs)");
        assert_eq!(parse_cover_id("al-"), Some(CoverId { kind: "al", id: "", hash: "" }));
        for no_kind in ["abc", "", "xx-abc", "al", "123e4567-e89b"] {
            assert_eq!(parse_cover_id(no_kind), None, "{no_kind}: an item's own id, or nobody's");
        }
    }

    #[test]
    fn pictures_are_where_navidrome_keeps_them() {
        let options = LibraryOptions { data_folder: "/data".into(), ..LibraryOptions::default() };
        let slashes = |path: PathBuf| path.to_string_lossy().replace('\\', "/");
        assert_eq!(slashes(store_path(&options, "33401af5b95c979a", "image/jpeg")), "/data/artwork/hashed/33/40/33401af5b95c979a.jpg");
        assert_eq!(slashes(store_path(&options, "560ad02e92edcc95", "image/png")), "/data/artwork/hashed/56/0a/560ad02e92edcc95.png");
        assert_eq!(slashes(store_path(&options, "560ad02e92edcc95", "image/avif")), "/data/artwork/hashed/56/0a/560ad02e92edcc95.img");
        // the validator Navidrome 0.64.2 answers a 600-pixel cover with, and where its cache keeps that entry
        assert_eq!(representation_tag("9046b47ac73f2574", 600, false, &options), "9046b47ac73f2574.600.false.q75");
        let webp = LibraryOptions { enable_webp_encoding: true, cover_art_quality: 80, ..options.clone() };
        assert_eq!(representation_tag("9046b47ac73f2574", 64, true, &webp), "9046b47ac73f2574.64.true.webp80");
        // (without Navidrome nobody encodes WebP, and the tag does not say so)
        let alone = LibraryOptions { alone: true, ..webp };
        assert_eq!(representation_tag("9046b47ac73f2574", 64, true, &alone), "9046b47ac73f2574.64.true.q80");
        let entry = slashes(cache_path(&options, "h-9046b47ac73f2574.600.false.q75"));
        assert!(entry.starts_with("/data/cache/images/") && entry.len() == "/data/cache/images/aa/bb/".len() + 40, "{entry}");
        let elsewhere = LibraryOptions { cache_folder: "/var/cache/nd".into(), ..options.clone() };
        assert!(slashes(cache_path(&elsewhere, "h-x")).starts_with("/var/cache/nd/images/"));
        // SHA-1 of the key, spread over two levels
        assert_eq!(slashes(cache_path(&options, "abc")), "/data/cache/images/a9/99/a9993e364706816aba3e25717850c26c9cd0d89d");
        assert!(cache_enabled(&options));
        for off in ["0", "0MB", " 0 ", "0.0GB"] {
            assert!(!cache_enabled(&LibraryOptions { image_cache_size: off.into(), ..options.clone() }), "{off}");
        }
    }

    #[test]
    fn content_types_and_validators() {
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0]), Some("image/jpeg"));
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"), Some("image/png"));
        assert_eq!(sniff(b"GIF89a\x01\0"), Some("image/gif"));
        assert_eq!(sniff(b"RIFF\x10\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff(b"<svg xmlns"), None);
        assert_eq!(sniff(b""), None);
        assert!(if_none_match("\"abc\"", "abc"));
        assert!(if_none_match(" W/\"abc\" ", "abc"));
        assert!(if_none_match("\"x\", \"abc\"", "abc"));
        assert!(if_none_match("*", "abc"));
        assert!(!if_none_match("\"abcd\"", "abc"));
        assert!(!if_none_match("", "abc"));
    }
}
