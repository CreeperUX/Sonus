//! What still goes to Navidrome, counted: which method or path, why, and how often (`docs/navidrome-retirement.md`,
//! 3.5). Written to the log once a day and when the server stops, so that before Navidrome is taken away the owner's own
//! use has shown what still needs it. Neither users nor parameters are kept, and both names come from this server's own
//! lists, so no request can make the list grow. Where there is no Navidrome nothing is counted, and nothing written.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tracing::info;

/// How often the summary is written.
pub const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

pub struct Leftovers {
    /// None: there is no Navidrome.
    counted: Option<Mutex<Counted>>,
}

struct Counted {
    since: Instant,
    times: BTreeMap<(&'static str, &'static str), u64>,
}

impl Default for Leftovers {
    fn default() -> Self {
        Leftovers { counted: Some(Mutex::new(Counted { since: Instant::now(), times: BTreeMap::new() })) }
    }
}

impl Leftovers {
    /// Where there is no Navidrome (`SONUS_NAVIDROME=off`).
    pub fn none() -> Leftovers {
        Leftovers { counted: None }
    }

    pub fn count(&self, what: &'static str, why: &'static str) {
        if let Some(counted) = &self.counted {
            *counted.lock().expect("the counts' lock").times.entry((what, why)).or_default() += 1;
        }
    }

    /// What was counted since the last time, the most first, and starts over.
    pub fn take(&self) -> (Duration, Vec<(&'static str, &'static str, u64)>) {
        let Some(counted) = &self.counted else { return (Duration::ZERO, Vec::new()) };
        let mut counted = counted.lock().expect("the counts' lock");
        let since = std::mem::replace(&mut counted.since, Instant::now()).elapsed();
        let mut all: Vec<_> = std::mem::take(&mut counted.times).into_iter().map(|((what, why), times)| (what, why, times)).collect();
        all.sort_by(|a, b| b.2.cmp(&a.2).then(a.cmp(b)));
        (since, all)
    }

    /// Writes the summary: one line, and one per kind.
    pub fn report(&self) {
        if self.counted.is_none() {
            return;
        }
        let (since, all) = self.take();
        let hours = (since.as_secs_f64() / 3600.0 * 10.0).round() / 10.0;
        let requests: u64 = all.iter().map(|(_, _, times)| times).sum();
        info!(hours, requests, kinds = all.len(), "requests still answered by Navidrome");
        for (what, why, times) in all {
            info!(times, what, why, "still answered by Navidrome");
        }
    }
}

/// What a path that is none of the methods checked here is called in the counts. `path` is without `BaseURL`'s path.
pub fn path_kind(path: &str) -> &'static str {
    const KNOWN: [(&str, &str); 7] = [
        ("/rest", "/rest: an unknown method or a CORS preflight"),
        ("/auth", "/auth: a CORS preflight"),
        ("/api", "/api (the old interface)"),
        ("/app", "/app (the old interface)"),
        ("/share", "/share"),
        ("/ping", "/ping"),
        ("/robots.txt", "/robots.txt"),
    ];
    if path.is_empty() || path == "/" {
        return "/";
    }
    KNOWN
        .iter()
        .find(|(prefix, _)| path.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
        .map(|(_, name)| *name)
        .unwrap_or("another path")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_counted_by_kind_and_reason_and_start_over() {
        let left = Leftovers::default();
        for _ in 0..3 {
            left.count("getPlaylist", "a smart playlist");
        }
        left.count("getCoverArt", "no artwork state yet");
        left.count("getPlaylist", "the player has a transcoding set");
        let (_, all) = left.take();
        assert_eq!(
            all,
            [("getPlaylist", "a smart playlist", 3), ("getCoverArt", "no artwork state yet", 1), ("getPlaylist", "the player has a transcoding set", 1)]
        );
        assert!(left.take().1.is_empty(), "from the start again");
        let nobody = Leftovers::none();
        nobody.count("getPlaylist", "a smart playlist");
        assert!(nobody.take().1.is_empty(), "no Navidrome, nothing left to it");
    }

    #[test]
    fn paths_are_named_from_a_fixed_list() {
        assert_eq!(path_kind(""), "/");
        assert_eq!(path_kind("/"), "/");
        assert_eq!(path_kind("/api/song/123"), "/api (the old interface)");
        assert_eq!(path_kind("/apiary"), "another path");
        assert_eq!(path_kind("/rest/nothing.view"), "/rest: an unknown method or a CORS preflight");
        assert_eq!(path_kind("/anything/a/client/sends"), "another path");
    }
}
