//! Smart playlists made and changed by their owners: Sonus's own methods beside Subsonic's
//! (`docs/protocol/smart-playlists.md`). Rules are read, tried out without saving anything, and saved.
//!
//! Saving looks the songs up first and then writes the rules and the songs together: rules that cannot be followed, or that
//! take too long, are refused and change nothing.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rusqlite::{Connection, ErrorCode, params};
use tracing::{debug, info, warn};

use crate::db::{Db, DbError};
use crate::gotime;
use crate::library::NOT_FOUND;
use crate::library::catalog::{self, Playlist, Rules};
use crate::library::json::Json;
use crate::library::query::Viewer;
use crate::library::writes::enqueue_cover;
use crate::scanner::criteria::Criteria;
use crate::subsonic::params::Params;
use crate::subsonic::respond::{AUTHORIZATION_FAIL, GENERIC, MISSING_PARAMETER};

use super::{FILL_TIME, Fields, Filling, Fills, LibraryOptions, Picked, brief, build, children, code, look_up, put_songs, read_rules, sqlite};

/// The methods answered here. None of them is ever Navidrome's.
pub const METHODS: &[&str] = &["getSonusSmartPlaylist", "previewSonusSmartPlaylist", "saveSonusSmartPlaylist"];

/// How long rules may be: as much as is read of a `.nsp` file.
const MAX_RULES: usize = 100 << 10;
/// How long a name and a comment may be.
const MAX_NAME: usize = 1000;
const MAX_COMMENT: usize = 10_000;
/// How many of the songs a preview names; it counts them all.
const MAX_NAMED: usize = 500;

/// Why nothing was done.
#[derive(Debug, PartialEq)]
pub enum Refused {
    Missing(&'static str),
    /// A parameter that will not do, in words.
    Invalid(String),
    /// Nobody's, or not one this user sees.
    NotFound,
    /// A playlist somebody put together.
    NotSmart,
    NotYours,
    /// It follows a `.nsp` file, which would win at the next scan.
    FollowsAFile,
    /// Rules that cannot be followed, and why.
    Rules(String),
    TooLong,
    Busy,
    Failed,
}

impl Refused {
    /// The Subsonic error: its code, and what the web client goes by.
    pub fn error(&self) -> (i32, String) {
        match self {
            Refused::Missing(name) => (MISSING_PARAMETER, format!("missing parameter: '{name}'")),
            Refused::Invalid(why) => (GENERIC, why.clone()),
            Refused::NotFound => (NOT_FOUND, "data not found".into()),
            Refused::NotSmart => (GENERIC, "not a smart playlist".into()),
            Refused::NotYours => (AUTHORIZATION_FAIL, "User is not authorized for the given operation".into()),
            Refused::FollowsAFile => (AUTHORIZATION_FAIL, "this smart playlist follows a file".into()),
            Refused::Rules(why) => (GENERIC, format!("the rules cannot be followed: {why}")),
            Refused::TooLong => (GENERIC, "the rules take too long".into()),
            Refused::Busy => (GENERIC, "the server is busy: try again in a moment".into()),
            Refused::Failed => (GENERIC, "the smart playlist could not be read or written".into()),
        }
    }
}

/// What failed in the database. `rules`: whether the user's rules were being looked up, which SQLite may refuse.
fn refused(e: &DbError, rules: bool) -> Refused {
    match code(e) {
        Some(ErrorCode::OperationInterrupted) => Refused::TooLong,
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Refused::Busy,
        // (too many conditions, a text too long)
        Some(ErrorCode::Unknown | ErrorCode::TooBig) if rules => Refused::Rules(brief(e)),
        _ => {
            warn!(error = %brief(e), "a smart playlist could not be read or written");
            Refused::Failed
        }
    }
}

/// A text parameter: None when it is not there at all.
fn text(params: &Params, name: &'static str, most: usize) -> Result<Option<String>, Refused> {
    if !params.names(name) {
        return Ok(None);
    }
    let value = std::str::from_utf8(params.get(name)).map_err(|_| Refused::Invalid(format!("'{name}' is not text")))?;
    if value.len() > most {
        return Err(Refused::Invalid(format!("'{name}' is longer than {most} bytes")));
    }
    Ok(Some(value.to_string()))
}

/// What a request to save asks for.
struct Change {
    /// None: a new one.
    id: Option<String>,
    name: Option<String>,
    comment: Option<String>,
    public: Option<bool>,
    rules: String,
}

impl Change {
    fn from(params: &Params) -> Result<Change, Refused> {
        let id = text(params, "id", MAX_NAME)?.filter(|id| !id.is_empty());
        let name = text(params, "name", MAX_NAME)?.map(|name| name.trim().to_string()).filter(|name| !name.is_empty());
        if id.is_none() && name.is_none() {
            return Err(Refused::Missing("name"));
        }
        let public = match text(params, "public", 10)?.as_deref() {
            None => None,
            Some("true") => Some(true),
            Some("false") => Some(false),
            Some(_) => return Err(Refused::Invalid("'public' is true or false".into())),
        };
        Ok(Change { id, name, comment: text(params, "comment", MAX_COMMENT)?, public, rules: rules_param(params)? })
    }
}

fn rules_param(params: &Params) -> Result<String, Refused> {
    text(params, "rules", MAX_RULES)?.filter(|rules| !rules.is_empty()).ok_or(Refused::Missing("rules"))
}

/// One user's request, with what it needs.
struct Editing<'a> {
    fills: &'a Fills,
    db: &'a Db,
    options: &'a LibraryOptions,
    fields: &'a Fields,
    viewer: Viewer,
    /// Nobody waits for the answer any more.
    gone: Arc<AtomicBool>,
    /// The user's turn to look songs up, until that is done.
    turn: Option<Turn>,
}

