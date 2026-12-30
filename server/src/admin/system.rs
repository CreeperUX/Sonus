//! What the admin overview and settings pages read: what is playing now (`GET /sonus/v1/now-playing`, from the
//! library's memory), the system overview (`GET /sonus/v1/system`: version, uptime, counts, the built-in transcodings)
//! and the settings in force (`GET /sonus/v1/config`: a fixed list, each with where it came from, secrets never shown:
//! `docs/sonus-admin.md` §3.5 G, §10 decision 3).

use std::time::{Instant, SystemTime};

use rusqlite::OptionalExtension;
use serde_json::{Value, json};

use super::Fault;
use crate::config::{SECRET_SETTINGS, Seen, Source, TwoFactor};
use crate::db::Db;
use crate::library::playing::NowPlaying;

/// What the overview says about the server beyond its database.
#[derive(Debug, Clone)]
pub struct Facts {
    pub started: Instant,
    pub two_factor: TwoFactor,
    pub mirror_enabled: bool,
    pub renditions_enabled: bool,
    /// The settings shown read-only (`config::Config::seen`).
    pub seen: Vec<Seen>,
    /// `SONUS_RETIRE_LEGACY_UI`: Navidrome's own interface is retired.
    pub legacy_retired: bool,
    /// The web client is served by this server (web.rs).
    pub web_serving: bool,
}

impl Default for Facts {
    fn default() -> Self {
        Facts {
            started: Instant::now(),
            two_factor: TwoFactor::Required,
            mirror_enabled: false,
            renditions_enabled: false,
            seen: Vec::new(),
            legacy_retired: false,
            web_serving: false,
        }
    }
}

impl Facts {
    /// There is no Navidrome (`SONUS_NAVIDROME=off`), as the settings seen say.
    pub fn alone(&self) -> bool {
        self.seen.iter().any(|s| s.name == "SONUS_NAVIDROME" && s.value.as_deref().is_some_and(|value| value.trim() == "off"))
    }
}

pub fn two_factor_str(policy: TwoFactor) -> &'static str {
    match policy {
        TwoFactor::Required => "required",
        TwoFactor::Optional => "optional",
        TwoFactor::Off => "off",
    }
}

/// What plays now, the latest started first (as `getNowPlaying` orders it), every library's: an admin's view.
pub fn now_playing(db: &Db, playing: &NowPlaying) -> Result<Value, Fault> {
    let mut sessions = playing.snapshot();
    sessions.sort_by_key(|(_, s)| std::cmp::Reverse(s.start));
    let names: Vec<String> = sessions.iter().map(|(client, _)| client.clone()).collect();
    let users: Vec<String> = sessions.iter().map(|(_, s)| s.username.clone()).collect();
    // the player's own name, and the user's id, from the database (a web UI tab's id is no player)
    let looked_up = db.read_blocking(|conn| {
        let mut player = conn.prepare("SELECT name FROM player WHERE id = ?1")?;
        let mut user = conn.prepare("SELECT id FROM user WHERE user_name = ?1 COLLATE NOCASE ORDER BY id LIMIT 1")?;
        let mut out = Vec::new();
        for (client, name) in names.iter().zip(&users) {
            let player_name: Option<String> = player.query_row([client], |r| r.get(0)).optional()?;
            let user_id: Option<String> = user.query_row([name], |r| r.get(0)).optional()?;
            out.push((player_name, user_id));
        }
        Ok(out)
    })?;
    let items: Vec<Value> = sessions
        .iter()
        .zip(looked_up)
        .map(|((client, s), (player_name, user_id))| {
            let minutes = SystemTime::now().duration_since(s.start).map(|d| d.as_secs() / 60).unwrap_or(0);
            let started: chrono::DateTime<chrono::Utc> = s.start.into();
            json!({
                "playerId": client,
                "playerName": player_name.unwrap_or_else(|| s.player_name.clone()),
                "client": s.player_name,
                "userId": user_id,
                "userName": s.username,
                "songId": s.song.id,
                "title": s.song.title,
                "artist": s.song.artist,
                "album": s.song.album,
                "albumId": s.song.album_id,
                "duration": s.song.duration,
                "state": s.state,
                "minutesAgo": minutes,
                "startedAt": crate::gotime::to_json(&started),
            })
        })
        .collect();
    Ok(json!({ "items": items }))
}

