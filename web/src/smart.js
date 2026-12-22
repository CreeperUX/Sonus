// A smart playlist's rules (the format of `.nsp` files, docs/protocol/smart-playlists.md) as the editor shows them, and
// back. No interface here: views/smart.js draws it, and node tests it (web/test/smart.test.mjs).
//
// A model is { match: 'all' | 'any', rules: Node[], sort, limit, offset, refreshDelay }. A node is one of
//   { kind: 'rule', field, op, value }        a condition the editor knows
//   { kind: 'group', match, rules: Node[] }   conditions of their own, all or any of them
//   { kind: 'raw', rule }                     anything else the server may know: shown as it is, and kept as it is

/**
 * The fields the editor offers. `type` decides the conditions and what a value looks like; `scale`: the value is shown
 * divided by it (seconds as minutes). `hidden`: not offered (Sonus shows it nowhere), but understood when a rule has it.
 */
export const FIELDS = [
  { id: 'title', type: 'text' },
  { id: 'artist', type: 'names' },
  { id: 'albumartist', type: 'names' },
  { id: 'album', type: 'text' },
  { id: 'genre', type: 'names' },
  { id: 'year', type: 'number', min: 0 },
  { id: 'duration', type: 'number', min: 0, scale: 60, unit: 'minutes', step: 'any' },
  { id: 'composer', type: 'names' },
  { id: 'compilation', type: 'flag' },
  { id: 'loved', type: 'flag', group: 'mine' },
  { id: 'playcount', type: 'number', min: 0, unit: 'times', group: 'mine' },
  { id: 'lastplayed', type: 'date', group: 'mine' },
  { id: 'dateadded', type: 'date', group: 'mine' },
  { id: 'dateloved', type: 'date', group: 'mine' },
  { id: 'rating', type: 'number', min: 0, max: 5, group: 'mine', hidden: true },
  { id: 'albumloved', type: 'flag', group: 'mine', hidden: true },
  { id: 'artistloved', type: 'flag', group: 'mine', hidden: true },
  { id: 'filetype', type: 'choice', group: 'file' },
  { id: 'bitrate', type: 'number', min: 0, unit: 'kbps', group: 'file' },
  { id: 'samplerate', type: 'number', min: 0, scale: 1000, unit: 'kHz', step: 'any', group: 'file' },
  { id: 'bitdepth', type: 'number', min: 0, unit: 'bit', group: 'file' },
  { id: 'filepath', type: 'text', group: 'file' },
  { id: 'playlist', type: 'playlist', group: 'other' }, // not a field of the server's: `inPlaylist` with an id
];
const BY_ID = new Map(FIELDS.map(f => [f.id, f]));
export const fieldOf = id => BY_ID.get(id);

/** What can be asked of a field, by its type, in the order offered; the first is a new condition's. */
const TEXT = ['contains', 'notContains', 'is', 'isNot', 'startsWith', 'endsWith'];
export const OPS = {
  text: TEXT,
  names: [...TEXT, 'isPresent', 'isMissing'],
  number: ['gt', 'lt', 'is', 'isNot', 'inTheRange'],
  date: ['inTheLast', 'notInTheLast', 'after', 'before'],
  flag: ['yes', 'no'],
  choice: ['is', 'isNot'],
  playlist: ['inPlaylist', 'notInPlaylist'],
};

/**
 * What to sort by, best known first: the server's list of fields, the first of which takes the direction. Songs of one
 * album stay together and in their order whichever way it goes.
 */
const ALBUM_ORDER = 'album,discnumber,tracknumber';
export const SORTS = {
  title: 'title', artist: `artist,${ALBUM_ORDER}`, album: ALBUM_ORDER, year: `year,${ALBUM_ORDER}`, dateadded: `dateadded,${ALBUM_ORDER}`, lastplayed: 'lastplayed',
  playcount: 'playcount', dateloved: 'dateloved', duration: 'duration', random: 'random',
};
/** The direction a sort starts with when it is chosen: the newest and the most played first. */
export const DESCENDING = new Set(['year', 'dateadded', 'lastplayed', 'playcount', 'dateloved']);