/// One of the few users at a time, and one request of theirs.
type Turn = (tokio::sync::OwnedSemaphorePermit, tokio::sync::OwnedSemaphorePermit);

/// Says so when the request is dropped: the client has left.
struct Leaving(Arc<AtomicBool>);

impl Drop for Leaving {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Fills {
    /// A turn to look songs up for one user: a request of theirs at a time, and few users at once. None: too long a wait.
    async fn turn_for(&self, user_id: &str) -> Option<Turn> {
        let own = {
            let mut by = self.trying_by.lock().unwrap_or_else(|e| e.into_inner());
            by.entry(user_id.to_string()).or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(1))).clone()
        };
        let both = async { Some((own.acquire_owned().await.ok()?, self.trying.clone().acquire_owned().await.ok()?)) };
        tokio::time::timeout(FILL_TIME, both).await.ok().flatten()
    }

    /// Answers one of `METHODS`: the answer's members.
    pub async fn edit(
        self: &Arc<Self>,
        db: &Arc<Db>,
        options: &Arc<LibraryOptions>,
        fields: &Arc<Fields>,
        user_id: &str,
        method: &'static str,
        params: &Params,
    ) -> Result<String, Refused> {
        // looking songs up takes a turn, which the work holds until it is over, also when the client has gone
        let turn = if method == "getSonusSmartPlaylist" { None } else { Some(self.turn_for(user_id).await.ok_or(Refused::Busy)?) };
        let gone = Arc::new(AtomicBool::new(false));
        let _leaving = Leaving(gone.clone());
        let (fills, db, options, fields, user_id, params) = (self.clone(), db.clone(), options.clone(), fields.clone(), user_id.to_string(), params.clone());
        let work = move || {
            let viewer = db.read_blocking(|conn| Viewer::load(conn, &user_id)).map_err(|e| refused(&e, false))?.ok_or(Refused::NotFound)?;
            let editing = Editing { fills: &fills, db: &db, options: &options, fields: &fields, viewer, gone, turn };
            match method {
                "getSonusSmartPlaylist" => editing.get(&text(&params, "id", MAX_NAME)?.filter(|id| !id.is_empty()).ok_or(Refused::Missing("id"))?),
                "previewSonusSmartPlaylist" => editing.preview(&rules_param(&params)?, text(&params, "id", MAX_NAME)?.filter(|id| !id.is_empty())),
                "saveSonusSmartPlaylist" => editing.save(Change::from(&params)?),
                _ => Err(Refused::Failed),
            }
        };
        tokio::task::spawn_blocking(work).await.map_err(|_| Refused::Failed)?
    }
}

