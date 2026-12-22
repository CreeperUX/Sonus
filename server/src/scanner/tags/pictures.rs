//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! The picture inside a song's file, as Navidrome takes it out (`core/artwork/sources.go`, `fromTag`): of those TagLib lists
//! (`complexProperties("PICTURE")`), under TagLib's names for their types, the one Navidrome shows. Which tag counts in
//! which format is what the readers beside this one know.
//!
//! A picture over `MAX_TAG_ALLOCATION` (20 MiB, over Navidrome's `MaxImageSize` as it comes) is not read: it is there and
//! too large. Two things Navidrome does are left out: pictures in WMA files, and asking ffmpeg about a file TagLib finds no
//! picture in (songs of the library are asked about theirs only when the scanner saw one; a disc's first song always).

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use lofty::error::{ErrorKind, LoftyError};
use lofty::file::AudioFile;
use lofty::id3::v2::{Frame, Id3v2Tag};
use lofty::mp4::Mp4File;
use lofty::ogg::{OggPictureStorage, OpusFile, SpeexFile, VorbisFile};
use lofty::picture::{Picture, PictureType};

use super::{
    ApePictures, MAX_TAG_ALLOCATION, default_parse_options, lofty_id3v2, lofty_reader, read_frame, read_trailing_ape_with, read_trailing_id3v1, rebuild_id3v2,
    taglib_props, walk_id3v2,
};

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

/// `picTypeRegexes`: how early a type is taken. A front cover, else anything named front, else anything named cover, else any.
fn rank(kind: &str) -> u8 {
    let t = kind.to_lowercase();
    let front_cover = t.find("cover").is_some_and(|c| t[c..].contains("front")) || t.find("front").is_some_and(|f| t[f..].contains("cover"));
    match () {
        _ if front_cover => 0,
        _ if t.contains("front") => 1,
        _ if t.contains("cover") => 2,
        _ => 3,
    }
}

/// The best picture so far (`findBestImageIndex`: the first of the earliest type). Its bytes; None: it is larger than is
/// read.
#[derive(Debug, Default)]
struct Best(Option<(u8, Option<Vec<u8>>)>);

impl Best {
    fn offer(&mut self, kind: &str, data: impl FnOnce() -> Option<Vec<u8>>) {
        let rank = rank(kind);
        if self.0.as_ref().is_none_or(|(best, _)| rank < *best) {
            self.0 = Some((rank, data()));
        }
    }

    fn offer_frames(&mut self, tag: &Id3v2Tag) {
        self.offer_all(tag.into_iter().filter_map(|frame| if let Frame::Picture(p) = frame { Some(&p.picture) } else { None }));
    }

    fn offer_all<'a>(&mut self, pictures: impl Iterator<Item = &'a Picture>) {
        pictures.for_each(|picture| self.offer(taglib_type(picture.pic_type()), || Some(picture.data().to_vec())));
    }
}

/// The picture Navidrome shows for a song's file, at most `limit` bytes.
pub fn picture(path: &Path, limit: u64) -> Result<Vec<u8>, NoPicture> {
    match best(path)?.0 {
        None => Err(NoPicture::None),
        Some((_, None)) => Err(NoPicture::TooLarge),
        Some((_, Some(data))) if data.is_empty() => Err(NoPicture::None),
        Some((_, Some(data))) if data.len() as u64 > limit => Err(NoPicture::TooLarge),
        Some((_, Some(data))) => Ok(data),
    }
}

/// What `lofty` says of a file it refuses: a picture (or another part) over the limit, or something it cannot read.
fn refused(e: LoftyError) -> NoPicture {
    if matches!(e.kind(), ErrorKind::TooMuchData) { NoPicture::TooLarge } else { NoPicture::Unreadable(e.to_string()) }
}

