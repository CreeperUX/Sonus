//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! Album aggregation from a set of tracks (`model/mediafile.go:ToAlbum()` and
//! `model/album.go:SetTags()`, `model/tag.go:GroupByFrequency()`).

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Local};
use serde_json::{Map, Value};

use super::metadata::{MediaFile, Participants, Tag, Tags, VARIOUS_ARTISTS, various_artists_id};
use super::text::{format_full_text, normalize_for_fts};

/// Aggregated album row matching Navidrome's `model.Album` and `album` table columns.
#[derive(Debug, Clone)]
pub struct Album {
    pub id: String,
    pub library_id: i32,
    pub name: String,
    pub embed_art_path: String,
    pub album_artist_id: String,
    pub album_artist: String,
    pub min_year: i32,
    pub max_year: i32,
    pub date: String,
    pub min_original_year: i32,
    pub max_original_year: i32,
    pub original_date: String,
    pub release_date: String,
    pub compilation: bool,
    pub comment: String,
    pub song_count: i32,
    pub duration: f32,
    pub size: i64,
    pub discs: BTreeMap<i32, String>,
    pub sort_album_name: String,
    pub sort_album_artist_name: String,
    pub order_album_name: String,
    pub order_album_artist_name: String,
    pub catalog_num: String,
    pub mbz_album_id: String,
    pub mbz_album_artist_id: String,
    pub mbz_album_type: String,
    pub mbz_album_comment: String,
    pub mbz_release_group_id: String,
    pub folder_ids: Vec<String>,
    pub explicit_status: String,
    pub rg_album_gain: Option<f64>,
    pub rg_album_peak: Option<f64>,
    pub tags: Tags,
    pub participants: Participants,
    pub missing: bool,
    pub imported_at: DateTime<Local>,
    pub created_at: DateTime<Local>,
    pub updated_at: DateTime<Local>,
}

impl Album {
    pub fn full_text(&self) -> String {
        let pnames = self.participants.all_names();
        let mut refs: Vec<&str> = vec![&self.name, &self.sort_album_name, &self.album_artist];
        for n in &pnames {
            refs.push(n);
        }
        for subtitle in self.discs.values() {
            refs.push(subtitle);
        }
        for v in self.tags.values("albumversion") {
            refs.push(v);
        }
        for v in self.tags.values("catalognumber") {
            refs.push(v);
        }
        format_full_text(&refs)
    }

    pub fn search_participants(&self) -> String {
        self.participants.all_names().join(" ")
    }

    pub fn search_normalized(&self) -> String {
        normalize_for_fts(&[&self.name, &self.album_artist])
    }

    pub fn discs_json(&self) -> String {
        let mut map = Map::new();
        for (k, v) in &self.discs {
            map.insert(k.to_string(), Value::String(v.clone()));
        }
        serde_json::to_string(&Value::Object(map)).unwrap_or_else(|_| "{\"1\":\"\"}".to_string())
    }

    pub fn folder_ids_json(&self) -> String {
        serde_json::to_string(&self.folder_ids).unwrap_or_else(|_| "[]".to_string())
    }
}

