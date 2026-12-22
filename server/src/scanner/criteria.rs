//! A smart playlist file (`.nsp`) read as the frozen Go reads it, and its rules written back as Go writes the
//! `playlist.rules` column: `core/playlists/parse_nsp.go`, `model/criteria` (`criteria.go`, `json.go`, `fields.go`),
//! `utils/jsoncommentstrip`, `utils/time.go`. Go keeps the rules as decoded JSON values (`map[string]any`) and writes
//! them with `encoding/json`, so the text here is Go's: struct fields in their declared order, map keys sorted,
//! strings escaped HTML-safe, numbers as Go formats a `float64`.

use std::fmt::Write as _;

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::Value;

use super::gojson;
use crate::library::search::go_lower;

/// What an `.nsp` file gives a playlist (`nspFile`): its name, comment and visibility when the file sets them, and the
/// rules as `json.Marshal` writes them into `playlist.rules`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmartPlaylist {
    pub name: String,
    pub comment: String,
    pub public: Option<bool>,
    /// `json.Marshal(criteria)`: `Err` when Go's marshal fails (an expression that is not exactly one field), which
    /// fails the playlist's write and so its import.
    pub rules: Result<String, String>,
}

/// `parseNSP` on the file's text (already through `ioutils.UTF8Reader` and cut at 100 KiB): comments stripped
/// (`jsoncommentstrip`), then `nspFile.UnmarshalJSON`. An error is an import that fails (the playlist is skipped).
pub fn parse_nsp(text: &[u8]) -> Result<SmartPlaylist, String> {
    let stripped = strip_comments(text);
    let top: Value = serde_json::from_slice(&stripped).map_err(|e| format!("JSON parsing error in SmartPlaylist: {e}"))?;
    let Value::Object(map) = &top else {
        return Err("JSON parsing error in SmartPlaylist: not an object".to_string());
    };
    let name = map.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
    let comment = map.get("comment").and_then(Value::as_str).unwrap_or_default().to_string();
    let public = map.get("public").and_then(Value::as_bool);
    let ordered: Ordered = serde_json::from_slice(&stripped).map_err(|e| format!("JSON parsing error in SmartPlaylist: {e}"))?;
    let criteria = Criteria::from_fields(ordered.0)?;
    Ok(SmartPlaylist { name, comment, public, rules: criteria.marshal() })
}

/// `jsoncommentstrip.NewReader`: `//` and `/* */` comments outside strings removed (a line comment keeps its line
/// end), a `/` that starts no comment kept.
pub fn strip_comments(input: &[u8]) -> Vec<u8> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Normal,
        InString,
        InStringEscape,
        MaybeComment,
        LineComment,
        BlockComment,
        MaybeBlockEnd,
    }
    let mut out = Vec::with_capacity(input.len());
    let mut state = State::Normal;
    for &b in input {
        state = match state {
            State::Normal => match b {
                b'"' => {
                    out.push(b);
                    State::InString
                }
                b'/' => State::MaybeComment,
                _ => {
                    out.push(b);
                    State::Normal
                }
            },
            State::InString => {
                out.push(b);
                match b {
                    b'\\' => State::InStringEscape,
                    b'"' => State::Normal,
                    _ => State::InString,
                }
            }
            State::InStringEscape => {
                out.push(b);
                State::InString
            }
            State::MaybeComment => match b {
                b'/' => State::LineComment,
                b'*' => State::BlockComment,
                _ => {
                    // not a comment: the '/' and this byte, read again in the normal state (Go unreads it when its
                    // buffer is full, and emits it right away otherwise: either way as a plain byte)
                    out.push(b'/');
                    out.push(b);
                    State::Normal
                }
            },
            State::LineComment => {
                if b == b'\n' || b == b'\r' {
                    out.push(b);
                    State::Normal
                } else {
                    State::LineComment
                }
            }
            State::BlockComment => {
                if b == b'*' {
                    State::MaybeBlockEnd
                } else {
                    State::BlockComment
                }
            }
            State::MaybeBlockEnd => match b {
                b'/' => State::Normal,
                b'*' => State::MaybeBlockEnd,
                _ => State::BlockComment,
            },
        };
    }
    if state == State::MaybeComment {
        out.push(b'/');
    }
    out
}

