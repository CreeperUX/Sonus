//! Ported from Navidrome (GPL-3.0), © the Navidrome authors; the HTTP part follows Go's `net/http` (`ServeContent`,
//! BSD-3-Clause, © The Go Authors).
//!
//! `stream` of a song's file as it is (`server/subsonic/stream.go`, `core/stream/media_streamer.go`,
//! `core/stream/legacy_client.go`): what Navidrome calls a "raw" stream, served as Go's `http.ServeContent` serves a
//! file: ranges, `HEAD`, and the `If-…` conditions, with the song's `updated_at` as the file's time. A stream
//! Navidrome would transcode (a format asked for, a bit rate below the song's, a player with a transcoding or a lower
//! bit rate set) is decided as Navidrome decides it (transcode.rs) and run by ffmpeg (transcoder.rs); once in the
//! transcoding cache it is a file like the song's own.
//!
//! The file's path is never the client's: the client names a song by its id, the song's row (as the user may read it)
//! gives its path inside its library's folder, and a path that would leave that folder is not opened here.
//!
//! Without Navidrome a file that cannot be opened is "data not found" (Go's own error would name its path), several ranges
//! get the whole file, and transcodings run with the built-in commands only.

use std::io::{Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, Utc};
use hyper::StatusCode;
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use rusqlite::OptionalExtension;
use rusqlite::types::Value;

use crate::gotime;
use crate::renditions::{self, Quality, Tier};
use crate::subsonic::respond::{GENERIC, MISSING_PARAMETER};

use super::browse::{int_or, string};
use super::query::{self, Cond, ListOptions, QueryError, Song};
use super::{NOT_FOUND, Reply, Scope, entities, transcode, transcoder};

/// What is sent: a status, headers beside Navidrome's usual ones, and a body.
pub struct Media {
    pub status: StatusCode,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub body: MediaBody,
}

pub enum MediaBody {
    /// No body (a `HEAD`, 304, 412).
    Empty,
    /// A body known whole: Go's `http.Error` text, a short transcode.
    Text(Vec<u8>),
    /// `length` bytes of the open file from `start` on.
    File { file: std::fs::File, start: u64, length: u64 },
    /// A running transcode's output.
    Transcode(tokio::sync::mpsc::Receiver<transcoder::Chunk>),
    /// The first bytes of a running transcode, held, then the rest of it.
    Held(Vec<u8>, tokio::sync::mpsc::Receiver<transcoder::Chunk>),
}

/// `stream`: the song's file as it is, a pre-generated rendition (when `sonusQuality` is given), transcoded, or
/// Navidrome's to answer. Requests without `sonusQuality` take the exact unchanged path.
pub fn stream(scope: &Scope) -> Result<Reply, QueryError> {
    let params = scope.params;
    let id = match string(params, "id") {
        Ok(Some(id)) => id,
        Ok(None) => return Ok(Reply::error(MISSING_PARAMETER, "missing parameter: 'id'")),
        Err(reply) => return Ok(reply),
    };
    let quality = match string(params, "sonusQuality") {
        Ok(Some(raw)) => match Quality::parse(raw) {
            Some(q) => Some(q),
            None => return Ok(Reply::error(GENERIC, format!("invalid parameter 'sonusQuality': '{raw}'"))),
        },
        Ok(None) => None,
        Err(reply) => return Ok(reply),
    };
    let max_bit_rate = int_or(params, "maxBitRate", 0);
    let format = match string(params, "format") {
        Ok(format) => format.unwrap_or(""),
        Err(reply) => return Ok(reply),
    };
    let offset = int_or(params, "timeOffset", 0);
    let list = ListOptions { filter: Some(Cond::eq("media_file.id", Value::Text(id.to_string()))), ..ListOptions::default() };
    let songs = query::songs(scope.conn, scope.viewer, scope.options, &list)?;
    let Some(song) = songs.first() else { return Ok(Reply::error(NOT_FOUND, "data not found")) };
    if let Some(left) = scope.leave_if(scope.player.is_none(), "no player: Navidrome's") {
        return Ok(left);
    }

    if let Some(quality) = quality {
        return stream_with_quality(song, quality, format, max_bit_rate, offset, scope);
    }

    let forced = match players_transcoding(scope)? {
        Ok(forced) => forced,
        Err(left) => return Ok(left),
    };
    let find = |format: &str| stored_transcoding(scope, format);
    let cx = transcode::Context {
        player_max_bit_rate: scope.player.map_or(0, |player| player.max_bit_rate),
        player_transcoding: forced.as_ref(),
        default_downsampling_format: &scope.options.default_downsampling_format,
        find: &find,
    };
    let request = transcode::resolve_request(song, format, max_bit_rate, &cx);
    if request.is_raw() {
        // the file as it is: from the R2 mirror, for a client that asked and may be sent there, when the mirror has
        // this very version of it
        if let Some(link) = original_link(scope, song) {
            return Ok(Reply::Redirect { link, headers: Vec::new() });
        }
        return Ok(serve_raw(song, scope, Vec::new(), None, false));
    }
    Ok(transcoded(song, &request, offset, scope, &find, Vec::new(), None, false, None))
}

/// Whether the request carries a validator of this server's. R2 has its own ETags and Last-Modified dates: a request with
/// Sonus's stays here (in particular, never let a resumed Range splice a previous representation onto a regenerated
/// file). An `If-Range` with one of R2's is a browser going on with what it was sent to: R2 is the one to compare it.
fn has_validators(scope: &Scope) -> bool {
    scope.headers.get(header::IF_RANGE).is_some_and(|tag| !tag.to_str().is_ok_and(is_the_buckets))
        || [header::IF_MATCH, header::IF_NONE_MATCH, header::IF_MODIFIED_SINCE, header::IF_UNMODIFIED_SINCE].iter().any(|name| scope.headers.contains_key(name))
}

/// An ETag as R2 makes them: an MD5, with the number of parts after it for an object sent in parts. Sonus's never look so.
fn is_the_buckets(tag: &str) -> bool {
    let Some(tag) = tag.strip_prefix('"').and_then(|tag| tag.strip_suffix('"')) else { return false };
    let (sum, parts) = tag.split_once('-').unwrap_or((tag, "1"));
    sum.len() == 32 && sum.bytes().all(|b| b.is_ascii_hexdigit()) && !parts.is_empty() && parts.bytes().all(|b| b.is_ascii_digit())
}

/// Whether a FLAC asked for losslessly is its original rather than its rendition. The two hold the same samples in other
/// bytes. Away from home it is the original, which is in the bucket already; also when it comes from here (not up yet,
/// the bucket down), for a client that goes on reading under the same address must find the same file. One that began the
/// song with either goes on with that, wherever it is by now and whether it still asks for the mirror: Android stops
/// asking once it plays bytes of this server's, and given the other file it would load the song anew, over and over.
fn gives_the_original(scope: &Scope, song: &Song, original: &str) -> bool {
    if !crate::mirror::plays_as_lossless(&song.suffix, song.bit_depth) {
        return false;
    }
    let Some(begun) = scope.headers.get(header::IF_RANGE).and_then(|tag| tag.to_str().ok()) else { return scope.away };
    let is_the_renditions = || {
        let version = crate::mirror::s3::Stamp::of(&file_of(song)).ok()?.version();
        let (row, path) = scope.renditions?.ready_file(&song.id, &version, Tier::Lossless)?;
        Some(rendition_etag(&version, row.tier, &path, row.file_size) == begun)
    };
    begun == original || (scope.away && is_the_renditions() != Some(true))
}

/// A presigned link to a ready playback copy, for a client that may be sent to the mirror.
fn copy_link(scope: &Scope, row: &renditions::ledger::Row, path: &Path) -> Option<String> {
    let mirror = scope.mirror.filter(|_| scope.redirect && matches!(scope.http_method, "GET" | "HEAD"))?;
    if has_validators(scope) {
        return None;
    }
    let (key, stamp) = crate::mirror::current_copy(scope.conn, row, path)?;
    mirror.link(&key, Some(stamp.size), scope.http_method)
}

/// Computes a stable version identifier for a song's current on-disk file (used for strong ETags).
fn source_version(song: &Song) -> String {
    if inside_library(&song.path) {
        if let Ok(stamp) = crate::mirror::s3::Stamp::of(&file_of(song)) {
            return stamp.version();
        }
    }
    format!("{:x}", song.size)
}

/// Strong HTTP ETag (`"<version>-<kind>"`) distinguishing original, transcoded, and rendition files on the same URL.
fn strong_etag(version: &str, kind: &str) -> String {
    format!("\"{version}-{kind}\"")
}

/// Strong HTTP ETag for a ready rendition, combining source version, tier, and the rendition file's own stamp so
/// regenerated renditions for the same source version never reuse a stale ETag.
fn rendition_etag(source_ver: &str, tier: Tier, path: &Path, fallback_size: u64) -> String {
    let rend_ver = crate::mirror::s3::Stamp::of(path).map(|s| s.version()).unwrap_or_else(|_| format!("{fallback_size:x}"));
    format!("\"{source_ver}-{}-{rend_ver}\"", tier.as_str())
}

