// How long songs were really heard (web/src/api/heard.js; docs/protocol/connect.md, Plays).
// Run: node --test web/test/heard.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHeard, enough } from '../src/api/heard.js';

/** A player whose clock the test turns: play(s) sounds that long, looked at four times a second. */
function player(options = {}) {
  let t = 0, at = 0, source = 'a';
  const heard = createHeard({ clock: () => t, now: () => 1_800_000_000_000 + t, run: 'r', ...options });
  const look = () => heard.sample(source, at);
  look();
  return {
    heard, look,
    play(s) { for (let i = 0; i < s * 4; i++) { t += 250; at += 0.25; look(); } },
    wait(s) { for (let i = 0; i < s * 4; i++) { t += 250; look(); } },
    jump(to) { at = to; },
    load(name, to = 0) { source = name; at = to; look(); },
  };
}
const about = (a, b, by = 400) => assert.ok(Math.abs(a - b) <= by, `${a} is not about ${b}`);

test('half the song or four minutes; without a length four minutes', () => {
  assert.equal(enough(99_999, 200_000), false);
  assert.equal(enough(100_000, 200_000), true);
  assert.equal(enough(239_999, 3_600_000), false);
  assert.equal(enough(240_000, 3_600_000), true);
  assert.equal(enough(239_999, 0), false);
  assert.equal(enough(240_000, 0), true);
});

test('what sounds adds up; jumps, pauses and waiting do not', () => {
  const p = player();
  p.heard.begin('song');
  p.play(10); about(p.heard.current.ms, 10_000);
  p.jump(150); p.play(5); about(p.heard.current.ms, 15_000);
  p.wait(60); about(p.heard.current.ms, 15_000);
  p.jump(0); p.play(5); about(p.heard.current.ms, 20_000, 700); // heard again is heard
});

test('a window that is looked at once a minute hears as much', () => {
  let t = 0;
  const heard = createHeard({ clock: () => t, run: 'r' });
  heard.begin('song'); heard.sample('a', 0);
  for (let i = 1; i <= 3; i++) { t += 60_000; heard.sample('a', i * 60); }
  assert.equal(heard.current.ms, 180_000);
});

test('the time a play began is when it was first heard', () => {
  const p = player();
  p.heard.begin('song');
  assert.equal(p.heard.current.at, null);
  p.wait(30); p.play(10);
  about(p.heard.current.at, 1_800_000_000_000 + 30_000, 300);
});

test('without a number each start is a new play', () => {
  const p = player();
  p.heard.begin('song'); p.play(10);
  const first = p.heard.current;
  p.heard.begin('song');
  assert.notEqual(p.heard.current, first);
  assert.equal(p.heard.current.ms, 0);
  assert.deepEqual(p.heard.untold(), []); // nothing the server has a number for
});

test('a play with a number goes on where it was, also after playback was elsewhere', () => {
  const p = player();
  p.heard.begin('song', 7); p.play(10);
  p.heard.begin('song', 7); p.play(5); about(p.heard.current.ms, 15_000);
  p.heard.leave(); p.play(20); // (another device plays: what this element does is nothing of the play)
  p.load('b', 40); p.heard.begin('song', 7); p.play(5);
  about(p.heard.current.ms, 20_000, 700);
  p.heard.begin('song', 8); // the same song, once more
  assert.equal(p.heard.current.ms, 0);
});

test('the server is told totals, of every play until it has them', () => {
  const p = player();
  p.heard.begin('one', 1); p.play(10);
  p.load('b'); p.heard.begin('two', 2); p.play(4);
  assert.deepEqual(p.heard.untold().map(x => p.heard.saying(x).play), [1, 2]);
  const what = p.heard.saying(p.heard.untold()[0]);
  assert.deepEqual([what.trackId, what.run], ['one', 'r']); about(what.ms, 10_000);
  p.heard.told(p.heard.untold()[0], what);
  assert.deepEqual(p.heard.untold().map(x => x.play), [2]);
  p.play(1);
  about(p.heard.saying(p.heard.untold()[0]).ms, 5_000); // all in all, not what is new
});

test('no more plays are kept than the server takes something for', () => {
  const p = player();
  for (let i = 1; i <= 9; i++) { p.load(`s${i}`); p.heard.begin(`t${i}`, i); p.play(2); }
  assert.deepEqual(p.heard.untold().map(x => x.play), [5, 6, 7, 8, 9]);
});
