//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! The pictures inside a song's file, as Navidrome takes them out (`core/artwork/sources.go`, `fromTag`): those TagLib
//! lists (`complexProperties("PICTURE")`), under TagLib's names for their types, and the one Navidrome shows. Which tag
//! counts in which format is what the readers beside this one know; the pictures of FLAC, Ogg and MP4 files are read by
//! `lofty`.
//!
//! A picture over `MAX_TAG_ALLOCATION` (20 MiB, over Navidrome's `MaxImageSize` as it comes) is not read: the file then
//! reads as one whose picture is too large. Navidrome also asks ffmpeg about a file TagLib finds no picture in; songs in
//! the library are asked about their pictures only when the scanner saw one, so that is left out.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use lofty::file::TaggedFileExt;
use lofty::id3::v2::{Frame, Id3v2Tag};
use lofty::picture::{Picture, PictureType};

use super::{ApePictures, MAX_TAG_ALLOCATION, lofty_id3v2, lofty_reader, read_frame, read_trailing_ape_with, read_trailing_id3v1, rebuild_id3v2, walk_id3v2};

/// A picture in a file: TagLib's name for its type, and its bytes. None: it is larger than is read.
#[derive(Debug, PartialEq)]
struct Embedded {
    kind: &'static str,
    data: Option<Vec<u8>>,
}

impl Embedded {
    fn of(picture: &Picture) -> Embedded {
        Embedded { kind: taglib_type(picture.pic_type()), data: Some(picture.data().to_vec()) }
    }
}

/// Why there is no picture to show.
#[derive(Debug, Clone, PartialEq)]
pub enum NoPicture {
    /// The file has none, or an empty one where the one to show would be.
    None,
    /// The one to show is over the limit.
    TooLarge,
    /// The file cannot be read, or not by this server.
    Unreadable(String),
}

/// TagLib's name for a picture's type (`AttachedPictureFrame::typeToString`).
fn taglib_type(kind: PictureType) -> &'static str {
    use PictureType as T;
    match kind {
        T::CoverFront => "Front Cover",
        T::CoverBack => "Back Cover",
        T::Icon => "File Icon",
        T::OtherIcon => "Other File Icon",
        T::Leaflet => "Leaflet Page",
        T::Media => "Media",
        T::LeadArtist => "Lead Artist",
        T::Artist => "Artist",
        T::Conductor => "Conductor",
        T::Band => "Band",
        T::Composer => "Composer",
        T::Lyricist => "Lyricist",
        T::RecordingLocation => "Recording Location",
        T::DuringRecording => "During Recording",
        T::DuringPerformance => "During Performance",
        T::ScreenCapture => "Movie Screen Capture",
        T::BrightFish => "Coloured Fish",
        T::Illustration => "Illustration",
        T::BandLogo => "Band Logo",
        T::PublisherLogo => "Publisher Logo",
        _ => "Other",
    }
}

/// `findBestImageIndex`: a front cover, else anything named front, else anything named cover, else the first.
fn best(kinds: &[&str]) -> usize {
    let lower: Vec<String> = kinds.iter().map(|t| t.to_lowercase()).collect();
    let front_cover = |t: &str| t.find("cover").is_some_and(|c| t[c..].contains("front")) || t.find("front").is_some_and(|f| t[f..].contains("cover"));
    let rules: [&dyn Fn(&str) -> bool; 3] = [&front_cover, &|t| t.contains("front"), &|t| t.contains("cover")];
    rules.iter().find_map(|rule| lower.iter().position(|t| rule(t))).unwrap_or(0)
}

/// The picture Navidrome shows for a song's file, at most `limit` bytes.
pub fn picture(path: &Path, limit: u64) -> Result<Vec<u8>, NoPicture> {
    let mut found = pictures(path).map_err(NoPicture::Unreadable)?;
    if found.is_empty() {
        return Err(NoPicture::None);
    }
    let at = best(&found.iter().map(|picture| picture.kind).collect::<Vec<_>>());
    match found.swap_remove(at).data {
        None => Err(NoPicture::TooLarge),
        Some(data) if data.is_empty() => Err(NoPicture::None),
        Some(data) if data.len() as u64 > limit => Err(NoPicture::TooLarge),
        Some(data) => Ok(data),
    }
}

