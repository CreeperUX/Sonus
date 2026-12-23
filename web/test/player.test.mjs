// The real two-element player, with the browser's media events, timer, clock and Connect socket under test control: failing
// and trying again, what was heard and who counts it, likes.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createSubsonicClient } from '../src/api/subsonic.js';
import { readCover, retryCover } from '../src/api/mirror.js';

const server = 'https://music.invalid/base';
const context = { trackIds: ['one', 'two'] };
const flush = () => new Promise(resolve => setImmediate(resolve));
const flag = url => new URL(url).searchParams.get('sonusMirror');

class Media extends EventTarget {
  sources = [];
  currentSrc = 'https://bucket.invalid/object?X-Amz-Signature=secret';
  getAttribute() { return this.url; }
  removeAttribute() { this.url = null; }
  set src(url) { this.sources.push(url); this.url = url; this.load(); }
  load() { this.currentTime = 0; this.readyState = 0; this.paused = true; this.error = null; }
  canPlayType() { return 'probably'; }
  play() { this.paused = false; return Promise.resolve(); }
  pause() { this.paused = true; }
  metadata() { this.readyState = 1; this.duration = 100; this.seekable = { length: 1, end: () => 100 }; this.dispatchEvent(new Event('loadedmetadata')); }
  fail(code = 4) { this.error = { code, message: this.currentSrc }; this.dispatchEvent(new Event('error')); }
}

async function client(t, { connect = false, legacy = false } = {}) {
  const audio = [], images = [], calls = [], messages = [], events = [];
  const net = { down: false, clock: 0, answer: {}, timers: [] }; // the server cannot be reached; the page's clock; what a method answers; what waits
  let tick, socket;
  const globals = {
    location: new URL(legacy ? 'https://third-party.invalid/' : server), window: new EventTarget(), addEventListener() {},
    document: { baseURI: server },
    Audio: class extends Media { constructor() { super(); audio.push(this); } },
    Image: class extends Media { constructor() { super(); images.push(this); } },
    performance: { now: () => net.clock },
    setInterval(fn, ms) { if (ms === 250) tick = fn; },
    setTimeout(fn) { net.timers.push(fn); }, // (nothing runs by itself: the test queue is not saved)
    WebSocket: class {
      static OPEN = 1;
      readyState = 1;
      constructor() { socket = this; }
      send(data) { messages.push(JSON.parse(data)); }
      receive(data) { this.onmessage({ data: JSON.stringify(data) }); }
    },
    async fetch(input) {
      if (net.down) throw new TypeError('Failed to fetch');
      const url = new URL(input);
      const name = url.pathname.split('/').pop().split('.')[0];
      calls.push({ name, params: url.searchParams });
      const body = { status: 'ok' };
      if (name === 'getOpenSubsonicExtensions' && !legacy) body.openSubsonicExtensions = [
        { name: 'sonusRenditions' }, ...(connect ? [{ name: 'sonusConnect', versions: [2] }] : []),
      ];
      if (name === 'search3') body.searchResult3 = { song: context.trackIds.map(id => ({ id, albumId: id, coverArt: `art-${id}`, suffix: 'mp3', duration: 100 })) };
      return { ok: true, json: async () => ({ 'subsonic-response': { ...body, ...await net.answer[name]?.(url.searchParams) } }) };
    },
  };
  const realNow = Date.now, began = Date.now();
  Date.now = () => began + net.clock; // (time goes by only when a test says so)
  t.after(() => { Date.now = realNow; });
  for (const [key, value] of Object.entries(globals)) {
    const old = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { value, configurable: true });
    t.after(() => old ? Object.defineProperty(globalThis, key, old) : delete globalThis[key]);
  }
  const auth = legacy ? { token: 'token', salt: 'salt' } : { apiKey: 'key +&' };
  const api = createSubsonicClient({ login: { server, user: 'user', ...auth } });
  api.subscribe(e => events.push(e));
  await api.connect(); await api.library();
  const scrobbles = () => calls.filter(c => c.name === 'scrobble').map(c => c.params.get('submission'));
  /** The element that plays sounds that long, looked at once. */
  const sound = s => { api.mediaElement().currentTime += s; net.clock += s * 1000; tick(); };
  return { api, audio, images, calls, scrobbles, tick, socket, messages, events, net, sound };
}

