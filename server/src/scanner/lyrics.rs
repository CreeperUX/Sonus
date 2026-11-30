//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! Embedded lyrics parsing (LRC, Enhanced LRC, `[bg:]` background vocals, plain text) and
//! JSON serialization matching `model/lyrics.go` and `model/lyrics_lrc.go`.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cue {
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub value: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub agent_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub id: String,
    pub role: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub value: String,
    pub cue: Vec<Cue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lyrics {
    pub display_artist: String,
    pub display_title: String,
    pub kind: String,
    pub lang: String,
    pub agents: Vec<Agent>,
    pub line: Vec<Line>,
    pub offset: Option<i64>,
    pub synced: bool,
}

impl Lyrics {
    pub fn is_empty(&self) -> bool {
        self.line.is_empty()
    }

    pub fn to_json_value(&self) -> Value {
        let mut obj = Map::new();
        if !self.display_artist.is_empty() {
            obj.insert("displayArtist".into(), Value::String(self.display_artist.clone()));
        }
        if !self.display_title.is_empty() {
            obj.insert("displayTitle".into(), Value::String(self.display_title.clone()));
        }
        if !self.kind.is_empty() {
            obj.insert("kind".into(), Value::String(self.kind.clone()));
        }
        obj.insert("lang".into(), Value::String(self.lang.clone()));
        if !self.agents.is_empty() {
            let agents: Vec<Value> = self
                .agents
                .iter()
                .map(|a| {
                    let mut ao = Map::new();
                    ao.insert("id".into(), Value::String(a.id.clone()));
                    ao.insert("role".into(), Value::String(a.role.clone()));
                    if !a.name.is_empty() {
                        ao.insert("name".into(), Value::String(a.name.clone()));
                    }
                    Value::Object(ao)
                })
                .collect();
            obj.insert("agents".into(), Value::Array(agents));
        }
        let lines: Vec<Value> = self
            .line
            .iter()
            .map(|l| {
                let mut lo = Map::new();
                if let Some(s) = l.start {
                    lo.insert("start".into(), Value::from(s));
                }
                if let Some(e) = l.end {
                    lo.insert("end".into(), Value::from(e));
                }
                lo.insert("value".into(), Value::String(l.value.clone()));
                if !l.cue.is_empty() {
                    let cues: Vec<Value> = l
                        .cue
                        .iter()
                        .map(|c| {
                            let mut co = Map::new();
                            if let Some(s) = c.start {
                                co.insert("start".into(), Value::from(s));
                            }
                            if let Some(e) = c.end {
                                co.insert("end".into(), Value::from(e));
                            }
                            co.insert("value".into(), Value::String(c.value.clone()));
                            co.insert("byteStart".into(), Value::from(c.byte_start));
                            co.insert("byteEnd".into(), Value::from(c.byte_end));
                            if !c.agent_id.is_empty() {
                                co.insert("agentId".into(), Value::String(c.agent_id.clone()));
                            }
                            Value::Object(co)
                        })
                        .collect();
                    lo.insert("cue".into(), Value::Array(cues));
                }
                Value::Object(lo)
            })
            .collect();
        obj.insert("line".into(), Value::Array(lines));
        if let Some(off) = self.offset {
            obj.insert("offset".into(), Value::from(off));
        }
        obj.insert("synced".into(), Value::Bool(self.synced));
        Value::Object(obj)
    }
}

/// Serializes a list of `Lyrics` matching Navidrome's `LyricList.MarshalJSON` (`[]` when empty).
pub fn serialize_lyrics_json(list: &[Lyrics]) -> String {
    if list.is_empty() {
        return "[]".to_string();
    }
    let arr: Vec<Value> = list.iter().map(Lyrics::to_json_value).collect();
    serde_json::to_string(&arr).unwrap_or_else(|_| "[]".to_string())
}

const TIME_RX_STR: &str = r"\[([0-9]{1,2}:)?([0-9]{1,2}):([0-9]{1,2})(\.[0-9]{1,3})?\]";

// Go's RE2 `\s` is `[\t\n\f\r ]`: ASCII only, and without the vertical tab the regex crate's ASCII `\s` has.
static SYNC_RX: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(^|\n)[\t\n\f\r ]*{TIME_RX_STR}")).expect("regex"));
static TIME_RX: LazyLock<Regex> = LazyLock::new(|| Regex::new(TIME_RX_STR).expect("regex"));
static LRC_ID_RX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[(ar|ti|offset|lang):([^\]]+)\]").expect("regex"));
static BG_TAG_RX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[bg:(.*)\]$").expect("regex"));
static UNKNOWN_TAG_RX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[[A-Za-z][^\]\:]*:[^\]]*\]").expect("regex"));
static ENHANCED_LRC_RX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<([0-9]{1,2}:)?([0-9]{1,2}):([0-9]{1,2})(\.[0-9]{1,3})?>").expect("regex"));

