//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! Complete tag mapping definitions (from `resources/mappings.yaml`) and value-splitting logic
//! (from `model/tag_mappings.go`), including rune-aware `ArtistSplitExceptions` protection.

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use super::config::ScannerConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TagType {
    #[default]
    String,
    Integer,
    Float,
    Date,
    Uuid,
    Pair,
}

impl TagType {
    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s {
            "string" => Some(Self::String),
            "int" => Some(Self::Integer),
            "float" => Some(Self::Float),
            "date" => Some(Self::Date),
            "uuid" => Some(Self::Uuid),
            "pair" => Some(Self::Pair),
            _ => None,
        }
    }
}

/// Configuration for a single logical Navidrome tag (`model.TagConf`).
#[derive(Debug, Clone)]
pub struct TagConf {
    pub aliases: Vec<String>,
    pub tag_type: TagType,
    pub max_length: usize,
    pub split: Option<Vec<String>>,
    pub album: bool,
    pub split_rx: Option<Regex>,
    pub exceptions_rx: Option<Regex>,
}

impl TagConf {
    /// Ported from `model/tag_mappings.go:TagConf.SplitTagValue`.
    pub fn split_tag_value(&self, values: &[String]) -> Vec<String> {
        if self.split_rx.is_none() || values.is_empty() {
            return values.to_vec();
        }
        let mut result = Vec::with_capacity(values.len());
        for tag in values {
            result.extend(self.split_value(tag));
        }
        result
    }

    fn split_value(&self, tag: &str) -> Vec<String> {
        let Some(ref split_rx) = self.split_rx else {
            return vec![tag.to_string()];
        };
        let protected = protected_spans(tag, self.exceptions_rx.as_ref());
        let mut parts = Vec::new();
        let mut start = 0usize;
        for m in split_rx.find_iter(tag) {
            let sep = (m.start(), m.end());
            if overlaps_any(sep, &protected) {
                continue;
            }
            parts.push(tag[start..sep.0].trim().to_string());
            start = sep.1;
        }
        parts.push(tag[start..].trim().to_string());
        parts
    }

    pub fn with_exceptions(&self, exceptions_rx: Option<Regex>) -> Self {
        let mut cloned = self.clone();
        cloned.exceptions_rx = exceptions_rx;
        cloned
    }
}

/// Returns byte spans of `rx` matches sitting on Unicode letter/digit word boundaries.
fn protected_spans(tag: &str, rx: Option<&Regex>) -> Vec<(usize, usize)> {
    let Some(rx) = rx else {
        return Vec::new();
    };
    let mut spans = Vec::new();
    for m in rx.find_iter(tag) {
        if is_word_bounded(tag, m.start(), m.end()) {
            spans.push((m.start(), m.end()));
        }
    }
    spans
}

/// Go's `unicode.IsLetter(r) || unicode.IsDigit(r)`: general categories L and Nd only (Rust's
/// `is_alphabetic`/`is_numeric` also take letter numbers, other numbers and some combining marks).
static WORD_RUNE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\p{L}\p{Nd}]$").expect("regex"));

pub fn is_go_word_rune(c: char) -> bool {
    let mut buf = [0u8; 4];
    WORD_RUNE.is_match(c.encode_utf8(&mut buf))
}

fn is_word_bounded(s: &str, start: usize, end: usize) -> bool {
    let is_word = is_go_word_rune;
    let before = s[..start].chars().next_back();
    let after = s[end..].chars().next();
    !before.is_some_and(is_word) && !after.is_some_and(is_word)
}

fn overlaps_any(span: (usize, usize), spans: &[(usize, usize)]) -> bool {
    spans.iter().any(|&(s0, s1)| span.0 < s1 && s0 < span.1)
}

/// Ported from `model/tag_mappings.go:compileSplitRegex`.
pub fn compile_split_regex(split: &[String]) -> Option<Regex> {
    let escaped: Vec<String> = split.iter().filter(|s| !s.is_empty()).map(|s| regex::escape(s)).collect();
    if escaped.is_empty() {
        return None;
    }
    let pattern = format!("(?i)({})", escaped.join("|"));
    Regex::new(&pattern).ok()
}

