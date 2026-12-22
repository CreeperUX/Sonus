//! `sonus-server artwork-check`: would this server find the pictures Navidrome found? For a copy of a database Navidrome
//! has settled the covers of, every noted item is looked for anew (`find.rs`) and compared with what is noted: the source,
//! the file and its time, the picture's hash, kind and size, and the way there. Nothing is written and nobody outside is
//! asked: a picture from outside, or that there is none there, is taken as noted, once everything before it is the same.
//!
//! A playlist without a picture of its own gets four of its albums' covers, which Navidrome picks at random: for those only
//! the source is compared. What cannot be compared is said and counted, and nothing compared at all (a library's folder that
//! is not there, a copy without covers) is a failure, not "the same".

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

use crate::config::{Config, LibraryOptions, RealFiles, Sources};
use crate::db;
use crate::gotime;
use crate::library::query::Viewer;
use crate::scanner::tempdb::ReadOnlyInputDb;

use super::find::{self, Loaded, Next, Picture, Walk};
use super::{Kind, Outcome, Trace, describe, hash};

pub const COMMAND: &str = "artwork-check";

const USAGE: &str = "Usage: sonus-server artwork-check [--db <a copy of navidrome.db>] [--kind al|ar|pl|mf] [--songs <n>] [--list <n>] [--json]\n\
    Looks for the pictures of the items a copy of Navidrome's database has settled, and says which would be others. The\n\
    copy is only read, and so are the music folder and the data folder its settings name; nobody outside is asked. Without\n\
    --db: the database of this server's settings, read as it is.\n\
    --songs <n>  also looks for the pictures of up to n songs that have one and are not noted (they are only counted)\n\
    --list <n>   how many differences are shown of each kind (20)\n\
    Exit codes: 0 the same; 1 differences; 2 could not compare (a library's folder is away or empty, nothing is noted).";

/// What Navidrome noted of an item (`item_artwork`, with its picture's row in `artwork`).
#[derive(Debug)]
struct Noted {
    kind: Kind,
    id: String,
    hash: String,
    source: String,
    path: String,
    mtime: i64,
    /// When, in nanoseconds since 1970. None: nobody can say.
    at: Option<i64>,
    trace: String,
    /// Kind, width, height and bytes. None: its hash is in no row.
    picture: Option<(String, i64, i64, i64)>,
}

/// What is found of an item now.
struct Now {
    picture: Option<Picture>,
    trace: Trace,
    unreadable: bool,
    broken: Option<String>,
    /// Outside would have been asked, and nothing before it had a picture.
    outside: bool,
}

/// How an item came out.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
enum Verdict {
    Same,
    /// From outside, or put together: what can be compared is the same.
    AsFarAsSeen,
    /// The file was changed or is gone since it was noted.
    ChangedSince,
    /// The item is gone, or has no library any more.
    Gone,
    /// A radio's picture, which this server does not look for yet.
    NotLookedFor,
    Different,
}

impl Verdict {
    fn text(self) -> &'static str {
        match self {
            Verdict::Same => "the same",
            Verdict::AsFarAsSeen => "the same as far as can be seen (from outside, or put together)",
            Verdict::ChangedSince => "the file was changed or is gone since",
            Verdict::Gone => "the item is gone",
            Verdict::NotLookedFor => "not looked for here",
            Verdict::Different => "different",
        }
    }
}

/// Goes on past outside: nobody is asked.
fn walk(mut next: impl FnMut(&mut Walk) -> Next) -> Now {
    let mut walk = Walk::default();
    let mut outside = false;
    loop {
        let end = |picture, broken, walk: Walk| Now { picture, trace: walk.trace, unreadable: walk.unreadable, broken, outside };
        match next(&mut walk) {
            Next::Found(picture) => return end(Some(picture), None, walk),
            Next::Broken(stage, why) => return end(None, Some(format!("{stage}: {why}")), walk),
            Next::Over => return end(None, None, walk),
            Next::Outside => {
                outside = true;
                walk.trace.add("external", Outcome::Skipped, "");
            }
        }
    }
}