/// The overview's numbers, counted now (not the library row's totals, which the next scan refreshes).
pub fn stats(db: &Db) -> Result<Value, Fault> {
    let stats = db.read_blocking(|conn| {
        let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0));
        Ok(json!({
            "users": count("SELECT count(*) FROM user")?,
            "songs": count("SELECT count(*) FROM media_file WHERE missing = 0")?,
            "albums": count("SELECT count(*) FROM album WHERE missing = 0")?,
            "artists": count("SELECT count(*) FROM artist WHERE missing = 0")?,
            "playlists": count("SELECT count(*) FROM playlist")?,
            "missingFiles": count("SELECT count(*) FROM media_file WHERE missing = 1")?,
            "players": count(&format!("SELECT count(*) FROM player AS p WHERE NOT {}", super::players::SCAN_PLAYER))?,
        }))
    })?;
    Ok(stats)
}

/// The built-in transcodings (phase 5: four, no others): name, target format, default bit rate.
pub fn transcodings(db: &Db) -> Result<Value, Fault> {
    let found = db.read_blocking(|conn| {
        let mut statement = conn.prepare("SELECT name, target_format, default_bit_rate FROM transcoding ORDER BY name")?;
        let rows = statement
            .query_map([], |r| Ok(json!({ "name": r.get::<_, String>(0)?, "targetFormat": r.get::<_, String>(1)?, "defaultBitRate": r.get::<_, i64>(2)? })))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
    })?;
    Ok(Value::Array(found))
}

/// How the settings page shows one setting: its group, the name the owner writes, Navidrome's default.
struct Shown {
    group: &'static str,
    key: &'static str,
    /// What Navidrome (or the server) does when it is not set; None: nothing to say.
    default: Option<&'static str>,
}