test('expired Range: only change the opt-in flag, keep position, tier, play count and next preload', async t => {
  const { api, audio: [a, b], scrobbles, tick, calls, sound } = await client(t);
  await api.play({ context });
  a.metadata();
  const start = new URL(a.url);
  assert.equal(a.crossOrigin, 'anonymous');
  assert.equal(start.pathname, '/base/rest/stream.view');
  assert.equal(start.searchParams.get('apiKey'), 'key +&');
  assert.equal(start.searchParams.get('sonusQuality'), 'lossless');
  assert.equal(flag(a.url), '1');
  a.currentTime = 10; sound(49);
  assert.deepEqual(scrobbles(), ['false']); // past half, but not half of it heard
  sound(2);
  assert.deepEqual(scrobbles(), ['false', 'true']);
  a.currentTime = 86.125; tick();
  assert.equal(flag(b.url), '1');
  a.fail();
  start.searchParams.set('sonusMirror', '0');
  assert.equal(a.url, start.href);
  assert.equal(api.player().position, 86.125);
  a.metadata(); await flush(); tick();
  assert.equal(a.currentTime, 86.125);
  assert.deepEqual(scrobbles(), ['false', 'true']);
  assert.ok(calls.every(c => !c.params.has('sonusMirror')));
  b.fail();
  assert.equal(api.player().state, 'playing');
  await api.next();
  assert.equal(api.mediaElement(), b);
  assert.deepEqual(b.sources.map(flag), ['1', '0']);
  assert.equal(api.player().trackId, 'two');
});

test('paused restore survives error before metadata; newer seek wins; old non-CORS servers keep token auth', async t => {
  const { api, audio: [a], scrobbles } = await client(t, { legacy: true });
  api.continueQueue({ ...context, current: 'one', position: 35 }, 'queue');
  a.fail();
  assert.equal(a.crossOrigin, undefined);
  assert.equal(new URL(a.url).searchParams.get('t'), 'token');
  assert.equal(api.player().position, 35);
  await api.seek(47); a.metadata();
  assert.equal(a.currentTime, 47);
  assert.ok(a.paused);
  assert.deepEqual(scrobbles(), []);
  a.fail(); await flush();
  assert.equal(api.player().state, 'error'); // paused: nothing is skipped
  assert.equal(api.player().trackId, 'one');
  assert.deepEqual(a.sources.map(flag), ['1', '0']);
});

test('Connect: rejection + error race, no false failure or second loaded; a failed preload is loaded anew at its turn', async t => {
  const { api, audio: [a, b], socket, messages } = await client(t, { connect: true });
  socket.onopen();
  const session = { rev: 1, queueRev: 0, current: { key: 'c0:one', trackId: 'one' }, next: 'two', playing: true,
    activeDevice: messages[0].deviceId, positionMs: 26000, at: 100, durationMs: 100000 };
  const reports = () => messages.filter(m => m.type === 'report');
  const play = Promise.withResolvers();
  a.play = () => { delete a.play; return play.promise; };
  socket.receive({ type: 'welcome', session, serverTime: 100 });
  a.fail(); play.reject(new Error(a.currentSrc));
  a.metadata(); await flush();
  assert.equal(api.player().state, 'playing');
  assert.ok(Math.abs(a.currentTime - 26) < 1);
  assert.deepEqual(reports().map(r => r.event), ['playing', 'loaded']);
  socket.receive({ type: 'session', session: { ...session, rev: 2 }, serverTime: 100 });
  b.fail(); b.fail();
  assert.deepEqual(reports().map(r => r.event), ['playing', 'loaded']);
  socket.receive({ type: 'session', session: { ...session, current: { key: 'c1:two', trackId: 'two' }, positionMs: 0, rev: 3 }, serverTime: 100 });
  assert.deepEqual(b.sources.map(flag), ['1', '0']);
  assert.equal(api.mediaElement(), a); // not the one that failed
  a.fail(); a.fail(); await flush();
  assert.deepEqual(reports().filter(r => r.event === 'failed').map(r => r.key), ['c1:two']);
  assert.doesNotMatch(JSON.stringify([messages, api.player()]), /secret|bucket\.invalid|apiKey/);
});

