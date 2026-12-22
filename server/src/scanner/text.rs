//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! Text normalization, sorting, FTS indexing, UUID canonicalization, and title-casing helpers
//! matching Navidrome's `utils/str/str.go`, `sanitize_strings.go`, `normalize_fts.go`, and
//! `persistence/sql_search.go`.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::library::search::{accents, go_lower};

/// Zero-width space separator used in Navidrome's `id.NewHash` and `metadata.Pair`.
pub const ZWSP: &str = "\u{200B}";

/// Navidrome's `utils/str/str.go:Clear`: replaces Unicode curly quotes and dashes with ASCII
/// `'`, `"`, and `-`. Does NOT strip accents or collapse whitespace.
pub fn clear(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let mapped = match c {
            // singleQuotes: ‘ ’ ‛ ′
            '\u{2018}' | '\u{2019}' | '\u{201B}' | '\u{2032}' => '\'',
            // doubleQuotes: ＂ 〃 ˮ ײ ᳓ ″ ‶ ˶ ʺ “ ” ˝ ‟
            '\u{FF02}' | '\u{3003}' | '\u{02EE}' | '\u{05F2}' | '\u{1CD3}' | '\u{2033}' | '\u{2036}' | '\u{02F6}' | '\u{02BA}' | '\u{201C}' | '\u{201D}'
            | '\u{02DD}' | '\u{201F}' => '"',
            // dashes: ‐ – — − ―
            '\u{2010}' | '\u{2013}' | '\u{2014}' | '\u{2212}' | '\u{2015}' => '-',
            other => other,
        };
        out.push(mapped);
    }
    out
}

/// The elements bluemonday's `UGCPolicy` keeps when they carry no attributes.
const KEPT_ELEMENTS: &[&str] = &[
    "abbr",
    "acronym",
    "article",
    "aside",
    "b",
    "bdi",
    "blockquote",
    "br",
    "caption",
    "cite",
    "code",
    "col",
    "colgroup",
    "dd",
    "del",
    "details",
    "dfn",
    "div",
    "dl",
    "dt",
    "em",
    "figcaption",
    "figure",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hgroup",
    "hr",
    "i",
    "ins",
    "li",
    "mark",
    "ol",
    "p",
    "pre",
    "q",
    "rp",
    "rt",
    "ruby",
    "s",
    "samp",
    "section",
    "small",
    "span",
    "strike",
    "strong",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "time",
    "tr",
    "tt",
    "u",
    "ul",
    "var",
    "wbr",
];

/// Elements whose content goes with them.
const SKIPPED_ELEMENTS: &[&str] = &["frame", "frameset", "iframe", "noembed", "noframes", "noscript", "nostyle", "object", "script", "style"];