/// A JSON object's members in their order (Go decodes struct fields and conjunction members as they come).
struct Ordered(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Ordered {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Ordered;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Ordered, A::Error> {
                let mut out = Vec::new();
                while let Some((k, v)) = map.next_entry::<String, Value>()? {
                    out.push((k, v));
                }
                Ok(Ordered(out))
            }
        }
        d.deserialize_map(V)
    }
}

/// One expression of the rules (`criteria.Expression`).
#[derive(Debug, Clone, PartialEq)]
pub enum Expression {
    /// An operator (`is`, `contains`, `inTheRange`, …) and its decoded map (`map[string]any`).
    Op(&'static str, serde_json::Map<String, Value>),
    All(Vec<Expression>),
    Any(Vec<Expression>),
}

/// `criteria.Criteria`.
#[derive(Debug, Clone, PartialEq)]
pub struct Criteria {
    pub expression: Expression,
    pub sort: String,
    pub order: String,
    pub limit: i64,
    pub limit_percent: i64,
    pub offset: i64,
    pub refresh_delay_ns: i64,
}

/// The operators `unmarshalExpression` knows, by lower-cased key, with the name `marshalExpression` writes.
const OPERATORS: &[(&str, &str)] = &[
    ("is", "is"),
    ("isnot", "isNot"),
    ("gt", "gt"),
    ("lt", "lt"),
    ("contains", "contains"),
    ("notcontains", "notContains"),
    ("startswith", "startsWith"),
    ("endswith", "endsWith"),
    ("intherange", "inTheRange"),
    ("before", "before"),
    ("after", "after"),
    ("inthelast", "inTheLast"),
    ("notinthelast", "notInTheLast"),
    ("inplaylist", "inPlaylist"),
    ("notinplaylist", "notInPlaylist"),
    ("ismissing", "isMissing"),
    ("ispresent", "isPresent"),
];

/// `fields.go`: the fields `normalizeBoolFields` turns into booleans (looked up lower-cased).
const BOOLEAN_FIELDS: &[&str] = &["hascoverart", "compilation", "missing", "loved", "albumloved", "artistloved"];

/// How deep `all` and `any` may be nested when rules are followed: SQLite bounds an expression's depth, and so does this
/// server's stack.
const MAX_DEPTH: usize = 50;

impl Criteria {
    /// The rules as `playlist.rules` holds them.
    pub fn from_json(text: &str) -> Result<Self, String> {
        fn depth(rule: &Expression) -> usize {
            match rule {
                Expression::All(list) | Expression::Any(list) => 1 + list.iter().map(depth).max().unwrap_or(0),
                Expression::Op(..) => 1,
            }
        }
        let ordered: Ordered = serde_json::from_str(text).map_err(|e| format!("rules that are not JSON: {e}"))?;
        let criteria = Criteria::from_fields(ordered.0)?;
        if depth(&criteria.expression) > MAX_DEPTH {
            return Err(format!("rules nested more than {MAX_DEPTH} deep"));
        }
        Ok(criteria)
    }

    /// `Criteria.UnmarshalJSON` over the top-level members in their order: the struct's fields matched as
    /// `encoding/json` matches them (any case; a later member wins), `all` and `any` never both, `limitPercent`
    /// clamped to 0..=100.
    fn from_fields(fields: Vec<(String, Value)>) -> Result<Self, String> {
        let (mut all, mut any): (Option<Value>, Option<Value>) = (None, None);
        let mut c = Criteria {
            expression: Expression::All(Vec::new()),
            sort: String::new(),
            order: String::new(),
            limit: 0,
            limit_percent: 0,
            offset: 0,
            refresh_delay_ns: 0,
        };
        let mut refresh = String::new();
        for (key, value) in fields {
            match go_lower(&key).as_str() {
                "all" => all = Some(value),
                "any" => any = Some(value),
                "sort" => set_string(&mut c.sort, &value, "sort")?,
                "order" => set_string(&mut c.order, &value, "order")?,
                "limit" => set_int(&mut c.limit, &value, "limit")?,
                "limitpercent" => set_int(&mut c.limit_percent, &value, "limitPercent")?,
                "offset" => set_int(&mut c.offset, &value, "offset")?,
                "refreshdelay" => set_string(&mut refresh, &value, "refreshDelay")?,
                _ => {}
            }
        }
        if all.is_some() && any.is_some() {
            return Err("invalid criteria json: 'all' and 'any' cannot both be used at the top level; nest one inside the other instead".to_string());
        }
        let any_rules = any.map(|v| conjunction_members(&v)).transpose()?.unwrap_or_default();
        let all_rules = all.map(|v| conjunction_members(&v)).transpose()?.unwrap_or_default();
        c.expression = if !any_rules.is_empty() {
            Expression::Any(any_rules)
        } else if !all_rules.is_empty() {
            Expression::All(all_rules)
        } else {
            return Err("invalid criteria json. missing rules (key 'all' or 'any')".to_string());
        };
        if !refresh.is_empty() {
            c.refresh_delay_ns = parse_duration(&refresh).map_err(|e| format!("invalid refreshDelay: {e}"))?;
        }
        c.limit_percent = c.limit_percent.clamp(0, 100);
        Ok(c)
    }

