//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! Metadata cleaning, type sanitization, participant mapping, MediaFile mapping,
//! and exact Option A (Navidrome Go-compatible) persistent ID computation.
//! Covers `model/metadata/{metadata,map_mediafile,map_participants,persistent_ids,legacy_ids}.go`,
//! `model/{tag,participants,folder}.go`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, Local, NaiveDate};
use md5::{Digest, Md5};
use regex::Regex;
use serde_json::{Map, Value};

use super::config::{FolderIdStyle, ScannerConfig};
use super::lyrics::{parse_lyrics, serialize_lyrics_json};
use super::mappings::{TagConf, TagMappings, TagType};
use super::tags::{AudioProperties, ExtractedInfo, RawTags};
use super::text::{
    ZWSP, base_name, canonical_uuid, clear, format_full_text, normalize_for_fts, sanitize_field_for_sorting, sanitize_field_for_sorting_no_article,
    title_case_und, truncate_utf8_bytes,
};
use crate::library::search::go_lower;

pub const UNKNOWN_ARTIST: &str = "[Unknown Artist]";
pub const VARIOUS_ARTISTS: &str = "Various Artists";
pub const VARIOUS_ARTISTS_MBZ_ID: &str = "89ad4ac3-39f7-470e-963a-56509c546377";
pub const UNKNOWN_ALBUM: &str = "[Unknown Album]";
pub const DEFAULT_LIBRARY_ID: i32 = 1;
const DEFAULT_MAX_TAG_LENGTH: usize = 1024;

// --- Deterministic Option A IDs (Go Navidrome compatible) ---

/// Navidrome's `id.NewHash`: MD5 of each part terminated with UTF-8 ZWSP (`\u{200B}`), base62-encoded.
pub fn new_hash(parts: &[&str]) -> String {
    let mut hasher = Md5::new();
    for p in parts {
        hasher.update(p.as_bytes());
        hasher.update(ZWSP.as_bytes());
    }
    let digest: [u8; 16] = hasher.finalize().into();
    crate::id::encode(u128::from_be_bytes(digest))
}

/// Navidrome's `id.NewTagID`: `NewHash(strings.ToLower(name), strings.ToLower(value))`.
pub fn tag_id(name: &str, value: &str) -> String {
    new_hash(&[&go_lower(name), &go_lower(value)])
}

/// Navidrome's `metadata.artistID`: double-hashed `NewHash(NewHash(Clear(ToLower(name))))`.
pub fn artist_id(name: &str) -> String {
    let inner = new_hash(&[&clear(&go_lower(name))]);
    new_hash(&[&inner])
}

/// Navidrome's `consts.VariousArtistsID`.
pub fn various_artists_id() -> String {
    artist_id(VARIOUS_ARTISTS)
}

/// Navidrome's `model.FolderID(lib, path)`: `NewHash(fmt.Sprintf("%d:%s", lib.ID, filepath.Clean(rel)))`.
pub fn folder_id(lib_id: i32, rel_path: &str, style: FolderIdStyle) -> String {
    let effective = match style {
        FolderIdStyle::Auto => FolderIdStyle::os_default(),
        other => other,
    };
    let clean = clean_folder_path(rel_path, effective);
    new_hash(&[&format!("{lib_id}:{clean}")])
}

/// The separators Go's `filepath` package splits on: only `/` on Unix (there a `\` is part of a name),
/// both `/` and `\` on Windows.
fn path_seps(style: FolderIdStyle) -> &'static [char] {
    match style {
        FolderIdStyle::Windows => &['/', '\\'],
        FolderIdStyle::Unix | FolderIdStyle::Auto => &['/'],
    }
}

/// Cleans a library-relative path matching Go's `filepath.Clean` for Unix or Windows separators.
pub fn clean_folder_path(rel_path: &str, style: FolderIdStyle) -> String {
    let seps = path_seps(style);
    let trimmed = rel_path.trim_start_matches(seps);
    let mut parts: Vec<&str> = Vec::new();
    for seg in trimmed.split(seps) {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        return ".".to_string();
    }
    let sep = match style {
        FolderIdStyle::Windows => "\\",
        FolderIdStyle::Unix | FolderIdStyle::Auto => "/",
    };
    parts.join(sep)
}

fn dir_for_pid(path: &str, style: FolderIdStyle) -> String {
    let effective = match style {
        FolderIdStyle::Auto => FolderIdStyle::os_default(),
        other => other,
    };
    // `filepath.Dir`: on Unix only `/` separates (a `\` is part of the file name).
    let normalized = if effective == FolderIdStyle::Windows { path.replace('\\', "/") } else { path.to_string() };
    let has_leading_slash = normalized.starts_with('/');
    let parent = match normalized.rfind('/') {
        Some(0) => "/",
        Some(idx) => &normalized[..idx],
        None => ".",
    };
    let sep = match effective {
        FolderIdStyle::Windows => "\\",
        FolderIdStyle::Unix | FolderIdStyle::Auto => "/",
    };
    if parent == "/" {
        return sep.to_string();
    }
    let cleaned = clean_folder_path(parent, effective);
    if has_leading_slash && cleaned != "." { format!("{sep}{cleaned}") } else { cleaned }
}

// --- Core Model Structs ---

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub id: String,
    pub tag_name: String,
    pub tag_value: String,
}

impl Tag {
    pub fn new(name: &str, value: &str) -> Self {
        let lower = go_lower(name);
        Self { id: tag_id(&lower, value), tag_name: lower, tag_value: value.to_string() }
    }
}

