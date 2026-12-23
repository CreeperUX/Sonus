// The queue on a server without Connect (web/src/api/queue.js) against the shared test vectors: every time the shuffling
// ends in docs/protocol/connect-vectors.json, the web client's own rule must give what the server gives.
// Run: node --test web/test/queue.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { inOwnOrder, unshuffled } from '../src/api/queue.js';

const V = JSON.parse(readFileSync(fileURLToPath(new URL('../../docs/protocol/connect-vectors.json', import.meta.url)), 'utf8'));
const shuffled = mode => mode.startsWith('shuffle');

test('the end of the shuffling, as the server has it', () => {
  let seen = 0;
  for (const c of V.cases.filter(c => !c.server)) { // (this queue tells songs apart by id)
    let source = [], before = null;
    for (const [i, { send, expect }] of c.steps.entries()) {
      const refused = expect.replies.some(r => r.msg?.type === 'error');
      // the order to come back to is the one it had when the shuffling began
      if (send?.action === 'mode' && !refused && before && !shuffled(before.session.mode) && shuffled(send.mode)) source = before.queue.order;
      if (send?.action === 'playContext' && !refused) source = send.ids.filter(id => id in V.library);
      if (send?.action === 'mode' && !refused && before && shuffled(before.session.mode) && !shuffled(send.mode) && before.queue.order.length) {
        const q = unshuffled(before.queue.order, source, before.queue.pointer);
        assert.deepEqual([q.context, q.pointer], [expect.queue.order, expect.queue.pointer], `${c.name}, step ${i + 1}`);
        seen++;
      }
      before = expect;
    }
  }
  assert.ok(seen >= 5, `${seen} times`);
});

test('a song dragged in twice stays twice, and one removed stays away', () => {
  assert.deepEqual(unshuffled(['b', 'x', 'a', 'x', 'c'], ['a', 'b', 'c', 'd'], 1), { context: ['a', 'b', 'x', 'x', 'c'], pointer: 2 });
  assert.deepEqual(unshuffled(['x', 'b', 'a'], ['a', 'b'], -1), { context: ['x', 'a', 'b'], pointer: -1 });
});

test('the songs to arrange by album: the list as it is, then what was dragged in', () => {
  assert.deepEqual(inOwnOrder(['c', 'x', 'a'], ['a', 'b', 'c']), ['a', 'c', 'x']);
  assert.deepEqual(inOwnOrder(['c', 'a']), ['c', 'a']);
  assert.deepEqual(inOwnOrder(['b', 'a', 'a', 'c'], ['a', 'b', 'a', 'c']), ['a', 'b', 'a', 'c']); // a song the list holds twice
});