test('a Connect transfer during fallback cancels both the pending seek and late play failure', async t => {
  const { api, audio: [a], socket, messages } = await client(t, { connect: true });
  socket.onopen();
  const session = { rev: 1, queueRev: 0, current: { key: 'c0:one', trackId: 'one' }, playing: true,
    activeDevice: messages[0].deviceId, positionMs: 0, at: 100, durationMs: 100000 };
  socket.receive({ type: 'welcome', session, serverTime: 100 });
  a.metadata(); await flush();
  a.currentTime = 41;
  const retry = Promise.withResolvers();
  a.play = () => retry.promise;
  a.fail();
  assert.equal(flag(a.url), '0');
  socket.receive({ type: 'session', session: { ...session, activeDevice: 'elsewhere', rev: 2 }, serverTime: 100 });
  retry.reject(new Error(a.currentSrc)); a.metadata(); await flush();
  assert.equal(a.url, null);
  assert.ok(a.paused);
  assert.equal(a.currentTime, 0);
  assert.equal(api.player().remote.id, 'elsewhere');
  assert.deepEqual(messages.filter(m => m.type === 'report').map(m => m.event), ['playing', 'loaded']);
});

test('rejected play retries once without exposing the exception URL; autoplay policy is not a media failure', async t => {
  const { api, audio: [a] } = await client(t);
  a.play = async () => { throw new Error(a.currentSrc); };
  await api.play({ context }); await flush();
  assert.deepEqual([api.player().state, api.player().trackId], ['error', 'two']);
  assert.match(api.player().error, /后面没有歌曲了/);
  assert.doesNotMatch(api.player().error, /secret|bucket\.invalid/);
  a.play = async () => { throw new DOMException('blocked', 'NotAllowedError'); };
  await api.play({ context }); await flush();
  assert.equal(api.player().state, 'paused');
  assert.deepEqual(a.sources.map(flag), ['1', '0', '1', '0', '1']); // both songs, and the first again
});

test('kit and canvas covers retry the authenticated origin once, never a signed redirect', async t => {
  const { api, images } = await client(t);
  const src = api.artworkNow('one', 64);
  const url = new URL(src);
  assert.equal(url.pathname, '/base/rest/getCoverArt.view');
  assert.equal(url.searchParams.get('size'), '64');
  assert.equal(flag(src), '1');
  url.searchParams.set('sonusMirror', '0');
  const pending = readCover(src), img = images[0];
  assert.equal(img.crossOrigin, 'anonymous');
  img.onerror(); img.onload();
  assert.equal((await pending).url, url.href);
  let captured = 0;
  const target = new Media(); target.src = src; target.tagName = 'IMG';
  const error = { target, stopImmediatePropagation() { captured++; } };
  retryCover(error); retryCover(error);
  assert.equal(captured, 1);
  assert.deepEqual(target.sources, [src, url.href]);
});

test('nothing loaded: play starts with the songs queued by hand (rule P6)', async t => {
  const { api } = await client(t);
  await api.queueAdd(['two', 'one']);
  await api.resume(); await flush();
  assert.deepEqual([api.player().trackId, api.player().state], ['two', 'playing']);
  assert.deepEqual(api.queue().map(e => e.trackId), ['one']);
});

