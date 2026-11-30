//! Ported from Navidrome's Go gold-standard test suites (GPL-3.0), © the Navidrome authors:
//! - `model/metadata/metadata_test.go`
//! - `model/metadata/persistent_ids_test.go`
//! - `model/metadata/map_mediafile_test.go`
//! - `model/metadata/map_participants_test.go`
//! - plus `model/mediafile.go:ToAlbum()` album aggregation checks.

use std::collections::BTreeMap;

use serde_json::Value;
use sonus_server::scanner::album::to_album;
use sonus_server::scanner::config::{FolderIdStyle, ScannerConfig};
use sonus_server::scanner::mappings::TagMappings;
use sonus_server::scanner::metadata::{
    FileMeta, MediaFile, Metadata, UNKNOWN_ALBUM, UNKNOWN_ARTIST, VARIOUS_ARTISTS, VARIOUS_ARTISTS_MBZ_ID, artist_id, folder_id, legacy_album_id,
    legacy_track_id, new_pair, various_artists_id,
};
use sonus_server::scanner::tags::{AudioProperties, ExtractedInfo, RawTags};

fn raw(pairs: &[(&str, &[&str])]) -> RawTags {
    let mut map = BTreeMap::new();
    for (k, vs) in pairs {
        map.insert((*k).to_string(), vs.iter().map(|s| (*s).to_string()).collect());
    }
    map
}

fn make_md(path: &str, tags: RawTags, ap: AudioProperties, has_pic: bool, cfg: &ScannerConfig) -> Metadata {
    let info = ExtractedInfo { tags, audio_properties: ap, has_picture: has_pic, warnings: Vec::new() };
    let mappings = TagMappings::from_config(cfg);
    Metadata::new(path, &info, FileMeta::default(), &mappings)
}

fn to_mf(tags: RawTags) -> MediaFile {
    let cfg = ScannerConfig::default();
    let mappings = TagMappings::from_config(&cfg);
    let md = make_md("filepath", tags, AudioProperties::default(), false, &cfg);
    md.to_media_file(1, "folderID", &cfg, &mappings)
}

fn to_mf_with_cfg(tags: RawTags, cfg: &ScannerConfig) -> MediaFile {
    let mappings = TagMappings::from_config(cfg);
    let md = make_md("filepath", tags, AudioProperties::default(), false, cfg);
    md.to_media_file(1, "folderID", cfg, &mappings)
}

// ============================================================================
// 1. Port of model/metadata/metadata_test.go
// ============================================================================

#[test]
fn metadata_new_properties() {
    let cfg = ScannerConfig::default();
    let tags = raw(&[
        ("©ART", &["First Artist", "Second Artist"]),
        ("----:com.apple.iTunes:CATALOGNUMBER", &["1234"]),
        ("tbpm", &["120.6"]),
        ("WM/IsCompilation", &["1"]),
    ]);
    let ap = AudioProperties { duration_ms: 180_000, bit_rate: 320, ..Default::default() };
    let md = make_md("dir/test.mp3", tags, ap, true, &cfg);

    assert_eq!(md.file_path(), "dir/test.mp3");
    assert_eq!(md.suffix(), "mp3");
    assert_eq!(md.length_secs(), 180.0);
    assert_eq!(md.strings("artist"), &["First Artist", "Second Artist"]);
    assert_eq!(md.string("artist"), "First Artist");
    assert_eq!(md.int_val("catalognumber"), 1234);
    assert_eq!(md.float_val("bpm", 0.0), 120.6);
    assert!(md.bool_val("compilation"));
    assert_eq!(md.all_tags().0.len(), 4);
}

#[test]
fn metadata_clean_tags() {
    let cfg = ScannerConfig::default();
    let tags = raw(&[
        ("TPE1", &["Artist Name", "Artist Name", ""]),
        ("©ART", &["Second Artist"]),
        ("CatalogNumber", &[""]),
        ("Album", &["Album Name", "", "Album Name"]),
        ("Date", &["2022-10-02 12:15:01"]),
        ("Year", &["2022", "2022", ""]),
        ("Genre", &["Pop", "", "Pop", "Rock"]),
        ("Track", &["1/10", "1/10", ""]),
        ("UNKNOWN_TAG", &["value"]),
    ]);
    let md = make_md("test.mp3", tags, AudioProperties::default(), false, &cfg);

    assert!(!md.all_tags().0.contains_key("unknown_tag"));
    assert_eq!(md.strings("artist"), &["Artist Name", "Second Artist"]);
    assert_eq!(md.strings("album"), &["Album Name"]);
    assert_eq!(md.strings("recordingdate"), &["2022-10-02"]);
    assert_eq!(md.strings("releasedate"), &["2022"]);
    assert_eq!(md.strings("genre"), &["Pop", "Rock"]);
    assert_eq!(md.strings("track"), &["1/10"]);
    assert_eq!(md.all_tags().0.len(), 6);
}

