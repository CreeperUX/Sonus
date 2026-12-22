//! `sonus-server artwork-check`: would this server find the pictures Navidrome found? For a copy of a database Navidrome
//! has settled the covers of, every noted item is looked for anew (`find.rs`) and compared with what is noted: the source,
//! the file and its time, the picture's hash, kind and size, and the way there. Nothing is written and nobody outside is
//! asked: a picture from outside, or that there is none there, is taken as noted, once everything before it is the same.
//!
//! A playlist without a picture of its own gets four of its albums' covers, which Navidrome picks at random: for those only
//! the source is compared.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

use crate::config::{Config, LibraryOptions, RealFiles, Sources};
use crate::db;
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
    Exit codes: 0 the same; 1 differences; 2 could not compare.";

/// What Navidrome noted of an item (`item_artwork`, with its picture's row in `artwork`).
#[derive(Debug)]
struct Noted {
    kind: Kind,
    id: String,
    hash: String,
    source: String,
    path: String,
    mtime: i64,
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
    Different,
}

impl Verdict {
    fn text(self) -> &'static str {
        match self {
            Verdict::Same => "the same",
            Verdict::AsFarAsSeen => "the same as far as can be seen (from outside, or put together)",
            Verdict::ChangedSince => "the file was changed since",
            Verdict::Gone => "the item is gone",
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

/// Compares what is found now with what was noted; what differs, in words.
fn compare(noted: &Noted, now: &Now) -> (Verdict, Vec<String>) {
    let mut found = Vec::new();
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
        let expected = noted.source.is_empty() || noted.source == "generated";
        if !expected {
            let missing = !noted.path.is_empty() && !std::path::Path::new(&noted.path).exists();
            if missing {
                return (Verdict::ChangedSince, vec![format!("{} is gone", noted.path)]);
            }
            found.push(format!("noted from {} ({}), nothing found now{}", noted.source, noted.path, if now.unreadable { ": unreadable" } else { "" }));
        }
        let same = if noted.source == "generated" || now.outside { Verdict::AsFarAsSeen } else { Verdict::Same };
        return (if found.is_empty() { same } else { Verdict::Different }, found);
    };
    let is = hash(&picture.bytes);
    if picture.source != noted.source {
        found.push(format!("the source: noted \"{}\", now \"{}\" ({})", noted.source, picture.source, picture.path));
    }
    if picture.path != noted.path {
        found.push(format!("the file: noted {}, now {}", noted.path, picture.path));
    } else if noted.mtime != 0 && picture.mtime != noted.mtime {
        return (Verdict::ChangedSince, vec![format!("{}: noted at {}, now {}", noted.path, noted.mtime, picture.mtime)]);
    }
    if is != noted.hash {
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
    (if found.is_empty() { Verdict::Same } else { Verdict::Different }, found)
}

fn noted(conn: &Connection, kinds: &[Kind]) -> rusqlite::Result<Vec<Noted>> {
    let mut statement = conn.prepare(
        "SELECT i.item_kind, i.item_id, i.hash, i.source, i.source_path, i.ref_mtime, CAST(i.trace AS TEXT), a.mime, a.width, a.height, a.size_bytes \
         FROM item_artwork i LEFT JOIN artwork a ON a.hash = i.hash WHERE i.image_type = 'primary' ORDER BY i.item_kind, i.item_id",
    )?;
    let rows = statement.query_map([], |r| {
        let Some(kind) = Kind::of(&r.get::<_, String>(0)?) else { return Ok(None) };
        let picture = match r.get::<_, Option<String>>(7)? {
            Some(mime) => Some((mime, r.get(8)?, r.get(9)?, r.get(10)?)),
            None => None,
        };
        Ok(Some(Noted { kind, id: r.get(1)?, hash: r.get(2)?, source: r.get(3)?, path: r.get(4)?, mtime: r.get(5)?, trace: r.get(6)?, picture }))
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().flatten().filter(|noted| kinds.contains(&noted.kind)).collect())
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
    let mut counts: BTreeMap<(Kind, String, Verdict), usize> = BTreeMap::new();
    let mut shown: Vec<(Kind, String, Verdict, Vec<String>)> = Vec::new();
    for noted in noted(conn, &kinds).map_err(failed)? {
        let (verdict, why) = match look(conn, &viewer, &options, noted.kind, &noted.id) {
            Ok(None) => (Verdict::Gone, Vec::new()),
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
    let different = shown.iter().filter(|(_, _, verdict, _)| *verdict == Verdict::Different).count() + taken.1.len();
    let code = u8::from(different > 0);
    if as_json {
        let counts: Vec<Value> = counts
            .iter()
            .map(|((kind, source, verdict), n)| json!({ "kind": kind.prefix(), "source": source, "verdict": verdict.text(), "count": n }))
            .collect();
        let shown: Vec<Value> =
            shown.iter().map(|(kind, id, verdict, why)| json!({ "kind": kind.prefix(), "id": id, "verdict": verdict.text(), "why": why })).collect();
        let said = json!({ "counts": counts, "items": shown, "songs": { "found": taken.0, "without": taken.1 }, "different": different });
        return Ok((said.to_string(), code));
    }
    let mut said = String::new();
    for ((kind, source, verdict), n) in &counts {
        said.push_str(&format!("{} {source}: {n} {}\n", kind.prefix(), verdict.text()));
    }
    if songs > 0 {
        said.push_str(&format!("songs not noted: {} with a picture, {} without\n", taken.0, taken.1.len()));
    }
    for verdict in [Verdict::Different, Verdict::ChangedSince] {
        for (kind, id, _, why) in shown.iter().filter(|(_, _, is, _)| *is == verdict).take(list) {
            said.push_str(&format!("\n{} {id}: {}\n  {}\n", kind.prefix(), verdict.text(), why.join("\n  ")));
        }
    }
    for song in taken.1.iter().take(list) {
        said.push_str(&format!("\nmf {song}\n"));
    }
    said.push_str(&format!("\n{different} different"));
    Ok((said, code))
}
