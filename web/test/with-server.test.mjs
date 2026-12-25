// The web client's player and the reference server together (world.mjs): what goes wrong between them only shows when both
// run, a session that answers late, a connection that breaks, songs that cannot play.
// Run: node --test web/test/with-server.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { world, settle } from './world.mjs';

/** A test in a world of its own. */
const scene = (name, o, fn) => test(name, async t => { const w = world(o); t.after(() => w.end()); await fn(w); });
const LIST = ['one', 'two', 'three'];
const said = w => w.sent.map(m => m.event ?? m.action ?? m.type);
const near = (a, b, what) => assert.ok(Math.abs(a - b) <= 1, `${what ?? ''} ${a} is not about ${b}`);

scene('songs heard to the end count once each, also when the last is played again', { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(LIST);
  await w.run(305_000);
  assert.deepEqual(w.plays, LIST);
  assert.equal(c.api.player().state, 'paused');
  await c.do('resume'); await w.run(60_000);
  assert.deepEqual(w.plays, [...LIST, 'three']);
  assert.ok(w.calls.every(x => x.method !== 'scrobble' || x.params.get('submission') === 'false'));
});

scene('without Connect this client counts by the same rule', { songs: LIST, connect: false }, async w => {
  const c = await w.client(), counted = () => w.calls.filter(x => x.method === 'scrobble' && x.params.get('submission') === 'true').map(x => x.params.get('id'));
  await c.play(['one', 'two']);
  await w.run(30_500); await c.do('seek', 79); await w.run(21_000); // a little more than half
  await w.run(105_000);
  assert.deepEqual(counted(), ['one', 'two']);
  assert.equal(c.api.player().state, 'stopped');
  await c.do('setOrder', 'repeat-track'); await c.do('resume'); await w.run(210_000);
  assert.deepEqual(counted(), ['one', 'two', 'two', 'two']);
});

scene('heard here and on the phone is one play; a connection that breaks loses nothing', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone();
  await c.play(LIST);
  await w.run(26_000);
  await phone({ action: 'transfer', to: 'a-phone-of-the-user' });
  await w.run(5000); await c.do('transfer', c.api.devices().find(d => d.self).id);
  await w.run(20_000); assert.deepEqual(w.plays, []);
  w.drop(); await w.run(8000); assert.deepEqual(w.plays, []); // (enough of it was heard by now)
  w.net.sockets = true; await w.run(12_000);
  assert.deepEqual(w.plays, ['one']);
});

scene('back after a loss it goes on where it is, not where it last said it was', { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(LIST); await w.run(25_000);
  w.drop(); await w.run(25_000); // the report due every 30 s falls into it
  const at = c.element.currentTime;
  w.net.sockets = true; await w.run(20_000);
  near(c.element.currentTime, at + 20); near(w.server.positionAt() / 1000, at + 20);
});

for (const off of [-5000, -1000, 5000]) scene(`done, and only the answer was lost: not twice, though the server's clock is ${off} ms from where it was`, { songs: LIST }, async w => {
  const c = await w.client(); w.step = 50;
  await c.play(LIST); await w.run(5000);
  w.clock = off; w.lag = 100; w.net.deaf = true; c.do('next').catch(() => {}); await w.run(400);
  assert.equal(w.server.current.trackId, 'two');
  w.drop(); w.net.deaf = false; w.net.sockets = true; await w.run(10_000);
  assert.equal(w.server.current.trackId, 'two'); assert.equal(c.api.player().state, 'playing');
});

for (const lag of [0, 100, 600]) for (const loads of [false, true]) for (const first of ['previous', 'album']) for (const last of ['previous', 'album']) {
  scene(`${first}, a place, ${last} at once: the song begins at its start (${lag} ms each way${loads ? ', it still loads' : ''})`, { songs: LIST }, async w => {
    const c = await w.client(), ask = what => (what === 'album' ? c.play(LIST) : c.do('previous')).catch(() => {}); w.step = 50;
    await c.play(LIST); await w.run(5000);
    w.lag = lag; w.hold = loads;
    ask(first); await w.run(400); c.do('seek', 80).catch(() => {}); if (loads) c.element.dispatchEvent(new Event('waiting')); ask(last);
    await w.run(2 * lag + 300);
    w.hold = false; if (loads) { if (!c.element.readyState) c.element.arrive(); c.element.dispatchEvent(new Event('playing')); }
    await w.run(10_000);
    assert.ok(c.element.currentTime < 13, `it is at ${c.element.currentTime}`);
    near(w.server.positionAt() / 1000, c.element.currentTime);
    assert.equal(c.api.player().state, 'playing');
  });
}

for (const lag of [0, 100, 600, 2000]) for (const wait of [0, 400]) for (const last of ['previous', 'album', 'nothing']) {
  scene(`it still loads, a place, ${last} ${wait} ms later: from ${last === 'nothing' ? 'that place' : 'its start'} (${lag} ms each way)`, { songs: LIST }, async w => {
    const c = await w.client(); w.step = 50;
    await c.play(['three']); await w.run(3000);
    w.lag = lag; w.hold = true; c.play(LIST).catch(() => {}); await w.run(2 * lag + 300);
    c.do('seek', 80).catch(() => {}); if (wait) await w.run(wait);
    if (last === 'album') c.play(LIST).catch(() => {}); else if (last === 'previous') c.do('previous').catch(() => {});
    await w.run(2 * lag + 300);
    w.hold = false; if (!c.element.readyState) c.element.arrive();
    await w.run(10_000);
    const from = last === 'nothing' ? 80 : 0;
    assert.ok(c.element.currentTime >= from + 9 && c.element.currentTime < from + 11 + lag / 500, `it is at ${c.element.currentTime}`);
    assert.ok(Math.abs(w.server.positionAt() / 1000 - c.element.currentTime) <= 1 + lag / 1000, `the server is at ${w.server.positionAt()}`);
  });
}

scene('paused here during a loss it stays paused; paused on the phone during a loss it is paused here', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone();
  await c.play(LIST); await w.run(10_000);
  w.drop(); await c.do('pause'); w.net.sockets = true; await w.run(5000);
  assert.deepEqual([c.api.player().state, w.server.playing], ['paused', false]);
  await c.do('resume'); await w.run(3000);
  w.drop(); w.phone(); await phone({ action: 'pause' }); w.net.sockets = true; await w.run(5000);
  assert.deepEqual([c.api.player().state, w.server.playing], ['paused', false]);
});

for (const connect of [true, false]) {
  scene(`a next song that could not be loaded ahead is loaded anew at its turn (${connect ? '' : 'no '}Connect)`, { songs: LIST, connect }, async w => {
    const c = await w.client();
    await c.play(LIST);
    w.broken = id => (id === 'two' ? 2 : 0);
    await w.run(99_000);
    w.broken = () => 0; // the network is back
    await w.run(5000);
    assert.deepEqual([c.api.player().trackId, c.api.player().state, c.notices], ['two', 'playing', []]);
  });

  scene(`a network that was away for a moment is not a song that cannot play (${connect ? '' : 'no '}Connect)`, { songs: LIST, connect }, async w => {
    const c = await w.client();
    await c.play(LIST); await w.run(20_000);
    c.element.fail(2); c.element.fail(2); await settle(40); // the server answers again when it is asked
    assert.deepEqual([c.api.player().trackId, c.api.player().state, c.notices], ['one', 'playing', []]);
    near(c.element.currentTime, 20);
  });
}

scene('a song that cannot play is tried again through the session: one play, one start, no chase', { songs: ['one'] }, async w => {
  const c = await w.client();
  w.broken = () => 4;
  await c.play(['one']); await settle(40);
  assert.deepEqual([c.api.player().state, w.server.playing], ['error', false]);
  w.broken = () => 0;
  const before = w.sent.length;
  await c.do('resume'); await settle(80);
  assert.deepEqual(said(w).slice(before), ['play', 'playing', 'loaded']);
  assert.deepEqual([c.api.player().state, w.server.playing], ['playing', true]);
});

for (const order of ['default', 'repeat-playlist']) {
  scene(`five songs in a row that cannot play stop it (${order})`, { songs: Array.from({ length: 20 }, (_, i) => `s${i}`) }, async w => {
    const c = await w.client();
    await c.do('setOrder', order);
    w.broken = () => 4;
    await c.play(Array.from({ length: 20 }, (_, i) => `s${i}`)); await settle(400);
    assert.equal(said(w).filter(e => e === 'failed').length, 5);
    assert.deepEqual([c.api.player().state, c.api.player().trackId, w.server.playing], ['error', 's5', false]);
    assert.match(c.notices.at(-1), /连续 5 首/);
  });
}

scene('after the server was gone a seek moves the place it goes on from', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone();
  await c.play(LIST); await w.run(20_000);
  w.net.down = true; w.broken = () => 2;
  c.element.fail(2); await settle(40);
  assert.deepEqual([c.api.player().state, w.server.playing], ['error', false]);
  w.net.down = false; w.broken = () => 0;
  await phone({ action: 'seek', positionMs: 70_000 });
  near(c.api.player().position, 70);
  await c.do('resume'); await w.run(1000);
  assert.equal(c.api.player().state, 'playing'); near(c.element.currentTime, 71);
});