/// Strong HTTP ETag for a live transcode, hashing all transcode parameters, `timeOffset` and what it is transcoded
/// from, so different formats, bit rates, seek offsets or sources never share an ETag. The same request can be
/// transcoded from the original or from a ready rendition (a DSD source: from the DSF, or from the filtered FLAC),
/// which gives different bytes; under one ETag a client's `If-Range` retry would splice them (review 4 §2.1).
/// `rendition`: the rendition file it is made from, if any. The bytes themselves are the same on every run
/// (`transcoded` runs ffmpeg bit-exact for these).
fn transcode_etag(source_ver: &str, request: &transcode::Request, offset: i64, rendition: Option<&Path>, song: &Song) -> String {
    let from = match rendition {
        Some(path) => crate::mirror::s3::Stamp::of(path).map(|s| format!("r{}", s.version())).unwrap_or_else(|_| "r?".into()),
        None => "o".into(),
    };
    let mut spec = format!("{}|{}|{}|{}|{}|{}|{from}", request.format, request.bit_rate, request.sample_rate, request.bit_depth, request.channels, offset);
    if surround_opus(song, request) {
        // other bytes than the plain `-ac 2` of the same request: the limited float downmix
        spec.push_str("|surround");
    }
    let hash = &crate::mirror::sigv4::sha256_hex(spec.as_bytes())[..12];
    format!("\"{source_ver}-tx-{hash}\"")
}

/// Whether a `sonusQuality` transcode is an Opus downmix of a source with more than two channels, made with
/// [`transcode::surround_downmix`]: it then has an ETag and a cache entry of its own.
fn surround_opus(song: &Song, request: &transcode::Request) -> bool {
    request.format == "opus" && song.channels > 2
}

/// Builds a non-raw transcode `Request` for a `sonusQuality` request with `timeOffset > 0` when `resolve_request`
/// would otherwise direct-play from byte 0 (ignoring `timeOffset`).
fn offset_transcode_request(
    song: &Song,
    explicit_format: bool,
    format: &str,
    max_bit_rate: i64,
    lookup_tier: Option<Tier>,
    lossless_src: bool,
    ready_source: Option<&crate::renditions::ledger::Row>,
) -> transcode::Request {
    let channels = ready_source.map(|r| i64::from(r.channels)).filter(|&c| c > 0).unwrap_or(song.channels).max(0);
    let sample_rate = ready_source.map(|r| i64::from(r.sample_rate)).filter(|&s| s > 0).unwrap_or(song.sample_rate).max(0);
    let bit_depth = ready_source.map(|r| i64::from(r.bit_depth)).filter(|&b| b > 0).or(song.bit_depth).unwrap_or(0).max(0);

    let req_fmt = if explicit_format {
        match format.to_ascii_lowercase().as_str() {
            "mp3" => "mp3",
            "opus" => "opus",
            "aac" => "aac",
            "flac" if lossless_src => "flac",
            _ => "opus",
        }
    } else if lookup_tier.and_then(Tier::target_bitrate_kbps).is_some() {
        "opus"
    } else if lossless_src {
        if ready_source.is_none() && renditions::is_dsd_source(&song.suffix, &song.codec) { "opus" } else { "flac" }
    } else {
        "opus"
    };

    let tier_cap = lookup_tier.and_then(Tier::target_bitrate_kbps).map(i64::from).unwrap_or(0);
    match req_fmt {
        "flac" => transcode::Request { format: "flac".into(), bit_rate: 0, sample_rate, bit_depth: if bit_depth >= 16 { bit_depth } else { 16 }, channels },
        "mp3" => {
            let mut br = if max_bit_rate > 0 {
                max_bit_rate
            } else if tier_cap > 0 {
                tier_cap
            } else if song.bit_rate > 0 {
                song.bit_rate.min(320)
            } else {
                192
            };
            if tier_cap > 0 {
                br = br.min(tier_cap);
            }
            transcode::Request {
                format: "mp3".into(),
                bit_rate: br,
                sample_rate: if sample_rate > 48_000 { 48_000 } else { sample_rate },
                bit_depth: 0,
                channels: if channels > 2 { 2 } else { channels },
            }
        }
        "aac" => {
            let mut br = if max_bit_rate > 0 {
                max_bit_rate
            } else if tier_cap > 0 {
                tier_cap
            } else if song.bit_rate > 0 {
                song.bit_rate.min(256)
            } else {
                256
            };
            if tier_cap > 0 {
                br = br.min(tier_cap);
            }
            transcode::Request {
                format: "aac".into(),
                bit_rate: br,
                sample_rate: if sample_rate > 96_000 { 96_000 } else { sample_rate },
                bit_depth: 0,
                channels,
            }
        }
        _ => {
            let default_br = if tier_cap > 0 {
                tier_cap
            } else if lossless_src {
                256
            } else if song.bit_rate > 0 {
                song.bit_rate.clamp(96, 256)
            } else {
                160
            };
            let br = if max_bit_rate > 0 { max_bit_rate.min(default_br) } else { default_br };
            let mut request = transcode::Request { format: "opus".into(), bit_rate: br, sample_rate: 48_000, bit_depth: 0, channels };
            transcode::stereo_opus(&mut request);
            request
        }
    }
}