#[test]
fn metadata_truncates_long_strings_safely() {
    let cfg = ScannerConfig::default();
    let title_2048 = "a".repeat(2048);
    let comment_8192 = "a".repeat(8192);
    let lyrics_2m = "a".repeat(2_000_000);
    let mut tags = BTreeMap::new();
    tags.insert("Title".into(), vec![title_2048]);
    tags.insert("Comment".into(), vec![comment_8192]);
    tags.insert("lyrics:xxx".into(), vec![lyrics_2m]);
    let md = make_md("test.mp3", tags, AudioProperties::default(), false, &cfg);

    assert_eq!(md.string("title").len(), 1024);
    assert_eq!(md.string("comment").len(), 4096);
    let pairs = md.pairs("lyrics");
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0].0, "xxx");
    // 1048576 - len("xxx") - len("\u{200B}") = 1048576 - 3 - 3 = 1048570
    assert_eq!(pairs[0].1.len(), 1_048_570);

    // Multi-byte UTF-8 boundary truncation
    let mut cjk = BTreeMap::new();
    cjk.insert("Title".into(), vec!["日".repeat(2048)]);
    let md2 = make_md("test.mp3", cjk, AudioProperties::default(), false, &cfg);
    assert!(md2.string("title").len() <= 1024);
    assert_eq!(md2.string("title").len() % 3, 0);
}

#[test]
fn metadata_normalizes_uuids() {
    let cfg = ScannerConfig::default();
    let expected = "f81d4fae-7dec-11d0-a765-00a0c91e6bf6";
    for (input, want) in [
        ("f81d4fae-7dec-11d0-a765-00a0c91e6bf6", expected),
        ("F81D4FAE-7DEC-11D0-A765-00A0C91E6BF6", expected),
        ("{f81d4fae-7dec-11d0-a765-00a0c91e6bf6}", expected),
        ("urn:uuid:f81d4fae-7dec-11d0-a765-00a0c91e6bf6", expected),
        ("\"f81d4fae-7dec-11d0-a765-00a0c91e6bf6\"", expected),
        ("f81d4fae7dec11d0a76500a0c91e6bf6", expected),
        ("the beatles", ""),
    ] {
        let md = make_md("t.mp3", raw(&[("musicbrainz_artistid", &[input])]), AudioProperties::default(), false, &cfg);
        assert_eq!(md.string("musicbrainz_artistid"), want, "input={input}");
    }
}

#[test]
fn metadata_splits_genre_and_multi_frame_mood() {
    let cfg = ScannerConfig::default();
    let md1 = make_md("t.mp3", raw(&[("Genre", &["Rock/Pop;;Punk"])]), AudioProperties::default(), false, &cfg);
    assert_eq!(md1.strings("genre"), &["Rock", "Pop", "Punk"]);

    // Navidrome issue #5065: multiple frames mapping to mood
    let md2 = make_md("t.mp3", raw(&[("mood", &["Love, Emotional, Ballad", "Love; Emotional; Ballad"])]), AudioProperties::default(), false, &cfg);
    assert_eq!(md2.strings("mood"), &["Love", "Emotional", "Ballad"]);
}

#[test]
fn metadata_date_parsing_table() {
    let cfg = ScannerConfig::default();
    for (input, want_year, want_date) in [
        ("1985", 1985, "1985"),
        ("2002-01", 2002, "2002-01"),
        ("1969.06", 1969, "1969"),
        ("1980.07.25", 1980, "1980"),
        ("2004-00-00", 2004, "2004"),
        ("2016-12-31", 2016, "2016-12-31"),
        ("2016-12-31 12:15", 2016, "2016-12-31"),
        ("2013-May-12", 2013, "2013"),
        ("May 12, 2016", 2016, "2016"),
        ("01/10/1990", 1990, "1990"),
        ("invalid", 0, ""),
    ] {
        let md = make_md("t.mp3", raw(&[("date", &[input])]), AudioProperties::default(), false, &cfg);
        let got = md.string("recordingdate");
        assert_eq!(got, want_date, "date input={input}");
        assert_eq!(sonus_server::scanner::metadata::date_year(got), want_year, "year input={input}");
    }
}

