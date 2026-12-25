// Sonus: a Spotify-style player for your own music server (the Sonus server, or any Subsonic-compatible one),
// built on CreeperUX UI Kit 2.5.0. The app holds no playback state of its own: it shows what the client (api/subsonic.js,
// behind the contract in api/contract.js) reports and sends it what the person asks for. The shell is the kit's workspace: library on the start side, the view in the middle,
// Now playing / Queue on the end side and the playback bar along the bottom. Views are plain modules mounted per
// route (#/album/al3, #/playlist/liked, #/search/雨 …).
import * as UI from '../vendor/creeperux-gui/ui/index.js';
import * as P from '../vendor/creeperux-gui/plus/index.js';
import * as M from '../vendor/creeperux-gui/media/index.js';
import { STRINGS } from './strings.js';
import { createSubsonicClient, loadLogin, savedLogin, signOut, lastServer } from './api/subsonic.js';
import { configuredServer } from './api/config.js';
import { retryCover } from './api/mirror.js';
import { mountDevice } from './views/device.js';
import { mountPhone } from './shell/phone.js';
import { devicesOnPhone, closeDevices } from './shell/devices.js';
import { mountLogin } from './views/login.js';
import { assertAdapter } from './api/contract.js';
import { h, ic, sampleUrl } from './dom.js';
import { registerAppIcons } from './icons.js';
import { mountTopbar } from './shell/topbar.js';
import { mountLibrary } from './shell/library.js';
import { mountPanel } from './shell/panel.js';
import { mountBar } from './shell/bar.js';
import { VIEWS, TABS, tabOf, parseRoute } from './views/index.js';
import { showProperties, mosaic } from './views/common.js';
import { pageMenu, cardMenu, onRefMenu } from './views/menus.js';
import { createAppMotion } from './motion.js';
import { longPress, closingTaps } from './gestures.js';
import { TINT, LAYOUT } from './values.js';

// ---------------------------------------------------------------- preferences (layout widths are the person's, D78)
const PREFS_KEY = 'sonus.prefs';
const DEFAULTS = { theme: 'system', density: '', locale: 'zh-CN', startWidth: 300, startOpen: true, endWidth: 340, endOpen: true, panel: 'now', libFilter: null, libSort: 'recent', libPage: 'playlists' };
const prefs = (() => { try { return { ...DEFAULTS, ...JSON.parse(localStorage.getItem(PREFS_KEY) || '{}') }; } catch { return { ...DEFAULTS }; } })();
const query = new URLSearchParams(location.search);
for (const k of ['theme', 'density', 'locale']) if (query.has(k)) prefs[k] = query.get(k);
if (query.has('panel')) { prefs.panel = query.get('panel') === 'closed' ? prefs.panel : query.get('panel'); prefs.endOpen = query.get('panel') !== 'closed'; }
const savePrefs = () => { try { localStorage.setItem(PREFS_KEY, JSON.stringify(prefs)); } catch { /* private mode: keep them for this session */ } };

const root = document.getElementById('app');

// ---------------------------------------------------------------- the server: a saved sign-in, or the sign-in page
// In the desktop app the sign-in is kept in Windows Credential Manager (read through the app's host object), in a
// browser in local storage. ?server=… pre-fills the sign-in page; ?demo=<address of a demo server on this computer>
// offers its account (localDemo).
const T = STRINGS[prefs.locale] || STRINGS['zh-CN'];
await loadLogin();
// (neither resolves: signing in reloads the page) An app's link to the approval page of the browser sign-in works
// without a sign-in kept here, when the server is known: allowing an app needs a web session, not this client's own.
if (!savedLogin()) await (parseRoute(location.hash).name === 'device' && (configuredServer() || lastServer()) ? showDevice() : showLogin());
function showDevice() {
  applyLook();
  mountDevice(root, { UI, S: UI.createServices({ root, locale: prefs.locale }), t: T, server: configuredServer() || lastServer(), code: parseRoute(location.hash).query.get('code') || '' });
  window.addEventListener('hashchange', () => location.reload()); // another code, or on to the sign-in page
  return new Promise(() => {});
}
function showLogin(error = '') {
  applyLook();
  mountLogin(root, { UI, S: UI.createServices({ root, locale: prefs.locale }), t: T, server: query.get('server') || '', demo: localDemo(query.get('demo')), error });
  return new Promise(() => {});
}
/**
 * `?demo=`: a demo server on this computer only. A link from anywhere else must not point the sign-in at a server of
 * its choosing (the /auth review of 2026-12-21).
 */
