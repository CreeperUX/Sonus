// The web client's real player (web/src/api/subsonic.js) against the protocol's reference server (tools/demo-server/
// connect-session.mjs), with <audio>, the network, the timers and the clock in the test's hands: what with-server.test.mjs
// runs in. Two things are as in a browser: messages and events arrive in later turns, and an element plays only what loaded.
import { ConnectSession } from '../../tools/demo-server/connect-session.mjs';
import { createSubsonicClient } from '../src/api/subsonic.js';

const ADDRESS = 'https://music.invalid/base', SECONDS = 100; // every song is this long
export const settle = async (turns = 12) => { for (let i = 0; i < turns; i++) await new Promise(r => setImmediate(r)); };

class Media extends EventTarget {
  sources = [];
  #waiting = [];
  constructor(world) { super(); this.world = world; }
  getAttribute() { return this.url ?? null; }
  removeAttribute() { this.url = null; }
  get src() { return this.url ?? ''; }
  set src(url) { this.sources.push(url); this.url = url; this.load(); queueMicrotask(() => { if (this.url === url) this.arrive(); }); }
  get song() { return this.url ? new URL(this.url).searchParams.get('id') : null; }
  load() { this.#answer(new DOMException('a new load', 'AbortError')); Object.assign(this, { currentTime: 0, readyState: 0, paused: true, error: null, ended: false }); }
  arrive() { if (this.world.hold) return; const code = this.world.broken(this.song); if (code) this.fail(code); else this.ready(); }
  ready() { Object.assign(this, { readyState: 4, duration: SECONDS, seekable: { length: 1, end: () => SECONDS } }); this.dispatchEvent(new Event('loadedmetadata')); this.#answer(); }
  fail(code = 4) { this.error = { code }; this.#answer(new DOMException('cannot', 'NotSupportedError')); this.dispatchEvent(new Event('error')); }
  canPlayType() { return 'probably'; }
  play() {
    if (this.error) return Promise.reject(new DOMException('cannot', 'NotSupportedError'));
    this.paused = false;
    if (this.ended) Object.assign(this, { ended: false, currentTime: 0 });
    return this.readyState ? Promise.resolve() : new Promise((yes, no) => this.#waiting.push([yes, no]));
  }
  pause() { this.paused = true; this.#answer(new DOMException('paused', 'AbortError')); }
  #answer(error) { for (const [yes, no] of this.#waiting.splice(0)) if (error) no(error); else yes(); }
}

/**
 * `songs`: the library; `later`: songs added after the clients read it; `can`: what the server says it can (default: all).
 * → { server, net: { down, sockets, dead }, broken(id) → an error code or 0, hold: no song's data comes, wait: what getSong waits
 *   for, lag: how long a message takes each way, clock: how far the server's clock is from the clients' (ms), sent, plays, calls, client(), run(ms), drop(),
 *   restart(), phone() }
 */
export function world({ songs, later = [], connect = true, can } = {}) {
  let now = 1_800_000_000_000;
  const all = [...songs, ...later], w = { step: 250, clock: 0, net: { down: false, sockets: true }, broken: () => 0, sent: [], nobody: 0, plays: [], calls: [], clients: [] };
  const about = id => (all.includes(id) ? { title: id, artist: 'a', album: 'al', albumId: `al-${id}`, durationMs: SECONDS * 1000, folder: '' } : null);
  const start = saved => { server = w.server = new ConnectSession({ now: () => now + w.clock, has: id => !!about(id), lookup: about, saved }); };
  let server; start(null);
  const sockets = new Map(), store = new Map();
  let timers = [], ticks = [], audio = [];
  const soon = fn => { if (w.lag) timers.push({ fn, at: now + w.lag }); else setImmediate(fn); };
  const deliver = out => {
    for (const o of out) {
      if (o.play) { w.plays.push(o.play.trackId); continue; }
      const s = sockets.get(o.to); if (!s || !o.msg || (s.deaf ||= (w.net.dead || w.net.deaf) && !!s.send)) continue;
      const msg = o.msg.type === 'welcome' && can ? { ...o.msg, can } : o.msg;
      soon(() => { if (s.readyState === 1) s.onmessage?.({ data: JSON.stringify(msg) }); });
    }
  };
  const globals = {
    location: new URL(ADDRESS), window: new EventTarget(), addEventListener() {}, document: Object.assign(new EventTarget(), { baseURI: ADDRESS, visibilityState: 'visible' }),
    localStorage: { getItem: k => store.get(k) ?? null, setItem: (k, v) => store.set(k, v), removeItem: k => store.delete(k) },
    performance: { now: () => now }, Audio: class extends Media { constructor() { super(w); audio.push(this); } }, Image: class extends EventTarget {},
    setInterval(fn, ms) { if (ms === 250) ticks.push(fn); },
    setTimeout(fn, ms = 0) { const t = { fn, at: now + ms }; timers.push(t); return t; }, clearTimeout(t) { timers = timers.filter(x => x !== t); },
    WebSocket: class {
      static OPEN = 1; static CONNECTING = 0;
      readyState = 0;
      constructor() { setImmediate(() => { if (!w.net.sockets) return this.gone(1006); this.readyState = 1; this.onopen?.(); }); }
      gone(code) { this.readyState = 3; this.onclose?.({ code }); }
      send(text) {
        const m = JSON.parse(text); w.sent.push(m); if (m.action === 'next' && !server.activeDevice) w.nobody++;
        if (this.lost ||= w.net.dead) return; // nobody has noticed yet that the connection is gone (and it does not come back)
        soon(() => {
          if (this.readyState !== 1) return;
          if (m.type !== 'hello') { deliver(server.message(this.id, m)); return; }
          const old = sockets.get(m.deviceId);
          this.id = m.deviceId; sockets.set(this.id, this);
          if (old) setImmediate(() => old.gone(4000)); // another tab of the same browser
          deliver(server.hello(m).out);
        });
      }
      close() { /* a goodbye */ }
    },
    async fetch(input) {
      await null;
      if (w.net.down) throw new TypeError('Failed to fetch');
      const url = new URL(input), method = url.pathname.split('/').pop().split('.')[0], id = url.searchParams.get('id');
      w.calls.push({ method, params: url.searchParams });
      if (method === 'getSong') await w.wait;
      const song = id => ({ id, title: id, albumId: `al-${id}`, suffix: 'mp3', duration: SECONDS });
      const body = { status: 'ok' };
      if (method === 'getOpenSubsonicExtensions') body.openSubsonicExtensions = connect ? [{ name: 'sonusConnect', versions: [2] }] : [];
      if (method === 'search3') body.searchResult3 = { song: songs.map(song) };
      if (method === 'getSong') { if (all.includes(id)) body.song = song(id); else Object.assign(body, { status: 'failed', error: { code: 70, message: 'data not found' } }); }
      if (method === 'getSonusMarks') body.sonusMarks = { next: '1', song: [] };
      return { ok: true, json: async () => ({ 'subsonic-response': body }) };
    },
  };
  const kept = Object.keys(globals).map(k => [k, Object.getOwnPropertyDescriptor(globalThis, k)]), realNow = Date.now;
  for (const [k, value] of Object.entries(globals)) Object.defineProperty(globalThis, k, { value, configurable: true, writable: true });
  Date.now = () => now;
  return Object.assign(w, {
    /** Gives the globals back. */
    end() { Date.now = realNow; for (const [k, d] of kept) if (d) Object.defineProperty(globalThis, k, d); else delete globalThis[k]; },
    /** A browser signs in: { api, notices, playing: the element that plays, play(ids, o), order of the sources it loaded }. */
    async client() {
      audio = []; ticks = [];
      const mine = audio, notices = [], api = createSubsonicClient({ login: { server: ADDRESS, user: 'u', apiKey: 'k' } });
      api.subscribe(e => { if (e.type === 'notice') notices.push(e.message); });
      await api.connect(); await api.library(); await settle();
      const c = {
        api, notices, audio: mine, tick: ticks[0], get element() { return api.mediaElement(); },
        async play(trackIds, o = {}) { const p = api.play({ context: { kind: 'album', id: 'x', label: 'x', trackIds }, ...o }); p.catch(() => {}); await settle(); await p; },
        async do(what, ...a) {
          let done = false; const p = api[what](...a); p.then(() => { done = true; }, () => { done = true; });
          await settle(40);
          for (let i = 0; i < 20 && !done; i++) await w.run(250); // (it waits for the connection)
          return p;
        },
      };
      w.clients.push(c);
      return c;
    },
    /** Time goes by, `step` ms at once; what plays moves on (unless `stuck`: no data comes). */
    async run(ms, { stuck = false } = {}) {
      for (let i = 0; i < ms; i += w.step) {
        now += w.step;
        for (const t of timers.filter(t => t.at <= now)) { timers = timers.filter(x => x !== t); t.fn(); }
        for (const c of w.clients) {
          for (const a of c.audio) {
            if (a.paused || !a.readyState || a.ended || stuck) continue;
            a.currentTime = Math.min(SECONDS, a.currentTime + w.step / 1000);
            if (a.currentTime === SECONDS) { a.ended = a.paused = true; a.dispatchEvent(new Event('ended')); }
          }
          c.tick();
        }
        deliver(server.tick());
        await settle(4);
      }
    },
    /** A connection is dead, and nobody has noticed yet. */
    stuck: () => [...sockets.values()].some(s => s.lost || s.deaf),
    /** The WebSockets break (and none can be made while net.sockets is false). */
    drop() { w.net.sockets = false; for (const [id, s] of [...sockets]) { sockets.delete(id); deliver(server.drop(id)); s.gone(1006); } },
    /** The server stops, what it stores is kept, and another one starts (it can be reached when net.sockets is true again). */
    restart() { const saved = JSON.parse(JSON.stringify(server.save())); w.net.sockets = false; for (const [id, s] of [...sockets]) { sockets.delete(id); s.gone(1001); } start(saved); },
    /** Another device of the user: → send(command). */
    phone() {
      const id = 'a-phone-of-the-user';
      sockets.set(id, { readyState: 1, gone() {} });
      deliver(server.hello({ type: 'hello', deviceId: id, name: 'phone', kind: 'phone', canPlay: true, client: 'x' }).out);
      return async command => { deliver(server.message(id, { type: 'command', ...command })); await settle(); };
    },
  });
}