#[test]
fn metadata_num_and_total_table() {
    let cfg = ScannerConfig::default();
    for (num, total, want_num, want_total) in [
        ("2", "", 2, 0),
        ("2", "10", 2, 10),
        ("2/10", "", 2, 10),
        ("", "", 0, 0),
        ("A", "", 0, 0),
        ("4294967295", "4294967296", 0, 0),
        ("2/4294967295", "", 2, 0),
        ("2147483647", "", 2_147_483_647, 0),
        ("-1", "-2", 0, 0),
    ] {
        let md = make_md("t.mp3", raw(&[("Track", &[num]), ("TrackTotal", &[total])]), AudioProperties::default(), false, &cfg);
        assert_eq!(md.num_and_total("track"), (want_num, want_total), "num={num} total={total}");
    }
}

#[test]
fn metadata_performers_id3_and_vorbis() {
    let cfg = ScannerConfig::default();
    let md_id3 = make_md(
        "t.mp3",
        raw(&[
            ("PERFORMER:GUITAR", &["Guitarist 1", "Guitarist 2"]),
            ("PERFORMER:BACKGROUND VOCALS", &["Backing Singer"]),
            ("PERFORMER:PERFORMER", &["Wonderlove", "Lovewonder"]),
        ]),
        AudioProperties::default(),
        false,
        &cfg,
    );
    let mut got_id3: Vec<String> = md_id3.strings("performer").to_vec();
    got_id3.sort();
    let mut want_id3 = vec![
        new_pair("guitar", "Guitarist 1"),
        new_pair("guitar", "Guitarist 2"),
        new_pair("background vocals", "Backing Singer"),
        new_pair("", "Wonderlove"),
        new_pair("", "Lovewonder"),
    ];
    want_id3.sort();
    assert_eq!(got_id3, want_id3);

    let md_vorbis = make_md(
        "t.flac",
        raw(&[(
            "PERFORMER",
            &[
                "John Adams (Rhodes piano)",
                "Vincent Henry (alto saxophone, baritone saxophone and tenor saxophone)",
                "Salaam Remi (drums (drum set) and organ)",
                "Amy Winehouse (guitar)",
                "Amy Winehouse (vocals)",
                "Wonderlove",
            ],
        )]),
        AudioProperties::default(),
        false,
        &cfg,
    );
    assert_eq!(
        md_vorbis.strings("performer"),
        &[
            new_pair("rhodes piano", "John Adams"),
            new_pair("alto saxophone, baritone saxophone and tenor saxophone", "Vincent Henry"),
            new_pair("drums (drum set) and organ", "Salaam Remi"),
            new_pair("guitar", "Amy Winehouse"),
            new_pair("vocals", "Amy Winehouse"),
            new_pair("", "Wonderlove"),
        ]
    );
}

#[test]
fn metadata_lyrics_and_replaygain() {
    let cfg = ScannerConfig::default();
    let md = make_md("t.mp3", raw(&[("LYRICS:POR", &["Letras"]), ("LYRICS:ENG", &["Lyrics"])]), AudioProperties::default(), false, &cfg);
    let mut got = md.strings("lyrics").to_vec();
    got.sort();
    assert_eq!(got, vec![new_pair("eng", "Lyrics"), new_pair("por", "Letras")]);

    let md_paren = make_md("t.flac", raw(&[("LYRICS", &["(line one)\nline two\nline three"])]), AudioProperties::default(), false, &cfg);
    assert_eq!(md_paren.strings("lyrics"), &[new_pair("xxx", "(line one)\nline two\nline three")]);

    for (val, want) in [("0", Some(0.0)), ("1.2dB", Some(1.2)), ("Infinity", None), ("INVALID VALUE", None), ("NaN", None)] {
        let mf = to_mf(raw(&[("replaygain_track_gain", &[val])]));
        assert_eq!(mf.rg_track_gain, want, "gain={val}");
    }
    for (val, want) in [("0", Some(0.0)), ("1.0", Some(1.0)), ("0.5", Some(0.5)), ("0.7dB", None), ("Infinity", None), ("INVALID VALUE", None)] {
        let mf = to_mf(raw(&[("replaygain_track_peak", &[val])]));
        assert_eq!(mf.rg_track_peak, want, "peak={val}");
    }
}

