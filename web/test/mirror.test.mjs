// The real two-element player, with the browser's media events, timer and Connect socket under test control.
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
  fail() { this.error = { code: 2, message: this.currentSrc }; this.dispatchEvent(new Event('error')); }
}

async function client(t, { connect = false, legacy = false } = {}) {
  const audio = [], images = [], calls = [], messages = [];
  let tick, socket;
  const globals = {
    location: new URL(legacy ? 'https://third-party.invalid/' : server), window: new EventTarget(), addEventListener() {},
    document: { baseURI: server },
    Audio: class extends Media { constructor() { super(); audio.push(this); } },
    Image: class extends Media { constructor() { super(); images.push(this); } },
    setInterval(fn, ms) { if (ms === 250) tick = fn; },
    setTimeout() {}, // don't persist the test queue
    WebSocket: class {
      static OPEN = 1;
      readyState = 1;
      constructor() { socket = this; }
      send(data) { messages.push(JSON.parse(data)); }
      receive(data) { this.onmessage({ data: JSON.stringify(data) }); }
    },
    async fetch(input) {
      const url = new URL(input);
      const name = url.pathname.split('/').pop().split('.')[0];
      calls.push({ name, params: url.searchParams });
      const body = { status: 'ok' };
      if (name === 'getOpenSubsonicExtensions' && !legacy) body.openSubsonicExtensions = [
        { name: 'sonusRenditions' }, ...(connect ? [{ name: 'sonusConnect', versions: [2] }] : []),
      ];
      if (name === 'search3') body.searchResult3 = { song: context.trackIds.map(id => ({ id, albumId: id, coverArt: `art-${id}`, suffix: 'mp3', duration: 100 })) };
      return { ok: true, json: async () => ({ 'subsonic-response': body }) };
    },
  };
  for (const [key, value] of Object.entries(globals)) {
    const old = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { value, configurable: true });
    t.after(() => old ? Object.defineProperty(globalThis, key, old) : delete globalThis[key]);
  }
  const auth = legacy ? { token: 'token', salt: 'salt' } : { apiKey: 'key +&' };
  const api = createSubsonicClient({ login: { server, user: 'user', ...auth } });
  await api.connect(); await api.library();
  const scrobbles = () => calls.filter(c => c.name === 'scrobble').map(c => c.params.get('submission'));
  return { api, audio, images, calls, scrobbles, tick, socket, messages };
}

test('expired Range: only change the opt-in flag, keep position, tier, play count and next preload', async t => {
  const { api, audio: [a, b], scrobbles, tick, calls } = await client(t);
  await api.play({ context });
  a.metadata();
  const start = new URL(a.url);
  assert.equal(a.crossOrigin, 'anonymous');
  assert.equal(start.pathname, '/base/rest/stream.view');
  assert.equal(start.searchParams.get('apiKey'), 'key +&');
  assert.equal(start.searchParams.get('sonusQuality'), 'lossless');
  assert.equal(flag(a.url), '1');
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
  a.fail();
  assert.equal(api.player().state, 'error');
  assert.deepEqual(a.sources.map(flag), ['1', '0']);
});

test('Connect: rejection + error race, no false failure or second loaded; failed preload only reported on promotion', async t => {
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
  assert.deepEqual(reports().map(r => r.event), ['loaded', 'playing']);
  socket.receive({ type: 'session', session: { ...session, rev: 2 }, serverTime: 100 });
  b.fail(); b.fail();
  assert.deepEqual(reports().map(r => r.event), ['loaded', 'playing']);
  socket.receive({ type: 'session', session: { ...session, current: { key: 'c1:two', trackId: 'two' }, positionMs: 0, rev: 3 }, serverTime: 100 });
  assert.deepEqual(b.sources.map(flag), ['1', '0']);
  assert.deepEqual(reports().map(r => [r.key, r.event]), [['c0:one', 'loaded'], ['c0:one', 'playing'], ['c1:two', 'failed']]);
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
  assert.deepEqual(messages.filter(m => m.type === 'report').map(m => m.event), ['loaded', 'playing']);
});

test('rejected play retries once without exposing the exception URL; autoplay policy is not a media failure', async t => {
  const { api, audio: [a] } = await client(t);
  a.play = async () => { throw new Error(a.currentSrc); };
  await api.play({ context }); await flush();
  assert.equal(api.player().state, 'error');
  assert.doesNotMatch(api.player().error, /secret|bucket\.invalid/);
  a.play = async () => { throw new DOMException('blocked', 'NotAllowedError'); };
  await api.play({ context }); await flush();
  assert.equal(api.player().state, 'paused');
  assert.deepEqual(a.sources.map(flag), ['1', '0', '1']);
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