for (const [how, lose] of Object.entries({
  'the connection is gone': w => w.drop(),
  'the connection is dead, and nobody knows': w => { w.net.dead = true; },
})) for (const elsewhere of ['', 'there', 'gone']) {
  scene(`play was pressed, and the server was gone (${how}${elsewhere && `; a phone played and paused meanwhile, and is ${elsewhere}`}): nothing sounds by itself later`, { songs: LIST }, async w => {
    const c = await w.client(), me = c.api.devices().find(d => d.self).id;
    await c.play(LIST); await w.run(20_000); await c.do('pause'); await w.run(1000);
    lose(w); w.net.down = true; w.broken = () => 2;
    await c.do('resume'); c.element.fail(2); await settle(40);
    assert.equal(c.api.player().state, 'error'); assert.match(c.api.player().error, /停在这里/);
    await w.run(60_000);
    const phone = w.phone();
    if (elsewhere) { await phone({ action: 'transfer', to: 'a-phone-of-the-user', play: true }); await w.run(30_000); await phone({ action: 'pause' }); if (elsewhere === 'gone') w.server.leave('a-phone-of-the-user'); }
    const place = w.server.positionMs;
    w.net.dead = w.net.down = false; w.net.sockets = true; w.broken = () => 0; await w.run(60_000);
    assert.deepEqual([w.server.playing, c.element.paused], [false, true]);
    const active = elsewhere === 'gone' ? null : elsewhere ? 'a-phone-of-the-user' : me;
    assert.equal(w.server.activeDevice, active); assert.equal(w.server.positionMs, place); // (where the phone left it)
    await c.do('resume'); await w.run(2000); // (pressed again, it plays)
    assert.deepEqual([c.api.player().state, w.server.playing, w.server.activeDevice], ['playing', true, active ?? me]);
  });
}

for (let wait = 1000; wait <= 4500; wait += 250) scene(`it stops here ${wait} ms after the network is back, when the server may be told of the play just now: it stays stopped`, { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(LIST); await w.run(20_000); await c.do('pause'); await w.run(1000);
  w.lag = 500; w.step = 50; w.drop(); w.net.down = true; w.broken = () => 2;
  c.api.resume().catch(() => {}); await settle(); w.net.sockets = true;
  await w.run(wait); c.element.fail(2); await settle(40);
  assert.equal(c.api.player().state, 'error');
  w.net.down = false; w.broken = () => 0; await w.run(20_000);
  assert.deepEqual([c.api.player().state, c.element.paused, w.server.playing], ['error', true, false]);
});

const quiet = (w, c) => assert.deepEqual([w.server.playing, c.audio.every(a => a.paused || a.ended || !a.getAttribute('src'))], [false, true], `${c.api.player().trackId} ${c.api.player().state}`);
const pick = (c, what) => (what === 'next' ? c.api.next() : c.api.play({ context: { kind: 'album', id: 'y', label: 'y', trackIds: ['three', 'two'] } }));
const goneHere = async (w, c) => { w.net.down = true; w.broken = () => 2; c.element.fail(2); await settle(40); assert.equal(c.api.player().state, 'error'); };

for (const what of ['next', 'an album']) for (const how of ['was not heard', 'was done unheard']) for (const away of [700, 2500, 6000]) scene(`${what} was pressed and ${how}, then it stopped here; back after ${away} ms: nothing sounds by itself, and the person is told`, { songs: LIST }, async w => {
  const c = await w.client(); w.step = 50;
  await c.play(LIST); await w.run(5000); w.lag = 40;
  w.net[how === 'was not heard' ? 'dead' : 'deaf'] = true;
  const told = pick(c, what).then(() => null, err => err.message); await w.run(300);
  await goneHere(w, c); await w.run(100); w.drop();
  await w.run(away); w.net.down = w.net.dead = w.net.deaf = false; w.broken = () => 0; w.net.sockets = true; await w.run(20_000);
  quiet(w, c); assert.match(await told ?? '', /没有回应|正在重新连接/);
  assert.equal(c.api.player().trackId, w.server.current.trackId);
  await during(w, c.api.resume(), 2000); assert.equal(w.server.playing, true); // (pressed again, it plays)
});

for (const what of ['next', 'an album']) for (const how of ['paused', 'stopped here']) scene(`${what} was done unheard, and the server started again: with the old song ${how} the new one does not begin by itself`, { songs: LIST }, async w => {
  const c = await w.client(); w.step = 50;
  await c.play(LIST); await w.run(5000); w.lag = 300;
  if (how === 'paused') { await during(w, c.api.pause(), 2000); }
  w.net.deaf = true; const p = pick(c, what); p.catch(() => {}); await w.run(500);
  w.restart(); w.net.deaf = false; await w.run(100);
  if (how === 'stopped here') await goneHere(w, c);
  await w.run(400); w.net.down = false; w.broken = () => 0; w.net.sockets = true; await w.run(20_000);
  quiet(w, c); assert.notEqual(w.server.current.trackId, 'one');
});

for (const lag of [100, 300, 1000]) test(`the phone went to the next song while this page was away; play pressed here, and it stops here while the server is told (${lag} ms one way): silent`, async () => {
  let hit = 0;
  for (const leaves of [false, true]) for (let wait = 1000; wait <= 2200 + 6 * lag; wait += lag / 2) {
    const w = world({ songs: LIST });
    try {
      const c = await w.client(); w.step = 50;
      await c.play(LIST); await w.run(5000); await c.do('pause'); await w.run(1000);
      w.lag = lag; w.drop(); const phone = w.phone(); await phone({ action: 'next' }); await phone({ action: 'pause' }); if (leaves) w.server.leave('a-phone-of-the-user');
      c.api.resume().catch(() => {}); await settle(); w.net.sockets = true;
      await w.run(wait); if (c.api.player().trackId !== 'one' || c.api.player().state === 'error') continue;
      hit++; await goneHere(w, c); w.net.down = false; w.broken = () => 0; await w.run(20_000);
      quiet(w, c);
      await during(w, c.api.resume(), 5000); assert.equal(w.server.playing, true, `${wait}`);
    } finally { w.end(); }
  }
  assert.ok(hit > 10, `${hit}`);
});

test('a song was done unheard, it stopped here, and the connection breaks again while the pause is told: silent', async () => {
  for (const what of ['next', 'an album']) for (let cut = 0; cut <= 1000; cut += 50) {
    const w = world({ songs: LIST });
    try {
      const c = await w.client(); w.step = 50;
      await c.play(LIST); await w.run(5000); w.lag = 100; w.net.deaf = true; pick(c, what).catch(() => {}); await w.run(400);
      await goneHere(w, c); w.drop(); await w.run(500); w.net.down = w.net.deaf = false; w.broken = () => 0; w.net.sockets = true;
      await w.run(600 + cut); w.drop(); await w.run(300); w.net.sockets = true; await w.run(30_000);
      quiet(w, c);
    } finally { w.end(); }
  }
});

for (const what of ['next', 'an album']) scene(`${what} was sent twice, both answers were lost, then it stopped here: silent`, { songs: LIST }, async w => {
  const c = await w.client(); w.step = 50;
  await c.play(LIST); await w.run(5000); w.lag = 100; w.net.dead = true; pick(c, what).catch(() => {}); await w.run(300);
  w.drop(); w.net.dead = false; w.net.sockets = true; const n = w.sent.length;
  for (let i = 0; i < 100 && !w.sent.slice(n).some(m => ['next', 'playContext'].includes(m.action)); i++) await w.run(50);
  w.net.deaf = true; await w.run(300); assert.notEqual(w.server.current.trackId, 'one');
  w.drop(); await w.run(100); await goneHere(w, c); await w.run(2000);
  w.net.deaf = w.net.down = false; w.broken = () => 0; w.net.sockets = true; await w.run(30_000);
  quiet(w, c);
});

scene('paused, the same album is picked again, and a seek right behind it, on a very slow line: it plays as soon as the server says so', { songs: LIST }, async w => {
  const c = await w.client(); w.step = 50; const again = () => c.api.play({ context: { kind: 'album', id: 'y', label: 'y', trackIds: LIST } });
  await during(w, again(), 5000); await c.do('pause'); await w.run(1000); w.lag = 1900; await w.run(4000);
  const p = again(); await settle(); c.api.seek(50).catch(() => {});
  await w.run(4000); assert.deepEqual([c.api.player().trackId, c.element.paused, w.server.playing], ['one', false, true]);
  await during(w, p, 15_000); assert.deepEqual([c.element.paused, w.server.playing], [false, true]);
  assert.ok(w.server.positionAt() >= 50_000 && Math.abs(w.server.positionAt() / 1000 - c.api.player().position) <= 4, `${w.server.positionAt()}, ${c.api.player().position}`);
});