    /// `Criteria.MarshalJSON`.
    fn marshal(&self) -> Result<String, String> {
        let mut out = String::from("{");
        let mut first = true;
        let mut field = |out: &mut String, name: &str, value: &str| {
            if !first {
                out.push(',');
            }
            first = false;
            let _ = write!(out, "\"{name}\":{value}");
        };
        // `switch rules := c.Expression.(type)`: an `Any`, an `All`, or anything else wrapped in an `All`
        let wrapped: Vec<Expression>;
        let (all, any): (Option<&[Expression]>, Option<&[Expression]>) = match &self.expression {
            Expression::All(e) => (Some(e), None),
            Expression::Any(e) => (None, Some(e)),
            op @ Expression::Op(..) => {
                wrapped = vec![op.clone()];
                (Some(&wrapped), None)
            }
        };
        if let Some(list) = all.filter(|l| !l.is_empty()) {
            field(&mut out, "all", &marshal_list(list)?);
        }
        if let Some(list) = any.filter(|l| !l.is_empty()) {
            field(&mut out, "any", &marshal_list(list)?);
        }
        if !self.sort.is_empty() {
            field(&mut out, "sort", &gojson::string(&self.sort));
        }
        if !self.order.is_empty() {
            field(&mut out, "order", &gojson::string(&self.order));
        }
        if self.limit != 0 {
            field(&mut out, "limit", &self.limit.to_string());
        }
        if self.limit_percent != 0 {
            field(&mut out, "limitPercent", &self.limit_percent.to_string());
        }
        if self.offset != 0 {
            field(&mut out, "offset", &self.offset.to_string());
        }
        if self.refresh_delay_ns > 0 {
            field(&mut out, "refreshDelay", &gojson::string(&format_duration(self.refresh_delay_ns)));
        }
        out.push('}');
        Ok(out)
    }
}

/// A string field: a JSON string, `null` leaving it as it is, anything else Go's unmarshal error.
fn set_string(dst: &mut String, v: &Value, name: &str) -> Result<(), String> {
    match v {
        Value::String(s) => *dst = s.clone(),
        Value::Null => {}
        _ => return Err(format!("json: cannot unmarshal into Go struct field .{name} of type string")),
    }
    Ok(())
}

/// An `int` field: an integer literal (not `1.0` or `1e2`), `null` leaving it as it is.
fn set_int(dst: &mut i64, v: &Value, name: &str) -> Result<(), String> {
    match v {
        Value::Number(n) if n.is_i64() => *dst = n.as_i64().unwrap_or_default(),
        Value::Null => {}
        _ => return Err(format!("json: cannot unmarshal into Go struct field .{name} of type int")),
    }
    Ok(())
}

/// `unmarshalConjunctionType`: an array of objects, each member an expression (an operator with an object, or a
/// nested `all`/`any` with an array); `null` is no members.
fn conjunction_members(v: &Value) -> Result<Vec<Expression>, String> {
    let items = match v {
        Value::Null => return Ok(Vec::new()),
        Value::Array(items) => items,
        _ => return Err("json: cannot unmarshal into []map[string]json.RawMessage".to_string()),
    };
    let mut out = Vec::new();
    for item in items {
        let members = match item {
            Value::Object(m) => m,
            Value::Null => continue,
            _ => return Err("json: cannot unmarshal into map[string]json.RawMessage".to_string()),
        };
        for (key, value) in members {
            let key = go_lower(key);
            let expr = expression(&key, value).or_else(|| conjunction(&key, value)).ok_or_else(|| format!("invalid expression key '{key}'"))?;
            out.push(expr);
        }
    }
    Ok(out)
}

/// `unmarshalExpression`: a known operator with an object, its boolean fields normalised.
fn expression(op: &str, value: &Value) -> Option<Expression> {
    // JSON null unmarshals into Go's map as nil: an operator with no field, refused only when it is written (`Put`)
    let mut map = match value {
        Value::Object(m) => m.clone(),
        Value::Null => serde_json::Map::new(),
        _ => return None,
    };
    let (_, name) = OPERATORS.iter().find(|(k, _)| *k == op)?;
    let all_fields = matches!(op, "ismissing" | "ispresent");
    for (field, v) in map.iter_mut() {
        if all_fields || BOOLEAN_FIELDS.contains(&go_lower(field).as_str()) {
            if let Some(b) = to_bool(v) {
                *v = Value::Bool(b);
            }
        }
    }
    Some(Expression::Op(name, map))
}

/// `unmarshalConjunction`: `any` or `all` with an array.
fn conjunction(name: &str, value: &Value) -> Option<Expression> {
    if !matches!(value, Value::Array(_) | Value::Null) {
        return None;
    }
    let items = conjunction_members(value).ok()?;
    match name {
        "any" => Some(Expression::Any(items)),
        "all" => Some(Expression::All(items)),
        _ => None,
    }
}

/// `criteria.ToBool`: a bool, a `strconv.ParseBool` string, or the number 0 or 1.
pub fn to_bool(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.as_str() {
            "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
            "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
            _ => None,
        },
        Value::Number(n) => {
            let x = n.as_f64()?;
            if x == 1.0 {
                Some(true)
            } else if x == 0.0 {
                Some(false)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// `json.Marshal([]Expression)`.
fn marshal_list(list: &[Expression]) -> Result<String, String> {
    let mut out = String::from("[");
    for (i, e) in list.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&marshal_expression(e)?);
    }
    out.push(']');
    Ok(out)
}

/// An expression's `MarshalJSON`, as `json.Marshal` keeps it (validated, then compacted with HTML escaping).
fn marshal_expression(e: &Expression) -> Result<String, String> {
    match e {
        Expression::All(list) => Ok(if list.is_empty() { "{}".to_string() } else { format!("{{\"all\":{}}}", marshal_list(list)?) }),
        Expression::Any(list) => Ok(if list.is_empty() { "{}".to_string() } else { format!("{{\"any\":{}}}", marshal_list(list)?) }),
        Expression::Op(name, map) => {
            // `marshalExpression`: exactly one field, its name written as it is (not escaped)
            if map.len() != 1 {
                return Err(format!("invalid {name} expression length {}", map.len()));
            }
            let (field, value) = map.iter().next().expect("one field");
            let raw = format!("{{\"{name}\":{{\"{field}\":{}}}}}", marshal_value(value));
            // `json.Marshal` compacts a Marshaler's output: invalid JSON (a quote or control character in the
            // field name) fails it, and `<`, `>`, `&`, U+2028, U+2029 come out escaped
            if serde_json::from_str::<Value>(&raw).is_err() {
                return Err(format!("json: error calling MarshalJSON for type criteria.{name}"));
            }
            Ok(html_escape(&raw))
        }
    }
}

/// `encoding/json`'s HTML escaping of compacted text.
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' | '>' | '&' => {
                let _ = write!(out, "\\u00{:02x}", c as u32);
            }
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out
}

