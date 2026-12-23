//! The parts of the API the gateway answers or checks itself instead of passing them to Navidrome: one entry per
//! part, each in its own module. Everything else passes through (gateway.rs).
//!
//! To add a part: a variant of `Local`, its paths in `find`, and its arm where the gateway dispatches
//! (`Gateway::handle`, and `Gateway::answer_alone` where there is no Navidrome). Paths are matched as Navidrome's
//! router (chi) matches them: literally and case-sensitively, under `BaseURL`'s path; a path spelled any other way is
//! not ours, so Navidrome answers it as it always did.

use hyper::header::HeaderMap;
use hyper::{Method, header};

use crate::subsonic;

#[derive(Debug, PartialEq)]
pub enum Local {
    /// A Subsonic method behind the sign-in (`/rest/<method>`, `/rest/<method>.view`): the gateway checks the
    /// credentials (subsonic/mod.rs) and Navidrome answers the method, except `tokenInfo`, answered here.
    Subsonic(&'static str),
    /// Everything under `/auth` (auth/mod.rs): the web sign-in, two-step verification, app passwords, the browser
    /// sign-in for apps. Answered here whole, unknown paths included; the path after `/auth`.
    Auth(String),
    /// Everything under `/sonus/v1` (admin/mod.rs): Sonus's own management API, CORS preflights and unknown paths
    /// included; nothing under it ever reaches Navidrome. The path after `/sonus/v1`.
    Admin(String),
    /// `getOpenSubsonicExtensions`: Navidrome answers it, and the gateway adds what this server speaks itself to the
    /// list; without Navidrome the list is this server's own (connect/extensions.rs).
    Extensions,
}

/// Whether a request to the Subsonic method `connect` is Sonus Connect version 2's (`protocol=2` in the query),
/// which is answered here whole (connect/mod.rs). Without it the WebSocket is version 1's: checked here and passed
/// to Navidrome, as any Subsonic method.
pub fn is_connect_v2(local: &Local, query: Option<&str>) -> bool {
    *local == Local::Subsonic("connect") && crate::connect::asks_for_v2(query)
}

/// What the gateway does itself with a request, None for what is Navidrome's alone. `base_path` is `BaseURL`'s path
/// (`/music`), empty when none.
pub fn find(method: &Method, path: &str, headers: &HeaderMap, base_path: &str) -> Option<Local> {
    let local = named(path, base_path)?;
    // Navidrome's router answers every HTTP method under /rest/ and checks the sign-in for each, so each is checked
    // here: none is a second door with a limiter of its own. Only a CORS preflight is answered by Navidrome before
    // any sign-in (its CORS middleware), and carries none; so is one under /auth. The management API answers its own.
    let preflight = method == Method::OPTIONS && headers.contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);
    (!preflight || matches!(local, Local::Admin(_))).then_some(local)
}

/// The part of the API a path names, whatever the request's method: `find` without Navidrome's exceptions, for the
/// gateway that has no Navidrome (gateway/alone.rs).
pub fn named(path: &str, base_path: &str) -> Option<Local> {
    let path = path.strip_prefix(base_path.trim_end_matches('/'))?;
    if let Some(name) = path.strip_prefix("/rest/") {
        if name == "getOpenSubsonicExtensions" || name == "getOpenSubsonicExtensions.view" {
            return Some(Local::Extensions);
        }
        return subsonic::protected_method(name).map(Local::Subsonic);
    }
    let under = |prefix: &str| path.strip_prefix(prefix).filter(|rest| rest.is_empty() || rest.starts_with('/')).map(str::to_string);
    under("/auth").map(Local::Auth).or_else(|| under("/sonus/v1").map(Local::Admin))
}

