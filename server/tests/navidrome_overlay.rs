//! The frozen Navidrome's `<DataFolder>/resources/mime_types.yaml` overlay (`server/navidrome-overlay/`, owner's
//! decision 7, `docs/scanner.md` §6.1.1): Navidrome reads that file instead of its built-in one, whole, so the overlay
//! must be the built-in file plus `.dff` and nothing else; and the gateway's content types (`entities::content_type`)
//! must be what Navidrome answers with that overlay in place.

use std::collections::BTreeMap;
use std::path::Path;

use sha1::{Digest, Sha1};
use sonus_server::library::entities::content_type;

/// The fork's `resources/mime_types.yaml` as git stores it (`git rev-parse HEAD:resources/mime_types.yaml` in the
/// `navidrome` checkout, branch `creeperux`, 0.64.2-sonus.10): checked when that checkout is beside this one and on
/// that branch (CI has no such checkout).
const FORK_BLOB: &str = "18a2c22b5a4911b281f6cd14592a42bc126adaab";
/// The same file with trailing spaces cut and a final newline (the overlay's copy of it): SHA-1, checked on every
/// run against the overlay with its own header and its two `.dff` lines taken out, so CI holds the overlay to the
/// fork's exact text, comments and order included, without the fork's checkout.
const FORK_NORMALIZED_SHA1: &str = "e9a84cc69a587b2b9dd620a1635d75cc8c2121c0";

fn sha1_hex(bytes: &[u8]) -> String {
    Sha1::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Trailing spaces cut, LF line ends, one final newline.
fn normalized(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches(['\r', ' ', '\t'])).collect();
    format!("{}\n", lines.join("\n").trim_end_matches('\n'))
}

/// The frozen Navidrome's own `resources/mime_types.yaml` (0.64.2, unchanged since upstream #5998), vendored so the
/// check always runs; re-checked against the fork's file when its checkout is beside this one.
const FROZEN_TYPES: &[(&str, &str)] = &[
    (".mp3", "audio/mpeg"),
    (".ogg", "audio/ogg"),
    (".oga", "audio/ogg"),
    (".opus", "audio/ogg"),
    (".aac", "audio/aac"),
    (".alac", "audio/mp4"),
    (".m4a", "audio/mp4"),
    (".m4b", "audio/mp4"),
    (".flac", "audio/flac"),
    (".wav", "audio/x-wav"),
    (".wma", "audio/x-ms-wma"),
    (".ape", "audio/x-monkeys-audio"),
    (".mpc", "audio/x-musepack"),
    (".shn", "audio/x-shn"),
    (".aif", "audio/x-aiff"),
    (".aiff", "audio/x-aiff"),
    (".m3u", "audio/x-mpegurl"),
    (".pls", "audio/x-scpls"),
    (".dsf", "audio/x-dsf"),
    (".wv", "audio/x-wavpack"),
    (".wvp", "audio/x-wavpack"),
    (".tak", "audio/tak"),
    (".mka", "audio/x-matroska"),
    (".gif", "image/gif"),
    (".jpg", "image/jpeg"),
    (".jpeg", "image/jpeg"),
    (".webp", "image/webp"),
    (".png", "image/png"),
    (".bmp", "image/bmp"),
    (".jxl", "image/jxl"),
    (".heic", "image/heic"),
    (".heif", "image/heif"),
];
const FROZEN_LOSSLESS: &[&str] = &[".flac", ".alac", ".ape", ".shn", ".dsf", ".wv", ".wvp", ".tak", ".wav"];

/// The two sections of a `mime_types.yaml` as Navidrome's file writes them: `types:` with `  .ext: type` lines,
/// `lossless:` with `  - .ext` lines. Anything else (a line this reader does not know) fails the test, so the overlay
/// stays in the plain shape Go's `yaml.v3` reads the same way.
fn sections(text: &str) -> (BTreeMap<String, String>, Vec<String>) {
    let mut types = BTreeMap::new();
    let mut lossless = Vec::new();
    let mut section = "";
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim_end();
        let content = line.trim_start();
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        if !line.starts_with(' ') {
            section = match content {
                "types:" => "types",
                "lossless:" => "lossless",
                other => panic!("line {}: an unknown section {other:?}", n + 1),
            };
            continue;
        }
        // every entry exactly as Navidrome's file indents it: yaml.v3 would refuse a stray indentation (fatal at start)
        assert!(line.starts_with("  ") && !line[2..].starts_with(' '), "line {}: indented by two spaces, as Navidrome's file: {raw:?}", n + 1);
        match section {
            "types" => {
                let (ext, mime) = content.split_once(':').unwrap_or_else(|| panic!("line {}: not `.ext: type`", n + 1));
                let (ext, mime) = (ext.trim(), mime.trim());
                assert!(ext.starts_with('.') && ext.len() > 1 && !mime.is_empty() && !mime.contains(' '), "line {}: {content:?}", n + 1);
                assert!(types.insert(ext.to_string(), mime.to_string()).is_none(), "line {}: {ext} twice", n + 1);
            }
            "lossless" => {
                let ext = content.strip_prefix("- ").unwrap_or_else(|| panic!("line {}: not `- .ext`", n + 1)).trim();
                assert!(ext.starts_with('.') && ext.len() > 1, "line {}: {content:?}", n + 1);
                lossless.push(ext.to_string());
            }
            _ => panic!("line {}: outside a section", n + 1),
        }
    }
    (types, lossless)
}