fn look(conn: &Connection, viewer: &Viewer, options: &LibraryOptions, kind: Kind, id: &str) -> Result<Option<Now>, String> {
    fn loaded<T>(got: Loaded<T>) -> Result<Option<T>, String> {
        got.map_err(|e| format!("{e:?}"))?.map_err(str::to_string)
    }
    Ok(match kind {
        Kind::Album => loaded(find::album(conn, viewer, id))?.map(|album| walk(|w| album.next(w, options))),
        Kind::Artist => loaded(find::artist(conn, viewer, options, id))?.map(|artist| walk(|w| artist.next(w, options))),
        Kind::Playlist => loaded(find::playlist(conn, viewer, options, id))?.map(|playlist| walk(|w| playlist.next(w, options))),
        Kind::Song => loaded(find::song(conn, viewer, id))?.map(|song| walk(|w| song.next(w, options))),
        Kind::Radio => None,
    })
}

/// The steps of a trace as text, those outside taken together: whom Navidrome asked there is not looked at here.
fn steps(trace: &str) -> Result<Vec<String>, String> {
    let steps: Vec<Value> = serde_json::from_str(trace).map_err(|e| format!("a trace that cannot be read: {e}"))?;
    let mut out: Vec<String> = Vec::new();
    for step in &steps {
        let text = |key: &str| step.get(key).and_then(Value::as_str).unwrap_or("");
        let outside = text("c") == "external" || text("c").starts_with("external:");
        let said = if outside { "external".to_string() } else { format!("{} {} {}", text("c"), text("o"), text("d")) };
        if !(outside && out.last().is_some_and(|last| *last == said)) {
            out.push(said);
        }
    }
    Ok(out)
}

/// Whether an item that is not found is really none: its row, and for an artist a library, is not there.
fn is_gone(conn: &Connection, kind: Kind, id: &str) -> rusqlite::Result<bool> {
    let sql = match kind {
        Kind::Album => "SELECT 1 FROM album WHERE id = ?",
        Kind::Artist => "SELECT 1 FROM artist WHERE id = ? AND EXISTS (SELECT 1 FROM library_artist WHERE artist_id = artist.id)",
        Kind::Playlist => "SELECT 1 FROM playlist WHERE id = ?",
        Kind::Song => "SELECT 1 FROM media_file WHERE id = ?",
        Kind::Radio => "SELECT 1 FROM radio WHERE id = ?",
    };
    Ok(!conn.prepare_cached(sql)?.exists([id])?)
}

/// A library's folder that is not there, or has nothing in it though songs are said to be (a disk that is not mounted).
fn library_away(conn: &Connection) -> rusqlite::Result<Option<String>> {
    let sql = "SELECT path, EXISTS (SELECT 1 FROM media_file WHERE library_id = library.id AND NOT missing) FROM library ORDER BY id";
    let libraries: Vec<(String, bool)> = conn.prepare(sql)?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    Ok(libraries.into_iter().find_map(|(path, songs)| match std::fs::read_dir(&path).map(|mut files| files.next().is_none()) {
        Err(e) => Some(format!("the library's folder {path}: {e}")),
        Ok(true) if songs => Some(format!("the library's folder {path} is empty")),
        Ok(_) => None,
    }))
}

