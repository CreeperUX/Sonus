// A small stand-in for the Sonus server's smart playlists (docs/protocol/smart-playlists.md; the real one is
// server/src/library/smart.rs): enough of the rules for the demo library and the web checks.
const DAY = 86400000;
const FIELDS = {
  title: t => t.title, artist: t => t.artist, albumartist: t => t.artist, album: t => t.album, genre: t => t.genre, year: t => t.year, duration: t => t.duration, playcount: t => t.playCount ?? 0,
  loved: t => !!t.starred, compilation: () => false, dateadded: t => t.added, lastplayed: t => t.lastPlayed ?? null, dateloved: t => t.starred ?? null, bitrate: t => t.bitrate, samplerate: t => t.sampleRate,
  bitdepth: t => t.bitDepth ?? 0, filetype: t => t.suffix, filepath: t => t.path, composer: () => '', discnumber: t => t.disc, tracknumber: t => t.number, random: () => Math.random(),
};
const low = v => String(v ?? '').toLowerCase();
const field = name => { const f = FIELDS[name.toLowerCase()]; if (!f) throw new Error(`there is no field "${name}"`); return f; };
const one = values => { const e = Object.entries(values ?? {}); if (e.length !== 1) throw new Error('a rule names exactly one field'); return e[0]; };
const text = test => values => { const [n, v] = one(values), f = field(n); return t => test(low(f(t)), low(v)); };
const compare = test => values => { const [n, v] = one(values), f = field(n); return t => { const x = f(t); return x !== null && (typeof x === 'string' ? test(x, String(v)) : test(Number(x), Number(v))); }; };
const since = (values, now) => { const [n, v] = one(values), f = field(n); if (!Number.isInteger(Number(v))) throw new Error('a number of days is a whole number'); return t => f(t) !== null && f(t) > now - Number(v) * DAY; };
const date = test => values => { const [n, v] = one(values), f = field(n), at = Date.parse(v); return t => f(t) !== null && test(f(t), at); };
const not = make => (...a) => { const f = make(...a); return t => !f(t); };
const OPS = {
  is: compare((a, b) => a === b), isNot: not(compare((a, b) => a === b)), gt: compare((a, b) => a > b), lt: compare((a, b) => a < b),
  contains: text((a, b) => a.includes(b)), notContains: not(text((a, b) => a.includes(b))), startsWith: text((a, b) => a.startsWith(b)), endsWith: text((a, b) => a.endsWith(b)),
  inTheRange: values => { const [n, v] = one(values), f = field(n); if (!Array.isArray(v) || v.length !== 2) throw new Error('a range is two values, the least and the most'); return t => f(t) >= v[0] && f(t) <= v[1]; },
  inTheLast: since, notInTheLast: not(since), after: date((a, b) => a > b), before: date((a, b) => a < b),
  isPresent: values => { const [n] = one(values), f = field(n); return t => !!f(t); }, isMissing: values => { const [n] = one(values), f = field(n); return t => !f(t); },
  inPlaylist: (values, _, lists) => { const ids = new Set(lists(values.id)); return t => ids.has(t.id); }, notInPlaylist: (values, _, lists) => { const ids = new Set(lists(values.id)); return t => !ids.has(t.id); },
};
function group(match, list, now, lists) {
  const tests = list.flatMap(Object.entries).map(([op, v]) => {
    if (op === 'all' || op === 'any') return group(op, v, now, lists);
    if (!OPS[op]) throw new Error(`there is no rule "${op}"`);
    return OPS[op](v, now, lists);
  });
  return t => (match === 'all' ? tests.every(f => f(t)) : tests.some(f => f(t)));
}
/** The ids of the songs that rules (text) pick. `lists(id)`: another playlist's songs. Throws with the server's words. */
export function pick(rulesText, songs, lists, now = Date.now()) {
  let r; try { r = JSON.parse(rulesText); } catch { throw new Error('rules that are not JSON'); }
  const match = r.any?.length ? 'any' : 'all';
  if (!r[match]?.length) throw new Error("invalid criteria json. missing rules (key 'all' or 'any')");
  const out = songs.filter(group(match, r[match], now, lists));
  const by = String(r.sort || 'title').split(',').map(s => ({ of: field(s.replace(/^[+-]/, '')), dir: s.startsWith('-') !== (r.order === 'desc') ? -1 : 1 }));
  const keys = new Map(out.map(t => [t, by.map(k => k.of(t))]));
  out.sort((a, b) => { for (const [i, k] of by.entries()) { const x = keys.get(a)[i], y = keys.get(b)[i], c = typeof x === 'string' ? low(x).localeCompare(low(y)) : (x ?? 0) - (y ?? 0); if (c) return c * k.dir; } return 0; });
  const most = r.limit || (r.limitPercent ? Math.max(1, Math.floor(out.length * r.limitPercent / 100)) : 0);
  return (most ? out.slice(r.offset ?? 0, (r.offset ?? 0) + most) : out).map(t => t.id);
}