fn overlay() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("navidrome-overlay/resources/mime_types.yaml");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn the_overlay_is_the_frozen_file_plus_dff_and_nothing_else() {
    let (types, lossless) = sections(&overlay());
    let mut want: BTreeMap<String, String> = FROZEN_TYPES.iter().map(|(e, m)| (e.to_string(), m.to_string())).collect();
    want.insert(".dff".into(), "audio/x-dff".into());
    assert_eq!(types, want, "every built-in line, plus .dff: Navidrome reads the overlay instead of its own file");
    let mut want_lossless: Vec<String> = FROZEN_LOSSLESS.iter().map(|e| e.to_string()).collect();
    want_lossless.push(".dff".into());
    let mut got = lossless.clone();
    got.sort();
    want_lossless.sort();
    assert_eq!(got, want_lossless, "lossless: the built-in list plus .dff, as .dsf");
}

#[test]
fn the_overlay_is_the_forks_text_plus_two_lines() {
    let text = overlay();
    // the overlay's own header ends at its first blank line; the fork's file starts after it
    let (header, fork_part) = text.split_once("\n\n").expect("a header, a blank line, then the fork's file");
    assert!(header.lines().all(|l| l.starts_with('#')), "the header is comments only");
    let added = ["  .dff: audio/x-dff", "  - .dff"];
    assert_eq!(fork_part.lines().filter(|l| added.contains(l)).count(), 2, "each added line once");
    let without: Vec<&str> = fork_part.lines().filter(|l| !added.contains(l)).collect();
    assert_eq!(sha1_hex(normalized(&without.join("\n")).as_bytes()), FORK_NORMALIZED_SHA1, "the fork's file, line for line");
}

#[test]
fn the_gateway_answers_every_overlay_type_as_navidrome_does() {
    let (types, _) = sections(&overlay());
    for (ext, mime) in &types {
        let suffix = ext.trim_start_matches('.');
        assert_eq!(content_type(suffix), Some(mime.as_str()), "{ext}");
        assert_eq!(content_type(&suffix.to_ascii_uppercase()), Some(mime.as_str()), "{ext}, upper case");
    }
    assert_eq!(content_type("dff"), Some("audio/x-dff"));
    // and nothing the overlay leaves out: Navidrome would not import such a song, or would ask the system's tables
    for suffix in ["tta", "mp2", "mpga", "m4p", "m4r", "aifc", "spx", "caf", "ac3", "dts", "mp4", "ncm", "cue", "iso", "txt"] {
        assert!(!types.contains_key(&format!(".{suffix}")), "{suffix} is not meant to be in the overlay");
        assert_eq!(content_type(suffix), None, "{suffix}: not in the overlay, so not answered here");
    }
}

#[test]
fn the_vendored_frozen_file_is_the_forks_own() {
    let yaml = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().map(|a| a.join("navidrome/resources/mime_types.yaml")).find(|p| p.is_file());
    let Some(yaml) = yaml else {
        eprintln!("NOTE: navidrome/resources/mime_types.yaml is not beside this checkout; the vendored list was not re-checked against it");
        return;
    };
    // only the fork's own branch is the frozen Navidrome: a checkout on another branch says nothing about it
    let checkout = yaml.parent().and_then(Path::parent).expect("navidrome/resources/mime_types.yaml");
    let head = std::fs::read_to_string(checkout.join(".git/HEAD")).unwrap_or_default();
    if head.trim() != "ref: refs/heads/creeperux" {
        eprintln!("NOTE: {} is not on the fork's branch creeperux ({:?}); the pins were not re-checked against it", checkout.display(), head.trim());
        return;
    }
    let raw = std::fs::read_to_string(&yaml).unwrap();
    let lf = raw.replace("\r\n", "\n"); // a Windows checkout may hold it with CRLF; git stores LF
    let blob = sha1_hex(&[format!("blob {}\0", lf.len()).as_bytes(), lf.as_bytes()].concat());
    assert_eq!(
        blob,
        FORK_BLOB,
        "{}: differs from the pinned fork blob (local edits, or the fork's file changed): if the fork changed, update the overlay and these pins",
        yaml.display()
    );
    assert_eq!(sha1_hex(normalized(&raw).as_bytes()), FORK_NORMALIZED_SHA1);
    let (types, lossless) = sections(&raw);
    let want: BTreeMap<String, String> = FROZEN_TYPES.iter().map(|(e, m)| (e.to_string(), m.to_string())).collect();
    assert_eq!(types, want, "{}", yaml.display());
    assert_eq!(lossless, FROZEN_LOSSLESS.iter().map(|e| e.to_string()).collect::<Vec<_>>(), "{}", yaml.display());
    assert!(!types.contains_key(".dff"), "the fork itself does not read .dff: only the overlay adds it");
}
