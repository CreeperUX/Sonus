//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! A song's lyrics: `getLyricsBySongId` and the older `getLyrics`, which looks the song up by artist and title
//! (`server/subsonic/media_retrieval.go`, `server/subsonic/lyrics.go`, `core/lyrics`, `model/lyrics_srt.go`). They are
//! looked for in the order of `LyricsPriority`: files beside the song (its path with another suffix), and `embedded`, the
//! song's row, where the scanner put what the file's tags hold. A source that has none, or cannot be read, is passed over.
//!
//! Files are read as LRC (`.lrc`, `.elrc` and any suffix without a format of its own; without times it is plain text) or
//! SubRip (`.srt`). `.ttml` and `.yaml` files stay Navidrome's while it runs; without it they are passed over (`sources`,
//! `docs/navidrome-retirement.md` 3.4).

use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use rusqlite::types::Value;

use crate::config::LibraryOptions;
use crate::scanner::lyrics as lrc;
use crate::scanner::playlists::utf8_reader;
use crate::scanner::text::unescape;
use crate::subsonic::respond::MISSING_PARAMETER;

use super::browse::string;
use super::json::Json;
use super::query::{self, Cond, ListOptions, QueryError, Song, Table};
use super::stream::inside_library;
use super::{NOT_FOUND, Reply, Scope};

/// One set of lyrics as Navidrome stores it in a song's row (`model.Lyrics`), as far as the plain answer shows it.
#[derive(Debug, Clone, PartialEq)]
struct Lyrics {
    display_artist: String,
    display_title: String,
    kind: String,
    lang: String,
    lines: Vec<(Option<i64>, String)>,
    offset: Option<i64>,
    synced: bool,
}

/// `MediaFile.StructuredLyrics`: the stored JSON, read as Go's decoder reads it. None: not what Navidrome wrote
/// (its decoder would fail, and Navidrome would look on).
fn parse_lyrics(stored: &str) -> Option<Vec<Lyrics>> {
    let json: serde_json::Value = serde_json::from_str(stored).ok()?;
    let list = match json {
        serde_json::Value::Null => return Some(Vec::new()),
        serde_json::Value::Array(list) => list,
        _ => return None,
    };
    let text = |object: &serde_json::Value, key: &str| match object.get(key) {
        None | Some(serde_json::Value::Null) => Some(String::new()),
        Some(serde_json::Value::String(value)) => Some(value.clone()),
        _ => None,
    };
    let number = |object: &serde_json::Value, key: &str| match object.get(key) {
        None | Some(serde_json::Value::Null) => Some(None),
        Some(value) => value.as_i64().filter(|_| !value.is_f64()).map(Some),
    };
    let mut all = Vec::with_capacity(list.len());
    for item in &list {
        if !item.is_object() {
            return None;
        }
        let lines = match item.get("line") {
            None | Some(serde_json::Value::Null) => Vec::new(),
            Some(serde_json::Value::Array(lines)) => lines
                .iter()
                .map(|line| if line.is_object() { Some((number(line, "start")?, text(line, "value")?)) } else { None })
                .collect::<Option<Vec<_>>>()?,
            _ => return None,
        };
        let synced = match item.get("synced") {
            None | Some(serde_json::Value::Null) => false,
            Some(serde_json::Value::Bool(synced)) => *synced,
            _ => return None,
        };
        all.push(Lyrics {
            display_artist: text(item, "displayArtist")?,
            display_title: text(item, "displayTitle")?,
            kind: text(item, "kind")?,
            lang: text(item, "lang")?,
            lines,
            offset: number(item, "offset")?,
            synced,
        });
    }
    Some(all)
}

impl Lyrics {
    /// `IsMainKind`: a kind left blank is the main one.
    fn is_main(&self) -> bool {
        self.kind.trim().is_empty() || self.kind == "main"
    }
}

/// Go's `path.Ext`: from the last dot of the last element on.
pub(super) fn extension(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rfind('.').map(|at| &name[at..]).unwrap_or("")
}