// ============================================================================
// 2. Port of model/metadata/persistent_ids_test.go
// ============================================================================

fn fake_hash(parts: &[&str]) -> String {
    format!("({})", parts.join(","))
}

#[test]
fn persistent_ids_tag_attributes_and_calculated_fields() {
    let cfg = ScannerConfig { folder_id_style: FolderIdStyle::Unix, ..ScannerConfig::default() };
    let mappings = TagMappings::from_config(&cfg);

    let spec = "musicbrainz_trackid|album,discnumber,tracknumber";
    let empty_md = make_md("f.mp3", RawTags::new(), AudioProperties::default(), false, &cfg);
    let empty_mf = empty_md.to_media_file(1, "f", &cfg, &mappings);
    assert_eq!(empty_md.compute_pid_with_hash(&empty_mf, spec, false, &cfg, fake_hash), "()");

    // With custom tags configured so discnumber/tracknumber exist directly
    let mut custom_cfg = cfg.clone();
    for k in ["discnumber", "tracknumber"] {
        custom_cfg.tags.insert(k.into(), sonus_server::scanner::config::TagOverride { aliases: vec![k.into()], ..Default::default() });
    }
    let m_all = make_md(
        "f.mp3",
        raw(&[
            ("musicbrainz_releasetrackid", &["f81d4fae-7dec-11d0-a765-00a0c91e6bf6"]),
            ("album", &["album name"]),
            ("discnumber", &["1"]),
            ("tracknumber", &["1"]),
        ]),
        AudioProperties::default(),
        false,
        &custom_cfg,
    );
    let mf_all = m_all.to_media_file(1, "f", &custom_cfg, &TagMappings::from_config(&custom_cfg));
    assert_eq!(m_all.compute_pid_with_hash(&mf_all, spec, false, &custom_cfg, fake_hash), "(f81d4fae-7dec-11d0-a765-00a0c91e6bf6)");

    // Fallback when first field absent
    let m_fb = make_md("f.mp3", raw(&[("album", &["album name"]), ("discnumber", &["1"])]), AudioProperties::default(), false, &custom_cfg);
    let mf_fb = m_fb.to_media_file(1, "f", &custom_cfg, &TagMappings::from_config(&custom_cfg));
    assert_eq!(m_fb.compute_pid_with_hash(&mf_fb, spec, false, &custom_cfg, fake_hash), "(album name\\1\\)");

    // Calculated: title, folder, albumid, albumartistid, album
    let md_calc = make_md(
        "/path/to/file.mp3",
        raw(&[
            ("title", &["Title"]),
            ("album", &["Album Name"]),
            ("albumversion", &["deluxe edition"]),
            ("releasedate", &["2021-01-01"]),
            ("albumartist", &["Album Artist"]),
        ]),
        AudioProperties::default(),
        false,
        &cfg,
    );
    let mf_calc = md_calc.to_media_file(42, "f", &cfg, &mappings);
    assert_eq!(md_calc.compute_pid_with_hash(&mf_calc, "title|folder", false, &cfg, fake_hash), "(Title)");
    assert_eq!(md_calc.compute_pid_with_hash(&mf_calc, "folder|title", false, &cfg, fake_hash), "(/path/to)");
    assert_eq!(md_calc.compute_pid_with_hash(&mf_calc, "albumid|title", false, &cfg, fake_hash), "(((album artist)\\album name\\deluxe edition\\2021-01-01))");
    assert_eq!(md_calc.compute_pid_with_hash(&mf_calc, "musicbrainz_albumartistid|albumartistid", false, &cfg, fake_hash), "((album artist))");
    assert_eq!(md_calc.compute_pid_with_hash(&mf_calc, "album|title", false, &cfg, fake_hash), "(album name)");

    // Spaces & mixed case
    assert_eq!(md_calc.compute_pid_with_hash(&mf_calc, "albumartist, Album", false, &cfg, fake_hash), "(Album Artist\\album name)");

    // prependLibId=true & nested albumid
    assert_eq!(md_calc.compute_pid_with_hash(&mf_calc, "album", true, &cfg, fake_hash), "(42\\album name)");
    let mut cfg_nested = cfg.clone();
    cfg_nested.pid_album = "album".into();
    assert_eq!(md_calc.compute_pid_with_hash(&mf_calc, "albumid", true, &cfg_nested, fake_hash), "(42\\(42\\album name))");

    // Recursive albumid (#4920)
    let mut cfg_rec = cfg.clone();
    cfg_rec.pid_album = "albumid,album,albumversion,releasedate".into();
    let rec_spec = cfg_rec.pid_album.clone();
    assert_eq!(md_calc.compute_pid_with_hash(&mf_calc, &rec_spec, false, &cfg_rec, fake_hash), "(\\album name\\deluxe edition\\2021-01-01)");
}