const isObject = x => !!x && typeof x === 'object' && !Array.isArray(x);
const DAY = /^\d{4}-\d{2}-\d{2}$/;
/** A number as the server may have it: also written as text. null: not one. */
const numberOf = v => { const n = typeof v === 'number' ? v : typeof v === 'string' && v.trim() ? Number(v) : NaN; return Number.isFinite(n) ? n : null; };
const flagOf = v => ({ true: true, false: false, 1: true, 0: false }[String(v).toLowerCase()] ?? null);
const inDays = op => op === 'inTheLast' || op === 'notInTheLast';
const scaledBy = (f, v) => Math.round(v * (f.scale ?? 1) * 1000) / 1000; // 200 s are 3.333333 min, and 200 s again
const tidy = n => Math.round(n * 1e6) / 1e6;

/** The least and the most a condition's numbers may be, as they are shown. */
export const boundsOf = ({ field, op }) => (inDays(op) ? { min: 0, max: 36500 } : { min: fieldOf(field).min ?? -Infinity, max: fieldOf(field).max ?? Infinity });
const fits = (rule, v) => { const { min, max } = boundsOf(rule); return v >= min && v <= max; };

/** A new condition on a field, with nothing filled in yet. */
export function newRule(field = 'genre') { const f = fieldOf(field); return { kind: 'rule', field, op: OPS[f.type][0], value: emptyValue(f, OPS[f.type][0]) }; }
export function emptyValue(f, op) {
  if (f.type === 'flag' || op === 'isPresent' || op === 'isMissing') return null;
  if (op === 'inTheRange') return [null, null];
  if (inDays(op)) return 30;
  return f.type === 'text' || f.type === 'names' ? '' : null;
}
/** The value to go on with when a condition's field or operator changes: the one there is, where it still fits. */
export function keepValue(before, f, op) {
  const old = fieldOf(before.field), fresh = emptyValue(f, op), textual = x => x.type === 'text' || x.type === 'names';
  if (fresh === null && (f.type === 'flag' || op === 'isPresent' || op === 'isMissing')) return null;
  if (textual(old) && textual(f)) return typeof before.value === 'string' ? before.value : fresh;
  if (old.id !== f.id) return fresh;
  const kind = v => (Array.isArray(v) ? 'range' : v === null ? 'none' : typeof v), was = kind(before.value);
  if (f.type === 'number') return op === 'inTheRange' ? (was === 'range' ? before.value : [before.value, null]) : was === 'range' ? before.value[0] : before.value;
  if (f.type === 'date') return inDays(op) === inDays(before.op) ? before.value : fresh;
  return before.value ?? fresh;
}

// ---------------------------------------------------------------- the server's rules → a model
function readRule(op, values) {
  const raw = { kind: 'raw', rule: { [op]: values } };
  const entries = isObject(values) ? Object.entries(values) : [];
  if (entries.length !== 1) return raw;
  const [name, value] = entries[0];
  if (op === 'inPlaylist' || op === 'notInPlaylist') return name === 'id' && typeof value === 'string' && value ? { kind: 'rule', field: 'playlist', op, value } : raw;
  const f = fieldOf(name.toLowerCase());
  if (!f || f.type === 'playlist') return raw;
  const rule = (o, v) => ({ kind: 'rule', field: f.id, op: o, value: v });
  if (f.type === 'flag') { const on = flagOf(value); return on !== null && (op === 'is' || op === 'isNot') ? rule(on === (op === 'is') ? 'yes' : 'no', null) : raw; }
  if (!OPS[f.type].includes(op)) return raw;
  if (op === 'isPresent' || op === 'isMissing') { const on = flagOf(value); return on === null ? raw : rule(on === (op === 'isMissing') ? 'isMissing' : 'isPresent', null); }
  if (inDays(op)) { const n = numberOf(value); return Number.isInteger(n) && fits({ field: f.id, op }, n) ? rule(op, n) : raw; }
  if (f.type === 'date') return typeof value === 'string' && DAY.test(value) ? rule(op, value) : raw;
  if (f.type === 'number') {
    // (one that would not come back the same is left alone)
    const shown = v => { const n = numberOf(v), s = n === null ? null : tidy(n / (f.scale ?? 1)); return s !== null && scaledBy(f, s) === n ? s : null; };
    if (op !== 'inTheRange') { const n = shown(value); return n === null || !fits({ field: f.id, op }, n) ? raw : rule(op, n); }
    const ends = Array.isArray(value) && value.length === 2 ? value.map(shown) : [null];
    return ends.includes(null) || ends[0] > ends[1] || !ends.every(n => fits({ field: f.id, op }, n)) ? raw : rule(op, ends);
  }
  // (a number is compared as one, not as this text; a text with spaces around it, or an empty one, means just that)
  return typeof value === 'string' && value && value === value.trim() ? rule(op, value) : raw;
}
const OPERATORS = new Map(['is', 'isNot', 'gt', 'lt', 'contains', 'notContains', 'startsWith', 'endsWith', 'inTheRange', 'before', 'after', 'inTheLast', 'notInTheLast', 'inPlaylist',
  'notInPlaylist', 'isMissing', 'isPresent'].map(op => [op.toLowerCase(), op]));