/// What the sources gave for a song, or for the first of several that has any (`getLyricsForCandidates`).
#[derive(Debug, PartialEq)]
enum Found {
    Lyrics(Vec<Lyrics>),
    None,
    /// A format or a source only Navidrome has.
    Navidromes(&'static str),
}

/// The kinds of lyrics files only Navidrome reads.
const THEIRS: [&str; 3] = [".ttml", ".yaml", ".yml"];

/// Where lyrics are looked for, in order (`LyricsPriority`). Without Navidrome what only it has is left out, and `find`
/// finds nothing of its.
fn sources(options: &LibraryOptions) -> String {
    let ours = |source: &&str| {
        let source = source.trim();
        source.eq_ignore_ascii_case("embedded") || (source.starts_with('.') && !THEIRS.iter().any(|theirs| source.eq_ignore_ascii_case(theirs)))
    };
    if options.alone { options.lyrics_priority.split(',').filter(ours).collect::<Vec<_>>().join(",") } else { options.lyrics_priority.clone() }
}

/// The most a lyrics file may be; a longer one is passed over (Navidrome reads any).
const MAX_FILE: u64 = 1 << 20;

/// A lyrics file's bytes: None when it is not there or cannot be read.
fn read_file(path: &Path) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_FILE).then_some(bytes)
}

fn find(songs: &[Song], priority: &str, read: &dyn Fn(&Path) -> Option<Vec<u8>>) -> Found {
    for pattern in priority.split(',') {
        let pattern = pattern.trim();
        if pattern.is_empty() {
            continue;
        }
        for song in songs {
            if pattern.eq_ignore_ascii_case("embedded") {
                // a row Go's decoder would refuse is an error there, and the next source is asked
                if let Some(list) = parse_lyrics(&song.lyrics).filter(|list| !song.lyrics.is_empty() && !list.is_empty()) {
                    return Found::Lyrics(list);
                }
                continue;
            }
            if !pattern.starts_with('.') {
                return Found::Navidromes("a lyrics source that is a plugin");
            }
            // fromExternalFile: the song's path with this suffix for its extension, in the library's folder
            let beside = format!("{}{pattern}", &song.path[..song.path.len() - extension(&song.path).len()]);
            if !inside_library(&beside) {
                continue;
            }
            let Some(bytes) = read(&Path::new(&song.library_path).join(&beside)) else { continue };
            if THEIRS.iter().any(|theirs| pattern.eq_ignore_ascii_case(theirs)) {
                return Found::Navidromes("a lyrics file in a format only Navidrome reads (.ttml, .yaml)");
            }
            if let Some(lyrics) = parse_file(pattern, &bytes) {
                return Found::Lyrics(vec![lyrics]);
            }
        }
    }
    Found::None
}

/// `model.ParseLyrics` for a file: SubRip by its suffix, and LRC or plain text for the rest and for a `.srt` that is
/// none. The language is not known (`xxx`).
fn parse_file(suffix: &str, bytes: &[u8]) -> Option<Lyrics> {
    let bytes = utf8_reader(bytes);
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if suffix.eq_ignore_ascii_case(".srt") {
        if let Some(lines) = parse_srt(text).filter(|lines| !lines.is_empty()) {
            let (display_artist, display_title, kind) = Default::default();
            return Some(Lyrics { display_artist, display_title, kind, lang: "xxx".into(), lines, offset: None, synced: true });
        }
    }
    let read = lrc::parse_lyrics("xxx", text)?;
    Some(Lyrics {
        display_artist: read.display_artist,
        display_title: read.display_title,
        kind: read.kind,
        lang: read.lang,
        lines: read.line.into_iter().map(|line| (line.start, line.value)).collect(),
        offset: read.offset,
        synced: read.synced,
    })
}

// Go's `\s`: ASCII, without the vertical tab
static SRT_BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n[\t\n\f\r ]*\n").expect("regex"));
static SRT_TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]{1,2}):([0-9]{2}):([0-9]{2})[,.]([0-9]{1,3})$").expect("regex"));
static MARKUP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"</?[A-Za-z][^<>]*>").expect("regex"));

/// `parseSRT`: the lines with their start times. None: a time that is none, so the file is read as plain text.
/// Markup is taken out (`<i>`, `<font …>`); Navidrome leaves the tags it holds harmless, and players show them as text.
fn parse_srt(text: &str) -> Option<Vec<(Option<i64>, String)>> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = Vec::new();
    for block in SRT_BREAK.split(text.trim()) {
        let mut rows = block.trim().split('\n').map(str::trim).peekable();
        // the block's number
        rows.next_if(|row| !row.is_empty() && row.bytes().all(|b| b.is_ascii_digit()));
        let Some((from, to)) = rows.next().and_then(|row| row.split_once("-->")).filter(|(_, to)| !to.contains("-->")) else { continue };
        let (start, _end) = (srt_time(from)?, srt_time(to)?);
        let value = rows.filter(|row| !row.is_empty()).collect::<Vec<_>>().join("\n");
        let value = unescape(&MARKUP.replace_all(&value, ""));
        if !value.is_empty() {
            lines.push((Some(start), value));
        }
    }
    Some(lines)
}

