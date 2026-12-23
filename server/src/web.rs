//! The web client (`web/`), served by the gateway itself at `{base_path}/` (docs/sonus-admin.md 7), and the switch that
//! retires Navidrome's own interface (`SONUS_RETIRE_LEGACY_UI`, 8).
//!
//! - What is served: `{base}/` and `{base}/index.html` (the page), `{base}/config.js` (made here: the page's server is
//!   the one that serves it), and the files under `{base}/src/`, `{base}/vendor/` and `{base}/assets/`. Nothing else:
//!   every other path is Navidrome's as before (`/rest`, `/api`, `/app`, `/share` …) or the gateway's (`/auth`,
//!   `/sonus/v1`). There is no fallback to the page for an unknown path (the client's routes are after `#`).
//! - A file is GET or HEAD only. Its path is checked piece by piece (letters, digits, `-`, `_`, `.`; no piece that is
//!   empty or begins with a dot, so no `..` and no hidden file; no `%`, `\`, control character), has to end in a type
//!   this server knows, and once resolved (links followed) has to be a plain file inside its folder.
//! - Caching: `config.js` is never kept (`no-store`); every other file is asked again each time (`no-cache`) with a
//!   strong ETag (its size and modification time), answered `304` while unchanged. The files carry no hash in their
//!   names, so an image upgraded under a browser does not mix old and new modules.
//! - Every answer here says `nosniff`, `no-referrer`, the frame rule (`HTTPHeaders.FrameOptions`, Navidrome's) and a
//!   Content-Security-Policy that lets the page reach only its own origin, apart from audio and connections over
//!   https (the R2 mirror's redirects) and WebSockets (Sonus Connect).
//! - Retired (the switch on): `{base}/api` and below answer 404 (JSON, as Navidrome's API errors are), `{base}/app` and
//!   `{base}/app/` go to `{base}/` (302, for bookmarks; the base as written, under another spelling 404), anything
//!   else under `{base}/app/` is 404, and so are the share pages, `{base}/share` and everything below it, Navidrome's
//!   public pictures under `/share/img/` included (JSON; the owner's decision, 2026-12-02). None of it reaches
//!   Navidrome, under any spelling of the path or the base (`/m%C3%BAsica` for `/música`, `/m%75sic` for `/music`).
//!   `/rest` and the scanner are untouched.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Method, Response, StatusCode};

use crate::gateway::Body;

/// Where the image puts the web client (server/Dockerfile).
pub const IMAGE_WEB_DIR: &str = "/app/web";

/// The page's rules (docs/sonus-admin.md 7.4); `frame-ancestors` follows the frame option (`frame_ancestors`).
const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https://*.r2.cloudflarestorage.com; \
                   media-src 'self' blob: https:; connect-src 'self' ws: wss: https:; object-src 'none'; base-uri 'self'; \
                   form-action 'self'";

/// The web client, as served.
#[derive(Debug)]
pub struct Web {
    /// The folder of `index.html`, `src/` and `vendor/` (resolved); none: `SONUS_WEB_DIR` named one that could not be
    /// opened, and the web client's paths say it is not available (the owner's decision, 2026-12-02: the server runs on).
    root: Option<PathBuf>,
    /// The icons (`assets/`): the folder's own, or the repository's beside it (`web/` and `assets/` side by side, as
    /// in a checkout); none: no icons.
    assets: Option<PathBuf>,
    /// `BaseURL`'s path, without a trailing slash: `/music`, or empty.
    base: String,
    /// `X-Frame-Options` (Navidrome's `HTTPHeaders.FrameOptions`); empty: none.
    frame_options: String,
    /// `SONUS_RETIRE_LEGACY_UI`.
    retired: bool,
}