/// Ported from `model/tag_mappings.go:compileExceptionsRegex`.
pub fn compile_exceptions_regex(exceptions: &[String]) -> Option<Regex> {
    let mut names: Vec<String> = exceptions.iter().map(|e| e.trim().to_string()).filter(|e| !e.is_empty()).collect();
    if names.is_empty() {
        return None;
    }
    // Longest-first, lexicographical tie-break for determinism (matches Go).
    names.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    let escaped: Vec<String> = names.iter().map(|n| regex::escape(n)).collect();
    Regex::new(&format!("(?i)({})", escaped.join("|"))).ok()
}

/// Resolved tag mapping tables built from Navidrome's defaults + `ScannerConfig` overrides.
#[derive(Debug, Clone)]
pub struct TagMappings {
    pub main: BTreeMap<String, TagConf>,
    pub additional: BTreeMap<String, TagConf>,
    pub all: BTreeMap<String, TagConf>,
    pub artists: TagConf,
    pub roles: TagConf,
    pub exceptions_rx: Option<Regex>,
    participant_tags: HashSet<String>,
}

impl TagMappings {
    pub fn from_config(cfg: &ScannerConfig) -> Self {
        let mut main = default_main_mappings();
        let mut additional = default_additional_mappings();

        // Deprecated Scanner.GenreSeparators when Tags.genre.aliases is not configured
        if !cfg.genre_separators.is_empty() && cfg.tags.get("genre").is_none_or(|g| g.aliases.is_empty()) {
            if let Some(genre) = main.get_mut("genre") {
                let split: Vec<String> = cfg.genre_separators.chars().map(|c| c.to_string()).collect();
                genre.split_rx = compile_split_regex(&split);
                genre.split = Some(split);
            }
        }

        // Apply `[Tags.*]` overrides
        for (raw_name, ov) in &cfg.tags {
            let name = raw_name.to_lowercase();
            if ov.ignore {
                main.remove(&name);
                additional.remove(&name);
                continue;
            }
            let in_main = main.contains_key(&name);
            let old = main.get(&name).or_else(|| additional.get(&name)).cloned();
            let aliases = if !ov.aliases.is_empty() {
                ov.aliases.iter().map(|a| a.to_lowercase()).collect()
            } else {
                old.as_ref().map(|o| o.aliases.clone()).unwrap_or_default()
            };
            let tag_type = TagType::from_str_opt(&ov.tag_type).or_else(|| old.as_ref().map(|o| o.tag_type)).unwrap_or(TagType::String);
            let split = if ov.split.is_some() { ov.split.clone() } else { old.as_ref().and_then(|o| o.split.clone()) };
            let (split, split_rx) = if let Some(s) = split {
                if tag_type == TagType::String {
                    let rx = compile_split_regex(&s);
                    (Some(s), rx)
                } else {
                    (None, None)
                }
            } else {
                (None, None)
            };
            let max_length = if ov.max_length > 0 { ov.max_length } else { old.as_ref().map(|o| o.max_length).unwrap_or(0) };
            let album = ov.album || old.as_ref().is_some_and(|o| o.album);

            let conf = TagConf { aliases, tag_type, max_length, split, album, split_rx, exceptions_rx: None };
            if in_main {
                main.insert(name, conf);
            } else {
                additional.insert(name, conf);
            }
        }

        let mut all = additional.clone();
        for (k, v) in &main {
            all.insert(k.clone(), v.clone());
        }

        let artist_splits: Vec<String> = [" / ", " feat. ", " feat ", " ft. ", " ft ", "; "].iter().map(|s| (*s).to_string()).collect();
        let role_splits: Vec<String> = ["/", ";"].iter().map(|s| (*s).to_string()).collect();

        let artists = TagConf {
            aliases: Vec::new(),
            tag_type: TagType::String,
            max_length: 0,
            split_rx: compile_split_regex(&artist_splits),
            split: Some(artist_splits),
            album: false,
            exceptions_rx: None,
        };
        let roles = TagConf {
            aliases: Vec::new(),
            tag_type: TagType::String,
            max_length: 0,
            split_rx: compile_split_regex(&role_splits),
            split: Some(role_splits),
            album: false,
            exceptions_rx: None,
        };

        let exceptions_rx = compile_exceptions_regex(&cfg.artist_split_exceptions);
        let participant_tags = default_participant_tag_names();

        Self { main, additional, all, artists, roles, exceptions_rx, participant_tags }
    }

    pub fn is_participant_tag(&self, name: &str) -> bool {
        self.participant_tags.contains(name)
    }

    pub fn with_participant_exceptions(&self, name: &str, conf: &TagConf) -> TagConf {
        if self.is_participant_tag(name) { conf.with_exceptions(self.exceptions_rx.clone()) } else { conf.clone() }
    }

