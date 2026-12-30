//! The library's reads, answered here from Navidrome's database (`docs/server-roadmap.md`, phase 3): the Subsonic
//! methods Sonus clients read the library with, in JSON, as Navidrome answers them byte for byte. Navidrome still
//! owns the database and writes it (its scanner too), so everything is read at the time of the request.
//!
//! A request gets here signed in (subsonic/mod.rs). It is answered here only when the answer is known to be
//! Navidrome's own; anything else goes on to Navidrome, already signed in, as before:
//!
//! - a format other than JSON (`f=json`): XML and JSONP are Navidrome's (the roadmap's decision 1);
//! - a parameter Sonus clients do not send and that changes the answer (`musicFolderId`);
//! - a player with a forced transcoding, or with `ReportRealPath` where Go builds paths by other rules (Windows);
//! - a song whose content type Go would take from the operating system's tables;
//! - rows this server does not read as Go's decoders do, or any error reading the database.
//!
//! Without Navidrome (`SONUS_NAVIDROME=off`, `docs/navidrome-retirement.md` 3.5) nothing goes on: each of these has an
//! answer of its own, given where it is left to Navidrome (`Left`). Successful answers are JSON then, `ping`'s aside.
//!
//! `browse.rs` has the methods; `query.rs` the queries; `entities.rs` the albums and songs as JSON; `json.rs` Go's
//! JSON; `player.rs` the player a request comes from; `stream.rs` a song's file (phase 5).

pub mod artistinfo;
pub mod browse;
pub mod catalog;
pub mod disc;
pub mod entities;
pub mod filecache;
pub mod json;
pub mod links;
pub mod lists;
pub mod lyrics;
mod marks;
pub mod media;
pub mod natural;
pub mod player;
pub mod playing;
pub mod query;
pub mod resize;
pub mod scanning;
pub mod search;
pub mod similar;
pub mod smart;
pub mod stream;
pub mod transcode;
pub mod transcoder;
pub mod useragent;
pub mod writes;

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::{Response, StatusCode};
use tracing::{debug, warn};

use crate::artwork::queue;
use crate::config::LibraryOptions;
use crate::db::Db;
use crate::gateway::Body;
use crate::subsonic::SignedIn;
use crate::subsonic::params::Params;
use crate::subsonic::respond::{self, Envelope, Format, Payload};
use player::{Player, Players, Registration};
use query::{QueryError, Viewer};

/// The methods answered here (each also as `<name>.view`). Everything else is Navidrome's.
pub const METHODS: &[&str] = &[
    "ping",
    "getSong",
    "getAlbum",
    "getAlbumList2",
    "search3",
    "getStarred2",
    "getPlaylists",
    "getPlaylist",
    "getPlayQueue",
    "getLyricsBySongId",
    // phase 8 (docs/navidrome-retirement.md): what clients still asked Navidrome for
    "getLyrics",
    "getUser",
    "getArtistInfo2",
    "getSimilarSongs2",
    "getCoverArt",
    // phase 4: writes (writes.rs)
    "star",
    "unstar",
    "setRating",
    "savePlayQueue",
    "createPlaylist",
    "updatePlaylist",
    "deletePlaylist",
    // phase 4, part 3: plays and now playing (playing.rs)
    "scrobble",
    "getNowPlaying",
    "reportPlayback",
    // phase 5: media (stream.rs)
    "stream",
    // playback library (renditions/)
    "getSonusRenditions",
    "getSonusLibraryHealth",
    // likes, ratings and plays from the user's other devices (marks.rs)
    "getSonusMarks",
    // smart playlists' rules (smart/edit.rs)
    "getSonusSmartPlaylist",
    "previewSonusSmartPlaylist",
    "saveSonusSmartPlaylist",
];

/// Methods defined by Sonus itself (never forwarded to Navidrome; always answered in JSON, no player cookie needed).
const SONUS_ONLY: &[&str] = &["getSonusRenditions", "getSonusLibraryHealth", "getSonusMarks"];

/// The methods whose answer is the media itself, whatever format the request names: an error is rendered in that
/// format, so one asked for in another than JSON is Navidrome's.
const MEDIA: &[&str] = &["getCoverArt", "stream"];

/// The methods that write a like, a rating or a play.
const MARKING: &[&str] = &["star", "unstar", "setRating", "scrobble", "reportPlayback"];

/// Whether a method is one of the library's.
pub fn answers(method: &str) -> bool {
    METHODS.contains(&method)
}

/// A response header that says this server answered, in debug builds only (the tests read it): a release build's
/// answers carry Navidrome's headers and nothing else.
pub const ANSWERED_HEADER: &str = "x-sonus-answered";

/// What is told a user's id when a mark of theirs was written.
type Marked = Arc<dyn Fn(&str) + Send + Sync>;

pub struct Setup {
    pub db: Arc<Db>,
    pub options: LibraryOptions,
    /// How Navidrome starts its Subsonic answers.
    pub envelope: Envelope,
    /// `HTTPHeaders.FrameOptions`.
    pub frame_options: String,
    /// `BaseURL`'s path (the player cookie's path).
    pub base_path: String,
    /// Navidrome's public secret (`JWTPublicSecret`), which signs `artistImageUrl`; none: such answers are Navidrome's.
    pub public_signer: Option<crate::jwt::Signer>,
}

pub struct Library {
    db: Arc<Db>,
    options: Arc<LibraryOptions>,
    envelope: Envelope,
    frame_options: HeaderValue,
    players: Players,
    /// The seeds of the random lists, per table and user: Navidrome keeps the same in its memory (`utils/hasher`), so
    /// that a random list's pages belong together until its first page is asked for again.
    seeds: Arc<Mutex<HashMap<String, u64>>>,
    /// What is playing now (`scrobble` without `submission`, `getNowPlaying`): kept here, as Navidrome kept it in
    /// its memory.
    now_playing: Arc<playing::NowPlaying>,
    transcoder: Arc<transcoder::Transcoder>,
    /// Covers resized here, and how many are resized at once.
    images: Option<Arc<filecache::Cache>>,
    resizing: Arc<tokio::sync::Semaphore>,
    /// Turns at reading a cover's picture: looking for it, holding it, making it smaller.
    covers: Arc<tokio::sync::Semaphore>,
    public_signer: Option<crate::jwt::Signer>,
    link_settings: links::Settings,
    /// How many requests were answered here, and how many went on to Navidrome.
    answered: AtomicU64,
    passed: AtomicU64,
    /// The R2 mirror, once it runs: clients that ask are sent to it (`stream`, `getCoverArt`).
    mirror: std::sync::OnceLock<Arc<crate::mirror::Mirror>>,
    /// Told, with the user's id, when a like, a rating or a play was written.
    marked: std::sync::OnceLock<Marked>,
    /// The playback library, once enabled (`SONUS_RENDITIONS_ENABLED`): serves pre-generated renditions and loudness.
    renditions: std::sync::OnceLock<Arc<crate::renditions::Renditions>>,
    /// Scan control, when it is the Rust scanner's (`SONUS_SCANNER=rust`): Subsonic's scan methods are answered here
    /// then, never by Navidrome (`scanning.rs`).
    scan: std::sync::OnceLock<Arc<dyn crate::scan::ScanController>>,
    /// The session secret: a scan method signed with a web session (`jwt`), which the Subsonic check leaves to
    /// Navidrome, is checked here instead while scan control is the Rust scanner's.
    session_signer: std::sync::OnceLock<crate::jwt::Signer>,
    /// Asks Deezer about artists; none: outside services are off, or this build has no HTTPS.
    asking: std::sync::OnceLock<Arc<artistinfo::Asking>>,
    /// What the rules of smart playlists may name; until it is given (`set_tags`): Navidrome's default tags.
    fields: std::sync::OnceLock<Arc<smart::Fields>>,
    fills: Arc<smart::Fills>,
    /// The covers somebody looked at that are still to be settled.
    wants: Arc<queue::Wants>,
}