for (const lag of [700, 1600, 1750, 1900]) test(`while it plays, the same album is picked again, and a seek right behind it (${lag} ms one way): it goes on from there, here and on the server`, async () => {
  for (const between of [0, 100, 300, 600, 1000]) {
    const w = world({ songs: LIST });
    try {
      const c = await w.client(); w.step = 50; const again = () => c.api.play({ context: { kind: 'album', id: 'y', label: 'y', trackIds: LIST } });
      await during(w, again(), 5000); w.lag = lag; await w.run(4000);
      const p = again(); await settle(); await w.run(between); c.api.seek(50).catch(() => {});
      let last = 0, back = 0; for (let i = 0; i < 400; i++) { await w.run(50); const at = c.element.currentTime; if (last >= 49 && at < 40) back++; last = at; }
      await during(w, p); const here = c.api.player().position, there = w.server.positionAt() / 1000;
      assert.deepEqual([back, c.element.paused, w.server.playing], [0, false, true], `${between}`);
      assert.ok(here >= 50 && there >= 50 && Math.abs(here - there) <= 4, `${between}: ${here}, ${there}`);
    } finally { w.end(); }
  }
});

for (const last of [4000, 7000, 9000]) scene(`a dead connection: next, pause, a seek, and ${last} ms later next again: it plays (what waits for an answer holds up nothing)`, { songs: LIST }, async w => {
  const c = await w.client(); w.step = 50;
  await c.play(LIST); await w.run(5000); w.lag = 40; w.net.dead = true;
  c.api.next().catch(() => {}); await w.run(300); c.api.pause().catch(() => {}); await w.run(300); c.api.seek(50).catch(() => {});
  await w.run(last); c.api.next().catch(() => {}); await w.run(300);
  w.net.dead = false; await w.run(40_000);
  assert.deepEqual([c.element.paused, w.server.playing, c.api.player().trackId], [false, true, w.server.current.trackId]);
});

for (const lag of [100, 300, 1000, 1900]) for (const first of ['previous', 'the same album']) for (const last of ['next', 'an album', 'the same album']) scene(`${first}, a seek, and ${last} before the first answer (${lag} ms one way): the new song begins at its start`, { songs: LIST }, async w => {
  const c = await w.client(); w.step = 10; const same = () => c.api.play({ context: { kind: 'album', id: 'same', label: 'same', trackIds: LIST } });
  await during(w, same(), 5000); w.lag = lag; w.step = 50; await w.run(5000); w.step = 10;
  const step = Math.min(100, lag / 2), presses = [first === 'previous' ? c.api.previous() : same()]; await w.run(step);
  presses.push(c.api.seek(50)); await w.run(step); presses.push(last === 'the same album' ? same() : pick(c, last));
  await during(w, Promise.allSettled(presses)); w.step = 50; await w.run(3 * lag + 1000);
  const there = w.server.positionAt() / 1000, here = c.api.player().position;
  assert.equal(c.api.player().trackId, w.server.current.trackId); assert.equal(w.server.playing, true);
  assert.ok(there < 30 && Math.abs(there - here) <= 4, `${w.server.current.trackId}: ${there}, ${here}`);
});

scene('next, then play, both done unheard, and the server started again: the next song plays, also after longer than 3 s', { songs: LIST }, async w => {
  const c = await w.client(); w.step = 10;
  await c.play(LIST); await w.run(5000); w.lag = 40;
  w.drop(); await w.run(300); c.api.next().catch(() => {}); await w.run(50); c.api.resume().catch(() => {}); w.net.sockets = true;
  for (let i = 0; i < 100 && !(w.server.current.trackId === 'two' && w.server.playing); i++) await w.run(10); // (both are done; the answers are on their way)
  assert.equal(c.api.player().trackId, 'one');
  w.restart(); await w.run(4500); w.net.sockets = true; await w.run(20_000);
  assert.deepEqual([w.server.current.trackId, w.server.playing, c.api.player().trackId, c.element.paused], ['two', true, 'two', false]);
});

scene('play that waits behind a song that is queued, and then it stops here: nothing sounds by itself', { songs: LIST }, async w => {
  const c = await w.client(); w.step = 50;
  await c.play(LIST); await w.run(5000); await c.do('pause'); await w.run(1000); w.lag = 40;
  w.drop(); await w.run(200); c.api.queueAdd(['three']).catch(() => {}); await w.run(50); c.api.resume().catch(() => {}); await w.run(300);
  await goneHere(w, c); await w.run(1500); w.net.down = false; w.broken = () => 0; w.net.sockets = true; await w.run(20_000);
  quiet(w, c);
});

for (const lag of [300, 700]) for (const [what, before] of [['next', []], ['an album', []], ['previous', ['next']], ['next at the end', ['next', 'next']]]) scene(`a seek right behind ${what}, before its answer (${lag} ms one way): in the song it was pressed for, or nowhere`, { songs: LIST }, async w => {
  const c = await w.client(); w.step = 50;
  await c.play(LIST); await w.run(2000); for (const x of before) { await c.api[x](); await w.run(2000); }
  w.lag = lag; await w.run(2000); const was = c.api.player().trackId;
  const p = what === 'previous' ? c.api.previous() : pick(c, what === 'an album' ? what : 'next'); p.catch(() => {});
  await w.run(100); assert.equal(c.api.player().trackId, was);
  c.api.seek(50).catch(() => {}); await w.run(15_000);
  const at = w.server.positionAt() / 1000, song = w.server.current.trackId;
  assert.equal(c.api.player().trackId, song);
  if (song === was) assert.ok(at >= 49, `${song} at ${at}`); else assert.ok(at < 20, `${song} at ${at}`);
});

test('it stops here while the server is told, and the phone goes to the next song just then: that one is followed', async () => {
  let hit = 0;
  for (let wait = 2000; wait <= 3600; wait += 100) for (const gap of [100, 300, 500]) {
    const v = world({ songs: LIST });
    try {
      const c = await v.client();
      await c.play(LIST); await v.run(20_000); await c.do('pause'); await v.run(1000);
      const phone = v.phone(); v.lag = 500; v.step = 50; v.drop(); v.phone(); v.net.down = true; v.broken = () => 2;
      c.api.resume().catch(() => {}); await settle(); v.net.sockets = true;
      await v.run(wait - gap); await phone({ action: 'next' }); await v.run(gap);
      if (c.api.player().trackId === 'one' && c.api.player().state !== 'error') { c.element.fail(2); hit++; } await settle(40);
      v.net.down = false; v.broken = () => 0; await v.run(20_000);
      const p = c.api.player(), what = `${wait}, ${gap}`;
      assert.equal(p.trackId, v.server.current.trackId, what); assert.equal(p.state === 'playing' && !c.element.paused, v.server.playing, what);
    } finally { v.end(); }
  }
  assert.ok(hit > 10, `${hit}`);
});

for (const [how, over] of Object.entries({
  'then its data ended': async (w, c) => { w.net.down = true; w.broken = () => 2; c.element.fail(2); await settle(40); assert.equal(c.api.player().state, 'error'); await w.run(600_000); },
  'then it was over, long ago': async w => { await w.run(200_000); },
})) scene(`another song was asked for, the answer was lost, and the old one went on; ${how}: nothing sounds by itself later`, { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(LIST); await w.run(20_000);
  w.net.deaf = true; const p = c.api.next(); p.catch(() => {}); await w.run(1000);
  w.drop(); await over(w, c);
  w.net.deaf = w.net.down = false; w.net.sockets = true; w.broken = () => 0; await w.run(60_000);
  assert.deepEqual([w.server.current.trackId, w.server.playing, c.element.paused || c.element.ended || !c.element.getAttribute('src')], ['two', false, true]);
});

for (const paused of [true, false]) scene(`a seek in the old song is not told to the one that was asked for before${paused ? ', nor when it was paused first' : ''}`, { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(LIST); await w.run(20_000);
  w.net.deaf = true; const p = c.api.next(); p.catch(() => {}); await w.run(500); w.drop();
  if (paused) await c.do('pause');
  c.api.seek(50).catch(() => {}); await settle(); await w.run(500);
  w.net.deaf = false; w.net.sockets = true; await w.run(5000);
  assert.deepEqual([w.server.current.trackId, c.api.player().trackId, w.server.playing], ['two', 'two', !paused]);
  assert.ok(w.server.positionAt() < 10_000, `at ${w.server.positionAt()}`); near(c.api.player().position, w.server.positionAt() / 1000);
});

scene('a song added since the library was read plays; the one before does not sound on under it', { songs: ['one'], later: ['new'] }, async w => {
  const c = await w.client(), phone = w.phone();
  await c.play(['one']); await w.run(10_000);
  await phone({ action: 'playContext', context: { kind: 'album', id: 'y', label: 'y' }, ids: ['new'] });
  await settle(40);
  assert.deepEqual([c.api.player().trackId, c.api.player().state, c.element.song], ['new', 'playing', 'new']);
  await w.run(60_000);
  assert.deepEqual(w.plays, ['new']);
});

scene('a tab another one replaced takes playback back when play is pressed in it', { songs: LIST }, async w => {
  const a = await w.client();
  await a.play(LIST); await w.run(8000);
  const b = await w.client(); await w.run(2000);
  await b.do('pause');
  await a.do('resume'); await w.run(3000);
  assert.deepEqual([a.api.player().state, w.server.playing], ['playing', true]);
  near(a.element.currentTime, w.server.positionAt() / 1000);
});