/// Every picture of a file, in TagLib's order. Err: a file TagLib could read perhaps, and this server cannot.
fn pictures(path: &Path) -> Result<Vec<Embedded>, String> {
    super::init_lofty_limits();
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if matches!(ext.as_str(), "flac" | "ogg" | "oga" | "opus" | "m4a" | "m4b" | "m4p" | "m4r" | "mp4" | "alac") {
        let file = lofty::read_from_path(path).map_err(|e| e.to_string())?;
        let mut found: Vec<Embedded> = file.tags().iter().flat_map(|tag| tag.pictures()).map(Embedded::of).collect();
        if ext.starts_with(['m', 'a']) {
            // TagLib names every MP4 cover a front cover
            found.iter_mut().for_each(|picture| picture.kind = "Front Cover");
        }
        return Ok(found);
    }
    let file = File::open(path).map_err(|e| e.to_string())?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let mut reader = BufReader::new(file);
    match ext.as_str() {
        // TagLib's MPEG file: the first of its tags with a picture
        "mp3" | "mp2" | "mpga" | "aac" => {
            let found = id3v2(&mut reader, 0, len);
            Ok(if found.is_empty() { ape(&mut reader, len) } else { found })
        }
        "wav" | "aif" | "aiff" | "aifc" => {
            let chunk = lofty_reader::riff_id3_chunk(&mut reader, len, ext != "wav");
            Ok(chunk.map(|(body, size)| id3v2(&mut reader, body, body + size)).unwrap_or_default())
        }
        "dsf" => Ok(super::dsf::id3_offset(&mut reader, len)?.map(|at| id3v2(&mut reader, at, len)).unwrap_or_default()),
        "dff" => Ok(super::dff::id3_offset(&mut reader, len)?.map(|at| id3v2(&mut reader, at, len)).unwrap_or_default()),
        "ape" | "wv" | "wvp" | "mpc" => Ok(ape(&mut reader, len)),
        _ => Err(format!("pictures in .{ext} files are not read here")),
    }
}

fn frames(tag: &Id3v2Tag) -> impl Iterator<Item = Embedded> {
    tag.into_iter().filter_map(|frame| if let Frame::Picture(p) = frame { Some(Embedded::of(&p.picture)) } else { None })
}

/// The pictures of the ID3v2 tag at `start`, bounded by `end`: the tag read whole, else picture by picture.
fn id3v2<R: Read + Seek>(reader: &mut R, start: u64, end: u64) -> Vec<Embedded> {
    let mut h = [0u8; 10];
    if end.saturating_sub(start) < 10 || reader.seek(SeekFrom::Start(start)).is_err() || reader.read_exact(&mut h).is_err() {
        return Vec::new();
    }
    if &h[..3] != b"ID3" || h[6..].iter().any(|&b| b >= 0x80) {
        return Vec::new();
    }
    let body = h[6..].iter().fold(0u64, |size, &b| (size << 7) | u64::from(b));
    let total = 10 + body + if h[5] & 0x10 != 0 { 10 } else { 0 };
    if total <= end - start && total <= MAX_TAG_ALLOCATION as u64 {
        let whole = read_frame(reader, start, total);
        let tag = whole.as_deref().and_then(|bytes| {
            // only what TagLib keeps
            let view = super::taglib_view(bytes, &lofty_reader::involved_frames(bytes));
            lofty_id3v2(view.as_deref().unwrap_or(bytes))
        });
        if let Some(tag) = tag {
            return frames(&tag).collect();
        }
    }
    if !(2..=4).contains(&h[3]) || (h[5] & 0x80 != 0 && h[3] < 4) {
        return Vec::new();
    }
    let Some(walked) = walk_id3v2(reader, start, end, &h) else { return Vec::new() };
    let mut found = Vec::new();
    for frame in walked.frames.iter().filter(|frame| frame.picture) {
        let whole = walked.header + frame.size;
        if whole > MAX_TAG_ALLOCATION as u64 - 10 {
            // (its type is not known without reading it: one over the limit is seldom anything but the cover)
            found.push(Embedded { kind: "Front Cover", data: None });
            continue;
        }
        let tag = read_frame(reader, frame.pos, whole).and_then(|bytes| lofty_id3v2(&rebuild_id3v2(h[3], h[4], h[5], &[bytes])));
        found.extend(tag.iter().flat_map(frames));
    }
    found
}