/// `json.Marshal` of a decoded `any`: numbers are `float64`s, objects sort their keys.
fn marshal_value(v: &Value) -> String {
    match v {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => go_float(n.as_f64().unwrap_or_default()),
        Value::String(s) => gojson::string(s),
        Value::Array(items) => format!("[{}]", items.iter().map(marshal_value).collect::<Vec<_>>().join(",")),
        Value::Object(m) => {
            let members: Vec<String> = m.iter().map(|(k, v)| format!("{}:{}", gojson::string(k), marshal_value(v))).collect();
            format!("{{{}}}", members.join(","))
        }
    }
}

/// `encoding/json`'s `float64`: the shortest text that reads back, `e` form below 1e-6 and from 1e21 (`e-7`, `e+21`).
pub fn go_float(f: f64) -> String {
    let abs = f.abs();
    if abs != 0.0 && !(1e-6..1e21).contains(&abs) {
        let s = format!("{f:e}");
        let (mantissa, exp) = s.split_once('e').unwrap_or((&s, "0"));
        let exp: i32 = exp.parse().unwrap_or(0);
        if exp < 0 { format!("{mantissa}e-{}", -exp) } else { format!("{mantissa}e+{exp:02}") }
    } else if f == 0.0 {
        if f.is_sign_negative() { "-0".to_string() } else { "0".to_string() }
    } else {
        format!("{f}")
    }
}

