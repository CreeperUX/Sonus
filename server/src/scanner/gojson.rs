//! JSON text exactly as Go's `encoding/json` writes it for the columns the scanner stores: strings escaped as Go
//! escapes them (HTML-safe: `<`, `>`, `&`, U+2028 and U+2029 as `\u` sequences), map keys sorted, struct fields in
//! their declared order. `serde_json` writes the same values with different text (it does not escape `&`, and its
//! maps sort every object's keys, where Go keeps a struct's field order), which every reader parses the same but a
//! byte-for-byte comparison with the frozen Go's database does not.

use std::collections::BTreeMap;

use super::lyrics::Lyrics;
use super::metadata::{Participants, Tag, Tags};

/// Appends `s` as a JSON string, escaped as Go's `encoding/json` (`encodeState.string` with HTML escaping) does.
pub fn push_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '<' | '>' | '&' => out.push_str(&format!("\\u00{:02x}", c as u32)),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u00{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `s` as a JSON string.
pub fn string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    push_string(&mut out, s);
    out
}

/// A `[]string` (`null` for Go's nil slice is never written here: callers pass what Go has, a non-nil slice).
pub fn string_array(items: &[String]) -> String {
    let mut out = String::from("[");
    for (i, s) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_string(&mut out, s);
    }
    out.push(']');
    out
}

/// `persistence/sql_tags.go::marshalTags`: `{"<name>":[{"id":"…","value":"…"},…],…}`, names sorted.
pub fn tags(tags: &Tags) -> String {
    let mut out = String::from("{");
    let mut first = true;
    for (name, values) in &tags.0 {
        if values.is_empty() {
            continue;
        }
        if !first {
            out.push(',');
        }
        first = false;
        push_string(&mut out, name);
        out.push_str(":[");
        for (i, v) in values.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"id\":");
            push_string(&mut out, &Tag::new(name, v).id);
            out.push_str(",\"value\":");
            push_string(&mut out, v);
            out.push('}');
        }
        out.push(']');
    }
    out.push('}');
    out
}

/// `persistence/sql_participations.go::marshalParticipants`: `{"<role>":[{"id":"…","name":"…","subRole":"…"},…]}`,
/// roles sorted, `subRole` left out when empty, a role without artists left out.
pub fn participants(p: &Participants) -> String {
    let mut out = String::from("{");
    let mut first = true;
    for (role, list) in &p.0 {
        if list.is_empty() {
            continue;
        }
        if !first {
            out.push(',');
        }
        first = false;
        push_string(&mut out, role);
        out.push_str(":[");
        for (i, part) in list.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"id\":");
            push_string(&mut out, &part.artist.id);
            out.push_str(",\"name\":");
            push_string(&mut out, &part.artist.name);
            if !part.sub_role.is_empty() {
                out.push_str(",\"subRole\":");
                push_string(&mut out, &part.sub_role);
            }
            out.push('}');
        }
        out.push(']');
    }
    out.push('}');
    out
}

/// A `map[int]string` (an album's `discs`): Go sorts the keys as the strings it writes (`"10"` before `"2"`).
pub fn int_string_map(map: &BTreeMap<i32, String>) -> String {
    let mut entries: Vec<(String, &String)> = map.iter().map(|(k, v)| (k.to_string(), v)).collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = String::from("{");
    for (i, (k, v)) in entries.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_string(&mut out, k);
        out.push(':');
        push_string(&mut out, v);
    }
    out.push('}');
    out
}