test('without Connect a song that cannot play is skipped, and the fifth in a row stops (rule T8)', async t => {
  const six = ['one', 'two', 'three', 'four', 'five', 'six'];
  const { api, audio: [a], net, events } = await client(t);
  net.answer.search3 = () => ({ searchResult3: { song: six.map(id => ({ id, title: id, albumId: id, suffix: 'mp3', duration: 100 })) } });
  await api.library();
  a.play = async () => { throw new Error('cannot'); };
  await api.play({ context: { trackIds: six } });
  for (let i = 0; i < 8; i++) await flush();
  assert.deepEqual([api.player().state, api.player().trackId], ['error', 'five']);
  assert.match(api.player().error, /“five”；连续 5 首都无法播放/);
  assert.deepEqual(events.filter(e => e.type === 'notice').map(e => e.message), ['one', 'two', 'three', 'four'].map(n => `无法播放“${n}”，已跳到下一首。`));
});

test('a server that cannot be reached is no song that cannot play (rule T9): it stays, and is tried again', async t => {
  const { api, audio: [a], net } = await client(t);
  await api.play({ context }); a.metadata(); await flush();
  a.currentTime = 40; net.clock = 40_000;
  await api.seek(41);
  net.down = true;
  a.fail(); a.fail(); await flush();
  assert.deepEqual([api.player().state, api.player().trackId, api.player().position], ['error', 'one', 41]);
  assert.match(api.player().error, /连不上服务器/);
  net.down = false;
  await api.resume(); a.metadata(); await flush();
  assert.deepEqual([api.player().state, api.player().trackId, a.currentTime], ['playing', 'one', 41]);
});

test('Connect: the server is told what was heard, play by play, and this client counts nothing itself', async t => {
  const { api, audio: [a, b], socket, messages, scrobbles, sound } = await client(t, { connect: true });
  socket.onopen();
  assert.deepEqual(messages[0].can, ['marks']);
  const session = { rev: 1, queueRev: 0, current: { key: 'c0:one', trackId: 'one' }, next: 'two', playing: true, play: 4,
    activeDevice: messages[0].deviceId, positionMs: 0, at: 100, durationMs: 100000 };
  const told = () => messages.filter(m => m.heard).map(m => [m.event, m.heard.play, m.heard.trackId, m.heard.ms]);
  socket.receive({ type: 'welcome', can: ['counts', 'startIndex'], session, serverTime: 100 });
  a.metadata(); await flush();
  socket.receive({ type: 'session', session: { ...session, rev: 1.5 }, serverTime: 100 }); // (the answer to `loaded`: the next song is loaded ahead)
  sound(30); assert.deepEqual(told(), []);
  sound(21); assert.deepEqual(told()[0], ['heard', 4, 'one', 51000]); // enough of it: said at once (the position that is due follows)
  a.currentTime = 99; a.ended = true; a.dispatchEvent(new Event('ended'));
  assert.equal(told().at(-1)[0], 'ended');
  a.ended = false;
  socket.receive({ type: 'session', session: { ...session, rev: 2, play: 5, current: { key: 'c1:two', trackId: 'two' }, next: null }, serverTime: 100 });
  b.metadata(); await flush();
  assert.equal(api.mediaElement(), b);
  sound(10);
  // playback goes to another device: what is left to say is said, and it is all in all
  socket.receive({ type: 'session', session: { ...session, rev: 3, play: 5, current: { key: 'c1:two', trackId: 'two' }, activeDevice: 'elsewhere' }, serverTime: 100 });
  assert.deepEqual(told().at(-1), ['heard', 5, 'two', 10000]);
  assert.equal(new Set(messages.filter(m => m.heard).map(m => m.heard.run)).size, 1);
  assert.deepEqual(scrobbles(), ['false', 'false']);
});

test('Connect: a server from before counts nothing: this client does, and reports nothing heard', async t => {
  const { audio: [a], socket, messages, scrobbles, sound } = await client(t, { connect: true });
  socket.onopen();
  assert.equal(messages.length, 1);
  socket.receive({ type: 'welcome', serverTime: 100, session: { rev: 1, queueRev: 0, current: { key: 'c0:one', trackId: 'one' }, playing: true,
    activeDevice: messages[0].deviceId, positionMs: 0, at: 100, durationMs: 100000 } });
  a.metadata(); await flush();
  sound(51);
  assert.deepEqual(scrobbles(), ['false', 'true']);
  assert.ok(messages.every(m => !m.heard));
});