/// Serves a `stream` request that carries `sonusQuality=...` (`docs/protocol/renditions.md`).
fn stream_with_quality(song: &Song, quality: Quality, format: &str, max_bit_rate: i64, offset: i64, scope: &Scope) -> Result<Reply, QueryError> {
    let has_origin = scope.headers.get(header::ORIGIN).is_some_and(|v| !v.is_empty());
    let source_headers = || {
        let fmt = song.suffix.to_ascii_lowercase();
        let sr = (song.sample_rate > 0).then_some(song.sample_rate as u32);
        let bd = song.bit_depth.filter(|&b| b > 0).map(|b| b as u8);
        let br = (song.bit_rate > 0).then_some(song.bit_rate as u32);
        quality_headers("original", &fmt, sr, bd, br, has_origin)
    };
    let explicit_format = !format.is_empty() && !format.eq_ignore_ascii_case("raw");
    let version = source_version(song);
    let orig_etag = strong_etag(&version, "original");
    let want_offset_transcode = offset > 0 && scope.transcoder.available();
    let mut ready_source: Option<(crate::renditions::ledger::Row, PathBuf)> = None;

    let lookup_tier = match quality {
        Quality::Original => {
            if explicit_format {
                // Client explicitly requested a fallback transcode format alongside sonusQuality=original.
                let find = |f: &str| stored_transcoding(scope, f);
                let cx = transcode::Context {
                    player_max_bit_rate: 0,
                    player_transcoding: None,
                    default_downsampling_format: &scope.options.default_downsampling_format,
                    find: &find,
                };
                let request = transcode::resolve_request_for_quality(song, format, max_bit_rate, &cx);
                if !request.is_raw() {
                    let extra = quality_headers(
                        "transcode",
                        &request.format,
                        (request.sample_rate > 0).then_some(request.sample_rate as u32),
                        (request.bit_depth > 0).then_some(request.bit_depth as u8),
                        (request.bit_rate > 0).then_some(request.bit_rate as u32),
                        has_origin,
                    );
                    let etag = transcode_etag(&version, &request, offset, None, song);
                    return Ok(transcoded(song, &request, offset, scope, &find, extra, Some(&etag), true, None));
                }
            }
            if want_offset_transcode {
                // Honor timeOffset > 0 via live transcode instead of serving byte 0 (review3 1.2).
                None
            } else {
                if let Some(link) = original_link(scope, song) {
                    return Ok(Reply::Redirect { link, headers: source_headers() });
                }
                return Ok(serve_raw(song, scope, source_headers(), Some(&orig_etag), true));
            }
        }
        Quality::Tier(tier) => {
            let lossless_src = renditions::is_lossless_song(&song.suffix, &song.codec, song.bit_depth, song.bit_rate, &song.probe_data);
            let unplayable_lossy = !lossless_src && renditions::is_unplayable_lossy_source(&song.suffix, &song.codec);
            // Playable lossy original (e.g. MP3, AAC, Ogg, Opus) asked at lossless or veryHigh: serve original
            // directly unless the client explicitly asked for a different transcode format or a non-zero timeOffset.
            if !lossless_src && !unplayable_lossy && matches!(tier, Tier::Lossless | Tier::VeryHigh) {
                if !want_offset_transcode && !(explicit_format && !format.eq_ignore_ascii_case(&song.suffix)) {
                    if let Some(link) = original_link(scope, song) {
                        return Ok(Reply::Redirect { link, headers: source_headers() });
                    }
                    return Ok(serve_raw(song, scope, source_headers(), Some(&orig_etag), true));
                }
                // Client explicitly requested transcoding to another format or timeOffset > 0; fall through.
                None
            } else if tier == Tier::Lossless
                && offset <= 0
                && (!explicit_format || format.eq_ignore_ascii_case(&song.suffix))
                && lossless_src
                && gives_the_original(scope, song, &orig_etag)
            {
                if let Some(link) = original_link(scope, song) {
                    return Ok(Reply::Redirect { link, headers: source_headers() });
                }
                return Ok(serve_raw(song, scope, source_headers(), Some(&orig_etag), true));
            } else {
                // Unplayable lossy originals (WMA/MPC) have no lossless/veryHigh rendition; serve `high` Opus instead.
                let target_tier = if unplayable_lossy && matches!(tier, Tier::Lossless | Tier::VeryHigh) { Tier::High } else { tier };
                if let Some(renditions) = scope.renditions {
                    if inside_library(&song.path) {
                        if let Ok(stamp) = crate::mirror::s3::Stamp::of(&file_of(song)) {
                            let ver = stamp.version();
                            if let Some((row, path)) = renditions.ready_file(&song.id, &ver, target_tier) {
                                if !want_offset_transcode {
                                    let br = renditions::api::rendition_bitrate_kbps(row.tier, row.file_size, row.total_samples, row.sample_rate);
                                    let extra = quality_headers(
                                        row.tier.as_str(),
                                        &row.format,
                                        (row.sample_rate > 0).then_some(row.sample_rate),
                                        (row.bit_depth > 0).then_some(row.bit_depth),
                                        (br > 0).then_some(br),
                                        has_origin,
                                    );
                                    // (never a seek's)
                                    if offset == 0 {
                                        if let Some(link) = copy_link(scope, &row, &path) {
                                            return Ok(Reply::Redirect { link, headers: extra });
                                        }
                                    }
                                    if let Ok(file) = std::fs::File::open(&path) {
                                        let stored = song_time(song).ok().flatten();
                                        let duration = if song.duration > 0.0 {
                                            song.duration
                                        } else if row.sample_rate > 0 {
                                            row.total_samples as f64 / row.sample_rate as f64
                                        } else {
                                            0.0
                                        };
                                        let etag = rendition_etag(&ver, row.tier, &path, row.file_size);
                                        return Ok(serve_file(file, target_tier.content_type(), duration, stored, scope, extra, Some(&etag), true));
                                    }
                                } else if target_tier == Tier::Lossless {
                                    // Seeking a ready lossless rendition with timeOffset > 0: transcode from the
                                    // clean seekable FLAC rendition (preserving DSD FIR filtering) at `-ss offset`.
                                    ready_source = Some((row, path));
                                } else if renditions::is_dsd_source(&song.suffix, &song.codec) {
                                    ready_source = renditions.ready_file(&song.id, &ver, Tier::Lossless);
                                }
                            } else if scope.http_method != "HEAD" {
                                // Requested rendition is not ready yet: bump this song to the front of the background queue
                                // (skip HEAD probes so metadata checks never amplify worker wakeups).
                                renditions.prioritize(&song.id);
                            }
                        }
                    }
                }
                Some(target_tier)
            }
        }
    };

    // Requested rendition is not ready (or playback library disabled, or timeOffset > 0): honour client
    // format=/maxBitRate=, and for pending lossy tiers, unplayable sources, or non-zero timeOffset transcode
    // on-the-fly instead of sending raw/unplayable files or resetting playback to 0:00.
    let forced = match players_transcoding(scope)? {
        Ok(forced) => forced,
        Err(left) => return Ok(left),
    };
    let find = |format: &str| stored_transcoding(scope, format);
    let cx = transcode::Context {
        player_max_bit_rate: scope.player.map_or(0, |player| player.max_bit_rate),
        player_transcoding: forced.as_ref(),
        default_downsampling_format: &scope.options.default_downsampling_format,
        find: &find,
    };

    let lossless_src = renditions::is_lossless_song(&song.suffix, &song.codec, song.bit_depth, song.bit_rate, &song.probe_data);
    let unplayable_lossy = !lossless_src && renditions::is_unplayable_lossy_source(&song.suffix, &song.codec);
    let unplayable_lossless = lossless_src && renditions::is_unplayable_lossless_source(&song.suffix, &song.codec);

    let (eff_format, eff_max_bit_rate) = if explicit_format {
        let cap = match lookup_tier.and_then(Tier::target_bitrate_kbps) {
            Some(tier_kbps) => {
                let tier_kbps = i64::from(tier_kbps);
                if max_bit_rate > 0 { max_bit_rate.min(tier_kbps) } else { tier_kbps }
            }
            None => max_bit_rate,
        };
        (format, cap)
    } else if scope.transcoder.available() {
        if let Some(tier_kbps) = lookup_tier.and_then(Tier::target_bitrate_kbps) {
            let tier_kbps = i64::from(tier_kbps);
            // Avoid re-encoding playable lossy sources that are already at or below the requested tier bitrate
            // unless timeOffset > 0 requires starting at an offset.
            if want_offset_transcode || lossless_src || unplayable_lossy || song.bit_rate <= 0 || song.bit_rate > tier_kbps {
                let cap = if max_bit_rate > 0 { max_bit_rate.min(tier_kbps) } else { tier_kbps };
                ("opus", cap)
            } else {
                (format, max_bit_rate)
            }
        } else if unplayable_lossless {
            // Unplayable lossless source (DSF/APE/WV/TTA/TAK) with no client format= hint: transcode on-the-fly
            // so even a client without format= still gets playable audio while the rendition is pending.
            if renditions::is_dsd_source(&song.suffix, &song.codec) { ("opus", 256) } else { ("flac", 0) }
        } else {
            (format, max_bit_rate)
        }
    } else {
        (format, max_bit_rate)
    };

    let mut request = transcode::resolve_request_for_quality(song, eff_format, eff_max_bit_rate, &cx);
    if want_offset_transcode && request.is_raw() {
        request = offset_transcode_request(song, explicit_format, format, max_bit_rate, lookup_tier, lossless_src, ready_source.as_ref().map(|(r, _)| r));
    }
    if request.is_raw() {
        // A smaller copy that is not ready must not turn into the original from the bucket: it is asked for to save data,
        // and the next request finds it ready.
        if matches!(quality, Quality::Original | Quality::Tier(Tier::Lossless)) {
            if let Some(link) = original_link(scope, song) {
                return Ok(Reply::Redirect { link, headers: source_headers() });
            }
        }
        return Ok(serve_raw(song, scope, source_headers(), Some(&orig_etag), true));
    }
    let extra = quality_headers(
        "transcode",
        &request.format,
        (request.sample_rate > 0).then_some(request.sample_rate as u32),
        (request.bit_depth > 0).then_some(request.bit_depth as u8),
        (request.bit_rate > 0).then_some(request.bit_rate as u32),
        has_origin,
    );
    let rendition = ready_source.as_ref().map(|(_, p)| p.as_path());
    let etag = transcode_etag(&version, &request, offset, rendition, song);
    Ok(transcoded(song, &request, offset, scope, &find, extra, Some(&etag), true, rendition))
}

/// Builds `X-Sonus-*` response headers describing the audio stream delivered for a `sonusQuality` request.
/// Only adds `Access-Control-Expose-Headers` when the request carries an `Origin` header (merged with Navidrome's
/// exposed headers in `library::mod`).
fn quality_headers(
    quality: &str,
    format: &str,
    sample_rate: Option<u32>,
    bit_depth: Option<u8>,
    bit_rate: Option<u32>,
    has_origin: bool,
) -> Vec<(HeaderName, HeaderValue)> {
    let mut out = Vec::with_capacity(6);
    if let Ok(v) = HeaderValue::from_str(quality) {
        out.push((HeaderName::from_static("x-sonus-quality"), v));
    }
    if !format.is_empty() {
        if let Ok(v) = HeaderValue::from_str(format) {
            out.push((HeaderName::from_static("x-sonus-format"), v));
        }
    }
    if let Some(sr) = sample_rate {
        out.push((HeaderName::from_static("x-sonus-sample-rate"), HeaderValue::from(sr)));
    }
    if let Some(bd) = bit_depth {
        out.push((HeaderName::from_static("x-sonus-bit-depth"), HeaderValue::from(u16::from(bd))));
    }
    if let Some(br) = bit_rate {
        out.push((HeaderName::from_static("x-sonus-bit-rate"), HeaderValue::from(br)));
    }
    if has_origin {
        out.push((
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("X-Sonus-Quality, X-Sonus-Format, X-Sonus-Sample-Rate, X-Sonus-Bit-Depth, X-Sonus-Bit-Rate"),
        ));
    }
    out
}

/// `ds.Transcoding(ctx)`: a row by its id or its format.
fn transcoding(conn: &rusqlite::Connection, column: &str, value: &str) -> Result<Option<transcode::Transcoding>, QueryError> {
    let sql = format!("SELECT target_format, coalesce(default_bit_rate, 0), coalesce(command, '') FROM transcoding WHERE {column} = ? LIMIT 1");
    Ok(conn
        .prepare_cached(&sql)?
        .query_row([value], |r| Ok(transcode::Transcoding { target_format: r.get(0)?, default_bit_rate: r.get(1)?, command: r.get(2)? }))
        .optional()?)
}

