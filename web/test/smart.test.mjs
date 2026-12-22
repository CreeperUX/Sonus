// The rules of smart playlists as the editor shows them (src/smart.js): what the server stores comes back from a model
// with the same meaning, and what the editor does not know stays as it is.
import test from 'node:test';
import assert from 'node:assert/strict';
import { FIELDS, OPS, SORTS, parseRules, writeRules, newModel, newRule, keepValue, fieldOf, emptyValue, isComplete, isReady, lacks, rulesOf, describe } from '../src/smart.js';
import { STRINGS } from '../src/strings.js';

const back = rules => JSON.parse(writeRules(parseRules(typeof rules === 'string' ? rules : JSON.stringify(rules))));
const first = rule => parseRules(JSON.stringify({ all: [rule] })).rules[0];

test('rules the editor knows are conditions, and are written as they were', () => {
  for (const [rule, field, op, value] of [
    [{ contains: { genre: 'Jazz' } }, 'genre', 'contains', 'Jazz'],
    [{ isNot: { title: 'A' } }, 'title', 'isNot', 'A'],
    [{ gt: { year: 1999 } }, 'year', 'gt', 1999],
    [{ inTheRange: { duration: [90, 300] } }, 'duration', 'inTheRange', [1.5, 5]],
    [{ is: { samplerate: 44100 } }, 'samplerate', 'is', 44.1],
    [{ is: { samplerate: 176400 } }, 'samplerate', 'is', 176.4],
    [{ inTheLast: { dateadded: 30 } }, 'dateadded', 'inTheLast', 30],
    [{ notInTheLast: { lastplayed: 365 } }, 'lastplayed', 'notInTheLast', 365],
    [{ after: { dateadded: '2026-01-31' } }, 'dateadded', 'after', '2026-01-31'],
    [{ is: { loved: true } }, 'loved', 'yes', null],
    [{ is: { compilation: false } }, 'compilation', 'no', null],
    [{ isMissing: { composer: true } }, 'composer', 'isMissing', null],
    [{ is: { filetype: 'flac' } }, 'filetype', 'is', 'flac'],
    [{ notInPlaylist: { id: 'p1' } }, 'playlist', 'notInPlaylist', 'p1'],
  ]) {
    const node = first(rule);
    assert.deepEqual(node, { kind: 'rule', field, op, value }, JSON.stringify(rule));
    assert.ok(isComplete(node));
    assert.deepEqual(back({ all: [rule] }).all, [rule]);
  }
});

test('a length in seconds stays the same second, though it is shown in minutes', () => {
  for (let s = 1; s <= 4000; s++) assert.deepEqual(back({ all: [{ gt: { duration: s } }] }).all, [{ gt: { duration: s } }]);
  for (const s of [200.35, 0.5, 3599.999]) assert.deepEqual(back({ all: [{ lt: { duration: s } }] }).all, [{ lt: { duration: s } }]);
  for (const hz of [8000, 11025, 22050, 32000, 44100, 48000, 88200, 96000, 176400, 192000, 352800, 2822400, 11289600]) assert.deepEqual(back({ all: [{ is: { samplerate: hz } }] }).all, [{ is: { samplerate: hz } }]);
});

test('the same said in another way is understood', () => {
  assert.deepEqual(first({ IS: { Loved: 'false' } }), { kind: 'rule', field: 'loved', op: 'no', value: null });
  assert.deepEqual(first({ isNot: { loved: true } }), { kind: 'rule', field: 'loved', op: 'no', value: null });
  assert.deepEqual(first({ isPresent: { genre: false } }), { kind: 'rule', field: 'genre', op: 'isMissing', value: null });
  assert.deepEqual(first({ gt: { playcount: '3' } }), { kind: 'rule', field: 'playcount', op: 'gt', value: 3 });
  // one object with two conditions is two conditions
  assert.deepEqual(back({ any: [{ is: { title: 'A' }, contains: { album: 'B' } }] }).any, [{ is: { title: 'A' } }, { contains: { album: 'B' } }]);
});