/// The parameter a client sends when it follows a redirect to the R2 mirror (and falls back to `0` when that fails).
pub const MIRROR_PARAM: &str = "sonusMirror";

/// A signed-in request to one of the library's methods.
pub struct Request<'a> {
    /// The client's address (trust.rs): whether it is at home decides whether it is sent to the mirror.
    pub client: std::net::IpAddr,
    pub method: &'static str,
    /// The HTTP method (`GET`, `HEAD`, `POST`…).
    pub http_method: &'a str,
    /// The query's parameters, and the form's.
    pub params: &'a Params,
    pub user: &'a SignedIn,
    /// The user's name as the gateway gives it to Navidrome, its bytes: the player's cookie is named after them. (Without
    /// Navidrome it may be one no header can carry.)
    pub user_header: &'a [u8],
    /// The request's headers as they would go on to Navidrome.
    pub headers: &'a HeaderMap,
}

pub enum Answer {
    Here(Response<Body>),
    /// Navidrome's to answer, and why. Never without Navidrome (`LibraryOptions::alone`).
    Navidrome(&'static str),
}

/// What is left to Navidrome: why, in the words the daily summary counts, and the answer when there is no Navidrome. One
/// cannot be made without that answer: `Reply::left` and `Left::error` take it, and `leave_if` goes on to make it where
/// this server's own will do. (With Navidrome gone for good, step 8e, the answers stay and the reasons go.)
pub struct Left {
    why: &'static str,
    alone: Box<Reply>,
}

impl Left {
    /// Without Navidrome: this Subsonic error.
    fn error(why: &'static str, code: i32, message: impl Into<String>) -> Left {
        Left { why, alone: Box::new(Reply::error(code, message)) }
    }

    /// Left to Navidrome while there is one and `when` holds. None: the answer is made here.
    fn when(options: &LibraryOptions, when: bool, why: &'static str) -> Option<Left> {
        // (it is only made where there is a Navidrome, so nobody gets this error)
        (when && !options.alone).then(|| Left::error(why, respond::GENERIC, "not answered here"))
    }
}

/// What a method's handler found (browse.rs).
pub enum Reply {
    /// The answer's members after the envelope's own (`"song":{…}`), and headers beside Navidrome's usual ones.
    Ok { members: String, headers: Vec<(HeaderName, HeaderValue)> },
    /// A Subsonic error, in Navidrome's words.
    Error { code: i32, message: String },
    /// Something that is not JSON (a picture), with its content type and the headers Navidrome gives it.
    Bytes { content_type: &'static str, body: Vec<u8>, headers: Vec<(HeaderName, HeaderValue)> },
    /// The client has it already (`If-None-Match`): 304, with the headers that say what it has.
    NotModified { headers: Vec<(HeaderName, HeaderValue)> },
    /// A song's file, or part of it, with the status and headers Go's `ServeContent` gives it (stream.rs).
    Media(stream::Media),
    /// A transcode to run (stream.rs, transcoder.rs).
    Transcode(Box<stream::Pending>),
    /// A cover to resize (media.rs, resize.rs).
    Resize(Box<media::PendingResize>),
    /// `302 Found` to the R2 mirror: a presigned link, never logged, and what the bucket cannot say of the object
    /// (`X-Sonus-Quality` and the like).
    Redirect { link: String, headers: Vec<(HeaderName, HeaderValue)> },
    /// A cover whose picture has to be read: asked for again with a turn (`Scope::has_turn`).
    Turn,
    /// Navidrome's to answer, or what `Left` has instead (`Reply::left`).
    Navidrome(Left),
}

impl Reply {
    pub fn ok(members: String) -> Reply {
        Reply::Ok { members, headers: Vec::new() }
    }

    pub fn error(code: i32, message: impl Into<String>) -> Reply {
        Reply::Error { code, message: message.into() }
    }

    /// Left to Navidrome, and why; without Navidrome the answer is `alone`.
    pub fn left(why: &'static str, alone: Reply) -> Reply {
        Reply::Navidrome(Left { why, alone: Box::new(alone) })
    }

    /// The answer when there is no Navidrome.
    fn alone(self) -> Reply {
        let mut reply = self;
        while let Reply::Navidrome(left) = reply {
            reply = *left.alone;
        }
        reply
    }
}

// Subsonic's error codes used here (the others are in subsonic/respond.rs)
pub const NOT_FOUND: i32 = 70;

/// Whether a stream is asked for in a quality, and in no format: what is then sent is this server's choice.
fn asks_for_a_quality_alone(params: &Params) -> bool {
    let format = params.get("format");
    params.has("sonusQuality") && (format.is_empty() || format.eq_ignore_ascii_case(b"raw"))
}

/// What a client is told of a database that cannot be read, without Navidrome: the log has the rest.
const UNREADABLE: &str = "the library could not be read";

/// A method this server does not have, in words.
fn unsupported(method: &str) -> String {
    format!("{method} is not supported by this server")
}

/// What a handler works with: the connection, who asks, and how answers look for them.
pub struct Scope<'a> {
    pub conn: &'a rusqlite::Connection,
    pub viewer: &'a Viewer,
    pub options: &'a LibraryOptions,
    pub params: &'a Params,
    pub context: entities::Context<'a>,
    pub seeds: &'a Mutex<HashMap<String, u64>>,
    /// The request's `If-None-Match`, for what is answered with a validator.
    pub if_none_match: Option<&'a str>,
    /// What is playing now, and the client this request's session is kept for.
    pub now_playing: &'a playing::NowPlaying,
    pub client_id: &'a str,
    /// The player Navidrome registered for the request (empty: none).
    pub player_id: &'a str,
    pub player: Option<&'a Player>,
    /// The HTTP method, and the request's headers as they would go on to Navidrome (a stream's `Range`, `If-…`).
    pub http_method: &'a str,
    pub headers: &'a HeaderMap,
    /// ffmpeg, its caps and the transcoding cache.
    pub transcoder: &'a transcoder::Transcoder,
    /// The cache of covers resized here (none: `ImageCacheSize` is 0).
    pub images: Option<&'a filecache::Cache>,
    /// The R2 mirror, while it runs and its bucket answers: resized covers are offered to it.
    pub mirror: Option<&'a crate::mirror::Mirror>,
    /// The playback library, when enabled (`SONUS_RENDITIONS_ENABLED`).
    pub renditions: Option<&'a crate::renditions::Renditions>,
    /// Whether this request may be sent to the mirror: it asked (`sonusMirror=1`), from where the owner allows.
    pub redirect: bool,
    /// The same, whether the bucket answers now or not: what such a client is given must not change its bytes with that.
    pub away: bool,
    /// The items whose picture is to be looked for once the answer is there.
    pub wanted: &'a std::cell::RefCell<Vec<queue::Wanted>>,
    /// Whether the request may read pictures (else it is answered `Reply::Turn` where it would).
    pub has_turn: bool,
    /// The uploaded covers of playlists deleted here: their files go once the write is kept.
    pub covers_gone: &'a std::cell::RefCell<Vec<String>>,
}

impl Scope<'_> {
    /// For what this server answers too when there is no Navidrome to do it better: the request left to Navidrome when
    /// `when` holds, or None, and the answer is made here.
    pub fn leave_if(&self, when: bool, why: &'static str) -> Option<Reply> {
        Left::when(self.options, when, why).map(Reply::Navidrome)
    }

