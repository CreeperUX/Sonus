//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! Covers: finding the picture of an album, an artist, a playlist or a song (`find.rs`, by the scanner's rows of folders
//! and their images, `folders.rs`), as Navidrome does in the background (`core/artwork`), so that the same item gets the
//! same picture under the same hash. Design: docs/navidrome-retirement.md, 3.1.
//!
//! `getCoverArt` (library/media.rs) shows what was found and noted before, and what is found here where nothing is noted yet;
//! `queue.rs` then asks for it to be looked for in earnest. That is still the work of Navidrome's worker, while Navidrome
//! runs; without it, it is that of `worker.rs`, which works through the queue, asks Deezer for the artists' pictures, keeps
//! what it finds (`store.rs`, `notes.rs`), puts playlists' covers together (`grid.rs`) and clears up. `refresh.rs` is the
//! owner's command to have covers looked for again. `check.rs` and `settle.rs` compare all this with what Navidrome does, on
//! copies of a database.

use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

use image::{ImageFormat, ImageReader};

use crate::config::LibraryOptions;
use crate::scanner::gojson;

pub mod check;
pub mod find;
pub mod folders;
pub mod grid;
pub mod notes;
pub mod queue;
pub mod refresh;
pub mod settle;
pub mod store;
pub mod worker;

/// What a cover is of (`model.Kind`), for the kinds whose picture is noted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Album,
    Artist,
    Playlist,
    Radio,
    Song,
}

impl Kind {
    pub const ALL: [Kind; 5] = [Kind::Album, Kind::Artist, Kind::Playlist, Kind::Radio, Kind::Song];

    /// `item_kind`, and how a cover's id starts.
    pub fn prefix(self) -> &'static str {
        match self {
            Kind::Album => "al",
            Kind::Artist => "ar",
            Kind::Playlist => "pl",
            Kind::Radio => "ra",
            Kind::Song => "mf",
        }
    }

    /// The table its items are in.
    pub fn table(self) -> &'static str {
        match self {
            Kind::Album => "album",
            Kind::Artist => "artist",
            Kind::Playlist => "playlist",
            Kind::Radio => "radio",
            Kind::Song => "media_file",
        }
    }

    pub fn of(prefix: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|kind| kind.prefix() == prefix)
    }
}

/// What became of one place a picture was looked for in (`artwork.Outcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Hit,
    Miss,
    Unreadable,
    Skipped,
    Error,
}

impl Outcome {
    pub fn text(self) -> &'static str {
        match self {
            Outcome::Hit => "hit",
            Outcome::Miss => "miss",
            Outcome::Unreadable => "unreadable",
            Outcome::Skipped => "skipped",
            Outcome::Error => "error",
        }
    }
}

/// One place that was looked in.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub candidate: String,
    pub outcome: Outcome,
    pub detail: String,
}

/// Where a picture was looked for (`artwork.ChainTrace`): noted with the picture's state, for whoever wonders.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Trace(pub Vec<Step>);

/// `maxTraceDetail`: how many characters of a detail are kept.
const MAX_DETAIL: usize = 200;

impl Trace {
    pub fn add(&mut self, candidate: impl Into<String>, outcome: Outcome, detail: impl Into<String>) {
        self.0.push(Step { candidate: candidate.into(), outcome, detail: detail.into() });
    }

    /// As Go stores it (`encodeSteps`): the winner's file is left out where it is the state's own.
    pub fn encode(&self, source_path: &str) -> String {
        let steps = self.0.iter().map(|step| {
            let mut out = format!("{{\"c\":{},\"o\":\"{}\"", gojson::string(&step.candidate), step.outcome.text());
            if !step.detail.is_empty() && !(step.outcome == Outcome::Hit && step.detail == source_path) {
                let long = step.detail.chars().count() > MAX_DETAIL;
                let short: String = step.detail.chars().take(if long { MAX_DETAIL - 3 } else { MAX_DETAIL }).collect();
                out.push_str(&format!(",\"d\":{}", gojson::string(&(short + if long { "..." } else { "" }))));
            }
            out + "}"
        });
        format!("[{}]", steps.collect::<Vec<_>>().join(","))
    }
}