/// `parseSRTTime`: `00:01:02,345` in milliseconds.
fn srt_time(text: &str) -> Option<i64> {
    let parts = SRT_TIME.captures(text.trim())?;
    let number = |i: usize| parts[i].parse::<i64>().ok();
    let millis = number(4)? * [1, 100, 10, 1][parts[4].len()];
    Some(((number(1)? * 60 + number(2)?) * 60 + number(3)?) * 1000 + millis)
}

/// `getLyricsBySongId`: the song's lyrics with their line times, as OpenSubsonic's `songLyrics` has them.
pub fn get_lyrics_by_song_id(scope: &Scope) -> Result<Reply, QueryError> {
    let params = scope.params;
    let id = match string(params, "id") {
        Ok(Some(id)) => id,
        Ok(None) => return Ok(Reply::error(MISSING_PARAMETER, "missing parameter: 'id'")),
        Err(reply) => return Ok(reply),
    };
    // `enhanced` adds the other kinds of lyrics, word timings and who sings: not something Sonus clients ask for (without
    // Navidrome: the plain answer)
    let enhanced = std::str::from_utf8(params.get("enhanced")).map(|v| ["true", "on", "1"].contains(&v.to_lowercase().as_str())).unwrap_or(true);
    if let Some(left) = scope.leave_if(enhanced, "enhanced lyrics, which Sonus clients do not ask for") {
        return Ok(left);
    }
    let list = ListOptions { filter: Some(Cond::eq("media_file.id", Value::Text(id.to_string()))), ..ListOptions::default() };
    let songs = query::songs(scope.conn, scope.viewer, scope.options, &list)?;
    // Navidrome's own words for a song that is not there, here: the repository's error as the handler passes it on
    let Some(song) = songs.first() else { return Ok(Reply::error(NOT_FOUND, "data not found")) };
    let lyrics = match find(std::slice::from_ref(song), &sources(scope.options), &read_file) {
        Found::Lyrics(lyrics) => lyrics,
        Found::None => Vec::new(),
        Found::Navidromes(why) => return Ok(Reply::left(why, Reply::error(NOT_FOUND, "data not found"))),
    };
    let mut j = Json::new();
    j.key("lyricsList");
    j.begin_object();
    // buildLyricsList without `enhanced`: the main lyrics only (a kind left blank is the main one)
    let main: Vec<&Lyrics> = lyrics.iter().filter(|l| l.is_main()).collect();
    j.array_ne("structuredLyrics", &main, |j, lyrics| {
        j.begin_object();
        j.string_ne("displayArtist", if lyrics.display_artist.is_empty() { &song.artist } else { &lyrics.display_artist });
        j.string_ne("displayTitle", if lyrics.display_title.is_empty() { &song.title } else { &lyrics.display_title });
        j.string("lang", &lyrics.lang);
        j.array("line", &lyrics.lines, |j, (start, value)| {
            j.begin_object();
            if let Some(start) = start {
                j.int("start", *start);
            }
            j.string("value", value);
            j.end_object();
        });
        if let Some(offset) = lyrics.offset {
            j.int("offset", offset);
        }
        j.boolean("synced", lyrics.synced);
        j.end_object();
    });
    j.end_object();
    Ok(Reply::ok(j.finish()))
}

/// `maxLegacyLyricsCandidates`: how many songs of that artist and title are looked at.
const CANDIDATES: i64 = 10;