/// The settings shown (`config::SHOWN_SETTINGS`, `SHOWN_SONUS_SETTINGS`), by the name they are looked up with.
fn shown(name: &str) -> Option<Shown> {
    let s = |group, key, default| Some(Shown { group, key, default });
    match name {
        "baseurl" => s("server", "BaseURL", Some("")),
        "address" => s("server", "Address", Some("0.0.0.0")),
        "port" => s("server", "Port", Some("4533")),
        "datafolder" => s("server", "DataFolder", Some(".")),
        "musicfolder" => s("server", "MusicFolder", Some("./music")),
        "cachefolder" => s("server", "CacheFolder", Some("<DataFolder>/cache")),
        "dbpath" => s("server", "DbPath", Some("<DataFolder>/navidrome.db")),
        "loglevel" => s("server", "LogLevel", Some("info")),
        "scanner.enabled" => s("scan", "Scanner.Enabled", Some("true")),
        "scanner.schedule" => s("scan", "Scanner.Schedule", Some("0")),
        "scanner.watcherwait" => s("scan", "Scanner.WatcherWait", Some("5s")),
        "scanner.scanonstartup" => s("scan", "Scanner.ScanOnStartup", Some("true")),
        "sonus.twofactor" => s("auth", "Sonus.TwoFactor", Some("required")),
        "sessiontimeout" => s("auth", "SessionTimeout", Some("48h")),
        "authrequestlimit" => s("auth", "AuthRequestLimit", Some("5")),
        "authwindowlength" => s("auth", "AuthWindowLength", Some("20s")),
        "enableuserediting" => s("auth", "EnableUserEditing", Some("true")),
        "extauth.trustedsources" => s("auth", "ExtAuth.TrustedSources", Some("")),
        "extauth.userheader" => s("auth", "ExtAuth.UserHeader", Some("")),
        "passwordencryptionkey" => s("auth", "PasswordEncryptionKey", None),
        "devautologinusername" => s("auth", "DevAutoLoginUsername", Some("")),
        "httpheaders.frameoptions" => s("auth", "HTTPHeaders.FrameOptions", Some("DENY")),
        "defaultdownsamplingformat" => s("playback", "DefaultDownsamplingFormat", Some("opus")),
        "transcodingcachesize" => s("playback", "TranscodingCacheSize", Some("100MB")),
        "imagecachesize" => s("playback", "ImageCacheSize", Some("100MB")),
        "ffmpegpath" => s("playback", "FFmpegPath", Some("")),
        "transcoding.maxconcurrent" => s("playback", "Transcoding.MaxConcurrent", Some("0")),
        "enablescrobblehistory" => s("playback", "EnableScrobbleHistory", Some("true")),
        "search.backend" => s("playback", "Search.Backend", Some("fts")),
        "subsonic.defaultreportrealpath" => s("playback", "Subsonic.DefaultReportRealPath", Some("false")),
        "SONUS_LOG" => s("sonus", "SONUS_LOG", Some("info")),
        "SONUS_NAVIDROME" => s("sonus", "SONUS_NAVIDROME", Some("on")),
        "SONUS_SCANNER" => s("sonus", "SONUS_SCANNER", Some("go")),
        "SONUS_WEB_DIR" => s("sonus", "SONUS_WEB_DIR", Some("/app/web")),
        "SONUS_RETIRE_LEGACY_UI" => s("sonus", "SONUS_RETIRE_LEGACY_UI", Some("false")),
        "SONUS_RENDITIONS_ENABLED" => s("sonus", "SONUS_RENDITIONS_ENABLED", Some("false")),
        "SONUS_RENDITIONS_DIR" => s("sonus", "SONUS_RENDITIONS_DIR", Some("<DataFolder>/sonus-renditions")),
        "SONUS_RENDITIONS_CONCURRENCY" => s("sonus", "SONUS_RENDITIONS_CONCURRENCY", Some("8")),
        "SONUS_RENDITIONS_HOURS" => s("sonus", "SONUS_RENDITIONS_HOURS", Some("all")),
        "SONUS_RENDITIONS_DELETE_BRAKE" => s("sonus", "SONUS_RENDITIONS_DELETE_BRAKE", Some("10%")),
        "SONUS_RENDITIONS_MIN_FREE" => s("sonus", "SONUS_RENDITIONS_MIN_FREE", Some("5GB")),
        "SONUS_R2_ACCOUNT_ID" => s("mirror", "SONUS_R2_ACCOUNT_ID", None),
        "SONUS_R2_BUCKET" => s("mirror", "SONUS_R2_BUCKET", None),
        "SONUS_R2_ACCESS_KEY_ID" => s("mirror", "SONUS_R2_ACCESS_KEY_ID", None),
        "SONUS_R2_SECRET_ACCESS_KEY" => s("mirror", "SONUS_R2_SECRET_ACCESS_KEY", None),
        "SONUS_R2_UPLOAD_RATE" => s("mirror", "SONUS_R2_UPLOAD_RATE", Some("2MB")),
        "SONUS_R2_UPLOAD_HOURS" => s("mirror", "SONUS_R2_UPLOAD_HOURS", Some(crate::mirror::DEFAULT_UPLOAD_HOURS)),
        "SONUS_R2_DAILY_UPLOAD" => s("mirror", "SONUS_R2_DAILY_UPLOAD", Some("20GB")),
        "SONUS_R2_REDIRECT" => s("mirror", "SONUS_R2_REDIRECT", Some("away")),
        "SONUS_R2_HOME_NAME" => s("mirror", "SONUS_R2_HOME_NAME", None),
        "SONUS_R2_DELETE_BRAKE" => s("mirror", "SONUS_R2_DELETE_BRAKE", Some("10%")),
        _ => None,
    }
}

const GROUPS: [(&str, &str); 6] =
    [("server", "Server"), ("scan", "Scanning"), ("auth", "Sign-in and security"), ("playback", "Playback"), ("sonus", "Sonus"), ("mirror", "R2 mirror")];