#[test]
fn persistent_ids_legacy_golden_and_option_a_vectors() {
    let cfg = ScannerConfig::default();
    let mappings = TagMappings::from_config(&cfg);
    let md_empty = make_md("/music/a.mp3", RawTags::new(), AudioProperties::default(), false, &cfg);
    let mf1 = md_empty.to_media_file(1, "f", &cfg, &mappings);
    assert_eq!(legacy_track_id(&mf1, false), "6VHl3uR4kss6sUPKA8Cwnk");
    assert_eq!(legacy_track_id(&mf1, true), "6VHl3uR4kss6sUPKA8Cwnk", "lib 1 not prepended");

    let mf2 = md_empty.to_media_file(2, "f", &cfg, &mappings);
    assert_eq!(legacy_track_id(&mf2, true), "4EK5DHQBMeFuDHw6S3iooO");
    assert_eq!(legacy_track_id(&mf2, false), legacy_track_id(&mf1, false));

    assert_eq!(legacy_album_id(&mf1, &md_empty, false, false), "6xBmxSAUFJSQuW7UvwCq8X");
    assert_eq!(legacy_album_id(&mf1, &md_empty, true, false), legacy_album_id(&mf1, &md_empty, false, false));
    assert_ne!(legacy_album_id(&mf2, &md_empty, true, false), legacy_album_id(&mf2, &md_empty, false, false));

    // Option A verified golden IDs from tools/fixtures/.work/golden/navidrome.db
    assert_eq!(artist_id("Aurora Lane"), "1MNu0aqmjGxOZOiezuZPxB");
    assert_eq!(artist_id("Kenji Mori"), "6DKgjA3l1lUwZU5UWmtlID");
    assert_eq!(artist_id(UNKNOWN_ARTIST), "6QiT23Pg8GAJHZop58uMKH");
    assert_eq!(various_artists_id(), "63sqASlAfjbGMuLP4JhnZU");
    assert_eq!(folder_id(1, ".", FolderIdStyle::Unix), "73jnvCiQ3rmpLZirIsn9Zs");
    assert_eq!(folder_id(1, "Kenji Mori/Twin Discs/CD1", FolderIdStyle::Windows), "57K6pCXj7B8BKtcAyPfrSd");
}

// ============================================================================
// 3. Port of model/metadata/map_mediafile_test.go
// ============================================================================