function localDemo(value) {
  if (!value) return null;
  try {
    const { protocol, hostname } = new URL(value);
    const host = hostname.replace(/^\[|\]$/g, '').toLowerCase();
    const local = host === 'localhost' || host.endsWith('.localhost') || host === '::1' || /^127(\.\d{1,3}){3}$/.test(host);
    return (protocol === 'http:' || protocol === 'https:') && local ? value : null;
  } catch { return null; }
}
function applyLook() {
  if (prefs.theme === 'system') delete root.dataset.theme; else root.dataset.theme = prefs.theme;
  if (prefs.density) root.dataset.density = prefs.density;
  root.lang = prefs.locale; document.documentElement.lang = prefs.locale;
}
const adapter = assertAdapter(createSubsonicClient());
root.addEventListener('error', retryCover, true);

// ---------------------------------------------------------------- the app context handed to every part
const listeners = new Map();
const ctx = {
  UI, P, M, adapter, prefs, savePrefs, root,
  t: T,
  lib: { tracks: new Map(), albums: new Map(), artists: new Map(), trackList: [], albumList: [], artistList: [] },
  playlists: [], player: adapter.player(), queue: [], outputs: [], devices: [], connection: 'connecting', server: null, source: 'subsonic',
  on(type, fn) { if (!listeners.has(type)) listeners.set(type, new Set()); listeners.get(type).add(fn); return () => listeners.get(type)?.delete(fn); },
  emit(type, payload) { for (const fn of [...(listeners.get(type) || [])]) { try { fn(payload); } catch (e) { console.error(e); } } },
  go(path, { replace = false } = {}) {
    const hash = `#${path.startsWith('/') ? path : `/${path}`}`;
    if (location.hash === hash) return;
    if (ctx.sheet?.isOpen) { // from a phone's player a page takes the player's place: going back does not open it again
      if (hash === ctx.page.hash) { ctx.closeNow(); return; }
      replace = true;
    }
    if (!replace) { location.hash = hash; return; }
    history.replaceState({ ...history.state, under: undefined, sheet: undefined }, '', hash); // the same place in the history (this fires no hashchange)
    queueMicrotask(onRoute);
  },
  route: parseRoute(location.hash),
  page: parseRoute(''), // the route of the page there is: ctx.route, except under a phone's player
  phone: false, // a window of a phone's width: no top bar, tabs and a mini player (section 2)
  sheet: null,  // its player (shell/player.js)
  tab: 'home',  // the phone's tab the page belongs to: the one it was opened from
};

// artwork: one resolver per album, so every image of it shares the adapter's cache (the newest request wins, G61)
const artCache = new Map();
ctx.art = albumId => {
  if (!albumId) return null;
  if (adapter.artworkNow) return adapter.artworkNow(albumId);
  if (!artCache.has(albumId)) artCache.set(albumId, signal => adapter.artwork(albumId, signal));
  return artCache.get(albumId);
};
// an album's colour, for tinting: sampled once from a small copy of its cover that is asked for with CORS, so the
// canvas can be read whichever origin serves the covers; null when the server gives no cover or does not allow reading it
const colors = new Map();
ctx.albumColor = albumId => {
  const known = ctx.lib.albums.get(albumId)?.color;
  if (known || !albumId) return Promise.resolve(known ?? null);
  if (!colors.has(albumId)) colors.set(albumId, sampleUrl(adapter.artworkNow?.(albumId, 64)));
  return colors.get(albumId).then(c => { const a = ctx.lib.albums.get(albumId); if (c && a) a.color = c; return c; });
};
ctx.kitTrack = (t, { numbered = false } = {}) => t && ({
  id: t.id, title: t.title, artist: t.artist, album: t.album, duration: t.duration, number: numbered ? undefined : t.number, artwork: ctx.art(t.albumId),
  added: t.added, liked: !!t.liked, unavailable: !!t.unavailable, reason: t.reason,
});
ctx.track = id => ctx.lib.tracks.get(id);
ctx.currentTrack = () => ctx.track(ctx.player.trackId);
ctx.playlist = id => ctx.playlists.find(p => p.id === id);
ctx.isActive = () => ['playing', 'loading'].includes(ctx.player.state);
ctx.playlistArt = p => {
  if (!p) return null;
  if (p.kind === 'liked' || p.kind === 'library') return null; // drawn by CSS (a gradient and an icon)
  const albums = [...new Set(p.trackIds.map(id => ctx.track(id)?.albumId).filter(Boolean))];
  if (albums.length < 4) return ctx.art(albums[0]);
  return mosaic(albums.slice(0, 4).map(ctx.art), `${p.id}:${albums.slice(0, 4).join()}`);
};
ctx.playlistColor = p => (p?.kind === 'liked' ? '#6b4e0a' : p?.kind === 'library' ? '#34424b' : ctx.lib.albums.get(ctx.track(p?.trackIds[0])?.albumId)?.color || TINT.neutral);
ctx.artistTracks = id => ctx.lib.artists.get(id)?.albumIds.map(a => ctx.lib.albums.get(a)).sort((a, b) => b.year - a.year).flatMap(a => a.trackIds) ?? [];