    /// The seed of a table's random order for this user: a new one when the list starts over (`resetSeededRandom`).
    pub fn random_seed(&self, table: &str, start_over: bool) -> u64 {
        let key = format!("{table}|{}", self.viewer.id);
        let mut seeds = self.seeds.lock().expect("the seeds' lock");
        if start_over || !seeds.contains_key(&key) {
            let mut bytes = [0u8; 8];
            // without the system's random numbers the clock still gives another order every time
            if getrandom::fill(&mut bytes).is_err() {
                bytes = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0)).to_le_bytes();
            }
            seeds.insert(key.clone(), u64::from_le_bytes(bytes));
        }
        seeds[&key]
    }
}

/// Navidrome's `SEEDEDRAND`: a number per id that changes with the seed, to order by.
pub fn seeded_order(seed: u64, id: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    seed.hash(&mut hasher);
    id.hash(&mut hasher);
    hasher.finish()
}

impl Library {
    pub fn new(setup: Setup) -> Library {
        let transcoder = Arc::new(transcoder::Transcoder::new(transcoder_settings(&setup.options)));
        let images = images_cache(&setup.options);
        let link_settings = links::Settings { share_url: setup.options.share_url.clone(), base_url: setup.options.base_url.clone() };
        Library {
            players: Players::new(setup.db.clone(), &setup.base_path, setup.options.default_report_real_path, setup.options.alone),
            db: setup.db,
            options: Arc::new(setup.options),
            envelope: setup.envelope,
            frame_options: HeaderValue::from_str(&setup.frame_options).unwrap_or(HeaderValue::from_static("DENY")),
            seeds: Arc::new(Mutex::new(HashMap::new())),
            now_playing: Arc::new(playing::NowPlaying::default()),
            transcoder,
            images,
            resizing: Arc::new(tokio::sync::Semaphore::new(RESIZES)),
            covers: Arc::new(tokio::sync::Semaphore::new(std::thread::available_parallelism().map_or(4, |cores| cores.get() / 2).max(4))),
            link_settings,
            public_signer: setup.public_signer,
            answered: AtomicU64::new(0),
            passed: AtomicU64::new(0),
            mirror: std::sync::OnceLock::new(),
            marked: std::sync::OnceLock::new(),
            renditions: std::sync::OnceLock::new(),
            scan: std::sync::OnceLock::new(),
            session_signer: std::sync::OnceLock::new(),
            asking: std::sync::OnceLock::new(),
            fields: std::sync::OnceLock::new(),
            fills: Arc::default(),
            wants: Arc::default(),
        }
    }

    /// The tags the scanner reads, which smart playlists' rules may name. Once: a second call changes nothing.
    pub fn set_tags(&self, tags: &crate::scanner::mappings::TagMappings) {
        let _ = self.fields.set(Arc::new(smart::Fields::new(tags)));
    }

    fn fields(&self) -> Arc<smart::Fields> {
        self.fields.get_or_init(|| Arc::new(smart::Fields::new(&crate::admin::maintenance::default_mappings()))).clone()
    }

    /// Lets the library ask Deezer about artists. Once: a second call changes nothing.
    pub fn set_deezer(&self, deezer: Arc<crate::deezer::Deezer>) {
        let _ = self.asking.set(artistinfo::Asking::new(self.db.clone(), deezer));
    }

    /// What is told, with the user's id, when a like, a rating or a play of theirs was written. Once: a second call changes
    /// nothing.
    pub fn set_marked(&self, marked: impl Fn(&str) + Send + Sync + 'static) {
        let _ = self.marked.set(Arc::new(marked));
    }

    /// Gives the library the R2 mirror. Once: a second call changes nothing.
    pub fn set_mirror(&self, mirror: Arc<crate::mirror::Mirror>) {
        let _ = self.mirror.set(mirror);
    }

    /// Gives the library the playback library handle. Once: a second call changes nothing.
    pub fn set_renditions(&self, renditions: Arc<crate::renditions::Renditions>) {
        let _ = self.renditions.set(renditions);
    }

    /// Scan control is the Rust scanner's: `getScanStatus` and `startScan` are answered here from now on, those signed
    /// with a web session (`jwt`) too, checked with the session secret (`session_signer`).
    pub fn set_scan(&self, scan: Arc<dyn crate::scan::ScanController>, session_signer: Option<crate::jwt::Signer>) {
        let _ = self.scan.set(scan);
        if let Some(signer) = session_signer {
            let _ = self.session_signer.set(signer);
        }
    }

    /// A scan method the Subsonic check leaves to Navidrome (signed with a web session, `jwt`, or a name no header can
    /// carry), while scan control is the Rust scanner's: it must not reach Navidrome, whose scanner would run. Checked
    /// as Go's `validateCredentials` checks a session: the token verified, its subject the user `u` names, made for the
    /// Subsonic API (`auth.CheckClaims`), not revoked; anything else is error 40.
    pub async fn scan_by_session(
        &self,
        subsonic: &crate::subsonic::Subsonic,
        client: std::net::IpAddr,
        method: &'static str,
        http_method: &str,
        params: &Params,
        headers: &HeaderMap,
    ) -> Response<Body> {
        let name = std::str::from_utf8(params.get("u")).unwrap_or("").to_string();
        let token = std::str::from_utf8(params.get("jwt")).unwrap_or("").to_string();
        // counted with failed passwords, under the same limit (Navidrome's `authenticate`)
        let user = subsonic.session_attempt(client, params.get("u"), self.session_user(&name, &token)).await;
        // the player is registered under the name as the request gives it (`checkRequiredParameters`' username)
        self.scan_answer(user, params.get("u"), client, method, http_method, params, headers).await
    }

    /// A scan method signed in under a name no header can carry (the Subsonic check signed it in), while scan control is
    /// the Rust scanner's: answered here as that user, the player under the name as the request gives it.
    pub async fn scan_signed_in(
        &self,
        user: SignedIn,
        client: std::net::IpAddr,
        method: &'static str,
        http_method: &str,
        params: &Params,
        headers: &HeaderMap,
    ) -> Response<Body> {
        self.scan_answer(Some(user), params.get("u"), client, method, http_method, params, headers).await
    }

