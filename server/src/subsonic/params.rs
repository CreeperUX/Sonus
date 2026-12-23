//! A Subsonic request's parameters, read as Navidrome reads them (Go's `net/http` and `net/url`): from the query, and
//! for a form post (OpenSubsonic `formPost`) from the body too, the body's values first. A parameter's value is its
//! first one; an empty value counts as missing.
//!
//! Where Go would find the query or the form malformed, parsing fails here as well, and the gateway hands the request
//! to Navidrome as it came, to answer with its own error (`parse_error` gives its words, for the methods answered here
//! whatever comes: the scan methods with the Rust scanner).

/// Navidrome reads at most this much of a form post (`postFormToQueryParams`: 10 MiB).
pub const MAX_FORM_BYTES: usize = 10 << 20;

/// Go's `url.ParseQuery` refuses a query or form of more parameters than this (`defaultMaxParams`, counted as its
/// `&`s plus one), reading none of them.
const MAX_PARAMS: usize = 10_000;

/// Sent to sign a request: removed before an authenticated request goes on to Navidrome. (`jwt` never gets this
/// far: requests with one are Navidrome's to check.)
pub const CREDENTIALS: [&str; 4] = ["p", "t", "s", "apiKey"];

/// Decoded name and value pairs, in order.
type Pairs = Vec<(Vec<u8>, Vec<u8>)>;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Params {
    /// Decoded, in order: the form's, then the query's.
    pairs: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Params {
    /// From the raw query and, for a form post, the raw body. None: Go's parser would refuse one of them.
    pub fn parse(query: &[u8], form: Option<&[u8]>) -> Option<Params> {
        let mut pairs = Vec::new();
        if let Some(form) = form {
            parse_into(form, &mut pairs)?;
        }
        parse_into(query, &mut pairs)?;
        Some(Params { pairs })
    }

    /// The raw query as Go's `URL.Query()` reads it: what `url.ParseQuery` keeps, the pairs it cannot read left out
    /// (how Navidrome picks a refused request's answer format).
    pub fn lenient(query: &[u8]) -> Params {
        Params { pairs: go_parse_query(query).0 }
    }

    /// The parameter's first value, empty when there is none (Go: `r.URL.Query().Get(name)`).
    pub fn get(&self, name: &str) -> &[u8] {
        self.pairs.iter().find(|(key, _)| key == name.as_bytes()).map(|(_, value)| value.as_slice()).unwrap_or(b"")
    }

    /// Every value of the parameter, in order, empty ones too (Go: `r.URL.Query()[name]`).
    pub fn all(&self, name: &str) -> Vec<&[u8]> {
        self.pairs.iter().filter(|(key, _)| key == name.as_bytes()).map(|(_, value)| value.as_slice()).collect()
    }

    /// These parameters, with `name` once and as `value` (empty: without it).
    pub fn with(&self, name: &str, value: &[u8]) -> Params {
        let mut pairs: Pairs = self.pairs.iter().filter(|(key, _)| key != name.as_bytes()).cloned().collect();
        if !value.is_empty() {
            pairs.push((name.as_bytes().to_vec(), value.to_vec()));
        }
        Params { pairs }
    }

    pub fn has(&self, name: &str) -> bool {
        !self.get(name).is_empty()
    }

    /// Whether the parameter is there at all, with a value or without (Go: `r.URL.Query()[name]`).
    pub fn names(&self, name: &str) -> bool {
        self.pairs.iter().any(|(key, _)| key == name.as_bytes())
    }
}

/// Go's `url.ParseQuery`: pairs separated by `&`, `+` a space, `%XX` a byte. A `;` in a pair, a bad escape or too
/// many parameters is an error there (the request then fails with it), so None here.
fn parse_into(raw: &[u8], pairs: &mut Vec<(Vec<u8>, Vec<u8>)>) -> Option<()> {
    let (read, error) = go_parse_query(raw);
    if error.is_some() {
        return None;
    }
    pairs.extend(read);
    Some(())
}

/// The error Go's `url.ParseQuery` gives for `raw`, as its text (what Navidrome answers, error 0): None when it reads.
pub fn parse_error(raw: &[u8]) -> Option<String> {
    go_parse_query(raw).1
}

/// Go's `url.ParseQuery`, pair by pair: the pairs it keeps, and its error. Its first bad escape, unless a pair has a
/// `;`, which always wins (`err` is set to it whatever came before); too many parameters, and none are read.
fn go_parse_query(raw: &[u8]) -> (Pairs, Option<String>) {
    if raw.iter().filter(|b| **b == b'&').count() + 1 > MAX_PARAMS {
        return (Vec::new(), Some("number of URL query parameters exceeded limit".to_string()));
    }
    let mut pairs = Vec::new();
    let mut error = None;
    for segment in raw.split(|b| *b == b'&') {
        if segment.contains(&b';') {
            error = Some("invalid semicolon separator in query".to_string());
            continue;
        }
        if segment.is_empty() {
            continue;
        }
        let (key, value) = split_pair(segment);
        match unescape_go(key).and_then(|key| Ok((key, unescape_go(value)?))) {
            Ok(pair) => pairs.push(pair),
            Err(bad) => {
                error.get_or_insert_with(|| format!("invalid URL escape {}", go_quote(bad)));
            }
        }
    }
    (pairs, error)
}

fn split_pair(segment: &[u8]) -> (&[u8], &[u8]) {
    match segment.iter().position(|b| *b == b'=') {
        Some(at) => (&segment[..at], &segment[at + 1..]),
        None => (segment, b""),
    }
}

/// Go's `url.QueryUnescape`.
fn unescape(text: &[u8]) -> Option<Vec<u8>> {
    unescape_go(text).ok()
}

/// Go's `url.QueryUnescape`; Err: its `EscapeError`, the first bad escape (the `%` and at most two bytes after it).
fn unescape_go(text: &[u8]) -> Result<Vec<u8>, &[u8]> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        match text[i] {
            b'%' => {
                let Some(byte) = text.get(i + 1..i + 3).and_then(crate::secrets::unhex) else {
                    return Err(&text[i..text.len().min(i + 3)]);
                };
                out.push(byte[0]);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    Ok(out)
}

/// Go's `strconv.Quote` of a bad escape (a `%` and at most two bytes): printable text as it is, a byte that is no
/// UTF-8 as `\xHH`, control characters escaped. (Go's printable test is Unicode's; for the two-byte characters that can
/// follow a `%` here, the controls and format characters below are the ones it escapes, unassigned ones aside.)
fn go_quote(bytes: &[u8]) -> String {
    let mut out = String::from("\"");
    let mut rest = bytes;
    while !rest.is_empty() {
        let (valid, bad) = match std::str::from_utf8(rest) {
            Ok(text) => (text, false),
            Err(e) => (std::str::from_utf8(&rest[..e.valid_up_to()]).unwrap_or(""), true),
        };
        for c in valid.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\u{7}' => out.push_str("\\a"),
                '\u{8}' => out.push_str("\\b"),
                '\u{c}' => out.push_str("\\f"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{b}' => out.push_str("\\v"),
                c if (c as u32) < 0x20 || c == '\u{7f}' => out.push_str(&format!("\\x{:02x}", c as u32)),
                c if c.is_control() || matches!(c, '\u{a0}' | '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}') => {
                    out.push_str(&format!("\\u{:04x}", c as u32))
                }
                c => out.push(c),
            }
        }
        rest = &rest[valid.len()..];
        if bad {
            // one byte at a time, as Go's `DecodeRune` takes a byte it cannot read
            out.push_str(&format!("\\x{:02x}", rest[0]));
            rest = &rest[1..];
        }
    }
    out.push('"');
    out
}

/// The raw query or form without the pairs named `names` (compared decoded: `%70=…` is `p`), the rest byte for byte.
/// For input `Params::parse` took.
pub fn without(raw: &[u8], names: &[&str]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut first = true;
    for segment in raw.split(|b| *b == b'&') {
        let key = unescape(split_pair(segment).0).unwrap_or_default();
        if !segment.is_empty() && names.iter().any(|name| name.as_bytes() == key) {
            continue;
        }
        if !first {
            out.push(b'&');
        }
        first = false;
        out.extend_from_slice(segment);
    }
    out
}

/// Whether Go's `Request.ParseForm` reads this request's body for parameters: a POST, PUT or PATCH whose
/// `Content-Type` is `application/x-www-form-urlencoded` (the type before the first `;`, in any case, as
/// `mime.ParseMediaType` gives it). Where Go would then refuse the type's parameters (`; charset` without a value),
/// the form is still read here: Navidrome answers the request with its error either way, signed in or not.
pub fn is_form(method: &hyper::Method, content_type: Option<&[u8]>) -> bool {
    if !matches!(*method, hyper::Method::POST | hyper::Method::PUT | hyper::Method::PATCH) {
        return false;
    }
    let Some(value) = content_type.and_then(|v| std::str::from_utf8(v).ok()) else { return false };
    let media = value.split(';').next().unwrap_or("");
    media.trim().eq_ignore_ascii_case("application/x-www-form-urlencoded")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(raw: &str) -> Option<Params> {
        Params::parse(raw.as_bytes(), None)
    }

    #[test]
    fn values_are_decoded_as_go_decodes_them() {
        let p = query("u=alice&p=a+b%20c%26d&c=&f=json&x&name=%E6%9E%97").unwrap();
        assert_eq!(p.get("u"), b"alice");
        assert_eq!(p.get("p"), b"a b c&d");
        assert_eq!(p.get("c"), b"", "empty counts as missing");
        assert!(!p.has("c"));
        assert_eq!(p.get("x"), b"");
        assert_eq!(p.get("name"), "林".as_bytes());
        assert_eq!(p.get("missing"), b"");
        assert_eq!(query("").unwrap(), Params::default());
        assert_eq!(query("&&u=a&&").unwrap().get("u"), b"a");
        assert_eq!(query("%75=a").unwrap().get("u"), b"a", "names are decoded too");
        assert_eq!(query("a=b=c").unwrap().get("a"), b"b=c");
        assert_eq!(query("p=%ff%00").unwrap().get("p"), &[0xff, 0][..], "bytes, not text");
    }

    #[test]
    fn the_first_value_counts_and_the_forms_come_first() {
        assert_eq!(query("u=first&u=second").unwrap().get("u"), b"first");
        let p = Params::parse(b"u=query&v=1", Some(b"u=form&c=app")).unwrap();
        assert_eq!(p.get("u"), b"form");
        assert_eq!(p.get("v"), b"1");
        assert_eq!(p.get("c"), b"app");
        // an empty first value is what Go's Get returns, even when a later one is not
        assert_eq!(Params::parse(b"u=query", Some(b"u=")).unwrap().get("u"), b"");
    }

    #[test]
    fn what_go_refuses_is_refused() {
        assert_eq!(query("u=a;p=b"), None, "a semicolon");
        assert_eq!(query("p=%zz"), None);
        assert_eq!(query("p=%4"), None);
        assert_eq!(query("p=%"), None);
        assert_eq!(query("%zz=1"), None);
        assert_eq!(Params::parse(b"u=a", Some(b"p=%zz")), None);
        // Go's limit on the number of parameters (`&`s plus one)
        let many = |n: usize| vec!["a=1"; n].join("&");
        assert!(query(&many(10_000)).is_some());
        assert_eq!(query(&many(10_001)), None);
        assert_eq!(query(&"&".repeat(10_000)), None, "empty ones count");
    }

    #[test]
    fn go_parse_errors_are_its_own_words() {
        let error = |raw: &[u8]| parse_error(raw);
        assert_eq!(error(b"u=a&p=b"), None);
        assert_eq!(error(b"f=json&x=%zz").as_deref(), Some(r#"invalid URL escape "%zz""#));
        assert_eq!(error(b"x=%4").as_deref(), Some(r#"invalid URL escape "%4""#));
        assert_eq!(error(b"x=%").as_deref(), Some(r#"invalid URL escape "%""#));
        assert_eq!(error(b"x=%4g1").as_deref(), Some(r#"invalid URL escape "%4g""#), "the % and two bytes at most");
        assert_eq!(error(b"%zz=%qq").as_deref(), Some(r#"invalid URL escape "%zz""#), "the name first");
        assert_eq!(error(b"x=%qq&y=%zz").as_deref(), Some(r#"invalid URL escape "%qq""#), "the first");
        assert_eq!(error(b"x=%zz&a;b").as_deref(), Some("invalid semicolon separator in query"), "a semicolon wins");
        assert_eq!(error(b"a;b&x=%zz").as_deref(), Some("invalid semicolon separator in query"));
        assert_eq!(error(&vec![b'&'; 10_000]).as_deref(), Some("number of URL query parameters exceeded limit"));
        // strconv.Quote
        assert_eq!(error(b"x=%\"a").as_deref(), Some(r#"invalid URL escape "%\"a""#));
        assert_eq!(error(b"x=%\\").as_deref(), Some(r#"invalid URL escape "%\\""#));
        assert_eq!(error(b"x=%\x01\x7f").as_deref(), Some(r#"invalid URL escape "%\x01\x7f""#));
        assert_eq!(error(b"x=%\t\n").as_deref(), Some(r#"invalid URL escape "%\t\n""#));
        assert_eq!(error(b"x=%\xff1").as_deref(), Some(r#"invalid URL escape "%\xff1""#));
        assert_eq!(error("x=%é".as_bytes()).as_deref(), Some(r#"invalid URL escape "%é""#));
        assert_eq!(error("x=%林".as_bytes()).as_deref(), Some(r#"invalid URL escape "%\xe6\x9e""#), "a character cut in two");
        assert_eq!(error("x=%\u{a0}".as_bytes()).as_deref(), Some(r#"invalid URL escape "%\u00a0""#));
        assert_eq!(error("x=%\u{85}".as_bytes()).as_deref(), Some(r#"invalid URL escape "%\u0085""#));
    }

    #[test]
    fn a_refused_query_still_gives_what_go_reads_of_it() {
        let lenient = |raw: &str| Params::lenient(raw.as_bytes());
        assert_eq!(lenient("f=json&x=%zz").get("f"), b"json", "the bad pair left out");
        assert_eq!(lenient("x=%zz&f=json&callback=cb").get("callback"), b"cb");
        assert_eq!(lenient("f=json;x=1&c=app").get("f"), b"", "a pair with a semicolon is left out whole");
        assert_eq!(lenient("f=json;x=1&c=app").get("c"), b"app");
        assert_eq!(lenient(&format!("f=json{}", "&".repeat(10_000))).get("f"), b"", "too many: nothing read");
    }

    #[test]
    fn credentials_are_removed_and_the_rest_left_as_it_came() {
        let strip = |raw: &str| String::from_utf8(without(raw.as_bytes(), &CREDENTIALS)).unwrap();
        assert_eq!(strip("u=alice&p=secret&v=1.16.1&c=app&f=json"), "u=alice&v=1.16.1&c=app&f=json");
        assert_eq!(strip("t=abc&s=def&u=alice&id=1&id=2"), "u=alice&id=1&id=2");
        assert_eq!(strip("apiKey=k&c=app"), "c=app");
        assert_eq!(strip("%70=secret&u=a%20b&q=x+y"), "u=a%20b&q=x+y", "an escaped name is still the name; other escapes stay");
        assert_eq!(strip("p=1&p=2&P=3"), "P=3", "every value; names are case-sensitive");
        assert_eq!(strip("p&t=&s"), "");
        assert_eq!(strip("&&u=a&&"), "&&u=a&&");
        assert_eq!(strip(""), "");
        assert_eq!(strip("jwt=x&u=a"), "jwt=x&u=a");
    }

    #[test]
    fn only_urlencoded_bodies_of_post_put_and_patch_carry_parameters() {
        use hyper::Method;
        let post = |v: &str| is_form(&Method::POST, Some(v.as_bytes()));
        assert!(post("application/x-www-form-urlencoded"));
        assert!(post("Application/X-WWW-Form-Urlencoded; charset=UTF-8"));
        assert!(post(" application/x-www-form-urlencoded ;charset=\"utf-8\""));
        assert!(post("application/x-www-form-urlencoded; charset"), "Go refuses the parameter, after reading the form");
        assert!(!post("application/json"));
        assert!(!post("multipart/form-data; boundary=x"));
        assert!(!post("application/x-www-form-urlencoded2"));
        assert!(!post(""));
        assert!(!is_form(&Method::POST, None));
        let form = Some(&b"application/x-www-form-urlencoded"[..]);
        assert!(is_form(&Method::PUT, form) && is_form(&Method::PATCH, form));
        assert!(!is_form(&Method::GET, form) && !is_form(&Method::DELETE, form) && !is_form(&Method::HEAD, form));
    }
}
