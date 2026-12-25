// The play queue (web/src/api/queue.js), which this client plays by on a server without Connect. The protocol's reference
// keeps its queue with the same module, so the shared test vectors are this queue's, too; what follows them here is how the
// client uses it. Run: node --test web/test/queue.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { PlayQueue, around } from '../src/api/queue.js';

test('the test vectors are what this queue gives', () => {
  const out = execFileSync(process.execPath, [fileURLToPath(new URL('../../tools/demo-server/connect-vectors.mjs', import.meta.url)), '--check'], { encoding: 'utf8' });
  assert.match(out, /as the module gives/);
});

test('a song a list holds twice plays from the copy that was picked (rule P3)', () => {
  const q = new PlayQueue();
  q.start(['a', 'b', 'a', 'c'], 'a', false, null, 2);
  assert.deepEqual([q.pointer, q.peek()], [2, 'c']);
});

test('the end: nothing follows, and the last song stays the current one (rule T2)', () => {
  const q = new PlayQueue();
  q.start(['a', 'b'], 'b');
  assert.equal(q.next(true), null);
  assert.equal(q.current, 'b');
});

test('stop after the current song is for once (rule T5); repeat one repeats at the end only (rule T4)', () => {
  const q = new PlayQueue();
  q.start(['a', 'b', 'c'], 'a');
  q.stopAfterCurrent = true;
  assert.equal(q.peek(), null);
  assert.equal(q.next(true), null);
  assert.equal(q.stopAfterCurrent, false);
  q.setOrder('repeatOne');
  assert.equal(q.next(true), 'a');
  assert.equal(q.next(), 'b');
});

test('a queue saved by another device goes on as it was, shuffled or not', () => {
  const q = new PlayQueue({ random: () => 0 });
  q.order = 'shuffleTracks';
  const ids = ['c', 'a', 'b'];
  q.restore({ context: ids, source: ids, places: ids.map((_, i) => i), pointer: 1, manual: [], current: 'a', currentKey: 'c1:a' });
  assert.equal(q.peek(), 'b');
  q.setOrder('default');
  assert.deepEqual([q.context, q.pointer], [ids, 1]);
});

test('the songs at both sides of the one that plays are the ones next and previous go to', () => {
  const sides = q => { const { next, previous } = around(q); return [previous, next]; };
  const q = new PlayQueue();
  assert.deepEqual(sides(q), [null, null]); // nothing is loaded
  q.start(['a', 'b', 'c'], 'a');
  assert.deepEqual(sides(q), [null, 'b']);
  assert.equal(q.next(), 'b');
  assert.deepEqual(sides(q), ['a', 'c']);
  q.next();
  assert.deepEqual(sides(q), ['b', null]); // the end
  q.setOrder('repeatAll');
  assert.deepEqual(sides(q), ['b', 'a']);
  q.setOrder('repeatOne'); q.stopAfterCurrent = true; // (a press goes on all the same)
  q.previous();
  assert.deepEqual(sides(q), ['a', 'c']);
});

test('a song queued by hand comes next; while it plays, the one before is the list\'s song it followed', () => {
  const q = new PlayQueue();
  q.start(['a', 'b', 'c'], 'b');
  q.add(['x'], true);
  assert.equal(around(q).next, 'x');
  assert.equal(q.next(), 'x');
  assert.deepEqual(around(q), { next: 'c', previous: 'b' });
  assert.equal(q.previous(), 'b');
});

test('in random order nobody knows the songs at the sides yet', () => {
  const q = new PlayQueue();
  q.order = 'random';
  assert.deepEqual(around(q), { next: null, previous: null });
  q.start(['a', 'b', 'c'], 'b');
  assert.deepEqual(around(q), { next: undefined, previous: undefined });
  q.add(['x'], true);
  assert.equal(around(q).next, 'x');
});