    /// A scan method in a trusted proxy's name (`user_header`, which Navidrome would believe), while scan control is
    /// the Rust scanner's: answered here as that user; one the database does not have is error 40 (Navidrome would
    /// make the user, which is Navidrome's to do on a request it answers).
    pub async fn scan_by_proxy(
        &self,
        user_header: &HeaderValue,
        client: std::net::IpAddr,
        method: &'static str,
        http_method: &str,
        params: &Params,
        headers: &HeaderMap,
    ) -> Response<Body> {
        let name = String::from_utf8_lossy(user_header.as_bytes()).into_owned();
        let user = self.user_named(&name).await.map(|(user_id, user_name, _)| SignedIn { user_id, user_name });
        // the player is registered under the name as the proxy gives it (Navidrome's request username)
        self.scan_answer(user, user_header.as_bytes(), client, method, http_method, params, headers).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn scan_answer(
        &self,
        user: Option<SignedIn>,
        request_name: &[u8],
        client: std::net::IpAddr,
        method: &'static str,
        http_method: &str,
        params: &Params,
        headers: &HeaderMap,
    ) -> Response<Body> {
        let format = Format::of(params.get("f"), params.get("callback"));
        let (Some(scan), Some(user)) = (self.scan.get().cloned(), user) else {
            let failure = Payload::Error { code: respond::WRONG_CREDENTIALS, message: respond::WRONG_CREDENTIALS_MESSAGE };
            let (content_type, body) = respond::render(&self.envelope, &format, &failure);
            return self.response(content_type, body, headers, None, Vec::new());
        };
        // the player cookie is named after the user as the request names them (as Navidrome names it); beside Navidrome a
        // name no header can carry has a stand-in
        let names = [request_name, user.user_name.as_bytes(), b"-"];
        let user_header = if self.options.alone { request_name } else { names.into_iter().find(|name| HeaderValue::from_bytes(name).is_ok()).unwrap_or(b"-") };
        self.answered.fetch_add(1, Ordering::Relaxed);
        let request = Request { client, method, http_method, params, user: &user, user_header, headers };
        self.scanning(scan, &request).await
    }

    /// The user a web session's token signs in, as Go's `validateCredentials` checks it.
    async fn session_user(&self, name: &str, token: &str) -> Option<SignedIn> {
        let signer = self.session_signer.get()?;
        if name.is_empty() || token.is_empty() {
            return None;
        }
        let claims = signer.verify(token, chrono::Utc::now().timestamp()).ok()?;
        let (user_id, user_name, epoch) = self.user_named(name).await?;
        let valid = claims.subject == user_name && crate::jwt::check(&claims, &user_id, epoch, crate::jwt::AUDIENCE_SUBSONIC).is_ok();
        valid.then_some(SignedIn { user_id, user_name })
    }

    /// A user by name, as Navidrome's `FindByUsername` finds one (without case): id, name, token epoch.
    async fn user_named(&self, name: &str) -> Option<(String, String, i64)> {
        let name = name.to_string();
        self.db
            .read(move |conn| {
                use rusqlite::OptionalExtension;
                conn.query_row("SELECT id, user_name, token_epoch FROM user WHERE user_name = ?1 COLLATE NOCASE ORDER BY id LIMIT 1", [&name], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<i64>>(2)?.unwrap_or(0)))
                })
                .optional()
            })
            .await
            .ok()
            .flatten()
    }

    /// Whether `method` is answered here whatever its format: the scan methods, once scan control is the Rust
    /// scanner's.
    pub fn answers_always(&self, method: &str) -> bool {
        self.scan.get().is_some() && scanning::METHODS.contains(&method)
    }

    /// Whether the playback library is active (controls `sonusRenditions` in `getOpenSubsonicExtensions`).
    pub fn has_renditions(&self) -> bool {
        self.renditions.get().is_some()
    }

    /// The turns at reading covers' pictures (the tests take them all).
    #[doc(hidden)]
    pub fn cover_turns(&self) -> Arc<tokio::sync::Semaphore> {
        self.covers.clone()
    }

    /// What is playing now (the admin API's now-playing list and its event stream read it).
    pub fn now_playing(&self) -> Arc<playing::NowPlaying> {
        self.now_playing.clone()
    }

    /// Makes covers in the clients' sizes, for the R2 mirror.
    pub fn cover_sizes(&self) -> Arc<media::CoverSizes> {
        Arc::new(media::CoverSizes::new(self.options.clone(), self.images.clone()))
    }

    /// Shared transcoder handle (used by the playback library worker to find ffmpeg and yield to live transcodes).
    pub fn transcoder(&self) -> Arc<transcoder::Transcoder> {
        self.transcoder.clone()
    }

    /// How many requests were answered here, and how many of the library's methods went on to Navidrome.
    pub fn counts(&self) -> (u64, u64) {
        (self.answered.load(Ordering::Relaxed), self.passed.load(Ordering::Relaxed))
    }

    /// Answers a signed-in request to one of `METHODS`, or says why it is Navidrome's. Without Navidrome: always answers,
    /// a method this server does not have with `unsupported`.
    pub async fn handle(&self, request: Request<'_>) -> Answer {
        let method = request.method;
        if let Some(scan) = self.scan.get().filter(|_| scanning::METHODS.contains(&method)) {
            self.answered.fetch_add(1, Ordering::Relaxed);
            return Answer::Here(self.scanning(scan.clone(), &request).await);
        }
        if smart::edit::METHODS.contains(&method) {
            self.answered.fetch_add(1, Ordering::Relaxed);
            return Answer::Here(self.smart_editing(&request).await);
        }
        match self.answer(&request).await {
            Ok(response) => {
                self.answered.fetch_add(1, Ordering::Relaxed);
                Answer::Here(response)
            }
            Err(left) if self.options.alone => {
                self.answered.fetch_add(1, Ordering::Relaxed);
                debug!(method, why = left.why, "answered as there is no Navidrome to leave it to");
                let (code, message) = match left.alone.alone() {
                    Reply::Error { code, message } => (code, message),
                    // (nothing but errors is left from where these come)
                    _ => (respond::GENERIC, "Internal Server Error".to_string()),
                };
                let format = match SONUS_ONLY.contains(&method) {
                    true => Format::Json,
                    false => Format::of(request.params.get("f"), request.params.get("callback")),
                };
                // (as every cover that could not be read now: a client keeps what comes with a 200 as the cover)
                if method == "getCoverArt" {
                    return Answer::Here(self.cover_not_now(left.why, request.headers, &format));
                }
                Answer::Here(self.error(&format, code, &message, request.headers, None))
            }
            Err(Left { why, .. }) => {
                self.passed.fetch_add(1, Ordering::Relaxed);
                debug!(method, why, "the library leaves a request to Navidrome");
                Answer::Navidrome(why)
            }
        }
    }

    /// One of Subsonic's methods this server does not have, while there is no Navidrome: an error in the format asked for,
    /// so that an app can show why. Its code is the general one, which no client takes for a sign-in that is over, with the
    /// status 200 of every Subsonic error (Navidrome answers those it has not with 501 or 410 and plain text).
    pub fn unsupported(&self, method: &str, params: &Params, headers: &HeaderMap) -> Response<Body> {
        self.error(&Format::of(params.get("f"), params.get("callback")), respond::GENERIC, &unsupported(method), headers, None)
    }

    /// A Subsonic error in this format.
    fn error(&self, format: &Format, code: i32, message: &str, request: &HeaderMap, player: Option<&Player>) -> Response<Body> {
        let (content_type, body) = respond::render(&self.envelope, format, &Payload::Error { code, message });
        self.response(content_type, body, request, player, Vec::new())
    }

    /// `Scope::leave_if`, for what is found before a method runs or after: Err is Navidrome's.
    fn leave(&self, why: &'static str) -> Result<(), Left> {
        Left::when(&self.options, true, why).map_or(Ok(()), Err)
    }

    async fn answer(&self, request: &Request<'_>) -> Result<Response<Body>, Left> {
        let Request { client: address, method, http_method, params, user, user_header, headers } = *request;
        if !answers(method) {
            return Err(Left::error("not a method answered here", respond::GENERIC, unsupported(method)));
        }
        // a cover is a picture whatever format the request names, and Navidrome registers no player for it
        let cover = method == "getCoverArt";
        let sonus_only = SONUS_ONLY.contains(&method);
        let writing = writes::METHODS.contains(&method);
        let asked = Format::of(params.get("f"), params.get("callback"));
        let json = asked == Format::Json || sonus_only;
        // what errors are written in: another format than JSON is Navidrome's, while there is one
        let format = if json || !self.options.alone { Format::Json } else { asked };
        let only_json = |player: Option<&Player>| self.error(&format, respond::GENERIC, "this server answers in JSON only (f=json)", headers, player);
        if !MEDIA.contains(&method) && !json {
            self.leave("not JSON")?;
            // refused before anything is done: told of an error, a client would write once more
            if writing {
                return Ok(only_json(None));
            }
        }
        let client = String::from_utf8_lossy(params.get("c"));
        if matches!(client, std::borrow::Cow::Owned(_)) {
            self.leave("a client name that is not text")?;
        }
        let player = if cover || sonus_only {
            None
        } else {
            // Navidrome registers the player before the method runs (getPlayer), and answers with its cookie
            let registration = Registration { user_id: &user.user_id, user_name: user_header, client: params.get("c"), headers };
            let player = self.players.register(registration).await;
            if player.is_none() {
                self.leave("no player registered here: Navidrome's")?;
            }
            // (a write's answer holds no song: the player's transcoding and real paths do not matter to it; a stream
            // looks at the player's settings itself)
            let reading = !writing && !MEDIA.contains(&method);
            // (without Navidrome a transcoding matters to playback alone: an error here would close the library to the device)
            if reading && player.as_ref().is_some_and(|player| player.transcodes) {
                self.leave("the player has a transcoding set")?;
            }
            if reading && !entities::REAL_PATHS && player.as_ref().is_some_and(|player| player.report_real_path) {
                self.leave("the player reports real paths, which Go builds by this system's rules")?;
            }
            player
        };
        // what an artist's page shows is asked for first, when it is not known yet
        if let (true, Some(asking), Ok(id)) = (json && method == "getArtistInfo2", self.asking.get(), std::str::from_utf8(params.get("id"))) {
            asking.before_answer(id).await;
        }
        // a smart playlist is filled anew first, when that is due
        if let (true, Ok(id)) = (json && method == "getPlaylist", std::str::from_utf8(params.get("id"))) {
            self.fills.when_due(&self.db, &self.options, &self.fields(), &user.user_id, id).await;
        }
        let report_real_path = player.as_ref().is_some_and(|player| player.report_real_path);
        let if_none_match = headers.get(header::IF_NONE_MATCH).and_then(|value| value.to_str().ok()).map(str::to_string);

        // the client a session is kept for: the web UI's unique id (header, else its cookie), else the player
        let client_id = headers
            .get("x-nd-client-unique-id")
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| cookie(headers, "X-ND-Client-Unique-Id"))
            .or_else(|| player.as_ref().map(|player| player.id.clone()))
            .unwrap_or_default();
        let player_id = player.as_ref().map(|player| player.id.clone()).unwrap_or_default();
        // a cover whose picture has to be read takes a turn for that, and is answered anew with it. The turn is held until the
        // answer is made, by the task that reads, too, which goes on when the client has left
        let cover_by = tokio::time::Instant::now() + COVER_WAIT;
        let mut turn = None;
        let (reply, _turn) = loop {
            let (db, options, seeds, now_playing, transcoder, images) =
                (self.db.clone(), self.options.clone(), self.seeds.clone(), self.now_playing.clone(), self.transcoder.clone(), self.images.clone());
            let (user_id, client, params, if_none_match) = (user.user_id.clone(), client.to_string(), params.clone(), if_none_match.clone());
            let (http_method_owned, request_headers, player_owned) = (http_method.to_string(), headers.clone(), player.clone());
            let (client_id, player_id) = (client_id.clone(), player_id.clone());
            // (they lead to Navidrome's own pages, and go with them)
            let image_links = if options.alone { None } else { links::for_request(self.public_signer.as_ref(), &self.link_settings, headers) };
            // the mirror while its bucket answers; a request that asks for it, from where the owner allows, may be sent
            let mirror = self.mirror.get().filter(|mirror| mirror.health.ok()).cloned();
            let renditions = self.renditions.get().cloned();
            let marked = self.marked.get().filter(|_| MARKING.contains(&method)).cloned();
            let away = params.get(MIRROR_PARAM) == b"1" && self.mirror.get().is_some_and(|mirror| mirror.away(address));
            let redirect = away && mirror.is_some();
            let has_turn = turn.is_some();
            let reply = tokio::task::spawn_blocking(move || {
                let (wanted, covers_gone) = <(std::cell::RefCell<_>, std::cell::RefCell<Vec<String>>)>::default();
                let find = |conn: &rusqlite::Connection| {
                    let Some(viewer) = Viewer::load(conn, &user_id)? else {
                        let refused = Reply::error(respond::WRONG_CREDENTIALS, respond::WRONG_CREDENTIALS_MESSAGE);
                        return Ok(Ok(Reply::left("the user is gone", refused)));
                    };
                    let scope = Scope {
                        conn,
                        viewer: &viewer,
                        options: &options,
                        params: &params,
                        context: entities::Context { options: &options, client: &client, report_real_path, image_links: image_links.as_ref() },
                        seeds: &seeds,
                        if_none_match: if_none_match.as_deref(),
                        now_playing: &now_playing,
                        client_id: &client_id,
                        player_id: &player_id,
                        player: player_owned.as_ref(),
                        http_method: &http_method_owned,
                        headers: &request_headers,
                        transcoder: &transcoder,
                        images: images.as_deref(),
                        mirror: mirror.as_deref(),
                        renditions: renditions.as_deref(),
                        redirect,
                        away,
                        wanted: &wanted,
                        has_turn,
                        covers_gone: &covers_gone,
                    };
                    Ok(browse::answer(method, &scope))
                };
                // without Navidrome nothing is left to it from here on: the answer it is, a write's too, kept or not
                let run = |conn: &rusqlite::Connection| find(conn).map(|reply| if options.alone { reply.map(Reply::alone) } else { reply });
                // a write: one BEGIN IMMEDIATE transaction, committed when the method answers, rolled back when it fails
                let reply = if writing {
                    // kept when the method did what it was asked; an error or a request left to Navidrome, which then does
                    // the whole write itself, leaves nothing behind
                    let mut changed = false;
                    let write = |tx: &rusqlite::Transaction| {
                        let changes = || tx.query_row("SELECT total_changes()", [], |row| row.get::<_, i64>(0));
                        let before = changes()?;
                        let reply = run(tx)?;
                        changed = changes()? != before;
                        Ok(reply)
                    };
                    let reply = db.write_blocking_if(write, |reply| matches!(reply, Ok(Reply::Ok { .. })));
                    // here, where it is written: the client may be gone by now, and the other devices are to hear of it all the same
                    if let (Ok(Ok(Reply::Ok { .. })), true, Some(marked)) = (&reply, changed, &marked) {
                        marked(&user_id);
                    }
                    if matches!(reply, Ok(Ok(Reply::Ok { .. }))) {
                        for file in covers_gone.take() {
                            crate::admin::playlists::remove_uploaded_image(std::path::Path::new(&options.data_folder), "playlist", &file);
                        }
                    }
                    reply
                } else {
                    db.read_blocking(run)
                };
                reply.map(|reply| reply.map(|reply| (reply, wanted.into_inner(), turn)))
            })
            .await;
            let (reply, had) = match reply {
                Ok(Ok(Ok((reply, wanted, turn)))) => {
                    if !matches!(reply, Reply::Navidrome(_) | Reply::Turn) {
                        self.wants.add(&self.db, wanted);
                    }
                    (reply, turn)
                }
                Ok(Ok(Err(QueryError::Unreadable(what)))) => {
                    warn!(method, what, "the library cannot read a row as Navidrome does");
                    return Err(Left::error("a row this server does not read as Navidrome does", respond::GENERIC, UNREADABLE));
                }
                Ok(Ok(Err(QueryError::Sqlite(e)))) => {
                    warn!(method, error = %e, "the library could not read the database");
                    return Err(Left::error("the database could not be read", respond::GENERIC, UNREADABLE));
                }
                Ok(Err(e)) => {
                    warn!(method, error = %e, "the library could not read the database");
                    return Err(Left::error("the database could not be read", respond::GENERIC, UNREADABLE));
                }
                Err(_) => return Err(Left::error("the database task did not finish", respond::GENERIC, UNREADABLE)),
            };
            if !matches!(reply, Reply::Turn) {
                break (reply, had);
            }
            turn = match tokio::time::timeout_at(cover_by, self.covers.clone().acquire_owned()).await {
                Ok(Ok(turn)) => Some(turn),
                _ => return Ok(self.cover_not_now("too many covers at once", headers, &format)),
            };
        };
        match reply {
            Reply::Navidrome(left) => Err(left),
            Reply::Turn => Err(Left::error("a cover that asks for a turn twice", respond::GENERIC, "the cover could not be read")),
            Reply::Media(media) => Ok(self.media(media, headers, player.as_ref())),
            Reply::Transcode(pending) => match self.transcode(*pending, headers, player.as_ref(), json, &format).await {
                // Navidrome, which knows no quality, plays the file as it is where ffmpeg gives nothing; so does this server
                // without it. Asked once more, for the original: nothing of it is transcoded
                Err(left) if self.options.alone && asks_for_a_quality_alone(params) => {
                    debug!(why = left.why, "the original is played instead");
                    let original = params.with("sonusQuality", b"original").with("timeOffset", b"").with("maxBitRate", b"");
                    Box::pin(self.answer(&Request { params: &original, ..*request })).await
                }
                answer => answer,
            },
            Reply::Resize(pending) => Ok(self.resize(*pending, headers, cover_by, &format).await),
            Reply::Redirect { link, headers: extra } => self.redirect(&link, extra, headers, player.as_ref()),
            Reply::Error { code, message } => {
                if !json {
                    self.leave("an error answer in a format other than JSON")?;
                }
                Ok(self.error(&format, code, &message, headers, player.as_ref()))
            }
            // (without Navidrome: the one answer in every format, so that an app that does not speak JSON can connect and say
            // what is wrong)
            Reply::Ok { .. } if !json && method == "ping" => {
                let (content_type, body) = respond::render_member(&self.envelope, &format, "", "");
                Ok(self.response(content_type, body, headers, player.as_ref(), Vec::new()))
            }
            Reply::Ok { .. } if !json => Ok(only_json(player.as_ref())),
            Reply::Ok { members, headers: extra } => Ok(self.response("application/json", self.envelop(&members), headers, player.as_ref(), extra)),
            Reply::Bytes { content_type, body, headers: extra } => Ok(self.picture(StatusCode::OK, Some(content_type), body, headers, extra)),
            Reply::NotModified { headers: extra } => Ok(self.picture(StatusCode::NOT_MODIFIED, None, Vec::new(), headers, extra)),
        }
    }

    /// `getScanStatus` and `startScan` from the Rust scanner's scan control, in the format asked for (`scanning.rs`),
    /// with the player Navidrome's `getPlayer` registers first.
    async fn scanning(&self, scan: Arc<dyn crate::scan::ScanController>, request: &Request<'_>) -> Response<Body> {
        let Request { method, params, user, user_header, headers, .. } = *request;
        let format = Format::of(params.get("f"), params.get("callback"));
        let registration = Registration { user_id: &user.user_id, user_name: user_header, client: params.get("c"), headers };
        let player = self.players.register(registration).await;
        let result = if method == "startScan" {
            let user_id = user.user_id.clone();
            let found = self
                .db
                .read(move |conn| {
                    let admin: bool = conn.query_row("SELECT is_admin FROM user WHERE id = ?1", [&user_id], |r| r.get(0)).unwrap_or(false);
                    let mut statement = conn.prepare("SELECT library_id FROM user_library WHERE user_id = ?1")?;
                    let libraries = statement.query_map([&user_id], |r| r.get::<_, i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
                    let all: i64 = conn.query_row("SELECT count(*) FROM library", [], |r| r.get(0))?;
                    Ok((admin, libraries, all))
                })
                .await;
            match found {
                Ok((admin, libraries, all)) => scanning::start(&scan, params, admin, &libraries, all, &user.user_name).await,
                Err(e) => {
                    warn!(error = %e, "startScan: the user could not be read");
                    Err((respond::GENERIC, "Internal error".to_string()))
                }
            }
        } else {
            scanning::get_status(&scan).await
        };
        let (content_type, body) = scanning::render(&self.envelope, &format, &result);
        self.response(content_type, body, headers, player.as_ref(), Vec::new())
    }

    /// A smart playlist's rules read, tried out or saved (`smart/edit.rs`): always JSON, as Sonus's other methods.
    async fn smart_editing(&self, request: &Request<'_>) -> Response<Body> {
        let Request { method, params, user, headers, .. } = *request;
        match self.fills.edit(&self.db, &self.options, &self.fields(), &user.user_id, method, params).await {
            Ok(members) => self.response("application/json", self.envelop(&members), headers, None, Vec::new()),
            Err(why) => {
                let (code, message) = why.error();
                let (content_type, body) = respond::render(&self.envelope, &Format::Json, &Payload::Error { code, message: &message });
                self.response(content_type, body, headers, None, Vec::new())
            }
        }
    }

    /// A successful answer: Navidrome's envelope around the method's members.
    fn envelop(&self, members: &str) -> Vec<u8> {
        let e = &self.envelope;
        let mut out = String::with_capacity(members.len() + 160);
        out.push_str("{\"subsonic-response\":{\"status\":\"ok\",\"version\":");
        json::string(&mut out, &e.version);
        out.push_str(",\"type\":");
        json::string(&mut out, &e.kind);
        out.push_str(",\"serverVersion\":");
        json::string(&mut out, &e.server_version);
        if e.open_subsonic {
            out.push_str(",\"openSubsonic\":true");
        }
        if !members.is_empty() {
            out.push(',');
            out.push_str(members);
        }
        out.push_str("}}");
        out.into_bytes()
    }

    /// The answer as Navidrome sends it: its usual headers, the player's cookie, and compressed when the client
    /// takes gzip (Navidrome compresses every JSON answer).
    fn response(
        &self,
        content_type: &'static str,
        body: Vec<u8>,
        request: &HeaderMap,
        player: Option<&Player>,
        extra: Vec<(HeaderName, HeaderValue)>,
    ) -> Response<Body> {
        let gzip = accepts_gzip(request);
        let body = if gzip { compress(&body).unwrap_or(body) } else { body };
        let mut response = Response::new(Full::new(Bytes::from(body)).map_err(|never| match never {}).boxed());
        let h = response.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        respond::navidrome_headers(h, request, &self.frame_options);
        if gzip {
            h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            h.append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        }
        if let Some(player) = player {
            h.insert(header::SET_COOKIE, player.cookie.clone());
        }
        for (name, value) in extra {
            insert_or_merge_header(h, name, value);
        }
        if cfg!(debug_assertions) {
            h.insert(ANSWERED_HEADER, HeaderValue::from_static("rust"));
        }
        response
    }
}