/// Navidrome's `str.SanitizeText` (bluemonday's policy for user content, then unescaped): markup it does not know is
/// taken out, simple formatting (`<i>`) stays as it is written, entities become what they stand for. An element that is
/// kept loses its attributes here, where Navidrome keeps the harmless ones.
pub fn sanitize_text(text: &str) -> String {
    if !text.contains('<') {
        return unescape(text);
    }
    let mut out = String::with_capacity(text.len());
    // the element whose content is being skipped, and how deep
    let mut skipping: Option<(String, usize)> = None;
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        let tag = &rest[at..];
        let after = tag[1..].chars().next();
        let (closing, first) = if after == Some('/') { (true, tag[2..].chars().next()) } else { (false, after) };
        if skipping.is_none() {
            out.push_str(&unescape(&rest[..at]));
        }
        match first {
            Some(c) if c.is_ascii_alphabetic() => {
                // up to the ">" outside of an attribute's quotes, which open only after its "=" (an apostrophe elsewhere
                // is a letter like any other: <Don't stop>); without one the rest is no text either
                let (mut quote, mut after_equals) = (None, false);
                let end = tag.char_indices().skip(1).find(|(_, c)| {
                    match quote {
                        Some(q) if q == *c => quote = None,
                        Some(_) => {}
                        None if after_equals && matches!(c, '"' | '\'') => quote = Some(*c),
                        None if *c == '>' => return true,
                        None => {}
                    }
                    after_equals = *c == '=' || (after_equals && c.is_ascii_whitespace());
                    false
                });
                let Some((end, _)) = end else { return out };
                let inner = &tag[if closing { 2 } else { 1 }..end];
                let name = inner.split(|c: char| c.is_ascii_whitespace() || c == '/').next().unwrap_or("").to_ascii_lowercase();
                rest = &tag[end + 1..];
                if let Some((skipped, depth)) = &mut skipping {
                    if *skipped == name {
                        *depth = if closing { *depth - 1 } else { *depth + 1 };
                        if *depth == 0 {
                            skipping = None;
                        }
                    }
                } else if SKIPPED_ELEMENTS.contains(&name.as_str()) {
                    if !closing && !inner.ends_with('/') {
                        skipping = Some((name, 1));
                    }
                } else if KEPT_ELEMENTS.contains(&name.as_str()) {
                    let own = inner.trim_end_matches('/').len() < inner.len();
                    out.push_str(&format!("<{}{name}{}>", if closing { "/" } else { "" }, if own { "/" } else { "" }));
                }
            }
            // a comment, a declaration, a closing tag without a name
            Some(_) if closing || matches!(after, Some('!' | '?')) => {
                let end = match tag.strip_prefix("<!--") {
                    Some(comment) => comment.find("-->").map(|at| at + 7),
                    None => tag.find('>').map(|at| at + 1),
                };
                let Some(end) = end else { return out };
                rest = &tag[end..];
            }
            // a "<" that is just that
            _ => {
                if skipping.is_none() {
                    out.push('<');
                }
                rest = &tag[1..];
            }
        }
    }
    if skipping.is_none() {
        out.push_str(&unescape(rest));
    }
    out
}

/// HTML's entities replaced by what they stand for, as Go's `html.UnescapeString`: the numbered ones, and the names of
/// Latin letters and punctuation. (Go knows two thousand more names, and some without their semicolon.)
pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        // no name is longer than this: a text of nothing but "&" is not searched to its end each time
        let end = rest.as_bytes()[1..].iter().take(10).position(|b| *b == b';');
        match end.and_then(|end| Some((entity(&rest[1..1 + end])?, end + 2))) {
            Some((c, length)) => {
                out.push(c);
                rest = &rest[length..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// What the numbers 128 to 159 stand for: Windows' characters, as browsers and Go read them.
const WINDOWS_1252: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š',
    '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];

/// The names of the characters 160 to 255, in their order.
const LATIN_1: [&str; 96] = [
    "nbsp", "iexcl", "cent", "pound", "curren", "yen", "brvbar", "sect", "uml", "copy", "ordf", "laquo", "not", "shy", "reg", "macr", "deg", "plusmn", "sup2",
    "sup3", "acute", "micro", "para", "middot", "cedil", "sup1", "ordm", "raquo", "frac14", "frac12", "frac34", "iquest", "Agrave", "Aacute", "Acirc",
    "Atilde", "Auml", "Aring", "AElig", "Ccedil", "Egrave", "Eacute", "Ecirc", "Euml", "Igrave", "Iacute", "Icirc", "Iuml", "ETH", "Ntilde", "Ograve",
    "Oacute", "Ocirc", "Otilde", "Ouml", "times", "Oslash", "Ugrave", "Uacute", "Ucirc", "Uuml", "Yacute", "THORN", "szlig", "agrave", "aacute", "acirc",
    "atilde", "auml", "aring", "aelig", "ccedil", "egrave", "eacute", "ecirc", "euml", "igrave", "iacute", "icirc", "iuml", "eth", "ntilde", "ograve",
    "oacute", "ocirc", "otilde", "ouml", "divide", "oslash", "ugrave", "uacute", "ucirc", "uuml", "yacute", "thorn", "yuml",
];

fn entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        if (128..160).contains(&code) {
            return Some(WINDOWS_1252[code as usize - 128]);
        }
        return Some(char::from_u32(code).filter(|c| *c != '\0').unwrap_or('\u{fffd}'));
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "trade" => '™',
        "hellip" => '…',
        "mdash" => '—',
        "ndash" => '–',
        "lsquo" => '‘',
        "rsquo" => '’',
        "sbquo" => '‚',
        "ldquo" => '“',
        "rdquo" => '”',
        "bdquo" => '„',
        "lsaquo" => '‹',
        "rsaquo" => '›',
        "bull" => '•',
        "euro" => '€',
        "OElig" => 'Œ',
        "oelig" => 'œ',
        "Scaron" => 'Š',
        "scaron" => 'š',
        _ => return LATIN_1.iter().position(|known| *known == name).and_then(|at| char::from_u32(160 + at as u32)),
    })
}