test('Connect: without the server the song is paused, not failed; play pressed elsewhere tries it again (rule T9)', async t => {
  const { api, audio: [a], socket, messages, net } = await client(t, { connect: true });
  socket.onopen();
  const session = { rev: 1, queueRev: 0, current: { key: 'c0:one', trackId: 'one' }, playing: true, play: 1,
    activeDevice: messages[0].deviceId, positionMs: 30000, at: 100, durationMs: 100000 };
  socket.receive({ type: 'welcome', can: ['counts'], session, serverTime: 100 });
  a.metadata(); await flush();
  net.down = true;
  a.play = () => { delete a.play; return new Promise(() => {}); }; // (trying the server itself does not play either)
  a.fail(); a.fail(); await flush();
  net.down = false;
  const events = () => messages.filter(m => m.type === 'report').map(m => m.event);
  assert.deepEqual(events(), ['playing', 'loaded', 'paused']);
  assert.equal(api.player().state, 'error');
  const sources = a.sources.length;
  // a session that crossed with it is not somebody pressing play: it is said again, of that session
  socket.receive({ type: 'session', session: { ...session, rev: 2 }, serverTime: 100 });
  assert.equal(a.sources.length, sources);
  assert.deepEqual(events().slice(3), ['paused']);
  socket.receive({ type: 'session', session: { ...session, rev: 3, playing: false }, serverTime: 100 });
  assert.equal(api.player().state, 'error');
  socket.receive({ type: 'session', session: { ...session, rev: 4 }, serverTime: 100 });
  a.metadata(); await flush();
  assert.equal(a.sources.length, sources + 1);
  assert.equal(api.player().state, 'playing');
});

test('a like shows at once, and goes back when the server refuses it (rule L6)', async t => {
  const { api, net, calls, events } = await client(t);
  const liked = () => events.filter(e => e.type === 'tracks').map(e => e.tracks[0].liked);
  let answer; net.answer.star = () => new Promise(r => { answer = r; });
  const first = api.setLiked('one', true);
  assert.deepEqual(liked(), [true]);
  assert.deepEqual((await api.playlists())[0].trackIds, ['one']);
  // a change of mind while it is under way follows it
  await flush(); const second = api.setLiked('one', false); answer({});
  await first; await second;
  assert.deepEqual(calls.filter(c => /star/.test(c.name)).map(c => c.name), ['star', 'unstar']);
  assert.deepEqual(liked(), [true, false]);
  net.answer.star = () => ({ status: 'failed', error: { code: 50, message: 'no' } });
  await assert.rejects(api.setLiked('one', true));
  assert.deepEqual(liked(), [true, false, true, false]);
});

test('likes and plays from another device are asked for when the server says so (rule L1)', async t => {
  const { api, net, calls, events, socket } = await client(t, { connect: true });
  let song = [];
  net.answer.getSonusMarks = () => ({ sonusMarks: { next: '9.1', song } });
  socket.onopen();
  socket.receive({ type: 'welcome', can: ['marks'], session: { rev: 1, queueRev: 0, activeDevice: null, current: null }, serverTime: Date.now() });
  await flush();
  const asked = () => calls.filter(c => c.name === 'getSonusMarks').map(c => c.params.get('since'));
  assert.equal(asked().length, 1);
  assert.ok(Math.abs(Number(asked()[0]) - Date.now()) < 10_000); // from when the library was read
  song = [{ id: 'one', starred: '2026-12-23T10:00:00Z', playCount: 3, played: '2026-12-23T10:00:00Z' }, { id: 'unknown', starred: '2026-12-23T10:00:00Z' }];
  net.timers = [];
  socket.receive({ type: 'marks' });
  assert.equal(asked().length, 1); // not twice in two seconds
  net.timers.forEach(fn => fn()); await flush();
  assert.equal(asked()[1], '9.1');
  const [change] = events.filter(e => e.type === 'tracks');
  assert.deepEqual(change.tracks.map(x => [x.id, x.liked, x.playCount]), [['one', true, 3]]);
  assert.deepEqual((await api.playlists())[0].trackIds, ['one']);
});