/// `model.LyricList.MarshalJSON`: `[]` when empty, else each `Lyrics` with the fields in `model/lyrics.go`'s order.
pub fn lyrics(list: &[Lyrics]) -> String {
    if list.is_empty() {
        return "[]".to_string();
    }
    let mut out = String::from("[");
    for (i, l) in list.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('{');
        let mut fields: Vec<String> = Vec::new();
        if !l.display_artist.is_empty() {
            fields.push(format!("\"displayArtist\":{}", string(&l.display_artist)));
        }
        if !l.display_title.is_empty() {
            fields.push(format!("\"displayTitle\":{}", string(&l.display_title)));
        }
        if !l.kind.is_empty() {
            fields.push(format!("\"kind\":{}", string(&l.kind)));
        }
        fields.push(format!("\"lang\":{}", string(&l.lang)));
        if !l.agents.is_empty() {
            let agents: Vec<String> = l
                .agents
                .iter()
                .map(|a| {
                    let mut s = format!("{{\"id\":{},\"role\":{}", string(&a.id), string(&a.role));
                    if !a.name.is_empty() {
                        s.push_str(&format!(",\"name\":{}", string(&a.name)));
                    }
                    s.push('}');
                    s
                })
                .collect();
            fields.push(format!("\"agents\":[{}]", agents.join(",")));
        }
        let lines: Vec<String> = l
            .line
            .iter()
            .map(|line| {
                let mut f: Vec<String> = Vec::new();
                if let Some(s) = line.start {
                    f.push(format!("\"start\":{s}"));
                }
                if let Some(e) = line.end {
                    f.push(format!("\"end\":{e}"));
                }
                f.push(format!("\"value\":{}", string(&line.value)));
                if !line.cue.is_empty() {
                    let cues: Vec<String> = line
                        .cue
                        .iter()
                        .map(|c| {
                            let mut g: Vec<String> = Vec::new();
                            if let Some(s) = c.start {
                                g.push(format!("\"start\":{s}"));
                            }
                            if let Some(e) = c.end {
                                g.push(format!("\"end\":{e}"));
                            }
                            g.push(format!("\"value\":{}", string(&c.value)));
                            g.push(format!("\"byteStart\":{}", c.byte_start));
                            g.push(format!("\"byteEnd\":{}", c.byte_end));
                            if !c.agent_id.is_empty() {
                                g.push(format!("\"agentId\":{}", string(&c.agent_id)));
                            }
                            format!("{{{}}}", g.join(","))
                        })
                        .collect();
                    f.push(format!("\"cue\":[{}]", cues.join(",")));
                }
                format!("{{{}}}", f.join(","))
            })
            .collect();
        fields.push(format!("\"line\":[{}]", lines.join(",")));
        if let Some(off) = l.offset {
            fields.push(format!("\"offset\":{off}"));
        }
        fields.push(format!("\"synced\":{}", l.synced));
        out.push_str(&fields.join(","));
        out.push('}');
    }
    out.push(']');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::lyrics::{Agent, Cue, Line};
    use crate::scanner::metadata::{Artist, Participant};

    /// Go's escape of a character (a backslash, `u`, four hex digits), built here.
    fn u(c: char) -> String {
        format!("\\u{:04x}", c as u32)
    }

    #[test]
    fn strings_are_escaped_as_go_escapes_them() {
        assert_eq!(string("Simon & Garfunkel <live>"), format!("\"Simon {} Garfunkel {}live{}\"", u('&'), u('<'), u('>')));
        assert_eq!(string("a\"b\\c\nd\te\u{1}\u{8}\u{c}"), r#""a\"b\\c\nd\te\u0001\b\f""#);
        assert_eq!(string("\u{2028}\u{2029}é林"), "\"\\u2028\\u2029é林\"");
    }

    #[test]
    fn maps_sort_their_keys_as_go_does() {
        let mut discs = BTreeMap::new();
        discs.insert(1, String::new());
        discs.insert(2, "B".to_string());
        discs.insert(10, "J".to_string());
        assert_eq!(int_string_map(&discs), r#"{"1":"","10":"J","2":"B"}"#);
        let mut t = Tags::default();
        t.0.insert("genre".into(), vec!["Rock & Roll".into()]);
        t.0.insert("empty".into(), vec![]);
        assert_eq!(tags(&t), format!(r#"{{"genre":[{{"id":"{}","value":"Rock {} Roll"}}]}}"#, Tag::new("genre", "Rock & Roll").id, u('&')));
        let a = |id: &str, name: &str| Artist {
            id: id.into(),
            name: name.into(),
            sort_artist_name: String::new(),
            order_artist_name: String::new(),
            mbz_artist_id: String::new(),
        };
        let mut p = Participants::default();
        p.0.insert("performer".into(), vec![Participant { artist: a("2", "B"), sub_role: "guitar".into() }]);
        p.0.insert("artist".into(), vec![Participant { artist: a("1", "A"), sub_role: String::new() }]);
        p.0.insert("composer".into(), vec![]);
        assert_eq!(participants(&p), r#"{"artist":[{"id":"1","name":"A"}],"performer":[{"id":"2","name":"B","subRole":"guitar"}]}"#);
    }

    #[test]
    fn lyrics_keep_gos_field_order() {
        let l = Lyrics {
            display_artist: String::new(),
            display_title: String::new(),
            kind: "main".into(),
            lang: "eng".into(),
            agents: vec![Agent { id: "main".into(), role: "main".into(), name: String::new() }],
            line: vec![Line {
                start: Some(1000),
                end: Some(2000),
                value: "a & b".into(),
                cue: vec![Cue { start: Some(1000), end: None, value: "a".into(), byte_start: 0, byte_end: 1, agent_id: "main".into() }],
            }],
            offset: Some(-250),
            synced: true,
        };
        assert_eq!(
            lyrics(&[l]),
            r#"[{"kind":"main","lang":"eng","agents":[{"id":"main","role":"main"}],"line":[{"start":1000,"end":2000,"value":"a AMP b","cue":[{"start":1000,"value":"a","byteStart":0,"byteEnd":1,"agentId":"main"}]}],"offset":-250,"synced":true}]"#
                .replace("AMP", &u('&'))
        );
        assert_eq!(lyrics(&[]), "[]");
    }
}
