//! The session's queue, as the protocol's reference has it (`tools/demo-server/connect-session.mjs`, `PlayQueue`), line by
//! line: the context in playback order with a pointer, and the songs queued by hand, which play first.
//!
//! While the context is shuffled, each of its songs has its **place**: its index in the context's own order (none: dragged
//! in since the shuffling began). So a song that a list holds twice is two songs.
//!
//! Pure: what the library has and the random numbers come from the caller.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use serde_json::{Value, json};

/// A song id. Shared, so a queue of 10,000 is cheap to copy (every change keeps the queue from before, to undo a
/// refused one and to see whether it changed).
pub type Id = Arc<str>;

/// The most songs a context holds, and the most queued by hand (connect.md, Queue).
pub const MAX_ORDER: usize = 10_000;
pub const MAX_MANUAL: usize = 1_000;

/// What the server knows of a song before the active device reports `loaded`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Song {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_id: Option<String>,
    pub cover_art: Option<String>,
    pub duration_ms: Option<i64>,
}

/// The library as the session's user sees it.
pub trait Library {
    fn has(&self, id: &str) -> bool;
    fn lookup(&self, id: &str) -> Option<Song>;
    /// What keeps each of these songs together with others when shuffling by album or folder.
    fn groups(&self, ids: &[Id], order: Mode) -> Vec<String>;
}

/// A source of random numbers: n → an integer in [0, n).
pub type Random<'a> = &'a mut dyn FnMut(usize) -> usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Default,
    RepeatAll,
    RepeatOne,
    Random,
    ShuffleTracks,
    ShuffleAlbums,
    ShuffleFolders,
}