/// Parses raw lyrics content (LRC / Enhanced LRC / plain text), returning non-empty `Lyrics`.
pub fn parse_lyrics(language: &str, raw_text: &str) -> Option<Lyrics> {
    let text = raw_text.strip_prefix('\u{feff}').unwrap_or(raw_text);
    // Normalize CRLF / CR to LF
    let text = text.replace("\r\n", "\n").replace('\r', "\n");

    let mut lang = language.to_string();
    let mut artist = String::new();
    let mut title = String::new();
    let mut offset: Option<i64> = None;

    let synced = SYNC_RX.is_match(&text);
    let mut structured_lines = Vec::<Line>::new();
    let mut prior_line = String::new();
    let mut valid_line = false;
    let mut repeated = false;
    let mut has_bg = false;
    let mut timestamps = Vec::<i64>::new();
    let mut pending_bg = Vec::<String>::new();

    let flush_line = |prior_line: &str, timestamps: &mut Vec<i64>, pending_bg: &mut Vec<String>, has_bg: &mut bool, structured_lines: &mut Vec<Line>| {
        let (value, cues) = parse_enhanced_line(prior_line);
        let (value, cues, merged) = merge_bg_layers(value, cues, pending_bg);
        *has_bg = *has_bg || merged;
        let first_ts = timestamps.first().copied().unwrap_or(0);
        for &ts in timestamps.iter() {
            structured_lines.push(Line { start: Some(ts), end: None, value: value.clone(), cue: shift_elrc_cues(&cues, ts - first_ts) });
        }
        timestamps.clear();
        pending_bg.clear();
    };

    for raw_line in text.split('\n') {
        let line = raw_line.trim();
        if line.is_empty() {
            if valid_line {
                prior_line.push('\n');
            }
            continue;
        }

        if synced {
            if let Some(cap) = LRC_ID_RX.captures(line) {
                match &cap[1] {
                    "ar" => artist = cap[2].trim().to_string(),
                    "lang" => lang = cap[2].trim().to_string(),
                    "offset" => {
                        if let Ok(off) = cap[2].trim().parse::<i64>() {
                            offset = Some(off);
                        }
                    }
                    "ti" => title = cap[2].trim().to_string(),
                    _ => {}
                }
                continue;
            }

            if let Some(cap) = BG_TAG_RX.captures(line) {
                if valid_line {
                    pending_bg.push(cap[1].to_string());
                }
                continue;
            }

            if UNKNOWN_TAG_RX.is_match(line) {
                continue;
            }

            let matches: Vec<_> = TIME_RX.captures_iter(line).collect();
            if matches.len() > 1 {
                repeated = true;
            }
            if matches.is_empty() || matches[0].get(0).map(|m| m.start()) != Some(0) {
                if valid_line {
                    prior_line.push('\n');
                    prior_line.push_str(line);
                }
                continue;
            }

            if valid_line {
                flush_line(&prior_line, &mut timestamps, &mut pending_bg, &mut has_bg, &mut structured_lines);
            }

            let mut end = 0usize;
            for cap in &matches {
                let full = cap.get(0).unwrap();
                if end != 0 && !line[end..full.start()].trim().is_empty() {
                    break;
                }
                end = full.end();
                if let Some(ms) = parse_time_captures(cap) {
                    timestamps.push(ms);
                }
            }
            prior_line = if end >= line.len() { String::new() } else { line[end..].trim().to_string() };
            valid_line = true;
        } else {
            structured_lines.push(Line { start: None, end: None, value: line.to_string(), cue: Vec::new() });
        }
    }

    if valid_line {
        flush_line(&prior_line, &mut timestamps, &mut pending_bg, &mut has_bg, &mut structured_lines);
    }

    if has_bg {
        for line in &mut structured_lines {
            for cue in &mut line.cue {
                if cue.agent_id.is_empty() {
                    cue.agent_id = "main".to_string();
                }
            }
        }
    }

    if repeated {
        structured_lines.sort_by_key(|l| l.start.unwrap_or(0));
    }

    if structured_lines.is_empty() {
        return None;
    }

    let agents = if has_bg {
        vec![Agent { id: "main".into(), role: "main".into(), name: String::new() }, Agent { id: "main:bg".into(), role: "bg".into(), name: String::new() }]
    } else {
        Vec::new()
    };

    Some(Lyrics { display_artist: artist, display_title: title, kind: String::new(), lang, agents, line: structured_lines, offset, synced })
}