const NS: i64 = 1;
const US: i64 = 1_000 * NS;
const MS: i64 = 1_000 * US;
const SEC: i64 = 1_000 * MS;
const MIN: i64 = 60 * SEC;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;
const WEEK: i64 = 7 * DAY;

/// `utils.ParseDuration`: `time.ParseDuration` after each `<n>d` and `<n>w` (`-?\d+(\.\d+)?[dw]`) became hours; a
/// negative one refused.
pub fn parse_duration(s: &str) -> Result<i64, String> {
    let expanded = expand_days_weeks(s);
    let d = go_parse_duration(&expanded).map_err(|e| format!("invalid duration {s:?}: {e}"))?;
    if d < 0 {
        return Err(format!("negative duration not allowed: {s:?}"));
    }
    Ok(d)
}

/// The day and week units turned into hours (`strconv.FormatFloat(hours, 'f', -1, 64) + "h"`).
fn expand_days_weeks(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        // a match: optional '-', digits, optional '.' digits, then 'd' or 'w'
        let start = i;
        let mut j = i;
        if b[j] == b'-' {
            j += 1;
        }
        let digits = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > digits {
            let mut k = j;
            if k + 1 < b.len() && b[k] == b'.' && b[k + 1].is_ascii_digit() {
                k += 1;
                while k < b.len() && b[k].is_ascii_digit() {
                    k += 1;
                }
            }
            if k < b.len() && (b[k] == b'd' || b[k] == b'w') {
                let value: f64 = s[start..k].parse().unwrap_or(0.0);
                let hours = if b[k] == b'w' { value * 24.0 * 7.0 } else { value * 24.0 };
                let _ = write!(out, "{}h", format_float_f(hours));
                i = k + 1;
                continue;
            }
        }
        // no match here: one character on (a UTF-8 sequence whole)
        let c = s[start..].chars().next().expect("not at the end");
        out.push(c);
        i = start + c.len_utf8();
    }
    out
}

/// `strconv.FormatFloat(f, 'f', -1, 64)`.
fn format_float_f(f: f64) -> String {
    format!("{f}")
}