/// The settings page: each group's settings, each with its value (the default when unset; for a secret only whether
/// it is set: `value` null, `sensitive` true, `configured`), and where it came from. Without Navidrome the two settings
/// that follow from that are shown as they are in force.
pub fn config(facts: &Facts) -> Value {
    let alone = facts.alone();
    let groups: Vec<Value> = GROUPS
        .iter()
        .map(|(id, label)| {
            let items: Vec<Value> = facts
                .seen
                .iter()
                .filter_map(|seen| shown(seen.name).filter(|s| s.group == *id).map(|s| (seen, s)))
                .map(|(seen, shown)| {
                    let sensitive = SECRET_SETTINGS.contains(&seen.name);
                    let value = match seen.name {
                        _ if sensitive => Value::Null,
                        "SONUS_SCANNER" if alone => json!("rust"),
                        "SONUS_RETIRE_LEGACY_UI" if alone => json!("true"),
                        _ => json!(seen.value.as_deref().or(shown.default)),
                    };
                    json!({
                        "key": shown.key,
                        "value": value,
                        "source": seen.source.as_str(),
                        "sensitive": sensitive,
                        "configured": seen.source != Source::Default,
                    })
                })
                .collect();
            json!({ "id": id, "label": label, "items": items })
        })
        .filter(|group| group["items"].as_array().is_some_and(|items| !items.is_empty()))
        .collect();
    json!({ "groups": groups })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{SHOWN_SETTINGS, SHOWN_SONUS_SETTINGS};

    #[test]
    fn every_setting_read_is_shown_in_a_group() {
        for name in SHOWN_SETTINGS.iter().chain(SHOWN_SONUS_SETTINGS) {
            let shown = shown(name).unwrap_or_else(|| panic!("{name} has no place on the settings page"));
            assert!(GROUPS.iter().any(|(id, _)| *id == shown.group), "{name}");
        }
        for secret in SECRET_SETTINGS {
            assert!(SHOWN_SETTINGS.contains(secret) || SHOWN_SONUS_SETTINGS.contains(secret), "{secret}");
        }
    }

    #[test]
    fn without_navidrome_the_settings_that_follow_are_shown_as_they_are() {
        let unset = |name| Seen { name, value: None, source: Source::Default };
        let facts = |navidrome: Option<&str>| Facts {
            seen: vec![
                Seen { name: "SONUS_NAVIDROME", value: navidrome.map(str::to_string), source: Source::Environment },
                unset("SONUS_SCANNER"),
                unset("SONUS_RETIRE_LEGACY_UI"),
            ],
            ..Facts::default()
        };
        let shown = |facts: &Facts| -> Vec<String> {
            let page = config(facts);
            page["groups"][0]["items"].as_array().unwrap().iter().map(|item| item["value"].as_str().unwrap().to_string()).collect()
        };
        assert_eq!(shown(&facts(Some("off"))), ["off", "rust", "true"]);
        assert_eq!(shown(&facts(Some("on"))), ["on", "go", "false"]);
        assert_eq!(shown(&facts(None)), ["on", "go", "false"]);
        assert!(facts(Some(" off ")).alone() && !facts(None).alone() && !Facts::default().alone());
    }

    #[test]
    fn mirror_limits_match_runtime_defaults() {
        use crate::library::transcoder::parse_bytes;
        use crate::mirror::{DEFAULT_DAILY_UPLOAD, DEFAULT_UPLOAD_RATE};
        for (key, expected) in [("SONUS_R2_UPLOAD_RATE", DEFAULT_UPLOAD_RATE), ("SONUS_R2_DAILY_UPLOAD", DEFAULT_DAILY_UPLOAD)] {
            assert_eq!(shown(key).unwrap().default.and_then(parse_bytes), Some(expected));
        }
        assert_eq!(shown("SONUS_R2_REDIRECT").unwrap().default, Some("away"));
    }

    #[test]
    fn secrets_are_never_shown_and_sources_are() {
        let facts = Facts {
            seen: vec![
                Seen { name: "passwordencryptionkey", value: Some("leak".into()), source: Source::Environment },
                Seen { name: "SONUS_R2_SECRET_ACCESS_KEY", value: Some("leak".into()), source: Source::Environment },
                Seen { name: "sessiontimeout", value: Some("24h".into()), source: Source::File },
                Seen { name: "scanner.schedule", value: None, source: Source::Default },
            ],
            ..Facts::default()
        };
        let page = config(&facts);
        let text = page.to_string();
        assert!(!text.contains("leak"), "{text}");
        let auth = page["groups"].as_array().unwrap().iter().find(|g| g["id"] == "auth").unwrap();
        let key = auth["items"].as_array().unwrap().iter().find(|i| i["key"] == "PasswordEncryptionKey").unwrap();
        assert_eq!((key["value"].clone(), key["sensitive"].clone(), key["configured"].clone()), (Value::Null, json!(true), json!(true)));
        let timeout = auth["items"].as_array().unwrap().iter().find(|i| i["key"] == "SessionTimeout").unwrap();
        assert_eq!((timeout["value"].clone(), timeout["source"].clone()), (json!("24h"), json!("file")));
        let scan = page["groups"].as_array().unwrap().iter().find(|g| g["id"] == "scan").unwrap();
        assert_eq!(scan["items"][0]["value"], "0", "the default when unset");
        assert_eq!(scan["items"][0]["source"], "default");
    }
}