    pub fn is_album_level_tag(&self, name: &str) -> bool {
        self.all.get(name).is_some_and(|c| c.album)
    }

    pub fn is_non_album_main_tag(&self, name: &str) -> bool {
        self.main.get(name).is_some_and(|c| !c.album)
    }
}

fn default_participant_tag_names() -> HashSet<String> {
    let mut set = HashSet::new();
    for n in [
        "artist",
        "artists",
        "artistsort",
        "artistssort",
        "albumartist",
        "albumartists",
        "albumartistsort",
        "albumartistssort",
        "composer",
        "composersort",
        "lyricist",
        "lyricistsort",
        "conductor",
        "conductorsort",
        "arranger",
        "arrangersort",
        "director",
        "directorsort",
        "producer",
        "producersort",
        "engineer",
        "engineersort",
        "mixer",
        "mixersort",
        "remixer",
        "remixersort",
        "djmixer",
        "djmixersort",
        "performer",
        "performersort",
    ] {
        set.insert(n.to_string());
    }
    set
}

fn mk(aliases: &[&str], tag_type: TagType, max_length: usize, split: Option<&[&str]>, album: bool) -> TagConf {
    let split_vec = split.map(|s| s.iter().map(|x| (*x).to_string()).collect::<Vec<_>>());
    let split_rx = split_vec.as_deref().and_then(compile_split_regex);
    TagConf { aliases: aliases.iter().map(|a| a.to_lowercase()).collect(), tag_type, max_length, split: split_vec, album, split_rx, exceptions_rx: None }
}