/// `time.ParseDuration`.
pub(crate) fn go_parse_duration(s: &str) -> Result<i64, String> {
    let orig = s;
    let mut s = s;
    let mut neg = false;
    if let Some(c) = s.chars().next() {
        if c == '-' || c == '+' {
            neg = c == '-';
            s = &s[1..];
        }
    }
    if s == "0" {
        return Ok(0);
    }
    if s.is_empty() {
        return Err(format!("time: invalid duration {orig:?}"));
    }
    let mut d: u64 = 0;
    while !s.is_empty() {
        let first = s.as_bytes()[0];
        if !(first == b'.' || first.is_ascii_digit()) {
            return Err(format!("time: invalid duration {orig:?}"));
        }
        // the integer part
        let int_len = s.bytes().take_while(u8::is_ascii_digit).count();
        let pre = int_len > 0;
        let v: u64 = if pre { leading_int(&s[..int_len]).ok_or_else(|| format!("time: invalid duration {orig:?}"))? } else { 0 };
        s = &s[int_len..];
        // the fraction
        let mut f: u64 = 0;
        let mut scale: f64 = 1.0;
        let mut post = false;
        if let Some(rest) = s.strip_prefix('.') {
            s = rest;
            let frac_len = s.bytes().take_while(u8::is_ascii_digit).count();
            post = frac_len > 0;
            let (ff, sc) = leading_fraction(&s[..frac_len]);
            f = ff;
            scale = sc;
            s = &s[frac_len..];
        }
        if !pre && !post {
            return Err(format!("time: invalid duration {orig:?}"));
        }
        // the unit
        let unit_len = s.bytes().take_while(|&c| c != b'.' && !c.is_ascii_digit()).count();
        if unit_len == 0 {
            return Err(format!("time: missing unit in duration {orig:?}"));
        }
        let unit = &s[..unit_len];
        s = &s[unit_len..];
        let unit_ns: u64 = match unit {
            "ns" => 1,
            "us" | "\u{b5}s" | "\u{3bc}s" => 1_000,
            "ms" => 1_000_000,
            "s" => 1_000_000_000,
            "m" => 60_000_000_000,
            "h" => 3_600_000_000_000,
            _ => return Err(format!("time: unknown unit {unit:?} in duration {orig:?}")),
        };
        if v > (1u64 << 63) / unit_ns {
            return Err(format!("time: invalid duration {orig:?}"));
        }
        let mut v = v * unit_ns;
        if f > 0 {
            v += (f as f64 * (unit_ns as f64 / scale)) as u64;
            if v > 1u64 << 63 {
                return Err(format!("time: invalid duration {orig:?}"));
            }
        }
        d += v;
        if d > 1u64 << 63 {
            return Err(format!("time: invalid duration {orig:?}"));
        }
    }
    if neg {
        return Ok((d as i64).wrapping_neg());
    }
    if d > (1u64 << 63) - 1 {
        return Err(format!("time: invalid duration {orig:?}"));
    }
    Ok(d as i64)
}

/// `time.leadingInt`: the digits as a number, `None` past 2^63.
fn leading_int(digits: &str) -> Option<u64> {
    let mut x: u64 = 0;
    for c in digits.bytes() {
        if x > (1u64 << 63) / 10 {
            return None;
        }
        x = x * 10 + u64::from(c - b'0');
        if x > 1u64 << 63 {
            return None;
        }
    }
    Some(x)
}

/// `time.leadingFraction`: the digits as a number and their scale, digits past what fits ignored.
fn leading_fraction(digits: &str) -> (u64, f64) {
    let mut x: u64 = 0;
    let mut scale = 1.0;
    let mut overflow = false;
    for c in digits.bytes() {
        if overflow {
            continue;
        }
        if x > ((1u64 << 63) - 1) / 10 {
            overflow = true;
            continue;
        }
        let y = x * 10 + u64::from(c - b'0');
        if y > 1u64 << 63 {
            overflow = true;
            continue;
        }
        x = y;
        scale *= 10.0;
    }
    (x, scale)
}

/// `utils.FormatDuration`: whole weeks and days with those units, the rest as `time.Duration.String`.
pub fn format_duration(d: i64) -> String {
    if d < DAY {
        return format_sub_day(d);
    }
    let mut out = String::new();
    let mut d = d;
    let weeks = d / WEEK;
    if weeks > 0 {
        let _ = write!(out, "{weeks}w");
        d %= WEEK;
    }
    let days = d / DAY;
    if days > 0 {
        let _ = write!(out, "{days}d");
        d %= DAY;
    }
    if d > 0 {
        out.push_str(&format_sub_day(d));
    }
    out
}

fn format_sub_day(d: i64) -> String {
    if d >= HOUR && d % HOUR == 0 {
        return format!("{}h", d / HOUR);
    }
    duration_string(d)
}