fn best(path: &Path) -> Result<Best, NoPicture> {
    super::init_lofty_limits();
    let unreadable = |e: std::io::Error| NoPicture::Unreadable(e.to_string());
    let meta = std::fs::metadata(path).map_err(unreadable)?;
    if !meta.is_file() {
        return Err(NoPicture::Unreadable("not a file".into()));
    }
    let len = meta.len();
    let mut reader = BufReader::new(File::open(path).map_err(unreadable)?);
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let mut found = Best::default();
    match ext.as_str() {
        // TagLib's MPEG file: the first of its tags with a picture
        "mp3" | "mp2" | "mpga" | "aac" => {
            let at = if ext == "aac" { Some(0) } else { taglib_props::mpeg_id3v2_offset(&mut reader, len) };
            if let Some(at) = at {
                id3v2(&mut reader, at, len, &mut found);
            }
            if found.0.is_none() {
                ape(&mut reader, len, &mut found);
            }
        }
        // its PICTURE blocks and nothing else (measured: lofty_reader::parse_flac)
        "flac" => found.offer_all(lofty_reader::flac_file(&mut reader, len).map_err(refused)?.pictures().iter().map(|(picture, _)| picture)),
        "ogg" | "oga" | "opus" | "spx" => ogg(&mut reader, len, &mut found).map_err(refused)?,
        "m4a" | "m4b" | "m4p" | "m4r" | "mp4" | "alac" => {
            let file = Mp4File::read_from(&mut reader, default_parse_options()).map_err(refused)?;
            // TagLib names every MP4 cover a front cover: the first
            if let Some(picture) = file.ilst().and_then(|ilst| ilst.pictures()?.next()) {
                found.offer("Front Cover", || Some(picture.data().to_vec()));
            }
        }
        "wav" | "aif" | "aiff" | "aifc" => {
            if let Some((body, size)) = lofty_reader::riff_id3_chunk(&mut reader, len, ext != "wav") {
                id3v2(&mut reader, body, body + size, &mut found);
            }
        }
        "dsf" | "dff" => {
            let at = if ext == "dsf" { super::dsf::id3_offset(&mut reader, len) } else { super::dff::id3_offset(&mut reader, len) };
            if let Some(at) = at.map_err(NoPicture::Unreadable)? {
                id3v2(&mut reader, at, len, &mut found);
            }
        }
        "ape" | "wv" | "wvp" | "mpc" => ape(&mut reader, len, &mut found),
        _ => return Err(NoPicture::Unreadable(format!("pictures in .{ext} files are not read here"))),
    }
    Ok(found)
}

/// An Ogg file by what its first page says it holds, whatever its name; it may be a plain FLAC, too (as the scanner's
/// reader goes by the content where the name is wrong).
fn ogg<R: Read + Seek>(reader: &mut R, len: u64, found: &mut Best) -> Result<(), LoftyError> {
    let mut head = Vec::new();
    reader.by_ref().take(64).read_to_end(&mut head)?;
    reader.seek(SeekFrom::Start(0))?;
    let holds = head.get(26).map(|segments| 27 + usize::from(*segments)).and_then(|at| head.get(at..at + 8)).unwrap_or_default();
    let options = default_parse_options();
    match holds {
        _ if head.starts_with(b"fLaC") => found.offer_all(lofty_reader::flac_file(reader, len)?.pictures().iter().map(|(picture, _)| picture)),
        b"OpusHead" => found.offer_all(OpusFile::read_from(reader, options)?.vorbis_comments().pictures().iter().map(|(picture, _)| picture)),
        b"Speex   " => found.offer_all(SpeexFile::read_from(reader, options)?.vorbis_comments().pictures().iter().map(|(picture, _)| picture)),
        _ => found.offer_all(VorbisFile::read_from(reader, options)?.vorbis_comments().pictures().iter().map(|(picture, _)| picture)),
    }
    Ok(())
}

/// The pictures of the ID3v2 tag at `start`, bounded by `end`: the tag read whole, else picture by picture.
fn id3v2<R: Read + Seek>(reader: &mut R, start: u64, end: u64, found: &mut Best) {
    let mut h = [0u8; 10];
    if end.saturating_sub(start) < 10 || reader.seek(SeekFrom::Start(start)).is_err() || reader.read_exact(&mut h).is_err() {
        return;
    }
    if &h[..3] != b"ID3" || h[6..].iter().any(|&b| b >= 0x80) {
        return;
    }
    let body = h[6..].iter().fold(0u64, |size, &b| (size << 7) | u64::from(b));
    let total = 10 + body + if h[5] & 0x10 != 0 { 10 } else { 0 };
    if total <= end - start && total <= MAX_TAG_ALLOCATION as u64 {
        if let Some(whole) = read_frame(reader, start, total) {
            // only what TagLib keeps
            let view = super::taglib_view(&whole, &lofty_reader::involved_frames(&whole));
            if let Some(tag) = lofty_id3v2(view.as_deref().unwrap_or(&whole)) {
                return found.offer_frames(&tag);
            }
        }
    }
    if !(2..=4).contains(&h[3]) || (h[5] & 0x80 != 0 && h[3] < 4) {
        return;
    }
    let Some(walked) = walk_id3v2(reader, start, end, &h) else { return };
    for frame in walked.frames.iter().filter(|frame| frame.picture) {
        let whole = walked.header + frame.size;
        if whole > MAX_TAG_ALLOCATION as u64 - 10 {
            let start = read_frame(reader, frame.pos + walked.header, frame.size.min(256)).unwrap_or_default();
            found.offer(type_of(&start, h[3]), || None);
        } else if let Some(bytes) = read_frame(reader, frame.pos, whole) {
            if let Some(tag) = lofty_id3v2(&rebuild_id3v2(h[3], h[4], h[5], &[bytes])) {
                found.offer_frames(&tag);
            }
        }
    }
}