#[test]
fn map_mediafile_dates_lyrics_bpm_bitdepth() {
    // Regular dates
    let mf = to_mf(raw(&[("ORIGINALDATE", &["1978-09-10"]), ("DATE", &["1977-03-04"]), ("RELEASEDATE", &["2002-01-02"])]));
    assert_eq!((mf.year, mf.date.as_str()), (1977, "1977-03-04"));
    assert_eq!((mf.original_year, mf.original_date.as_str()), (1978, "1978-09-10"));
    assert_eq!((mf.release_year, mf.release_date.as_str()), (2002, "2002-01-02"));

    // Year only
    let mf_y = to_mf(raw(&[("ORIGINALYEAR", &["1978"]), ("DATE", &["1977"]), ("RELEASEDATE", &["2002"])]));
    assert_eq!((mf_y.year, mf_y.original_year, mf_y.release_year), (1977, 1978, 2002));

    // Legacy Picard mapping
    let mf_leg = to_mf(raw(&[("DATE", &["2014"]), ("ORIGINALDATE", &["1966"])]));
    assert_eq!((mf_leg.year, mf_leg.original_year, mf_leg.release_year), (1966, 1966, 2014));

    for (rec, orig, rel, want_rel) in [
        ("2020-05-15", "2019-02-10", "2021-01-01", "2021-01-01"),
        ("2020-05-15", "2019-02-10", "", "2020-05-15"),
        ("2018-05-15", "2019-02-10", "2021-01-01", "2021-01-01"),
        ("2020-05-15", "", "2021-01-01", "2021-01-01"),
        ("2020-05-15", "2019-02-10", "2021-01-01", "2021-01-01"),
        ("2020-05-15", "2020-05-15", "", "2020-05-15"),
    ] {
        let m = to_mf(raw(&[("DATE", &[rec]), ("ORIGINALDATE", &[orig]), ("RELEASEDATE", &[rel])]));
        assert_eq!(m.release_date, want_rel);
    }

    // Lyrics JSON
    let mf_lyr = to_mf(raw(&[("LYRICS:XXX", &["Lyrics"]), ("LYRICS:ENG", &["[00:00.00]This is\n[00:02.50]English SYLT\n"])]));
    let parsed: Vec<Value> = serde_json::from_str(&mf_lyr.lyrics).unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0]["lang"], "eng");
    assert_eq!(parsed[0]["synced"], true);
    assert_eq!(parsed[0]["line"][1]["start"], 2500);
    assert_eq!(parsed[0]["line"][1]["value"], "English SYLT");
    assert_eq!(parsed[1]["lang"], "xxx");
    assert_eq!(parsed[1]["synced"], false);

    // BPM
    assert_eq!(to_mf(raw(&[("BPM", &["120.6"])])).bpm, Some(121));
    assert_eq!(to_mf(RawTags::new()).bpm, None);
    assert_eq!(to_mf(raw(&[("BPM", &["0"])])).bpm, None);
    assert_eq!(to_mf(raw(&[("BPM", &["fast"])])).bpm, None);
    assert_eq!(to_mf(raw(&[("BPM", &["4294967295"])])).bpm, None);
    assert_eq!(to_mf(raw(&[("BPM", &["-120"])])).bpm, None);
    assert_eq!(to_mf(raw(&[("BPM", &["2147483647"])])).bpm, Some(2_147_483_647));

    // BitDepth
    let cfg = ScannerConfig::default();
    let mappings = TagMappings::from_config(&cfg);
    let mf24 = make_md("hi.flac", RawTags::new(), AudioProperties { bit_depth: 24, ..Default::default() }, false, &cfg).to_media_file(1, "f", &cfg, &mappings);
    assert_eq!(mf24.bit_depth, Some(24));
    let mf0 = make_md("lo.mp3", RawTags::new(), AudioProperties::default(), false, &cfg).to_media_file(1, "f", &cfg, &mappings);
    assert_eq!(mf0.bit_depth, None);
}

// ============================================================================
// 4. Port of model/metadata/map_participants_test.go
// ============================================================================

