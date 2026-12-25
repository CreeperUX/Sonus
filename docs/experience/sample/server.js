// The sample has no server and makes no sound. The web client in the frame asks for its library, its session and its songs
// as it always does; this file answers in their place, inside the page: `fetch` and `WebSocket` lead to the demo server's
// own library and session rules (tools/demo-server), and `Audio` keeps the time of a song without playing one.
// What can go wrong with a real server is at hand here too: see the object that install() returns.
import { createDemo } from '../../../tools/demo-server/demo-api.mjs';
import { createRooms } from '../../../tools/demo-server/connect-room.mjs';

export const SERVER = 'https://music.example.com', USER = 'demo';
const LATENCY = 60, LOADING = 160; // ms: an answer, and a song's first data
const soon = (fn, ms = 0) => setTimeout(fn, ms);

export function install() {
  const demo = createDemo({ connect: { name: 'sonusConnect', versions: [1, 2] }, onMarks: user => rooms.marked(user) });
  const rooms = createRooms({ has: id => demo.songs.has(id), lookup: demo.about, played: p => demo.played(p.trackId, p.at) });
  /**
   * offline: nothing gets through (rules C4, T9, W2). slow: methods that never answer while they are in it (a library that
   * is still loading). refuse: methods the server says no to. broken: songs whose file is gone (rule T8).
   */
  const world = { demo, rooms, offline: false, slow: new Set(), refuse: new Set(), broken: demo.missing, setOffline, addDevice };
  const sockets = new Set(), players = new Set();

  function setOffline(on) {
    world.offline = on;
    if (on) for (const s of [...sockets]) s.lost();
    if (on) for (const p of players) p.stall(); else for (const p of players) p.resume();
  }

  // ---------------------------------------------------------------- the API
  // Nothing leaves the page, whatever address is typed into the sign-in page: only the sample's own files are really fetched.
  const real = globalThis.fetch.bind(globalThis), OWN = new URL('../../../', import.meta.url).href;
  const json = (body, status = 200) => new Response(body === undefined ? null : JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
  globalThis.fetch = async (input, init = {}) => {
    const url = new URL(input instanceof Request ? input.url : input, location.href);
    if (url.href.startsWith(OWN)) return real(input, init);
    await new Promise(r => soon(r, LATENCY));
    init.signal?.throwIfAborted();
    if (world.offline || url.origin !== SERVER) throw new TypeError('Failed to fetch');
    if (url.pathname.startsWith('/auth/device/')) {
      const { status, body } = demo.deviceLogin(url.pathname.slice('/auth/device/'.length), JSON.parse(init.body ?? 'null'));
      return json(body, status);
    }
    const method = /^\/rest\/(\w+?)(\.view)?$/.exec(url.pathname)?.[1];
    if (!method) return json({ error: 'not found' }, 404);
    if (world.slow.has(method)) await new Promise(() => {});
    if (world.refuse.has(method)) return json({ 'subsonic-response': demo.err(0, '服务器拒绝了请求。') });
    const q = new URLSearchParams(url.search);
    if (init.body) for (const [k, v] of new URLSearchParams(init.body)) q.append(k, v);
    return json({ 'subsonic-response': demo.api(method, q) });
  };

  Object.defineProperty(navigator, 'sendBeacon', { value: () => true, configurable: true });

  // ---------------------------------------------------------------- Sonus Connect
  globalThis.WebSocket = class SampleSocket {
    static CONNECTING = 0; static OPEN = 1; static CLOSING = 2; static CLOSED = 3;
    readyState = 0; onopen = null; onmessage = null; onclose = null; onerror = null;
    #server = null;
    constructor(address) {
      const { searchParams: q, host } = new URL(address);
      soon(() => {
        const user = demo.signIn(q).user;
        if (this.readyState !== 0) return;
        if (world.offline || !user || host !== new URL(SERVER).host) { this.#gone(1006); return; }
        this.readyState = 1; sockets.add(this);
        this.#server = {
          send: msg => { const data = JSON.stringify(msg); soon(() => { if (this.readyState === 1) this.onmessage?.({ data }); }, LATENCY / 3); },
          close: code => this.#gone(code), destroy: () => this.#gone(1006),
          onMessage() {}, onClose() {},
        };
        rooms.join(user, this.#server);
        this.onopen?.();
      }, LATENCY);
    }
    send(text) { const msg = JSON.parse(text), to = this.#server; soon(() => { if (this.readyState === 1) to.onMessage(msg); }, LATENCY / 3); }
    close(code = 1005) { if (this.#server) this.#server.closeCode = code; this.#gone(code); }
    lost() { this.#gone(1006); }
    #gone(code) {
      if (this.readyState === 3) return;
      this.readyState = 3; sockets.delete(this);
      this.#server?.onClose();
      soon(() => this.onclose?.({ code, reason: '', wasClean: code === 1000 }));
    }
  };

  /** Another device of the same person: it plays when it is asked to, in silence. → { command(action, values), leave() } */
  function addDevice({ id, name, kind }) {
    let on = null; // the entry it says it plays
    const ws = {
      send(msg) {
        const s = msg.session; if (!s) return;
        if (s.activeDevice !== id) { on = null; return; }
        const { key, trackId } = s.current ?? {};
        if (!key || key === on) return;
        on = key;
        soon(() => ws.onMessage({ type: 'report', event: 'loaded', key, rev: s.rev, positionMs: s.positionMs, now: demo.about(trackId) }), LATENCY);
      },
      close() {}, destroy() {}, onMessage() {}, onClose() {},
    };
    rooms.join(USER, ws);
    ws.onMessage({ type: 'hello', deviceId: id, name, kind, canPlay: true, client: 'Sonus', volume: 0.6, muted: false, can: [] });
    let ref = 0;
    return { command: (action, values = {}) => ws.onMessage({ type: 'command', action, ref: `d${++ref}`, ...values }), leave() { ws.closeCode = 1000; ws.onClose(); } };
  }

  // ---------------------------------------------------------------- <audio>: the time of a song, without its sound
  globalThis.Audio = class SampleAudio extends EventTarget {
    #src = null; #at = 0; #since = 0; #ends = 0; #stalls = 0; #waiting = []; #load = 0;
    paused = true; ended = false; error = null; readyState = 0; networkState = 0; duration = NaN;
    volume = 1; muted = false; playbackRate = 1; preload = 'auto'; crossOrigin = null; sinkId = '';
    constructor() { super(); players.add(this); }
    get src() { return this.#src ?? ''; }
    set src(url) { this.#src = url; this.load(); }
    getAttribute(name) { return name === 'src' ? this.#src : null; }
    setAttribute(name, value) { if (name === 'src') this.src = value; else this[name] = value; }
    removeAttribute(name) { if (name === 'src') { this.#src = null; this.#reset(); } }
    canPlayType() { return 'probably'; }
    async setSinkId(id) { this.sinkId = id; }
    get currentTime() { return this.#since ? Math.min(this.duration, this.#at + (performance.now() - this.#since) / 1000) : this.#at; }
    set currentTime(t) {
      this.#at = Math.max(0, Math.min(Number.isFinite(this.duration) ? this.duration : t, t)); this.ended = false;
      if (this.#since) this.#run();
      soon(() => this.#say('seeked'));
    }
    get seekable() { const d = this.duration; return { length: Number.isFinite(d) ? 1 : 0, start: () => 0, end: () => d }; }
    get buffered() { return this.seekable; }
    get played() { return this.seekable; }

    #reset() {
      this.#still(); this.#load++; this.#since = 0; this.#at = 0;
      Object.assign(this, { paused: true, ended: false, error: null, readyState: 0, duration: NaN });
      this.#answer(new DOMException('a new load', 'AbortError'));
    }
    load() {
      this.#reset();
      if (!this.#src) return;
      const mine = this.#load, id = new URL(this.#src).searchParams.get('id'), song = demo.songs.get(id);
      soon(() => {
        if (mine !== this.#load) return;
        if (world.offline) { this.#fail(2); return; }
        if (!song || world.broken.has(id)) { this.#fail(4); return; }
        this.duration = song.duration; this.readyState = 4;
        for (const type of ['durationchange', 'loadedmetadata', 'loadeddata', 'canplay', 'canplaythrough']) this.#say(type);
        if (!this.paused) this.#go();
      }, LOADING);
    }
    play() {
      if (this.error) return Promise.reject(new DOMException('no source', 'NotSupportedError'));
      if (this.ended) { this.ended = false; this.#at = 0; }
      if (this.paused) { this.paused = false; soon(() => this.#say('play')); }
      if (this.readyState) { this.#go(); return Promise.resolve(); }
      return new Promise((yes, no) => this.#waiting.push({ yes, no }));
    }
    pause() {
      if (this.paused) return;
      this.#at = this.currentTime; this.#still();
      this.paused = true; this.#answer(new DOMException('paused', 'AbortError'));
      soon(() => this.#say('pause'));
    }
    /** The network went away: what is loaded plays on for a while, then it waits. */
    stall() { if (this.#since) this.#stalls = soon(() => { this.#at = this.currentTime; this.#still(); this.#say('waiting'); }, 8000); }
    resume() { clearTimeout(this.#stalls); if (!this.paused && this.readyState) this.#go(); }
    #still() { clearTimeout(this.#ends); clearTimeout(this.#stalls); this.#since = 0; }

    #go() { if (!this.#since) { this.#run(); soon(() => this.#say('playing')); } this.#answer(); }
    #run() {
      clearTimeout(this.#ends); this.#since = performance.now();
      this.#ends = soon(() => { this.#at = this.duration; this.#still(); this.paused = this.ended = true; this.#say('pause'); this.#say('ended'); }, (this.duration - this.#at) * 1000);
    }
    #fail(code) { this.error = { code, message: '' }; this.#answer(new DOMException('cannot play', 'NotSupportedError')); this.#say('error'); }
    #answer(error) { for (const { yes, no } of this.#waiting.splice(0)) if (error) no(error); else yes(); }
    #say(type) { this.dispatchEvent(new Event(type)); }
  };

  // ---------------------------------------------------------------- covers: the catalogue's own drawings, in place of their addresses
  const cover = value => {
    if (!String(value).startsWith(`${SERVER}/rest/getCoverArt`)) return value;
    return (!world.offline && demo.artOf(new URL(value).searchParams.get('id'))) || 'data:,'; // (none: it fails here, and asks nobody)
  };
  const src = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, 'src'), setAttribute = Element.prototype.setAttribute;
  Object.defineProperty(HTMLImageElement.prototype, 'src', { ...src, set(value) { src.set.call(this, cover(value)); } });
  HTMLImageElement.prototype.setAttribute = function (name, value) { setAttribute.call(this, name, name === 'src' ? cover(value) : value); };

  return world;
}
