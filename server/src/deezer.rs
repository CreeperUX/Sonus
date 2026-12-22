//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! What Deezer says about an artist (`adapters/deezer`): so far their biography. No key or account is needed, and nothing
//! but the artist's name leaves the server. Only Deezer's three addresses below are ever asked, over HTTPS, at most two
//! requests a second (`library/artistinfo.rs` asks about one artist at a time); answers are bounded in size and time, and
//! redirects are not followed.
//!
//! The biography comes from the interface of Deezer's own web player, which Deezer documents nowhere: when it changes,
//! biographies stop coming and nothing else does.

use std::sync::Mutex;
use std::time::Duration;

use base64::Engine;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::header::{ACCEPT, ACCEPT_LANGUAGE, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use hyper::{Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::{Value, json};
use tracing::info;

use crate::mirror::s3::{Connector, connector, transport_reason};

/// Whether this build can ask at all: Deezer answers over HTTPS only.
pub const AVAILABLE: bool = cfg!(feature = "tls");

/// How many artists of a name are looked at.
const SEARCH_LIMIT: &str = "50";
/// The most of an answer that is read.
const MAX_ANSWER: usize = 2 << 20;
const REQUEST_TIME: Duration = Duration::from_secs(10);
/// Between the starts of two requests.
const PACE: Duration = Duration::from_millis(500);
/// Deezer's "Quota limit exceeded" and "Service busy", which come with HTTP 200.
const NOT_NOW: [i64; 2] = [4, 700];

/// Why there is no answer.
#[derive(Debug, PartialEq)]
pub enum Failure {
    /// Deezer cannot be asked now: not reached, over the quota, or not answering as it does.
    Away(String),
    /// Deezer answered this one request with an error of its own.
    Refused(String),
}

fn away(why: impl Into<String>) -> Failure {
    Failure::Away(why.into())
}

/// Where Deezer is.
#[derive(Debug, Clone)]
pub struct Hosts {
    pub api: String,
    pub auth: String,
    pub pipe: String,
}

impl Default for Hosts {
    fn default() -> Self {
        Hosts { api: "https://api.deezer.com".into(), auth: "https://auth.deezer.com".into(), pipe: "https://pipe.deezer.com".into() }
    }
}

pub struct Deezer {
    client: Client<Connector, Full<Bytes>>,
    hosts: Hosts,
    /// The languages to ask for a biography in, in order.
    languages: Vec<String>,
    /// When the next request may start: held while waiting, so requests go out one after another.
    next: tokio::sync::Mutex<tokio::time::Instant>,
    pace: Duration,
    /// The web player's anonymous token, and when it ends (seconds since 1970).
    token: Mutex<Option<(String, i64)>>,
}

impl Deezer {
    pub fn new(hosts: Hosts, languages: Vec<String>) -> Deezer {
        Deezer {
            client: Client::builder(TokioExecutor::new()).pool_idle_timeout(Duration::from_secs(30)).build(connector()),
            hosts,
            languages,
            next: tokio::sync::Mutex::new(tokio::time::Instant::now()),
            pace: PACE,
            token: Mutex::new(None),
        }
    }

    /// Another pace (the tests').
    pub fn with_pace(mut self, pace: Duration) -> Deezer {
        self.pace = pace;
        self
    }

    /// The artist's biography as plain text. None: Deezer has no artist of that name, or no biography of them, or answers
    /// about them with an error. Err: it could not be asked, so nothing is known, and why.
    pub async fn biography(&self, name: &str) -> Result<Option<String>, String> {
        let query = format!("q={}&order=RANKING&limit={SEARCH_LIMIT}", encode(name));
        let found = match self.ask(Request::get(format!("{}/search/artist?{query}", self.hosts.api)), Bytes::new()).await {
            Ok(found) => found,
            Err(Failure::Refused(why)) => {
                info!(why, "Deezer refused to look for an artist");
                return Ok(None);
            }
            Err(Failure::Away(why)) => return Err(why),
        };
        let found = found.get("data").and_then(Value::as_array).ok_or("an artist search without a list")?;
        let Some(id) = best(found, name) else { return Ok(None) };
        for language in &self.languages {
            match self.biography_in(id, language).await {
                Ok(Some(text)) => return Ok(Some(text)),
                // none in this language, or an error about this artist: the next
                Ok(None) => {}
                Err(Failure::Refused(why)) => info!(why, "Deezer refused an artist's biography"),
                Err(Failure::Away(why)) => return Err(why),
            }
        }
        Ok(None)
    }

    async fn biography_in(&self, artist: i64, language: &str) -> Result<Option<String>, Failure> {
        let token = self.token().await?;
        let body = json!({
            "operationName": "ArtistBio",
            "variables": { "artistId": artist.to_string() },
            "query": "query ArtistBio($artistId: String!) { artist(artistId: $artistId) { bio { full } } }",
        });
        let request = Request::post(format!("{}/api", self.hosts.pipe))
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT_LANGUAGE, language)
            .header(AUTHORIZATION, format!("Bearer {token}"));
        let answer = self.ask(request, Bytes::from(body.to_string())).await?;
        if answer.get("errors").and_then(Value::as_array).is_some_and(|errors| !errors.is_empty()) {
            return Err(Failure::Refused("the biography was answered with an error".into()));
        }
        let full = answer.pointer("/data/artist/bio/full").and_then(Value::as_str).unwrap_or("");
        Ok(Some(plain_text(full)).filter(|text| !text.is_empty()))
    }

    /// The anonymous token, a new one a minute before the last ends.
    async fn token(&self) -> Result<String, Failure> {
        let now = chrono::Utc::now().timestamp();
        if let Some((token, ends)) = self.token.lock().expect("the token's lock").as_ref() {
            if now < ends - 60 {
                return Ok(token.clone());
            }
        }
        let answer = self.ask(Request::get(format!("{}/login/anonymous?jo=p&rto=c", self.hosts.auth)).header(ACCEPT, "application/json"), Bytes::new()).await;
        let answer = answer.map_err(|e| match e {
            Failure::Refused(why) | Failure::Away(why) => away(format!("no token: {why}")),
        })?;
        let token = answer.get("jwt").and_then(Value::as_str).filter(|jwt| !jwt.is_empty()).ok_or_else(|| away("Deezer gave no token"))?;
        let ends = expiry(token).filter(|ends| *ends > now + 60).ok_or_else(|| away("Deezer gave a token without a time, or one that is over"))?;
        *self.token.lock().expect("the token's lock") = Some((token.to_string(), ends));
        Ok(token.to_string())
    }

    /// One request, in its turn: the JSON it is answered with.
    async fn ask(&self, request: hyper::http::request::Builder, body: Bytes) -> Result<Value, Failure> {
        {
            let mut next = self.next.lock().await;
            tokio::time::sleep_until(*next).await;
            *next = tokio::time::Instant::now() + self.pace;
        }
        let request = request.header(USER_AGENT, "sonus-server").body(Full::new(body)).map_err(|e| away(format!("cannot make the request: {e}")))?;
        let answer = async {
            let response = self.client.request(request).await.map_err(|e| away(transport_reason(&e)))?;
            let status = response.status();
            let bytes = Limited::new(response.into_body(), MAX_ANSWER).collect().await.map_err(|e| away(format!("the answer broke off: {e}")))?.to_bytes();
            Ok::<_, Failure>((status, bytes))
        };
        let (status, bytes) = tokio::time::timeout(REQUEST_TIME, answer).await.map_err(|_| away(format!("no answer in {} s", REQUEST_TIME.as_secs())))??;
        let json: Option<Value> = serde_json::from_slice(&bytes).ok();
        // before the status: a request over the quota is answered 200, and would read as "nothing found"
        if let Some(code) = json.as_ref().and_then(|json| json.pointer("/error/code")).and_then(Value::as_i64) {
            let why = format!("Deezer's error {code}");
            return Err(if NOT_NOW.contains(&code) { Failure::Away(why) } else { Failure::Refused(why) });
        }
        if status != StatusCode::OK {
            // about this one request, not about Deezer
            let refused = [StatusCode::BAD_REQUEST, StatusCode::NOT_FOUND, StatusCode::URI_TOO_LONG].contains(&status);
            let why = format!("HTTP {status}");
            return Err(if refused { Failure::Refused(why) } else { Failure::Away(why) });
        }
        json.ok_or_else(|| away("an answer that is not JSON"))
    }
}

/// `searchArtist`: among those of the very name the one with the most fans (an exact match before one in other case);
/// Deezer's own order is not reliable for artists of one name. None: nobody has the name.
fn best(found: &[Value], name: &str) -> Option<i64> {
    let lower = name.to_lowercase();
    found
        .iter()
        .filter_map(|artist| {
            let theirs = artist.get("name")?.as_str()?;
            let id = artist.get("id")?.as_i64()?;
            let fans = artist.get("nb_fan").and_then(Value::as_i64).unwrap_or(0);
            (theirs.to_lowercase() == lower).then_some((theirs == name, fans, std::cmp::Reverse(id)))
        })
        .max()
        .map(|(_, _, std::cmp::Reverse(id))| id)
}

/// A token's `exp`, read without checking its signature (it is Deezer's to check).
fn expiry(jwt: &str) -> Option<i64> {
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(jwt.split('.').nth(1)?.trim_end_matches('=')).ok()?;
    let claims: Value = serde_json::from_slice(&payload).ok()?;
    let exp = claims.get("exp")?;
    exp.as_i64().or_else(|| exp.as_f64().map(|n| n as i64))
}

/// A biography without its markup: one paragraph of text, as Navidrome stores it.
fn plain_text(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        text.push_str(&rest[..at]);
        let tag = &rest[at..];
        // a "<" that opens no tag is text
        if !tag[1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!') {
            text.push('<');
            rest = &tag[1..];
            continue;
        }
        let Some(end) = tag.find('>') else {
            rest = "";
            break;
        };
        let name = tag[1..end].trim_start_matches('/').split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("").to_ascii_lowercase();
        if matches!(name.as_str(), "p" | "br" | "div" | "li") {
            text.push(' ');
        }
        rest = &tag[end + 1..];
        if matches!(name.as_str(), "script" | "style") && !tag.starts_with("</") {
            // not text at all: up to its end
            let close = format!("</{name}");
            rest = rest.to_ascii_lowercase().find(&close).map(|at| &rest[at..]).unwrap_or("");
        }
    }
    text.push_str(rest);
    crate::scanner::text::unescape(&text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Percent-encoding for a query's value.
fn encode(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_artist_of_the_name_with_the_most_fans_is_taken() {
        let found = json!([
            { "id": 1, "name": "The Band Tribute", "nb_fan": 900 },
            { "id": 2, "name": "THE BAND", "nb_fan": 800 },
            { "id": 3, "name": "The Band", "nb_fan": 5 },
            { "id": 5, "name": "The Band", "nb_fan": 700 },
            { "id": 4, "name": "The Band", "nb_fan": 700 },
            { "id": "x", "name": "The Band", "nb_fan": 9000 }
        ]);
        let found = found.as_array().unwrap();
        assert_eq!(best(found, "The Band"), Some(4), "the very name before another case, then the fans, then the lower id");
        assert_eq!(best(found, "the band"), Some(2));
        assert_eq!(best(found, "Band"), None);
        assert_eq!(best(&[], "The Band"), None);
    }

    #[test]
    fn a_biography_is_plain_text() {
        assert_eq!(plain_text("<p>Born in <b>Oslo</b> &amp; raised<br/>there.</p>\n<p>Two &lt; three.</p>"), "Born in Oslo & raised there. Two < three.");
        assert_eq!(plain_text("a < b and <a href=\"javascript:x\">a link</a>"), "a < b and a link");
        assert_eq!(plain_text("x<script>alert(1)</script>y<style>p{}</style>z"), "xyz");
        assert_eq!(plain_text("cut <off"), "cut");
        assert_eq!(plain_text("  "), "");
    }

    #[test]
    fn a_tokens_end_is_read() {
        let token = |claims: &str| format!("h.{}.s", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims));
        assert_eq!(expiry(&token(r#"{"exp":1900000000}"#)), Some(1_900_000_000));
        assert_eq!(expiry(&token(r#"{"exp":1900000000.5}"#)), Some(1_900_000_000));
        assert_eq!(expiry(&token("{}")), None);
        assert_eq!(expiry("nonsense"), None);
    }

    /// Deezer itself, by hand: `cargo test --lib deezer -- --ignored --nocapture` (needs the `tls` feature).
    #[tokio::test]
    #[ignore = "asks Deezer itself, over the network"]
    async fn deezer_still_answers_as_it_did() {
        if !AVAILABLE {
            panic!("build with the tls feature");
        }
        let deezer = Deezer::new(Hosts::default(), vec!["en".into()]);
        let known = deezer.biography("Daft Punk").await.expect("Deezer answers").expect("a biography");
        println!("{} characters: {}…", known.chars().count(), known.chars().take(80).collect::<String>());
        assert!(known.chars().count() > 100 && !known.contains('<'), "{known}");
        assert_eq!(deezer.biography("no artist has this name 7f3a9c").await, Ok(None));
    }

    #[test]
    fn names_are_encoded_for_a_query() {
        assert_eq!(encode("AC/DC & 周"), "AC%2FDC%20%26%20%E5%91%A8");
    }
}