/// `APE::Tag::complexProperties("PICTURE")`: the front cover, then the back cover, each after its file name.
fn ape<R: Read + Seek>(reader: &mut R, len: u64) -> Vec<Embedded> {
    let id3v1 = read_trailing_id3v1(reader, len).is_some();
    let mut items = ApePictures::new();
    read_trailing_ape_with(reader, len, id3v1, Some(&mut items));
    let mut found = Vec::new();
    for (key, kind) in [("COVER ART (FRONT)", "Front Cover"), ("COVER ART (BACK)", "Back Cover")] {
        let Some(mut data) = items.remove(key) else { continue };
        // no file name before a picture that starts as a JPEG or a PNG does
        if !matches!(data.first(), None | Some(0xFF | 0x89)) {
            if let Some(end) = data.iter().position(|&b| b == 0) {
                data.drain(..=end);
            }
        }
        found.push(Embedded { kind, data: Some(data) });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nxyz";

    fn synchsafe(n: usize) -> [u8; 4] {
        [(n >> 21) as u8 & 0x7f, (n >> 14) as u8 & 0x7f, (n >> 7) as u8 & 0x7f, n as u8 & 0x7f]
    }

    /// An ID3v2.4 tag with these frames.
    fn tag(frames: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let body: Vec<u8> = frames.iter().flat_map(|(id, data)| [&id[..], &synchsafe(data.len()), &[0, 0], data].concat()).collect();
        [b"ID3\x04\0\0", &synchsafe(body.len())[..], &body].concat()
    }

    fn apic(kind: u8, data: &[u8]) -> (&'static [u8; 4], Vec<u8>) {
        (b"APIC", [b"\0image/x\0", &[kind][..], b"\0", data].concat())
    }

    fn file(ext: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("sonus-pictures-{}.{ext}", crate::id::random_hex(8).unwrap()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn shown(ext: &str, bytes: &[u8]) -> Result<Vec<u8>, NoPicture> {
        let path = file(ext, bytes);
        let got = picture(&path, 1000);
        std::fs::remove_file(path).unwrap();
        got
    }

    fn chunk(id: &[u8; 4], body: &[u8], big: bool) -> Vec<u8> {
        let size = body.len() as u32;
        let mut out = [&id[..], &if big { size.to_be_bytes() } else { size.to_le_bytes() }, body].concat();
        out.resize(out.len().next_multiple_of(2), 0);
        out
    }

    #[test]
    fn the_picture_of_every_format_with_an_id3_tag() {
        let id3 = tag(&[(b"TIT2", b"\0x".to_vec()), apic(4, PNG), apic(3, JPEG)]);
        let wav = [b"RIFF\0\0\0\0WAVE".to_vec(), chunk(b"data", &[0; 5], false), chunk(b"id3 ", &id3, false)].concat();
        let aiff = [b"FORM\0\0\0\0AIFF".to_vec(), chunk(b"ID3 ", &id3, true)].concat();
        let mut dsf = b"DSD ".to_vec();
        dsf.extend([&28u64.to_le_bytes()[..], &0u64.to_le_bytes(), &100u64.to_le_bytes()].concat());
        dsf.resize(100, 0);
        dsf.extend(&id3);
        let dff_chunk = |id: &[u8; 4], body: &[u8]| [&id[..], &(body.len() as u64).to_be_bytes(), body].concat();
        let prop = dff_chunk(b"PROP", b"SND ");
        let dff = [b"FRM8\0\0\0\0\0\0\0\0DSD ".to_vec(), prop, dff_chunk(b"ID3 ", &id3)].concat();
        let mp3 = [id3.clone(), vec![0; 40]].concat();
        for (ext, bytes) in [("wav", wav), ("aiff", aiff), ("dsf", dsf), ("dff", dff), ("mp3", mp3)] {
            assert_eq!(shown(ext, &bytes).as_deref(), Ok(JPEG), "{ext}: the front cover, not the back one before it");
        }
        assert_eq!(shown("wav", b"RIFF\0\0\0\0WAVE"), Err(NoPicture::None));
        assert!(matches!(shown("dff", b"not one"), Err(NoPicture::Unreadable(_))));
        assert!(matches!(shown("xyz", JPEG), Err(NoPicture::Unreadable(_))));
    }

    #[test]
    fn a_tag_that_is_refused_whole_still_shows_its_picture() {
        // a relative volume frame cut short: `lofty` refuses the tag
        let id3 = tag(&[(b"RVA2", b"x".to_vec()), apic(3, JPEG)]);
        assert_eq!(shown("mp3", &[id3, vec![0; 40]].concat()).as_deref(), Ok(JPEG));
        assert_eq!(shown("mp3", &[tag(&[apic(3, &[7; 1001])]), vec![0; 40]].concat()), Err(NoPicture::TooLarge));
        assert_eq!(shown("mp3", &[tag(&[(b"TIT2", b"\0x".to_vec())]), vec![0; 40]].concat()), Err(NoPicture::None));
    }

    #[test]
    fn ape_covers_come_after_their_names() {
        let item = |key: &str, flags: u32, value: &[u8]| [&(value.len() as u32).to_le_bytes()[..], &flags.to_le_bytes(), key.as_bytes(), b"\0", value].concat();
        let ape = |items: &[Vec<u8>]| {
            let body = items.concat();
            let mut out = vec![0; 60];
            out.extend(&body);
            out.extend(b"APETAGEX\xd0\x07\0\0");
            out.extend((body.len() as u32 + 32).to_le_bytes());
            out.extend((items.len() as u32).to_le_bytes());
            out.extend([0; 12]);
            out
        };
        let named = [b"cover.jpg\0", JPEG].concat();
        assert_eq!(shown("ape", &ape(&[item("Cover Art (Back)", 2, PNG), item("Cover Art (Front)", 2, &named)])).as_deref(), Ok(JPEG));
        assert_eq!(shown("wv", &ape(&[item("Cover Art (Back)", 2, PNG)])).as_deref(), Ok(PNG), "a picture without a name");
        // behind an MP3's own tag without one
        let mp3 = [tag(&[(b"TIT2", b"\0x".to_vec())]), ape(&[item("Cover Art (Front)", 2, &named)])].concat();
        assert_eq!(shown("mp3", &mp3).as_deref(), Ok(JPEG));
        // the last item of a key counts, whatever it is
        assert_eq!(shown("ape", &ape(&[item("Cover Art (Front)", 2, &named), item("COVER ART (FRONT)", 0, b"text")])), Err(NoPicture::None));
        assert_eq!(shown("ape", &ape(&[item("Title", 0, b"x")])), Err(NoPicture::None));
    }

    #[test]
    fn the_best_picture() {
        assert_eq!(best(&["Other", "Front Cover"]), 1);
        assert_eq!(best(&["Back Cover", "Media"]), 0);
        assert_eq!(best(&["Media", "Back Cover"]), 1, "a cover of any side over something else");
        assert_eq!(best(&["Artist", "Band"]), 0, "no cover: the first");
        assert_eq!(best(&["cover (front)", "Front Cover"]), 0);
    }
}