/// The transcoding the request's player is set to, as Navidrome's middleware loads it. Err: Navidrome's to answer.
fn players_transcoding(scope: &Scope) -> Result<Result<Option<transcode::Transcoding>, Reply>, QueryError> {
    let id = scope.player.map_or("", |player| player.transcoding_id.as_str());
    if id.is_empty() {
        return Ok(Ok(None));
    }
    let found = transcoding(scope.conn, "id", id)?;
    // (without Navidrome one that is not there is none)
    Ok(match scope.leave_if(found.is_none(), "a player whose transcoding is not there") {
        Some(left) => Err(left),
        None => Ok(found),
    })
}

/// `FindByFormat`. Without Navidrome nobody runs a command of the owner's: the format has the built-in one, or none, and is
/// then passed over as Navidrome passes over a format it does not know (the default format, else the file as it is).
fn stored_transcoding(scope: &Scope, format: &str) -> Option<transcode::Transcoding> {
    let mut found = transcoding(scope.conn, "target_format", format).ok().flatten()?;
    if scope.options.alone {
        found.command.clear();
    }
    Some(found)
}

/// Whether a song's stored path stays inside its library's folder: relative, without `..`.
pub fn inside_library(path: &str) -> bool {
    !path.is_empty() && Path::new(path).components().all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
}

/// A presigned link to the song's file in the mirror, for a client that may be sent there: only when the mirror has the
/// file's current version (its size and time now) uploaded. Not with a validator of this server's (`has_validators`).
fn original_link(scope: &Scope, song: &Song) -> Option<String> {
    let mirror = scope.mirror.filter(|_| scope.redirect && !has_validators(scope))?;
    if !inside_library(&song.path) || song.id.is_empty() || !song.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    let stamp = crate::mirror::s3::Stamp::of(&file_of(song)).ok()?;
    mirror.link(&format!("m/{}/{}", song.id, stamp.version()), Some(stamp.size), scope.http_method)
}

/// `mf.AbsolutePath()`.
pub fn file_of(song: &Song) -> PathBuf {
    Path::new(&song.library_path).join(&song.path)
}

/// The song's time as Go has it (none: Go's zero time); Err when it cannot be read as Go reads it.
fn song_time(song: &Song) -> Result<Option<DateTime<Utc>>, ()> {
    match song.updated_at.as_deref() {
        None => Ok(None),
        Some(text) => gotime::parse(text).map(|time| Some(time).filter(|time| !is_go_zero(time))).ok_or(()),
    }
}

/// What is said, without Navidrome, of a song whose file is not there or cannot be read (never where it should be).
fn no_file() -> Reply {
    Reply::error(NOT_FOUND, "data not found")
}

/// What is said, without Navidrome, when ffmpeg gives nothing.
pub(super) const NOT_TRANSCODED: &str = "the song could not be transcoded";

/// A content type for what is none this server knows.
const BYTES: &str = "application/octet-stream";

/// The song's file as `http.ServeContent` serves it, or Navidrome's to answer.
fn serve_raw(song: &Song, scope: &Scope, extra: Vec<(HeaderName, HeaderValue)>, etag: Option<&str>, self_contained: bool) -> Reply {
    if !inside_library(&song.path) {
        return Reply::left("a song whose stored path leaves its library's folder", no_file());
    }
    // Stream.Name() is the title and the suffix: its type comes from the suffix
    let no_suffix = song.suffix.is_empty() || !song.suffix.bytes().all(|b| b.is_ascii_alphanumeric());
    if let Some(left) = scope.leave_if(no_suffix, "a suffix Go would not find the content type by") {
        return left;
    }
    let content_type = entities::content_type(&song.suffix);
    if let Some(left) = scope.leave_if(content_type.is_none(), "a song whose content type Go would take from the operating system's tables") {
        return left;
    }
    let stored = song_time(song);
    if let Some(left) = scope.leave_if(stored.is_err(), "a song's time this server does not read as Go does") {
        return left;
    }
    let file = match std::fs::File::open(file_of(song)) {
        Ok(file) => file,
        Err(_) => return Reply::left("the song's file cannot be opened: Navidrome's error", no_file()),
    };
    serve_file(file, content_type.unwrap_or(BYTES), song.duration, stored.ok().flatten(), scope, extra, etag, self_contained)
}

/// A transcoded stream (`NewStream` past `ResolveRequest`): the finished cache entry as a file, or a transcode to run.
#[allow(clippy::too_many_arguments)]
fn transcoded(
    song: &Song,
    request: &transcode::Request,
    offset: i64,
    scope: &Scope,
    find: &dyn Fn(&str) -> Option<transcode::Transcoding>,
    mut extra: Vec<(HeaderName, HeaderValue)>,
    etag: Option<&str>,
    self_contained: bool,
    source_override: Option<&Path>,
) -> Reply {
    if !transcode::is_default_command(&request.format, &transcode::command_for(&request.format, find)) {
        // (without Navidrome there is none: `stored_transcoding`)
        return Reply::left("a transcoding with a command of its own, which only Navidrome runs", Reply::error(GENERIC, NOT_TRANSCODED));
    }
    if !scope.transcoder.available() {
        return Reply::left("no ffmpeg found: Navidrome's error", Reply::error(GENERIC, format!("{NOT_TRANSCODED}: there is no ffmpeg")));
    }
    let path = match source_override {
        Some(p) => p.to_path_buf(),
        None => {
            if !inside_library(&song.path) {
                return Reply::left("a song whose stored path leaves its library's folder", no_file());
            }
            file_of(song)
        }
    };
    if !path.is_file() {
        return Reply::left("the song's file is not there: Navidrome's error", no_file());
    }
    let content_type = entities::content_type(&request.format);
    if let Some(left) = scope.leave_if(content_type.is_none(), "a format without a content type") {
        return left;
    }
    let content_type = content_type.unwrap_or(BYTES);
    let stored = song_time(song);
    if let Some(left) = scope.leave_if(stored.is_err(), "a song's time this server does not read as Go does") {
        return left;
    }
    let stored = stored.ok().flatten();
    // streamJob.Key(): a new entry once the song's row changes
    let mut key = format!(
        "{}.{}.{}.{}.{}.{}.{}.{}",
        song.id,
        song.updated_at.as_deref().unwrap_or(""),
        request.bit_rate,
        request.sample_rate,
        request.bit_depth,
        request.channels,
        request.format,
        offset
    );
    if source_override.is_some() {
        key.push_str(".r");
    }
    if self_contained {
        // sonusQuality transcodes run bit-exact (below): entries of their own, never handed to an old client
        key.push_str(".x");
        if surround_opus(song, request) {
            // and the surround downmix: other bytes than an earlier server's for the same request
            key.push_str(".s");
        }
    }
    // A sonusQuality stream that starts at timeOffset is never answered from the cache: a cached copy is a file, sent
    // with ranges, and the clients took it for the whole song and seeked it in the wrong timeline (it starts at the
    // offset). They seek such a stream by asking again with another offset, as the protocol says (review 4 §2.1).
    let cacheable = !(self_contained && offset > 0);
    if let Some(cached) = scope.transcoder.cached(&key).filter(|_| cacheable) {
        // a finished transcode is a file: ranges and conditions as for the song's own
        if let Ok(file) = std::fs::File::open(&cached) {
            return serve_file(file, content_type, song.duration, stored, scope, extra, etag, self_contained);
        }
    }
    let Some(input) = transcoder::ffmpeg_input(&path) else {
        return Reply::left("a path ffmpeg cannot be given", Reply::error(GENERIC, NOT_TRANSCODED));
    };
    let Some(mut ffmpeg_args) = transcode::ffmpeg_args(request, &input, offset) else {
        return Reply::left("a format only Navidrome transcodes", Reply::error(GENERIC, NOT_TRANSCODED));
    };
    if self_contained {
        // The same bytes on every run, as the strong ETag promises: otherwise the Ogg muxer draws a random stream
        // serial per run, and a client's Range retry of a live Opus transcode would splice two different streams
        // (review 4 §2.1). Old clients' transcodes stay exactly Navidrome's.
        transcode::make_bitexact(&mut ffmpeg_args);
        if surround_opus(song, request) {
            transcode::surround_downmix(&mut ffmpeg_args);
        }
    }
    let estimate =
        std::str::from_utf8(scope.params.get("estimateContentLength")).map(|v| ["true", "on", "1"].contains(&v.to_lowercase().as_str())).unwrap_or(false);
    if let Some(tag) = etag {
        if let Ok(v) = HeaderValue::from_str(tag) {
            extra.push((header::ETAG, v));
        }
    }
    if self_contained {
        // Evaluate ETag preconditions and answer HEAD directly without spawning ffmpeg on sonusQuality live transcodes
        // (after validating ffmpeg input & format so HEAD never succeeds where GET would fall back to Navidrome).
        let get_or_head = scope.http_method == "GET" || scope.http_method == "HEAD";
        let text = |name: &HeaderName| scope.headers.get(name).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).unwrap_or_default();
        if check_if_match(&text(&header::IF_MATCH), etag) == Check::False {
            return Reply::Media(Media { status: StatusCode::PRECONDITION_FAILED, headers: extra, body: MediaBody::Empty });
        }
        if check_if_none_match(&text(&header::IF_NONE_MATCH), etag) == Check::False {
            let status = if get_or_head { StatusCode::NOT_MODIFIED } else { StatusCode::PRECONDITION_FAILED };
            return Reply::Media(Media { status, headers: extra, body: MediaBody::Empty });
        }
        if scope.http_method == "HEAD" {
            let mut headers = vec![
                (HeaderName::from_static("x-content-duration"), HeaderValue::from_str(&go_float32(song.duration as f32)).expect("digits")),
                (header::ACCEPT_RANGES, HeaderValue::from_static("none")),
                (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
            ];
            headers.extend(extra);
            if estimate {
                headers.push((header::CONTENT_LENGTH, HeaderValue::from(transcode::estimated_length(song.duration, request.bit_rate))));
            }
            return Reply::Media(Media { status: StatusCode::OK, headers, body: MediaBody::Empty });
        }
    }
    // ffmpeg reads no keyboard and opens nothing but files
    let mut args: Vec<String> = ["-nostdin", "-protocol_whitelist", "file"].map(String::from).to_vec();
    args.extend(ffmpeg_args);
    // a stream nobody will read from the cache is not written to it either (nor run to its end once the client has
    // gone): every seek on a live transcode would leave a dead entry pushing useful ones out
    let job = transcoder::Job {
        key: if cacheable { key } else { String::new() },
        args,
        flac_duration: (song.duration as f32 - offset as f32).max(0.0),
        user: scope.viewer.id.clone(),
    };
    Reply::Transcode(Box::new(Pending {
        job,
        content_type,
        duration: go_float32(song.duration as f32),
        length: estimate.then(|| transcode::estimated_length(song.duration, request.bit_rate)),
        head: scope.http_method == "HEAD",
        extra_headers: extra,
    }))
}