/// Compares what is found now with what was noted; what differs, in words.
fn compare(noted: &Noted, now: &Now) -> (Verdict, Vec<String>) {
    let mut found = Vec::new();
    // what was noted from a file that is no longer there can only be another thing now
    if !noted.path.is_empty() && matches!(Path::new(&noted.path).try_exists(), Ok(false)) {
        let now = now.picture.as_ref().map_or("nothing".to_string(), |picture| format!("\"{}\" ({})", picture.source, picture.path));
        return (Verdict::ChangedSince, vec![format!("{} is gone; found now: {now}", noted.path)]);
    }
    let outside = noted.source.starts_with("external:");
    // the way there, up to where Navidrome stopped
    let path = now.picture.as_ref().map(|picture| picture.path.as_str()).unwrap_or_default();
    match (steps(&noted.trace), steps(&now.trace.encode(path))) {
        (Ok(theirs), Ok(ours)) => {
            // Navidrome stops at a picture from outside; here the walk goes on
            let ours = if outside { ours.iter().take(theirs.len()).cloned().collect() } else { ours };
            // a playlist's samples leave the steps of the albums asked for
            if theirs != ours && noted.kind != Kind::Playlist {
                found.push(format!("the way: noted [{}], now [{}]", theirs.join("; "), ours.join("; ")));
            }
        }
        (Err(e), _) | (_, Err(e)) => found.push(e),
    }
    if outside {
        if !now.outside {
            found.push("noted from outside, which is not asked now".into());
        }
        return (if found.is_empty() { Verdict::AsFarAsSeen } else { Verdict::Different }, found);
    }
    let Some(picture) = &now.picture else {
        if let Some(why) = &now.broken {
            found.push(format!("a picture that cannot be taken: {why}"));
        }
        if !(noted.source.is_empty() || noted.source == "generated") {
            found.push(format!("noted from {} ({}), nothing found now", noted.source, noted.path));
        }
        if now.unreadable {
            // Navidrome notes nothing then, and tries again
            found.push("a picture that cannot be read".into());
        }
        let same = if noted.source == "generated" || now.outside { Verdict::AsFarAsSeen } else { Verdict::Same };
        return (if found.is_empty() { same } else { Verdict::Different }, found);
    };
    let is = hash(&picture.bytes);
    let mut changed = Vec::new();
    if picture.source != noted.source {
        found.push(format!("the source: noted \"{}\", now \"{}\" ({})", noted.source, picture.source, picture.path));
    }
    if picture.path != noted.path {
        found.push(format!("the file: noted {}, now {}", noted.path, picture.path));
    } else if picture.mtime != noted.mtime {
        let times = format!("the time of {}: noted {}, now {}", noted.path, noted.mtime, picture.mtime);
        // only a file written after it was looked at may be another picture
        if noted.at.is_some_and(|at| picture.mtime > at) { changed.push(times) } else { found.push(times) }
    }
    if is != noted.hash && changed.is_empty() {
        found.push(format!("the picture: noted {}, now {is} ({} bytes)", noted.hash, picture.bytes.len()));
    }
    match (&noted.picture, describe(&picture.bytes)) {
        (None, _) => found.push("the noted picture has no row of its own".into()),
        (Some(_), Err(why)) => found.push(format!("a picture that cannot be described: {why}")),
        (Some((mime, width, height, bytes)), Ok(described)) => {
            let ours = described.map(|d| (d.mime.to_string(), i64::from(d.width), i64::from(d.height)));
            let ours = ours.unwrap_or_else(|| ("application/octet-stream".into(), 0, 0));
            if is == noted.hash && (&ours.0, ours.1, ours.2, picture.bytes.len() as i64) != (mime, *width, *height, *bytes) {
                found.push(format!("the picture's kind and size: noted {mime} {width}x{height}, {bytes} bytes, now {ours:?}, {} bytes", picture.bytes.len()));
            }
        }
    }
    match (found.is_empty(), changed.is_empty()) {
        (true, true) => (Verdict::Same, found),
        (true, false) => (Verdict::ChangedSince, changed),
        (false, _) => (Verdict::Different, [found, changed].concat()),
    }
}