function readList(list) {
  // one object may hold several conditions: each is one of the list
  return (Array.isArray(list) ? list : []).filter(isObject).flatMap(Object.entries).map(([key, value]) => {
    const k = key.toLowerCase();
    if ((k === 'all' || k === 'any') && Array.isArray(value)) return { kind: 'group', match: k, rules: readList(value) };
    const op = OPERATORS.get(k);
    return op ? readRule(op, value) : { kind: 'raw', rule: { [key]: value } };
  });
}
function readSort(sort, order) {
  const flip = String(order ?? '').trim().toLowerCase() === 'desc', text = String(sort ?? '').trim();
  if (!text) return { by: 'title', descending: flip };
  const parts = text.split(',').map(s => s.trim()).filter(Boolean).map(s => ({ name: s.replace(/^[+-]\s*/, '').toLowerCase(), down: s.startsWith('-') !== flip }));
  const names = parts.map(p => p.name).join(',');
  const by = Object.keys(SORTS).find(k => SORTS[k] === names && parts.slice(1).every(p => !p.down)) ?? (parts.length === 1 && SORTS[parts[0].name] ? parts[0].name : null);
  return by ? { by, descending: by !== 'random' && parts[0].down } : { by: 'custom', text, order: order || undefined };
}

/** The rules' text as a model. Throws when it is not rules at all. */
export function parseRules(text) {
  const top = JSON.parse(text);
  if (!isObject(top)) throw new Error('not rules');
  const low = Object.fromEntries(Object.entries(top).map(([k, v]) => [k.toLowerCase(), v]));
  const match = Array.isArray(low.any) && low.any.length ? 'any' : 'all';
  const limit = low.limit > 0 ? { kind: 'songs', n: low.limit } : low.limitpercent > 0 ? { kind: 'percent', n: Math.min(100, low.limitpercent) } : null;
  return { match, rules: readList(low[match]), sort: readSort(low.sort, low.order), limit, offset: low.offset > 0 ? low.offset : 0, refreshDelay: low.refreshdelay || null };
}
export const newModel = () => ({ match: 'all', rules: [newRule('genre')], sort: { by: 'title', descending: false }, limit: null, offset: 0, refreshDelay: null });

// ---------------------------------------------------------------- a model → the server's rules
/** What a condition still needs: 'empty', 'range' (both ends, the smaller first), 'bounds' (a number within its limits), or null. */
export function lacks(rule) {
  if (rule.kind !== 'rule') return null;
  const { type } = fieldOf(rule.field), { op, value } = rule;
  if (type === 'flag' || op === 'isPresent' || op === 'isMissing') return null;
  if (Array.isArray(value) ? value.includes(null) || value[0] > value[1] : value === null || String(value).trim() === '') return Array.isArray(value) ? 'range' : 'empty';
  return [value].flat().every(v => typeof v !== 'number' || fits(rule, v)) ? null : 'bounds';
}
export const isComplete = rule => lacks(rule) === null;
/** Every condition of a model, those of its groups too. */
export const rulesOf = list => list.flatMap(node => (node.kind === 'group' ? rulesOf(node.rules) : [node]));
/** Whether a model can be saved: it has conditions, each is filled in, and so is the limit. */
export function isReady(model) {
  const all = rulesOf(model.rules);
  return all.length > 0 && all.every(isComplete) && (!model.limit || (model.limit.n > 0 && (model.limit.kind !== 'percent' || model.limit.n <= 100)));
}