/// `getLyrics`: the lyrics of a song by its artist and title, as one text; `"value":""` when there are none.
pub fn get_lyrics(scope: &Scope) -> Result<Reply, QueryError> {
    let text = |name| string(scope.params, name).map(|value| value.unwrap_or("").to_string());
    let (artist, title) = match (text("artist"), text("title")) {
        (Ok(artist), Ok(title)) => (artist, title),
        (Err(reply), _) | (_, Err(reply)) => return Ok(reply),
    };
    // songsByArtistTitleWithLyricsFirst
    let credited =
        |role: &str| Cond::new(format!("exists (select 1 from json_tree(participants, '$.{role}') where value = ?)"), vec![Value::Text(artist.clone())]);
    let filter =
        Cond::and(vec![query::not_missing(), Cond::eq("title", Value::Text(title.clone())), Cond::or(vec![credited("albumartist"), credited("artist")])]);
    let order = query::build_sort_order(Table::MediaFile, "lyrics, updated_at", "desc", scope.options);
    let songs =
        query::songs(scope.conn, scope.viewer, scope.options, &ListOptions { filter: Some(filter), order_by: Some(order), max: CANDIDATES, offset: 0 })?;
    let lyrics = match find(&songs, &sources(scope.options), &read_file) {
        Found::Lyrics(lyrics) => lyrics,
        Found::None => Vec::new(),
        Found::Navidromes(why) => return Ok(Reply::left(why, Reply::error(NOT_FOUND, "data not found"))),
    };
    let mut j = Json::new();
    j.key("lyrics");
    j.begin_object();
    // LyricList.Main: the main lyrics, else the first
    match lyrics.iter().find(|l| l.is_main()).or(lyrics.first()) {
        Some(main) => {
            j.string_ne("artist", &artist);
            j.string_ne("title", &title);
            j.string("value", &main.lines.iter().map(|(_, line)| format!("{line}\n")).collect::<String>());
        }
        None => j.string("value", ""),
    }
    j.end_object();
    Ok(Reply::ok(j.finish()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(path: &str, lyrics: &str) -> Song {
        Song { library_path: "/music".into(), path: path.into(), lyrics: lyrics.into(), ..Song::default() }
    }

    const PRIORITY: &str = ".ttml,.yaml,.yml,.elrc,.lrc,.srt,.txt,embedded";
    const STORED: &str = r#"[{"lang":"eng","line":[{"start":500,"value":"One"},{"value":"Two"}],"offset":-250,"synced":true}]"#;

    #[test]
    fn stored_lyrics_are_read_as_navidrome_reads_them() {
        let lyrics = parse_lyrics(STORED).unwrap();
        assert_eq!(lyrics.len(), 1);
        assert_eq!((lyrics[0].lang.as_str(), lyrics[0].offset, lyrics[0].synced), ("eng", Some(-250), true));
        assert_eq!(lyrics[0].lines, [(Some(500), "One".to_string()), (None, "Two".to_string())]);
        assert_eq!(parse_lyrics("[]").unwrap(), []);
        assert_eq!(parse_lyrics("null").unwrap(), []);
        // what Go's decoder refuses
        assert!(parse_lyrics("").is_none());
        assert!(parse_lyrics("{}").is_none());
        assert!(parse_lyrics(r#"[{"line":[{"start":1.5,"value":"x"}]}]"#).is_none(), "a time that is not a whole number");
        assert!(parse_lyrics(r#"[{"line":[{"start":"1","value":"x"}]}]"#).is_none());
        assert!(parse_lyrics(r#"[{"lang":5}]"#).is_none());
        assert!(parse_lyrics(r#"[{"synced":"yes"}]"#).is_none());
    }

    fn lines(list: &[(Option<i64>, &str)]) -> Vec<(Option<i64>, String)> {
        list.iter().map(|(start, text)| (*start, text.to_string())).collect()
    }

    fn only(found: Found) -> Lyrics {
        match found {
            Found::Lyrics(mut list) if list.len() == 1 => list.remove(0),
            other => panic!("one set of lyrics, not {other:?}"),
        }
    }

    #[test]
    fn lyrics_are_looked_for_in_the_order_of_the_setting() {
        let nothing_there = |_: &Path| None;
        let s = [song("Artist/Album/01 - Song.flac", STORED)];
        assert_eq!(only(find(&s, PRIORITY, &nothing_there)).lang, "eng", "the row, when no file is there");
        // a file whose suffix comes before "embedded" wins
        let asked = std::cell::RefCell::new(Vec::new());
        let with_lrc = |path: &Path| {
            asked.borrow_mut().push(path.to_string_lossy().replace('\\', "/"));
            path.extension().is_some_and(|e| e == "lrc").then(|| b"[00:01.50]From the file".to_vec())
        };
        assert_eq!(only(find(&s, PRIORITY, &with_lrc)).lines, lines(&[(Some(1500), "From the file")]));
        assert_eq!(asked.borrow()[0], "/music/Artist/Album/01 - Song.ttml", "the song's path with the suffix for its extension");
        assert_eq!(asked.borrow().last().unwrap(), "/music/Artist/Album/01 - Song.lrc", "in order, no further than the first found");
        // embedded first: files are not looked for
        assert_eq!(only(find(&s, "embedded,.lrc", &|_| panic!("not looked for"))).lang, "eng");
        // nothing in the row, or a row Go's decoder refuses: the sources after it still count
        let text = |path: &Path| path.extension().is_some_and(|e| e == "txt").then(|| b"Plain".to_vec());
        for bare in ["", "[]", "{"] {
            assert_eq!(only(find(&[song("a/b.mp3", bare)], "Embedded , .txt", &text)).lines, lines(&[(None, "Plain")]), "{bare:?}");
            assert_eq!(find(&[song("a/b.mp3", bare)], PRIORITY, &nothing_there), Found::None);
        }
        assert_eq!(find(&[song("a/b.mp3", STORED)], "", &nothing_there), Found::None);
        // a file without a line of lyrics is passed over
        assert_eq!(only(find(&s, ".txt,embedded", &|_| Some(b" \n \n".to_vec()))).lang, "eng");
        // several songs: every one is asked for a source before the next source
        let two = [song("a/b.mp3", "[]"), song("c/d.mp3", STORED)];
        assert_eq!(only(find(&two, "embedded,.txt", &text)).lang, "eng");
        // what only Navidrome reads, and a path that leaves the library
        assert!(matches!(find(&s, PRIORITY, &|_| Some(b"<tt/>".to_vec())), Found::Navidromes(_)));
        assert!(matches!(find(&s, "lrclib,embedded", &nothing_there), Found::Navidromes(_)));
        assert_eq!(find(&[song("../b.mp3", "")], ".txt", &|_| panic!("not opened")), Found::None);
        // without Navidrome those are passed over
        let mut options = LibraryOptions { lyrics_priority: format!("lrclib,{PRIORITY}"), ..LibraryOptions::default() };
        assert_eq!(sources(&options), options.lyrics_priority);
        options.alone = true;
        assert_eq!(sources(&options), ".elrc,.lrc,.srt,.txt,embedded");
        assert_eq!(extension("a.b/c"), "");
        assert_eq!(extension("a/b.tar.gz"), ".gz");
    }

    #[test]
    fn lyrics_files_are_read_as_navidrome_reads_them() {
        let lrc = parse_file(".lrc", b"\xef\xbb\xbf[ar:Someone]\r\n[ti:A Song]\r\n[offset:-120]\r\n[00:12.5]One\r\n[00:01.00][00:20.000]Two\r\n").unwrap();
        assert_eq!((lrc.display_artist.as_str(), lrc.display_title.as_str(), lrc.offset, lrc.synced), ("Someone", "A Song", Some(-120), true));
        assert_eq!(lrc.lines, lines(&[(Some(1000), "Two"), (Some(12500), "One"), (Some(20000), "Two")]));
        assert_eq!(lrc.lang, "xxx");
        // UTF-16, as Windows' Notepad once saved it
        let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain("歌词\nZwei".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let plain = parse_file(".txt", &utf16).unwrap();
        assert_eq!((plain.lines, plain.synced), (lines(&[(None, "歌词"), (None, "Zwei")]), false));

        let srt = "1\n00:00:01,500 --> 00:00:04,000\n<i>One</i> &amp; <font color=\"#fff\">all</font>\n\n2\r\n00:01:02.5 --> 00:01:03,25\r\nTwo\r\nlines\r\n \r\n00:02:00,000 --> 00:02:01,000\nNo number\n\nnot a block\n\n3\n00:03:00,000 --> 00:03:01,000\n";
        let read = parse_file(".SRT", srt.as_bytes()).unwrap();
        assert_eq!(read.lines, lines(&[(Some(1500), "One & all"), (Some(62500), "Two\nlines"), (Some(120000), "No number")]));
        assert!(read.synced);
        // a time that is none: the whole file is plain text, as Navidrome falls back
        let broken = parse_file(".srt", b"1\n00:00:01 --> 00:00:04\nOne").unwrap();
        assert_eq!((broken.lines.len(), broken.synced), (3, false));
        assert!(parse_file(".lrc", b"").is_none());
    }
}
