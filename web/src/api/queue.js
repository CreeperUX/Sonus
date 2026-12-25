// The play queue (docs/protocol/connect.md, Queue): what plays and what comes next. The web client plays by it on a server
// without Sonus Connect; with Connect the server keeps the queue, and the protocol's reference (tools/demo-server/
// connect-session.mjs) keeps it with this same module, so the test vectors hold here too. It began as the Windows app's
// src/Sonus.Core/PlayQueue.cs; what it has beyond that: the key of the song that plays, the places of songs, and arranging
// albums and folders itself. Pure: no clock, and the random numbers are handed in.

export const grouped = m => m === 'shuffleAlbums' || m === 'shuffleFolders';
export const shuffled = m => m === 'shuffleTracks' || grouped(m);

/** A random source from Math.random: n → an integer in [0, n). */
export const mathRandom = n => Math.floor(Math.random() * n);

/**
 * What plays and what comes next: the context in playback order with a pointer, and the songs queued by hand, which
 * play first. `has(id)`: the song is in the library (unknown ids are left out, as PlayQueue's lookup does).
 * `group(id, order)`: what keeps songs together when shuffling by album or folder.
 *
 * While the context is shuffled, each of its songs has its **place**: its index in the context's own order (null: dragged
 * in since the shuffling began). So a song that a list holds twice is two songs.
 */
export class PlayQueue {
  constructor({ has = () => true, random = mathRandom, group = () => '' } = {}) {
    this.has = has; this.random = random; this.group = group;
    this.context = [];   // the context in playback order
    this.places = null;  // while shuffled: the place of each song of the context
    this.source = [];    // the context in its own order when the shuffling began (what a server from before places reads)
    this.pointer = -1;
    this.manual = [];    // [{ key: 'q<n>', trackId, place? }]: place, when it was dragged out of the shuffled context
    this.nextId = 0;
    this.current = null;
    this.currentKey = null; // the entry the current song was when it became current (kept while the queue is rearranged)
    this.order = 'default';
    this.stopAfterCurrent = false;
  }

  /** Hand-queued songs first, then the rest of the context: [{ key, trackId, manual }]. */
  get entries() {
    return [
      ...this.manual.map(m => ({ key: m.key, trackId: m.trackId, manual: true })),
      ...this.context.slice(this.pointer + 1).map((t, i) => ({ key: `c${this.pointer + 1 + i}:${t}`, trackId: t, manual: false })),
    ];
  }

  #at(pointer) { this.pointer = pointer; this.current = this.context[pointer]; this.currentKey = `c${pointer}:${this.current}`; return this.current; }

  /** Plays from a context: from startId (the copy at startIndex, when that is it), or its first song (a random one when
   *  shuffling; by album or folder the first of a random one). `arranged`: the context in the order the sender arranged it
   *  (shuffling by album or folder); without it the server arranges. Null: no song. */
  start(ids, startId, shuffle = false, arranged = null, startIndex = null) {
    if (shuffle && !shuffled(this.order)) this.order = 'shuffleTracks';
    const known = ids.filter(id => this.has(id));
    if (known.length === 0) return null;
    let at = -1;
    if (startId != null && Number.isInteger(startIndex) && ids[startIndex] === startId && this.has(startId)) at = ids.slice(0, startIndex).filter(id => this.has(id)).length;
    if (at < 0 && startId != null) at = known.indexOf(startId);
    // (an arranged context starts with its first song: the sender put the one to start with there)
    if (at < 0 && arranged) at = known.indexOf(arranged.find(id => known.includes(id)));
    if (at < 0 && grouped(this.order)) {
      const keys = known.map(id => this.group(id, this.order)), all = [...new Set(keys)];
      at = keys.indexOf(all[this.random(all.length)]);
    }
    if (at < 0) at = shuffled(this.order) || this.order === 'random' ? this.random(known.length) : 0;
    this.#begin(known);
    this.pointer = at;
    if (shuffled(this.order)) this.#arrange(this.order, arranged); else this.places = null;
    return this.context.length > 0 ? this.#at(Math.max(0, this.pointer)) : null;
  }

  /** The song that follows when the current one ends (what next(true) returns), without moving; null when that is not a
   *  different song known now (stop after current, repeat one, random). */
  peek() {
    if (this.stopAfterCurrent || this.order === 'repeatOne') return null;
    if (this.manual.length > 0) return this.manual[0].trackId;
    if (this.order === 'random') return null;
    if (this.pointer + 1 < this.context.length) return this.context[this.pointer + 1];
    return (this.order === 'repeatAll' || shuffled(this.order)) && this.context.length > 0 ? this.context[0] : null;
  }