impl Mode {
    pub fn parse(name: &str) -> Option<Mode> {
        Some(match name {
            "default" => Mode::Default,
            "repeatAll" => Mode::RepeatAll,
            "repeatOne" => Mode::RepeatOne,
            "random" => Mode::Random,
            "shuffleTracks" => Mode::ShuffleTracks,
            "shuffleAlbums" => Mode::ShuffleAlbums,
            "shuffleFolders" => Mode::ShuffleFolders,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Default => "default",
            Mode::RepeatAll => "repeatAll",
            Mode::RepeatOne => "repeatOne",
            Mode::Random => "random",
            Mode::ShuffleTracks => "shuffleTracks",
            Mode::ShuffleAlbums => "shuffleAlbums",
            Mode::ShuffleFolders => "shuffleFolders",
        }
    }

    pub fn shuffled(self) -> bool {
        matches!(self, Mode::ShuffleTracks | Mode::ShuffleAlbums | Mode::ShuffleFolders)
    }

    /// Albums or folders are shuffled, not songs (arranged here, or by the sender as it had to at first).
    pub fn grouped(self) -> bool {
        matches!(self, Mode::ShuffleAlbums | Mode::ShuffleFolders)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Manual {
    pub key: String,
    pub track_id: Id,
    /// Its place in the shuffled context it was dragged out of.
    pub place: Place,
}

/// A song's index in the context's own order, while that is shuffled.
pub type Place = Option<u32>;

/// What the queue panel lists: hand-queued songs first, then the rest of the context.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub key: String,
    pub track_id: Id,
    pub manual: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlayQueue {
    /// The context in playback order.
    pub context: Vec<Id>,
    /// While shuffled: the place of each song of the context.
    pub places: Option<Vec<Place>>,
    /// The context in its own order when the shuffling began (what a server from before places reads).
    pub source: Vec<Id>,
    /// `context[pointer]` is the context's current song; -1 before any.
    pub pointer: i64,
    pub manual: Vec<Manual>,
    pub next_id: u64,
    pub current: Option<Id>,
    /// The entry the current song was when it became current (kept while the queue is rearranged).
    pub current_key: Option<String>,
    pub order: Mode,
    pub stop_after_current: bool,
}

impl Default for PlayQueue {
    fn default() -> Self {
        PlayQueue {
            context: Vec::new(),
            places: None,
            source: Vec::new(),
            pointer: -1,
            manual: Vec::new(),
            next_id: 0,
            current: None,
            current_key: None,
            order: Mode::Default,
            stop_after_current: false,
        }
    }
}

fn context_key(index: usize, id: &str) -> String {
    format!("c{index}:{id}")
}

impl PlayQueue {
    /// The index of the first context entry still to come.
    fn upcoming(&self) -> usize {
        ((self.pointer + 1).max(0) as usize).min(self.context.len())
    }

    pub fn entries(&self) -> Vec<Entry> {
        let from = self.upcoming();
        let manual = self.manual.iter().map(|m| Entry { key: m.key.clone(), track_id: m.track_id.clone(), manual: true });
        let context = self.context[from..].iter().enumerate().map(|(i, t)| Entry { key: context_key(from + i, t), track_id: t.clone(), manual: false });
        manual.chain(context).collect()
    }

    /// The keys of `entries`, without the entries.
    pub fn entry_keys(&self) -> HashSet<String> {
        let from = self.upcoming();
        self.manual.iter().map(|m| m.key.clone()).chain(self.context[from..].iter().enumerate().map(|(i, t)| context_key(from + i, t))).collect()
    }

    fn at(&mut self, pointer: usize) -> Option<Id> {
        let song = self.context.get(pointer)?.clone();
        self.pointer = pointer as i64;
        self.current_key = Some(context_key(pointer, &song));
        self.current = Some(song.clone());
        Some(song)
    }

    /// Plays from a context: from `start_id` (the copy at `start_index`, when that is it), or its first song (a random one
    /// when shuffling; by album or folder the first of a random one). `arranged`: the context in the order the sender
    /// arranged it (shuffling by album or folder); without it, it is arranged here. None: no song (the queue may have
    /// changed: the caller undoes it).
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &mut self,
        ids: &[Id],
        start_id: Option<&str>,
        start_index: Option<usize>,
        shuffle: bool,
        arranged: Option<&[Id]>,
        library: &dyn Library,
        random: Random,
    ) -> Option<Id> {
        if shuffle && !self.order.shuffled() {
            self.order = Mode::ShuffleTracks;
        }
        let mut known: Vec<Id> = Vec::with_capacity(ids.len());
        let mut at = None;
        for (i, id) in ids.iter().enumerate().filter(|(_, id)| library.has(id)) {
            if start_index == Some(i) && start_id == Some(&**id) {
                at = Some(known.len());
            }
            known.push(id.clone());
        }
        if known.is_empty() {
            return None;
        }
        let first = |id: &str| known.iter().position(|k| &**k == id);
        at = at.or_else(|| start_id.and_then(first));
        // (an arranged context starts with its first song: the sender put the one to start with there)
        if at.is_none()
            && let Some(arranged) = arranged
        {
            let known_set: HashSet<&Id> = known.iter().collect();
            at = arranged.iter().find(|id| known_set.contains(id)).and_then(|id| first(id));
        }
        if at.is_none() && self.order.grouped() {
            let keys = library.groups(&known, self.order);
            let mut seen = HashSet::new();
            let all: Vec<&String> = keys.iter().filter(|key| seen.insert(*key)).collect();
            let drawn = all[random(all.len()).min(all.len() - 1)];
            at = keys.iter().position(|key| key == drawn);
        }
        let at = at.unwrap_or_else(|| if self.order.shuffled() || self.order == Mode::Random { random(known.len()).min(known.len() - 1) } else { 0 });
        self.begin(known);
        self.pointer = at as i64;
        if self.order.shuffled() {
            self.arrange(self.order, arranged, library, random);
        } else {
            self.places = None;
        }
        self.at(self.pointer.max(0) as usize)
    }

    /// The song that follows when the current one ends (what `next(true)` returns), without moving; None when that is
    /// not a different song known now (stop after current, repeat one, random).
    pub fn peek(&self) -> Option<Id> {
        if self.stop_after_current || self.order == Mode::RepeatOne {
            return None;
        }
        if let Some(first) = self.manual.first() {
            return Some(first.track_id.clone());
        }
        if self.order == Mode::Random {
            return None;
        }
        let next = (self.pointer + 1).max(0) as usize;
        if next < self.context.len() {
            return Some(self.context[next].clone());
        }
        if self.order == Mode::RepeatAll || self.order.shuffled() { self.context.first().cloned() } else { None }
    }

    /// Moves to the next song (hand-queued first). None: the end.
    pub fn next(&mut self, ended: bool, random: Random) -> Option<Id> {
        if ended && self.stop_after_current {
            self.stop_after_current = false;
            return None;
        }
        if ended && self.order == Mode::RepeatOne {
            return self.current.clone();
        }
        if !self.manual.is_empty() {
            let m = self.manual.remove(0);
            self.current = Some(m.track_id.clone());
            self.current_key = Some(m.key);
            return Some(m.track_id);
        }
        self.step(1, random)
    }

    /// The previous song in the context; while a hand-queued song plays, the context song that played before it.
    pub fn previous(&mut self, random: Random) -> Option<Id> {
        let by_hand = self.current_key.as_deref().is_some_and(|key| key.starts_with('q'));
        if let Some(at) = usize::try_from(self.pointer).ok().filter(|at| by_hand && *at < self.context.len()) {
            return self.at(at);
        }
        self.step(-1, random)
    }

    fn step(&mut self, dir: i64, random: Random) -> Option<Id> {
        let len = self.context.len() as i64;
        if len == 0 {
            return None;
        }
        let mut at = self.pointer + dir;
        if self.order == Mode::Random {
            at = (random(len as usize) as i64).min(len - 1);
        }
        if at >= len || at < 0 {
            if self.order == Mode::RepeatAll || self.order.shuffled() {
                at = if dir > 0 { 0 } else { len - 1 };
            } else {
                return None;
            }
        }
        self.at(at as usize)
    }

    /// A new playback order. The song that plays goes on; the context goes on from where it is: `context[pointer]`,
    /// which is not the song that plays while a hand-queued one does.
    pub fn set_order(&mut self, order: Mode, arranged: Option<&[Id]>, library: &dyn Library, random: Random) {
        let was = self.order;
        self.order = order;
        if self.context.is_empty() {
            // (what is dragged into it while it is shuffled has no place)
            self.places = order.shuffled().then(Vec::new);
            return;
        }
        if !(order.shuffled() || was.shuffled()) {
            return;
        }
        // albums and folders arranged here have their songs as the list has them
        let again = order.grouped() && arranged.is_none();
        if was.shuffled() && (!order.shuffled() || again) {
            self.unshuffle();
        }
        if !order.shuffled() {
            return;
        }
        if !was.shuffled() || again {
            self.begin(self.context.clone()); // what to come back to: the order as it is now, drags included
        }
        self.arrange(order, arranged, library, random);
    }

    /// The context in its own order, its places given.
    fn begin(&mut self, ids: Vec<Id>) {
        self.places = Some((0..ids.len() as u32).map(Some).collect());
        self.source = ids.clone();
        self.context = ids;
        self.forget_places();
    }

    /// The places of songs dragged out are of the shuffling that is over.
    fn forget_places(&mut self) {
        self.manual.iter_mut().for_each(|m| m.place = None);
    }

    /// Back from shuffling: the context's own order, without the songs removed from the queue meanwhile. The songs that
    /// were dragged into it while it was shuffled are not in that order: those still to come follow where the context is,
    /// those that played stay behind the song they followed.
    fn unshuffle(&mut self) {
        let places = self.places.take().unwrap_or_default();
        let songs = std::mem::take(&mut self.context);
        // a place (none: before the first) and the dragged songs behind it
        let mut after: HashMap<Place, Vec<Id>> = HashMap::new();
        let mut own: Vec<(u32, Id)> = Vec::with_capacity(songs.len());
        let (mut last, mut played) = (None, 0);
        for (i, id) in songs.into_iter().enumerate() {
            let has_played = i as i64 <= self.pointer;
            match places.get(i).copied().flatten() {
                Some(place) => {
                    own.push((place, id));
                    if has_played {
                        (last, played) = (Some(place), 0);
                    }
                }
                None => {
                    let behind = after.entry(last).or_default();
                    behind.push(id);
                    if has_played {
                        played = behind.len() as i64;
                    }
                }
            }
        }
        own.sort_by_key(|(place, _)| *place);
        self.context = after.remove(&None).unwrap_or_default();
        self.pointer = played - 1;
        for (place, id) in own {
            if last == Some(place) {
                self.pointer = self.context.len() as i64 + played;
            }
            self.context.push(id);
            self.context.extend(after.remove(&Some(place)).unwrap_or_default());
        }
        self.forget_places();
    }

    /// Shuffles the context: its songs with their places, going on from the one at the pointer.
    fn arrange(&mut self, order: Mode, arranged: Option<&[Id]>, library: &dyn Library, random: Random) {
        let places = self.places.take().unwrap_or_default();
        let songs = std::mem::take(&mut self.context);
        let at = usize::try_from(self.pointer).ok().filter(|at| *at < songs.len());
        // the songs in their new order: which one of `songs`, or one that is not among them
        let to: Vec<Result<usize, Id>> = match (order, arranged) {
            (Mode::ShuffleTracks, _) => {
                let mut rest: Vec<usize> = (0..songs.len()).filter(|i| Some(*i) != at).collect();
                shuffle(&mut rest, random);
                at.into_iter().chain(rest).map(Ok).collect()
            }
            // albums and folders as the sender arranged them: each id takes the first song of that id left, the one at the
            // pointer first
            (_, Some(arranged)) => {
                let mut left: HashMap<&Id, VecDeque<usize>> = HashMap::new();
                for i in at.into_iter().chain((0..songs.len()).filter(|i| Some(*i) != at)) {
                    left.entry(&songs[i]).or_default().push_back(i);
                }
                let known = arranged.iter().filter(|id| library.has(id)).take(MAX_ORDER);
                known.map(|id| left.get_mut(id).and_then(VecDeque::pop_front).ok_or_else(|| id.clone())).collect()
            }
            (_, None) => {
                let mut index: HashMap<String, usize> = HashMap::new();
                let mut groups: Vec<Vec<usize>> = Vec::new();
                let mut first = None;
                for (i, key) in library.groups(&songs, order).into_iter().enumerate().take(songs.len()) {
                    let group = *index.entry(key).or_insert_with(|| {
                        groups.push(Vec::new());
                        groups.len() - 1
                    });
                    groups[group].push(i);
                    if Some(i) == at {
                        first = Some(group);
                    }
                }
                let mut rest: Vec<usize> = (0..groups.len()).filter(|g| Some(*g) != first).collect();
                shuffle(&mut rest, random);
                first.into_iter().chain(rest).flat_map(|g| std::mem::take(&mut groups[g])).map(Ok).collect()
            }
        };
        // (-1: before any, or an arranged order without it: nothing of it has played)
        self.pointer = at.and_then(|at| to.iter().position(|song| *song == Ok(at))).map_or(-1, |i| i as i64);
        self.places = Some(to.iter().map(|song| song.as_ref().ok().and_then(|i| places.get(*i).copied().flatten())).collect());
        self.context = to.into_iter().map(|song| song.map_or_else(|id| id, |i| songs[i].clone())).collect();
    }

    /// Queues by hand, at the end or first; at most `room` songs. Returns how many.
    pub fn add(&mut self, ids: &[Id], next: bool, room: usize, library: &dyn Library) -> usize {
        let mut added = Vec::new();
        for id in ids.iter().filter(|id| library.has(id)).take(room) {
            self.next_id += 1;
            added.push(Manual { key: format!("q{}", self.next_id), track_id: id.clone(), place: None });
        }
        let count = added.len();
        if next {
            added.append(&mut self.manual);
            self.manual = added;
        } else {
            self.manual.append(&mut added);
        }
        count
    }

    /// A drag in the queue panel: `order` is every entry key in the new order, `keys` the moved ones, now in
    /// `manual`'s section.
    pub fn move_entries(&mut self, order: &[Id], keys: &[Id], manual: bool) {
        let from = self.upcoming();
        let places = |i: usize| self.places.as_ref().and_then(|places| places.get(i).copied().flatten());
        let by_hand = self.manual.iter().map(|m| (m.key.clone(), (m.track_id.clone(), true, m.place)));
        let context = self.context[from..].iter().enumerate().map(|(i, id)| (context_key(from + i, id), (id.clone(), false, places(from + i))));
        let entries: HashMap<String, (Id, bool, Place)> = by_hand.chain(context).collect();
        let moved: HashSet<&str> = keys.iter().map(|k| &**k).collect();
        let (mut queued, mut rest) = (Vec::new(), Vec::new());
        for key in order {
            let Some((id, was_manual, place)) = entries.get(&**key) else { continue };
            if !(if moved.contains(&**key) { manual } else { *was_manual }) {
                rest.push((id.clone(), *place));
                continue;
            }
            let key = if key.starts_with('q') {
                key.to_string()
            } else {
                self.next_id += 1;
                format!("q{}", self.next_id)
            };
            queued.push(Manual { key, track_id: id.clone(), place: *place });
        }
        self.manual = queued;
        self.context.truncate(from);
        if let Some(places) = &mut self.places {
            places.truncate(from);
            places.extend(rest.iter().map(|(_, place)| *place));
        }
        self.context.extend(rest.into_iter().map(|(id, _)| id));
    }

    pub fn remove(&mut self, entry_keys: &[Id]) {
        let keys: HashSet<&str> = entry_keys.iter().map(|k| &**k).collect();
        // a context entry is "c<index>:<song>": only removed while that index still holds that song and is still to come
        let indexes: HashSet<usize> = keys.iter().filter(|k| k.starts_with('c')).filter_map(|k| self.context_index(k)).collect();
        self.manual.retain(|m| !keys.contains(m.key.as_str()));
        let mut i = 0;
        self.context.retain(|_| {
            i += 1;
            !indexes.contains(&(i - 1))
        });
        let mut i = 0;
        self.places.iter_mut().for_each(|places| {
            places.retain(|_| {
                i += 1;
                !indexes.contains(&(i - 1))
            })
        });
    }

    pub fn clear(&mut self, manual: bool) {
        if manual {
            self.manual.clear();
        } else {
            let keep = self.upcoming();
            self.context.truncate(keep);
            self.places.iter_mut().for_each(|places| places.truncate(keep));
        }
    }

    /// The index a context key names, while that index still holds that song and is still to come.
    fn context_index(&self, key: &str) -> Option<usize> {
        let rest = key.strip_prefix('c')?;
        let colon = rest.find(':')?;
        let digits = &rest[..colon];
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let i: usize = digits.parse().ok()?; // too large to be an index: no entry
        let song = &rest[colon + 1..];
        (i as i64 > self.pointer && i < self.context.len() && &*self.context[i] == song).then_some(i)
    }

    /// Jumps to a queue entry; returns its song, or None when there is no such entry (any more).
    pub fn jump(&mut self, key: &str) -> Option<Id> {
        if let Some(at) = self.manual.iter().position(|m| m.key == key) {
            let m = self.manual.remove(at);
            self.current = Some(m.track_id.clone());
            self.current_key = Some(m.key);
            return Some(m.track_id);
        }
        // exactly the key the entry has ("c05:x" is not the entry "c5:x")
        let i = self.context_index(key).filter(|i| context_key(*i, &self.context[*i]) == key)?;
        self.pointer = i as i64;
        self.current = Some(self.context[i].clone());
        self.current_key = Some(key.to_string());
        self.current.clone()
    }

    /// Whether devices are shown the same hand-queued songs (they know nothing of places).
    pub fn shows_the_same_manual(&self, other: &PlayQueue) -> bool {
        let shown = |queue: &'_ PlayQueue| queue.manual.iter().map(|m| (m.key.clone(), m.track_id.clone())).collect::<Vec<_>>();
        self.manual.len() == other.manual.len() && shown(self) == shown(other)
    }

    /// The queue's lists, to see whether they changed.
    pub fn lists(&self) -> Lists {
        Lists { context: self.context.clone(), places: self.places.clone(), source: self.source.clone(), manual: self.manual.clone() }
    }

    /// What is stored (the reference's `toJSON`).
    pub fn to_json(&self) -> Value {
        json!({
            "context": self.context.iter().map(|id| &**id).collect::<Vec<_>>(),
            "places": self.places,
            "source": self.source.iter().map(|id| &**id).collect::<Vec<_>>(),
            "pointer": self.pointer,
            "manual": self.manual.iter().map(Manual::to_json).collect::<Vec<_>>(),
            "nextId": self.next_id,
            "current": self.current.as_deref(),
            "currentKey": self.current_key,
            "order": self.order.as_str(),
            "stopAfterCurrent": self.stop_after_current,
        })
    }

    /// A stored queue. None when it is not one this server could have written (then the session starts empty).
    pub fn from_json(saved: &Value) -> Option<PlayQueue> {
        let ids = |v: &Value| -> Option<Vec<Id>> { v.as_array()?.iter().map(|x| x.as_str().map(Id::from)).collect() };
        let context = ids(saved.get("context")?)?;
        let source = ids(saved.get("source")?)?;
        let pointer = saved.get("pointer")?.as_i64()?;
        let manual: Vec<Manual> = saved
            .get("manual")?
            .as_array()?
            .iter()
            .map(|m| {
                Some(Manual {
                    key: m.get("key")?.as_str()?.to_string(),
                    track_id: Id::from(m.get("trackId")?.as_str()?),
                    place: m.get("place").and_then(place),
                })
            })
            .collect::<Option<_>>()?;
        let text = |name: &str| -> Option<Option<String>> {
            match saved.get(name)? {
                Value::Null => Some(None),
                Value::String(s) => Some(Some(s.clone())),
                _ => None,
            }
        };
        let current = text("current")?.map(|s| Id::from(s.as_str()));
        let current_key = text("currentKey")?;
        let order = Mode::parse(saved.get("order")?.as_str()?)?;
        let places = order.shuffled().then(|| {
            let stored = saved.get("places").and_then(Value::as_array).filter(|places| places.len() == context.len());
            let stored: Option<Vec<Place>> = stored.map(|places| places.iter().map(place).collect());
            let mut seen = HashSet::new();
            let sound = stored.filter(|places| places.iter().flatten().all(|place| seen.insert(*place)));
            // (without: stored by a server from before places, or damaged; found by id, once)
            sound.unwrap_or_else(|| places_by_id(&context, &source))
        });
        let queue = PlayQueue {
            pointer,
            places,
            next_id: saved.get("nextId")?.as_u64()?,
            order,
            stop_after_current: saved.get("stopAfterCurrent")?.as_bool()?,
            context,
            source,
            manual,
            current,
            current_key,
        };
        let sane = queue.context.len() <= MAX_ORDER
            && queue.source.len() <= MAX_ORDER
            && queue.manual.len() <= MAX_MANUAL
            && queue.pointer >= -1
            && queue.pointer < queue.context.len().max(1) as i64
            && queue.current.is_some() == queue.current_key.is_some();
        sane.then_some(queue)
    }
}

/// The queue's lists: the large part of what is stored.
#[derive(Clone, PartialEq)]
pub struct Lists {
    context: Vec<Id>,
    places: Option<Vec<Place>>,
    source: Vec<Id>,
    manual: Vec<Manual>,
}

impl Manual {
    /// As it is stored (devices are sent the key and the song only).
    fn to_json(&self) -> Value {
        match self.place {
            Some(place) => json!({ "key": self.key, "trackId": &*self.track_id, "place": place }),
            None => json!({ "key": self.key, "trackId": &*self.track_id }),
        }
    }
}

fn place(stored: &Value) -> Place {
    stored.as_u64().and_then(|place| u32::try_from(place).ok())
}

/// The place of each song of the context in `source`: its first index there that no song before it took.
fn places_by_id(context: &[Id], source: &[Id]) -> Vec<Place> {
    let mut left: HashMap<&Id, VecDeque<u32>> = HashMap::new();
    for (i, id) in source.iter().enumerate() {
        left.entry(id).or_default().push_back(i as u32);
    }
    context.iter().map(|id| left.get_mut(id).and_then(VecDeque::pop_front)).collect()
}

/// Fisher–Yates from the end.
fn shuffle(items: &mut [usize], random: Random) {
    for i in (1..items.len()).rev() {
        items.swap(i, random(i + 1).min(i));
    }
}

/// Where the window of at most `limit` songs of a context of `len` begins: it holds the start song at `at` (from 100
/// before it), or the first ones. Sending clients do the same, so a library-sized context stays within the limits.
pub fn window_from(len: usize, at: Option<usize>, limit: usize) -> usize {
    at.map_or(0, |at| at.saturating_sub(100).min(len.saturating_sub(limit)))
}

/// That window of the songs, around the first one that is `start_id`.
pub fn window<'a>(ids: &'a [Id], start_id: Option<&str>, limit: usize) -> &'a [Id] {
    let from = window_from(ids.len(), start_id.and_then(|s| ids.iter().position(|id| &**id == s)), limit);
    &ids[from..ids.len().min(from + limit)]
}
