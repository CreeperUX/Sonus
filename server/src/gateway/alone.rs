//! The gateway where there is no Navidrome (`SONUS_NAVIDROME=off`, docs/navidrome-retirement.md 3.5): the answer to every
//! request the web client (web.rs) does not take. What Navidrome used to answer behind the gateway is answered here:
//!
//! - its Subsonic API: the library's methods (library/mod.rs); its list of extensions; every other method is refused in the
//!   format asked for, and so is what Navidrome alone could check (a web session's token) or read (a malformed query);
//! - what its middlewares answer by themselves: CORS preflights, `/ping`, `/robots.txt`;
//! - anything else: its 404.
//!
//! An answer that does not need the request's body takes what the client is still sending first (`drain`), so the
//! connection serves its next request.

use std::net::IpAddr;

use hyper::body::Incoming;
use hyper::header::{HeaderMap, HeaderValue};
use hyper::upgrade::OnUpgrade;
use hyper::{Method, Response, StatusCode, Uri};
use tracing::{debug, error};

use super::{Body, Gateway, drain, starting};
use crate::connect::{self, extensions};
use crate::routes::{self, Local};
use crate::subsonic::params::Params;
use crate::subsonic::{self, SignedIn, Subsonic, respond};
use crate::{admin, auth, library, secrets};

/// A request, its headers as a request to Navidrome would have them (the client's address decided, `gateway.rs`).
pub(super) struct Asked<'a> {
    pub method: &'a Method,
    pub uri: &'a Uri,
    pub headers: &'a HeaderMap,
    pub client: IpAddr,
    /// The protocol the request asks to switch to, when it asks.
    pub upgrade: Option<&'a HeaderValue>,
    pub on_upgrade: Option<OnUpgrade>,
}

/// chi's answer to a path it does not know (`http.NotFound`).
const NOT_FOUND: &str = "404 page not found\n";

/// The frozen Navidrome's own (`ui/public/robots.txt`): nothing here is for search engines.
const ROBOTS: &str = "User-agent: *\nDisallow: /";

impl Gateway {
    pub(super) async fn answer_alone(&self, asked: Asked<'_>, body: Incoming) -> Response<Body> {
        let (path, query, base_path) = (asked.uri.path(), asked.uri.query(), self.inner.settings.base_path.as_str());
        // not before start-up is done: the database is open and is the one this server understands
        let Some(subsonic) = self.inner.subsonic.get() else {
            drain(body).await;
            return starting();
        };
        if routes::is_preflight(asked.method, path, asked.headers, base_path) {
            drain(body).await;
            return respond::preflight(asked.headers, subsonic.frame_options());
        }
        match routes::named(path, base_path) {
            Some(Local::Subsonic(method)) => self.subsonic_alone(subsonic, method, asked, body).await,
            Some(Local::Extensions) => {
                let mut list = extensions::ALONE.to_vec();
                if self.inner.library.get().is_some_and(|library| library.has_renditions()) {
                    list.push(extensions::RENDITIONS);
                }
                let (response, unread) = subsonic.extensions(asked.method, asked.headers, query, body, &list).await;
                drain(unread).await;
                response
            }
            Some(Local::Auth(rest)) => {
                let Some(auth) = self.inner.auth.get() else { return starting() };
                let request = auth::Request { method: asked.method, path: &rest, query, headers: asked.headers, client: asked.client, proxy_user: None };
                auth.handle(request, body).await
            }
            Some(Local::Admin(rest)) => {
                let Some(admin) = self.inner.admin.get() else { return starting() };
                admin.handle(admin::Request { method: asked.method, path: &rest, query, headers: asked.headers, client: asked.client }, body).await
            }
            None => {
                drain(body).await;
                let reads = matches!(*asked.method, Method::GET | Method::HEAD);
                let (status, content_type, text) = if reads && path.eq_ignore_ascii_case("/ping") {
                    (StatusCode::OK, "text/plain", ".") // chi's Heartbeat: at the root, whatever `BaseURL` says
                } else if reads && path.ends_with("/robots.txt") {
                    (StatusCode::OK, "text/plain; charset=utf-8", ROBOTS)
                } else {
                    (StatusCode::NOT_FOUND, "text/plain; charset=utf-8", NOT_FOUND)
                };
                respond::plain(status, content_type, text, asked.headers, subsonic.frame_options())
            }
        }
    }

