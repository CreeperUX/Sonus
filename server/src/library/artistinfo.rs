//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! What an artist's page shows beside the music (`getArtistInfo2`: `server/subsonic/browsing.go`,
//! `core/external/provider.go`): the biography, from the artist's row. It is asked for at Deezer (deezer.rs) when somebody
//! first looks at the artist, who waits a few seconds for it, and again a day later, behind the answer. What is stored
//! stays until something newer comes; without outside services (`EnableExternalServices`) nothing is ever asked.
//!
//! Unlike Navidrome's, the answer has no links to pictures: they led to `/share/img`, which Sonus clients never open. Its
//! `lastFmUrl` and similar artists are the stored ones, no longer asked for (`docs/navidrome-retirement.md`, 3.2).

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{Datelike, Utc};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension};
use tracing::{debug, warn};

use crate::db::Db;
use crate::deezer::Deezer;
use crate::gotime;
use crate::scanner::text;

use super::browse::{int_or, required};
use super::json::Json;
use super::query::{Cond, QueryError};
use super::{NOT_FOUND, Reply, Scope, catalog, entities};

/// How long what was asked is good (Navidrome's `ArtistInfoTimeToLive`).
const GOOD_FOR: chrono::TimeDelta = chrono::TimeDelta::hours(24);
/// How long an answer waits for an artist never asked about.
const FIRST_WAIT: Duration = Duration::from_secs(8);
/// After a failure nothing is asked for this long.
const REST: Duration = Duration::from_secs(10 * 60);
/// How many artists may wait to be asked about.
const WAITING: usize = 50;

/// Asks Deezer about artists and writes down what it says.
pub struct Asking {
    db: Arc<Db>,
    deezer: Deezer,
    /// The artists being asked about.
    busy: Mutex<HashSet<String>>,
    /// Until when nothing is asked, after a failure.
    rests: Mutex<Option<Instant>>,
}

/// An artist's row, as far as asking goes.
struct Asked {
    id: String,
    name: String,
    at: Option<String>,
}

impl Asking {
    pub fn new(db: Arc<Db>, deezer: Deezer) -> Arc<Asking> {
        Arc::new(Asking { db, deezer, busy: Mutex::new(HashSet::new()), rests: Mutex::new(None) })
    }

    /// Sees to it, before an answer about `id` (an artist, or a song or album of theirs), that what is stored is fresh:
    /// waits for an artist never asked about, up to `FIRST_WAIT`; asks again behind the answer once that is a day old.
    pub async fn before_answer(self: &Arc<Self>, id: &str) {
        let id = id.to_string();
        let found = self.db.read(move |conn| {
            let Some(artist) = artist_of(conn, &id)? else { return Ok(None) };
            conn.query_row("SELECT id, name, external_info_updated_at FROM artist WHERE id = ?1", [&artist], |r| {
                Ok(Asked { id: r.get(0)?, name: r.get(1)?, at: r.get(2)? })
            })
            .optional()
        });
        let Ok(Some(artist)) = found.await else { return };
        let name = text::clear(&artist.name);
        // names that stand for nobody would get somebody else's biography
        if name.trim().is_empty() || ["[unknown artist]", "various artists"].contains(&name.trim().to_lowercase().as_str()) {
            return;
        }
        // Go's zero time is a time never set
        let at = artist.at.as_deref().and_then(gotime::parse).filter(|at| at.year() > 1970);
        if at.is_some_and(|at| Utc::now() - at < GOOD_FOR) {
            return;
        }
        if self.rests.lock().expect("the rest's lock").is_some_and(|until| Instant::now() < until) {
            return;
        }
        {
            let mut busy = self.busy.lock().expect("the artists' lock");
            if busy.len() >= WAITING || !busy.insert(artist.id.clone()) {
                return;
            }
        }
        // on its own: it goes on when the client does not wait
        let asking = self.clone();
        let task = tokio::spawn(async move {
            asking.ask(&artist.id, &name).await;
            asking.busy.lock().expect("the artists' lock").remove(&artist.id);
        });
        if at.is_none() {
            let _ = tokio::time::timeout(FIRST_WAIT, task).await;
        }
    }