/// Inserts a response header, merging comma-separated `Access-Control-Expose-Headers` lists without duplicates so
/// extra `X-Sonus-*` headers never overwrite Navidrome's own exposed headers.
fn insert_or_merge_header(headers: &mut HeaderMap, name: HeaderName, value: HeaderValue) {
    if name == header::ACCESS_CONTROL_EXPOSE_HEADERS {
        if let (Some(existing), Ok(add)) = (headers.get(&name).and_then(|v| v.to_str().ok()), value.to_str()) {
            let mut merged: Vec<String> = existing.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            for item in add.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if !merged.iter().any(|m| m.eq_ignore_ascii_case(item)) {
                    merged.push(item.to_string());
                }
            }
            if let Ok(combined) = HeaderValue::from_str(&merged.join(", ")) {
                headers.insert(name, combined);
                return;
            }
        }
    }
    headers.insert(name, value);
}

/// Go's `bufferBeforeChunkingSize`: an answer that ends within it goes out with its length.
const GO_UNCHUNKED: usize = 2048;

/// How much of a song's file is read at a time.
const CHUNK: u64 = 64 << 10;

/// The transcoder's settings from Navidrome's: ffmpeg where Navidrome would find it, the cache in a folder of this
/// server's own beside Navidrome's caches.
fn transcoder_settings(options: &LibraryOptions) -> transcoder::Settings {
    let program = if options.ffmpeg_path.trim().is_empty() { "ffmpeg" } else { options.ffmpeg_path.trim() };
    let caches = if options.cache_folder.is_empty() { std::path::Path::new(&options.data_folder).join("cache") } else { options.cache_folder.clone().into() };
    transcoder::Settings {
        ffmpeg: transcoder::find_program(program),
        cache: transcoder::cache_size(&options.transcoding_cache_size).map(|size| (caches.join("sonus-transcoding"), size)),
        max_concurrent: options.transcode_max_concurrent.max(0) as usize,
        max_per_user: options.transcode_max_per_user.max(0) as usize,
        enable_cancellation: options.transcode_enable_cancellation,
    }
}