test('what the editor does not know is kept as it is', () => {
  for (const rule of [
    { is: { mood: 'Calm' } }, { is: { title: ['A', 'B'] } }, { is: { title: null } }, { gt: { title: 'M' } }, { inPlaylist: { path: '../a.nsp' } }, { inTheRange: { dateadded: ['2026-01-01', '2026-02-01'] } },
    { inTheRange: { year: [1990] } }, { is: { title: 5 } }, { contains: { title: ' live' } }, { is: { genre: '' } }, { gt: { playcount: -1 } }, { inTheRange: { year: [2000, 1990] } }, { is: { rating: 7 } }, { is: { duration: 245.693333 } }, { inTheLast: { dateadded: 40000 } }, { inTheLast: { dateadded: 1.5 } }, { after: { dateadded: '2026' } }, { is: { loved: 'maybe' } }, { future: { title: 1 } }, { is: { title: 'A', album: 'B' } }, { is: { playlist: 'x' } },
  ]) {
    assert.equal(first(rule).kind, 'raw', JSON.stringify(rule));
    assert.deepEqual(back({ all: [rule] }).all, [rule]);
  }
});

test('groups, the order and the number', () => {
  const nested = { any: [{ all: [{ is: { genre: 'Rock' } }, { any: [{ gt: { year: 2000 } }, { is: { loved: true } }] }] }, { is: { title: 'A' } }], sort: 'title', limit: 20, offset: 5, refreshDelay: '1h0m0s' };
  const model = parseRules(JSON.stringify(nested));
  assert.equal(model.match, 'any'); assert.equal(rulesOf(model.rules).length, 4);
  assert.deepEqual(back(nested), nested);
  assert.deepEqual(back({ all: [{ all: [] }, { is: { title: 'A' } }] }).all, [{ is: { title: 'A' } }], 'an empty group asks nothing');
  // the direction: `order` turns every `-` round
  const sort = (s, o) => parseRules(JSON.stringify({ all: [{ is: { title: 'A' } }], sort: s, order: o })).sort;
  assert.deepEqual(sort(undefined, undefined), { by: 'title', descending: false });
  assert.deepEqual(sort('playCount', 'desc'), { by: 'playcount', descending: true });
  assert.deepEqual(sort('-playcount', 'desc'), { by: 'playcount', descending: false });
  assert.deepEqual(sort('-year,album,discnumber,tracknumber'), { by: 'year', descending: true });
  assert.deepEqual(sort('random', 'desc'), { by: 'random', descending: false });
  for (const [s, o] of [['bpm'], ['title,-year'], ['year,album,discnumber,tracknumber', 'desc']]) {
    const custom = sort(s, o);
    assert.equal(custom.by, 'custom', s);
    assert.deepEqual(back({ all: [{ is: { title: 'A' } }], sort: s, ...(o ? { order: o } : {}) }), { all: [{ is: { title: 'A' } }], sort: s, ...(o ? { order: o } : {}) });
  }
  assert.equal(back({ all: [{ is: { title: 'A' } }], sort: 'dateadded', order: 'desc' }).sort, `-${SORTS.dateadded}`);
  assert.equal(back({ all: [{ is: { title: 'A' } }], limitPercent: 10 }).limitPercent, 10);
  assert.throws(() => parseRules('[]')); assert.throws(() => parseRules('nonsense'));
});

test('a new playlist is not ready before its conditions are filled in', () => {
  const model = newModel(), rule = model.rules[0];
  assert.equal(isReady(model), false);
  rule.value = '  '; assert.equal(isReady(model), false);
  rule.value = ' Jazz '; assert.equal(isReady(model), true);
  assert.deepEqual(JSON.parse(writeRules(model)), { all: [{ contains: { genre: 'Jazz' } }], sort: 'title' });
  model.limit = { kind: 'songs', n: null }; assert.equal(isReady(model), false);
  model.limit.n = 5; assert.equal(isReady(model), true);
  model.limit = { kind: 'percent', n: 200 }; assert.equal(isReady(model), false); model.limit.n = 100; assert.equal(isReady(model), true);
  model.rules = []; assert.equal(isReady(model), false);
  for (const [field, op, value, what] of [['year', 'gt', null, 'empty'], ['year', 'gt', -1, 'bounds'], ['year', 'inTheRange', [1990, null], 'range'], ['year', 'inTheRange', [2000, 1990], 'range'], ['year', 'inTheRange', [-5, 1990], 'bounds'],
    ['dateadded', 'inTheLast', -5, 'bounds'], ['dateadded', 'inTheLast', 5, null], ['rating', 'is', 6, 'bounds'], ['dateadded', 'after', '2026-01-01', null], ['loved', 'yes', null, null]]) assert.equal(lacks({ kind: 'rule', field, op, value }), what, `${field} ${op} ${value}`);
  assert.equal(isComplete({ kind: 'rule', field: 'year', op: 'inTheRange', value: [2000, 1990] }), false);
  assert.equal(isComplete({ kind: 'rule', field: 'playcount', op: 'is', value: 0 }), true);
});