fn noted(conn: &Connection, kinds: &[Kind]) -> rusqlite::Result<Vec<Noted>> {
    let mut statement = conn.prepare(
        "SELECT i.item_kind, i.item_id, i.hash, i.source, i.source_path, i.ref_mtime, CAST(i.trace AS TEXT), a.mime, a.width, a.height, a.size_bytes, \
         CAST(i.attempted_at AS TEXT) \
         FROM item_artwork i LEFT JOIN artwork a ON a.hash = i.hash WHERE i.image_type = 'primary' ORDER BY i.item_kind, i.item_id",
    )?;
    let rows = statement.query_map([], |r| {
        let Some(kind) = Kind::of(&r.get::<_, String>(0)?) else { return Ok(None) };
        let picture = match r.get::<_, Option<String>>(7)? {
            Some(mime) => Some((mime, r.get(8)?, r.get(9)?, r.get(10)?)),
            None => None,
        };
        let at = r.get::<_, Option<String>>(11)?.and_then(|at| gotime::parse(&at)).and_then(|at| at.timestamp_nanos_opt());
        Ok(Some(Noted { kind, id: r.get(1)?, hash: r.get(2)?, source: r.get(3)?, path: r.get(4)?, mtime: r.get(5)?, at, trace: r.get(6)?, picture }))
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().flatten().filter(|noted| kinds.contains(&noted.kind)).collect())
}

/// What Navidrome has not settled: items of each kind without a note, and those in its queue.
fn unsettled(conn: &Connection, kinds: &[Kind]) -> rusqlite::Result<Vec<(Kind, i64, i64)>> {
    let mut out = Vec::new();
    for &kind in kinds {
        let items = match kind {
            Kind::Album => "album WHERE NOT missing",
            Kind::Artist => "artist WHERE NOT missing",
            Kind::Playlist => "playlist WHERE true",
            // (songs are noted when somebody looks at them, radios have no other picture than an uploaded one)
            Kind::Song | Kind::Radio => continue,
        };
        let sql = format!(
            "SELECT count(*), (SELECT count(*) FROM artwork_queue WHERE item_kind = ?1) FROM {items} \
             AND id NOT IN (SELECT item_id FROM item_artwork WHERE item_kind = ?1 AND image_type = 'primary')"
        );
        let (without, queued) = conn.query_row(&sql, [kind.prefix()], |r| Ok((r.get(0)?, r.get(1)?)))?;
        out.push((kind, without, queued));
    }
    Ok(out)
}

/// Runs the command: what it says, and its exit code.
pub fn run(args: Vec<OsString>, var: &dyn Fn(&str) -> Option<String>) -> Result<(String, u8), String> {
    let (mut file, mut kinds, mut songs, mut list, mut as_json, mut rest) = (None, Kind::ALL.to_vec(), 0usize, 20usize, false, Vec::new());
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().and_then(|value| value.into_string().ok()).ok_or(USAGE);
        match arg.to_str() {
            Some("--db") => file = Some(PathBuf::from(value()?)),
            Some("--kind") => kinds = vec![Kind::of(&value()?).ok_or(USAGE)?],
            Some("--songs") => songs = value()?.parse().map_err(|_| USAGE)?,
            Some("--list") => list = value()?.parse().map_err(|_| USAGE)?,
            Some("--json") => as_json = true,
            Some("--help" | "-h") => return Ok((USAGE.into(), 0)),
            _ => rest.push(arg),
        }
    }
    let shared = Config::load(Sources { var, args: rest, files: &RealFiles })?.shared;
    let file = match file {
        Some(file) => file,
        None => db::locate(&shared.data_folder, &shared.db_path)?,
    };
    let options = shared.library;
    if !options.enable_media_file_cover_art {
        songs = 0; // no song shows a picture of its own
    }
    let input = ReadOnlyInputDb::open(&file, &[])?;
    let conn = &input.conn;
    // the worker sees everything
    let viewer = Viewer { id: String::new(), name: String::new(), is_admin: true, libraries: Vec::new(), all_libraries: 0 };

    let failed = |e: rusqlite::Error| format!("read {}: {e}", file.display());
    if let Some(away) = library_away(conn).map_err(failed)? {
        return Err(format!("nothing can be compared: {away}"));
    }
    let mut counts: BTreeMap<(Kind, String, Verdict), usize> = BTreeMap::new();
    let mut shown: Vec<(Kind, String, Verdict, Vec<String>)> = Vec::new();
    for noted in noted(conn, &kinds).map_err(failed)? {
        let (verdict, why) = match look(conn, &viewer, &options, noted.kind, &noted.id) {
            Ok(None) if is_gone(conn, noted.kind, &noted.id).map_err(failed)? => (Verdict::Gone, Vec::new()),
            Ok(None) if noted.kind == Kind::Radio => (Verdict::NotLookedFor, Vec::new()),
            Ok(None) => (Verdict::Different, vec!["the item is in the database, and this server does not see it".into()]),
            Ok(Some(now)) => compare(&noted, &now),
            Err(why) => (Verdict::Different, vec![why]),
        };
        let source = if noted.source.is_empty() { "none".to_string() } else { noted.source.clone() };
        *counts.entry((noted.kind, source, verdict)).or_default() += 1;
        if !why.is_empty() {
            shown.push((noted.kind, noted.id, verdict, why));
        }
    }
    // songs are noted when somebody looks at them: how many of the others would show a picture
    let mut taken = (0usize, Vec::new());
    if songs > 0 {
        let sql = "SELECT id FROM media_file m WHERE has_cover_art AND NOT missing AND NOT EXISTS (SELECT 1 FROM item_artwork WHERE item_kind = 'mf' AND item_id = m.id) \
                   ORDER BY id LIMIT ?1";
        let ids: Vec<String> = conn.prepare(sql).and_then(|mut s| s.query_map([songs as i64], |r| r.get(0))?.collect()).map_err(failed)?;
        for id in ids {
            match look(conn, &viewer, &options, Kind::Song, &id)? {
                Some(Now { picture: Some(_), .. }) => taken.0 += 1,
                now => {
                    let path: Option<String> = conn.query_row("SELECT path FROM media_file WHERE id = ?1", [&id], |r| r.get(0)).optional().map_err(failed)?;
                    let why = now.and_then(|now| now.broken).unwrap_or_else(|| "no picture found".into());
                    taken.1.push(format!("{id} {}: {why}", path.unwrap_or_default()));
                }
            }
        }
    }
    let count = |verdicts: &[Verdict]| counts.iter().filter(|((_, _, verdict), _)| verdicts.contains(verdict)).map(|(_, n)| n).sum::<usize>();
    let compared = count(&[Verdict::Same, Verdict::AsFarAsSeen, Verdict::Different]) + taken.0 + taken.1.len();
    if compared == 0 {
        return Err(format!("nothing was compared: {} notes no cover that is still there", file.display()));
    }
    let (changed, not_seen) = (count(&[Verdict::ChangedSince]), count(&[Verdict::Gone, Verdict::NotLookedFor]));
    let unsettled = unsettled(conn, &kinds).map_err(failed)?;
    let different = shown.iter().filter(|(_, _, verdict, _)| *verdict == Verdict::Different).count() + taken.1.len();
    let code = u8::from(different > 0);
    if as_json {
        let counts: Vec<Value> = counts
            .iter()
            .map(|((kind, source, verdict), n)| json!({ "kind": kind.prefix(), "source": source, "verdict": verdict.text(), "count": n }))
            .collect();
        let shown: Vec<Value> =
            shown.iter().map(|(kind, id, verdict, why)| json!({ "kind": kind.prefix(), "id": id, "verdict": verdict.text(), "why": why })).collect();
        let unsettled: Vec<Value> =
            unsettled.iter().map(|(kind, without, queued)| json!({ "kind": kind.prefix(), "without": without, "queued": queued })).collect();
        let said = json!({ "counts": counts, "items": shown, "songs": { "found": taken.0, "without": taken.1 }, "unsettled": unsettled,
            "compared": compared, "changed": changed, "different": different });
        return Ok((said.to_string(), code));
    }
    let mut said = String::new();
    for ((kind, source, verdict), n) in &counts {
        said.push_str(&format!("{} {source}: {n} {}\n", kind.prefix(), verdict.text()));
    }
    if songs > 0 {
        said.push_str(&format!("songs not noted: {} with a picture, {} without\n", taken.0, taken.1.len()));
    }
    for (kind, without, queued) in unsettled.iter().filter(|(_, without, queued)| without + queued > 0) {
        said.push_str(&format!("{}: {without} without a note, {queued} in Navidrome's queue: not compared\n", kind.prefix()));
    }
    for verdict in [Verdict::Different, Verdict::ChangedSince] {
        for (kind, id, _, why) in shown.iter().filter(|(_, _, is, _)| *is == verdict).take(list) {
            said.push_str(&format!("\n{} {id}: {}\n  {}\n", kind.prefix(), verdict.text(), why.join("\n  ")));
        }
    }
    for song in taken.1.iter().take(list) {
        said.push_str(&format!("\nmf {song}\n"));
    }
    said.push_str(&format!("\n{compared} compared, {changed} changed or gone since, {not_seen} gone or not looked for\n{different} different"));
    Ok((said, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: i64 = 1_800_000_000_000_000_000;

    fn noted(path: &str, bytes: &[u8]) -> Noted {
        Noted {
            kind: Kind::Album,
            id: "1".into(),
            hash: hash(bytes),
            source: "folder".into(),
            path: path.into(),
            mtime: AT - 9,
            at: Some(AT),
            trace: r#"[{"c":"cover.*","o":"hit"}]"#.into(),
            picture: Some(("application/octet-stream".into(), 0, 0, bytes.len() as i64)),
        }
    }

    fn now(path: &str, bytes: &[u8], mtime: i64) -> Now {
        let mut trace = Trace::default();
        trace.add("cover.*", Outcome::Hit, path);
        Now {
            picture: Some(Picture { bytes: bytes.to_vec(), source: "folder", path: path.into(), mtime }),
            trace,
            unreadable: false,
            broken: None,
            outside: false,
        }
    }

    #[test]
    fn what_is_excused_and_what_is_not() {
        let file = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        let (one, other) = (b"one".as_slice(), b"another".as_slice());
        let verdict = |noted: &Noted, now: &Now| compare(noted, now).0;
        assert_eq!(compare(&noted(&file, one), &now(&file, one, AT - 9)), (Verdict::Same, vec![]));
        assert_eq!(verdict(&noted(&file, one), &now(&file, other, AT - 9)), Verdict::Different);
        assert_eq!(verdict(&noted(&file, one), &now(&file, other, AT + 1)), Verdict::ChangedSince, "written after it was noted");
        assert_eq!(verdict(&noted(&file, one), &now(&file, one, AT - 5)), Verdict::Different, "a time we read otherwise");
        // a file changed since does not hide that another way or source was taken
        let mut elsewhere = noted(&file, one);
        elsewhere.source = "embedded".into();
        assert_eq!(verdict(&elsewhere, &now(&file, other, AT + 1)), Verdict::Different);
        let mut way = noted(&file, one);
        way.trace = "[]".into();
        assert_eq!(verdict(&way, &now(&file, other, AT + 1)), Verdict::Different);
        assert_eq!(verdict(&noted("/nowhere/cover.jpg", one), &now(&file, other, AT)), Verdict::ChangedSince);
        // a playlist's own picture that cannot be read is not "put together"
        let nothing = |unreadable| Now { picture: None, trace: Trace::default(), unreadable, broken: None, outside: false };
        let list = Noted { kind: Kind::Playlist, source: "generated".into(), path: String::new(), mtime: 0, trace: "[]".into(), ..noted("", one) };
        assert_eq!(verdict(&list, &nothing(false)), Verdict::AsFarAsSeen);
        assert_eq!(verdict(&list, &nothing(true)), Verdict::Different);
    }

    #[test]
    fn nothing_compared_is_not_the_same() {
        let folder = std::env::temp_dir().join(format!("sonus-check-{}", crate::id::random_hex(8).unwrap()));
        let (music, file) = (folder.join("music"), folder.join("navidrome.db"));
        std::fs::create_dir_all(&music).unwrap();
        crate::schema::create(&file, music.to_str().unwrap()).unwrap();
        let check = |sql: &str| {
            Connection::open(&file).unwrap().execute_batch(&format!("PRAGMA foreign_keys = OFF; {sql}")).unwrap();
            run(vec!["--db".into(), file.clone().into()], &|_| None)
        };
        assert!(check("").unwrap_err().contains("nothing was compared"));
        assert!(check("INSERT INTO item_artwork (item_kind, item_id) VALUES ('al', 'gone')").unwrap_err().contains("nothing was compared"));
        let said = check(
            "INSERT INTO album (id, name, library_id) VALUES ('1', 'One', 1), ('2', 'Two', 1); INSERT INTO item_artwork (item_kind, item_id) VALUES ('al', '1')",
        );
        let (said, _) = said.unwrap();
        assert!(said.contains("al: 1 without a note"), "{said}");
        assert!(check("INSERT INTO media_file (id, library_id, path) VALUES ('1', 1, 'a.mp3')").unwrap_err().contains("is empty"));
        std::fs::remove_dir_all(&music).unwrap();
        assert!(check("").unwrap_err().contains("nothing can be compared"));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