/// How many covers are resized at once: each decode may take up to `resize::MAX_PIXELS` × 4 bytes.
const RESIZES: usize = 2;

/// How long a cover waits for its turn and its resize together before the client is told to ask again (Navidrome's
/// `DevArtworkThrottleBacklogTimeout`).
const COVER_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// The cache of covers resized here: `<CacheFolder>/sonus-images`, `ImageCacheSize` (Navidrome's; `0`: none).
fn images_cache(options: &LibraryOptions) -> Option<Arc<filecache::Cache>> {
    let caches = if options.cache_folder.is_empty() { std::path::Path::new(&options.data_folder).join("cache") } else { options.cache_folder.clone().into() };
    transcoder::cache_size(&options.image_cache_size).map(|size| Arc::new(filecache::Cache::new(caches.join("sonus-images"), size)))
}

/// A running transcode's output, as it comes.
fn transcode_body(held: Vec<u8>, output: tokio::sync::mpsc::Receiver<transcoder::Chunk>) -> Body {
    use futures_util::StreamExt;
    let first = (!held.is_empty()).then(|| Ok::<_, std::io::Error>(Bytes::from(held)));
    let rest = futures_util::stream::unfold(output, |mut output| async move { Some((output.recv().await?, output)) });
    let chunks =
        StreamExt::map(futures_util::stream::iter(first).chain(rest), |chunk| chunk.map(hyper::body::Frame::data).map_err(crate::gateway::BoxError::from));
    BodyExt::boxed(http_body_util::StreamBody::new(chunks))
}