/// `time.Duration.String`.
pub fn duration_string(d: i64) -> String {
    if d == 0 {
        return "0s".to_string();
    }
    let neg = d < 0;
    let u = d.unsigned_abs();
    let mut out = String::new();
    if u < SEC as u64 {
        // under a second: one unit, with a fraction
        let (prec, unit) = if u < US as u64 {
            (0, "ns")
        } else if u < MS as u64 {
            (3, "\u{b5}s")
        } else {
            (6, "ms")
        };
        out.push_str(&fmt_frac_int(u, prec));
        out.push_str(unit);
    } else {
        let secs_total = u / SEC as u64;
        let frac = u % SEC as u64;
        let mut s = fmt_frac_int(secs_total % 60 * SEC as u64 + frac, 9);
        s.push('s');
        let mins_total = secs_total / 60;
        if mins_total > 0 {
            s = format!("{}m{s}", mins_total % 60);
            let hours = mins_total / 60;
            if hours > 0 {
                s = format!("{hours}h{s}");
            }
        }
        out = s;
    }
    if neg { format!("-{out}") } else { out }
}

/// `v` / 10^prec, with the fraction's trailing zeros (and a bare `.`) dropped.
fn fmt_frac_int(v: u64, prec: u32) -> String {
    let p = 10u64.pow(prec);
    let int = v / p;
    let frac = v % p;
    if prec == 0 || frac == 0 {
        return int.to_string();
    }
    let digits = format!("{frac:0width$}", width = prec as usize);
    format!("{int}.{}", digits.trim_end_matches('0'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_formats() {
        assert_eq!(go_float(5.0), "5");
        assert_eq!(go_float(0.5), "0.5");
        assert_eq!(go_float(1e21), "1e+21");
        assert_eq!(go_float(1.5e-7), "1.5e-7");
        assert_eq!(go_float(1e20), "100000000000000000000");
        assert_eq!(duration_string(90 * MIN), "1h30m0s");
        assert_eq!(duration_string(1500 * MS), "1.5s");
        assert_eq!(duration_string(300 * MS), "300ms");
        assert_eq!(duration_string(2 * US), "2\u{b5}s");
        assert_eq!(format_duration(3 * DAY + 2 * HOUR), "3d2h");
        assert_eq!(format_duration(WEEK + 90 * MIN), "1w1h30m0s");
        assert_eq!(parse_duration("1.5d").unwrap(), 36 * HOUR);
        assert_eq!(parse_duration("2w").unwrap(), 2 * WEEK);
        assert_eq!(parse_duration("1h30m").unwrap(), 90 * MIN);
        assert!(parse_duration("-1h").is_err());
        assert!(parse_duration("5").is_err());
    }

    #[test]
    fn rules_are_written_as_go_writes_them() {
        let nsp = br#"{
            // a comment
            "name": "Recent", "comment": "c", "public": true,
            "all": [{"inTheLast": {"dateAdded": 30}}, {"is": {"loved": "true"}}, {"any": [{"contains": {"title": "<a&b>"}}]}],
            "sort": "dateAdded", "order": "desc", "limit": 100, "refreshDelay": "36h"
        }"#;
        let p = parse_nsp(nsp).unwrap();
        assert_eq!((p.name.as_str(), p.comment.as_str(), p.public), ("Recent", "c", Some(true)));
        assert_eq!(
            p.rules.unwrap(),
            r#"{"all":[{"inTheLast":{"dateAdded":30}},{"is":{"loved":true}},{"any":[{"contains":{"title":"\u003ca\u0026b\u003e"}}]}],"sort":"dateAdded","order":"desc","limit":100,"refreshDelay":"1d12h"}"#
        );
        // a two-field expression fails Go's marshal
        assert!(parse_nsp(br#"{"all":[{"is":{"title":"a","album":"b"}}]}"#).unwrap().rules.is_err());
        // both top-level groups, or none, fail the parse
        assert!(parse_nsp(br#"{"all":[{"is":{"title":"a"}}],"any":[]}"#).is_err());
        assert!(parse_nsp(br#"{"name":"x"}"#).is_err());
        // an unknown operator fails it too
        assert!(parse_nsp(br#"{"all":[{"bogus":{"title":"a"}}]}"#).is_err());
        // an operator with null: read, then refused when written (Go's Put)
        assert!(parse_nsp(br#"{"all":[{"is":null}]}"#).unwrap().rules.is_err());
        // keys lower-cased as strings.ToLower does it (simple case mapping: the dotted capital I is i)
        assert!(parse_nsp("{\"all\":[{\"\u{130}s\":{\"title\":\"a\"}}]}".as_bytes()).unwrap().rules.is_ok());
    }
}