/// A transcode to start once the database is let go (mod.rs).
pub struct Pending {
    pub job: transcoder::Job,
    pub content_type: &'static str,
    /// `X-Content-Duration`.
    pub duration: String,
    /// `estimateContentLength`: the length announced.
    pub length: Option<i64>,
    pub head: bool,
    pub extra_headers: Vec<(HeaderName, HeaderValue)>,
}

/// `http.ServeContent` of an open file, with the song's time and duration.
/// When `self_contained` is true (rendition / `sonusQuality` responses), multi-range and ambiguous date zones are
/// handled directly (serving 200 full file or 416) instead of delegating to Navidrome, which would serve the raw
/// original file on a rendition URL.
#[allow(clippy::too_many_arguments)]
fn serve_file(
    mut file: std::fs::File,
    content_type: &'static str,
    duration: f64,
    stored: Option<DateTime<Utc>>,
    scope: &Scope,
    extra: Vec<(HeaderName, HeaderValue)>,
    etag: Option<&str>,
    self_contained: bool,
) -> Reply {
    let (method, request, alone) = (scope.http_method, scope.headers, scope.options.alone);
    // the conditions and Last-Modified leave out the epoch as well as Go's zero time
    let modtime = stored.filter(|time| !is_zero_time(time));
    let size = match file.metadata() {
        Ok(meta) if meta.is_file() => meta.len(),
        _ if self_contained => return Reply::Media(Media { status: StatusCode::INTERNAL_SERVER_ERROR, headers: Vec::new(), body: MediaBody::Empty }),
        _ => return Reply::left("the song's path is not a file", no_file()),
    };
    let mut headers = vec![(HeaderName::from_static("x-content-duration"), HeaderValue::from_str(&go_float32(duration as f32)).expect("digits"))];
    headers.extend(extra);
    if let Some(tag) = etag {
        if let Ok(v) = HeaderValue::from_str(tag) {
            headers.push((header::ETAG, v));
        }
    }
    if let Some(time) = &modtime {
        headers.push((header::LAST_MODIFIED, HeaderValue::from_str(&http_date(time)).expect("a date")));
    }
    let (status, range) = match preconditions(method, request, modtime.as_ref(), stored.as_ref(), etag, self_contained, alone) {
        Ok(Precondition::Go(range)) => (None, range),
        Ok(Precondition::NotModified) => (Some(StatusCode::NOT_MODIFIED), String::new()),
        Ok(Precondition::Failed) => (Some(StatusCode::PRECONDITION_FAILED), String::new()),
        Err(why) => return Reply::left(why, Reply::error(GENERIC, "a condition of the request cannot be read")),
    };
    if let Some(status) = status {
        return Reply::Media(Media { status, headers, body: MediaBody::Empty });
    }
    headers.push((header::CONTENT_TYPE, HeaderValue::from_static(content_type)));
    let ranges = match parse_range(&range, size) {
        Ok(ranges) => ranges,
        Err(RangeError::NoOverlap) if size == 0 => Vec::new(),
        Err(error) => {
            // serveError: the headers about the content go, Go's error text comes
            headers.retain(|(name, _)| name != header::LAST_MODIFIED && name != header::CONTENT_TYPE && name != header::ETAG);
            if error == RangeError::NoOverlap {
                headers.push((header::CONTENT_RANGE, HeaderValue::from_str(&format!("bytes */{size}")).expect("digits")));
            }
            headers.push((header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8")));
            let text = if error == RangeError::NoOverlap { "invalid range: failed to overlap" } else { "invalid range" };
            return Reply::Media(Media { status: StatusCode::RANGE_NOT_SATISFIABLE, headers, body: MediaBody::Text(format!("{text}\n").into_bytes()) });
        }
    };
    // a request for more bytes than the file has is answered with the whole file
    let ranges = if ranges.iter().map(|r| r.length).sum::<u64>() > size { Vec::new() } else { ranges };
    let (status, start, length) = match ranges.as_slice() {
        [] => (StatusCode::OK, 0, size),
        [range] => {
            headers.push((
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes {}-{}/{size}", range.start, (range.start + range.length).wrapping_sub(1) as i64)).expect("digits"),
            ));
            (StatusCode::PARTIAL_CONTENT, range.start, range.length)
        }
        // RFC 9110 §14.2: a server may ignore multi-range and return 200 with the complete representation.
        _ => {
            if let Some(left) = scope.leave_if(!self_contained, "several ranges: Navidrome's multipart answer, with a boundary of its own") {
                return left;
            }
            (StatusCode::OK, 0, size)
        }
    };
    headers.push((header::ACCEPT_RANGES, HeaderValue::from_static("bytes")));
    headers.push((header::CONTENT_LENGTH, HeaderValue::from(length)));
    if method == "HEAD" {
        return Reply::Media(Media { status, headers, body: MediaBody::Empty });
    }
    if file.seek(SeekFrom::Start(start)).is_err() {
        if self_contained {
            return Reply::Media(Media { status: StatusCode::INTERNAL_SERVER_ERROR, headers: Vec::new(), body: MediaBody::Empty });
        }
        return Reply::left("the song's file cannot be read: Navidrome's error", no_file());
    }
    // the bytes are read as they go out
    Reply::Media(Media { status, headers, body: MediaBody::File { file, start, length } })
}

// ---------------------------------------------------------------- Go's net/http, as ServeContent uses it

/// Go's `Time.IsZero`: January 1 of year 1, 00:00:00 UTC.
fn is_go_zero(time: &DateTime<Utc>) -> bool {
    time.year() == 1 && time.ordinal() == 1 && time.time() == NaiveTime::MIN
}

/// `isZeroTime`: Go's zero time, or the Unix epoch.
fn is_zero_time(time: &DateTime<Utc>) -> bool {
    is_go_zero(time) || (time.timestamp() == 0 && time.timestamp_subsec_nanos() == 0)
}

/// `http.TimeFormat`, in UTC.
pub fn http_date(time: &DateTime<Utc>) -> String {
    time.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// What the conditions of a request decide (`checkPreconditions`).
#[derive(Debug, PartialEq)]
enum Precondition {
    /// Go on, with this `Range` (empty: the whole file).
    Go(String),
    NotModified,
    Failed,
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Check {
    None,
    True,
    False,
}

/// `checkPreconditions`, with optional strong `etag`: `modtime` is the time without Go's zero and the epoch,
/// `stored` without Go's zero only (`checkIfRange` takes the epoch). Err: a condition this server cannot read as Go
/// does (only returned when `!self_contained` and not `alone`, without Navidrome: such a time is none then).
fn preconditions(
    method: &str,
    request: &HeaderMap,
    modtime: Option<&DateTime<Utc>>,
    stored: Option<&DateTime<Utc>>,
    etag: Option<&str>,
    self_contained: bool,
    alone: bool,
) -> Result<Precondition, &'static str> {
    let lenient = self_contained || alone;
    // the first value, as Go's Header.Get
    let text = |name: &HeaderName| request.get(name).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).unwrap_or_default();
    let get_or_head = method == "GET" || method == "HEAD";
    let mut cond = check_if_match(&text(&header::IF_MATCH), etag);
    if cond == Check::None {
        cond = check_since(&text(&header::IF_UNMODIFIED_SINCE), modtime, true, lenient)?;
    }
    if cond == Check::False {
        return Ok(Precondition::Failed);
    }
    match check_if_none_match(&text(&header::IF_NONE_MATCH), etag) {
        Check::False if get_or_head => return Ok(Precondition::NotModified),
        Check::False => return Ok(Precondition::Failed),
        Check::None if get_or_head && check_since(&text(&header::IF_MODIFIED_SINCE), modtime, false, lenient)? == Check::False => {
            return Ok(Precondition::NotModified);
        }
        _ => {}
    }
    let range = text(&header::RANGE);
    if !range.is_empty() && get_or_head && check_if_range(&text(&header::IF_RANGE), stored, etag, self_contained, lenient)? == Check::False {
        return Ok(Precondition::Go(String::new()));
    }
    Ok(Precondition::Go(range))
}

/// `textproto.TrimString`.
fn trim(text: &str) -> &str {
    text.trim_matches([' ', '\t', '\n', '\r'])
}

/// `scanETag`: an entity tag at the start of `text`, and what follows it.
fn scan_etag(text: &str) -> Option<(&str, &str)> {
    let text = trim(text);
    let start = if text.starts_with("W/") { 2 } else { 0 };
    let bytes = text.as_bytes();
    if bytes.len() - start < 2 || bytes[start] != b'"' {
        return None;
    }
    for (i, &c) in bytes.iter().enumerate().skip(start + 1) {
        match c {
            b'"' => return Some((&text[..=i], &text[i + 1..])),
            0x21 | 0x23..=0x7E | 0x80.. => {}
            _ => return None,
        }
    }
    None
}

/// RFC 9110 strong ETag comparison: neither may be weak (`W/`), and opaque-tags must match byte-for-byte.
fn etag_strong_match(a: &str, b: &str) -> bool {
    !a.starts_with("W/") && !b.starts_with("W/") && a == b
}

/// RFC 9110 weak ETag comparison: strip any `W/` prefix and compare opaque-tags byte-for-byte.
fn etag_weak_match(a: &str, b: &str) -> bool {
    a.strip_prefix("W/").unwrap_or(a) == b.strip_prefix("W/").unwrap_or(b)
}

/// `checkIfMatch`: matches `*` or strong-matching entity tag when `etag` is present.
fn check_if_match(value: &str, etag: Option<&str>) -> Check {
    if value.is_empty() {
        return Check::None;
    }
    let mut rest = value;
    loop {
        rest = trim(rest);
        if rest.is_empty() {
            break;
        }
        if let Some(after) = rest.strip_prefix(',') {
            rest = after;
            continue;
        }
        if rest.starts_with('*') {
            return Check::True;
        }
        match scan_etag(rest) {
            Some((tag, after)) => {
                if etag.is_some_and(|ours| etag_strong_match(tag, ours)) {
                    return Check::True;
                }
                rest = after;
            }
            None => break,
        }
    }
    Check::False
}

/// `checkIfNoneMatch`: matches `*` or weak-matching entity tag when `etag` is present.
fn check_if_none_match(value: &str, etag: Option<&str>) -> Check {
    if value.is_empty() {
        return Check::None;
    }
    let mut rest = value;
    loop {
        rest = trim(rest);
        if rest.is_empty() {
            break;
        }
        if let Some(after) = rest.strip_prefix(',') {
            rest = after;
            continue;
        }
        if rest.starts_with('*') {
            return Check::False;
        }
        match scan_etag(rest) {
            Some((tag, after)) => {
                if etag.is_some_and(|ours| etag_weak_match(tag, ours)) {
                    return Check::False;
                }
                rest = after;
            }
            None => break,
        }
    }
    Check::True
}

/// `checkIfUnmodifiedSince` (`unmodified`) and `checkIfModifiedSince`: the file's time to the second against the
/// header's. `lenient`: a time this server is not sure of is none.
fn check_since(value: &str, modtime: Option<&DateTime<Utc>>, unmodified: bool, lenient: bool) -> Result<Check, &'static str> {
    let Some(modtime) = modtime.filter(|_| !value.is_empty()) else { return Ok(Check::None) };
    let since = match parse_http_time(value) {
        HttpTime::At(time) => time,
        HttpTime::Invalid => return Ok(Check::None),
        HttpTime::Unsure if lenient => return Ok(Check::None),
        HttpTime::Unsure => return Err("a time in a condition this server does not read as Go does"),
    };
    let not_after = modtime.timestamp() <= since;
    Ok(match (unmodified, not_after) {
        (true, true) | (false, false) => Check::True,
        _ => Check::False,
    })
}

/// `checkIfRange`: strong-matches `etag` when given an entity tag; else matches the file's time to the second.
/// On `self_contained` (`sonusQuality`) URLs, date-based `If-Range` is treated as a mismatch because original,
/// rendition, and transcoded representations share the song's `updated_at` timestamp.
fn check_if_range(value: &str, modtime: Option<&DateTime<Utc>>, etag: Option<&str>, self_contained: bool, lenient: bool) -> Result<Check, &'static str> {
    if value.is_empty() {
        return Ok(Check::None);
    }
    if let Some((tag, after)) = scan_etag(value) {
        return Ok(if trim(after).is_empty() && etag.is_some_and(|ours| etag_strong_match(tag, ours)) { Check::True } else { Check::False });
    }
    if self_contained {
        return Ok(Check::False);
    }
    let Some(modtime) = modtime else { return Ok(Check::False) };
    Ok(match parse_http_time(value) {
        HttpTime::At(time) if time == modtime.timestamp() => Check::True,
        HttpTime::Unsure if lenient => Check::False,
        HttpTime::Unsure => return Err("a time in a condition this server does not read as Go does"),
        _ => Check::False,
    })
}