/// Aggregates a slice of `MediaFile` tracks belonging to the same album into an `Album`,
/// replicating `model/mediafile.go:ToAlbum()` behavior exactly.
pub fn to_album(tracks: &[MediaFile], is_album_tag: impl Fn(&str) -> bool) -> Option<Album> {
    if tracks.is_empty() {
        return None;
    }

    let mut mfs: Vec<&MediaFile> = tracks.iter().collect();
    mfs.sort_by(|a, b| a.path.cmp(&b.path));

    let mut discs = BTreeMap::new();
    discs.insert(1i32, String::new());

    let mut album = Album {
        id: String::new(),
        library_id: 0,
        name: String::new(),
        embed_art_path: String::new(),
        album_artist_id: String::new(),
        album_artist: String::new(),
        min_year: 0,
        max_year: 0,
        date: String::new(),
        min_original_year: 0,
        max_original_year: 0,
        original_date: String::new(),
        release_date: String::new(),
        compilation: false,
        comment: String::new(),
        song_count: mfs.len() as i32,
        duration: 0.0,
        size: 0,
        discs,
        sort_album_name: String::new(),
        sort_album_artist_name: String::new(),
        order_album_name: String::new(),
        order_album_artist_name: String::new(),
        catalog_num: String::new(),
        mbz_album_id: String::new(),
        mbz_album_artist_id: String::new(),
        mbz_album_type: String::new(),
        mbz_album_comment: String::new(),
        mbz_release_group_id: String::new(),
        folder_ids: Vec::new(),
        explicit_status: String::new(),
        rg_album_gain: None,
        rg_album_peak: None,
        tags: Tags::default(),
        participants: Participants::default(),
        missing: true,
        imported_at: Local::now(),
        created_at: mfs[0].birth_time,
        updated_at: mfs[0].updated_at,
    };

    let mut mbz_album_ids = Vec::with_capacity(mfs.len());
    let mut mbz_rg_ids = Vec::with_capacity(mfs.len());
    let mut comments = Vec::with_capacity(mfs.len());
    let mut years = Vec::with_capacity(mfs.len());
    let mut dates = Vec::with_capacity(mfs.len());
    let mut orig_years = Vec::with_capacity(mfs.len());
    let mut orig_dates = Vec::with_capacity(mfs.len());
    let mut rel_dates = Vec::with_capacity(mfs.len());
    let mut rg_gains = Vec::with_capacity(mfs.len());
    let mut rg_peaks = Vec::with_capacity(mfs.len());
    let mut all_tags: Vec<Tag> = Vec::new();
    let mut folder_seen = HashSet::new();

    let mut embed_art_path = String::new();
    let mut embed_art_disc = 0i32;

    for (idx, m) in mfs.iter().enumerate() {
        album.id = m.album_id.clone();
        album.library_id = m.library_id;
        album.name = m.album.clone();
        album.album_artist = m.album_artist.clone();
        album.album_artist_id = m.album_artist_id.clone();
        album.sort_album_name = m.sort_album_name.clone();
        album.sort_album_artist_name = m.sort_album_artist_name.clone();
        album.order_album_name = m.order_album_name.clone();
        album.order_album_artist_name = m.order_album_artist_name.clone();
        album.mbz_album_artist_id = m.mbz_album_artist_id.clone();
        album.mbz_album_type = m.mbz_album_type.clone();
        album.mbz_album_comment = m.mbz_album_comment.clone();
        album.catalog_num = m.catalog_num.clone();
        album.compilation = album.compilation || m.compilation;

        album.duration += m.duration;
        album.size += m.size;
        years.push(m.year);
        dates.push(m.date.as_str());
        orig_years.push(m.original_year);
        orig_dates.push(m.original_date.as_str());
        rel_dates.push(m.release_date.as_str());
        rg_gains.push(m.rg_album_gain);
        rg_peaks.push(m.rg_album_peak);
        comments.push(m.comment.as_str());
        mbz_album_ids.push(m.mbz_album_id.as_str());
        mbz_rg_ids.push(m.mbz_release_group_id.as_str());

        if m.disc_number > 0 {
            album.discs.insert(m.disc_number, m.disc_subtitle.clone());
        }
        all_tags.extend(m.tags.flatten_all());
        album.participants.merge(&m.participants);

        if folder_seen.insert(m.folder_id.clone()) {
            album.folder_ids.push(m.folder_id.clone());
        }

        (embed_art_path, embed_art_disc) = first_art_path(embed_art_path, embed_art_disc, m);

        if m.explicit_status == "c" && album.explicit_status != "e" {
            album.explicit_status = "c".to_string();
        } else if m.explicit_status == "e" {
            album.explicit_status = "e".to_string();
        }

        if idx > 0 {
            if m.updated_at > album.updated_at {
                album.updated_at = m.updated_at;
            }
            if m.birth_time < album.created_at {
                album.created_at = m.birth_time;
            }
        }
        album.missing = album.missing && m.missing;
    }

    album.embed_art_path = embed_art_path;
    let mut grouped_tags = group_by_frequency(&all_tags);
    grouped_tags.0.retain(|k, _| is_album_tag(k));
    album.tags = grouped_tags;

    album.date = all_or_nothing(&dates);
    album.original_date = all_or_nothing(&orig_dates);
    album.release_date = all_or_nothing(&rel_dates);
    (album.min_year, album.max_year) = min_max(&years);
    (album.min_original_year, album.max_original_year) = min_max(&orig_years);
    album.comment = all_or_nothing(&comments);
    album.mbz_album_id = most_frequent_str(&mbz_album_ids);
    album.mbz_release_group_id = most_frequent_str(&mbz_rg_ids);
    album.rg_album_gain = most_frequent_f64(&rg_gains);
    album.rg_album_peak = most_frequent_f64(&rg_peaks);
    fix_album_artist(&mut album);

    Some(album)
}