impl Editing<'_> {
    /// A smart playlist this user sees.
    fn find(&self, conn: &Connection, id: &str) -> rusqlite::Result<Result<Playlist, Refused>> {
        let found = catalog::playlists(conn, &self.viewer, self.options, Some(id), None).map_err(sqlite)?;
        Ok(match found.into_iter().next() {
            None => Err(Refused::NotFound),
            Some(playlist) if playlist.rules() == Rules::Plain => Err(Refused::NotSmart),
            Some(playlist) => Ok(playlist),
        })
    }

    /// One whose rules are this user's to change: their own, and not a file's.
    fn find_own(&self, conn: &Connection, id: &str) -> rusqlite::Result<Result<Playlist, Refused>> {
        Ok(self.find(conn, id)?.and_then(|playlist| match self.kept_from(&playlist) {
            Some(why) => Err(why),
            None => Ok(playlist),
        }))
    }

    fn kept_from(&self, playlist: &Playlist) -> Option<Refused> {
        if playlist.owner_id != self.viewer.id {
            return Some(Refused::NotYours);
        }
        playlist.sync.then_some(Refused::FollowsAFile)
    }

    /// `getSonusSmartPlaylist`: a smart playlist's rules, and whether they are this user's to change.
    fn get(&self, id: &str) -> Result<String, Refused> {
        let playlist = self.db.read_blocking(|conn| self.find(conn, id)).map_err(|e| refused(&e, false))??;
        let kept_from = self.kept_from(&playlist);
        let mut j = Json::new();
        j.object("sonusSmartPlaylist", |j| {
            j.string("id", &playlist.id);
            j.string("name", &playlist.name);
            j.string("comment", &playlist.comment);
            j.boolean("public", playlist.public);
            j.string("owner", &playlist.owner_name);
            j.boolean("editable", kept_from.is_none());
            j.string_ne(
                "readOnly",
                if kept_from == Some(Refused::FollowsAFile) {
                    "file"
                } else if kept_from.is_some() {
                    "owner"
                } else {
                    ""
                },
            );
            j.string("rules", &playlist.rules);
            // why the playlist keeps the songs it had; another's rules are read with that user's eyes, not these
            if playlist.owner_id == self.viewer.id {
                let problem = read_rules(&playlist.rules, &playlist.path).and_then(|criteria| build(&criteria, self.fields, &self.viewer, &[id])).err();
                j.string_ne("problem", problem.as_deref().unwrap_or_default());
            }
        });
        Ok(j.finish())
    }

    /// The songs rules pick for this user, and the rules as they are stored. `playlist`: the one they are for, which holds
    /// nothing while it is filled. `gone`: given up when nobody waits any more. True: playlists that need this one's songs
    /// are among those the rules name, so these are not the last word.
    fn pick(&self, rules: &str, playlist: Option<&Playlist>, gone: Option<&Arc<AtomicBool>>) -> Result<(String, Vec<Picked>, bool), Refused> {
        // written as Go writes them, and read again: what is looked up is what will be stored
        let stored = Criteria::from_json(rules).and_then(|criteria| criteria.marshal()).map_err(Refused::Rules)?;
        let criteria = read_rules(&stored, playlist.map(|playlist| playlist.path.as_str()).unwrap_or_default()).map_err(Refused::Rules)?;
        let empty: Vec<&str> = playlist.iter().map(|playlist| playlist.id.as_str()).collect();
        let query = build(&criteria, self.fields, &self.viewer, &empty).map_err(Refused::Rules)?;
        // the user's smart playlists that the rules name are filled first when that is due, as before a read; they do not
        // use up the time of the rules themselves
        let named = self.db.read_blocking(|conn| children(conn, &self.viewer, &criteria).map_err(sqlite)).map_err(|e| refused(&e, false))?;
        let until = || Instant::now() + self.fills.time;
        let filling = Filling { db: self.db, options: self.options, fields: self.fields, viewer: self.viewer.clone(), fills: self.fills, until: until(), gone };
        let round = filling.fill(named, playlist.map(|playlist| playlist.id.as_str()));
        let picked = look_up(self.db, &query, &criteria, until(), gone).map_err(|e| refused(&e, true))?;
        Ok((stored, picked, round))
    }

    /// `previewSonusSmartPlaylist`: what rules would pick now. Nothing is saved.
    fn preview(&self, rules: &str, id: Option<String>) -> Result<String, Refused> {
        let playlist = match id {
            Some(id) => Some(self.db.read_blocking(|conn| self.find_own(conn, &id)).map_err(|e| refused(&e, false))??),
            None => None,
        };
        let (_, picked, _) = self.pick(rules, playlist.as_ref(), Some(&self.gone))?;
        let there: Vec<&Picked> = picked.iter().filter(|picked| picked.there).collect();
        let mut j = Json::new();
        j.object("sonusSmartPreview", |j| {
            j.int("songCount", there.len() as i64);
            j.int("duration", there.iter().map(|picked| picked.duration).sum::<f64>() as i64);
            j.array("songId", there.iter().take(MAX_NAMED), |j, picked| j.string_value(&picked.song));
        });
        Ok(j.finish())
    }

    /// `saveSonusSmartPlaylist`: a new smart playlist, or new rules (and name, comment, visibility, when given) for one of
    /// the user's own, with the songs they pick. Answered as `getSonusSmartPlaylist` answers.
    fn save(mut self, change: Change) -> Result<String, Refused> {
        let before = match &change.id {
            Some(id) => Some(self.db.read_blocking(|conn| self.find_own(conn, id)).map_err(|e| refused(&e, false))??),
            None => None,
        };
        // (to the end, also when the client has gone: it asked for it)
        let (rules, picked, round) = self.pick(&change.rules, before.as_ref(), None)?;
        // writing may have to wait: not at the cost of the next question
        self.turn = None;
        let id = match &before {
            Some(playlist) => playlist.id.clone(),
            None => crate::id::new_random().map_err(|_| Refused::Failed)?,
        };
        let written = self.db.write_blocking_if(
            |tx| {
                let now = gotime::now_local();
                // (a blob, as Go's driver and the scanner store them)
                let rules = rules.as_bytes();
                if before.is_some() {
                    // it may have been given away, deleted or renamed since
                    let playlist = match self.find_own(tx, &id)? {
                        Ok(playlist) => playlist,
                        Err(why) => return Ok(Err(why)),
                    };
                    // (no imported hash: these rules are no file's any more)
                    tx.execute(
                        "UPDATE playlist SET name = ?2, comment = ?3, public = ?4, rules = ?5, imported_hash = '', updated_at = ?6 WHERE id = ?1",
                        params![
                            id,
                            change.name.as_ref().unwrap_or(&playlist.name),
                            change.comment.as_ref().unwrap_or(&playlist.comment),
                            change.public.unwrap_or(playlist.public),
                            rules,
                            now
                        ],
                    )?;
                } else {
                    tx.execute(
                        "INSERT INTO playlist (id, name, comment, duration, size, song_count, owner_id, public, path, sync, uploaded_image, external_image_url, \
                         created_at, updated_at, imported_hash, rules) VALUES (?1, ?2, ?3, 0, 0, 0, ?4, ?5, '', 0, '', '', ?6, ?6, '', ?7)",
                        params![id, change.name, change.comment.as_deref().unwrap_or_default(), self.viewer.id, change.public.unwrap_or(false), now, rules],
                    )?;
                }
                put_songs(tx, &id, &picked)?;
                if round {
                    // the next read fills it anew, and the playlists that need it on the way
                    tx.execute("UPDATE playlist SET evaluated_at = NULL WHERE id = ?1", [&id])?;
                }
                // a new cover, of the songs it has now
                enqueue_cover(tx, &id).map_err(sqlite)?;
                Ok(Ok(()))
            },
            Result::is_ok,
        );
        written.map_err(|e| refused(&e, false))??;
        if before.is_none() {
            info!(playlist = id, user = self.viewer.name, songs = picked.len(), "a smart playlist was made");
        } else {
            debug!(playlist = id, songs = picked.len(), "a smart playlist's rules were changed");
        }
        self.get(&id)
    }
}