/// What the settings come to (`SONUS_WEB_DIR`, else the image's folder; `SONUS_RETIRE_LEGACY_UI`): the web client to
/// serve, if any, and what to log when the folder named could not be served (its paths then say the web client is not
/// available, and the server runs on: the owner's decision, 2026-12-02). An error stops the server: the switch on
/// without a web client served, where `/app/` would send browsers to Navidrome's `/`, which sends them back.
pub fn from_settings(dir: Option<PathBuf>, base_path: &str, frame_options: &str, retire: bool) -> Result<(Option<Web>, Option<String>), String> {
    let (web, problem) = find(dir, base_path, frame_options, retire);
    if retire && !web.as_ref().is_some_and(Web::available) {
        return Err(match problem {
            Some(e) => format!("{e}: SONUS_RETIRE_LEGACY_UI needs the web client served here"),
            None => "SONUS_RETIRE_LEGACY_UI needs the web client served here (SONUS_WEB_DIR, or the image's /app/web)".into(),
        });
    }
    Ok((web, problem))
}

/// `from_settings` without Navidrome (`SONUS_NAVIDROME=off`): its interface is gone, so nothing sends a browser round in
/// circles, and the server runs without a web client too: the apps need none.
pub fn without_navidrome(dir: Option<PathBuf>, base_path: &str, frame_options: &str) -> (Option<Web>, Option<String>) {
    find(dir, base_path, frame_options, true)
}

/// The web client of the folder named, else the image's; and why the one named is not served.
fn find(dir: Option<PathBuf>, base_path: &str, frame_options: &str, retired: bool) -> (Option<Web>, Option<String>) {
    match dir.or_else(Web::image_dir) {
        Some(dir) => match Web::open(&dir, base_path, frame_options, retired) {
            Ok(web) => (Some(web), None),
            Err(e) => (Some(Web::unavailable(base_path, frame_options)), Some(e)),
        },
        None => (None, None),
    }
}

/// What a path is here.
#[derive(Debug, PartialEq, Eq)]
enum Target {
    /// Somewhere else (`{base}` without its slash, or the retired interface's own page).
    Redirect(String),
    ConfigJs,
    /// A file: in the web folder, or among the icons.
    File {
        icons: bool,
        path: String,
    },
    /// Nothing here: a retired path, or no file.
    Gone(Gone),
}

/// What is not here.
#[derive(Debug, PartialEq, Eq)]
enum Gone {
    /// The retired interface's API (JSON, as its errors are).
    Api,
    /// The retired share pages (JSON too).
    Share,
    /// Anything else: the retired interface's own paths, or no such file.
    Other,
}

impl Web {
    /// `dir`: `SONUS_WEB_DIR`, or the image's `/app/web`. An error when it has no `index.html`.
    pub fn open(dir: &Path, base_path: &str, frame_options: &str, retired: bool) -> Result<Web, String> {
        let root = std::fs::canonicalize(dir).map_err(|e| format!("the web client's folder {}: {e}", dir.display()))?;
        if !root.join("index.html").is_file() {
            return Err(format!("the web client's folder {} has no index.html", dir.display()));
        }
        // the folder's own icons; else a checkout's, beside it: only when it is that folder (its icon.svg), so an owner's
        // unrelated `assets/` next to a SONUS_WEB_DIR is never served
        let own = root.join("assets");
        let beside = root.join("..").join("assets");
        let assets = if own.is_dir() { Some(own) } else { beside.join("icon.svg").is_file().then_some(beside) }.and_then(|d| std::fs::canonicalize(d).ok());
        Ok(Web { root: Some(root), assets, base: base_path.trim_end_matches('/').to_string(), frame_options: frame_options.trim().to_string(), retired })
    }

    /// The web client's paths when `SONUS_WEB_DIR` names a folder that cannot be served: each says so (404), and nothing
    /// else changes (the APIs, Connect, the playback library, Navidrome's own interface at `/app/`). Never retired: the
    /// switch needs the web client (main.rs refuses to start then).
    pub fn unavailable(base_path: &str, frame_options: &str) -> Web {
        Web { root: None, assets: None, base: base_path.trim_end_matches('/').to_string(), frame_options: frame_options.trim().to_string(), retired: false }
    }

    /// Whether the web client is there to serve.
    pub fn available(&self) -> bool {
        self.root.is_some()
    }

    /// The image's folder, when it holds the web client: what is served when `SONUS_WEB_DIR` is not set.
    pub fn image_dir() -> Option<PathBuf> {
        let dir = PathBuf::from(IMAGE_WEB_DIR);
        dir.join("index.html").is_file().then_some(dir)
    }