    /// A Subsonic method behind the sign-in.
    async fn subsonic_alone(&self, subsonic: &Subsonic, method: &'static str, asked: Asked<'_>, body: Incoming) -> Response<Body> {
        let Asked { method: http_method, uri, headers, client, upgrade, on_upgrade } = asked;
        let query = uri.query();
        if method == "connect" && connect::asks_for_v2(query) {
            let Some(connect) = self.inner.connect.get() else { return starting() };
            return connect.handle(subsonic, connect::Request { method: http_method, query, headers, client, upgrade, on_upgrade }).await;
        }
        let request = subsonic::Request { method, http_method, path: uri.path(), query, headers, client };
        let (who, params, unread) = match subsonic.check(request, body).await {
            subsonic::Outcome::Respond(response) => return response,
            // a query or form Go's parser refuses, or a form over its limit: its error 0
            subsonic::Outcome::Untouched(mut body) => {
                let response = subsonic.unreadable(http_method, headers, query, &mut body).await;
                drain(body).await;
                return response;
            }
            // A web session (`jwt`) opened the Subsonic API for Navidrome's own interface alone, which is gone: refused as
            // Navidrome refuses a token it does not take. Not counted as a failed sign-in: nothing was guessed, and an old
            // page still open somewhere would lock its user's other clients out.
            subsonic::Outcome::Session { body, params } => {
                drain(body).await;
                debug!(method, "Subsonic: a web session's token is not taken any more");
                return subsonic.refuse(&params, headers, respond::WRONG_CREDENTIALS, respond::WRONG_CREDENTIALS_MESSAGE);
            }
            subsonic::Outcome::Unheaderable { body, who, params } | subsonic::Outcome::SignedIn { body, who, params, .. } => (who, params, body),
        };
        let response = if library::answers(method) || library::scanning::METHODS.contains(&method) {
            let Some(library) = self.inner.library.get() else { return starting() };
            let request = library::Request {
                client,
                method,
                http_method: http_method.as_str(),
                params: &params,
                user: &who,
                user_header: &name_in_a_header(&who, &params),
                headers,
            };
            match library.handle(request).await {
                library::Answer::Here(response) => response,
                // the library has an answer of its own to everything there is no Navidrome for: this is a mistake of ours
                library::Answer::Navidrome(why) => {
                    error!(method, why, "a request the library has no answer to");
                    subsonic.refuse(&params, headers, respond::GENERIC, "Internal error")
                }
            }
        } else {
            drain(unread).await;
            unsupported(subsonic, method, &params, headers)
        };
        // Navidrome's UpdateLastAccessMiddleware
        subsonic.touch_last_access(&who.user_id).await;
        response
    }
}

/// A Subsonic method this server does not have. Sonus Connect version 1 is refused before its WebSocket opens, with a status
/// that says it is gone for good: a version 1 client tries again after any refusal, less and less often (every 30 s in
/// the end), but every second after a connection that opened and was closed.
fn unsupported(subsonic: &Subsonic, method: &str, params: &Params, headers: &HeaderMap) -> Response<Body> {
    if method == "connect" {
        let mut response = subsonic.refuse(params, headers, respond::GENERIC, "Sonus Connect version 1 is not supported by this server: protocol=2 is");
        *response.status_mut() = StatusCode::GONE;
        return response;
    }
    subsonic.refuse(params, headers, respond::GENERIC, &format!("{method} is not supported by this server"))
}

/// The user's name as the request gives it (the account's own for an API key), which the player's cookie is named after. A
/// name with a control character is no header's value: its bytes in hexadecimal stand for it.
fn name_in_a_header(who: &SignedIn, params: &Params) -> HeaderValue {
    let name = if params.has("apiKey") { who.user_name.as_bytes() } else { params.get("u") };
    HeaderValue::from_bytes(name).or_else(|_| HeaderValue::from_str(&secrets::hex(name))).unwrap_or_else(|_| HeaderValue::from_static("-")) // hexadecimal always is one
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_name_names_a_cookie() {
        let who = SignedIn { user_id: "u1".into(), user_name: "a\u{1}b".into() };
        let named = |query: &str| name_in_a_header(&who, &Params::parse(query.as_bytes(), None).unwrap());
        assert_eq!(named("u=ALICE"), "ALICE", "as the request writes it");
        assert_eq!(named("u=%20alice%09").as_bytes(), b" alice\t");
        assert_eq!(named("u=a%01b"), "610162");
        assert_eq!(named("apiKey=x"), "610162", "an API key's user, as the database has them");
    }
}