static IGNORED_CHARS_RX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[“”‘’'"\[({\]\),}]"#).expect("valid regex"));

static FTS_PUNCT_STRIP_RX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]").expect("valid regex"));

/// Navidrome's `str.SanitizeStrings`: joins trimmed values, clears quotes/dashes, turns slashes
/// into spaces, lowercases & strips accents, strips punctuation, deduplicates and sorts words.
pub fn sanitize_strings(values: &[&str]) -> String {
    let mut joined = String::new();
    for v in values {
        joined.push_str(v.trim());
        joined.push(' ');
    }
    let cleared = clear(&joined).replace(['\\', '/'], " ");
    let lowered = accents(&go_lower(&cleared));
    let cleaned = IGNORED_CHARS_RX.replace_all(&lowered, "");
    let mut words: Vec<&str> = cleaned.split_whitespace().collect();
    words.sort_unstable();
    words.dedup();
    words.join(" ")
}

/// Navidrome's `persistence/sql_search.go:formatFullText`: leading `" "` followed by `SanitizeStrings`.
pub fn format_full_text(values: &[&str]) -> String {
    let sanitized = sanitize_strings(values);
    if sanitized.is_empty() {
        return String::new();
    }
    format!(" {sanitized}")
}

/// Navidrome's `str.RemoveArticle`: strips the first matching space-delimited article prefix (case-sensitive).
pub fn remove_article<'a>(name: &'a str, ignored_articles: &str) -> &'a str {
    for article in ignored_articles.split(' ') {
        if article.is_empty() {
            continue;
        }
        if let Some(rest) = name.strip_prefix(article).and_then(|r| r.strip_prefix(' ')) {
            return rest;
        }
    }
    name
}

/// Navidrome's `str.SanitizeFieldForSorting`.
pub fn sanitize_field_for_sorting(original: &str) -> String {
    let v = accents(original).trim().to_string();
    clear(&go_lower(&v))
}

/// Navidrome's `str.SanitizeFieldForSortingNoArticle`.
pub fn sanitize_field_for_sorting_no_article(original: &str, ignored_articles: &str) -> String {
    let v = accents(original).trim().to_string();
    let stripped = remove_article(&v, ignored_articles).trim();
    clear(&go_lower(stripped))
}

/// Navidrome's `str.NormalizeForFTS`.
pub fn normalize_for_fts(values: &[&str]) -> String {
    let mut seen = HashSet::<String>::new();
    let mut result = Vec::<String>::new();
    let mut add = |orig: &str, variant: String| {
        if variant.is_empty() || variant == orig {
            return;
        }
        let lower = go_lower(&variant);
        if seen.insert(lower) {
            result.push(variant);
        }
    };
    for v in values {
        for word in v.split_whitespace() {
            let transliterated = accents(word);
            let stripped = FTS_PUNCT_STRIP_RX.replace_all(&transliterated, "").into_owned();
            add(word, stripped);
            add(word, transliterated);
        }
    }
    result.join(" ")
}

/// Approximates Go's `cases.Title(language.Und).String(s)` used for performer sub-roles
/// (e.g. `"hammond organ"` → `"Hammond Organ"`, `"guitar"` → `"Guitar"`).
pub fn title_case_und(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut start_of_word = true;
    for c in s.chars() {
        if c.is_alphabetic() {
            if start_of_word {
                for uc in c.to_uppercase() {
                    out.push(uc);
                }
                start_of_word = false;
            } else {
                for lc in c.to_lowercase() {
                    out.push(lc);
                }
            }
        } else {
            out.push(c);
            start_of_word = !c.is_numeric() && c != '\'' && c != '\u{2019}';
        }
    }
    out
}