/// The type of a picture frame that is not read, from its first bytes: after its encoding and its kind of file.
fn type_of(start: &[u8], version: u8) -> &'static str {
    let at = if version == 2 { Some(4) } else { start.get(1..).and_then(|rest| rest.iter().position(|&b| b == 0)).map(|end| end + 2) };
    at.and_then(|at| start.get(at)).map_or("Other", |&kind| taglib_type(PictureType::from_u8(kind)))
}

/// `APE::Tag::complexProperties("PICTURE")`: the front cover, then the back cover, each after its file name.
fn ape<R: Read + Seek>(reader: &mut R, len: u64, found: &mut Best) {
    let id3v1 = read_trailing_id3v1(reader, len).is_some();
    let mut items = ApePictures::new();
    read_trailing_ape_with(reader, len, id3v1, Some(&mut items));
    for (key, kind) in [("COVER ART (FRONT)", "Front Cover"), ("COVER ART (BACK)", "Back Cover")] {
        let Some(data) = items.remove(key) else { continue };
        found.offer(kind, || {
            let mut data = data?;
            // no file name before a picture that starts as a JPEG or a PNG does
            if !matches!(data.first(), None | Some(0xFF | 0x89)) {
                if let Some(end) = data.iter().position(|&b| b == 0) {
                    data.drain(..=end);
                }
            }
            Some(data)
        });
    }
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
        let best = |kinds: &[&'static str]| {
            let mut best = Best::default();
            kinds.iter().for_each(|kind| best.offer(kind, || Some(kind.as_bytes().to_vec())));
            String::from_utf8(best.0.unwrap().1.unwrap()).unwrap()
        };
        assert_eq!(best(&["Other", "Front Cover", "cover (front)"]), "Front Cover", "the first of a type");
        assert_eq!(best(&["Back Cover", "Media"]), "Back Cover");
        assert_eq!(best(&["Media", "Back Cover"]), "Back Cover", "a cover of any side over something else");
        assert_eq!(best(&["Back Cover", "the front"]), "the front");
        assert_eq!(best(&["Artist", "Band"]), "Artist", "no cover: the first");
    }

    #[test]
    fn a_tag_behind_padding_or_junk_and_one_that_is_too_large() {
        let id3 = tag(&[apic(3, JPEG)]);
        // (two frames of 128 kbit/s at 48 kHz, so that the sound's start is known)
        let mut frame = vec![0u8; 384];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x94, 0xc0]);
        let sound = [frame.clone(), frame.clone(), frame].concat();
        for junk in [vec![0; 5000], b"junk ID junk".to_vec()] {
            assert_eq!(shown("mp3", &[junk, id3.clone(), sound.clone()].concat()).as_deref(), Ok(JPEG));
        }
        assert_eq!(shown("mp3", &[sound, id3].concat()), Err(NoPicture::None), "a tag behind the sound is none");
        // a picture over the limit is there, and is not taken for none
        let items = |size: usize| {
            let body = [&(size as u32).to_le_bytes()[..], &2u32.to_le_bytes(), b"Cover Art (Front)\0", &vec![1; size]].concat();
            let end = [&b"APETAGEX"[..], &2000u32.to_le_bytes(), &(body.len() as u32 + 32).to_le_bytes(), &1u32.to_le_bytes(), &[0; 12]].concat();
            [b"MAC ".to_vec(), vec![0; 200], body, end].concat()
        };
        assert_eq!(shown("ape", &items(MAX_TAG_ALLOCATION + 1)), Err(NoPicture::TooLarge));
        assert_eq!(shown("ape", &items(3)).as_deref(), Ok(&[1, 1, 1][..]));
        assert_eq!(type_of(b"\0image/jpeg\0\x04x", 4), "Back Cover");
        assert_eq!(type_of(b"\0JPG\x03x", 2), "Front Cover");
        assert_eq!(type_of(b"\0image/jpeg", 3), "Other");
        assert_eq!(type_of(b"", 3), "Other");
    }
}