  /** Moves to the next song (hand-queued first). Null: the end. */
  next(ended = false) {
    if (ended && this.stopAfterCurrent) { this.stopAfterCurrent = false; return null; }
    if (ended && this.order === 'repeatOne') return this.current;
    if (this.manual.length > 0) {
      const m = this.manual.shift();
      this.current = m.trackId; this.currentKey = m.key;
      return this.current;
    }
    return this.#step(1);
  }

  /** The previous song in the context; while a hand-queued song plays, the context song that played before it. */
  previous() {
    if (this.currentKey?.startsWith('q') && this.pointer >= 0 && this.pointer < this.context.length) return this.#at(this.pointer);
    return this.#step(-1);
  }

  #step(dir) {
    if (this.context.length === 0) return null;
    let at = this.pointer + dir;
    if (this.order === 'random') at = this.random(this.context.length);
    if (at >= this.context.length || at < 0) {
      if (this.order === 'repeatAll' || shuffled(this.order)) at = dir > 0 ? 0 : this.context.length - 1;
      else return null;
    }
    return this.#at(at);
  }

  /** A new playback order. The song that plays goes on; the context goes on from where it is: `context[pointer]`, which
   *  is not the song that plays while a hand-queued one does. */
  setOrder(order, arranged = null) {
    const was = this.order;
    this.order = order;
    if (this.context.length === 0) { this.places = shuffled(order) ? [] : null; return; } // (what is dragged into it while it is shuffled has no place)
    if (!(shuffled(order) || shuffled(was))) return;
    // albums and folders arranged here have their songs as the list has them
    const again = grouped(order) && !arranged;
    if (shuffled(was) && (!shuffled(order) || again)) this.#unshuffle();
    if (!shuffled(order)) return;
    if (!shuffled(was) || again) this.#begin(this.context); // what to come back to: the order as it is now, drags included
    this.#arrange(order, arranged);
  }

  /** The context in its own order, its places given. */
  #begin(ids) {
    this.context = [...ids];
    this.source = [...ids];
    this.places = ids.map((_, i) => i);
    this.#forget();
  }

  /** The places of songs dragged out are of the shuffling that is over. */
  #forget() { this.manual = this.manual.map(({ key, trackId }) => ({ key, trackId })); }

  /** Back from shuffling: the context's own order, without the songs removed from the queue meanwhile. The songs that were
   *  dragged into it while it was shuffled are not in that order: those still to come follow where the context is, those that
   *  played stay behind the song they followed. */
  #unshuffle() {
    const after = new Map([[-1, []]]); // a place (-1: before the first) → the dragged songs behind it
    let last = -1, played = 0;
    this.places.forEach((place, i) => {
      if (place === null) { const n = after.get(last).push(this.context[i]); if (i <= this.pointer) played = n; }
      else if (i <= this.pointer) { last = place; played = 0; after.set(place, []); }
    });
    const own = this.places.map((place, i) => ({ place, id: this.context[i] })).filter(e => e.place !== null).sort((a, b) => a.place - b.place);
    this.context = after.get(-1);
    this.pointer = played - 1;
    for (const e of own) {
      if (e.place === last) this.pointer = this.context.length + played;
      this.context.push(e.id, ...(after.get(e.place) ?? []));
    }
    this.places = null;
    this.#forget();
  }

  /** Shuffles the context: its songs with their places, going on from the one at the pointer. */
  #arrange(order, arranged) {
    const songs = this.context.map((id, i) => ({ id, place: this.places[i] })), at = songs[this.pointer] ?? null;
    let to;
    if (order === 'shuffleTracks') {
      to = this.#shuffle(songs.filter(s => s !== at));
      if (at) to.unshift(at);
    } else if (arranged) {
      // albums and folders as the sender arranged them: each id takes the first song of that id left, the one at the pointer first
      const left = new Map();
      for (const s of at ? [at, ...songs.filter(x => x !== at)] : songs) left.set(s.id, [...(left.get(s.id) ?? []), s]);
      to = arranged.filter(id => this.has(id)).map(id => left.get(id)?.shift() ?? { id, place: null });
    } else {
      const groups = new Map();
      for (const s of songs) { const key = this.group(s.id, order); groups.set(key, [...(groups.get(key) ?? []), s]); }
      const first = at ? this.group(at.id, order) : null;
      const keys = this.#shuffle([...groups.keys()].filter(k => k !== first));
      to = (at ? [first, ...keys] : keys).flatMap(k => groups.get(k));
    }
    this.context = to.map(s => s.id);
    this.places = to.map(s => s.place);
    this.pointer = at ? to.indexOf(at) : -1; // (-1: before any, or an arranged order without it: nothing of it has played)
  }

  add(trackIds, next = false, room = Infinity) {
    const added = trackIds.filter(id => this.has(id)).slice(0, Math.max(0, room)).map(id => ({ key: `q${++this.nextId}`, trackId: id }));
    this.manual = next ? [...added, ...this.manual] : [...this.manual, ...added];
    return added.length;
  }

  /** A drag in the queue panel: order is every entry key in the new order, keys the moved ones, now in manual's section. */
  move(order, keys, manual) {
    const from = this.pointer + 1;
    const placeOf = new Map([...this.manual.map(m => [m.key, m.place ?? null]), ...this.context.slice(from).map((t, i) => [`c${from + i}:${t}`, this.places?.[from + i] ?? null])]);
    const entries = new Map(this.entries.map(e => [e.key, e]));
    const placed = order.filter(k => entries.has(k)).map(k => (keys.includes(k) ? { ...entries.get(k), manual } : entries.get(k)));
    this.manual = placed.filter(e => e.manual).map(e => {
      const place = placeOf.get(e.key);
      return { key: e.key.startsWith('q') ? e.key : `q${++this.nextId}`, trackId: e.trackId, ...(place === null ? {} : { place }) };
    });
    const rest = placed.filter(e => !e.manual);
    this.context = [...this.context.slice(0, from), ...rest.map(e => e.trackId)];
    if (this.places) this.places = [...this.places.slice(0, from), ...rest.map(e => placeOf.get(e.key))];
  }

  remove(entryKeys) {
    const keys = new Set(entryKeys);
    // a context entry is "c<index>:<song>": only removed while that index still holds that song and is still to come
    const indexes = new Set([...keys].filter(k => k.startsWith('c')).map(k => this.#contextIndex(k)).filter(i => i >= 0));
    this.manual = this.manual.filter(m => !keys.has(m.key));
    this.context = this.context.filter((_, i) => !indexes.has(i));
    this.places = this.places?.filter((_, i) => !indexes.has(i)) ?? null;
  }

  clear(manual) {
    if (manual) { this.manual = []; return; }
    this.context = this.context.slice(0, this.pointer + 1);
    this.places = this.places?.slice(0, this.pointer + 1) ?? null;
  }

  #contextIndex(key) {
    const m = /^c(\d+):/.exec(key);
    if (!m) return -1;
    const i = Number(m[1]);
    return i > this.pointer && i < this.context.length && this.context[i] === key.slice(m[0].length) ? i : -1;
  }

  /** Jumps to a queue entry; returns its song, or null when there is no such entry (any more). */
  jump(key) {
    const e = this.entries.find(x => x.key === key);
    if (!e) return null;
    if (e.manual) this.manual = this.manual.filter(m => m.key !== key);
    else this.pointer = Number(key.slice(1, key.indexOf(':')));
    this.current = e.trackId; this.currentKey = key;
    return this.current;
  }

  #shuffle(items) {
    const list = [...items];
    for (let i = list.length - 1; i > 0; i--) { const j = this.random(i + 1); [list[i], list[j]] = [list[j], list[i]]; }
    return list;
  }

  toJSON() {
    const { context, places, source, pointer, manual, nextId, current, currentKey, order, stopAfterCurrent } = this;
    return { context, places, source, pointer, manual, nextId, current, currentKey, order, stopAfterCurrent };
  }

  restore(saved) {
    for (const k of ['context', 'places', 'source', 'pointer', 'manual', 'nextId', 'current', 'currentKey', 'order', 'stopAfterCurrent']) if (saved?.[k] !== undefined) this[k] = saved[k];
    if (!shuffled(this.order)) this.places = null;
    else if (this.places?.length !== this.context.length || new Set(this.places.filter(p => p !== null)).size !== this.places.filter(p => p !== null).length) {
      // stored by a server from before places, or damaged: found by id, once
      const left = new Map();
      this.source.forEach((id, i) => left.set(id, [...(left.get(id) ?? []), i]));
      this.places = this.context.map(id => left.get(id)?.shift() ?? null);
    }
    return this;
  }
}

/**
 * The songs that next() (pressed, not at a song's end) and previous() would go to, without moving: what a swipe shows beside
 * the one that plays. Null: there is none; undefined: one chosen at random, so nobody knows yet. Takes a PlayQueue, or
 * what a session's queue has of one.
 */
export function around({ context, pointer, manual, order, currentKey }) {
  const any = order === 'random' && context.length > 0 ? undefined : null, turns = order === 'repeatAll' || shuffled(order);
  const at = i => context[i] ?? (turns ? context.at(i < 0 ? -1 : 0) ?? null : null);
  return {
    next: manual.length ? manual[0].trackId : order === 'random' ? any : at(pointer + 1),
    previous: currentKey?.startsWith('q') && context[pointer] != null ? context[pointer] : order === 'random' ? any : at(pointer - 1),
  };
}

/** A key for every row of a list that may hold a song twice: the song's id, and for its further copies `id#2`, `id#3` … */
export function rowKeys(ids) {
  const seen = new Map();
  return ids.map(id => { const n = (seen.get(id) ?? 0) + 1; seen.set(id, n); return n === 1 ? id : `${id}#${n}`; });
}