fn parse_time_captures(cap: &regex::Captures<'_>) -> Option<i64> {
    let hours: i64 = match cap.get(1) {
        Some(m) => m.as_str().trim_end_matches(':').parse().ok()?,
        None => 0,
    };
    let minutes: i64 = cap.get(2)?.as_str().parse().ok()?;
    let secs: i64 = cap.get(3)?.as_str().parse().ok()?;
    let millis: i64 = match cap.get(4) {
        Some(m) => {
            let s = m.as_str(); // includes leading '.'
            let mut val: i64 = s[1..].parse().ok()?;
            if s.len() == 3 {
                val *= 10;
            } else if s.len() == 2 {
                val *= 100;
            }
            val
        }
        None => 0,
    };
    Some((((hours * 60) + minutes) * 60 + secs) * 1000 + millis)
}

fn parse_enhanced_line(text: &str) -> (String, Vec<Cue>) {
    let matches: Vec<_> = ENHANCED_LRC_RX.captures_iter(text).collect();
    if matches.is_empty() {
        return (text.trim().to_string(), Vec::new());
    }

    struct Seg {
        start: i64,
        raw_start: usize,
        raw_end: usize,
    }
    let mut segments = Vec::with_capacity(matches.len());
    let mut raw_value = String::new();
    let mut trailing_end: Option<i64> = None;

    for (i, cap) in matches.iter().enumerate() {
        let Some(ms) = parse_time_captures(cap) else {
            continue;
        };
        let full = cap.get(0).unwrap();
        let text_start = full.end();
        let text_end = if i + 1 < matches.len() { matches[i + 1].get(0).unwrap().start() } else { text.len() };
        let word = &text[text_start..text_end];
        if word.is_empty() {
            if i == matches.len() - 1 {
                trailing_end = Some(ms);
            }
            continue;
        }
        let raw_start = raw_value.len();
        raw_value.push_str(word);
        segments.push(Seg { start: ms, raw_start, raw_end: raw_value.len() });
    }

    if segments.is_empty() {
        let stripped = ENHANCED_LRC_RX.replace_all(text, "");
        return (stripped.trim().to_string(), Vec::new());
    }

    let left_trim = raw_value.len() - raw_value.trim_start().len();
    let right_trim = raw_value.len() - raw_value.trim_end().len();
    let trimmed_end = raw_value.len().saturating_sub(right_trim).max(left_trim);

    let mut cues = Vec::with_capacity(segments.len());
    for seg in segments {
        let bs = seg.raw_start.max(left_trim);
        let be = seg.raw_end.min(trimmed_end);
        if bs >= be {
            continue;
        }
        cues.push(Cue {
            start: Some(seg.start),
            end: None,
            value: raw_value[bs..be].to_string(),
            byte_start: bs - left_trim,
            byte_end: be - left_trim - 1,
            agent_id: String::new(),
        });
    }
    if let (Some(te), Some(last)) = (trailing_end, cues.last_mut()) {
        last.end = Some(te);
    }
    (raw_value.trim().to_string(), cues)
}

fn merge_bg_layers(mut value: String, mut cues: Vec<Cue>, bg_lines: &[String]) -> (String, Vec<Cue>, bool) {
    let mut merged = false;
    for bg in bg_lines {
        let (bg_val, bg_cues) = parse_enhanced_line(bg);
        if bg_cues.is_empty() {
            continue;
        }
        let offset = if !value.is_empty() {
            let off = value.len() + 1;
            value.push(' ');
            off
        } else {
            0
        };
        value.push_str(&bg_val);
        for mut c in bg_cues {
            c.byte_start += offset;
            c.byte_end += offset;
            c.agent_id = "main:bg".to_string();
            cues.push(c);
        }
        merged = true;
    }
    (value, cues, merged)
}

fn shift_elrc_cues(base: &[Cue], offset_ms: i64) -> Vec<Cue> {
    base.iter()
        .map(|c| {
            let mut copy = c.clone();
            if let Some(s) = copy.start {
                copy.start = Some(s + offset_ms);
            }
            if let Some(e) = copy.end {
                copy.end = Some(e + offset_ms);
            }
            copy
        })
        .collect()
}
