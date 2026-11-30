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