// ---------------------------------------------------------------- playing things
function contextOf(kind, id, ids) {
  const t = ctx.t;
  if (kind === 'album') { const a = ctx.lib.albums.get(id); return { kind, id, label: a?.title ?? '', trackIds: a?.trackIds ?? [] }; }
  if (kind === 'playlist') { const p = ctx.playlist(id); return { kind, id, label: p?.name ?? '', trackIds: ids ?? p?.trackIds ?? [] }; }
  if (kind === 'artist') { const a = ctx.lib.artists.get(id); return { kind, id, label: a?.name ?? '', trackIds: ids ?? ctx.artistTracks(id) }; }
  if (kind === 'genre') return { kind, id, label: id, trackIds: ids ?? ctx.lib.trackList.filter(x => x.genre === id).map(x => x.id) };
  return { kind, id, label: kind === 'search' ? `${t.search} “${id}”` : t.library, trackIds: ids ?? ctx.lib.trackList.map(x => x.id) };
}
ctx.isContext = (kind, id) => ctx.player.context?.kind === kind && ctx.player.context?.id === id;
ctx.isContextPlaying = (kind, id) => ctx.isContext(kind, id) && ctx.isActive();
ctx.playContext = (kind, id, { trackId, index, shuffle, ids } = {}) => ctx.run(adapter.play({ context: contextOf(kind, id, ids), trackId, index, shuffle }));
ctx.togglePlayContext = (kind, id, o = {}) => {
  if (ctx.isContext(kind, id) && !o.trackId) return ctx.run(ctx.isActive() ? adapter.pause() : adapter.resume());
  return ctx.playContext(kind, id, o);
};
ctx.togglePlay = () => {
  // nothing loaded: the songs queued by hand, else Liked Songs, else everything (rule P6)
  if (!ctx.player.trackId && !ctx.queue.some(e => e.section === 'queue')) { const liked = ctx.playlist('liked'); return ctx.playContext('playlist', liked?.trackIds.length ? 'liked' : 'library'); }
  return ctx.run(ctx.isActive() ? adapter.pause() : adapter.resume());
};
ctx.setLiked = (id, liked) => ctx.run(adapter.setLiked(id, liked));
/** A radio from a song: the song, then similar ones from the server. */
ctx.startRadio = trackId => ctx.run(adapter.similar(trackId).then(ids => {
  if (ids.length < 2) { UI.toast({ message: ctx.t.radioEmpty }, ctx.S); return; }
  return adapter.play({ context: { kind: 'radio', id: trackId, label: ctx.t.radioOf(ctx.track(trackId)?.title ?? ''), trackIds: ids }, trackId });
}));
/** Runs an adapter request; a failure becomes a toast (with Retry when it is worth trying again). Resolves true when it
 *  was done: what says so to the user waits for that (rule M3). */
ctx.run = (promise, { retry } = {}) => Promise.resolve(promise).then(() => true, err => {
  if (err?.name !== 'AbortError') UI.toast({ kind: 'fail', message: err?.message || String(err), retry }, ctx.S);
  return false;
});