/// Mirrors Go's `github.com/google/uuid.Parse(s).String()` canonical lowercase hyphenated UUID.
/// Accepts:
/// - 36-char `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`
/// - 32-char hex `xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx`
/// - 45-char `urn:uuid:<36-char>` (case-insensitive prefix)
/// - 38-char wrapped `<1 byte><36-char><1 byte>` (e.g. `{...}` or `(...)` or `"...`)
pub fn canonical_uuid(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let parse_dashed = |b: &[u8]| -> Option<String> {
        if b.len() != 36 {
            return None;
        }
        for (i, &c) in b.iter().enumerate() {
            if matches!(i, 8 | 13 | 18 | 23) {
                if c != b'-' {
                    return None;
                }
            } else if !c.is_ascii_hexdigit() {
                return None;
            }
        }
        String::from_utf8(b.to_ascii_lowercase()).ok()
    };
    match bytes.len() {
        36 => parse_dashed(bytes),
        32 => {
            if !bytes.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let lower = input.to_ascii_lowercase();
            Some(format!("{}-{}-{}-{}-{}", &lower[0..8], &lower[8..12], &lower[12..16], &lower[16..20], &lower[20..32]))
        }
        45 => {
            if bytes[..9].eq_ignore_ascii_case(b"urn:uuid:") {
                parse_dashed(&bytes[9..])
            } else {
                None
            }
        }
        38 => {
            // google/uuid.Parse accepts any 1-byte wrapper like {...} or "..."
            parse_dashed(&bytes[1..37])
        }
        _ => None,
    }
}

/// Mirrors Navidrome's `utils.BaseName(filePath)` (`path.Base`, then `strings.TrimSuffix(p, path.Ext(p))`):
/// filename without directory and without extension. The `path` package splits on `/` only.
pub fn base_name(file_path: &str) -> String {
    let fname = file_path.rsplit('/').next().unwrap_or(file_path);
    match fname.rfind('.') {
        Some(idx) => fname[..idx].to_string(),
        None => fname.to_string(),
    }
}

/// Truncates `value` to at most `max_bytes` UTF-8 bytes without splitting a multi-byte character
/// (matching Navidrome's `metadata.go:sanitize`).
pub fn truncate_utf8_bytes(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_loses_markup_as_navidromes_policy_takes_it_out() {
        assert_eq!(sanitize_text("no markup, R&B & more; a < b > c <3"), "no markup, R&B & more; a < b > c <3");
        assert_eq!(sanitize_text("with [brackets] and <tags>"), "with [brackets] and ");
        assert_eq!(sanitize_text("<font color=\"a>b\">One</font> <i>two</i><br/><SPAN class='x'>three</SPAN>"), "One <i>two</i><br/><span>three</span>");
        assert_eq!(sanitize_text("a<script>if (x < 1) alert('<b>')</script>b<style>c</style>d<!-- <e> -->f</ >g"), "abdfg");
        assert_eq!(sanitize_text("<00:01.00>Word &amp; &#39;word&#x27; &nbsp;&amp;lt; &unknown; &"), "<00:01.00>Word & 'word' \u{a0}&lt; &unknown; &");
        // an apostrophe opens no quote, unless after an attribute's "="
        assert_eq!(sanitize_text("Hey <Don't stop>\nLine two\nLine three"), "Hey \nLine two\nLine three");
        assert_eq!(sanitize_text("<Guns N' Roses>\nI can't"), "\nI can't");
        assert_eq!(sanitize_text("<font color = 'a>b' x>One</font>"), "One");
        assert_eq!(sanitize_text("don&#146;t &#133; &Eacute;t&eacute; &oacute;&yuml;&nbsp;&times; &euro;"), "don’t … Été óÿ\u{a0}× €");
        assert_eq!(sanitize_text(&"&".repeat(200_000)).len(), 200_000);
        assert_eq!(sanitize_text("cut <i"), "cut ");
        assert_eq!(sanitize_text("歌<x>词"), "歌词");
    }
}