/// The bytes of an open file, `length` of them from where it stands, read as they are sent.
fn file_body(file: std::fs::File, length: u64) -> Body {
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::File::from_std(file);
    let chunks = futures_util::stream::unfold((file, length), |(mut file, left)| async move {
        if left == 0 {
            return None;
        }
        let mut buf = vec![0u8; left.min(CHUNK) as usize];
        match file.read(&mut buf).await {
            Ok(0) => Some((Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into()), (file, 0))),
            Ok(read) => {
                buf.truncate(read);
                Some((Ok(hyper::body::Frame::data(Bytes::from(buf))), (file, left - read as u64)))
            }
            // the answer has begun: ending it short is the only way left to say so, as Go does
            Err(e) => Some((Err(crate::gateway::BoxError::from(e)), (file, 0))),
        }
    });
    http_body_util::StreamBody::new(chunks).boxed()
}

impl Library {
    /// No cover now: 503, to be asked for again. Not the placeholder: some clients keep whatever comes with a 200.
    fn cover_not_now(&self, why: &'static str, request: &HeaderMap, format: &Format) -> Response<Body> {
        warn!(why, "a cover could not be made in time: the client is to ask again");
        let (content_type, body) =
            respond::render(&self.envelope, format, &Payload::Error { code: respond::GENERIC, message: "too busy, please retry shortly" });
        let extra = vec![(header::RETRY_AFTER, HeaderValue::from_static("5")), (header::CACHE_CONTROL, HeaderValue::from_static("no-store"))];
        let mut response = self.response(content_type, body, request, None, extra);
        *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
        response
    }