// ---------------------------------------------------------------- the track menu (rows, the bar, Now playing)
ctx.playlistMenu = () => {
  const t = ctx.t, own = ctx.playlists.filter(p => p.kind === 'user');
  return { id: 'pl', label: t.addToPlaylist, icon: 'plus', items: [{ id: 'pl:@new', label: t.newPlaylist, icon: 'plus' }, ...(own.length ? [{ separator: true }] : []), ...own.map(p => ({ id: `pl:${p.id}`, label: p.name }))] };
};
ctx.trackMenu = (ids, { playlistId } = {}) => {
  const t = ctx.t, one = ids.length === 1 ? ctx.track(ids[0]) : null, from = playlistId && ctx.playlist(playlistId)?.kind;
  const items = [{ id: 'queue', label: t.addQueue, icon: 'queue' }, { id: 'next', label: t.playNext, icon: 'skip-next' }, ctx.playlistMenu()];
  if (from === 'user' || from === 'liked') items.push({ id: 'remove', label: from === 'liked' ? t.removeLiked : t.remove, icon: 'trash' });
  if (one) {
    items.push({ id: 'radio', label: t.startRadio, icon: 'sparkle' },
      { id: 'like', label: one.liked ? t.unlike : t.like, icon: one.liked ? 'heart-filled' : 'heart' }, { separator: true },
      { id: 'artist', label: t.goArtist, icon: 'artist' }, { id: 'album', label: t.goAlbum, icon: 'album' }, { separator: true },
      { id: 'props', label: t.properties, icon: 'info' });
  }
  return items;
};
ctx.pageMenu = (ref, o) => pageMenu(ctx, ref, o);
ctx.cardMenu = ref => cardMenu(ctx, ref);
ctx.onRefMenu = (ref, item) => onRefMenu(ctx, ref, item);
/** Adds to a playlist. Songs it holds already are not added again unasked: the toast says so and offers it (D4). */
async function addToPlaylist(p, ids) {
  const t = ctx.t, held = new Set(p.trackIds), again = [...new Set(ids)].filter(id => held.has(id)), fresh = [...new Set(ids)].filter(id => !held.has(id));
  const added = n => UI.toast({ kind: 'ok', message: t.addedPlaylist(n, p.name) }, ctx.S);
  if (fresh.length && !(await ctx.run(adapter.playlistAdd(p.id, fresh)))) return;
  if (!again.length) { added(fresh.length); return; }
  UI.toast({ message: fresh.length ? t.addedSome(fresh.length, p.name, again.length) : t.alreadyIn(p.name, again.length), duration: 12_000,
    action: { label: t.addAnyway, onClick: async () => { if (await ctx.run(adapter.playlistAdd(p.id, again))) added(again.length); } } }, ctx.S);
}
ctx.onTrackMenu = async (item, ids, { playlistId, at } = {}) => {
  const t = ctx.t, id = item.id, one = ctx.track(ids[0]);
  if (id === 'remove') { // Undo puts the playlist from before the removal back
    let undo;
    if (await ctx.run(adapter.playlistRemove(playlistId, ids, { at }).then(u => { undo = u; }))) UI.toast({ message: t.removed(ids.length), duration: 12_000, undo: undo && (() => ctx.run(undo())) }, ctx.S);
    return;
  }
  if (id === 'queue' || id === 'next') { if (await ctx.run(adapter.queueAdd(ids, { next: id === 'next' }))) UI.toast({ kind: 'ok', message: t.addedQueue(ids.length) }, ctx.S); }
  else if (id === 'pl:@new') { const p = await adapter.playlistCreate(t.newPlaylistName(ctx.playlists.filter(x => x.kind === 'user').length + 1), ids).catch(e => ctx.run(Promise.reject(e))); if (p) { UI.toast({ kind: 'ok', duration: 12_000, message: t.created(p.name), action: { label: t.playlists, onClick: () => ctx.go(`/playlist/${p.id}`) } }, ctx.S); } }
  else if (id.startsWith('pl:')) { const p = ctx.playlist(id.slice(3)); if (p) await addToPlaylist(p, ids); }
  else if (id === 'like') ctx.setLiked(one.id, !one.liked);
  else if (id === 'artist') ctx.go(`/artist/${one.artistId}`);
  else if (id === 'album') ctx.go(`/album/${one.albumId}`);
  else if (id === 'props') showProperties(ctx, one.id);
  else if (id === 'radio') ctx.startRadio(one.id);
};

// ---------------------------------------------------------------- adapter events → the context → the parts
adapter.subscribe(e => {
  if (e.type === 'player') { const prev = ctx.player; ctx.player = e.player; ctx.emit('player', { player: e.player, prev }); }
  else if (e.type === 'position') { ctx.player = { ...ctx.player, position: e.position }; ctx.emit('position', e.position); }
  else if (e.type === 'queue') { ctx.queue = e.queue; ctx.emit('queue', e.queue); }
  else if (e.type === 'playlists') { ctx.playlists = e.playlists; ctx.emit('playlists', e.playlists); }
  else if (e.type === 'tracks') { for (const t of e.tracks) ctx.lib.tracks.set(t.id, t); ctx.lib.trackList = ctx.lib.trackList.map(t => ctx.lib.tracks.get(t.id)); ctx.emit('tracks', new Set(e.tracks.map(t => t.id))); }
  else if (e.type === 'outputs') { ctx.outputs = e.outputs; ctx.emit('outputs', e.outputs); }
  else if (e.type === 'devices') { ctx.devices = e.devices; ctx.emit('devices', e.devices); } // Sonus Connect: the user's devices
  else if (e.type === 'notice') { if (ctx.S && ctx.ready) UI.toast({ kind: e.kind === 'error' ? 'fail' : e.kind, message: e.message, duration: e.kind === 'error' ? undefined : 5000 }, ctx.S); }
  else if (e.type === 'library') { loadLibrary(e.library); ctx.emit('library', e.library); if (e.changed && ctx.ready && !view?.staysOpen) ctx.refreshView(); } // a real library changes under us
  else if (e.type === 'connection') {
    ctx.connection = e.status; ctx.emit('connection', e.status);
    if (!ctx.S || !ctx.ready) return; // still starting: the start screen reports it
    if (e.status === 'offline' && !ctx.lost) { ctx.lost = true; UI.toast({ kind: 'warn', message: ctx.t.offlineMsg, action: { label: ctx.t.reconnect, onClick: () => adapter.goOnline?.() } }, ctx.S); }
    if (e.status === 'online' && ctx.lost) { ctx.lost = false; UI.toast({ kind: 'ok', message: ctx.t.backOnline }, ctx.S); }
  }
});

