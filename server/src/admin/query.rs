//! Query parsing for `/sonus/v1` list endpoints: bounded pagination (`limit`, `offset`), whitelisted sorting (`sort`,
//! `order`), and LIKE-pattern escaping (`q`). Every SQL sort column comes from a static table, never from the request.

use serde_json::{Value, json};

use crate::subsonic::params::Params;

pub const DEFAULT_LIMIT: i64 = 50;
pub const MAX_LIMIT: i64 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Asc,
    Desc,
}

impl Order {
    pub fn sql(self) -> &'static str {
        match self {
            Order::Asc => "ASC",
            Order::Desc => "DESC",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct QueryError {
    pub field: &'static str,
    pub message: String,
}

impl QueryError {
    fn new(field: &'static str, message: impl Into<String>) -> QueryError {
        QueryError { field, message: message.into() }
    }
}

/// Parses a raw query string (without leading `?`). None or empty yields empty params.
pub fn parse_params(raw: Option<&str>) -> Result<Params, QueryError> {
    match raw {
        None | Some("") => Ok(Params::default()),
        Some(q) => Params::parse(q.as_bytes(), None).ok_or_else(|| QueryError::new("query", "Malformed query string")),
    }
}

/// Reads an optional UTF-8 query parameter. Present-but-empty returns `Ok(Some(""))`.
pub fn param_str<'a>(params: &'a Params, name: &'static str) -> Result<Option<&'a str>, QueryError> {
    if !params.names(name) {
        return Ok(None);
    }
    std::str::from_utf8(params.get(name)).map(Some).map_err(|_| QueryError::new(name, format!("{name} must be valid UTF-8")))
}

/// Parses `limit` (1..=200, default 50) and `offset` (>= 0, default 0).
pub fn parse_page(params: &Params) -> Result<Page, QueryError> {
    let limit = match param_str(params, "limit")? {
        None => DEFAULT_LIMIT,
        Some(raw) => {
            let n: i64 = raw.parse().map_err(|_| QueryError::new("limit", "limit must be an integer"))?;
            if !(1..=MAX_LIMIT).contains(&n) {
                return Err(QueryError::new("limit", format!("limit must be between 1 and {MAX_LIMIT}")));
            }
            n
        }
    };
    let offset = match param_str(params, "offset")? {
        None => 0,
        Some(raw) => {
            let n: i64 = raw.parse().map_err(|_| QueryError::new("offset", "offset must be an integer"))?;
            if n < 0 {
                return Err(QueryError::new("offset", "offset must be 0 or greater"));
            }
            n
        }
    };
    Ok(Page { limit, offset })
}

/// Maps `sort` against a static `(api_name, sql_expr)` whitelist. Returns `default_sql` when omitted.
pub fn parse_sort(params: &Params, allowed: &[(&str, &'static str)], default_sql: &'static str) -> Result<&'static str, QueryError> {
    match param_str(params, "sort")? {
        None => Ok(default_sql),
        Some(raw) => {
            allowed.iter().find(|(key, _)| *key == raw).map(|(_, sql)| *sql).ok_or_else(|| QueryError::new("sort", format!("Unsupported sort field '{raw}'")))
        }
    }
}

/// Parses `order` (`asc` or `desc`, ASCII case-insensitive). Returns `default` when omitted.
pub fn parse_order(params: &Params, default: Order) -> Result<Order, QueryError> {
    match param_str(params, "order")? {
        None => Ok(default),
        Some(raw) if raw.eq_ignore_ascii_case("asc") => Ok(Order::Asc),
        Some(raw) if raw.eq_ignore_ascii_case("desc") => Ok(Order::Desc),
        Some(raw) => Err(QueryError::new("order", format!("Unsupported sort order '{raw}' (use asc or desc)"))),
    }
}

/// Optional trimmed search query (`q`), capped at 255 characters.
pub fn parse_search(params: &Params) -> Result<Option<String>, QueryError> {
    match param_str(params, "q")? {
        None => Ok(None),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if trimmed.chars().count() > 255 {
                return Err(QueryError::new("q", "Search query is too long"));
            }
            Ok(Some(trimmed.to_string()))
        }
    }
}

/// Escapes `%`, `_`, and `\` for a SQLite `LIKE ? ESCAPE '\'` substring match.
pub fn like_contains(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('%');
    for c in text.chars() {
        match c {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(c);
            }
            other => out.push(other),
        }
    }
    out.push('%');
    out
}

/// Uniform paginated list response body.
pub fn page_json(items: Vec<Value>, total: i64, page: Page) -> Value {
    json!({
        "items": items,
        "total": total,
        "limit": page.limit,
        "offset": page.offset,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SORTS: &[(&str, &str)] = &[("userName", "u.user_name COLLATE NOCASE"), ("createdAt", "u.created_at")];

    #[test]
    fn defaults_when_query_is_empty() {
        let p = parse_params(None).unwrap();
        assert_eq!(parse_page(&p).unwrap(), Page { limit: DEFAULT_LIMIT, offset: 0 });
        assert_eq!(parse_sort(&p, SORTS, "u.user_name COLLATE NOCASE").unwrap(), "u.user_name COLLATE NOCASE");
        assert_eq!(parse_order(&p, Order::Asc).unwrap(), Order::Asc);
        assert_eq!(parse_search(&p).unwrap(), None);
    }

    #[test]
    fn valid_pagination_sorting_and_unicode_search() {
        let p = parse_params(Some("limit=20&offset=40&sort=createdAt&order=DESC&q=%E6%9E%97")).unwrap();
        assert_eq!(parse_page(&p).unwrap(), Page { limit: 20, offset: 40 });
        assert_eq!(parse_sort(&p, SORTS, "u.user_name COLLATE NOCASE").unwrap(), "u.created_at");
        assert_eq!(parse_order(&p, Order::Asc).unwrap(), Order::Desc);
        assert_eq!(parse_search(&p).unwrap().as_deref(), Some("林"));
    }

    #[test]
    fn invalid_pagination_and_sort_are_refused() {
        for bad in ["limit=0", "limit=-1", "limit=201", "limit=abc", "limit=", "offset=-1", "offset=abc"] {
            let p = parse_params(Some(bad)).unwrap();
            assert!(parse_page(&p).is_err(), "{bad}");
        }
        let p = parse_params(Some("sort=password")).unwrap();
        assert!(parse_sort(&p, SORTS, "u.user_name").is_err());
        let p = parse_params(Some("sort=id%20DESC")).unwrap();
        assert!(parse_sort(&p, SORTS, "u.user_name").is_err());
        assert!(parse_params(Some("sort=id;DROP TABLE user")).is_err());
        let p = parse_params(Some("order=sideways")).unwrap();
        assert!(parse_order(&p, Order::Asc).is_err());
        assert!(parse_params(Some("a=1;b=2")).is_err());
        assert!(parse_params(Some("q=%ZZ")).is_err());
    }

    #[test]
    fn like_wildcards_are_escaped() {
        assert_eq!(like_contains("alice"), "%alice%");
        assert_eq!(like_contains(r"a%b_c\d"), r"%a\%b\_c\\d%");
    }
}