scene('a server that does not arrange albums is sent the order', { songs: LIST, can: [] }, async w => {
  const c = await w.client();
  await c.play(LIST);
  await c.do('setOrder', 'shuffle-albums');
  await c.play(LIST, { trackId: 'two', index: 1 });
  const [mode, start] = [w.sent.find(m => m.action === 'mode'), w.sent.filter(m => m.action === 'playContext').at(-1)];
  assert.deepEqual([[...mode.order].sort(), mode.order[0]], [[...LIST].sort(), 'one']);
  assert.deepEqual([[...start.order].sort(), start.order[0], start.startIndex], [[...LIST].sort(), 'two', undefined]);
  assert.equal(c.api.player().state, 'playing');
});

scene('one that does is not', { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(LIST); await c.do('setOrder', 'shuffle-albums'); await c.play(LIST, { trackId: 'two', index: 1 });
  assert.ok(w.sent.every(m => m.order === undefined));
  assert.equal(w.sent.filter(m => m.action === 'playContext').at(-1).startIndex, 1);
});

scene('the order a page\'s shuffle button sets is kept without Connect (T11)', { songs: LIST, connect: false }, async w => {
  await (await w.client()).play(LIST, { shuffle: true });
  assert.equal((await w.client()).api.player().order, 'shuffle-tracks');
});

scene('paused while it waited for data: the server is not asked again and again', { songs: LIST, connect: false }, async w => {
  const c = await w.client();
  await c.play(LIST); await w.run(5000);
  c.element.dispatchEvent(new Event('waiting')); await w.run(1000, { stuck: true });
  await c.do('pause'); c.element.dispatchEvent(new Event('pause'));
  const asked = () => w.calls.filter(x => x.method === 'ping').length, before = asked();
  await w.run(60_000, { stuck: true });
  assert.equal(asked(), before);
});

scene('play pressed while the connection is away, before the song was loaded: it plays when it is back, and nothing chases', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone();
  await phone({ action: 'playContext', context: { kind: 'album', id: 'x', label: 'x' }, ids: LIST }); await phone({ action: 'pause' });
  w.hold = true; // no data yet
  await phone({ action: 'transfer', to: c.api.devices().find(d => d.self).id });
  w.drop(); w.hold = false; for (const a of c.audio) if (a.src && !a.readyState) a.ready();
  await c.do('resume'); w.net.sockets = true; await w.run(5000);
  const before = w.sent.length; await settle(200);
  assert.equal(w.sent.length, before);
  assert.deepEqual([c.api.player().state, w.server.playing], ['playing', true]);
});

scene('a song that ended on a connection that was dead already: the next one plays when it is back', { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(LIST); await w.run(95_000);
  w.net.dead = true; await w.run(6000); // what is said now is lost
  assert.ok(c.element.ended);
  w.drop(); w.net.dead = false; w.net.sockets = true; await w.run(5000);
  assert.deepEqual([c.api.player().trackId, c.api.player().state, w.server.playing], ['two', 'playing', true]);
});

scene('a song that ends on a connection nobody knows to be dead: it is found out, and the next song plays', { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(LIST); await w.run(95_000);
  w.net.dead = true; await w.run(6000);
  assert.ok(c.element.ended); assert.ok(w.stuck());
  w.net.dead = false; await w.run(14_000); // (nothing is pressed, and the network says nothing)
  assert.deepEqual([c.api.player().trackId, c.api.player().state, w.server.current.trackId, w.server.playing], ['two', 'playing', 'two', true]);
  assert.deepEqual([w.plays, c.notices], [['one'], []]);
});

scene('a song that cannot play is said so once, also as an answer to this device', { songs: LIST }, async w => {
  const c = await w.client();
  w.broken = id => (id === 'one' ? 4 : 0);
  await c.play(LIST); await w.run(10_000);
  assert.equal(c.api.player().trackId, 'two');
  assert.equal(c.notices.filter(n => /无法播放/.test(n.message ?? n)).length, 1, JSON.stringify(c.notices));
});

scene('the server restarts while a song plays: the music goes on, without a gap', { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(LIST); await w.run(20_000);
  const place = c.element.currentTime; let stops = 0;
  const pause = c.element.pause; c.element.pause = function () { stops++; return pause.call(this); };
  w.restart(); await w.run(6000);
  assert.deepEqual([w.server.activeDevice, w.server.playing, c.element.paused], [null, false, false]);
  w.net.sockets = true; await w.run(10_000);
  near(c.element.currentTime, place + 16, 'the place'); assert.equal(stops, 0);
  assert.deepEqual([c.api.player().trackId, c.api.player().state, w.server.playing, c.api.devices().find(d => d.self).active], ['one', 'playing', true, true]);
  await w.run(80_000);
  assert.deepEqual([c.api.player().trackId, w.server.current.trackId, w.plays], ['two', 'two', ['one']]); // counted once
});

scene('the server restarts, and the network is slow: no jump when the music goes on', { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(LIST); await w.run(20_000);
  w.lag = 1200; await w.run(4000); const place = c.element.currentTime;
  w.restart(); w.net.sockets = true; await w.run(10_000);
  assert.equal(w.server.playing, true); assert.equal(c.element.currentTime, place + 10);
});

scene('a long loss while the phone queues a song: the music goes on, and the queued song is next', { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(LIST); await w.run(10_000);
  w.drop(); await w.run(15_000);
  const phone = w.phone(); await phone({ action: 'add', ids: ['three'] });
  w.net.sockets = true; await w.run(20_000); // (it tries again after 31 s)
  assert.deepEqual([c.api.player().trackId, c.api.player().state, w.server.playing], ['one', 'playing', true]); near(c.element.currentTime, 45, 'the place');
  await w.run(60_000);
  assert.equal(c.api.player().trackId, 'three');
});

scene('paused on the phone while this browser could not hear it: it is silent when it is back, and play works', { songs: LIST }, async w => {
  const pauses = {
    'on a connection that is dead, before anybody noticed': async phone => { w.net.dead = true; await phone({ action: 'pause' }); await w.run(5000); w.drop(); w.net.dead = false; await w.run(15_000); },
    'after a restart, the phone back first': async () => { w.restart(); await w.run(3000); await w.phone()({ action: 'pause' }); },
    'just after the grace period': async phone => { w.drop(); await w.run(11_000); w.phone(); await phone({ action: 'pause' }); },
  };
  const c = await w.client(), phone = w.phone();
  for (const [when, pause] of Object.entries(pauses)) {
    await c.play(LIST); await w.run(10_000);
    await pause(phone);
    w.net.sockets = true; await w.run(31_000);
    assert.deepEqual([c.api.player().state, c.element.paused, w.server.playing], ['paused', true, false], when);
    await c.do('resume'); await w.run(2000);
    assert.deepEqual([c.api.player().state, c.element.paused, w.server.playing], ['playing', false, true], when);
  }
});

scene('stopped after the current song, and the answer lost with the connection: paused, and play works', { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(['one']); await w.run(95_000);
  const answers = w.server.message.bind(w.server); w.server.message = (id, m) => { const out = answers(id, m); return m.event === 'ended' ? [] : out; };
  await w.run(6000); delete w.server.message;
  assert.ok(c.element.ended); assert.equal(w.server.playing, false);
  w.drop(); await w.run(12_000); w.net.sockets = true; await w.run(31_000);
  assert.deepEqual([c.api.player().state, w.server.playing], ['paused', false]);
  await c.do('resume'); await w.run(2000);
  assert.deepEqual([c.api.player().state, c.element.paused, w.server.playing], ['playing', false, true]);
});

scene('the songs are over; the server restarts, or the connection was away: play begins the last one again', { songs: LIST }, async w => {
  const c = await w.client();
  const away = {
    'a restart': async () => { w.restart(); await w.run(5000); },
    'a loss of 3 s': async () => { w.drop(); await w.run(3000); },
    'a loss of 15 s': async () => { w.drop(); await w.run(15_000); },
  };
  for (const [what, gone] of Object.entries(away)) {
    await c.play(['one']); await w.run(110_000);
    assert.deepEqual([c.element.ended, c.api.player().state, w.server.playing], [true, 'paused', false], what);
    await gone(); w.net.sockets = true; await w.run(31_000);
    assert.deepEqual([c.api.player().state, w.server.playing, w.server.positionMs], ['paused', false, 0], what);
    await c.do('resume'); await w.run(3000);
    assert.deepEqual([c.api.player().state, c.element.paused, w.server.playing], ['playing', false, true], what); near(c.element.currentTime, 3, what);
  }
});

scene('paused here while the server restarts: its place is kept', { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(LIST); await w.run(20_000);
  w.restart(); await w.run(40_000); await c.do('pause'); const place = c.element.currentTime;
  w.net.sockets = true; await w.run(31_000);
  assert.deepEqual([c.api.player().state, w.server.playing], ['paused', false]); near(c.element.currentTime, place, 'the place'); near(w.server.positionMs / 1000, place, "the server's place");
});