fn first_art_path(current_path: String, current_disc: i32, m: &MediaFile) -> (String, i32) {
    if !m.has_cover_art {
        return (current_path, current_disc);
    }
    if current_disc == 0 || (m.disc_number < current_disc && m.disc_number > 0) {
        return (m.path.clone(), m.disc_number);
    }
    if m.disc_number == current_disc && (current_path.is_empty() || m.path < current_path) {
        return (m.path.clone(), m.disc_number);
    }
    (current_path, current_disc)
}

fn all_or_nothing(items: &[&str]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let first = items[0];
    if items.iter().all(|&x| x == first) { first.to_string() } else { String::new() }
}

fn min_max(items: &[i32]) -> (i32, i32) {
    let mut mn = items[0];
    let mut mx = items[0];
    for &v in items {
        mx = mx.max(v);
        if mn == 0 {
            mn = v;
        } else if v > 0 {
            mn = mn.min(v);
        }
    }
    (mn, mx)
}

fn most_frequent_str(items: &[&str]) -> String {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut best = "";
    let mut best_count = 0usize;
    for &item in items {
        if item.is_empty() {
            continue;
        }
        let c = counts.entry(item).or_insert(0);
        *c += 1;
        if *c > best_count {
            best_count = *c;
            best = item;
        }
    }
    best.to_string()
}

fn most_frequent_f64(items: &[Option<f64>]) -> Option<f64> {
    let mut counts: HashMap<u64, usize> = HashMap::new();
    let mut best: Option<f64> = None;
    let mut best_count = 0usize;
    for opt in items {
        let Some(v) = opt else {
            continue;
        };
        // Normalize -0.0 to 0.0 for key hashing
        let norm = if *v == 0.0 { 0.0f64 } else { *v };
        let c = counts.entry(norm.to_bits()).or_insert(0);
        *c += 1;
        if *c > best_count {
            best_count = *c;
            best = Some(*v);
        }
    }
    best
}

fn fix_album_artist(album: &mut Album) {
    if !album.compilation {
        if album.album_artist_id.is_empty() {
            if let Some(a) = album.participants.first("artist") {
                album.album_artist_id = a.id.clone();
                album.album_artist = a.name.clone();
            }
        }
        return;
    }
    if let Some(list) = album.participants.0.get("albumartist") {
        let unique: HashSet<&str> = list.iter().map(|p| p.artist.id.as_str()).collect();
        if unique.len() > 1 {
            album.album_artist = VARIOUS_ARTISTS.to_string();
            album.album_artist_id = various_artists_id();
        }
    }
}

/// Ported from `model/tag.go:TagList.GroupByFrequency()`.
pub fn group_by_frequency(tags: &[Tag]) -> Tags {
    let mut grouped: BTreeMap<String, HashMap<String, usize>> = BTreeMap::new();
    let mut values: HashMap<String, String> = HashMap::new();
    let mut first_seen: HashMap<String, usize> = HashMap::new();

    for (i, t) in tags.iter().enumerate() {
        *grouped.entry(t.tag_name.clone()).or_default().entry(t.id.clone()).or_insert(0) += 1;
        values.insert(t.id.clone(), t.tag_value.clone());
        first_seen.entry(t.id.clone()).or_insert(i);
    }

    let mut out = BTreeMap::new();
    for (name, counts) in grouped {
        let mut ids: Vec<String> = counts.keys().cloned().collect();
        ids.sort_by(|a, b| counts[b].cmp(&counts[a]).then_with(|| first_seen[a].cmp(&first_seen[b])));
        let vals: Vec<String> = ids.into_iter().filter_map(|id| values.get(&id).cloned()).collect();
        out.insert(name, vals);
    }
    Tags(out)
}