function loadLibrary(lib) {
  ctx.lib.trackList = lib.tracks; ctx.lib.albumList = lib.albums; ctx.lib.artistList = lib.artists;
  ctx.lib.tracks = new Map(lib.tracks.map(x => [x.id, x])); ctx.lib.albums = new Map(lib.albums.map(x => [x.id, x])); ctx.lib.artists = new Map(lib.artists.map(x => [x.id, x]));
}

// ---------------------------------------------------------------- routing (hash routes; the browser keeps the history)
// Each entry's state: { cm: its place among the app's own, tab: the phone's tab it belongs to, under: at #/now, the page
// it was opened from; sheet: the entry of the open device list (shell/devices.js) }. On a phone Now playing is a sheet
// over that page, which stays as it is.
let histIdx = 0, histMax = 0, view = null, viewEl = null, leaving = null, swiped = false;
const scrolls = new Map();
/** Where the page under a phone's player was scrolled to: its own entry is the one before the player's. */
const topUnder = () => scrolls.get(histIdx - 1) ?? 0;
const isSheet = r => ctx.phone && r.name === 'now';
const pageUnder = () => { const r = parseRoute(history.state?.under); return r.name === 'now' ? parseRoute('') : r; };
window.addEventListener('popstate', e => { swiped = !!e.hasUAVisualTransition; }); // the browser has shown the page going already
function onRoute() {
  const r = parseRoute(location.hash), was = ctx.route, from = histIdx, wasTab = ctx.tab, still = swiped;
  swiped = false; closeDevices();
  if (!isSheet(was)) scrolls.set(histIdx, ctx.ws.main.scrollTop);
  const st = history.state;
  if (st?.cm == null) {
    histIdx = histMax = histIdx + 1; scrolls.delete(histIdx); ctx.tab = TABS[r.name] ? r.name : ctx.tab;
    history.replaceState({ cm: histIdx, tab: ctx.tab, under: r.name === 'now' ? ctx.page.hash : undefined }, '');
  } else { histIdx = st.cm; ctx.tab = TABS[r.name] ? r.name : st.tab ?? tabOf(r); }
  ctx.route = r;
  if (isSheet(r)) {
    if (pageUnder().hash !== ctx.page.hash) mountView(pageUnder(), topUnder()); // (come to through the history)
    ctx.sheet.open({ quiet: still }); named(); ctx.emit('route', routed()); return;
  }
  const under = ctx.sheet?.isOpen || isSheet(was); // from the player: the page is changed under it as it goes
  ctx.sheet?.close({ quiet: still });
  if (under && r.hash === ctx.page.hash) { named(); ctx.emit('route', routed()); return; }
  if (view?.route?.(r)) { ctx.page = r; named(); ctx.emit('route', routed()); return; } // the same page, showing something else (the phone's search)
  // floating sidebars (narrow windows) step aside once something is opened from them
  if (ctx.ws.mode === 'narrow' && ctx.ws.layout.start.open) ctx.ws.close('start');
  if (ctx.ws.mode !== 'wide' && ctx.ws.layout.end.open) ctx.ws.close('end');
  const quiet = was.name === r.name && (r.name === 'search' || (ctx.phone && r.name === 'library')); // typing a search, another kind: a quiet fade
  const how = still || under ? 'still' : quiet ? 'quiet' : ctx.tab !== wasTab ? 'tab' : histIdx < from || TABS[r.name] ? 'back' : 'forward';
  mountView(r, scrolls.get(histIdx) ?? 0, { enter: true, how });
  ctx.emit('route', routed());
}
const routed = () => ({ route: ctx.route, canBack: histIdx > 1, canForward: histIdx < histMax });
/** The arrow at the top left of a phone's page: back, or to the tab's first page when the app was opened here. */
ctx.up = () => { if (histIdx > 1) history.back(); else ctx.go(TABS[ctx.tab], { replace: true }); };
/** Closes a phone's player: back to the page it was opened from. */
ctx.closeNow = pace => {
  if (!ctx.sheet?.isOpen) return;
  ctx.sheet.close(pace);
  if (histIdx > 1) history.back(); else { history.replaceState({ ...history.state, under: undefined }, '', ctx.page.hash); queueMicrotask(onRoute); }
};
function named() { const title = ctx.sheet?.isOpen ? ctx.t.nowPlaying : view?.title; document.title = `${title ? `${title} · ` : ''}${ctx.t.app}`; }
/** `how` it opens: 'forward', 'back', 'tab', 'quiet' (something else on the same page), 'still' (it is just there). */
function mountView(r, scrollTop = 0, { enter = false, how = 'forward' } = {}) {
  const main = ctx.ws.main, old = { view, el: viewEl, top: main.scrollTop };
  const gone = () => { try { old.view?.destroy?.(); } catch (e) { console.error(e); } old.el?.remove(); };
  leaving?.(); // (one page at a time goes)
  // on a phone a page makes room for the next (rule V4): it stays to be seen until it has
  const turns = enter && ctx.phone && ctx.motion && old.el && ['forward', 'back', 'tab'].includes(how);
  if (turns) { old.el.inert = true; old.el.classList.add('cm-leaving'); old.el.style.height = `${main.clientHeight}px`; } else gone();
  const holder = viewEl = h('div', { class: 'cm-view', 'data-view': r.name });
  root.dataset.route = r.name;
  if (turns) main.append(holder); else main.replaceChildren(holder);
  ctx.page = r;
  view = (VIEWS[r.name] || VIEWS.home)(holder, r, ctx) || null;
  if (!TABS[r.name]) holder.prepend(h('div', { class: 'cm-back' }, h('button', { type: 'button', class: 'cm-round-btn', 'aria-label': ctx.t.back, onClick: ctx.up }, ic('arrow-left')))); // (the stylesheet shows it on a phone)
  restoreScroll(scrollTop);
  // opened afresh (not back / forward to a kept position): an album or playlist with the playing song shows that song
  if (enter && !scrollTop) view?.revealCurrent?.();
  if (turns) {
    old.el.style.top = `${main.scrollTop}px`; old.el.scrollTop = old.top;
    leaving = () => { leaving = null; gone(); };
    const mine = leaving; ctx.motion.turnPage(holder, old.el, how).then(() => { if (leaving === mine) leaving(); });
  } else if (enter && how !== 'still') ctx.motion?.enterView(holder, { how }); // opened, not re-rendered in place
  named();
}
// A new view may still be laying out (lists measuring rows, artwork arriving): a scroll position set at once can be
// clamped to the top, so it is set again over the next frames until it holds or the user scrolls.
let scrollWanted = null;
function restoreScroll(top) {
  const main = ctx.ws.main, want = scrollWanted = { top };
  main.scrollTop = top;
  if (!top) return;
  let frames = 0;
  const again = () => {
    if (scrollWanted !== want || ++frames > 30) return;
    if (Math.abs(main.scrollTop - top) > 1) main.scrollTop = top;
    if (Math.abs(main.scrollTop - top) > 1) requestAnimationFrame(again);
  };
  requestAnimationFrame(again);
}
ctx.back = () => history.back();
ctx.forward = () => history.forward();
ctx.refreshView = () => mountView(ctx.page, ctx.ws.main.scrollTop);