scene('pause, play and a seek on a connection that is dead already work here, and the server hears of them when it is back', { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(LIST); await w.run(10_000);
  const back = async () => { w.net.dead = false; await w.run(35_000); };
  w.net.dead = true; await c.do('pause');
  assert.deepEqual([c.element.paused, c.api.player().state, c.notices], [true, 'paused', []]);
  await back(); assert.deepEqual([c.element.paused, w.server.playing, w.server.activeDevice !== null], [true, false, true]);
  const place = c.element.currentTime; near(w.server.positionMs / 1000, place, "the server's place");
  w.net.dead = true; await c.do('resume'); await w.run(1000);
  assert.deepEqual([c.element.paused, c.api.player().state], [false, 'playing']);
  await back(); assert.deepEqual([c.element.paused, w.server.playing], [false, true]);
  w.net.dead = true; await c.do('seek', 5); near(c.element.currentTime, 5, 'sought to');
  const at = c.element.currentTime; await back();
  near(c.element.currentTime, at + 35, 'played on'); near(w.server.positionAt() / 1000, at + 35, "the server's place");
  assert.deepEqual(c.notices, []);
});

scene('play pressed here while the server was away stands: over a pause it never heard of, and with the song the phone chose', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone(), stops = [], pause = c.element.pause;
  await c.play(LIST); await w.run(10_000);
  for (const wait of [3000, 15_000]) { // back in the grace period, and after it
    w.drop(); w.phone(); await phone({ action: 'pause' }); await w.run(wait);
    await c.do('pause'); await w.run(1000); await c.do('resume');
    const at = c.element.currentTime; c.element.pause = function () { stops.push(wait); return pause.call(this); };
    w.net.sockets = true; await w.run(33_000);
    assert.deepEqual([c.element.paused, c.api.player().state, w.server.playing, stops], [false, 'playing', true, []], `${wait}`);
    near(c.element.currentTime, at + 33, 'the place'); near(w.server.positionAt() / 1000, at + 33, "the server's place");
    c.element.pause = pause;
    await c.do('seek', 10);
  }
  await c.do('pause'); w.drop(); await w.run(11_000); w.phone(); await phone({ action: 'next' });
  await c.do('resume'); await w.run(1000); assert.equal(c.api.player().trackId, 'one');
  w.net.sockets = true; await w.run(33_000);
  assert.deepEqual([c.api.player().trackId, c.api.player().state, w.server.playing, w.server.current.trackId], ['two', 'playing', true, 'two']);
  assert.ok(c.audio.some(a => !a.paused && a.src));
});

scene('play pressed here while the server was away: what is heard here goes on, also when the phone has the song paused, or had it last', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone(), stops = [], pause = c.element.pause;
  for (const gone of [false, true]) {
    await c.play(LIST); await w.run(10_000); await c.do('pause');
    w.drop(); await w.run(11_000); w.phone(); await phone({ action: 'play' }); await w.run(5000); await phone({ action: 'pause' });
    if (gone) { w.server.leave('a-phone-of-the-user'); assert.equal(w.server.activeDevice, null); }
    await c.do('resume'); await w.run(1000);
    const at = c.element.currentTime; c.element.pause = function () { stops.push(gone); return pause.call(this); };
    w.net.sockets = true; await w.run(33_000);
    assert.deepEqual([c.element.paused, c.api.player().state, w.server.playing, stops], [false, 'playing', true, []], `${gone}`);
    near(c.element.currentTime, at + 33, 'the place'); near(w.server.positionAt() / 1000, at + 33, "the server's place");
    c.element.pause = pause;
  }
  assert.deepEqual(c.notices, []);
});

scene('what is pressed while the server is only just hearing of it comes first, on a slow network, too', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone();
  const alone = async () => { // the music goes on here, and the server has just welcomed this browser
    await c.play(LIST); await c.do('transfer', c.api.devices().find(d => d.self).id); await w.run(10_000); await c.do('pause');
    w.drop(); await w.run(11_000); w.phone(); await phone({ action: 'play' }); await phone({ action: 'pause' });
    await c.do('resume'); await w.run(1000);
    w.lag = 800; w.net.sockets = true; const n = w.sent.length;
    for (let i = 0; i < 200 && !w.sent.slice(n).some(m => m.action === 'seek'); i++) await w.run(250);
    assert.ok(w.sent.slice(n).some(m => m.action === 'seek'));
  };
  const press = async p => { let done = false; p.finally(() => { done = true; }); for (let i = 0; i < 40 && !done; i++) await w.run(250); await p; await w.run(8000); w.lag = 0; await w.run(2000); };
  for (const later of [0, 500, 1000, 1500, 2000, 2500]) {
    await alone(); await w.run(later); await press(c.api.pause());
    assert.deepEqual([c.element.paused, c.api.player().state, w.server.playing], [true, 'paused', false], `paused ${later} ms later`);
    await alone(); await w.run(later); await press(c.api.seek(50)); assert.ok(c.element.currentTime > 50 && c.element.currentTime < 75, `sought ${later} ms later: ${c.element.currentTime}`);
    assert.equal(w.server.playing, true); near(w.server.positionAt() / 1000, c.element.currentTime, "the server's place");
    await alone(); await w.run(later); await press(c.api.next());
    assert.deepEqual([c.api.player().trackId, c.api.player().state, w.server.playing, w.server.current.trackId], ['two', 'playing', true, 'two'], `next ${later} ms later`);
    assert.ok(c.audio.some(a => !a.paused && a.src && a.currentTime < 20), `heard here ${later} ms later`);
  }
  assert.deepEqual(c.notices, []);
});

/** The time goes on while this is done; then until everything has arrived. */
const during = async (w, p, after = 0) => { let done = false; p.then(() => { done = true; }, () => { done = true; }); for (let i = 0; i < 1200 && !done; i++) await w.run(250); const r = await p; await w.run(after); return r; };
const online = async (w, c) => { await w.run(250); while (!c.api.devices()[0].connected) await w.run(250); await w.run(1000); };
const untilSaid = async (w, what) => { const n = w.sent.length; for (let i = 0; i < 200 && !w.sent.slice(n).some(what); i++) await w.run(50); assert.ok(w.sent.slice(n).some(what)); };

scene('the phone queues a song in the moment this browser is back: play and pause pressed during the loss stand', { songs: LIST }, async w => {
  const c = await w.client();
  for (const [was, press] of [['pause', 'resume'], ['resume', 'pause']]) for (const away of [2000, 15_000]) for (const wait of [0, 100, 250, 500]) {
    w.lag = 0; await c.play(LIST); await w.run(5000); await c.do(was);
    w.lag = 200; w.drop(); await w.run(500); await during(w, c.api[press]());
    if (press === 'resume') w.net.sockets = true; else { await w.run(away); w.net.sockets = true; }
    await untilSaid(w, m => m.type === 'hello'); await w.run(wait); const phone = w.phone(); await phone({ action: 'add', ids: ['three'] });
    await w.run(20_000);
    const plays = press === 'resume', what = `${press}, ${away}, ${wait}`;
    assert.deepEqual([!c.element.paused, c.api.player().state, w.server.playing], [plays, plays ? 'playing' : 'paused', plays], what);
    near(w.server.positionAt() / 1000, c.element.currentTime, `the server's place: ${what}`);
  }
  assert.deepEqual(c.notices, []);
});

scene('several presses on a connection that is dead already: the last one counts', { songs: LIST }, async w => {
  const c = await w.client(), all = (...ps) => Promise.all(ps);
  for (const gap of [250, 1000, 2900, 3500, 9000]) {
    const two = async (a, b) => { await c.play(LIST); await w.run(10_000); w.net.dead = true; const p = a(); await w.run(gap); await during(w, all(p, b())); await w.run(4000); };
    const back = async () => { w.net.dead = false; await w.run(40_000); };
    await two(() => c.api.seek(10), () => c.api.seek(50)); assert.ok(c.element.currentTime > 49, `sought twice, ${gap}: ${c.element.currentTime}`);
    await back(); assert.equal(c.element.paused, false); near(w.server.positionAt() / 1000, c.element.currentTime, `the server's place, ${gap}`);
    await two(() => c.api.pause(), () => c.api.resume()); assert.equal(c.element.paused, false, `pause, play, ${gap}`);
    await back(); assert.deepEqual([c.element.paused, w.server.playing], [false, true]);
    await c.do('pause'); w.net.dead = true; const p = c.api.resume(); await w.run(gap); await during(w, all(p, c.api.pause())); await w.run(4000);
    assert.equal(c.element.paused, true, `play, pause, ${gap}`);
    await back(); assert.deepEqual([c.element.paused, w.server.playing], [true, false]);
  }
  assert.deepEqual(c.notices, []);
});

scene('two presses while the server is told that it plays here: in their order, and here', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone(), self = c.api.devices().find(d => d.self).id;
  for (const [a, b] of [['next', 'pause'], ['pause', 'resume']]) for (const at of [0, 250, 500, 750, 1000]) for (const gap of [0, 250]) {
    w.lag = 0; await c.play(LIST); await c.do('transfer', self); await w.run(10_000); await c.do('pause');
    w.drop(); await w.run(11_000); w.phone(); await phone({ action: 'play' }); await phone({ action: 'pause' });
    await c.do('resume'); w.lag = 200; w.net.sockets = true; await untilSaid(w, m => m.type === 'hello');
    await w.run(at + 400); const p = c.api[a](); await w.run(gap); await during(w, Promise.all([p, c.api[b]()]), 5000);
    const what = `${a}, ${b}, ${at}, ${gap}`;
    assert.deepEqual([w.server.playing, w.server.activeDevice === self, !c.element.paused || c.audio.some(x => !x.paused)], [b === 'resume', true, b === 'resume'], what);
    assert.equal(c.api.player().trackId, a === 'next' ? 'two' : 'one', what);
  }
  assert.deepEqual(c.notices, []);
});