test('a value stays when the field or the operator changes, where it still fits', () => {
  const keep = (rule, field, op) => keepValue({ kind: 'rule', ...rule }, fieldOf(field), op);
  assert.equal(keep({ field: 'genre', op: 'contains', value: 'Jazz' }, 'title', 'is'), 'Jazz');
  assert.equal(keep({ field: 'genre', op: 'contains', value: 'Jazz' }, 'year', 'gt'), null);
  assert.deepEqual(keep({ field: 'year', op: 'gt', value: 1990 }, 'year', 'inTheRange'), [1990, null]);
  assert.equal(keep({ field: 'year', op: 'inTheRange', value: [1990, 2000] }, 'year', 'lt'), 1990);
  assert.equal(keep({ field: 'dateadded', op: 'inTheLast', value: 7 }, 'dateadded', 'notInTheLast'), 7);
  assert.equal(keep({ field: 'dateadded', op: 'after', value: '2026-01-01' }, 'dateadded', 'before'), '2026-01-01');
  assert.equal(keep({ field: 'dateadded', op: 'inTheLast', value: 7 }, 'dateadded', 'before'), null);
  assert.equal(keep({ field: 'genre', op: 'is', value: 'Jazz' }, 'genre', 'isMissing'), null);
  assert.equal(keep({ field: 'genre', op: 'isMissing', value: null }, 'genre', 'is'), '');
  // every field and operator starts with something to fill in, or nothing to
  for (const f of FIELDS) for (const op of OPS[f.type]) assert.doesNotThrow(() => emptyValue(f, op), `${f.id} ${op}`);
  assert.equal(newRule('dateadded').value, 30);
});

test('every field, operator and order has a name in both languages, and rules can be said in words', () => {
  for (const [language, strings] of Object.entries(STRINGS)) {
    const w = strings.smart;
    for (const f of FIELDS) {
      assert.ok(w.fields[f.id], `${language} ${f.id}`); assert.ok(w.groups[f.group ?? 'song']);
      if (f.unit) assert.ok(w.units[f.unit], f.unit);
      if (f.type === 'flag') assert.equal(w.flags[f.id]?.length, 2, `${language} ${f.id}`);
      for (const op of OPS[f.type]) assert.ok(w.ops[`${f.type}:${op}`] ?? w.ops[op], `${language} ${op}`);
    }
    for (const s of Object.keys(SORTS)) assert.ok(w.sorts[s], `${language} ${s}`);
    const said = describe(parseRules(JSON.stringify({ all: [{ contains: { genre: 'Jazz' } }, { any: [{ is: { loved: true } }, { inPlaylist: { id: 'p1' } }] }, { gt: { duration: 300 } }, { is: { mood: 'x' } }], sort: '-dateadded', limit: 50, offset: 7 })), w, () => 'Rain');
    for (const word of ['Jazz', 'Rain', '5', '50', '7', '{"is":{"mood":"x"}}']) assert.ok(said.includes(word), said);
    assert.ok(!said.includes('undefined'), said);
  }
  assert.equal(describe(parseRules('{"all":[{"contains":{"genre":"Jazz"}},{"inTheLast":{"dateadded":30}},{"is":{"loved":true}}],"sort":"-playcount","limit":50}'), STRINGS['zh-CN'].smart),
    '流派 包含 “Jazz”，并且添加时间 在最近 30 天内，并且是喜欢的歌。排序：播放次数（倒序）。最多 50 首');
});