fn default_main_mappings() -> BTreeMap<String, TagConf> {
    use TagType::*;
    let mut m = BTreeMap::new();
    let entries: &[(&str, TagConf)] = &[
        ("title", mk(&["tit2", "title", "©nam", "inam"], String, 0, None, false)),
        ("titlesort", mk(&["tsot", "titlesort", "sonm", "wm/titlesortorder"], String, 0, None, false)),
        ("artist", mk(&["tpe1", "artist", "©art", "author", "iart"], String, 0, None, false)),
        ("artistsort", mk(&["tsop", "artistsort", "soar", "wm/artistsortorder"], String, 0, None, false)),
        ("artists", mk(&["txxx:artists", "artists", "----:com.apple.itunes:artists", "wm/artists"], String, 0, None, false)),
        ("artistssort", mk(&["artistssort"], String, 0, None, false)),
        ("arranger", mk(&["tipl:arranger", "ipls:arranger", "arranger"], String, 0, None, false)),
        ("composer", mk(&["tcom", "composer", "©wrt", "wm/composer", "imus", "writer", "txxx:writer", "iwri"], String, 0, None, false)),
        ("composersort", mk(&["tsoc", "txxx:composersort", "composersort", "soco", "wm/composersortorder"], String, 0, None, false)),
        ("lyricist", mk(&["text", "lyricist", "----:com.apple.itunes:lyricist", "wm/writer"], String, 0, None, false)),
        ("lyricistsort", mk(&["lyricistsort"], String, 0, None, false)),
        ("conductor", mk(&["tpe3", "conductor", "----:com.apple.itunes:conductor", "wm/conductor"], String, 0, None, false)),
        ("director", mk(&["txxx:director", "director", "©dir", "wm/director"], String, 0, None, false)),
        ("djmixer", mk(&["tipl:dj-mix", "ipls:dj-mix", "djmixer", "----:com.apple.itunes:djmixer", "wm/djmixer"], String, 0, None, false)),
        ("mixer", mk(&["tipl:mix", "ipls:mix", "mixer", "----:com.apple.itunes:mixer", "wm/mixer"], String, 0, None, false)),
        ("engineer", mk(&["tipl:engineer", "ipls:engineer", "engineer", "----:com.apple.itunes:engineer", "wm/engineer", "ieng"], String, 0, None, false)),
        ("producer", mk(&["tipl:producer", "ipls:producer", "producer", "----:com.apple.itunes:producer", "wm/producer", "ipro"], String, 0, None, false)),
        ("remixer", mk(&["tpe4", "remixer", "mixartist", "----:com.apple.itunes:remixer", "wm/modifiedby"], String, 0, None, false)),
        ("albumartist", mk(&["tpe2", "albumartist", "album artist", "album_artist", "aart", "wm/albumartist"], String, 0, None, false)),
        ("albumartistsort", mk(&["tso2", "txxx:albumartistsort", "albumartistsort", "soaa", "wm/albumartistsortorder"], String, 0, None, false)),
        ("albumartists", mk(&["txxx:album artists", "albumartists"], String, 0, None, false)),
        ("albumartistssort", mk(&["albumartistssort"], String, 0, None, false)),
        ("album", mk(&["talb", "album", "©alb", "wm/albumtitle", "iprd"], String, 0, None, false)),
        ("albumsort", mk(&["tsoa", "albumsort", "soal", "wm/albumsortorder"], String, 0, None, false)),
        ("albumversion", mk(&["albumversion", "musicbrainz_albumcomment", "musicbrainz album comment"], String, 0, None, true)),
        ("genre", mk(&["tcon", "genre", "©gen", "wm/genre", "ignr"], String, 0, Some(&[";", "/", ","]), true)),
        ("mood", mk(&["tmoo", "mood", "----:com.apple.itunes:mood", "wm/mood"], String, 0, Some(&[";", "/", ","]), true)),
        ("compilation", mk(&["tcmp", "compilation", "cpil", "wm/iscompilation"], String, 0, None, false)),
        ("track", mk(&["track", "trck", "tracknumber", "trkn", "wm/tracknumber", "itrk"], String, 0, None, false)),
        ("tracktotal", mk(&["tracktotal", "totaltracks"], String, 0, None, true)),
        ("disc", mk(&["tpos", "disc", "discnumber", "disk", "wm/partofset"], String, 0, None, false)),
        ("disctotal", mk(&["disctotal", "totaldiscs"], String, 0, None, true)),
        ("discsubtitle", mk(&["tsst", "discsubtitle", "----:com.apple.itunes:discsubtitle", "setsubtitle", "wm/setsubtitle"], String, 0, None, false)),
        ("bpm", mk(&["tbpm", "bpm", "tmpo", "wm/beatsperminute"], String, 0, None, false)),
        ("lyrics", mk(&["uslt:description", "lyrics", "unsyncedlyrics"], Pair, 1_048_576, None, false)),
        ("comment", mk(&["comm:description", "comment", "©cmt", "description", "icmt"], String, 4096, None, false)),
        (
            "originaldate",
            mk(
                &[
                    "tdor",
                    "originaldate",
                    "----:com.apple.itunes:originaldate",
                    "wm/originalreleasetime",
                    "tory",
                    "originalyear",
                    "----:com.apple.itunes:originalyear",
                    "wm/originalreleaseyear",
                    "origyear",
                    "----:com.apple.itunes:origyear",
                ],
                Date,
                0,
                None,
                false,
            ),
        ),
        ("recordingdate", mk(&["tdrc", "date", "recordingdate", "icrd", "record date"], Date, 0, None, false)),
        ("releasedate", mk(&["tdrl", "releasedate", "©day", "wm/year", "year"], Date, 0, None, false)),
        ("catalognumber", mk(&["txxx:catalognumber", "catalognumber", "----:com.apple.itunes:catalognumber", "wm/catalogno"], String, 0, None, false)),
        (
            "musicbrainz_artistid",
            mk(
                &[
                    "txxx:musicbrainz artist id",
                    "musicbrainz_artistid",
                    "musicbrainz artist id",
                    "----:com.apple.itunes:musicbrainz artist id",
                    "musicbrainz/artist id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_recordingid",
            mk(
                &[
                    "ufid:http://musicbrainz.org",
                    "musicbrainz_trackid",
                    "musicbrainz track id",
                    "----:com.apple.itunes:musicbrainz track id",
                    "musicbrainz/track id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_trackid",
            mk(
                &[
                    "txxx:musicbrainz release track id",
                    "musicbrainz_releasetrackid",
                    "----:com.apple.itunes:musicbrainz release track id",
                    "musicbrainz/release track id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_albumartistid",
            mk(
                &[
                    "txxx:musicbrainz album artist id",
                    "musicbrainz_albumartistid",
                    "musicbrainz album artist id",
                    "----:com.apple.itunes:musicbrainz album artist id",
                    "musicbrainz/album artist id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_albumid",
            mk(
                &[
                    "txxx:musicbrainz album id",
                    "musicbrainz_albumid",
                    "musicbrainz album id",
                    "----:com.apple.itunes:musicbrainz album id",
                    "musicbrainz/album id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_releasegroupid",
            mk(
                &[
                    "txxx:musicbrainz release group id",
                    "musicbrainz_releasegroupid",
                    "----:com.apple.itunes:musicbrainz release group id",
                    "musicbrainz/release group id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_composerid",
            mk(
                &[
                    "txxx:musicbrainz composer id",
                    "musicbrainz_composerid",
                    "musicbrainz_composer_id",
                    "----:com.apple.itunes:musicbrainz composer id",
                    "musicbrainz/composer id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_lyricistid",
            mk(
                &[
                    "txxx:musicbrainz lyricist id",
                    "musicbrainz_lyricistid",
                    "musicbrainz_lyricist_id",
                    "----:com.apple.itunes:musicbrainz lyricist id",
                    "musicbrainz/lyricist id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_directorid",
            mk(
                &[
                    "txxx:musicbrainz director id",
                    "musicbrainz_directorid",
                    "musicbrainz_director_id",
                    "----:com.apple.itunes:musicbrainz director id",
                    "musicbrainz/director id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_producerid",
            mk(
                &[
                    "txxx:musicbrainz producer id",
                    "musicbrainz_producerid",
                    "musicbrainz_producer_id",
                    "----:com.apple.itunes:musicbrainz producer id",
                    "musicbrainz/producer id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_engineerid",
            mk(
                &[
                    "txxx:musicbrainz engineer id",
                    "musicbrainz_engineerid",
                    "musicbrainz_engineer_id",
                    "----:com.apple.itunes:musicbrainz engineer id",
                    "musicbrainz/engineer id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_mixerid",
            mk(
                &[
                    "txxx:musicbrainz mixer id",
                    "musicbrainz_mixerid",
                    "musicbrainz_mixer_id",
                    "----:com.apple.itunes:musicbrainz mixer id",
                    "musicbrainz/mixer id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_remixerid",
            mk(
                &[
                    "txxx:musicbrainz remixer id",
                    "musicbrainz_remixerid",
                    "musicbrainz_remixer_id",
                    "----:com.apple.itunes:musicbrainz remixer id",
                    "musicbrainz/remixer id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_djmixerid",
            mk(
                &[
                    "txxx:musicbrainz djmixer id",
                    "musicbrainz_djmixerid",
                    "musicbrainz_djmixer_id",
                    "----:com.apple.itunes:musicbrainz djmixer id",
                    "musicbrainz/djmixer id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_conductorid",
            mk(
                &[
                    "txxx:musicbrainz conductor id",
                    "musicbrainz_conductorid",
                    "musicbrainz_conductor_id",
                    "----:com.apple.itunes:musicbrainz conductor id",
                    "musicbrainz/conductor id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_arrangerid",
            mk(
                &[
                    "txxx:musicbrainz arranger id",
                    "musicbrainz_arrangerid",
                    "musicbrainz_arranger_id",
                    "----:com.apple.itunes:musicbrainz arranger id",
                    "musicbrainz/arranger id",
                ],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "releasetype",
            mk(
                &[
                    "txxx:musicbrainz album type",
                    "releasetype",
                    "musicbrainz_albumtype",
                    "----:com.apple.itunes:musicbrainz album type",
                    "musicbrainz/album type",
                ],
                String,
                0,
                Some(&[","]),
                true,
            ),
        ),
        (
            "replaygain_album_gain",
            mk(&["txxx:replaygain_album_gain", "replaygain_album_gain", "----:com.apple.itunes:replaygain_album_gain"], String, 0, None, false),
        ),
        (
            "replaygain_album_peak",
            mk(&["txxx:replaygain_album_peak", "replaygain_album_peak", "----:com.apple.itunes:replaygain_album_peak"], String, 0, None, false),
        ),
        (
            "replaygain_track_gain",
            mk(&["txxx:replaygain_track_gain", "replaygain_track_gain", "----:com.apple.itunes:replaygain_track_gain"], String, 0, None, false),
        ),
        (
            "replaygain_track_peak",
            mk(&["txxx:replaygain_track_peak", "replaygain_track_peak", "----:com.apple.itunes:replaygain_track_peak"], String, 0, None, false),
        ),
        ("r128_album_gain", mk(&["r128_album_gain"], String, 0, None, false)),
        ("r128_track_gain", mk(&["r128_track_gain"], String, 0, None, false)),
        ("performer", mk(&["performer"], Pair, 0, None, false)),
        (
            "musicbrainz_performerid",
            mk(
                &[
                    "txxx:musicbrainz performer id",
                    "musicbrainz_performerid",
                    "musicbrainz_performer_id",
                    "----:com.apple.itunes:musicbrainz performer id",
                    "musicbrainz/performer id",
                ],
                Pair,
                0,
                None,
                false,
            ),
        ),
        ("explicitstatus", mk(&["itunesadvisory", "rtng"], String, 0, None, false)),
    ];
    for (k, v) in entries {
        m.insert((*k).to_string(), v.clone());
    }
    m
}

fn default_additional_mappings() -> BTreeMap<String, TagConf> {
    use TagType::*;
    let mut m = BTreeMap::new();
    let entries: &[(&str, TagConf)] = &[
        ("asin", mk(&["txxx:asin", "asin", "----:com.apple.itunes:asin"], String, 0, None, false)),
        ("barcode", mk(&["txxx:barcode", "barcode", "----:com.apple.itunes:barcode", "wm/barcode"], String, 0, None, false)),
        ("copyright", mk(&["tcop", "copyright", "cprt", "icop"], String, 0, None, false)),
        ("encodedby", mk(&["tenc", "encodedby", "©too", "wm/encodedby", "ienc"], String, 0, None, false)),
        ("encodersettings", mk(&["tsse", "encodersettings", "----:com.apple.itunes:encodersettings", "wm/encodingsettings"], String, 0, None, false)),
        ("grouping", mk(&["grp1", "grouping", "©grp", "wm/contentgroupdescription"], String, 0, None, true)),
        ("key", mk(&["tkey", "key", "----:com.apple.itunes:initialkey", "wm/initialkey"], String, 0, None, false)),
        ("isrc", mk(&["tsrc", "isrc", "----:com.apple.itunes:isrc", "wm/isrc"], String, 0, None, false)),
        ("language", mk(&["tlan", "language", "----:com.apple.itunes:language", "wm/language", "ilng"], String, 0, None, false)),
        ("license", mk(&["wcop", "txxx:license", "license", "----:com.apple.itunes:license"], String, 0, None, false)),
        ("media", mk(&["tmed", "media", "----:com.apple.itunes:media", "wm/media", "imed"], String, 0, None, true)),
        ("movementname", mk(&["mvnm", "movementname", "©mvn"], String, 0, None, false)),
        ("movementtotal", mk(&["movementtotal", "mvc"], String, 0, None, false)),
        ("movement", mk(&["mvin", "movement", "mvi"], String, 0, None, false)),
        ("recordlabel", mk(&["tpub", "label", "publisher", "----:com.apple.itunes:label", "wm/publisher", "organization"], String, 0, None, true)),
        (
            "musicbrainz_discid",
            mk(
                &["txxx:musicbrainz disc id", "musicbrainz_discid", "musicbrainz disc id", "----:com.apple.itunes:musicbrainz disc id", "musicbrainz/disc id"],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "musicbrainz_workid",
            mk(
                &["txxx:musicbrainz work id", "musicbrainz_workid", "musicbrainz work id", "----:com.apple.itunes:musicbrainz work id", "musicbrainz/work id"],
                Uuid,
                0,
                None,
                false,
            ),
        ),
        (
            "releasecountry",
            mk(
                &[
                    "txxx:musicbrainz album release country",
                    "releasecountry",
                    "----:com.apple.itunes:musicbrainz album release country",
                    "musicbrainz/album release country",
                    "icnt",
                ],
                String,
                0,
                None,
                true,
            ),
        ),
        (
            "releasestatus",
            mk(
                &[
                    "txxx:musicbrainz album status",
                    "releasestatus",
                    "musicbrainz_albumstatus",
                    "----:com.apple.itunes:musicbrainz album status",
                    "musicbrainz/album status",
                ],
                String,
                0,
                None,
                true,
            ),
        ),
        ("script", mk(&["txxx:script", "script", "----:com.apple.itunes:script", "wm/script"], String, 0, None, false)),
        ("subtitle", mk(&["tit3", "subtitle", "----:com.apple.itunes:subtitle", "wm/subtitle"], String, 0, None, false)),
        ("website", mk(&["woar", "website", "weblink", "wm/authorurl"], String, 0, None, false)),
        ("work", mk(&["txxx:work", "tit1", "work", "©wrk", "wm/work"], String, 0, None, false)),
    ];
    for (k, v) in entries {
        m.insert((*k).to_string(), v.clone());
    }
    m
}