scene('the song ends here while the server is told that it plays here: the next one follows', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone();
  for (const before of [0.5, 1.5, 2.5, 3.5]) {
    w.lag = 0; await c.play(LIST); await c.do('transfer', c.api.devices().find(d => d.self).id); await c.do('seek', 100 - 1 - before); await c.do('pause');
    w.drop(); await w.run(11_000); w.phone(); await phone({ action: 'play' }); await phone({ action: 'pause' });
    w.lag = 1000; await during(w, c.api.resume()); w.net.sockets = true; await w.run(30_000);
    assert.deepEqual([c.api.player().trackId, c.api.player().state, w.server.current.trackId, w.server.playing], ['two', 'playing', 'two', true], `${before}`);
    assert.ok(c.audio.some(a => !a.paused && a.src));
  }
});

scene('nothing plays anywhere, and the connection is dead: play and an album are done on the new one; next says that it was not', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone(), album = (...ids) => c.api.play({ context: { kind: 'album', id: ids[0], label: ids[0], trackIds: ids } });
  const idle = async () => { w.net.dead = false; w.drop(); w.net.sockets = true; await online(w, c); w.phone(); await during(w, album(...LIST), 5000); await phone({ action: 'transfer', to: 'a-phone-of-the-user' }); await phone({ action: 'pause' }); w.server.leave('a-phone-of-the-user'); await w.run(1000); await c.do('setStopAfterCurrent', true); await c.do('setStopAfterCurrent', false); assert.equal(w.server.activeDevice, null); w.net.dead = true; };
  for (const press of [() => c.api.resume(), () => c.api.play({ context: { kind: 'album', id: 'y', label: 'y', trackIds: ['two', 'three'] } })]) {
    await idle(); const p = press(); await w.run(5000); w.net.dead = false; await during(w, p, 3000);
    assert.deepEqual([c.api.player().state, w.server.playing, c.audio.some(a => !a.paused && a.src)], ['playing', true, true]);
  }
  assert.deepEqual([c.api.player().trackId, c.notices], ['two', []]);
  await idle(); await assert.rejects(during(w, c.api.next()), /重新连接/); // (still dead)
  await idle(); const p = c.api.next(); await w.run(5000); w.net.dead = false; await during(w, p, 3000); assert.equal(w.server.current.trackId, 'two');
  await idle(); const twice = [c.api.next(), c.api.next()]; await w.run(5000); w.net.dead = false; await during(w, Promise.all(twice), 3000); assert.equal(w.server.current.trackId, 'three');
});

scene('no answer, and what is sent once more: nothing twice, no later press undone', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone(), ID = 'a-phone-of-the-user', album = (...ids) => c.api.play({ context: { kind: 'album', id: ids[0], label: ids[0], trackIds: ids } });
  const start = async plays => { w.net.deaf = w.net.dead = false; w.drop(); w.net.sockets = true; await online(w, c); w.phone(); await during(w, album(...LIST), 3000); await phone({ action: 'transfer', to: ID, play: plays }); await w.run(1000); };
  const back = async (...ps) => { w.net.deaf = w.net.dead = false; await during(w, Promise.allSettled(ps), 8000); };
  // two albums, on a dead connection: the last one
  for (const gap of [250, 1000, 5000, 9000]) {
    await start(false); w.server.leave(ID); w.net.dead = true; const a = album('one'), b = (await w.run(gap), album('two', 'three')); await w.run(500); await back(a, b);
    assert.deepEqual([w.server.current?.trackId, w.server.playing], ['two', true], `albums, ${gap}`);
  }
  // play, and again, as an impatient person does
  for (const gap of [1000, 3000, 9000]) {
    await start(false); await phone({ action: 'transfer', to: c.api.devices().find(d => d.self).id, play: false }); await phone({ action: 'transfer', to: ID, play: false });
    await w.run(1000); w.net.dead = true; const a = c.api.resume(); await w.run(gap); const b = c.api.resume(); await w.run(500); await back(a, b); assert.equal(w.server.playing, true, `play twice, ${gap}`);
  }
  // the phone starts something else meanwhile
  await start(true); w.net.dead = true; const a = album('three'); await w.run(5000); await phone({ action: 'playContext', context: { kind: 'album', id: 'p', label: 'p' }, ids: ['two'] }); await back(a);
  assert.equal(w.server.current.trackId, 'two');
  // paused here, without an answer; then a song is picked, and only the answers are lost
  for (const pick of [() => album('three'), () => c.api.next().catch(() => {})]) {
    await start(false); await phone({ action: 'transfer', to: c.api.devices().find(d => d.self).id, play: true }); await w.run(1000); w.net.deaf = true;
    const a = c.api.pause(); await w.run(4000); const b = pick(); await w.run(1000); w.drop(); w.net.sockets = true; await back(a, b);
    assert.deepEqual([w.server.playing, c.element.paused, c.api.player().trackId === w.server.current.trackId], [true, false, true], 'paused, then a song');
  }
  // the server did it, only the answer is lost
  await start(true); w.net.deaf = true; const p = c.api.pause(); await w.run(4000); assert.equal(w.server.playing, false); await phone({ action: 'play' }); await w.run(1000); await back(p); assert.equal(w.server.playing, true, 'the phone played again');
  await start(true); w.net.deaf = true; const q = c.api.next(); await w.run(5000); await back(q); assert.equal(w.server.current.trackId, 'two');
  await start(true); w.net.deaf = true; const n = w.server.play.n, r = album('three'); await w.run(5000); await back(r); assert.deepEqual([w.server.current.trackId, w.server.play.n], ['three', n + 1]);
});

scene('no answer: what was pressed is done when the connection is back, however quick it is', { songs: LIST }, async w => {
  w.step = 5; const c = await w.client(), album = () => c.api.play({ context: { kind: 'album', id: 'y', label: 'y', trackIds: ['three', 'one'] } });
  const queued = () => w.server.queue.manual.length, playing = () => [w.server.current.trackId, w.server.playing, c.api.player().trackId, c.element.paused];
  const start = async lag => { w.lag = 0; w.net.dead = false; w.drop(); w.net.sockets = true; await online(w, c); await during(w, c.play(LIST), 3000); await w.run(1000); w.lag = lag; w.net.dead = true; };
  const back = async (...ps) => { await w.run(2000); w.net.dead = false; await during(w, Promise.all(ps), 12_000); await w.run(1500); };
  for (const lag of [1, 5, 10, 30, 150]) for (const phase of [0, 17, 35]) {
    const at = `${lag}, ${phase}`, wait = () => w.run(phase);
    await start(lag); await wait(); await back(c.api.next()); assert.deepEqual(playing(), ['two', true, 'two', false], `next, ${at}`);
    await start(lag); await wait(); await back(album()); assert.deepEqual(playing(), ['three', true, 'three', false], `album, ${at}`);
    await start(lag); await wait(); const a = c.api.next(); await w.run(300); await back(a, c.api.pause()); assert.deepEqual(playing(), ['two', false, 'two', true], `next, pause, ${at}`);
    await start(lag); await wait(); const b = c.api.pause(); await w.run(300); await back(b, album()); assert.deepEqual(playing(), ['three', true, 'three', false], `pause, album, ${at}`);
    await start(lag); await wait(); const d = album(); await w.run(300); await back(d, c.api.seek(50)); assert.deepEqual(playing(), ['three', true, 'three', false], `album, seek, ${at}`); assert.ok(c.element.currentTime < 20, `${c.element.currentTime}, ${at}`);
    await start(lag); await wait(); const e = c.api.next(); await w.run(300); c.element.pause(); c.element.dispatchEvent(new Event('pause')); await back(e); assert.deepEqual(playing(), ['two', false, 'two', true], `next, paused by the headset, ${at}`);
  }
  for (const lag of [1, 5, 10, 30, 150]) { await start(lag); const n = queued(); await back(c.api.queueAdd(['three'])); assert.equal(queued(), n + 1, `add, ${lag}`); }
  assert.deepEqual(c.notices, []);
});