#[test]
fn map_participants_artists_and_albumartists() {
    let mbid1 = "11111111-1111-1111-1111-111111111111";
    let mbid2 = "22222222-2222-2222-2222-222222222222";
    let mbid3 = "33333333-3333-3333-3333-333333333333";

    // No artist
    let mf = to_mf(RawTags::new());
    assert_eq!(mf.artist, UNKNOWN_ARTIST);
    assert_eq!(mf.album, UNKNOWN_ALBUM);
    assert_eq!(mf.participants.0["artist"][0].artist.name, UNKNOWN_ARTIST);
    assert_eq!(mf.participants.0["artist"][0].artist.order_artist_name, "[unknown artist]");

    // Single artist split on " feat. " + case-insensitive " FEAT. " + empty split skip
    let mf_feat = to_mf(raw(&[
        ("ARTIST", &["Artist Name feat. Someone Else"]),
        ("ARTISTSORT", &["Name, Artist feat. Else, Someone"]),
        ("MUSICBRAINZ_ARTISTID", &[mbid1]),
    ]));
    assert_eq!(mf_feat.artist, "Artist Name feat. Someone Else");
    assert_eq!(mf_feat.sort_artist_name, "Name, Artist");
    assert_eq!(mf_feat.order_artist_name, "artist name");
    let a = &mf_feat.participants.0["artist"];
    assert_eq!(a.len(), 2);
    assert_eq!((a[0].artist.name.as_str(), a[0].artist.mbz_artist_id.as_str()), ("Artist Name", mbid1));
    assert_eq!((a[1].artist.name.as_str(), a[1].artist.sort_artist_name.as_str(), a[1].artist.mbz_artist_id.as_str()), ("Someone Else", "Else, Someone", ""));

    let mf_ci = to_mf(raw(&[("ARTIST", &["A1 FEAT. A2"])]));
    assert_eq!(mf_ci.participants.0["artist"].len(), 2);
    let mf_empty_part = to_mf(raw(&[("ARTIST", &["John Doe /  / Jane Doe"])]));
    assert_eq!(mf_empty_part.participants.0["artist"].len(), 2);

    // Multi-valued ARTIST joined with " • "
    let mf_multi = to_mf(raw(&[
        ("ARTIST", &["First Artist", "Second Artist"]),
        ("ARTISTSORT", &["Name, First Artist", "Name, Second Artist"]),
        ("MUSICBRAINZ_ARTISTID", &[mbid1, mbid2]),
    ]));
    assert_eq!(mf_multi.artist, "First Artist • Second Artist");
    assert_eq!(mf_multi.album_artist, "First Artist");
    assert_eq!(mf_multi.participants.0["albumartist"].len(), 2);

    // ARTISTS overrides ARTIST for participants, keeps ARTIST for display
    let mf_plural = to_mf(raw(&[
        ("ARTIST", &["First Artist & Second Artist"]),
        ("ARTISTS", &["First Artist", "Second Artist"]),
        ("ARTISTSSORT", &["Name, First Artist", "Name, Second Artist"]),
        ("MUSICBRAINZ_ARTISTID", &[mbid1, mbid2]),
    ]));
    assert_eq!(mf_plural.artist, "First Artist & Second Artist");
    assert_eq!(mf_plural.participants.0["artist"].len(), 2);
    assert_eq!(mf_plural.participants.0["artist"][1].artist.mbz_artist_id, mbid2);

    // Compilation without ALBUMARTIST → Various Artists + MBID
    let mf_comp = to_mf(raw(&[("COMPILATION", &["1"])]));
    assert_eq!(mf_comp.album_artist, VARIOUS_ARTISTS);
    assert_eq!(mf_comp.participants.0["albumartist"][0].artist.mbz_artist_id, VARIOUS_ARTISTS_MBZ_ID);

    // Compilation WITH multi-valued ALBUMARTIST
    let mf_comp2 = to_mf(raw(&[("COMPILATION", &["1"]), ("ALBUMARTIST", &["Album Artist Name 1", "Album Artist Name 2"])]));
    assert_eq!(mf_comp2.album_artist, "Album Artist Name 1 • Album Artist Name 2");

    // MBID sync from artist/albumartist to composer/producer
    let mf_sync = to_mf(raw(&[
        ("ARTIST", &["John Doe", "Jane Doe"]),
        ("MUSICBRAINZ_ARTISTID", &[mbid1, mbid2]),
        ("ALBUMARTIST", &["The Album Artist"]),
        ("MUSICBRAINZ_ALBUMARTISTID", &[mbid3]),
        ("COMPOSER", &["John Doe", "Someone Else", "The Album Artist"]),
        ("PRODUCER", &["Jane Doe", "John Doe"]),
    ]));
    assert_eq!(mf_sync.participants.0["composer"][0].artist.mbz_artist_id, mbid1);
    assert_eq!(mf_sync.participants.0["composer"][1].artist.mbz_artist_id, "");
    assert_eq!(mf_sync.participants.0["composer"][2].artist.mbz_artist_id, mbid3);
    assert_eq!(mf_sync.participants.0["producer"][0].artist.mbz_artist_id, mbid2);
    assert_eq!(mf_sync.participants.0["producer"][1].artist.mbz_artist_id, mbid1);
}

