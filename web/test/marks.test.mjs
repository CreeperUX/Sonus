// Likes and plays from the user's other devices (web/src/api/marks.js; docs/protocol/connect.md, Marks): when a client asks,
// and what of an answer it leaves alone. Run: node --test web/test/marks.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createMarks } from '../src/api/marks.js';

/** A server that answers when the test says so, and a clock the test turns. */
function world() {
  const w = { t: 0, asked: [], answers: [], used: [], timers: [], refuse: false };
  w.marks = createMarks({
    ask: since => { w.asked.push(since); return new Promise((yes, no) => w.answers.push({ yes, no })); },
    use: (answer, skip) => w.used.push(answer.song.filter(id => !skip(id))),
    clock: () => w.t, later: (fn, ms) => w.timers.push({ fn, at: w.t + ms }),
  });
  w.answer = async (song = [], next = `n${w.asked.length}`) => { w.answers.shift().yes({ next, song }); await settle(); };
  w.fail = async () => { w.answers.shift().no(new Error('offline')); await settle(); };
  w.pass = async ms => { w.t += ms; const due = w.timers.filter(x => x.at <= w.t); w.timers = w.timers.filter(x => x.at > w.t); due.forEach(x => x.fn()); await settle(); };
  return w;
}
const settle = () => new Promise(r => setImmediate(r));

test('asks from the time the library was read, then from what each answer says', async () => {
  const w = world();
  w.marks.from(1_800_000_000_000.7); w.marks.want();
  assert.deepEqual(w.asked, ['1800000000000']);
  await w.answer(['a'], '5.1');
  w.marks.from(9); // (a later welcome changes nothing)
  await w.pass(2000); w.marks.want();
  assert.deepEqual(w.asked, ['1800000000000', '5.1']);
});

test('one question at a time, not more than one in two seconds, and once more when told meanwhile', async () => {
  const w = world();
  w.marks.want(); w.marks.want(); w.marks.want();
  assert.equal(w.asked.length, 1);
  await w.answer();
  assert.equal(w.asked.length, 1); // not yet
  await w.pass(1999); assert.equal(w.asked.length, 1);
  await w.pass(1); assert.equal(w.asked.length, 2);
  await w.answer(); await w.pass(10_000);
  assert.equal(w.asked.length, 2); // and that was all
});

test('an answer that did not come changes nothing: asked from the same time again', async () => {
  const w = world();
  w.marks.from(7); w.marks.want(); await w.fail();
  await w.pass(2000); w.marks.want();
  assert.deepEqual(w.asked, ['7', '7']);
});

test('what the user changes meanwhile is newer than the answer, and is asked for again', async () => {
  const w = world();
  let done; const change = new Promise(r => { done = r; });
  w.marks.want();
  const own = w.marks.own('mine', () => change);
  await w.answer(['mine', 'other']);
  assert.deepEqual(w.used, [['other']]);
  await w.pass(5000); assert.equal(w.asked.length, 1); // still under way
  done(); await own; await settle();
  assert.equal(w.asked.length, 2);
  await w.answer(['mine']);
  assert.deepEqual(w.used[1], ['mine']);
});

test('one that ended before the answer came is newer, too; one that failed as well', async () => {
  const w = world();
  w.marks.want();
  await assert.rejects(w.marks.own('mine', () => Promise.reject(new Error('refused'))), /refused/);
  await w.answer(['mine']);
  assert.deepEqual(w.used, [[]]);
  await w.pass(2000);
  assert.equal(w.asked.length, 2);
  await w.answer(['mine']);
  assert.deepEqual(w.used[1], ['mine']);
});

test('a change nothing was left out for asks nothing', async () => {
  const w = world();
  await w.marks.own('mine', async () => {});
  assert.equal(w.asked.length, 0);
});