/// A time in a header, as Go's `http.ParseTime` reads it: seconds since 1970.
#[derive(Debug, PartialEq)]
enum HttpTime {
    At(i64),
    Invalid,
    /// A zone Go would look up in the server's own time zone.
    Unsure,
}

const SHORT_DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const LONG_DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// Reads Go's `time.Parse` would read with the layouts of `http.ParseTime`, in order: `http.TimeFormat`
/// (`Mon, 02 Jan 2006 15:04:05 GMT`), RFC 850 (`Monday, 02-Jan-06 15:04:05 MST`), ANSI C (`Mon Jan _2 15:04:05 2006`).
fn parse_http_time(text: &str) -> HttpTime {
    let mut unsure = false;
    for layout in 0..3 {
        match parse_layout(text, layout) {
            Some(Ok(time)) => return HttpTime::At(time),
            Some(Err(())) => unsure = true,
            None => {}
        }
    }
    if unsure { HttpTime::Unsure } else { HttpTime::Invalid }
}

/// A cursor over the text as Go's parser walks it.
struct Cursor<'a>(&'a str);

impl<'a> Cursor<'a> {
    fn literal(&mut self, prefix: &str) -> Option<()> {
        self.0 = self.0.strip_prefix(prefix)?;
        Some(())
    }

    /// One of the names, compared without case (Go's `lookup`); its index.
    fn name(&mut self, names: &[&str]) -> Option<usize> {
        for (i, name) in names.iter().enumerate() {
            if self.0.len() >= name.len() && self.0.is_char_boundary(name.len()) && self.0[..name.len()].eq_ignore_ascii_case(name) {
                self.0 = &self.0[name.len()..];
                return Some(i);
            }
        }
        None
    }

    /// Go's `getnum`: two digits when `fixed`, else one or two.
    fn number(&mut self, fixed: bool) -> Option<u32> {
        let bytes = self.0.as_bytes();
        let first = *bytes.first().filter(|b| b.is_ascii_digit())?;
        match bytes.get(1).filter(|b| b.is_ascii_digit()) {
            Some(second) => {
                self.0 = &self.0[2..];
                Some(u32::from(first - b'0') * 10 + u32::from(second - b'0'))
            }
            None if fixed => None,
            None => {
                self.0 = &self.0[1..];
                Some(u32::from(first - b'0'))
            }
        }
    }

    fn digits(&mut self, count: usize) -> Option<u32> {
        let head = self.0.get(..count)?;
        if !head.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        self.0 = &self.0[count..];
        head.parse().ok()
    }
}