    async fn ask(&self, id: &str, name: &str) {
        let biography = match self.deezer.biography(name).await {
            Ok(biography) => biography,
            Err(why) => {
                // nothing is known: what is stored stays as it is, its time too, so it is asked again
                let mut rests = self.rests.lock().expect("the rest's lock");
                if rests.is_none_or(|until| Instant::now() >= until) {
                    warn!(why, "Deezer could not be asked about an artist; not asked again for {} min", REST.as_secs() / 60);
                }
                *rests = Some(Instant::now() + REST);
                return;
            }
        };
        debug!(artist = id, found = biography.is_some(), "asked Deezer about an artist");
        let (id, now) = (id.to_string(), gotime::now_local());
        let written = self.db.write(move |tx| {
            // `UpdateExternalInfo`, the columns that changed; no biography now: the one there stays
            tx.execute("UPDATE artist SET biography = coalesce(?2, biography), external_info_updated_at = ?3 WHERE id = ?1", (&id, biography, now))
        });
        if let Err(e) = written.await {
            warn!(error = %e, "an artist's biography could not be written down");
        }
    }
}

/// `getArtist`: the artist an id stands for: their own, or a song's or an album's.
fn artist_of(conn: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    for sql in ["SELECT id FROM artist WHERE id = ?1", "SELECT album_artist_id FROM album WHERE id = ?1", "SELECT artist_id FROM media_file WHERE id = ?1"] {
        if let Some(found) = conn.prepare_cached(sql)?.query_row([id], |r| r.get::<_, Option<String>>(0)).optional()? {
            return Ok(found.filter(|artist| !artist.is_empty()));
        }
    }
    Ok(None)
}

/// `getArtistInfo2`: what the artist's row holds.
pub fn get_artist_info2(scope: &Scope) -> Result<Reply, QueryError> {
    let id = match required(scope.params, "id") {
        Ok(id) => id,
        Err(reply) => return Ok(reply),
    };
    let count = usize::try_from(int_or(scope.params, "count", 20)).unwrap_or(0);
    let not_found = || Ok(Reply::error(NOT_FOUND, "data not found"));
    let artists = |ids: Vec<String>| {
        let filter = Cond::is_in("artist.id", ids.into_iter().map(Value::Text).collect());
        catalog::artists(scope.conn, scope.viewer, scope.options, Some(&filter), "")
    };
    let Some(id) = artist_of(scope.conn, id)? else { return not_found() };
    // one the user may see
    if artists(vec![id.clone()])?.is_empty() {
        return not_found();
    }
    let (biography, url, mbz_id, similar): (String, String, String, String) =
        scope.conn.query_row("SELECT biography, external_url, mbz_artist_id, similar_artists FROM artist WHERE id = ?1", [&id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
    // [{"id":"…","name":"…"}], an id only for an artist that was in the library
    let similar: Vec<String> = serde_json::from_str::<Vec<serde_json::Value>>(&similar)
        .unwrap_or_default()
        .iter()
        .filter_map(|artist| artist.get("id")?.as_str().filter(|id| !id.is_empty()).map(str::to_string))
        .collect();
    let mut found = if similar.is_empty() { Vec::new() } else { artists(similar.clone())? };
    found.sort_by_key(|artist| similar.iter().position(|id| *id == artist.id));
    found.truncate(count);
    if !found.iter().all(|artist| entities::artist_is_answerable(artist, &scope.context)) {
        return Ok(Reply::Navidrome("an artist with a picture, whose link Navidrome signs"));
    }
    let mut j = Json::new();
    j.key("artistInfo2");
    j.begin_object();
    j.string_ne("biography", &biography);
    j.string_ne("musicBrainzId", &mbz_id);
    j.string_ne("lastFmUrl", &url);
    j.array_ne("similarArtist", &found, |j, artist| entities::artist(j, artist, &scope.context));
    j.end_object();
    Ok(Reply::ok(j.finish()))
}