/// `maxImageBytes`: `MaxImageSize`, at least `MaxImageUploadSize` (what was uploaded can be read), and the default of 20 MB
/// when neither says anything.
pub fn max_image_bytes(options: &LibraryOptions) -> u64 {
    let size = |text: &str| crate::library::transcoder::parse_bytes(text).unwrap_or(0);
    match size(&options.max_image_size).max(size(&options.max_image_upload_size)) {
        0 => 20_000_000,
        size => size,
    }
}

/// `ConfigFingerprint`: the settings covers are found by, in Navidrome's order, as one value (`artworkEpoch` is 1).
pub fn settings_fingerprint(values: [&str; 6]) -> String {
    hash(format!("{}|1", values.join("|")).as_bytes())
}

/// `hashImage`: what a picture is known by.
pub fn hash(bytes: &[u8]) -> String {
    format!("{:016x}", xxhash_rust::xxh3::xxh3_64(bytes))
}

/// A picture's kind and size, as the `artwork` table has them.
#[derive(Debug, Clone, PartialEq)]
pub struct Described {
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
}

/// `maxImagePixels`.
const MAX_PIXELS: u64 = 64 << 20;

/// What Go's decoders say of a picture, from its header (`decodeArtwork`). Ok(None): a kind of picture they do not know.
/// Err: one of theirs that is broken, or too large to be shown.
///
/// Go decodes the whole picture here, for its blurred placeholder and main colour, which no Sonus client shows; so one that
/// is broken further on is taken here and not there.
pub fn describe(bytes: &[u8]) -> Result<Option<Described>, String> {
    let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    let mime = match reader.format() {
        Some(ImageFormat::Jpeg) => "image/jpeg",
        Some(ImageFormat::Png) => "image/png",
        Some(ImageFormat::Gif) => "image/gif",
        Some(ImageFormat::WebP) => "image/webp",
        _ => return Ok(None),
    };
    let (width, height) = reader.into_dimensions().map_err(|e| e.to_string())?;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(format!("image dimensions {width}x{height} exceed pixel cap {MAX_PIXELS}"));
    }
    Ok(Some(Described { mime, width, height }))
}

/// A file's bytes. None: it is not there or cannot be read, it is no regular file (a pipe would be waited for), or it has
/// more than `limit`, whatever size it says it has.
pub fn read_file(path: &Path, limit: u64) -> Option<Vec<u8>> {
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path).ok()?.take(limit.saturating_add(1)).read_to_end(&mut bytes).ok()?;
    Some(bytes).filter(|bytes| bytes.len() as u64 <= limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trace_is_stored_as_go_stores_it() {
        let mut trace = Trace::default();
        assert_eq!(trace.encode(""), "[]");
        trace.add("cover.*", Outcome::Miss, "");
        trace.add("folder.*", Outcome::Skipped, "no images in <album> folder");
        trace.add("embedded", Outcome::Hit, "/music/a.mp3");
        trace.add("external:deezer", Outcome::Error, "é".repeat(201));
        let first = r#"[{"c":"cover.*","o":"miss"},{"c":"folder.*","o":"skipped","d":"no images in \u003calbum\u003e folder"},{"c":"embedded","o":"hit"}"#;
        let last = format!(r#",{{"c":"external:deezer","o":"error","d":"{}..."}}]"#, "é".repeat(197));
        assert_eq!(trace.encode("/music/a.mp3"), format!("{first}{last}"));
        assert!(trace.encode("/music/b.mp3").contains(r#""o":"hit","d":"/music/a.mp3""#));
    }

    #[test]
    fn a_picture_is_known_by_its_bytes_and_described_by_its_header() {
        assert_eq!(hash(b""), "2d06800538d394c2");
        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(3, 2).write_to(&mut Cursor::new(&mut png), ImageFormat::Png).unwrap();
        assert_eq!(describe(&png), Ok(Some(Described { mime: "image/png", width: 3, height: 2 })));
        assert_eq!(describe(b"BM not one Go knows"), Ok(None));
        assert_eq!(describe(b""), Ok(None));
        assert!(describe(&png[..20]).is_err());
        // a small file that says it is huge
        let mut huge = png.clone();
        huge[16..24].copy_from_slice(&[0, 1, 0, 0, 0, 1, 0, 0]);
        assert!(describe(&huge).is_err());
    }
}