scene('a song asked for on a dead connection, for longer: the phone keeps what it did meanwhile', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone();
  const start = async (net, list = LIST) => { w.net.deaf = w.net.dead = false; w.drop(); w.net.sockets = true; await online(w, c); w.phone(); await during(w, c.play(list), 3000); await w.run(1000); w.net[net] = true; const p = c.api.next(); await assert.rejects(during(w, p, 30_000), /重新连接/); };
  const back = async () => { w.net.deaf = w.net.dead = false; await online(w, c); await w.run(5000); return [w.server.current.trackId, w.server.playing, c.audio.some(a => !a.paused)]; };
  await start('dead'); assert.deepEqual(await back(), ['one', true, true], 'nobody did anything');
  await start('dead'); await phone({ action: 'pause' }); assert.deepEqual(await back(), ['one', false, false], 'paused on the phone');
  await start('dead'); await phone({ action: 'playContext', context: { kind: 'album', id: 'p', label: 'p' }, ids: ['three'] }); await phone({ action: 'pause' }); assert.deepEqual(await back(), ['three', false, false], "the phone's own album, paused");
  await start('deaf'); assert.deepEqual(await back(), ['two', true, true], 'done, and unheard');
  await start('deaf', ['three']); assert.deepEqual((await back()).slice(1), [false, false], 'the end of the list, unheard');
  // sent again, done, and that answer is lost, too: the session was stored at the new song
  w.net.deaf = false; await online(w, c); await during(w, c.play(LIST), 3000); await w.run(1000); w.lag = 200; const q = c.api.play({ context: { kind: 'album', id: 'y', label: 'y', trackIds: ['three', 'one'] } }).catch(() => {});
  w.drop(); await w.run(250); w.net.sockets = true; for (let i = 0; i < 60 && w.server.current.trackId !== 'three'; i++) await w.run(50); w.restart(); await w.run(1500); w.net.sockets = true; await during(w, q, 8000); w.lag = 0;
  assert.deepEqual(await back(), ['three', true, true], 'done, and unheard the second time');
  // paused here, `next` on a dead connection until the session stopped: the old song does not begin
  w.net.deaf = w.net.dead = false; await online(w, c); await during(w, c.play(LIST), 3000); await c.do('pause'); await w.run(1000); w.net.dead = true; const p = c.api.next(); await w.run(9000); w.net.dead = false; await during(w, p.catch(() => {}), 20_000); await w.run(3000);
  assert.equal(w.server.playing, w.server.current.trackId === 'two');
});

scene('a command without an answer does not take the player back from the other tab', { songs: LIST }, async w => {
  const a = await w.client(); await a.play(LIST); await w.run(1000); w.net.deaf = true; const p = a.api.next().catch(err => err); await w.run(1000); w.net.deaf = false;
  const b = await w.client(); await w.run(20_000); await p;
  assert.deepEqual([a.audio.some(x => !x.paused), b.api.devices().find(d => d.self)?.connected], [false, true]); assert.equal(a.notices.filter(n => /另一个标签页/.test(n.message ?? n)).length, 1);
  await b.play(['three']); await w.run(1000); assert.deepEqual([w.server.current.trackId, b.element.paused], ['three', false]);
});

scene('play, and at once a place in the song: it is gone to, also while the song is still loading', { songs: LIST }, async w => {
  const c = await w.client();
  for (const lag of [0, 200, 1000]) for (const gap of [0, 250, 500]) {
    w.lag = 0; await c.play(LIST); await w.run(1000); await c.do('seek', 40); await c.do('pause'); await w.run(1000);
    w.lag = lag; const a = c.api.resume(); await w.run(gap); await during(w, Promise.all([a, c.api.seek(5)]), 6000);
    assert.ok(c.element.currentTime < 20, `${lag}, ${gap}: ${c.element.currentTime}`); near(w.server.positionAt() / 1000, c.element.currentTime, `the server's place, ${lag}, ${gap}`);
  }
});

scene('next and then pause, pressed during a short loss: paused at the next song', { songs: LIST }, async w => {
  w.step = 10; const c = await w.client();
  for (const gap of [100, 200, 300, 500, 700]) for (const away of [20, 330, 1010]) for (const lag of [0, 40]) {
    w.lag = 0; await c.play(LIST); await w.run(1000); w.lag = lag; w.drop(); await w.run(100);
    const a = c.api.next(); await w.run(gap); const b = c.api.pause(); await w.run(away); w.net.sockets = true; const [next] = await during(w, Promise.allSettled([a, b]), 5000);
    if (next.status === 'rejected') continue; // (away for more than 3 s: said)
    assert.deepEqual([c.api.player().trackId, c.api.player().state, w.server.playing, c.audio.some(x => !x.paused)], ['two', 'paused', false, false], `${gap}, ${away}, ${lag}`);
  }
});

scene('the song ends just when this browser is back and tells what was pressed: once', { songs: LIST }, async w => {
  w.step = 50; const c = await w.client();
  for (const what of ['stop', 'last', 'one']) for (const lag of [40, 100, 300]) for (let rest = 0; rest <= 3000; rest += 150) {
    w.lag = 0; await c.play(what === 'last' ? ['three'] : LIST); await c.api.setStopAfterCurrent(what === 'stop'); await c.do('setOrder', what === 'one' ? 'repeat-track' : 'default'); await w.run(500); await c.do('pause');
    w.lag = lag; w.drop(); await w.run(1000); await c.do('resume'); await c.do('seek', 100 - 0.05 * 20 - rest / 1000); while (100 - c.element.currentTime > rest / 1000 + 0.001) await w.run(50);
    const n = w.server.play.n; w.net.sockets = true; await w.run(lag * 8 + 3000);
    const at = `${what}, ${lag}, ${rest}`;
    if (what === 'one') assert.deepEqual([w.server.play.n - n, w.server.playing, c.element.paused], [1, true, false], at);
    else { assert.deepEqual([w.server.playing, c.api.player().state, c.audio.some(a => !a.paused)], [false, 'paused', false], at); await during(w, c.api.resume(), 3000); assert.deepEqual([w.server.playing, c.audio.some(a => !a.paused)], [true, true], `${at}: play again`); }
  }
});

scene('pause after the song ended during a loss: the next one waits', { songs: LIST }, async w => {
  const c = await w.client();
  for (const away of [1000, 20_000]) {
    await c.play(LIST); await w.run(1000); await c.do('seek', 98); w.drop(); await w.run(4000); await c.do('pause'); await w.run(away); w.net.sockets = true; await w.run(40_000);
    assert.deepEqual([c.api.player().trackId, c.api.player().state, w.server.playing, c.audio.some(a => !a.paused)], ['two', 'paused', false, false], `${away}`);
  }
});

scene('only a seek here during a loss, and a pause on the phone: paused, at the place sought', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone();
  for (const away of [2000, 15_000]) {
    await c.play(LIST); await w.run(5000); w.drop(); await w.run(500); await c.do('seek', 50); w.phone(); await phone({ action: 'pause' }); await w.run(away); w.net.sockets = true; await w.run(35_000);
    assert.deepEqual([c.api.player().state, w.server.playing, c.audio.some(a => !a.paused)], ['paused', false, false], `${away}`);
    assert.ok(w.server.positionAt() > 49_000, `${away}: ${w.server.positionAt()}`);
    await c.do('resume');
  }
});

scene('a slow connection is not a dead one: it is kept, and what is pressed is done', { songs: LIST }, async w => {
  const c = await w.client();
  for (const lag of [1750, 2500, 4000, 6000, 9000]) {
    w.lag = 0; await c.play(LIST); await w.run(5000); w.lag = lag; const hellos = () => w.sent.filter(m => m.type === 'hello').length, n = hellos();
    await during(w, c.api.pause()); assert.equal(c.element.paused, true, `paused after 3 s, ${lag}`); await w.run(60_000); assert.deepEqual([c.element.paused, w.server.playing], [true, false], `paused, ${lag}`);
    await during(w, c.api.resume()); assert.equal(c.element.paused, false); await w.run(20_000); assert.deepEqual([c.element.paused, w.server.playing], [false, true], `plays, ${lag}`);
    await during(w, c.api.seek(20)); await w.run(20_000); assert.ok(c.element.currentTime > 38 && c.element.currentTime < 50, `sought, ${lag}: ${c.element.currentTime}`);
    assert.ok(hellos() - n <= (lag < 5000 ? 0 : 2), `${hellos() - n} new connections, ${lag}`);
  }
  assert.deepEqual(c.notices, []);
});

scene('a phone that keeps sending does not silence what was started here', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone(), pause = c.element.pause; let stops = 0;
  await c.play(LIST); await w.run(5000); await c.do('pause'); w.drop(); await w.run(11_000); w.phone(); await phone({ action: 'play' }); await phone({ action: 'pause' });
  await c.do('resume'); c.element.pause = function () { stops++; return pause.call(this); };
  w.lag = 200; w.net.sockets = true; for (let i = 0; i < 60; i++) { await w.run(250); await phone({ action: 'stopAfterCurrent', on: i % 2 === 0 }); }
  await w.run(5000); assert.deepEqual([stops, c.element.paused, w.server.playing], [0, false, true]);
});