/// `model.Tags` (`map[TagName][]string`) stored in deterministic key order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tags(pub BTreeMap<String, Vec<String>>);

impl Tags {
    pub fn values(&self, name: &str) -> &[String] {
        self.0.get(name).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn first(&self, name: &str) -> &str {
        self.values(name).first().map(String::as_str).unwrap_or("")
    }

    pub fn flatten_all(&self) -> Vec<Tag> {
        let mut out = Vec::new();
        for (name, vals) in &self.0 {
            for v in vals {
                out.push(Tag::new(name, v));
            }
        }
        out
    }

    pub fn to_db_json(&self) -> String {
        let mut map = Map::new();
        for (name, vals) in &self.0 {
            let arr: Vec<Value> = vals
                .iter()
                .map(|v| {
                    let t = Tag::new(name, v);
                    serde_json::json!({"id": t.id, "value": t.tag_value})
                })
                .collect();
            map.insert(name.clone(), Value::Array(arr));
        }
        serde_json::to_string(&Value::Object(map)).unwrap_or_else(|_| "{}".to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artist {
    pub id: String,
    pub name: String,
    pub sort_artist_name: String,
    pub order_artist_name: String,
    pub mbz_artist_id: String,
}

impl Artist {
    pub fn full_text(&self) -> String {
        format_full_text(&[&self.name, &self.sort_artist_name])
    }

    pub fn search_normalized(&self) -> String {
        normalize_for_fts(&[&self.name])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Participant {
    pub artist: Artist,
    pub sub_role: String,
}

/// `model.Participants` (`map[Role][]Participant`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Participants(pub BTreeMap<String, Vec<Participant>>);

impl Participants {
    pub fn add(&mut self, role: &str, artists: Vec<Artist>) {
        let parts = artists.into_iter().map(|artist| Participant { artist, sub_role: String::new() }).collect();
        self.add_participants(role, parts);
    }

    pub fn add_with_sub_role(&mut self, role: &str, sub_role: &str, artist: Artist) {
        self.add_participants(role, vec![Participant { artist, sub_role: sub_role.to_string() }]);
    }

    pub fn add_participants(&mut self, role: &str, items: Vec<Participant>) {
        let entry = self.0.entry(role.to_string()).or_default();
        let mut index_by_key: HashMap<String, usize> = entry.iter().enumerate().map(|(i, p)| (format!("{}{}", p.artist.id, p.sub_role), i)).collect();
        for p in items {
            let key = format!("{}{}", p.artist.id, p.sub_role);
            if let Some(&idx) = index_by_key.get(&key) {
                // Preserve non-empty sort_artist_name / mbz_artist_id (mirrors Go artist_repository.PostMapArgs)
                if entry[idx].artist.sort_artist_name.is_empty() && !p.artist.sort_artist_name.is_empty() {
                    entry[idx].artist.sort_artist_name = p.artist.sort_artist_name;
                }
                if entry[idx].artist.mbz_artist_id.is_empty() && !p.artist.mbz_artist_id.is_empty() {
                    entry[idx].artist.mbz_artist_id = p.artist.mbz_artist_id;
                }
            } else {
                index_by_key.insert(key, entry.len());
                entry.push(p);
            }
        }
    }

    pub fn merge(&mut self, other: &Participants) {
        for (role, list) in &other.0 {
            self.add_participants(role, list.clone());
        }
    }

    pub fn first(&self, role: &str) -> Option<&Artist> {
        self.0.get(role).and_then(|v| v.first()).map(|p| &p.artist)
    }

    pub fn all_artists(&self) -> Vec<Artist> {
        let mut all: Vec<Artist> = self.0.values().flat_map(|list| list.iter().map(|p| p.artist.clone())).collect();
        // Match Go `slices.SortStableFunc` + `slices.CompactFunc` by ID.
        // Also merge non-empty sort_artist_name/mbz_artist_id if a duplicate has richer metadata?
        // Wait: Go `artist_repository.go:PostMapArgs` skips empty sort_artist_name/mbz_artist_id on Put,
        // and Go `AllArtists()` keeps the first artist per ID (order depends on role map iteration).
        // Let's preserve richer sort_artist_name / mbz_artist_id across duplicates so deterministic ordering
        // matches Go's artist persistence!
        let mut merged_meta: HashMap<String, (String, String)> = HashMap::new();
        for a in &all {
            let entry = merged_meta.entry(a.id.clone()).or_default();
            if entry.0.is_empty() && !a.sort_artist_name.is_empty() {
                entry.0 = a.sort_artist_name.clone();
            }
            if entry.1.is_empty() && !a.mbz_artist_id.is_empty() {
                entry.1 = a.mbz_artist_id.clone();
            }
        }
        all.sort_by(|a, b| a.id.cmp(&b.id));
        all.dedup_by(|a, b| a.id == b.id);
        for a in &mut all {
            if let Some((sort_name, mbid)) = merged_meta.get(&a.id) {
                if a.sort_artist_name.is_empty() {
                    a.sort_artist_name = sort_name.clone();
                }
                if a.mbz_artist_id.is_empty() {
                    a.mbz_artist_id = mbid.clone();
                }
            }
        }
        all
    }

    pub fn all_names(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for list in self.0.values() {
            for p in list {
                if seen.insert(p.artist.name.clone()) {
                    out.push(p.artist.name.clone());
                }
                if !p.artist.sort_artist_name.is_empty() && seen.insert(p.artist.sort_artist_name.clone()) {
                    out.push(p.artist.sort_artist_name.clone());
                }
            }
        }
        out
    }

    pub fn to_db_json(&self) -> String {
        let mut map = Map::new();
        for (role, list) in &self.0 {
            let arr: Vec<Value> = list
                .iter()
                .map(|p| {
                    let mut obj = Map::new();
                    obj.insert("id".into(), Value::String(p.artist.id.clone()));
                    obj.insert("name".into(), Value::String(p.artist.name.clone()));
                    if !p.sub_role.is_empty() {
                        obj.insert("subRole".into(), Value::String(p.sub_role.clone()));
                    }
                    Value::Object(obj)
                })
                .collect();
            map.insert(role.clone(), Value::Array(arr));
        }
        serde_json::to_string(&Value::Object(map)).unwrap_or_else(|_| "{}".to_string())
    }
}

/// File timestamps and size matching Go's `metadata.FileInfo`.
#[derive(Debug, Clone)]
pub struct FileMeta {
    pub size: i64,
    pub mod_time: DateTime<Local>,
    pub birth_time: DateTime<Local>,
    /// False when the filesystem reports no birth time: Go then writes the time it reads the file
    /// (`core/storage/local/local.go:BirthTime` returns `time.Now()`), and so does `birth_time` here. Only a track new
    /// to Go keeps it: one Go already has keeps Go's stored value (`tempdb::go_insert_only_times`).
    pub birth_time_known: bool,
}

impl Default for FileMeta {
    fn default() -> Self {
        let now = Local::now();
        Self { size: 0, mod_time: now, birth_time: now, birth_time_known: false }
    }
}

/// Complete track row matching Navidrome's `model.MediaFile` and `media_file` table columns.
#[derive(Debug, Clone)]
pub struct MediaFile {
    pub id: String,
    pub pid: String,
    pub library_id: i32,
    pub folder_id: String,
    pub path: String,
    pub title: String,
    pub album: String,
    pub artist_id: String,
    pub artist: String,
    pub album_artist_id: String,
    pub album_artist: String,
    pub album_id: String,
    pub has_cover_art: bool,
    pub track_number: i32,
    pub disc_number: i32,
    pub disc_subtitle: String,
    pub year: i32,
    pub date: String,
    pub original_year: i32,
    pub original_date: String,
    pub release_year: i32,
    pub release_date: String,
    pub size: i64,
    pub suffix: String,
    pub duration: f32,
    pub bit_rate: i32,
    pub bit_depth: Option<i32>,
    pub sample_rate: i32,
    pub channels: i32,
    pub codec: String,
    pub compilation: bool,
    pub comment: String,
    pub lyrics: String,
    pub sort_title: String,
    pub sort_album_name: String,
    pub sort_artist_name: String,
    pub sort_album_artist_name: String,
    pub order_title: String,
    pub order_album_name: String,
    pub order_artist_name: String,
    pub order_album_artist_name: String,
    pub catalog_num: String,
    pub mbz_recording_id: String,
    pub mbz_release_track_id: String,
    pub mbz_album_id: String,
    pub mbz_release_group_id: String,
    pub mbz_artist_id: String,
    pub mbz_album_artist_id: String,
    pub mbz_album_type: String,
    pub mbz_album_comment: String,
    pub explicit_status: String,
    pub bpm: Option<i32>,
    pub rg_album_gain: Option<f64>,
    pub rg_album_peak: Option<f64>,
    pub rg_track_gain: Option<f64>,
    pub rg_track_peak: Option<f64>,
    pub tags: Tags,
    pub participants: Participants,
    pub missing: bool,
    pub birth_time: DateTime<Local>,
    pub updated_at: DateTime<Local>,
    pub created_at: DateTime<Local>,
}

impl MediaFile {
    /// Mirrors `model.MediaFile.FullTitle()`.
    pub fn full_title(&self, append_subtitle: bool) -> String {
        if append_subtitle {
            if let Some(sub) = self.tags.values("subtitle").first() {
                if !sub.is_empty() {
                    return format!("{} ({sub})", self.title);
                }
            }
        }
        self.title.clone()
    }

    pub fn full_text(&self, append_subtitle: bool) -> String {
        let ft = self.full_title(append_subtitle);
        let pnames = self.participants.all_names();
        let mut refs: Vec<&str> = vec![
            &ft,
            &self.album,
            &self.artist,
            &self.album_artist,
            &self.sort_title,
            &self.sort_album_name,
            &self.sort_artist_name,
            &self.sort_album_artist_name,
            &self.disc_subtitle,
        ];
        for n in &pnames {
            refs.push(n);
        }
        format_full_text(&refs)
    }

    pub fn search_participants(&self) -> String {
        self.participants.all_names().join(" ")
    }

    pub fn search_normalized(&self, append_subtitle: bool) -> String {
        let ft = self.full_title(append_subtitle);
        normalize_for_fts(&[&ft, &self.album, &self.artist, &self.album_artist])
    }
}

// --- Metadata Engine ---

pub struct Metadata {
    file_path: String,
    file_meta: FileMeta,
    tags: Tags,
    audio_props: AudioProperties,
    has_picture: bool,
}

impl Metadata {
    pub fn new(file_path: &str, info: &ExtractedInfo, file_meta: FileMeta, mappings: &TagMappings) -> Self {
        let cleaned = clean_tags(&info.tags, mappings);
        Self { file_path: file_path.to_string(), file_meta, tags: cleaned, audio_props: info.audio_properties.clone(), has_picture: info.has_picture }
    }

    pub fn file_path(&self) -> &str {
        &self.file_path
    }

    /// Go's `strings.ToLower(strings.TrimPrefix(path.Ext(filePath), "."))`: the `path` package, so only `/`
    /// separates (a `\` in a Unix file name is part of the name).
    pub fn suffix(&self) -> String {
        let fname = self.file_path.rsplit('/').next().unwrap_or(&self.file_path);
        match fname.rfind('.') {
            Some(idx) => fname[idx + 1..].to_ascii_lowercase(),
            None => String::new(),
        }
    }

    pub fn length_secs(&self) -> f32 {
        (self.audio_props.duration_ms as f32) / 1000.0
    }

    pub fn all_tags(&self) -> &Tags {
        &self.tags
    }

    pub fn strings(&self, key: &str) -> &[String] {
        self.tags.values(key)
    }

    pub fn string(&self, key: &str) -> &str {
        self.tags.first(key)
    }

    pub fn int_val(&self, key: &str) -> i64 {
        self.string(key).parse::<i64>().unwrap_or(0)
    }

    pub fn bool_val(&self, key: &str) -> bool {
        // Matches Go `strconv.ParseBool`: 1, t, T, TRUE, true, True
        matches!(self.string(key), "1" | "t" | "T" | "TRUE" | "true" | "True")
    }

    pub fn nullable_float(&self, key: &str) -> Option<f64> {
        parse_nullable_float(self.string(key))
    }

    pub fn float_val(&self, key: &str, default: f64) -> f64 {
        self.nullable_float(key).unwrap_or(default)
    }

    pub fn gain(&self, key: &str) -> Option<f64> {
        let raw = self.string(key);
        let stripped = raw.replacen("dB", "", 1);
        parse_nullable_float(stripped.trim())
    }

    pub fn pairs(&self, key: &str) -> Vec<(&str, &str)> {
        self.strings(key)
            .iter()
            .map(|s| match s.split_once(ZWSP) {
                Some((k, v)) => (k, v),
                None => (s.as_str(), ""),
            })
            .collect()
    }

    pub fn num_and_total(&self, key: &str) -> (i32, i32) {
        let tag = self.string(key);
        if tag.is_empty() {
            return (0, 0);
        }
        let parts: Vec<&str> = tag.split('/').collect();
        let total_key = format!("{key}total");
        let total_str = if parts.len() > 1 { parts[1] } else { self.string(&total_key) };
        (parse_tag_number(parts[0]), parse_tag_number(total_str))
    }

    pub fn map_dates(&self) -> (String, String, String) {
        let date = self.string("recordingdate").to_string();
        let original_date = self.string("originaldate").to_string();
        let release_date = self.string("releasedate").to_string();

        let legacy_mappings = !original_date.is_empty() && release_date.is_empty() && date >= original_date;
        if legacy_mappings {
            return (original_date.clone(), original_date, date);
        }
        let resolved_date = if !date.is_empty() {
            date
        } else if !original_date.is_empty() {
            original_date.clone()
        } else {
            release_date.clone()
        };
        (resolved_date, original_date, release_date)
    }

    fn map_gain(&self, rg_key: &str, r128_key: &str) -> Option<f64> {
        if let Some(v) = self.gain(rg_key) {
            return Some(v);
        }
        let r128 = self.string(r128_key);
        if !r128.is_empty() {
            if let Ok(v) = r128.parse::<i64>() {
                return Some((v as f64) / 256.0 + 5.0);
            }
        }
        None
    }

    fn map_lyrics(&self) -> String {
        let raw_lyrics = self.pairs("lyrics");
        let mut list = Vec::with_capacity(raw_lyrics.len());
        for (lang, text) in raw_lyrics {
            if let Some(l) = parse_lyrics(lang, text) {
                if !l.is_empty() {
                    list.push(l);
                }
            }
        }
        serialize_lyrics_json(&list)
    }

    fn map_explicit_status(&self) -> String {
        match self.string("explicitstatus") {
            "1" | "4" => "e".to_string(),
            "2" => "c".to_string(),
            _ => String::new(),
        }
    }

    fn map_track_title(&self) -> String {
        let t = self.string("title");
        if !t.is_empty() { t.to_string() } else { base_name(&self.file_path) }
    }

    fn map_album_name(&self) -> String {
        let a = self.string("album");
        if !a.is_empty() { a.to_string() } else { UNKNOWN_ALBUM.to_string() }
    }

    fn map_display_name(&self, singular: &str, plural: &str, joiner: &str) -> String {
        let s = self.strings(singular);
        if !s.is_empty() {
            return s.join(joiner);
        }
        let p = self.strings(plural);
        if !p.is_empty() {
            return p.join(joiner);
        }
        String::new()
    }

    fn map_participants(&self, cfg: &ScannerConfig, mappings: &TagMappings) -> Participants {
        let mut participants = Participants::default();

        // Track artists
        let artists = self.parse_artists("artist", "artists", "artistsort", "artistssort", "musicbrainz_artistid", cfg, mappings);
        participants.add("artist", artists.clone());

        // Album artists
        let mut album_artists =
            self.parse_artists("albumartist", "albumartists", "albumartistsort", "albumartistssort", "musicbrainz_albumartistid", cfg, mappings);
        if album_artists.len() == 1 && album_artists[0].name == UNKNOWN_ARTIST {
            if self.bool_val("compilation") {
                album_artists = self.build_artists(&[VARIOUS_ARTISTS.to_string()], &[], &[VARIOUS_ARTISTS_MBZ_ID.to_string()], &cfg.ignored_articles);
            } else {
                album_artists = artists;
            }
        }
        participants.add("albumartist", album_artists);

        // Other standard roles
        let role_defs: &[(&str, &str, &str, &str)] = &[
            ("composer", "composer", "composersort", "musicbrainz_composerid"),
            ("lyricist", "lyricist", "lyricistsort", "musicbrainz_lyricistid"),
            ("conductor", "conductor", "", "musicbrainz_conductorid"),
            ("arranger", "arranger", "", "musicbrainz_arrangerid"),
            ("director", "director", "", "musicbrainz_directorid"),
            ("producer", "producer", "", "musicbrainz_producerid"),
            ("engineer", "engineer", "", "musicbrainz_engineerid"),
            ("mixer", "mixer", "", "musicbrainz_mixerid"),
            ("remixer", "remixer", "", "musicbrainz_remixerid"),
            ("djmixer", "djmixer", "", "musicbrainz_djmixerid"),
        ];
        for &(role, name_tag, sort_tag, mbid_tag) in role_defs {
            let names = self.get_role_values(name_tag, mappings);
            if !names.is_empty() {
                let sorts = if sort_tag.is_empty() { &[] } else { self.strings(sort_tag) };
                let mbids = self.strings(mbid_tag);
                let built = self.build_artists(&names, sorts, mbids, &cfg.ignored_articles);
                participants.add(role, built);
            }
        }

        // Performers + MBID map
        let mut role_mbid_map: HashMap<String, Vec<String>> = HashMap::new();
        for (k, v) in self.pairs("musicbrainz_performerid") {
            let sub = title_case_und(k);
            role_mbid_map.entry(sub).or_default().push(v.to_string());
        }
        let mut role_idx: HashMap<String, usize> = HashMap::new();
        let perf_conf = mappings.with_participant_exceptions("performer", &mappings.roles);
        for (k, v) in self.pairs("performer") {
            let sub_role = title_case_und(k);
            let names = split_participant_values(&perf_conf, &[v.to_string()]);
            for name in names {
                let mbid = if let Some(mbids) = role_mbid_map.get(&sub_role) {
                    let idx = role_idx.entry(sub_role.clone()).or_insert(0);
                    if *idx < mbids.len() {
                        let out = mbids[*idx].clone();
                        *idx += 1;
                        out
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };
                let artist = Artist {
                    id: artist_id(&name),
                    order_artist_name: sanitize_field_for_sorting_no_article(&name, &cfg.ignored_articles),
                    name,
                    sort_artist_name: String::new(),
                    mbz_artist_id: mbid,
                };
                participants.add_with_sub_role("performer", &sub_role, artist);
            }
        }

        // syncMissingMbzIDs
        let mut name_to_mbid: HashMap<String, String> = HashMap::new();
        for role in ["artist", "albumartist"] {
            if let Some(list) = participants.0.get(role) {
                for p in list {
                    if !p.artist.mbz_artist_id.is_empty() {
                        name_to_mbid.insert(p.artist.name.clone(), p.artist.mbz_artist_id.clone());
                    }
                }
            }
        }
        for list in participants.0.values_mut() {
            for p in list.iter_mut() {
                if p.artist.mbz_artist_id.is_empty() {
                    if let Some(mbid) = name_to_mbid.get(&p.artist.name) {
                        p.artist.mbz_artist_id = mbid.clone();
                    }
                }
            }
        }

        participants
    }

    #[allow(clippy::too_many_arguments)]
    fn parse_artists(&self, single: &str, multi: &str, sort: &str, sorts: &str, mbid: &str, cfg: &ScannerConfig, mappings: &TagMappings) -> Vec<Artist> {
        let mut names = self.get_artist_values(single, multi, mappings);
        let sort_vals = self.get_artist_values(sort, sorts, mappings);
        let mbids = self.strings(mbid);
        if names.is_empty() {
            names.push(UNKNOWN_ARTIST.to_string());
        }
        self.build_artists(&names, &sort_vals, mbids, &cfg.ignored_articles)
    }

    fn build_artists(&self, names: &[String], sorts: &[String], mbids: &[String], ignored_articles: &str) -> Vec<Artist> {
        names
            .iter()
            .enumerate()
            .map(|(i, name)| Artist {
                id: artist_id(name),
                name: name.clone(),
                order_artist_name: sanitize_field_for_sorting_no_article(name, ignored_articles),
                sort_artist_name: sorts.get(i).cloned().unwrap_or_default(),
                mbz_artist_id: mbids.get(i).cloned().unwrap_or_default(),
            })
            .collect()
    }

    fn get_role_values(&self, role_tag: &str, mappings: &TagMappings) -> Vec<String> {
        let values = self.strings(role_tag);
        if values.is_empty() {
            return Vec::new();
        }
        let base_conf = mappings.main.get(role_tag).filter(|c| c.split.is_some()).unwrap_or(&mappings.roles);
        let conf = mappings.with_participant_exceptions(role_tag, base_conf);
        split_participant_values(&conf, values)
    }

    fn get_artist_values(&self, single: &str, multi: &str, mappings: &TagMappings) -> Vec<String> {
        let v_multi = self.strings(multi);
        if !v_multi.is_empty() {
            return v_multi.to_vec();
        }
        let v_single = self.strings(single);
        if v_single.len() != 1 {
            return v_single.to_vec();
        }
        let base_conf = mappings.main.get(single).filter(|c| c.split.is_some()).unwrap_or(&mappings.artists);
        let conf = mappings.with_participant_exceptions(single, base_conf);
        split_participant_values(&conf, v_single)
    }

    /// Computes persistent ID matching `model/metadata/persistent_ids.go:computePID` char-for-char.
    pub fn compute_pid(&self, mf: &MediaFile, spec: &str, prepend_lib_id: bool, cfg: &ScannerConfig) -> String {
        self.compute_pid_with_hash(mf, spec, prepend_lib_id, cfg, new_hash)
    }

    pub fn compute_pid_with_hash<F>(&self, mf: &MediaFile, spec: &str, prepend_lib_id: bool, cfg: &ScannerConfig, hash: F) -> String
    where
        F: Fn(&[&str]) -> String + Copy,
    {
        match spec {
            "track_legacy" => return legacy_track_id(mf, prepend_lib_id),
            "album_legacy" => return legacy_album_id(mf, self, prepend_lib_id, cfg.group_album_releases),
            _ => {}
        }

        let mut pid = String::new();
        for field in spec.split('|') {
            let attrs: Vec<&str> = field.split(',').collect();
            let mut values = Vec::with_capacity(attrs.len());
            let mut has_value = false;
            for attr in attrs {
                let v = self.get_pid_attr(mf, attr, prepend_lib_id, spec, cfg, hash);
                if !v.is_empty() {
                    has_value = true;
                }
                values.push(v);
            }
            if has_value {
                pid.push_str(&values.join("\\"));
                break;
            }
        }
        if prepend_lib_id {
            pid = format!("{}\\{pid}", mf.library_id);
        }
        hash(&[&pid])
    }

    fn get_pid_attr<F>(&self, mf: &MediaFile, attr: &str, prepend_lib_id: bool, spec: &str, cfg: &ScannerConfig, hash: F) -> String
    where
        F: Fn(&[&str]) -> String + Copy,
    {
        let attr = attr.trim().to_ascii_lowercase();
        match attr.as_str() {
            "albumid" => {
                if spec == cfg.pid_album {
                    return String::new();
                }
                self.compute_pid_with_hash(mf, &cfg.pid_album, prepend_lib_id, cfg, hash)
            }
            "folder" => dir_for_pid(&mf.path, cfg.folder_id_style),
            "albumartistid" => hash(&[&clear(&go_lower(&mf.album_artist))]),
            "title" => mf.title.clone(),
            "album" => clear(&go_lower(self.string("album"))),
            other => self.string(other).to_string(),
        }
    }

    pub fn track_pid(&self, mf: &MediaFile, cfg: &ScannerConfig) -> String {
        self.compute_pid(mf, &cfg.pid_track, true, cfg)
    }

    pub fn album_id(&self, mf: &MediaFile, spec: &str, cfg: &ScannerConfig) -> String {
        self.compute_pid(mf, spec, true, cfg)
    }

    /// Maps cleaned metadata into a full `MediaFile` matching `model/metadata/map_mediafile.go:ToMediaFile`.
    pub fn to_media_file(&self, lib_id: i32, folder_id: &str, cfg: &ScannerConfig, mappings: &TagMappings) -> MediaFile {
        let title = self.map_track_title();
        let album = self.map_album_name();
        let sort_title = self.string("titlesort").to_string();
        let sort_album_name = self.string("albumsort").to_string();
        let order_title = sanitize_field_for_sorting(&title);
        let order_album_name = sanitize_field_for_sorting_no_article(&album, &cfg.ignored_articles);
        let compilation = self.bool_val("compilation");

        let (track_number, _) = self.num_and_total("track");
        let (disc_number, _) = self.num_and_total("disc");
        let disc_subtitle = self.string("discsubtitle").to_string();
        let catalog_num = self.string("catalognumber").to_string();
        let comment = self.string("comment").to_string();

        let bpm = self.nullable_float("bpm").and_then(|f| {
            let r = f.round();
            if r > 0.0 && r <= f64::from(i32::MAX) { Some(r as i32) } else { None }
        });

        let lyrics = self.map_lyrics();
        let explicit_status = self.map_explicit_status();

        let (date, original_date, release_date) = self.map_dates();
        let year = date_year(&date);
        let original_year = date_year(&original_date);
        let release_year = date_year(&release_date);

        let mbz_recording_id = self.string("musicbrainz_recordingid").to_string();
        let mbz_release_track_id = self.string("musicbrainz_trackid").to_string();
        let mbz_album_id = self.string("musicbrainz_albumid").to_string();
        let mbz_release_group_id = self.string("musicbrainz_releasegroupid").to_string();
        let mbz_album_type = self.string("releasetype").to_string();

        let rg_album_peak = self.nullable_float("replaygain_album_peak");
        let rg_album_gain = self.map_gain("replaygain_album_gain", "r128_album_gain");
        let rg_track_peak = self.nullable_float("replaygain_track_peak");
        let rg_track_gain = self.map_gain("replaygain_track_gain", "r128_track_gain");

        let participants = self.map_participants(cfg, mappings);

        let artist_display = {
            let d = self.map_display_name("artist", "artists", &cfg.artist_joiner);
            if d.is_empty() { UNKNOWN_ARTIST.to_string() } else { d }
        };
        let album_artist_display = {
            let d = self.map_display_name("albumartist", "albumartists", &cfg.artist_joiner);
            if !d.is_empty() {
                d
            } else if let Some(first) = participants.first("albumartist") {
                first.name.clone()
            } else if compilation {
                VARIOUS_ARTISTS.to_string()
            } else {
                UNKNOWN_ARTIST.to_string()
            }
        };

        let first_artist = participants.first("artist");
        let first_album_artist = participants.first("albumartist");

        let mut mf_tags = self.tags.clone();
        mf_tags.0.retain(|k, _| !mappings.is_non_album_main_tag(k));

        let mut mf = MediaFile {
            id: crate::id::new_random().unwrap_or_else(|_| new_hash(&[&self.file_path])),
            pid: String::new(),
            library_id: lib_id,
            folder_id: folder_id.to_string(),
            path: self.file_path.clone(),
            title,
            album,
            artist_id: first_artist.map(|a| a.id.clone()).unwrap_or_default(),
            artist: artist_display,
            album_artist_id: first_album_artist.map(|a| a.id.clone()).unwrap_or_default(),
            album_artist: album_artist_display,
            album_id: String::new(),
            has_cover_art: self.has_picture,
            track_number,
            disc_number,
            disc_subtitle,
            year,
            date,
            original_year,
            original_date,
            release_year,
            release_date,
            size: self.file_meta.size,
            suffix: self.suffix(),
            duration: self.length_secs(),
            bit_rate: self.audio_props.bit_rate,
            bit_depth: if self.audio_props.bit_depth > 0 { Some(self.audio_props.bit_depth) } else { None },
            sample_rate: self.audio_props.sample_rate,
            channels: self.audio_props.channels,
            codec: self.audio_props.codec.clone(),
            compilation,
            comment,
            lyrics,
            sort_title,
            sort_album_name,
            sort_artist_name: first_artist.map(|a| a.sort_artist_name.clone()).unwrap_or_default(),
            sort_album_artist_name: first_album_artist.map(|a| a.sort_artist_name.clone()).unwrap_or_default(),
            order_title,
            order_album_name,
            order_artist_name: first_artist.map(|a| a.order_artist_name.clone()).unwrap_or_default(),
            order_album_artist_name: first_album_artist.map(|a| a.order_artist_name.clone()).unwrap_or_default(),
            catalog_num,
            mbz_recording_id,
            mbz_release_track_id,
            mbz_album_id,
            mbz_release_group_id,
            mbz_artist_id: String::new(),
            mbz_album_artist_id: String::new(),
            mbz_album_type,
            mbz_album_comment: String::new(),
            explicit_status,
            bpm,
            rg_album_gain,
            rg_album_peak,
            rg_track_gain,
            rg_track_peak,
            tags: mf_tags,
            participants,
            missing: false,
            birth_time: self.file_meta.birth_time,
            updated_at: self.file_meta.mod_time,
            created_at: Local::now(),
        };

        mf.pid = self.track_pid(&mf, cfg);
        mf.album_id = self.album_id(&mf, &cfg.pid_album, cfg);
        mf
    }
}

// --- Legacy IDs (ported from model/metadata/legacy_ids.go) ---

pub fn legacy_track_id(mf: &MediaFile, prepend_lib_id: bool) -> String {
    let key = if prepend_lib_id && mf.library_id != DEFAULT_LIBRARY_ID { format!("{}\\{}", mf.library_id, mf.path) } else { mf.path.clone() };
    let digest: [u8; 16] = Md5::digest(key.as_bytes()).into();
    crate::id::encode(u128::from_be_bytes(digest))
}

pub fn legacy_album_id(mf: &MediaFile, md: &Metadata, prepend_lib_id: bool, group_album_releases: bool) -> String {
    let (_, _, release_date) = md.map_dates();
    let artist_name = if !md.string("albumartist").is_empty() {
        md.string("albumartist")
    } else if md.bool_val("compilation") {
        VARIOUS_ARTISTS
    } else if !md.string("artist").is_empty() {
        md.string("artist")
    } else {
        UNKNOWN_ARTIST
    };
    let album_name = if !md.string("album").is_empty() { md.string("album") } else { UNKNOWN_ALBUM };
    let mut album_path = go_lower(&format!("{artist_name}\\{album_name}"));
    if !group_album_releases && !release_date.is_empty() {
        album_path = format!("{album_path}\\{release_date}");
    }
    if prepend_lib_id && mf.library_id != DEFAULT_LIBRARY_ID {
        album_path = format!("{}\\{album_path}", mf.library_id);
    }
    let digest: [u8; 16] = Md5::digest(album_path.as_bytes()).into();
    crate::id::encode(u128::from_be_bytes(digest))
}

// --- Tag Cleaning & Sanitization (ported from model/metadata/metadata.go) ---

// Go's RE2 `\d` is ASCII only; the regex crate's is Unicode (it would take "2０２０" for a year).
static DATE_RX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([12][0-9][0-9][0-9])").expect("regex"));
static VORBIS_PAIR_RX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(([^()]+(?:\([^()]*\)[^()]*)*)\)").expect("regex"));

fn clean_tags(raw: &RawTags, mappings: &TagMappings) -> Tags {
    let mut lowered: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (k, v) in raw {
        lowered.insert(k.to_lowercase(), v.clone());
    }

    let mut cleaned = BTreeMap::new();
    for (name, base_conf) in &mappings.all {
        let conf = mappings.with_participant_exceptions(name, base_conf);
        let values = match conf.tag_type {
            TagType::Pair => process_pair_mapping(name, &conf, &lowered),
            _ => process_regular_mapping(&conf, &lowered),
        };
        let deduped = filter_duplicated_or_empty(&values);
        if deduped.is_empty() {
            continue;
        }
        let mut sanitized = Vec::with_capacity(deduped.len());
        for val in deduped {
            let s = sanitize_tag_value(&conf, &val);
            if !s.is_empty() {
                sanitized.push(s);
            }
        }
        if !sanitized.is_empty() {
            cleaned.insert(name.clone(), sanitized);
        }
    }
    Tags(cleaned)
}

fn process_regular_mapping(conf: &TagConf, lowered: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let mut values = Vec::new();
    for alias in &conf.aliases {
        if let Some(vs) = lowered.get(alias) {
            values.extend(conf.split_tag_value(vs));
        }
    }
    values
}

fn process_pair_mapping(name: &str, conf: &TagConf, lowered: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let mut alias_values = Vec::new();
    for alias in &conf.aliases {
        if let Some(vs) = lowered.get(alias) {
            alias_values.extend(vs.iter().cloned());
        }
    }
    let mut out = parse_id3_pairs(name, lowered);
    if !alias_values.is_empty() {
        if name == "lyrics" {
            for v in alias_values {
                out.push(new_pair("xxx", &v));
            }
        } else {
            out.extend(parse_vorbis_pairs(&alias_values));
        }
    }
    out
}

fn parse_id3_pairs(name: &str, lowered: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let mut pairs = Vec::new();
    let prefix = format!("{name}:");
    for (tag_key, tag_values) in lowered {
        if let Some(after) = tag_key.strip_prefix(&prefix) {
            let key_part = if after == name { "" } else { after };
            for v in tag_values {
                pairs.push(new_pair(key_part, v));
            }
        }
    }
    pairs
}

fn parse_vorbis_pairs(values: &[String]) -> Vec<String> {
    let mut pairs = Vec::with_capacity(values.len());
    for value in values {
        if let Some(cap) = VORBIS_PAIR_RX.captures(value) {
            let raw_inner = &cap[1];
            let key = go_lower(raw_inner.trim());
            let needle = format!("({raw_inner})");
            let val_without_key = value.replacen(&needle, "", 1).trim().to_string();
            pairs.push(new_pair(&key, &val_without_key));
        } else {
            pairs.push(new_pair("", value));
        }
    }
    pairs
}

pub fn new_pair(key: &str, value: &str) -> String {
    format!("{key}{ZWSP}{value}")
}

fn filter_duplicated_or_empty(values: &[String]) -> Vec<String> {
    let mut seen = HashSet::with_capacity(values.len());
    let mut out = Vec::with_capacity(values.len());
    for v in values {
        if v.is_empty() {
            continue;
        }
        if seen.insert(v.clone()) {
            out.push(v.clone());
        }
    }
    out
}

fn split_participant_values(conf: &TagConf, values: &[String]) -> Vec<String> {
    if conf.split.as_ref().is_none_or(Vec::is_empty) {
        return values.to_vec();
    }
    filter_duplicated_or_empty(&conf.split_tag_value(values))
}

fn sanitize_tag_value(conf: &TagConf, value: &str) -> String {
    let max_len = if conf.max_length > 0 { conf.max_length } else { DEFAULT_MAX_TAG_LENGTH };
    let val = truncate_utf8_bytes(value, max_len);

    match conf.tag_type {
        TagType::Date => parse_date(val),
        TagType::Integer => {
            if val.parse::<i64>().is_ok() {
                val.to_string()
            } else {
                String::new()
            }
        }
        TagType::Float => {
            // Go keeps any value `strconv.ParseFloat` accepts, NaN and Inf included; only reading the
            // number (`nullableFloat`) drops those later.
            if go_parse_float_ok(val) { val.to_string() } else { String::new() }
        }
        TagType::Uuid => canonical_uuid(val).unwrap_or_default(),
        TagType::String | TagType::Pair => val.to_string(),
    }
}

/// Ported from `model/metadata/metadata.go:parseDate`.
pub fn parse_date(tag_value: &str) -> String {
    if tag_value.len() < 4 {
        return String::new();
    }
    let Some(cap) = DATE_RX.captures(tag_value) else {
        return String::new();
    };
    let year_match = cap[1].to_string();
    if tag_value.len() < 5 {
        return year_match;
    }
    // Go's `tagValue[:min(10, len(tagValue))]` cuts bytes: a cut inside a character leaves an invalid string
    // that neither layout parses (cutting back to a character boundary instead could leave a valid "YYYY-MM").
    let Ok(truncated) = std::str::from_utf8(&tag_value.as_bytes()[..tag_value.len().min(10)]) else {
        return year_match;
    };
    // Validate "YYYY-MM-DD" or "YYYY-MM"
    if truncated.len() == 10 && NaiveDate::parse_from_str(truncated, "%Y-%m-%d").is_ok() {
        return truncated.to_string();
    }
    if truncated.len() == 7 {
        let probe = format!("{truncated}-01");
        if NaiveDate::parse_from_str(&probe, "%Y-%m-%d").is_ok() {
            return truncated.to_string();
        }
    }
    year_match
}

/// Go's `strconv.Atoi(date[:4])`: Go slices bytes (never panics), so a date whose first four bytes are not
/// a whole number (or not whole characters) gives 0.
pub fn date_year(date: &str) -> i32 {
    date.as_bytes().get(..4).and_then(|b| std::str::from_utf8(b).ok()).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0)
}

/// Whether Go's `strconv.ParseFloat(s, 64)` returns no error: decimal numbers, `inf`/`infinity`/`nan` in any
/// case (with a sign for the infinities), but not a finite literal too large for a float64 (`ErrRange`).
pub fn go_parse_float_ok(s: &str) -> bool {
    let Ok(v) = s.parse::<f64>() else { return false };
    if v.is_finite() || v.is_nan() {
        return true;
    }
    let word = s.trim_start_matches(['+', '-']).to_ascii_lowercase();
    word == "inf" || word == "infinity"
}

fn parse_nullable_float(s: &str) -> Option<f64> {
    let v = s.parse::<f64>().ok()?;
    if v.is_nan() || v.is_infinite() { None } else { Some(v) }
}

fn parse_tag_number(s: &str) -> i32 {
    match s.parse::<i32>() {
        Ok(v) if v >= 0 => v,
        _ => 0,
    }
}