#[test]
fn map_participants_performers_roles_and_split_exceptions() {
    let mbid1 = "f634bf6d-d66a-425d-888a-28ad39392759";
    let mbid2 = "3dfa3c70-d7d3-4b97-b953-c298dd305e12";

    // Performers: title-cased sub-roles, "/" split, MBID order + mismatched counts
    let mf_perf = to_mf(raw(&[
        ("PERFORMER:GUITAR", &["Eric Clapton/B.B. King"]),
        ("PERFORMER:HAMMOND ORGAN", &["Tim Carmon"]),
        ("MUSICBRAINZ_PERFORMERID:GUITAR", &[mbid1, mbid2]),
    ]));
    let p = &mf_perf.participants.0["performer"];
    assert_eq!(p.len(), 3);
    assert!(p.iter().any(|x| x.artist.name == "Eric Clapton" && x.sub_role == "Guitar" && x.artist.mbz_artist_id == mbid1));
    assert!(p.iter().any(|x| x.artist.name == "B.B. King" && x.sub_role == "Guitar" && x.artist.mbz_artist_id == mbid2));
    assert!(p.iter().any(|x| x.artist.name == "Tim Carmon" && x.sub_role == "Hammond Organ" && x.artist.mbz_artist_id.is_empty()));

    // Role multi-value split (#5065 sibling) + dedup
    let mf_role = to_mf(raw(&[("COMPOSER", &["John Doe/Jane Doe", "Someone Else", "John Doe"])]));
    let comps: Vec<&str> = mf_role.participants.0["composer"].iter().map(|p| p.artist.name.as_str()).collect();
    assert_eq!(comps, vec!["John Doe", "Jane Doe", "Someone Else"]);

    // ArtistSplitExceptions across artist, composer, and performer
    let cfg = ScannerConfig { artist_split_exceptions: vec!["Someone feat. Else".into(), "AC/DC".into()], ..ScannerConfig::default() };

    let mf_ex1 = to_mf_with_cfg(raw(&[("ARTIST", &["Artist Name feat. Someone feat. Else"])]), &cfg);
    let names1: Vec<&str> = mf_ex1.participants.0["artist"].iter().map(|p| p.artist.name.as_str()).collect();
    assert_eq!(names1, vec!["Artist Name", "Someone feat. Else"]);

    let mf_ex2 = to_mf_with_cfg(raw(&[("COMPOSER", &["AC/DC/John Doe"])]), &cfg);
    let names2: Vec<&str> = mf_ex2.participants.0["composer"].iter().map(|p| p.artist.name.as_str()).collect();
    assert_eq!(names2, vec!["AC/DC", "John Doe"]);

    let mf_ex3 = to_mf_with_cfg(raw(&[("PERFORMER:GUITAR", &["AC/DC/Brian Johnson"])]), &cfg);
    let names3: Vec<&str> = mf_ex3.participants.0["performer"].iter().map(|p| p.artist.name.as_str()).collect();
    assert_eq!(names3, vec!["AC/DC", "Brian Johnson"]);
}

// ============================================================================
// 5. Album Aggregation (model/mediafile.go:ToAlbum)
// ============================================================================

#[test]
fn album_aggregation_matches_navidrome() {
    let cfg = ScannerConfig::default();
    let mappings = TagMappings::from_config(&cfg);

    let make_track = |path: &str, disc: &str, sub: &str, year: &str, genre: &str, art: bool, rg: &str| {
        let mut t = raw(&[
            ("title", &[path]),
            ("album", &["Double Album"]),
            ("albumartist", &["Band"]),
            ("artist", &["Band"]),
            ("disc", &[disc]),
            ("discsubtitle", &[sub]),
            ("date", &[year]),
            ("genre", &[genre]),
            ("replaygain_album_gain", &[rg]),
        ]);
        if rg.is_empty() {
            t.remove("replaygain_album_gain");
        }
        let md = make_md(path, t, AudioProperties { duration_ms: 100_000, ..Default::default() }, art, &cfg);
        md.to_media_file(1, if disc == "1" { "f1" } else { "f2" }, &cfg, &mappings)
    };

    let tracks = vec![
        make_track("cd2/01.flac", "2", "Night", "2021", "Jazz; Electronic", true, "0.0"),
        make_track("cd1/02.flac", "1", "Day", "2020", "Electronic", true, "0.0"),
        make_track("cd1/01.flac", "1", "Day", "2020", "Electronic", false, "-3.0"),
    ];

    let album = to_album(&tracks, |k| mappings.is_album_level_tag(k)).unwrap();
    assert_eq!(album.song_count, 3);
    assert_eq!(album.min_year, 2020);
    assert_eq!(album.max_year, 2021);
    assert_eq!(album.date, "", "differing dates collapse to empty");
    assert_eq!(album.embed_art_path, "cd1/02.flac", "lowest disc with cover art wins");
    assert_eq!(album.discs.get(&1).map(String::as_str), Some("Day"));
    assert_eq!(album.discs.get(&2).map(String::as_str), Some("Night"));
    assert_eq!(album.tags.values("genre"), &["Electronic", "Jazz"], "sorted by frequency");
    assert_eq!(album.rg_album_gain, Some(0.0), "genuine 0.0 is counted as most frequent");
}