    pub fn retired(&self) -> bool {
        self.retired
    }

    /// The folder served (for the log).
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// The answer for a request this serves: the web client's files, and with the switch on the old interface's
    /// paths. None: not the web client's; it goes on as before.
    pub async fn answer(&self, method: &Method, path: &str, headers: &HeaderMap) -> Option<Response<Body>> {
        let target = route(path, &self.base, self.retired)?;
        if self.root.is_none() && !matches!(target, Target::Gone(_)) {
            return Some(self.text(StatusCode::NOT_FOUND, "Web client not available: SONUS_WEB_DIR names no web client (see the server's log)"));
        }
        Some(match target {
            Target::Gone(Gone::Api) => self.json(StatusCode::NOT_FOUND, r#"{"error":"Legacy API retired","code":"not_found"}"#),
            Target::Gone(Gone::Share) => self.json(StatusCode::NOT_FOUND, r#"{"error":"Sharing retired","code":"not_found"}"#),
            Target::Gone(Gone::Other) => self.text(StatusCode::NOT_FOUND, "Not found"),
            Target::Redirect(to) => self.redirect(&to),
            _ if method != Method::GET && method != Method::HEAD => {
                let mut response = self.text(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
                response.headers_mut().insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
                response
            }
            Target::ConfigJs => self.config_js(method),
            Target::File { icons, path } => self.file(method, icons, &path, headers).await,
        })
    }

    fn config_js(&self, method: &Method) -> Response<Body> {
        // the page's server is the one that serves it, under the base path it has here
        let base = serde_json::to_string(&self.base).expect("a string is JSON");
        let script = format!("window.SONUS_CONFIG = {{ server: 'same-origin', base: {base} }};\n");
        let mut response = self.answer_with(StatusCode::OK, "text/javascript; charset=utf-8", Bytes::from(script), method == Method::HEAD);
        response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    }

    async fn file(&self, method: &Method, icons: bool, path: &str, headers: &HeaderMap) -> Response<Body> {
        let Some(found) = self.resolve(icons, path).await else { return self.text(StatusCode::NOT_FOUND, "Not found") };
        let (file, meta) = found;
        let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
        let etag = format!("\"{:x}-{:x}\"", meta.len(), modified);
        let cache = |response: &mut Response<Body>| {
            response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            response.headers_mut().insert(header::ETAG, HeaderValue::from_str(&etag).expect("an ETag is a header value"));
        };
        if not_modified(headers, &etag) {
            let mut response = self.answer_with(StatusCode::NOT_MODIFIED, content_type(path), Bytes::new(), true);
            response.headers_mut().remove(header::CONTENT_LENGTH);
            cache(&mut response);
            return response;
        }
        let Ok(bytes) = tokio::fs::read(&file).await else { return self.text(StatusCode::NOT_FOUND, "Not found") };
        let mut response = self.answer_with(StatusCode::OK, content_type(path), Bytes::from(bytes), method == Method::HEAD);
        cache(&mut response);
        response
    }

    /// The file a path names, once its links are followed: inside its folder, and a plain file. None otherwise.
    async fn resolve(&self, icons: bool, path: &str) -> Option<(PathBuf, std::fs::Metadata)> {
        let folder = if icons { self.assets.as_ref()? } else { self.root.as_ref()? };
        let file = tokio::fs::canonicalize(folder.join(path)).await.ok()?;
        if !file.starts_with(folder) {
            return None;
        }
        let meta = tokio::fs::metadata(&file).await.ok()?;
        meta.is_file().then_some((file, meta))
    }

    fn answer_with(&self, status: StatusCode, content_type: &'static str, body: Bytes, head: bool) -> Response<Body> {
        let length = body.len();
        let body = if head { Bytes::new() } else { body };
        let mut response = Response::new(Full::new(body).map_err(|never| match never {}).boxed());
        *response.status_mut() = status;
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
        self.secure(headers);
        response
    }

    fn text(&self, status: StatusCode, message: &'static str) -> Response<Body> {
        self.answer_with(status, "text/plain; charset=utf-8", Bytes::from_static(message.as_bytes()), false)
    }

    fn json(&self, status: StatusCode, body: &'static str) -> Response<Body> {
        self.answer_with(status, "application/json", Bytes::from_static(body.as_bytes()), false)
    }

    fn redirect(&self, to: &str) -> Response<Body> {
        let mut response = self.text(StatusCode::FOUND, "Found");
        if let Ok(location) = HeaderValue::from_str(to) {
            response.headers_mut().insert(header::LOCATION, location);
        }
        response
    }

    /// The headers every answer here carries.
    fn secure(&self, headers: &mut HeaderMap) {
        headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
        // only SAMEORIGIN lets the page be framed, by its own origin; anything else (DENY, an ALLOW-FROM browsers ignore,
        // a value of no meaning) frames nowhere, as the doc's policy
        let ancestors = if self.frame_options.eq_ignore_ascii_case("SAMEORIGIN") { "'self'" } else { "'none'" };
        if let Some(value) = Some(&self.frame_options).filter(|f| !f.is_empty()).and_then(|f| HeaderValue::from_str(f).ok()) {
            headers.insert(header::X_FRAME_OPTIONS, value);
        }
        let csp = format!("{CSP}; frame-ancestors {ancestors}");
        headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_str(&csp).expect("the policy is a header value"));
    }
}

/// What a path is here, if anything (see the module's comment). `base`: without its trailing slash.
fn route(path: &str, base: &str, retired: bool) -> Option<Target> {
    // the base as written, at a piece's boundary
    let rest = path.strip_prefix(base).filter(|rest| rest.is_empty() || rest.starts_with('/'));
    if let Some(rest) = rest {
        if rest.is_empty() {
            // `/music`: the page is at `/music/`
            return (!base.is_empty()).then(|| Target::Redirect(format!("{base}/")));
        }
        match rest {
            "/" | "/index.html" => return Some(Target::File { icons: false, path: "index.html".into() }),
            "/config.js" => return Some(Target::ConfigJs),
            "/app" | "/app/" if retired => return Some(Target::Redirect(format!("{base}/"))),
            _ => {}
        }
    }
    if retired {
        if let Some(gone) = retired_path(path, base) {
            return Some(Target::Gone(gone));
        }
    }
    let rest = rest?;
    for (prefix, icons) in [("/src/", false), ("/vendor/", false), ("/assets/", true)] {
        if let Some(inner) = rest.strip_prefix(prefix) {
            // a file of a known type, under a path of plain pieces; anything else is no file here
            let path = if icons { inner.to_string() } else { format!("{}{inner}", &prefix[1..]) };
            return Some(if plain(inner) && known_type(inner) { Target::File { icons, path } } else { Target::Gone(Gone::Other) });
        }
    }
    None
}

/// With the switch on, the retired path a request names, if any. A refusal, so the path is read every way a server
/// might read it: as written; percent-decoded with `.` and `..` left as they are (Go's `URL.Path`, which Navidrome's
/// router follows when a request comes encoded the standard way, as `/m%C3%BAsica` for `/música`); and decoded with
/// `//`, `.` and `..` resolved. Each is looked for under the base read the same three ways, so a base that needs
/// encoding, or one sent with encoded letters (`/m%75sic`), does not let the old API or interface pass either.
fn retired_path(path: &str, base: &str) -> Option<Gone> {
    let readings = |s: &str| [s.to_string(), decoded(s), normalized(s)];
    let bases = readings(base).map(|b| b.trim_end_matches('/').to_string());
    let paths = readings(path);
    let rests = paths
        .iter()
        .flat_map(|path| bases.iter().filter_map(move |base| path.strip_prefix(base.as_str()).filter(|rest| rest.is_empty() || rest.starts_with('/'))));
    for rest in rests {
        for rest in [rest.to_string(), normalized(rest)] {
            if rest == "/api" || rest.starts_with("/api/") {
                return Some(Gone::Api);
            }
            if rest == "/app" || rest.starts_with("/app/") {
                return Some(Gone::Other);
            }
            // the share pages, what they stream, and Navidrome's public pictures under `/share/img/` (the owner's
            // decision, 2026-12-02: all of it, though the Subsonic answers' `artistImageUrl` links there)
            if rest == "/share" || rest.starts_with("/share/") {
                return Some(Gone::Share);
            }
        }
    }
    None
}

/// A path percent-decoded (`%xx`), nothing else: `/m%C3%BAsica/x/../api` → `/música/x/../api`.
fn decoded(path: &str) -> String {
    percent_decoded(path, false)
}

/// A path percent-decoded (`%xx`; `\` read as `/`), with empty pieces, `.` and `..` resolved: `/x/..//%61pi/` → `/api`.
fn normalized(path: &str) -> String {
    let text = percent_decoded(path, true);
    let mut pieces: Vec<&str> = Vec::new();
    for piece in text.split('/') {
        match piece {
            "" | "." => {}
            ".." => {
                pieces.pop();
            }
            piece => pieces.push(piece),
        }
    }
    format!("/{}", pieces.join("/"))
}

/// `%xx` decoded (a `%` not followed by two hex digits kept as it is); a `\` written as such read as `/` when asked.
fn percent_decoded(path: &str, backslash_as_slash: bool) -> String {
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                (Some(h), Some(l)) => {
                    decoded.push((h * 16 + l) as u8);
                    i += 3;
                    continue;
                }
                _ => decoded.push(b'%'),
            },
            b'\\' if backslash_as_slash => decoded.push(b'/'),
            b => decoded.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// A path of plain pieces: letters, digits, `-`, `_` and `.`, none empty and none beginning with a dot.
fn plain(path: &str) -> bool {
    !path.is_empty()
        && path
            .split('/')
            .all(|piece| !piece.is_empty() && !piece.starts_with('.') && piece.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
}

fn extension(path: &str) -> &str {
    path.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("")
}

fn known_type(path: &str) -> bool {
    content_type(path) != "application/octet-stream"
}

fn content_type(path: &str) -> &'static str {
    match extension(path) {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        _ => "application/octet-stream",
    }
}

/// Whether `If-None-Match` names this version (or any, `*`); weak tags compare by their value.
fn not_modified(headers: &HeaderMap, etag: &str) -> bool {
    headers.get_all(header::IF_NONE_MATCH).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).any(|tag| {
        let tag = tag.trim();
        tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> Option<Target> {
        Some(Target::File { icons: false, path: path.into() })
    }

    #[test]
    fn the_page_its_config_and_its_folders_are_served_nothing_else() {
        assert_eq!(route("/", "", false), file("index.html"));
        assert_eq!(route("/index.html", "", false), file("index.html"));
        assert_eq!(route("/config.js", "", false), Some(Target::ConfigJs));
        assert_eq!(route("/src/app.js", "", false), file("src/app.js"));
        assert_eq!(route("/src/views/admin/index.js", "", false), file("src/views/admin/index.js"));
        assert_eq!(route("/vendor/creeperux-gui/ui/index.js", "", false), file("vendor/creeperux-gui/ui/index.js"));
        assert_eq!(route("/assets/icon-32.png", "", false), Some(Target::File { icons: true, path: "icon-32.png".into() }));
        // everything else is as before: Navidrome's, or the gateway's own routes
        for path in
            ["/rest/ping", "/api/user", "/app/", "/app", "/auth/login", "/sonus/v1/me", "/share/x", "/srcx/a.js", "/favicon.ico", "/README.md", "/test/x.js"]
        {
            assert_eq!(route(path, "", false), None, "{path}");
        }
    }

    #[test]
    fn under_a_base_path() {
        assert_eq!(route("/music", "/music", false), Some(Target::Redirect("/music/".into())));
        assert_eq!(route("/music/", "/music", false), file("index.html"));
        assert_eq!(route("/music/config.js", "/music", false), Some(Target::ConfigJs));
        assert_eq!(route("/music/src/app.js", "/music", false), file("src/app.js"));
        for path in ["/", "/src/app.js", "/musicx", "/musicx/src/app.js", "/music/rest/ping"] {
            assert_eq!(route(path, "/music", false), None, "{path}");
        }
    }

    #[test]
    fn paths_that_could_leave_the_folder_or_name_hidden_files_are_no_files() {
        for path in [
            "/src/../config.toml",
            "/src/..%2fsecret",
            "/src/%2e%2e/x.js",
            "/src/.hidden.js",
            "/src/a/.git/config",
            "/src//app.js",
            "/src/a\\b.js",
            "/src/a\u{0}.js",
            "/src/a b.js",
            "/assets/../web/index.html",
            "/src/app.js/",
            "/src/",
            "/vendor/creeperux-gui/README.md",
            "/vendor/creeperux-gui/VERSION",
            "/src/app.ts",
        ] {
            assert_eq!(route(path, "", false), Some(Target::Gone(Gone::Other)), "{path:?}");
        }
    }

    #[test]
    fn retired_the_old_interface_is_gone_and_its_api_too() {
        assert_eq!(route("/api", "", true), Some(Target::Gone(Gone::Api)));
        assert_eq!(route("/api/user", "", true), Some(Target::Gone(Gone::Api)));
        assert_eq!(route("/app", "", true), Some(Target::Redirect("/".into())));
        assert_eq!(route("/app/", "", true), Some(Target::Redirect("/".into())));
        assert_eq!(route("/app/assets/x.js", "", true), Some(Target::Gone(Gone::Other)));
        assert_eq!(route("/music/app/", "/music", true), Some(Target::Redirect("/music/".into())));
        assert_eq!(route("/music/api/song", "/music", true), Some(Target::Gone(Gone::Api)));
        // not the old interface's: as before
        for path in ["/rest/ping", "/apix", "/application", "/sharex", "/shares/x", "/auth/login", "/rest/%61pix"] {
            assert_eq!(route(path, "", true), None, "{path}");
        }
        // the share pages, all they stream or download, and the public pictures, however the path is written
        for path in [
            "/share",
            "/share/",
            "/share/abc",
            "/share/abc/m3u",
            "/share/s/abc",
            "/share/d/abc",
            "/share/img",
            "/share/img/",
            "/share/img/eyJh.eyJi.c2ln",
            "/share/assets/index.js",
            "//share/abc",
            "/%73hare/abc",
            "/rest/../share/abc",
            "/share/img/../abc",
            "/share/img/..%2fs%2fabc",
            "/share/IMG/../abc",
        ] {
            assert_eq!(route(path, "", true), Some(Target::Gone(Gone::Share)), "{path}");
        }
        assert_eq!(route("/music/share/abc", "/music", true), Some(Target::Gone(Gone::Share)));
        assert_eq!(route("/music/share/img/eyJh.eyJi.c2ln", "/music", true), Some(Target::Gone(Gone::Share)));
        // refused either way: the path as written is under /share, read before the resolved /api
        assert_eq!(route("/share/img/../../api/user", "", true), Some(Target::Gone(Gone::Share)));
        // and with the switch off, all of it is Navidrome's
        for path in ["/share", "/share/abc", "/share/s/abc", "/share/img/x"] {
            assert_eq!(route(path, "", false), None, "{path}");
        }
        // however the path is written, the old API or interface does not pass
        for path in ["//api/user", "/%61pi/user", "/%2Fapi/user", "/x/..%2f..%2fapi/user", "/./api", r"/\api\user", "/rest/../api/song"] {
            assert_eq!(route(path, "", true), Some(Target::Gone(Gone::Api)), "{path}");
        }
        for path in ["//app/index.html", "/%61pp/x.js", "/x/../app/", "/app//", "/app/../api/user"] {
            assert_eq!(route(path, "", true), Some(Target::Gone(Gone::Other)), "{path}");
        }
        assert_eq!(route("/music//api/x", "/music", true), Some(Target::Gone(Gone::Api)));
    }

    #[test]
    fn retired_under_any_spelling_of_the_base() {
        // a base that needs encoding, as BaseURL is written (Navidrome finds it in the decoded path) or written encoded
        for base in ["/música", "/m%C3%BAsica"] {
            for (path, gone) in [
                ("/m%C3%BAsica/api/user", Gone::Api),
                ("/m%c3%basica/api/user", Gone::Api),
                ("/m%C3%BAsica/%61pi/user", Gone::Api),
                ("/m%C3%BAsica//api/user", Gone::Api),
                ("/x/../m%C3%BAsica/api/user", Gone::Api),
                ("/m%C3%BAsica/app/index.html", Gone::Other),
                ("/m%C3%BAsica/share/abc", Gone::Share),
                ("/m%C3%BAsica/share/img/x", Gone::Share),
                ("/m%C3%BAsica%2Fapi/user", Gone::Api),
                // decoded but with its `..` left as they are, as Navidrome's router reads it
                ("/m%C3%BAsica/api/keepalive/../../../x", Gone::Api),
                ("/m%C3%BAsica/app/a/../../../x", Gone::Other),
                ("/m%C3%BAsica/share/a/../../../x", Gone::Share),
                ("/m%C3%BAsica/share/..", Gone::Share),
                // the other way round: the base written encoded, the request in plain UTF-8
                ("/música/api/keepalive/../../../x", Gone::Api),
            ] {
                assert_eq!(route(path, base, true), Some(Target::Gone(gone)), "{base} {path}");
            }
            // not the old interface's, or outside the base: as before
            for path in ["/m%C3%BAsica/rest/ping", "/m%C3%BAsicax/api/user", "/api/user", "/musica/api/user", "/m%C3%BAsica/apix"] {
                assert_eq!(route(path, base, true), None, "{base} {path}");
            }
            // and with the switch off, all of it is Navidrome's
            for path in ["/m%C3%BAsica/api/user", "/m%C3%BAsica/app/", "/m%C3%BAsica/share/abc"] {
                assert_eq!(route(path, base, false), None, "{base} {path}");
            }
        }
        // the old interface's own page: the new one's for the base as written, refused under another spelling
        assert_eq!(route("/m%C3%BAsica/app/", "/m%C3%BAsica", true), Some(Target::Redirect("/m%C3%BAsica/".into())));
        assert_eq!(route("/m%C3%BAsica/app/", "/música", true), Some(Target::Gone(Gone::Other)));
        // an ASCII base sent with encoded letters
        for (path, gone) in [
            ("/m%75sic/api/user", Gone::Api),
            ("/%6D%75%73%69%63/api", Gone::Api),
            ("/m%75sic/app/", Gone::Other),
            ("/m%75sic/share/x", Gone::Share),
            ("/m%75sic/share/img/x", Gone::Share),
            ("/music%2Fapi/user", Gone::Api),
            ("/m%75sic/api/keepalive/../../../x", Gone::Api),
        ] {
            assert_eq!(route(path, "/music", true), Some(Target::Gone(gone)), "{path}");
        }
        for path in ["/m%75sic/rest/ping", "/m%75sicx/api/user", "/musicapi/x", "/m%75sic/apix"] {
            assert_eq!(route(path, "/music", true), None, "{path}");
        }
        for path in ["/m%75sic/api/user", "/m%75sic/share/x"] {
            assert_eq!(route(path, "/music", false), None, "{path}");
        }
        // the base as written still has its page and its redirect
        assert_eq!(route("/music/", "/music", true), Some(Target::File { icons: false, path: "index.html".into() }));
        assert_eq!(route("/music/app/", "/music", true), Some(Target::Redirect("/music/".into())));
    }

    #[test]
    fn normalizing_a_path() {
        assert_eq!(normalized("/x/..//%61pi/"), "/api");
        assert_eq!(normalized("/../../etc"), "/etc");
        assert_eq!(normalized("/a/%zz/b"), "/a/%zz/b", "not an escape: kept");
        assert_eq!(normalized("/a%"), "/a%");
        assert_eq!(normalized("/"), "/");
    }

    #[test]
    fn if_none_match() {
        let mut headers = HeaderMap::new();
        assert!(!not_modified(&headers, "\"1-2\""));
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"0-0\", W/\"1-2\""));
        assert!(not_modified(&headers, "\"1-2\""));
        assert!(!not_modified(&headers, "\"1-3\""));
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        assert!(not_modified(&headers, "\"9-9\""));
    }
}