// If the page reloads (the desktop app can), come back to the same place: the route is in the URL already,
// the scroll position is kept per tab. Reloads are counted for the settings page (a diagnostic without DevTools).
const SCROLL_KEY = 'sonus.scroll', RELOADS_KEY = 'sonus.reloads';
const store = { get(k) { try { return JSON.parse(sessionStorage.getItem(k)); } catch { return null; } }, set(k, v) { try { sessionStorage.setItem(k, JSON.stringify(v)); } catch { /* private mode */ } } };
const reloaded = performance.getEntriesByType?.('navigation')?.[0]?.type === 'reload';
if (reloaded) { const n = store.get(RELOADS_KEY) || []; n.push(Date.now()); store.set(RELOADS_KEY, n.slice(-20)); }
ctx.reloads = () => store.get(RELOADS_KEY) || [];
function trackScroll() {
  let pending = 0;
  // the user takes over: stop restoring (scroll events alone can't tell, restoring itself fires them)
  for (const type of ['wheel', 'pointerdown', 'touchstart', 'keydown']) ctx.ws.main.addEventListener(type, () => { scrollWanted = null; }, { passive: true });
  ctx.ws.main.addEventListener('scroll', () => {
    root.toggleAttribute('data-scrolled', ctx.ws.main.scrollTop > 24); // (a phone: the page has run under the status bar)
    if (pending) return;
    pending = setTimeout(() => { pending = 0; store.set(SCROLL_KEY, { hash: ctx.page.hash, top: ctx.ws.main.scrollTop }); }, 150);
  }, { passive: true });
}

// ---------------------------------------------------------------- continue where another device (or the last session) stopped
// At start: the saved queue is taken over paused, at its position, and a toast offers to play. Later (the window comes
// back to the front, nothing playing): a queue saved since by another device is offered.
let offeredAt = 0;
async function offerContinue({ atStart = false } = {}) {
  if (adapter.connected?.()) return; // Sonus Connect: the session on the server is this already (rule 6), on every device
  if (!adapter.remoteQueue || (!atStart && (ctx.isActive() || Date.now() - offeredAt < 15000))) return;
  offeredAt = Date.now();
  const q = await adapter.remoteQueue().catch(() => null);
  if (!q || (!atStart && (q.mine || q.changed <= adapter.queueSavedAt() || ctx.isActive()))) return;
  if (atStart && ctx.player.trackId) return;
  const title = ctx.track(q.current)?.title; if (!title) return;
  const from = q.mine ? '' : q.changedBy.replace(/^(?:Sonus|CreeperUX Music) \((.*)\)$/, '$1'); // CreeperUX Music: the name before 0.4
  adapter.continueQueue(q, ctx.t.resumeFrom(title, from));
  UI.toast({ message: ctx.t.resumeFrom(title, from), duration: 12000, action: { label: ctx.t.resume, onClick: () => ctx.run(adapter.resume()) } }, ctx.S);
}