scene('whatever is pressed here last stands, however the connection is meanwhile (random)', { songs: LIST }, async w => {
  const c = await w.client(), seeds = Number(process.env.SEEDS) || 60, from = Number(process.env.SEED) || 1; w.step = Number(process.env.STEP) || 250;
  for (let seed = from; seed < from + seeds; seed++) {
    let x = seed * 2654435761 >>> 0; const r = n => { x ^= x << 13; x >>>= 0; x ^= x >>> 17; x ^= x << 5; x >>>= 0; return x % n; };
    w.lag = 0; w.drop(); w.net.sockets = true; await online(w, c); await c.play(LIST); await c.do('setOrder', 'repeat-playlist'); await w.run(1000); await c.do('seek', 5); const did = [], waiting = [], presses = [], nobody = w.nobody;
    const pressed = (plays, p, orNot = false) => { const it = { plays, orNot, done: true }; presses.push(it); waiting.push(p.catch(() => { it.done = false; })); }; // (refused, and said: done or not)
    const phone = w.phone(); w.lag = [0, 40, 200, 700, 1900][r(5)]; did.push(`lag ${w.lag}`);
    for (let i = 0; i < 7; i++) {
      const what = ['pause', 'play', 'seek', 'pause', 'play', 'drop', 'back', 'dead', 'alive', 'add', 'restart', 'next', 'album'][r(13)]; did.push(what);
      if (what === 'pause') pressed(false, c.api.pause());
      if (what === 'play') pressed(true, c.api.resume());
      if (what === 'next') pressed(true, c.api.next(), true); // (with no active device it moves the session and leaves it paused)
      if (what === 'album') pressed(true, c.api.play({ context: { kind: 'album', id: `${did.length}`, label: 'y', trackIds: ['three', 'one', 'two'] } }));
      if (what === 'seek') waiting.push(c.api.seek(5 + r(10)));
      if (what === 'drop') w.drop();
      if (what === 'back') w.net.sockets = true;
      if (what === 'dead') w.net.dead = true;
      if (what === 'alive') w.net.dead = false;
      if (what === 'restart') { await w.run(2 * w.lag + 250); w.restart(); w.phone(); }
      if (what === 'add') { w.phone(); await phone({ action: 'stopAfterCurrent', on: false }); }
      const t = [0, 50, 200, 600, 2000, 4000][r(6)]; did.push(t); await settle(1); await w.run(t); // (no press comes in the very moment of a loss)
    }
    w.net.dead = false; w.net.sockets = true; await during(w, Promise.all(waiting), 35_000);
    for (let i = 0; i < 400 && !c.api.devices()[0].connected; i++) await w.run(250); // (it may be waiting to try again)
    await w.run(10_000);
    const ends = presses.reduce((can, p) => (p.done && !(p.orNot && w.nobody > nobody) ? [p.plays] : [...can, p.plays]), [true]), plays = w.server.playing, what = `seed ${seed}: ${did.join(' ')}`;
    assert.deepEqual([!c.element.paused, c.api.player().state, w.server.playing], [plays, plays ? 'playing' : 'paused', plays], what); assert.ok(ends.includes(plays), `${what}: ${plays}`);
    assert.ok(w.stuck() || Math.abs(w.server.positionAt() / 1000 - c.api.player().position) <= 2.5, `${what}: ${w.server.positionAt() / 1000}, ${c.api.player().position}`);
  }
  w.step = 250; assert.deepEqual(c.notices, []);
});

scene('play pressed here while the server was away, but the phone plays by then: silent here', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone();
  await c.play(LIST); await w.run(10_000); await c.do('pause');
  w.drop(); await w.run(11_000); w.phone(); await phone({ action: 'play' });
  await c.do('resume'); await w.run(1000);
  w.net.sockets = true; await w.run(33_000);
  assert.ok(c.audio.every(a => !a.src || a.paused)); assert.deepEqual([w.server.playing, w.server.activeDevice], [true, 'a-phone-of-the-user']);
  await phone({ action: 'pause' }); await w.run(1000);
  assert.deepEqual([w.server.playing, c.api.player().state], [false, 'paused']);
});

scene('a long loss while the phone plays: this browser is silent when it is back', { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(LIST); await w.run(10_000);
  w.drop(); await w.run(15_000);
  const phone = w.phone(); await phone({ action: 'play' });
  w.net.sockets = true; await w.run(20_000);
  assert.ok(c.audio.every(a => !a.src || a.paused)); assert.deepEqual([w.server.playing, w.server.activeDevice], [true, 'a-phone-of-the-user']);
});

scene('paused here during a loss while the phone queues a song: it stays paused', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone();
  await c.play(LIST); await w.run(10_000);
  w.drop(); w.phone(); await c.do('pause'); await phone({ action: 'add', ids: ['three'] });
  w.net.sockets = true; await w.run(4000);
  assert.deepEqual([c.api.player().state, w.server.playing, w.server.queue.manual.length], ['paused', false, 1]);
});

scene('a song that waited for data does not jump ahead by as much when the phone queues a song', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone();
  await c.play(LIST); await w.run(10_000);
  c.element.dispatchEvent(new Event('waiting')); await w.run(4000, { stuck: true });
  c.element.dispatchEvent(new Event('playing')); await w.run(1000);
  const at = c.element.currentTime;
  await phone({ action: 'add', ids: ['three'] }); await settle(40);
  near(c.element.currentTime, at);
  // short waits add up
  for (let i = 0; i < 8; i++) { c.element.dispatchEvent(new Event('waiting')); await w.run(250, { stuck: true }); c.element.dispatchEvent(new Event('playing')); await w.run(250); }
  const then = c.element.currentTime;
  await phone({ action: 'add', ids: ['two'] }); await settle(40);
  near(c.element.currentTime, then);
});

scene('the phone queues a song while this device waits for data: it goes on where it is', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone();
  await c.play(LIST); await w.run(10_000);
  c.element.dispatchEvent(new Event('waiting')); await w.run(4000, { stuck: true });
  await phone({ action: 'add', ids: ['three'] }); await settle(40);
  near(c.element.currentTime, 10);
  // but a place that was asked for is gone to
  await phone({ action: 'seek', positionMs: 0 }); await settle(40);
  near(c.element.currentTime, 0);
});

scene('a place that is asked for in the very moment this device said where it is, is gone to', { songs: LIST }, async w => {
  const c = await w.client(), phone = w.phone();
  await c.play(LIST); await w.run(10_000);
  await c.do('pause'); await c.do('resume'); await phone({ action: 'seek', positionMs: 50_000 }); await settle(40);
  near(c.element.currentTime, 50);
  // two reports on their way at once, on a slow connection: neither answer pulls it back
  w.lag = 1500; await c.element.pause(); c.element.dispatchEvent(new Event('pause')); await w.run(250);
  c.element.play(); c.element.dispatchEvent(new Event('play')); await w.run(12_000);
  near(c.element.currentTime, 62);
});

scene('what this device said on a connection that was dead is forgotten: the place the phone asked for is gone to', { songs: LIST }, async w => {
  const c = await w.client(); let phone = w.phone();
  await c.play(LIST); await w.run(3000);
  w.net.dead = true; await c.element.pause(); c.element.dispatchEvent(new Event('pause')); // (says where it is, and nobody hears it)
  const at = Math.round(c.element.currentTime * 1000); await w.run(250);
  c.element.play(); c.element.dispatchEvent(new Event('play')); await w.run(6000);
  w.drop(); phone = w.phone(); await phone({ action: 'seek', positionMs: at }); w.net.dead = false; w.net.sockets = true;
  await w.run(4000);
  near(c.element.currentTime, w.server.positionAt() / 1000);
});

scene('on a connection that is slow, what this device says itself does not pull it back', { songs: LIST }, async w => {
  const c = await w.client();
  await c.play(LIST); await w.run(10_000);
  w.lag = 1000; const before = w.sent.length;
  c.element.dispatchEvent(new Event('waiting')); await w.run(3000, { stuck: true });
  c.element.dispatchEvent(new Event('playing')); await w.run(15_000);
  near(c.element.currentTime, 25);
  assert.equal(w.sent.slice(before).filter(m => m.event === 'position').length, 1);
  await w.run(40_000); near(c.element.currentTime, 65); // nor what it says every 30 s
});

scene('a network that goes away again and again is still no song that cannot play', { songs: LIST }, async w => {
  const c = await w.client(), blip = async () => { c.element.fail(2); c.element.fail(2); await settle(40); };
  await c.play(LIST); await w.run(10_000);
  await blip(); await w.run(5000); await blip(); await w.run(60_000); await blip(); await c.do('seek', 10); await w.run(20_000); await blip();
  assert.deepEqual([c.api.player().trackId, c.api.player().state, c.notices], ['one', 'playing', []]);
  // but one that fails there every time is
  w.broken = id => (id === 'one' ? 2 : 0); c.element.fail(2); await settle(80);
  assert.equal(c.api.player().trackId, 'two');
});

scene('a new song paused before it was asked for: it begins where it was', { songs: ['one'], later: ['new'] }, async w => {
  const c = await w.client(), phone = w.phone();
  await phone({ action: 'playContext', context: { kind: 'album', id: 'y', label: 'y' }, ids: ['new'], positionMs: 60_000 });
  let go; w.wait = new Promise(r => { go = r; });
  await phone({ action: 'transfer', to: c.api.devices().find(d => d.self).id });
  await phone({ action: 'pause' }); go(); await settle(40);
  await c.do('resume'); await w.run(1000);
  assert.equal(c.api.player().state, 'playing'); near(c.element.currentTime, 61);
});

scene('one song that cannot play, on repeat: it stops, and nobody is told that it plays', { songs: ['one'] }, async w => {
  const c = await w.client();
  await c.do('setOrder', 'repeat-playlist'); w.broken = () => 4;
  await c.play(['one']); await settle(200);
  assert.deepEqual([c.api.player().state, w.server.playing, said(w).filter(e => e === 'failed').length], ['error', false, 5]);
});