/// Whether a request is a CORS preflight that Navidrome's CORS middleware answers (go-chi/cors: `OPTIONS` with an `Origin`
/// and a method asked for) on the way to its Subsonic API or its `/auth` routes: without Navidrome it is answered here.
pub fn is_preflight(method: &Method, path: &str, headers: &HeaderMap, base_path: &str) -> bool {
    let Some(path) = path.strip_prefix(base_path.trim_end_matches('/')) else { return false };
    let under = |prefix: &str| path.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    method == Method::OPTIONS
        && headers.contains_key(header::ORIGIN)
        && headers.get(header::ACCESS_CONTROL_REQUEST_METHOD).is_some_and(|asked| !asked.is_empty())
        && (under("/rest") || under("/auth"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(path: &str, base_path: &str) -> Option<Local> {
        find(&Method::GET, path, &HeaderMap::new(), base_path)
    }

    #[test]
    fn subsonic_methods_behind_the_sign_in_are_checked_here() {
        assert_eq!(get("/rest/ping", ""), Some(Local::Subsonic("ping")));
        assert_eq!(get("/rest/ping.view", ""), Some(Local::Subsonic("ping")));
        assert_eq!(get("/rest/stream", ""), Some(Local::Subsonic("stream")));
        assert_eq!(get("/rest/connect", ""), Some(Local::Subsonic("connect")));
        assert_eq!(get("/music/rest/ping", "/music"), Some(Local::Subsonic("ping")));
        assert_eq!(get("/music/rest/ping", "/music/"), Some(Local::Subsonic("ping")));
        // whatever the HTTP method: Navidrome checks the sign-in for each
        for method in [Method::POST, Method::HEAD, Method::OPTIONS, Method::PUT, Method::PATCH, Method::DELETE, Method::TRACE] {
            assert_eq!(find(&method, "/rest/ping", &HeaderMap::new(), ""), Some(Local::Subsonic("ping")), "{method}");
        }
    }

    #[test]
    fn everything_under_auth_is_answered_here() {
        assert_eq!(get("/auth/login", ""), Some(Local::Auth("/login".into())));
        assert_eq!(get("/auth", ""), Some(Local::Auth(String::new())));
        assert_eq!(get("/auth/", ""), Some(Local::Auth("/".into())));
        assert_eq!(get("/auth/no/such/route", ""), Some(Local::Auth("/no/such/route".into())), "unknown paths too: none reaches Navidrome");
        assert_eq!(get("/music/auth/device/start", "/music"), Some(Local::Auth("/device/start".into())));
        assert_eq!(find(&Method::DELETE, "/auth/app-passwords/x", &HeaderMap::new(), ""), Some(Local::Auth("/app-passwords/x".into())));
        let mut preflight = HeaderMap::new();
        preflight.insert(header::ACCESS_CONTROL_REQUEST_METHOD, "POST".parse().unwrap());
        assert_eq!(find(&Method::OPTIONS, "/auth/device/start", &preflight, ""), None, "a CORS preflight is Navidrome's");
        assert_eq!(find(&Method::OPTIONS, "/auth/device/start", &HeaderMap::new(), ""), Some(Local::Auth("/device/start".into())));
    }

    #[test]
    fn everything_under_sonus_v1_is_answered_here_preflights_included() {
        assert_eq!(get("/sonus/v1", ""), Some(Local::Admin(String::new())));
        assert_eq!(get("/sonus/v1/", ""), Some(Local::Admin("/".into())));
        assert_eq!(get("/sonus/v1/users", ""), Some(Local::Admin("/users".into())));
        assert_eq!(get("/sonus/v1/users/u1", ""), Some(Local::Admin("/users/u1".into())));
        assert_eq!(get("/music/sonus/v1/bootstrap", "/music"), Some(Local::Admin("/bootstrap".into())));
        assert_eq!(get("/sonus/v10/users", ""), None);
        assert_eq!(get("/sonus/v2/users", ""), None);
        let mut preflight = HeaderMap::new();
        preflight.insert(header::ACCESS_CONTROL_REQUEST_METHOD, "DELETE".parse().unwrap());
        assert_eq!(find(&Method::OPTIONS, "/sonus/v1/users/u1", &preflight, ""), Some(Local::Admin("/users/u1".into())));
    }

    #[test]
    fn the_extensions_answer_is_navidromes_with_this_servers_added() {
        assert_eq!(get("/rest/getOpenSubsonicExtensions", ""), Some(Local::Extensions));
        assert_eq!(get("/rest/getOpenSubsonicExtensions.view", ""), Some(Local::Extensions));
        assert_eq!(get("/music/rest/getOpenSubsonicExtensions", "/music"), Some(Local::Extensions));
        let mut preflight = HeaderMap::new();
        preflight.insert(header::ACCESS_CONTROL_REQUEST_METHOD, "GET".parse().unwrap());
        assert_eq!(find(&Method::OPTIONS, "/rest/getOpenSubsonicExtensions", &preflight, ""), None);
    }

    #[test]
    fn connect_is_version_2_only_when_the_query_asks_for_it() {
        let connect = get("/rest/connect.view", "").unwrap();
        assert!(is_connect_v2(&connect, Some("u=a&protocol=2&c=x")));
        assert!(is_connect_v2(&connect, Some("protocol=2&protocol=1")), "the first value, as the reference reads it");
        assert!(!is_connect_v2(&connect, Some("u=a&c=x")));
        assert!(!is_connect_v2(&connect, None));
        assert!(!is_connect_v2(&connect, Some("protocol=1&protocol=2")));
        assert!(!is_connect_v2(&connect, Some("protocol=02")));
        assert!(!is_connect_v2(&connect, Some("protocol=2;x")), "a query Go refuses is Navidrome's to answer");
        assert!(!is_connect_v2(&get("/rest/ping", "").unwrap(), Some("protocol=2")));
    }

    #[test]
    fn a_preflight_is_known_as_navidromes_cors_middleware_knows_it() {
        let headers = |pairs: &[(&'static str, &'static str)]| -> HeaderMap {
            pairs.iter().map(|(name, value)| (header::HeaderName::from_static(name), header::HeaderValue::from_static(value))).collect()
        };
        let asked = headers(&[("origin", "https://app.example"), ("access-control-request-method", "GET")]);
        for path in ["/rest/ping", "/rest/nothing", "/rest", "/rest/getOpenSubsonicExtensions", "/auth/login", "/auth"] {
            assert!(is_preflight(&Method::OPTIONS, path, &asked, ""), "{path}");
            assert!(is_preflight(&Method::OPTIONS, &format!("/music{path}"), &asked, "/music"), "{path}");
        }
        for path in ["/sonus/v1/users", "/restaurant", "/", "/api/song"] {
            assert!(!is_preflight(&Method::OPTIONS, path, &asked, ""), "{path}");
        }
        assert!(!is_preflight(&Method::GET, "/rest/ping", &asked, ""));
        assert!(!is_preflight(&Method::OPTIONS, "/rest/ping", &headers(&[("access-control-request-method", "GET")]), ""), "no origin");
        assert!(!is_preflight(&Method::OPTIONS, "/rest/ping", &headers(&[("origin", "x"), ("access-control-request-method", "")]), ""));
        assert_eq!(named("/rest/ping", ""), Some(Local::Subsonic("ping")), "whatever the method");
    }

    #[test]
    fn everything_else_is_navidromes() {
        assert_eq!(get("/rest/getOpenSubsonicExtensionsX", ""), None);
        assert_eq!(get("/rest/nothing", ""), None);
        assert_eq!(get("/rest/ping/", ""), None);
        assert_eq!(get("/rest/Ping", ""), None);
        assert_eq!(get("/REST/ping", ""), None);
        assert_eq!(get("//rest/ping", ""), None);
        assert_eq!(get("/rest/pi%6Eg", ""), None, "not decoded: Navidrome's router does not match it either");
        assert_eq!(get("/rest", ""), None);
        assert_eq!(get("/api/song", ""), None);
        assert_eq!(get("/authentic", ""), None);
        assert_eq!(get("/rest/ping", "/music"), None, "outside the base path");
        assert_eq!(get("/music2/rest/ping", "/music"), None);
        // a CORS preflight: answered by Navidrome before any sign-in
        let mut preflight = HeaderMap::new();
        preflight.insert(header::ACCESS_CONTROL_REQUEST_METHOD, "POST".parse().unwrap());
        assert_eq!(find(&Method::OPTIONS, "/rest/ping", &preflight, ""), None);
        assert_eq!(find(&Method::GET, "/rest/ping", &preflight, ""), Some(Local::Subsonic("ping")), "only OPTIONS is a preflight");
    }
}