/// One layout: None when it does not read the text, Some(Err) when Go's answer would depend on the server's zone.
fn parse_layout(text: &str, layout: usize) -> Option<Result<i64, ()>> {
    let mut c = Cursor(text);
    let (year, month, day, hour, minute, second);
    let mut zone_known = true;
    match layout {
        0 => {
            c.name(&SHORT_DAYS)?;
            c.literal(", ")?;
            day = c.number(true)?;
            c.literal(" ")?;
            month = c.name(&MONTHS)? as u32 + 1;
            c.literal(" ")?;
            year = c.digits(4)? as i32;
            c.literal(" ")?;
            (hour, minute, second) = clock(&mut c)?;
            c.literal(" GMT")?;
        }
        1 => {
            c.name(&LONG_DAYS)?;
            c.literal(", ")?;
            day = c.number(true)?;
            c.literal("-")?;
            month = c.name(&MONTHS)? as u32 + 1;
            c.literal("-")?;
            let short = c.digits(2)? as i32;
            year = if short >= 69 { 1900 + short } else { 2000 + short };
            c.literal(" ")?;
            (hour, minute, second) = clock(&mut c)?;
            c.literal(" ")?;
            let length = zone_length(c.0)?;
            // GMT is GMT anywhere; another name is the server's zone when it is called so, else UTC
            zone_known = &c.0[..length] == "GMT";
            c.0 = &c.0[length..];
        }
        _ => {
            c.name(&SHORT_DAYS)?;
            c.literal(" ")?;
            month = c.name(&MONTHS)? as u32 + 1;
            c.literal(" ")?;
            if c.0.starts_with(' ') {
                c.0 = &c.0[1..];
            }
            day = c.number(false)?;
            c.literal(" ")?;
            (hour, minute, second) = clock(&mut c)?;
            c.literal(" ")?;
            year = c.digits(4)? as i32;
        }
    }
    if !c.0.is_empty() {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    let time = NaiveTime::from_hms_opt(hour, minute, second)?;
    if !zone_known {
        return Some(Err(()));
    }
    Some(Ok(date.and_time(time).and_utc().timestamp()))
}

/// `15:04:05`: the hour with one or two digits, the rest with two.
fn clock(c: &mut Cursor) -> Option<(u32, u32, u32)> {
    let hour = c.number(false)?;
    c.literal(":")?;
    let minute = c.number(true)?;
    c.literal(":")?;
    let second = c.number(true)?;
    Some((hour, minute, second))
}

/// `parseTimeZone`, for the names it takes (a `GMT` with an offset is left out: no client sends one).
fn zone_length(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.len() < 3 {
        return None;
    }
    if bytes.starts_with(b"GMT") {
        return if bytes.len() == 3 { Some(3) } else { None };
    }
    let upper = bytes.iter().take(6).take_while(|b| b.is_ascii_uppercase()).count();
    match upper {
        3 => Some(3),
        4 if bytes[3] == b'T' || &bytes[..4] == b"WITA" => Some(4),
        5 if bytes[4] == b'T' => Some(5),
        _ => None,
    }
}

/// A byte range of the file.
#[derive(Debug, PartialEq, Clone, Copy)]
struct ByteRange {
    start: u64,
    length: u64,
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum RangeError {
    Invalid,
    NoOverlap,
}

/// Go's `strconv.ParseInt(text, 10, 64)` for a range's numbers.
fn range_number(text: &str) -> Option<i64> {
    super::browse::parse_int(text)
}

/// `parseRange`.
fn parse_range(header: &str, size: u64) -> Result<Vec<ByteRange>, RangeError> {
    if header.is_empty() {
        return Ok(Vec::new());
    }
    let Some(specs) = header.strip_prefix("bytes=") else { return Err(RangeError::Invalid) };
    let size = size as i64;
    let mut ranges = Vec::new();
    let mut no_overlap = false;
    for spec in specs.split(',') {
        let spec = trim(spec);
        if spec.is_empty() {
            continue;
        }
        let Some((start, end)) = spec.split_once('-') else { return Err(RangeError::Invalid) };
        let (start, end) = (trim(start), trim(end));
        let range = if start.is_empty() {
            if end.is_empty() || end.starts_with('-') {
                return Err(RangeError::Invalid);
            }
            let suffix = range_number(end).filter(|n| *n >= 0).ok_or(RangeError::Invalid)?.min(size);
            ByteRange { start: (size - suffix) as u64, length: suffix as u64 }
        } else {
            let first = range_number(start).filter(|n| *n >= 0).ok_or(RangeError::Invalid)?;
            if first >= size {
                no_overlap = true;
                continue;
            }
            let length = if end.is_empty() {
                size - first
            } else {
                let last = range_number(end).filter(|last| first <= *last).ok_or(RangeError::Invalid)?.min(size - 1);
                last - first + 1
            };
            ByteRange { start: first as u64, length: length as u64 }
        };
        ranges.push(range);
    }
    if no_overlap && ranges.is_empty() {
        return Err(RangeError::NoOverlap);
    }
    Ok(ranges)
}

/// Go's `strconv.FormatFloat(float64(f), 'G', -1, 32)`: the shortest digits that read back as the same `float32`,
/// with an exponent below 1e-4 and from 1e6 on.
pub fn go_float32(value: f32) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value > 0.0 { "+Inf".into() } else { "-Inf".into() };
    }
    if value == 0.0 {
        return if value.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    // Rust's shortest digits of an f32, in scientific form: "1.234567E6"
    let scientific = format!("{value:E}");
    let (mantissa, exponent) = scientific.split_once('E').expect("an exponent");
    let exponent: i32 = exponent.parse().expect("a number");
    if !(-4..6).contains(&exponent) {
        let sign = if exponent < 0 { '-' } else { '+' };
        return format!("{mantissa}E{sign}{:02}", exponent.abs());
    }
    format!("{value}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn an_offset_opus_transcode_is_at_most_stereo() {
        // a playable lossy source at an Opus tier with timeOffset: the branch a raw request falls to
        let surround = Song { suffix: "m4a".into(), bit_rate: 320, sample_rate: 48_000, channels: 6, ..Song::default() };
        let r = offset_transcode_request(&surround, false, "", 0, Some(Tier::High), false, None);
        assert_eq!((r.format.as_str(), r.bit_rate, r.sample_rate, r.channels), ("opus", 160, 48_000, 2));
        let r = offset_transcode_request(&surround, true, "opus", 0, None, false, None);
        assert_eq!((r.format.as_str(), r.channels), ("opus", 2));
        let stereo = Song { channels: 2, ..surround.clone() };
        assert_eq!(offset_transcode_request(&stereo, false, "", 0, Some(Tier::High), false, None).channels, 2);
        let mono = Song { channels: 1, ..surround };
        assert_eq!(offset_transcode_request(&mono, false, "", 0, Some(Tier::High), false, None).channels, 1);
    }

    #[test]
    fn durations_are_written_as_go_writes_a_float32() {
        assert_eq!(go_float32(180.0), "180");
        assert_eq!(go_float32(3.0), "3");
        assert_eq!(go_float32(212.97_f64 as f32), "212.97");
        assert_eq!(go_float32(0.1), "0.1");
        assert_eq!(go_float32(0.0), "0");
        assert_eq!(go_float32(123_456.7), "123456.7");
        assert_eq!(go_float32(1_234_567.0), "1.234567E+06");
        assert_eq!(go_float32(0.000_01), "1E-05");
        assert_eq!(go_float32(0.000_1), "0.0001");
        assert_eq!(go_float32(f32::NAN), "NaN");
        assert_eq!(go_float32(f32::INFINITY), "+Inf");
    }

    #[test]
    fn ranges_are_read_as_go_reads_them() {
        let r = |start, length| ByteRange { start, length };
        assert_eq!(parse_range("", 100), Ok(vec![]));
        assert_eq!(parse_range("bytes=0-99", 1000), Ok(vec![r(0, 100)]));
        assert_eq!(parse_range("bytes=1000-", 5000), Ok(vec![r(1000, 4000)]));
        assert_eq!(parse_range("bytes=-50", 1000), Ok(vec![r(950, 50)]));
        assert_eq!(parse_range("bytes=-5000", 1000), Ok(vec![r(0, 1000)]), "a suffix longer than the file is the file");
        assert_eq!(parse_range("bytes=-0", 1000), Ok(vec![r(1000, 0)]));
        assert_eq!(parse_range("bytes=0-99999", 1000), Ok(vec![r(0, 1000)]), "an end past the file is its last byte");
        assert_eq!(parse_range("bytes= 5 - 9 ,", 1000), Ok(vec![r(5, 5)]), "spaces and empty parts are allowed");
        assert_eq!(parse_range("bytes=+5-9", 1000), Ok(vec![r(5, 5)]), "ParseInt takes a sign");
        assert_eq!(parse_range("bytes=0-1,5-6", 1000), Ok(vec![r(0, 2), r(5, 2)]));
        assert_eq!(parse_range("bytes=5000-", 1000), Err(RangeError::NoOverlap));
        assert_eq!(parse_range("bytes=5000-,0-1", 1000), Ok(vec![r(0, 2)]), "a part past the end is skipped when another fits");
        for invalid in ["bites=0-1", "bytes=1", "bytes=--5", "bytes=-", "bytes=9-5", "bytes=a-5", "bytes=-1-2", "bytes=99999999999999999999-"] {
            assert_eq!(parse_range(invalid, 1000), Err(RangeError::Invalid), "{invalid}");
        }
    }

    #[test]
    fn header_times_are_read_as_go_reads_them() {
        let at = |y, mo, d, h, mi, s| HttpTime::At(Utc.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap().timestamp());
        assert_eq!(parse_http_time("Sun, 06 Nov 1994 08:49:37 GMT"), at(1994, 11, 6, 8, 49, 37));
        assert_eq!(parse_http_time("sun, 06 NOV 1994 8:49:37 GMT"), at(1994, 11, 6, 8, 49, 37), "names without case, a one-digit hour");
        assert_eq!(parse_http_time("Mon, 06 Nov 1994 08:49:37 GMT"), at(1994, 11, 6, 8, 49, 37), "Go does not check the weekday");
        assert_eq!(parse_http_time("Sunday, 06-Nov-94 08:49:37 GMT"), at(1994, 11, 6, 8, 49, 37));
        assert_eq!(parse_http_time("Sunday, 06-Nov-68 08:49:37 GMT"), at(2068, 11, 6, 8, 49, 37));
        assert_eq!(parse_http_time("Sun Nov  6 08:49:37 1994"), at(1994, 11, 6, 8, 49, 37));
        assert_eq!(parse_http_time("Sun Nov 16 08:49:37 1994"), at(1994, 11, 16, 8, 49, 37));
        assert_eq!(parse_http_time("Sunday, 06-Nov-94 08:49:37 CET"), HttpTime::Unsure, "a zone Go may look up locally");
        for invalid in [
            "",
            "Sun, 6 Nov 1994 08:49:37 GMT",
            "Sun, 31 Nov 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 24:00:00 GMT",
            "Sun, 06 Nov 1994 08:49:37 UTC",
            "Sun, 06 Nov 1994 08:49:37 GMT ",
            "yesterday",
        ] {
            assert_eq!(parse_http_time(invalid), HttpTime::Invalid, "{invalid:?}");
        }
    }

    #[test]
    fn conditions_are_checked_as_go_checks_them() {
        let modtime = Utc.with_ymd_and_hms(2026, 11, 25, 10, 0, 0).unwrap() + chrono::Duration::milliseconds(500);
        let check = |method: &str, pairs: &[(HeaderName, &str)]| {
            let mut headers = HeaderMap::new();
            for (name, value) in pairs {
                headers.insert(name.clone(), HeaderValue::from_str(value).unwrap());
            }
            preconditions(method, &headers, Some(&modtime), Some(&modtime), None, false, false).unwrap()
        };
        let same = "Wed, 25 Nov 2026 10:00:00 GMT";
        let earlier = "Wed, 25 Nov 2026 09:59:59 GMT";
        assert_eq!(check("GET", &[]), Precondition::Go(String::new()));
        assert_eq!(check("GET", &[(header::RANGE, "bytes=0-1")]), Precondition::Go("bytes=0-1".into()));
        assert_eq!(check("GET", &[(header::IF_MODIFIED_SINCE, same)]), Precondition::NotModified, "to the second");
        assert_eq!(check("HEAD", &[(header::IF_MODIFIED_SINCE, same)]), Precondition::NotModified);
        assert_eq!(check("POST", &[(header::IF_MODIFIED_SINCE, same)]), Precondition::Go(String::new()), "only for GET and HEAD");
        assert_eq!(check("GET", &[(header::IF_MODIFIED_SINCE, earlier)]), Precondition::Go(String::new()));
        assert_eq!(check("GET", &[(header::IF_MODIFIED_SINCE, "nonsense")]), Precondition::Go(String::new()));
        assert_eq!(check("GET", &[(header::IF_UNMODIFIED_SINCE, earlier)]), Precondition::Failed);
        assert_eq!(check("GET", &[(header::IF_UNMODIFIED_SINCE, same)]), Precondition::Go(String::new()));
        assert_eq!(check("GET", &[(header::IF_MATCH, "\"abc\"")]), Precondition::Failed, "no entity tag of ours matches");
        assert_eq!(check("GET", &[(header::IF_MATCH, "\"abc\", *"), (header::IF_UNMODIFIED_SINCE, earlier)]), Precondition::Go(String::new()), "If-Match wins");
        assert_eq!(check("GET", &[(header::IF_MATCH, "abc, *")]), Precondition::Failed, "not an entity tag: the list ends there");
        assert_eq!(check("GET", &[(header::IF_NONE_MATCH, "*")]), Precondition::NotModified);
        assert_eq!(check("PUT", &[(header::IF_NONE_MATCH, "*")]), Precondition::Failed);
        assert_eq!(
            check("GET", &[(header::IF_NONE_MATCH, "\"abc\""), (header::IF_MODIFIED_SINCE, same)]),
            Precondition::Go(String::new()),
            "If-None-Match wins"
        );
        assert_eq!(check("GET", &[(header::RANGE, "bytes=0-1"), (header::IF_RANGE, same)]), Precondition::Go("bytes=0-1".into()));
        assert_eq!(check("GET", &[(header::RANGE, "bytes=0-1"), (header::IF_RANGE, earlier)]), Precondition::Go(String::new()));
        assert_eq!(check("GET", &[(header::RANGE, "bytes=0-1"), (header::IF_RANGE, "\"abc\"")]), Precondition::Go(String::new()));
        assert_eq!(check("POST", &[(header::RANGE, "bytes=0-1"), (header::IF_RANGE, "\"abc\"")]), Precondition::Go("bytes=0-1".into()));

        // Strong ETag preconditions (used on sonusQuality rendition responses)
        let check_etag = |method: &str, pairs: &[(HeaderName, &str)], tag: &str| {
            let mut headers = HeaderMap::new();
            for (name, value) in pairs {
                headers.insert(name.clone(), HeaderValue::from_str(value).unwrap());
            }
            preconditions(method, &headers, Some(&modtime), Some(&modtime), Some(tag), true, false).unwrap()
        };
        let tag = "\"0123456789abcdef-lossless\"";
        let old = "\"0123456789abcdef-original\"";
        assert!(!is_the_buckets(old));
        assert_eq!(check_etag("GET", &[(header::IF_MATCH, tag)], tag), Precondition::Go(String::new()));
        assert_eq!(check_etag("GET", &[(header::IF_MATCH, old)], tag), Precondition::Failed);
        assert_eq!(check_etag("GET", &[(header::IF_MATCH, "W/\"0123456789abcdef-lossless\"")], tag), Precondition::Failed, "If-Match uses strong comparison");
        assert_eq!(check_etag("GET", &[(header::IF_NONE_MATCH, tag)], tag), Precondition::NotModified);
        assert_eq!(
            check_etag("GET", &[(header::IF_NONE_MATCH, "W/\"0123456789abcdef-lossless\"")], tag),
            Precondition::NotModified,
            "If-None-Match uses weak comparison"
        );
        assert_eq!(check_etag("GET", &[(header::IF_NONE_MATCH, old)], tag), Precondition::Go(String::new()));
        assert_eq!(check_etag("GET", &[(header::RANGE, "bytes=10-20"), (header::IF_RANGE, tag)], tag), Precondition::Go("bytes=10-20".into()));
        assert_eq!(
            check_etag("GET", &[(header::RANGE, "bytes=10-20"), (header::IF_RANGE, old)], tag),
            Precondition::Go(String::new()),
            "mismatched If-Range serves whole file"
        );
        assert_eq!(
            check_etag("GET", &[(header::RANGE, "bytes=10-20"), (header::IF_RANGE, "W/\"0123456789abcdef-lossless\"")], tag),
            Precondition::Go(String::new()),
            "weak ETag never matches If-Range"
        );
    }

    #[test]
    fn a_stored_path_must_stay_in_the_library() {
        assert!(inside_library("Artist/Album/01 - Song.flac"));
        assert!(inside_library("./a.mp3"));
        assert!(!inside_library("../secret"));
        assert!(!inside_library("Artist/../../etc/passwd"));
        assert!(!inside_library("/etc/passwd"));
        assert!(!inside_library(""));
        #[cfg(windows)]
        {
            assert!(!inside_library("C:\\Windows\\win.ini"));
            assert!(!inside_library("..\\secret"));
        }
    }

    #[test]
    fn zero_times_have_no_date() {
        assert!(is_zero_time(&DateTime::<Utc>::UNIX_EPOCH));
        assert!(is_zero_time(&gotime::parse(gotime::ZERO).unwrap()));
        assert!(!is_zero_time(&Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()));
        assert_eq!(http_date(&Utc.with_ymd_and_hms(2026, 11, 5, 7, 8, 9).unwrap()), "Thu, 05 Nov 2026 07:08:09 GMT");
    }
}