// ---------------------------------------------------------------- start
async function start() {
  applyLook();
  registerAppIcons();
  ctx.S = UI.createServices({ root, locale: prefs.locale });
  ctx.S.i18n.add(prefs.locale, T.kit); // the kit's own words where the specification has others (rules W1, W3)
  // whether a press began while a menu was open: it closes the menu, and is nothing else (views/common.js)
  window.addEventListener('pointerdown', () => { ctx.pressedOverMenu = ctx.S.overlays.stack.some(l => l.kind !== 'toast' && l.kind !== 'tooltip'); }, true);
  closingTaps(ctx.S.overlays);
  const t = ctx.t;

  const askSignOut = ctx.askSignOut = () => UI.confirm({ title: t.set.signOutTitle, message: t.set.signOutMessage, confirmLabel: t.set.signOut }, ctx.S); // (rule W6)
  const START = { label: t.library, min: 72, max: 480 }, END = { label: t.nowPlaying, min: 280, max: 480 };
  let size = null; // which of the four widths the window has: 'phone', 'covers', 'middle', 'wide'
  const ws = ctx.ws = UI.createWorkspace(root, {
    start: { ...START, width: prefs.startWidth, open: prefs.startOpen },
    end: { ...END, width: prefs.endWidth, open: prefs.endOpen },
    mainLabel: t.mainLabel, bottomLabel: t.player, mainMin: 420, narrowBelow: 600,
    onLayoutChange: e => {
      // the person's choices are those made in a wide window; what a narrower one does is not kept (rule N4)
      if (size === 'wide') {
        prefs.startWidth = e.start.width; prefs.endWidth = e.end.width;
        if (['toggle', 'escape', 'outside'].includes(e.reason)) { if (e.region === 'start') prefs.startOpen = e.start.open; if (e.region === 'end') prefs.endOpen = e.end.open; }
        savePrefs();
      }
      ctx.emit('layout', e);
    },
  }, ctx.S);
  root.classList.add('cm');
  // The widths of the specification (section 2): under 860 the library is a column of covers, and from 1100 the panel on the
  // right stands beside the page; under that it opens over it, and the library cannot be closed (the kit floats the end side
  // only while both sides are open and do not fit: `mainMin` says so for every width under 1100, with room to spare).
  function fit() {
    const w = window.innerWidth, was = size, wide = w >= 1100;
    size = w < LAYOUT.phoneBelow ? 'phone' : w < 860 ? 'covers' : wide ? 'wide' : 'middle';
    const mainMin = wide ? 420 : Math.max(420, w - 340);
    // what lies outside the app's root (menus, dialogs, sheets) keeps clear of the same parts of the screen
    for (const side of ['--cm-safe-top', '--cm-safe-bottom']) document.body.style.setProperty(side, getComputedStyle(root).getPropertyValue(side));
    if (size === was) { ws.update({ mainMin }); return; }
    ctx.phone = size === 'phone'; devicesOnPhone(ctx.phone);
    ws.update({ mainMin, top: !ctx.phone, // (rule N8)
      start: { ...START, width: size === 'covers' ? 72 : wide ? prefs.startWidth : Math.min(prefs.startWidth, 300), open: wide ? prefs.startOpen : true, resizable: wide },
      end: { ...END, width: prefs.endWidth, open: wide ? prefs.endOpen : true } });
    ctx.emit('layout', { ...ws.layout, reason: 'mode' });
    if (!view || ctx.phone === (was === 'phone')) return;
    if (ctx.route.name === 'now') atNow(); else if (view.reflow) ctx.refreshView(); // a page that a phone has in another order
  }
  /** Now playing is a page of its own, or on a phone the sheet over one. */
  function atNow() {
    if (!ctx.phone) ctx.sheet.close({ quiet: true });
    if (ctx.phone) mountView(pageUnder(), topUnder()); else mountView(ctx.route);
    if (ctx.phone) ctx.sheet.open({ quiet: true });
    named();
  }
  fit(); window.addEventListener('resize', fit);

  // a loading state while the server answers
  ws.main.append(h('div', { class: 'cm-loading', role: 'status' }, h('span', { class: 'cm-spinner', 'aria-hidden': 'true' }), t.loading));
  try {
    ctx.server = await adapter.connect();
    const lib = await adapter.library();
    loadLibrary(lib);
    ctx.playlists = await adapter.playlists(); ctx.player = adapter.player(); ctx.queue = adapter.queue(); ctx.outputs = adapter.outputs(); ctx.connection = 'online';
  } catch (err) {
    ws.main.replaceChildren();
    // the server refused the saved sign-in (the password changed): sign in again
    if (err?.code === 40 || err?.code === 41 || err?.code === 44) { signOut(); root.replaceChildren(); root.classList.remove('cm'); showLogin(err.message); return; }
    UI.createEmptyState(ws.main, { title: t.offline, message: err?.message || t.offlineMsg, action: { label: t.retry, onClick: () => location.reload() } }, ctx.S);
    UI.createButton(ws.main, { label: t.set.signOut, icon: 'logout', variant: 'ghost', onClick: async () => { if (await askSignOut()) { await signOut(); location.reload(); } } }, ctx.S).element.classList.add('cm-start-out'); // (rule W2)
    return;
  }

  mountTopbar(ws.top, ctx);
  mountLibrary(ws.start, ctx);
  mountPanel(ws.end, ctx);
  mountBar(ws.bottom, ctx);
  ctx.motion = createAppMotion(ctx, root);
  ctx.sheet = mountPhone(ws.bottom, ctx);
  longPress('.ui-mcard, .cm-quick-item'); // (lists of songs have the kit's own)

  // keys: Space plays or pauses, Ctrl + ← → change track, Ctrl + ↑ ↓ the volume, Ctrl + K searches, Alt + ← → navigate
  // a button that was reached with the keyboard has Space to itself (rule I1); one that was only clicked does not
  const BUTTON = 'button, [role="button"], summary, input';
  // (nor does the one the focus was moved to because of a click: the player's first button)
  let clicked = null, pointer = false;
  document.addEventListener('pointerdown', e => { pointer = true; clicked = e.target.closest?.(BUTTON) ?? null; }, true);
  document.addEventListener('keydown', e => { pointer = false; if (e.key === 'Tab') clicked = null; }, true);
  document.addEventListener('focusin', e => { if (pointer) clicked = e.target.closest?.(BUTTON) ?? null; });
  document.body.addEventListener('keydown', e => { const b = e.key === ' ' && e.target.closest?.(BUTTON); if (b && b !== clicked) e.stopPropagation(); });
  const keys = ctx.keys = P.createShortcuts(ctx.S);
  const g = t.player;
  keys.register({ id: 'play', keys: 'space', label: `${t.play} / ${t.pause}`, group: g, handler: e => { e.preventDefault(); ctx.togglePlay(); } });
  keys.register({ id: 'next', keys: 'mod+arrowright', label: '→', group: g, handler: () => ctx.run(adapter.next()) });
  keys.register({ id: 'prev', keys: 'mod+arrowleft', label: '←', group: g, handler: () => ctx.run(adapter.previous()) });
  keys.register({ id: 'vol+', keys: 'mod+arrowup', label: '+', group: g, handler: () => ctx.run(adapter.setVolume(Math.min(1, ctx.player.volume + 0.05))) });
  keys.register({ id: 'vol-', keys: 'mod+arrowdown', label: '−', group: g, handler: () => ctx.run(adapter.setVolume(Math.max(0, ctx.player.volume - 0.05))) });
  keys.register({ id: 'search', keys: ['mod+k', '/'], label: t.search, group: t.app, handler: e => { // (a phone's field is on its page)
    e.preventDefault();
    if (ctx.phone && ctx.page.name !== 'search') { ctx.toSearch = true; ctx.go(TABS.search); return; }
    ctx.closeNow(); // (over that page)
    ctx.emit('focus-search');
  } });
  keys.register({ id: 'back', keys: 'alt+arrowleft', label: t.back, group: t.app, handler: () => ctx.back() });
  keys.register({ id: 'fwd', keys: 'alt+arrowright', label: t.forward, group: t.app, handler: () => ctx.forward() });
  keys.register({ id: 'like', keys: 'alt+shift+b', label: t.like, group: g, handler: () => { const c = ctx.currentTrack(); if (c) ctx.setLiked(c.id, !c.liked); } });

  ctx.route = parseRoute(location.hash);
  histIdx = histMax = history.state?.cm ?? 1; // (reloaded: the entries before it are still the app's)
  ctx.tab = TABS[ctx.route.name] ? ctx.route.name : history.state?.tab ?? tabOf(ctx.route);
  history.replaceState({ ...history.state, cm: histIdx, tab: ctx.tab }, '');
  window.addEventListener('hashchange', onRoute);
  const kept = store.get(SCROLL_KEY), page = isSheet(ctx.route) ? pageUnder() : ctx.route, top = reloaded && kept?.hash === page.hash ? kept.top : 0;
  mountView(page, top, { enter: true });
  if (isSheet(ctx.route)) { scrolls.set(histIdx - 1, top); ctx.sheet.open({ quiet: true }); named(); }
  trackScroll();
  ctx.emit('route', routed());
  ctx.ready = true;
  offerContinue({ atStart: true });
  window.addEventListener('focus', () => offerContinue());
  window.__app = ctx; window.__ready = true;
}
start();