function writeNode(node) {
  if (node.kind === 'raw') return node.rule;
  if (node.kind === 'group') { const rules = writeList(node.rules); return rules.length ? { [node.match]: rules } : null; } // an empty group asks nothing
  const f = fieldOf(node.field), { op, value } = node, scaled = v => scaledBy(f, v);
  if (f.type === 'playlist') return { [op]: { id: value } };
  if (f.type === 'flag') return { is: { [f.id]: op === 'yes' } };
  if (op === 'isPresent' || op === 'isMissing') return { [op]: { [f.id]: true } };
  if (inDays(op)) return { [op]: { [f.id]: Math.round(value) } }; // whole days
  if (f.type === 'number') return { [op]: { [f.id]: Array.isArray(value) ? value.map(scaled) : scaled(value) } };
  return { [op]: { [f.id]: typeof value === 'string' && f.type !== 'choice' ? value.trim() : value } };
}
const writeList = list => list.map(writeNode).filter(Boolean);

/** A model as the text the server stores. */
export function writeRules(model) {
  const { sort, limit } = model, out = { [model.match]: writeList(model.rules) };
  if (sort.by === 'custom') { out.sort = sort.text; if (sort.order) out.order = sort.order; } else out.sort = `${sort.descending ? '-' : ''}${SORTS[sort.by]}`;
  if (limit?.kind === 'songs') out.limit = limit.n; else if (limit?.kind === 'percent') out.limitPercent = limit.n;
  if (model.offset && limit) out.offset = model.offset;
  if (model.refreshDelay) out.refreshDelay = model.refreshDelay;
  return JSON.stringify(out);
}

// ---------------------------------------------------------------- in words
/** One condition in words. `w`: strings.js `smart`; `playlistName(id)`: another playlist's name. */
export function describeRule(rule, w, playlistName = id => id) {
  if (rule.kind === 'raw') return JSON.stringify(rule.rule);
  if (rule.kind === 'group') return w.inBrackets(rule.rules.map(r => describeRule(r, w, playlistName)).join(w.joins[rule.match]));
  const f = fieldOf(rule.field), { op } = rule, short = v => (typeof v === 'number' ? Math.round(v * 100) / 100 : v), value = Array.isArray(rule.value) ? rule.value.map(short) : short(rule.value), unit = f.unit ? ` ${w.units[f.unit]}` : '';
  if (f.type === 'playlist') return w.say[op](playlistName(value));
  if (f.type === 'flag') return w.flags[f.id][op === 'yes' ? 0 : 1];
  const name = w.fields[f.id];
  if (op === 'isPresent' || op === 'isMissing') return `${name} ${w.ops[op]}`;
  if (inDays(op)) return `${name} ${w.say[op](value)}`;
  if (op === 'inTheRange') return `${name} ${value[0]} – ${value[1]}${unit}`;
  return `${name} ${w.ops[`${f.type}:${op}`] ?? w.ops[op]} ${f.type === 'number' || f.type === 'date' ? value : w.quoted(f.type === 'choice' ? String(value).toUpperCase() : value)}${unit}`;
}
/** A whole model in one sentence or two. */
export function describe(model, w, playlistName) {
  const { sort, limit } = model;
  const which = model.rules.map(r => describeRule(r, w, playlistName)).join(w.joins[model.match]);
  const order = sort.by === 'custom' ? sort.text : sort.by === 'random' ? w.sorts.random : `${w.sorts[sort.by]}${sort.descending ? w.down : ''}`;
  return [which, w.sortedBy(order), limit ? w.atMost[limit.kind](limit.n) : null, limit && model.offset ? w.skipping(model.offset) : null].filter(Boolean).join(w.stop);
}