    /// A cover resized here (`resizedItem.Reader`): the new bytes, or the original's where Navidrome keeps it as it
    /// is, kept in the cache under the representation's key either way, sent with the picture's headers.
    async fn resize(&self, pending: media::PendingResize, request: &HeaderMap, by: tokio::time::Instant, format: &Format) -> Response<Body> {
        let Ok(Ok(permit)) = tokio::time::timeout_at(by, self.resizing.clone().acquire_owned()).await else {
            return self.cover_not_now("every resize is busy for too long", request, format);
        };
        let media::PendingResize { original, size, square, quality, key, headers, cover } = pending;
        let made = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            match resize::resize(&original, size, square, quality) {
                resize::Resized::Bytes(bytes) => bytes,
                resize::Resized::Original => original,
            }
        })
        .await;
        let Ok(made) = made else { return self.cover_not_now("the resize did not finish", request, format) };
        let content_type = media::content_type(&made);
        if let Some(cache) = &self.images {
            if let Some(mut entry) = cache.clone().begin(&key) {
                if entry.write(&made).await {
                    entry.finish().await;
                }
            }
        }
        // the size a client uses goes up to the mirror too, for the next client sent there
        if let Some(mirror) = self.mirror.get().filter(|_| !cover.is_empty()) {
            mirror.offer_resized(key.strip_prefix("h-").unwrap_or(&key), &cover, &made, content_type);
        }
        self.picture(StatusCode::OK, Some(content_type), made, request, headers)
    }

    /// `302 Found` to the mirror: the presigned link as `Location`, never stored by anyone between (it opens the
    /// object), with Navidrome's usual headers and the player's cookie.
    fn redirect(&self, link: &str, extra: Vec<(HeaderName, HeaderValue)>, request: &HeaderMap, player: Option<&Player>) -> Result<Response<Body>, Left> {
        // a link is ASCII by its making; were it not, the request is Navidrome's
        let location = HeaderValue::from_str(link)
            .map_err(|_| Left::error("a mirror link that is no header value", respond::GENERIC, "the backup copy has no address"))?;
        let mut response = Response::new(Full::new(Bytes::new()).map_err(|never| match never {}).boxed());
        *response.status_mut() = StatusCode::FOUND;
        let h = response.headers_mut();
        respond::navidrome_headers(h, request, &self.frame_options);
        h.insert(header::LOCATION, location);
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
        h.extend(extra);
        if let Some(player) = player {
            h.insert(header::SET_COOKIE, player.cookie.clone());
        }
        if cfg!(debug_assertions) {
            h.insert(ANSWERED_HEADER, HeaderValue::from_static("rust"));
        }
        Ok(response)
    }

    /// A transcode as Navidrome sends one it has not cached (`Stream.Serve`, not seekable): as it comes, without
    /// ranges; over a cap, Navidrome's 429; ffmpeg failing before its first byte, Navidrome's to answer.
    async fn transcode(
        &self,
        pending: stream::Pending,
        request: &HeaderMap,
        player: Option<&Player>,
        json: bool,
        format: &Format,
    ) -> Result<Response<Body>, Left> {
        let output = match self.transcoder.start(pending.job).await {
            Ok(output) => output,
            Err(transcoder::Refused::Busy) => {
                if !json {
                    self.leave("too many transcodes, answered in a format other than JSON")?;
                }
                let message = "too many concurrent transcodes, please retry shortly";
                let (content_type, body) = respond::render(&self.envelope, format, &Payload::Error { code: 0, message });
                let retry = vec![(header::RETRY_AFTER, HeaderValue::from_static("5"))];
                let mut response = self.response(content_type, body, request, player, retry);
                *response.status_mut() = StatusCode::TOO_MANY_REQUESTS;
                return Ok(response);
            }
            Err(transcoder::Refused::Failed) => {
                return Err(Left::error("ffmpeg failed before its first byte: Navidrome's error", respond::GENERIC, stream::NOT_TRANSCODED));
            }
        };
        let mut headers = vec![
            (HeaderName::from_static("x-content-duration"), HeaderValue::from_str(&pending.duration).expect("digits")),
            (header::ACCEPT_RANGES, HeaderValue::from_static("none")),
            (header::CONTENT_TYPE, HeaderValue::from_static(pending.content_type)),
        ];
        headers.extend(pending.extra_headers);
        if let Some(length) = pending.length {
            headers.push((header::CONTENT_LENGTH, HeaderValue::from(length)));
        }
        // a HEAD lets the transcode go on into the cache, as Navidrome drains it; nobody reads it here
        let body = if pending.head {
            drop(output);
            stream::MediaBody::Empty
        } else {
            // Go's server holds the first 2048 bytes of an answer (bufferBeforeChunkingSize): an output that ends
            // within them goes out with its length, a longer one in chunks
            let mut output = output;
            let mut held = Vec::new();
            let mut ended = false;
            while held.len() <= GO_UNCHUNKED {
                match output.recv().await {
                    Some(Ok(bytes)) => held.extend_from_slice(&bytes),
                    Some(Err(_)) => {
                        return Err(Left::error("ffmpeg failed within the first bytes: Navidrome's error", respond::GENERIC, stream::NOT_TRANSCODED));
                    }
                    None => {
                        ended = true;
                        break;
                    }
                }
            }
            if ended && pending.length.is_none() {
                headers.push((header::CONTENT_LENGTH, HeaderValue::from(held.len())));
                stream::MediaBody::Text(held)
            } else {
                stream::MediaBody::Held(held, output)
            }
        };
        Ok(self.media(stream::Media { status: StatusCode::OK, headers, body }, request, player))
    }

    /// A song's file as Navidrome sends it (stream.rs): its status and headers, Navidrome's usual ones, the player's
    /// cookie; never compressed.
    fn media(&self, media: stream::Media, request: &HeaderMap, player: Option<&Player>) -> Response<Body> {
        let body = match media.body {
            stream::MediaBody::Empty => Full::new(Bytes::new()).map_err(|never| match never {}).boxed(),
            stream::MediaBody::Text(text) => Full::new(Bytes::from(text)).map_err(|never| match never {}).boxed(),
            stream::MediaBody::File { file, length, .. } => file_body(file, length),
            stream::MediaBody::Transcode(output) => transcode_body(Vec::new(), output),
            stream::MediaBody::Held(held, output) => transcode_body(held, output),
        };
        let mut response = Response::new(body);
        *response.status_mut() = media.status;
        let h = response.headers_mut();
        respond::navidrome_headers(h, request, &self.frame_options);
        if let Some(player) = player {
            h.insert(header::SET_COOKIE, player.cookie.clone());
        }
        for (name, value) in media.headers {
            insert_or_merge_header(h, name, value);
        }
        if cfg!(debug_assertions) {
            h.insert(ANSWERED_HEADER, HeaderValue::from_static("rust"));
        }
        response
    }

    /// A picture as Navidrome sends it: never compressed, and without a length (Navidrome streams it: the body
    /// is chunked), with Navidrome's usual headers and the picture's own.
    fn picture(
        &self,
        status: StatusCode,
        content_type: Option<&'static str>,
        body: Vec<u8>,
        request: &HeaderMap,
        extra: Vec<(HeaderName, HeaderValue)>,
    ) -> Response<Body> {
        let body: Body = if status == StatusCode::NOT_MODIFIED {
            Full::new(Bytes::new()).map_err(|never| match never {}).boxed()
        } else if body.len() <= GO_UNCHUNKED {
            // a picture within Go's 2048-byte buffer goes out with its length, as Go's server sends it
            Full::new(Bytes::from(body)).map_err(|never| match never {}).boxed()
        } else {
            // a stream of one piece has no length to declare
            let piece = futures_util::stream::once(async move { Ok::<_, crate::gateway::BoxError>(hyper::body::Frame::data(Bytes::from(body))) });
            http_body_util::StreamBody::new(piece).boxed()
        };
        let mut response = Response::new(body);
        *response.status_mut() = status;
        let h = response.headers_mut();
        if let Some(content_type) = content_type {
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        }
        respond::navidrome_headers(h, request, &self.frame_options);
        for (name, value) in extra {
            insert_or_merge_header(h, name, value);
        }
        if cfg!(debug_assertions) {
            h.insert(ANSWERED_HEADER, HeaderValue::from_static("rust"));
        }
        response
    }
}

/// Whether the client takes gzip, as Navidrome's compression middleware (chi's) reads `Accept-Encoding`: any entry
/// naming gzip, whatever its weight.
fn accepts_gzip(request: &HeaderMap) -> bool {
    request.get_all(header::ACCEPT_ENCODING).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).any(|entry| entry.contains("gzip"))
}

/// gzip at level 5, Navidrome's.
fn compress(body: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::with_capacity(body.len() / 4 + 64), flate2::Compression::new(5));
    encoder.write_all(body).ok()?;
    encoder.finish().ok()
}

/// A request cookie's value (Go: `r.Cookie(name)`).
fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get_all(header::COOKIE).iter().filter_map(|value| value.to_str().ok()).flat_map(|value| value.split(';')).find_map(|pair| {
        let (key, value) = pair.trim().split_once('=')?;
        (key == name && !value.is_empty()).then(|| value.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn gzip_is_used_when_the_client_takes_it() {
        let mut headers = HeaderMap::new();
        assert!(!accepts_gzip(&headers));
        headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        assert!(!accepts_gzip(&headers));
        headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("br, gzip;q=0.5, deflate"));
        assert!(accepts_gzip(&headers));
        let body = br#"{"subsonic-response":{"status":"ok"}}"#.repeat(40);
        let packed = compress(&body).unwrap();
        assert!(packed.len() < body.len() / 4);
        let mut unpacked = Vec::new();
        flate2::read::GzDecoder::new(&packed[..]).read_to_end(&mut unpacked).unwrap();
        assert_eq!(unpacked, body);
    }

    #[test]
    fn a_seeded_order_changes_with_the_seed_only() {
        assert_eq!(seeded_order(1, "a"), seeded_order(1, "a"));
        assert_ne!(seeded_order(1, "a"), seeded_order(2, "a"));
        assert_ne!(seeded_order(1, "a"), seeded_order(1, "b"));
    }

    #[test]
    fn only_the_listed_methods_are_answered_here() {
        assert!(answers("ping"));
        assert!(answers("getAlbumList2"));
        assert!(!answers("getAlbumList"));
        assert!(answers("stream"));
        assert!(!answers("download"));
        for method in METHODS {
            assert!(crate::subsonic::protected_method(method).is_some(), "{method} is one of Navidrome's protected methods");
        }
    }
}
