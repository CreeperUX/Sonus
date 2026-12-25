// The music server client: the Sonus server, or any server speaking the Subsonic API with the OpenSubsonic extensions
// (spec: subsonic.org/pages/api.jsp and opensubsonic.netlify.app), behind the interface's contract (contract.js).
//
// What the server gives and how it maps:
// - The library: every song (search3 with an empty query, paged) and every album (getAlbumList2, paged). Albums and
//   artists keep the server's ids, so they group the way the server groups them (album artist, compilations).
// - Playlists, likes (star / unstar; "Liked Songs" is the starred songs), play counts (scrobble), artwork
//   (getCoverArt), lyrics (getLyricsBySongId, then getLyrics), search (search3), song radio (getSimilarSongs2),
//   artist biographies (getArtistInfo2) live on the server, so every device sees the same.
// - Playback happens here: two <audio> elements play stream URLs. The second one loads the next song before the first
//   ends, so the change of track has no network wait (a few milliseconds of gap remain; true gapless needs a native
//   player).
// - On a server that offers Sonus Connect version 2 (sonusConnect, versions [.., 2]: the Sonus server) what plays, the
//   queue, the order and "stop after current" are the user's one session on the server (api/connect.js,
//   api/session.js, docs/protocol/connect.md): every action here is a command to it, the session's active device plays
//   it, and this browser's <audio> plays only while this browser is that device (it follows the session and reports
//   what really happens). Elsewhere the queue and order are this client's own, and the queue is saved on the server
//   for another device to continue (savePlayQueue / getPlayQueue); with a session that is the session's job (rule 6).
// - Formats a browser cannot decode (DSD, APE, WavPack …) are asked for transcoded (Opus); the server does that with
//   ffmpeg when a transcoding for Opus is configured (it is by default).
// - A play counts once half the song, or four minutes, was really heard (api/heard.js). With Sonus Connect the server
//   counts, by what the devices report; otherwise this client does (scrobble).
//
// Sign-in: Subsonic token authentication, md5(password + salt). The password is not kept: the salt and token are. In
// the desktop app they go to Windows Credential Manager (through the window, see host below), in a browser to local
// storage (sonus.login). The token works like the password for this API, so it is a secret. On a Sonus server there are
// two more ways (views/login.js): with two-step verification on, the password and a code open a web session that makes
// an app password for this browser, kept as salt and token like any password; and the browser sign-in (OpenSubsonic
// apiKeyAuthentication), kept as { server, user, apiKey } and given back to the server on signing out.
import { orderToBar, barToOrder } from './contract.js';
import { lower, parseLyrics } from './lyrics.js';
import { PlayQueue, grouped, rowKeys, around } from './queue.js';
import { createHeard, enough } from './heard.js';
import { createMarks } from './marks.js';
import { md5 } from './md5.js';
import { buildStreamParams, computeLoudnessGain, isMeteredConnection, isPendingLiveTranscodeState } from './quality.js';
import { createAuthApi } from './sonus.js';
import { command, report, heardReport, follow, modeOf, orderOf, startOf, pickerDevices, newDeviceId, validDeviceId, QUIET_ERRORS } from './connect.js';
import { openSession } from './session.js';
import { directMediaUrl, readCover } from './mirror.js';
import { VERSION } from '../version.js';

const API_VERSION = '1.16.1', APP = 'Sonus', PAGE = 500;
const LOGIN_KEY = 'sonus.login', LAST_SERVER_KEY = 'sonus.server';
const LOSSY = new Set(['mp3', 'aac', 'm4a', 'ogg', 'oga', 'opus', 'mpc', 'wma', 'mp2']);
const CODECS = { flac: 'FLAC', mp3: 'MP3', aac: 'AAC', ogg: 'Vorbis', oga: 'Vorbis', opus: 'Opus', ape: "Monkey's Audio", wv: 'WavPack', wav: 'PCM', aif: 'PCM', aiff: 'PCM', wma: 'WMA', mpc: 'Musepack', tta: 'TTA', tak: 'TAK', mp2: 'MP2' };
const ORDERS_SHUFFLE = o => o.startsWith('shuffle');
const shuffled = list => { const out = [...list]; for (let i = out.length - 1; i > 0; i--) { const j = Math.floor(Math.random() * (i + 1)); [out[i], out[j]] = [out[j], out[i]]; } return out; };

// ---------------------------------------------------------------- the stored sign-in
const storage = { get(k) { try { return JSON.parse(localStorage.getItem(k)); } catch { return null; } }, set(k, v) { try { localStorage.setItem(k, JSON.stringify(v)); } catch { /* private mode: this session only */ } }, del(k) { try { localStorage.removeItem(k); } catch { /* nothing kept */ } } };
// The desktop app (desktop/MainForm.cs) answers chrome.webview.postMessage({ id, op, arg }) with { id, result | error }:
// readLogin / writeLogin / deleteLogin (Windows Credential Manager) and deviceName. In a browser there is no host.
const host = (() => {
  const wv = globalThis.chrome?.webview;
  if (!wv || !globalThis.sonusHost) return null;
  let n = 0;
  const waiting = new Map();
  wv.addEventListener('message', e => { const m = e.data; if (m && waiting.has(m.id)) { waiting.get(m.id)(m); waiting.delete(m.id); } });
  return (op, arg) => new Promise((resolve, reject) => {
    const id = ++n;
    waiting.set(id, m => (m.error ? reject(new Error(m.error)) : resolve(m.result)));
    wv.postMessage({ id, op, arg });
  });
})();
let login = null, deviceName = '';
/** Reads the saved sign-in (and, in the desktop app, the computer's name); call once before savedLogin(). */
export async function loadLogin() {
  if (host) {
    try { login = JSON.parse((await host('readLogin')) || 'null'); } catch { login = null; }
    try { deviceName = String(await host('deviceName')); } catch { deviceName = ''; }
  } else login = storage.get(LOGIN_KEY);
  if (!(login?.server && login?.user && ((login?.token && login?.salt) || login?.apiKey))) login = null;
  return login;
}
/** The saved sign-in ({ server, user, salt, token } or { server, user, apiKey }), or null. */
export const savedLogin = () => login;
export const lastServer = () => storage.get(LAST_SERVER_KEY) || '';
/** Where the sign-in is kept: 'credential-manager' (the desktop app) or 'browser'. */
export const loginStorage = () => (host ? 'credential-manager' : 'browser');
async function keepLogin(next) {
  login = next;
  if (host) await host('writeLogin', JSON.stringify(next)); else storage.set(LOGIN_KEY, next);
  storage.set(LAST_SERVER_KEY, next.server);
}
export async function signOut() {
  // an API key is given back: it stops working at once (without the server it stays listed under app passwords)
  if (login?.apiKey) await createAuthApi(login.server).deviceRevoke(login.apiKey).catch(() => {});
  login = null;
  if (host) { try { await host('deleteLogin'); } catch { /* already gone */ } } else storage.del(LOGIN_KEY);
}
/** The client name the server sees (listed under Players, and as who saved the play queue). */
export const clientName = () => {
  let id = storage.get('sonus.device');
  if (!id) { id = Math.random().toString(36).slice(2, 8); storage.set('sonus.device', id); }
  return `${APP} (${deviceName || `浏览器 ${id}`})`;
};
/** This browser profile's Connect device id, made once and kept: a reload, or the next visit, is the same device. */
function connectDeviceId() {
  let id = storage.get('sonus.connect.device');
  if (!validDeviceId(id)) { id = newDeviceId(); storage.set('sonus.connect.device', id); }
  return id;
}
/** How the other devices list this browser: "Edge · Windows", "Safari · iPhone". */
export function browserName() {
  const ua = globalThis.navigator?.userAgent ?? '';
  const browser = /Edg\//.test(ua) ? 'Edge' : /OPR\//.test(ua) ? 'Opera' : /Firefox\//.test(ua) ? 'Firefox' : /Chrome\//.test(ua) ? 'Chrome' : /Safari\//.test(ua) ? 'Safari' : '浏览器';
  const os = /iPhone/.test(ua) ? 'iPhone' : /iPad/.test(ua) ? 'iPad' : /Android/.test(ua) ? 'Android' : /Windows/.test(ua) ? 'Windows' : /Mac OS X/.test(ua) ? 'Mac' : /CrOS/.test(ua) ? 'ChromeOS' : /Linux/.test(ua) ? 'Linux' : '';
  return deviceName || (os ? `${browser} · ${os}` : browser);
}
const deviceKind = () => (/iPad|Tablet/.test(globalThis.navigator?.userAgent ?? '') ? 'tablet' : /iPhone|Android.*Mobile/.test(globalThis.navigator?.userAgent ?? '') ? 'phone' : 'web');

/** "music.example.com", "http://host:4533/", "https://host/rest" → "https://music.example.com", "http://host:4533", "https://host". */
export function normalizeServer(input) {
  let s = String(input ?? '').trim();
  if (!s) return '';
  if (!/^https?:\/\//i.test(s)) s = `${/^(localhost|127\.|10\.|192\.168\.|\[)/.test(s) ? 'http' : 'https'}://${s}`;
  return s.replace(/\/+$/, '').replace(/\/(rest|app)(\/.*)?$/i, '');
}

const ERRORS = {
  43: '登录信息有冲突，请重新登录。', 44: '这个登录已被撤销，请重新登录。',
  10: '请求缺少必要的参数。', 20: '服务器的 Subsonic API 版本太旧。', 30: `${APP} 需要更新才能连接这个服务器。`,
  40: '用户名或密码不正确。', 41: '这个账号不能用 token 登录（例如 LDAP 账号）。', 50: '这个账号没有执行这个操作的权限。', 70: '服务器上找不到这项内容。',
};
// what the methods for smart playlists' rules say (docs/protocol/smart-playlists.md, server/src/library/smart/edit.rs)
const SMART_ERRORS = {
  'the rules take too long': '这些条件要算太久，服务器停了下来。减少条件，或者换一种写法再试。',
  'the server is busy: try again in a moment': '服务器正忙，过一会儿再试。',
  'this smart playlist follows a file': '这个智能歌单跟着服务器上的文件走，不能在这里修改。',
  'not a smart playlist': '这不是智能歌单。',
  'the smart playlist could not be read or written': '服务器读写歌单时出错了，请稍后再试。',
};
const CANNOT_FOLLOW = 'the rules cannot be followed: ';
function failure(err) {
  const said = err?.message ?? '', known = SMART_ERRORS[said] ?? (said.startsWith(CANNOT_FOLLOW) ? `服务器不能按这些规则选歌：${said.slice(CANNOT_FOLLOW.length)}` : null);
  const e = new Error(known ?? ERRORS[err?.code] ?? (said || '服务器拒绝了请求。')); e.code = err?.code; e.refused = true; return e; // (refused: the server answered)
}

function authParams(login, extra = {}) {
  const p = new URLSearchParams(login.apiKey ? { apiKey: login.apiKey, v: API_VERSION, c: clientName(), f: 'json' } : { u: login.user, t: login.token, s: login.salt, v: API_VERSION, c: clientName(), f: 'json' });
  for (const [k, v] of Object.entries(extra)) {
    if (v === undefined || v === null) continue;
    if (Array.isArray(v)) for (const x of v) p.append(k, String(x)); else p.set(k, String(v));
  }
  return p;
}

/** Checks the server and the account; resolves with the sign-in to keep. The password itself is not returned. */
export async function signIn({ server, user, password }) {
  const base = normalizeServer(server);
  if (!base) throw new Error('请填写服务器地址。');
  if (!user) throw new Error('请填写用户名。');
  const salt = Array.from(crypto.getRandomValues(new Uint8Array(8)), b => b.toString(16).padStart(2, '0')).join('');
  const next = { server: base, user: String(user).trim(), salt, token: md5(`${password ?? ''}${salt}`) };
  await ping(next);
  await keepLogin(next);
  return next;
}
async function ping(next) {
  const base = next.server;
  let res;
  try { res = await fetch(`${base}/rest/ping.view?${authParams(next)}`); }
  catch { throw new Error(`连不上 ${base}。检查地址和网络；服务器在外网时需要 HTTPS。`); }
  let body = null;
  try { body = (await res.json())['subsonic-response']; } catch { /* not a Subsonic server */ }
  if (!body) throw new Error(`${base} 不像是音乐服务器（没有 Subsonic API 的回应）。`);
  if (body.status !== 'ok') throw failure(body.error);
}
/**
 * After this account's own password changed (views/account.js): a sign-in kept as md5(password + salt) stops working,
 * so it is made again from the new password, in place (the running client reads the same object); one kept with an
 * app password or an API key (two-step verification, the browser sign-in) still works and stays as it is.
 * Resolves true when the sign-in was made again.
 */
export async function refreshLoginAfterPasswordChange(newPassword) {
  const kept = login;
  if (!kept?.token || !kept?.salt || !newPassword) return false;
  try { await ping(kept); return false; } catch { /* the old password's: made again below */ }
  const salt = Array.from(crypto.getRandomValues(new Uint8Array(8)), b => b.toString(16).padStart(2, '0')).join('');
  const next = { ...kept, salt, token: md5(`${newPassword}${salt}`) };
  await ping(next);
  Object.assign(kept, { salt: next.salt, token: next.token });
  await keepLogin(kept);
  return true;
}
/** Keeps an API key the server handed this browser (the browser sign-in), after checking it works. */
export async function signInWithKey({ server, user, apiKey }) {
  const next = { server: normalizeServer(server), user: String(user ?? '').trim(), apiKey };
  await ping(next);
  await keepLogin(next);
  return next;
}
/** What a server offers before anyone signs in: its OpenSubsonic extensions by name (an empty set for plain Subsonic, or when it cannot be reached). */
export async function serverExtensions(server) {
  try {
    const r = (await (await fetch(`${normalizeServer(server)}/rest/getOpenSubsonicExtensions.view?v=${API_VERSION}&c=${encodeURIComponent(APP)}&f=json`)).json())['subsonic-response'];
    return new Set((r?.openSubsonicExtensions ?? []).map(x => x.name));
  } catch { return new Set(); }
}

// ---------------------------------------------------------------- the client
export function createSubsonicClient({ login = savedLogin(), scrobble = true } = {}) {
  if (!login) throw new Error('还没有登录音乐服务器。');
  const base = login.server, rest = `${base}/rest/`;
  const listeners = new Set();
  const emit = e => { for (const fn of listeners) { try { fn(e); } catch (err) { console.error(err); } } };
  let connection = 'connecting', server = { name: '音乐服务器', version: '' }, extensions = new Set(), versions = new Map();
  const setConnection = s => { if (s !== connection) { connection = s; emit({ type: 'connection', status: s }); } };

  async function call(method, extra, { post = false, signal } = {}) {
    let res;
    try {
      res = post ? await fetch(`${rest}${method}.view`, { method: 'POST', body: authParams(login, extra), signal })
        : await fetch(`${rest}${method}.view?${authParams(login, extra)}`, { signal });
    } catch (err) {
      if (err?.name === 'AbortError') throw err;
      setConnection('offline');
      throw new Error('无法连接到音乐服务器。检查网络，然后重新连接。');
    }
    if (!res.ok) throw new Error(`音乐服务器返回了 ${res.status} ${res.statusText}。`);
    const body = (await res.json())['subsonic-response'];
    if (!body) throw new Error('音乐服务器的回应无法识别。');
    setConnection('online');
    if (body.status !== 'ok') throw failure(body.error);
    return body;
  }
  const mediaUrl = (method, extra) => `${rest}${method}.view?${authParams(login, extra)}&sonusMirror=1`;

  // ---------------------------------------------------------------- the library
  const T = new Map(), A = new Map();          // id → track, id → album
  let library = { tracks: [], albums: [], artists: [] };
  let pls = [];                                // server playlists: { id, name, owner, comment, changed, entries: [songId…], readonly }

  const codecOf = s => {
    const x = lower(s.suffix);
    if (x === 'dsf' || x === 'dff') { const n = Math.round((s.samplingRate || 2822400) / 2822400) * 64; return `DSD${n || 64}`; }
    if (x === 'm4a' || x === 'mp4' || x === 'alac') return s.bitDepth || /alac/i.test(s.contentType ?? '') ? 'ALAC' : 'AAC';
    return CODECS[x] ?? (x ? x.toUpperCase() : '?');
  };
  /** What the user did with a song, as the server has it. */
  const marksOf = s => ({ playCount: s.playCount || 0, lastPlayed: s.played ? Date.parse(s.played) || null : null, liked: !!s.starred, starredAt: s.starred ? Date.parse(s.starred) || 0 : 0 });
  function trackOf(s) {
    const al = A.get(s.albumId), codec = codecOf(s), lossy = LOSSY.has(lower(s.suffix)) && codec !== 'ALAC';
    const albumArtist = al?.artist ?? s.displayAlbumArtist ?? s.albumArtists?.[0]?.name ?? s.artist ?? '未知艺人';
    return {
      id: s.id, title: s.title || s.path?.split(/[\\/]/).pop() || s.id, artist: s.artist || albumArtist, artistId: al?.artistId ?? s.albumArtists?.[0]?.id ?? s.artistId ?? `ar-${lower(albumArtist)}`,
      album: s.album || al?.title || '未知专辑', albumId: s.albumId || `al-${lower(s.album)}`, albumArtist,
      number: s.track || 0, disc: s.discNumber || 1, duration: s.duration || 0, genre: s.genre || s.genres?.[0]?.name || '—', year: s.year || 0,
      codec, bitrate: s.bitRate || 0, sampleRate: s.samplingRate || 0, bitDepth: lossy || codec.startsWith('DSD') ? (codec.startsWith('DSD') ? 1 : 0) : (s.bitDepth || 0), channels: s.channelCount || 2,
      path: s.path || '', size: s.size || 0, added: Date.parse(s.created) || 0, ...marksOf(s),
      replayGain: {
        track: s.replayGain?.trackGain ?? null,
        album: s.replayGain?.albumGain ?? null,
        trackPeak: s.replayGain?.trackPeak ?? null,
        albumPeak: s.replayGain?.albumPeak ?? null,
      }, label: al?.label ?? '', instrumental: false,
      suffix: lower(s.suffix), contentType: s.contentType || '', coverArt: s.coverArt || al?.coverArt || null,
    };
  }
  function albumOf(a) {
    const rt = (a.releaseTypes || []).map(lower);
    const type = rt.includes('compilation') || a.isCompilation ? 'compilation' : rt.includes('ep') ? 'ep' : rt.includes('single') ? 'single' : rt.includes('album') ? 'album' : null;
    return { id: a.id, title: a.name || a.album || '未知专辑', artist: a.artist || a.displayArtist || '未知艺人', artistId: a.artistId || `ar-${lower(a.artist)}`, year: a.year || 0, genre: a.genre || a.genres?.[0]?.name || '—',
      label: a.recordLabels?.[0]?.name ?? '', type, coverArt: a.coverArt || null, trackIds: [] };
  }
  async function paged(method, key, sub, extra) {
    const out = [];
    for (let offset = 0; ; offset += PAGE) {
      const r = await call(method, { ...extra(offset) });
      const page = r[key]?.[sub] ?? [];
      out.push(...page);
      if (page.length < PAGE) return out;
    }
  }
  let reads = 0, readAt = 0; // how often the library was read, and when that began
  async function loadLibrary() {
    readAt = Date.now();
    const albums = await paged('getAlbumList2', 'albumList2', 'album', offset => ({ type: 'alphabeticalByName', size: PAGE, offset }));
    A.clear();
    for (const a of albums) A.set(a.id, albumOf(a));
    let songs = await paged('search3', 'searchResult3', 'song', offset => ({ query: '', songCount: PAGE, songOffset: offset, albumCount: 0, artistCount: 0 }));
    if (!songs.length && albums.length) { // a server whose search3 needs words: read album by album instead
      songs = [];
      for (const a of albums) songs.push(...((await call('getAlbum', { id: a.id })).album?.song ?? []));
    }
    T.clear(); reads++;
    for (const s of songs) { const t = trackOf(s); T.set(t.id, t); }
    group();
  }
  function group() {
    for (const a of A.values()) a.trackIds = [];
    for (const t of T.values()) {
      if (!A.has(t.albumId)) A.set(t.albumId, { id: t.albumId, title: t.album, artist: t.albumArtist, artistId: t.artistId, year: t.year, genre: t.genre, label: '', type: null, coverArt: t.coverArt, trackIds: [] });
      A.get(t.albumId).trackIds.push(t.id);
    }
    const artists = new Map(), albums = [];
    for (const a of A.values()) {
      if (!a.trackIds.length) continue;
      a.trackIds.sort((x, y) => { const p = T.get(x), q = T.get(y); return p.disc - q.disc || p.number - q.number || p.path.localeCompare(q.path); });
      a.year = a.year || Math.max(0, ...a.trackIds.map(id => T.get(id).year));
      a.type = a.type ?? (a.trackIds.length <= 3 ? 'single' : a.trackIds.length <= 6 ? 'ep' : 'album');
      if (!artists.has(a.artistId)) artists.set(a.artistId, { id: a.artistId, name: a.artist, genre: a.genre, albumIds: [] });
      artists.get(a.artistId).albumIds.push(a.id);
      albums.push(a);
    }
    for (const t of T.values()) if (!artists.has(t.artistId)) artists.set(t.artistId, { id: t.artistId, name: t.albumArtist, genre: t.genre, albumIds: [] });
    library = { tracks: [...T.values()], albums, artists: [...artists.values()] };
  }
  const libCopy = () => ({ tracks: library.tracks.map(t => ({ ...t })), albums: library.albums.map(a => ({ ...a, trackIds: [...a.trackIds] })), artists: library.artists.map(a => ({ ...a, albumIds: [...a.albumIds] })) });

  // ---------------------------------------------------------------- playlists
  const isSmart = p => !!p.validUntil; // only a smart playlist's songs are good for a while
  const touched = new Map(); // id → when a playlist was last changed here: a reading that began before that does not know it
  /** A change that was made here, written to the playlist as it is kept now. */
  function keep(id, what) {
    touched.set(id, Date.now());
    const p = pls.find(x => x.id === id);
    if (p) Object.assign(p, what, { changed: Date.now() });
    emitPlaylists();
  }
  async function loadPlaylists() {
    const began = Date.now(), newer = id => (touched.get(id) ?? 0) >= began;
    const list = (await call('getPlaylists')).playlists?.playlist ?? [];
    const next = [];
    for (let i = 0; i < list.length; i += 4) { // four at a time
      next.push(...await Promise.all(list.slice(i, i + 4).map(async p => {
        const d = (await call('getPlaylist', { id: p.id })).playlist ?? {};
        const entries = (d.entry ?? []).map(s => { if (!T.has(s.id)) T.set(s.id, trackOf(s)); return s.id; });
        return { id: p.id, name: p.name, owner: p.owner, comment: p.comment, changed: Date.parse(p.changed) || Date.now(), readonly: !!p.readonly || (p.owner && p.owner !== login.user), smart: isSmart(d), entries };
      })));
    }
    // (made, changed or deleted here meanwhile: as it is here)
    pls = [...next.map(p => (newer(p.id) ? pls.find(x => x.id === p.id) : p)).filter(Boolean), ...pls.filter(p => newer(p.id) && !next.some(x => x.id === p.id))];
  }
  function appPlaylists() {
    const liked = library.tracks.filter(t => t.liked).sort((a, b) => b.starredAt - a.starredAt).map(t => t.id);
    return [
      { id: 'liked', name: '我喜欢的音乐', kind: 'liked', pinned: true, owner: login.user, trackIds: liked, updated: Date.now() },
      { id: 'library', name: '全部歌曲', kind: 'library', pinned: true, owner: server.name, trackIds: library.tracks.map(t => t.id), updated: Date.now(), description: `${base.replace(/^https?:\/\//, '')} 上的整个音乐库` },
      ...pls.map(p => ({ id: p.id, name: p.name, kind: p.readonly ? 'auto' : 'user', smart: !!p.smart, mine: !p.owner || p.owner === login.user, owner: p.owner || login.user, trackIds: [...p.entries], updated: p.changed,
        description: p.comment || (p.owner && p.owner !== login.user ? `${p.owner} 的歌单，只能播放` : undefined) })),
    ];
  }
  const emitPlaylists = () => emit({ type: 'playlists', playlists: appPlaylists() });
  /** One of the user's own playlists. `songs`: its songs are to change, which a smart playlist's rules decide. */
  const own = (id, { songs = true } = {}) => {
    const p = pls.find(x => x.id === id); if (!p) throw new Error('找不到这个歌单。');
    if (p.owner && p.owner !== login.user) throw new Error('这是别人的歌单，只能播放，不能修改。');
    if (p.readonly && (songs || !p.smart)) throw new Error(p.smart ? '智能歌单的歌由规则决定，不能手动增减。' : '这个歌单跟着服务器上的文件走，只能播放，不能修改。');
    return p;
  };
  /** A playlist's songs as the server has them now. */
  const songsOf = async p => ((await call('getPlaylist', { id: p.id })).playlist?.entry ?? []).map(s => { if (!T.has(s.id)) T.set(s.id, trackOf(s)); return s.id; });
  const CHANGED = '这个歌单刚刚在别处改过，现在显示的是新的。请再试一次。';
  /** Before a change that says places: when another device changed the playlist meanwhile, the new one is shown, and nothing is done to it. */
  async function unchanged(p) {
    const now = await songsOf(p);
    if (now.join() === p.entries.join()) return;
    keep(p.id, { entries: now });
    throw new Error(CHANGED);
  }
  /** One change of a playlist after the other: each begins with the songs the one before left. */
  const turns = new Map(); // id → the last change under way
  function inTurn(id, change) {
    const mine = (turns.get(id) ?? Promise.resolve()).catch(() => {}).then(change);
    turns.set(id, mine);
    return mine;
  }
  async function rewrite(p, entries) { await call('createPlaylist', { playlistId: p.id, songId: entries }, { post: true }); keep(p.id, { entries }); }

  // ---------------------------------------------------------------- playback: two <audio> elements, the second loads what comes next
  const audio = [new Audio(), new Audio()];
  const isSameOrigin = (() => { try { return new URL(base, location.href).origin === location.origin; } catch { return false; } })();
  const canUseWebAudio = () => isSameOrigin || extensions.has('sonusRenditions');
  let cur = 0, preloadId = null, ticket = 0, announced = false, transcodeOffsetSec = 0;
  // The song that is on does not play here: { gone: it is not the song (the server could not be reached, rule T9), told: the
  // session is paused on it, so that play pressed from now on means trying it again, rev, play: the session's then }
  let trouble = null;
  let triedMs = null;  // how much of it had been heard when it was tried once more after the network had been away
  let failures = 0;    // without Connect: songs in a row that could not play (rule T8)
  // A reload that seeks once its metadata is in (seekLiveTranscode): where it is going, which is the position until
  // then (the element says 0 meanwhile, and the session would take a 0 from this device, review 4 §2.9).
  let pendingSeekSec = null;
  const el = () => audio[cur];
  const currentPos = (a = el()) => (pendingSeekSec != null && a === el() ? pendingSeekSec : transcodeOffsetSec + (a.currentTime || 0));
  const player = {
    trackId: null, state: 'stopped', error: null, position: 0, duration: null,
    volume: storage.get('sonus.volume') ?? 0.8, muted: false, order: 'default', stopAfterCurrent: false,
    replayGain: storage.get('sonus.replaygain') ?? 'album',
    wifiQuality: storage.get('sonus.quality.wifi') ?? 'auto',
    cellularQuality: storage.get('sonus.quality.cellular') ?? 'auto',
    loudnessLevel: storage.get('sonus.loudness.level') ?? 'off',
    loudnessMode: storage.get('sonus.loudness.mode') ?? 'album',
    alwaysOriginal: !!storage.get('sonus.quality.original'),
    context: null, output: 'default',
  };
  let contextIds = [], pointer = -1, queue = []; // what the queue panel shows: the session's queue, or this browser's own:
  const newQueue = () => new PlayQueue({ has: id => T.has(id), group: (id, order) => (order === 'shuffleAlbums' ? T.get(id)?.albumId : T.get(id)?.path.replace(/[\\/][^\\/]*$/, '')) ?? '' });
  const mine = newQueue();
  mine.order = modeOf(storage.get('sonus.order')); player.order = orderOf(mine.order); // (kept here: with Connect the session has its own)
  const RENDITIONS_TTL_INCOMPLETE_MS = 30_000, RENDITIONS_TTL_COMPLETE_MS = 10 * 60_000;
  const renditionsCache = new Map(), renditionsLoading = new Set(), requestedTiers = new Map();
  let autoDowngradeSteps = 0, smoothTracksSinceDowngrade = 0, waitingSince = 0, waited = false; // waited: this song waited 4.5 s for data (rule S2)
  let behind = 0; // ms waited for data since the session was last told the position
  // The positions this device told and the session has not shown yet; and the session's position while it is one of them. Its
  // clock runs ahead of the sound then, by what the way to the server took and by every wait: nothing to seek for.
  let saidMs = [], ownPlace = null;
  const STALL = 10_000; // ms of waiting for sound after which the server is asked whether it is there, and again each time
  let stallSeenAt = 0;
  let audioCtx = null, dryGainNode = null, wetGainNode = null, boostLimiter = null, audioWired = false;
  let audioCtxSinkId = 'default', audioCtxSinkReady = true;

  const isRenditionsComplete = s => !!s && s.loudness != null && (s.renditions?.length ?? 0) >= (s.sourceLossless ? 4 : 2);
  const getCachedRenditions = id => renditionsCache.get(id)?.data ?? null;
  const isRenditionsFresh = entry => {
    if (!entry) return false;
    const ttl = isRenditionsComplete(entry.data) ? RENDITIONS_TTL_COMPLETE_MS : RENDITIONS_TTL_INCOMPLETE_MS;
    return Date.now() - entry.fetchedAt < ttl;
  };

  function resumeAudioContextIfNeeded() {
    if (!audioCtx) return;
    if (audioCtx.state === 'suspended' || audioCtx.state === 'interrupted') {
      audioCtx.resume().then(() => applyVolume()).catch(() => {});
    }
  }

  globalThis.document?.addEventListener?.('visibilitychange', () => {
    if (globalThis.document.visibilityState === 'visible' && player.state === 'playing') {
      resumeAudioContextIfNeeded();
    }
  });

  /** Creates or resumes AudioContext from a user gesture or playback transition so a suspended/interrupted context never mutes <audio>. */
  function unlockAudioContext() {
    if (!canUseWebAudio()) return;
    if (player.loudnessLevel === 'off' && !audioCtx) return;
    try {
      if (!audioCtx) {
        const Ctx = globalThis.AudioContext || globalThis.webkitAudioContext;
        if (!Ctx) return;
        audioCtx = new Ctx();
        audioCtx.addEventListener?.('statechange', () => {
          if (!audioCtx) return;
          if ((audioCtx.state === 'suspended' || audioCtx.state === 'interrupted') && player.state === 'playing') {
            audioCtx.resume().then(() => applyVolume()).catch(() => {});
          } else if (audioCtx.state === 'running') {
            applyVolume();
          }
        });
        if (player.output !== 'default') {
          if (typeof audioCtx.setSinkId !== 'function') {
            audioCtxSinkReady = false;
            return;
          }
          const targetOutput = player.output;
          audioCtxSinkReady = false;
          audioCtx.setSinkId(targetOutput).then(() => {
            if (player.output === targetOutput) {
              audioCtxSinkId = targetOutput;
              audioCtxSinkReady = true;
              applyVolume();
            }
          }).catch(() => {
            audioCtxSinkReady = false;
          });
        } else {
          audioCtxSinkId = 'default';
          audioCtxSinkReady = true;
        }
      }
      resumeAudioContextIfNeeded();
    } catch { /* fallback: keep <audio>.volume <= 1 */ }
  }

  function wireBoostGraph() {
    if (audioWired || !audioCtx || audioCtx.state !== 'running') return false;
    if (!canUseWebAudio()) return false;
    if (!audioCtxSinkReady || audioCtxSinkId !== player.output) return false;
    if (player.output !== 'default' && typeof audioCtx.setSinkId !== 'function') return false;
    try {
      // Permanent dual-bus graph: dryGain bypasses the compressor completely (lossless untouched when linear <= 1),
      // while wetGain routes positive boosts through boostLimiter. Crossfading gains avoids any topology switch click.
      dryGainNode = audioCtx.createGain();
      wetGainNode = audioCtx.createGain();
      boostLimiter = audioCtx.createDynamicsCompressor();
      boostLimiter.threshold.value = -1;
      boostLimiter.knee.value = 6;
      boostLimiter.ratio.value = 12;
      boostLimiter.attack.value = 0.003;
      boostLimiter.release.value = 0.05;
      dryGainNode.gain.value = 1;
      wetGainNode.gain.value = 0;
      dryGainNode.connect(audioCtx.destination);
      wetGainNode.connect(boostLimiter);
      boostLimiter.connect(audioCtx.destination);
      for (const a of audio) {
        const src = audioCtx.createMediaElementSource(a);
        src.connect(dryGainNode);
        src.connect(wetGainNode);
      }
      audioWired = true;
      return true;
    } catch {
      return false;
    }
  }

  function rampNode(node, target) {
    if (!node || !audioCtx) return;
    const now = audioCtx.currentTime;
    try {
      node.gain.cancelScheduledValues(now);
      node.gain.setTargetAtTime(target, now, 0.015);
    } catch {
      node.gain.value = target;
    }
  }

  function setBoostGain(linear, { fromGesture = false } = {}) {
    const clamped = Math.max(0, Math.min(4, linear));
    if (fromGesture && audioCtx) resumeAudioContextIfNeeded();
    if (clamped > 1.001) {
      if (fromGesture) unlockAudioContext();
      if (!audioWired && !wireBoostGraph()) return false;
    }
    if (!audioWired || !dryGainNode || !wetGainNode || !audioCtx) return false;
    if (clamped <= 1.001) {
      rampNode(dryGainNode, Math.min(1, clamped));
      rampNode(wetGainNode, 0);
    } else {
      rampNode(dryGainNode, 0);
      rampNode(wetGainNode, clamped);
    }
    return true;
  }

  const activeQuality = () => (isMeteredConnection() ? player.cellularQuality : player.wifiQuality);
  const snapshot = () => {
    const away = sess?.state.activeElsewhere;
    const p = {
      ...player,
      context: player.context && { ...player.context },
      where: null,
      remote: null,
      // which song of the list plays, where a list holds it twice (not while it is shuffled, or a song queued by hand plays)
      at: contextIds[pointer] === player.trackId && !ORDERS_SHUFFLE(player.order) ? pointer : null,
      qualitySource: !away && player.trackId && player.state !== 'stopped'
        ? { renditions: getCachedRenditions(player.trackId), requestedTier: requestedTiers.get(player.trackId) ?? null }
        : null,
    };
    if (sess) p.where = sess.state.place();
    // another device plays: the bar's volume is that device's (rule 8)
    if (away) Object.assign(p, { remote: { id: away.id, name: away.name, kind: away.kind }, volume: away.volume ?? 1, muted: !!away.muted });
    return p;
  };
  const pushPlayer = () => { emit({ type: 'player', player: snapshot() }); mediaSession(); };
  const queueEntries = () => [...queue.map(q => ({ ...q, section: 'queue' })), ...contextIds.slice(pointer + 1).map((trackId, i) => ({ id: `c${pointer + 1 + i}:${trackId}`, trackId, section: 'context' }))];
  const pushQueue = () => { emit({ type: 'queue', queue: queueEntries() }); if (player.trackId) saveQueue(); };

  const canPlay = t => {
    if (['dsf', 'dff', 'ape', 'wv', 'tta', 'tak', 'wma', 'mpc', 'aif', 'aiff'].includes(t.suffix)) return false;
    if (t.codec === 'ALAC') return !!el().canPlayType('audio/mp4; codecs="alac"');
    return !t.contentType || el().canPlayType(t.contentType) !== '';
  };
  const streamUrl = (t, timeOffset = 0) => {
    const { params, requestedTier } = buildStreamParams({
      track: t,
      setting: activeQuality(),
      metered: isMeteredConnection(),
      alwaysOriginal: player.alwaysOriginal,
      autoDowngradeSteps,
      serverHasRenditions: extensions.has('sonusRenditions'),
      canPlayTrack: canPlay(t),
      audioEl: el(),
      timeOffset,
    });
    requestedTiers.set(t.id, requestedTier);
    return mediaUrl('stream', params);
  };
  function isPendingLiveTranscode(t) {
    return isPendingLiveTranscodeState({
      track: t,
      requestedTier: t ? requestedTiers.get(t.id) ?? null : null,
      renditions: t ? getCachedRenditions(t.id) : null,
      serverHasRenditions: extensions.has('sonusRenditions'),
      canPlayTrack: t ? canPlay(t) : true,
    });
  }
  function isNonSeekableElement(a, t, targetSec) {
    if (!extensions.has('sonusRenditions')) return false;
    if (transcodeOffsetSec > 0) return true;
    if (a.readyState < 1) return false;
    if (!Number.isFinite(a.duration) || a.duration <= 0) return true;
    if (!a.seekable || a.seekable.length === 0) return true;
    if (isPendingLiveTranscode(t)) {
      const end = a.seekable.end(a.seekable.length - 1);
      if (targetSec > end + 0.5) return true;
    }
    return false;
  }
  function refreshRenditionNow(id) {
    if (!extensions.has('sonusRenditions') || !id || renditionsLoading.has(id)) return;
    renditionsLoading.add(id);
    call('getSonusRenditions', { id: [id] }).then(r => {
      renditionsLoading.delete(id);
      const root = r.sonusRenditions;
      if (!root?.enabled) return;
      const now = Date.now();
      for (const s of root.songs ?? []) {
        if (!s?.id) continue;
        renditionsCache.set(s.id, { data: s, fetchedAt: now });
        if (s.id === player.trackId) { applyVolume(); pushPlayer(); }
      }
    }).catch(() => { renditionsLoading.delete(id); });
  }
  // A retry changes the resource, not the entry. Keep the pending seek across that change, and let
  // a newer seek (including a Connect command) replace it until the new resource has metadata.
  function seekWhenReady(to, checkLive = false) {
    const a = el(), my = ticket;
    const seek = target => {
      const t = T.get(player.trackId);
      if (checkLive && t && isNonSeekableElement(a, t, target)) { seekLiveTranscode(t, target); return; }
      try { a.currentTime = Math.max(0, target - transcodeOffsetSec); } catch { /* not seekable */ }
    };
    if (a.readyState >= 1) { seek(to); return; }
    const waiting = pendingSeekSec != null;
    pendingSeekSec = to;
    if (!waiting) a.addEventListener('loadedmetadata', () => {
      if (a !== el() || my !== ticket || pendingSeekSec == null) return;
      const target = pendingSeekSec;
      pendingSeekSec = null;
      seek(target);
    }, { once: true });
  }
  function seekLiveTranscode(t, to, { autoplay } = {}) {
    const a = el();
    const shouldPlay = autoplay ?? (player.state === 'playing' || player.state === 'loading');
    const target = Math.max(0, to);
    const my = ++ticket;
    pendingSeekSec = null;
    const rend = getCachedRenditions(t.id);
    // "Ready" means a tier's rendition, asked for by tier: a plain transcode URL (no tier: always-original on a format
    // the browser cannot play) never becomes seekable, whatever the cache says (review 4 §2.8)
    const tier = requestedTiers.get(t.id) ?? null;
    const knownReady = tier != null && tier !== 'original' && rend != null && !isPendingLiveTranscode(t);
    // the URL a seek would ask for; only a URL that carries timeOffset starts there (buildStreamParams decides)
    const offset = Math.floor(target);
    const offsetSrc = target >= 1 && !knownReady ? streamUrl(t, offset) : null;
    if (target < 1 || knownReady || !offsetSrc.includes('timeOffset=')) {
      // Rendition is ready (or seeking to 0:00): reload cleanly without timeOffset so normal Range seeking takes over.
      transcodeOffsetSec = 0;
      a.src = offsetSrc ?? streamUrl(t, 0);
      player.position = target;
      emit({ type: 'position', position: target });
      mediaPosition();
      if (target >= 1) seekWhenReady(target);
    } else {
      refreshRenditionNow(t.id);
      transcodeOffsetSec = offset;
      a.src = offsetSrc;
      player.position = offset;
      emit({ type: 'position', position: offset });
      mediaPosition();
      // Safeguard: if the server served a full seekable rendition from 0:00 ignoring timeOffset, drop the offset and seek.
      a.addEventListener('loadedmetadata', () => {
        if (a !== el() || my !== ticket || transcodeOffsetSec <= 0) return;
        const fullDur = t.duration || player.duration || 0;
        if (fullDur > 0 && Number.isFinite(a.duration) && Math.abs(a.duration - fullDur) < 2 &&
            a.seekable?.length > 0 && a.seekable.end(a.seekable.length - 1) > offset + 0.5) {
          transcodeOffsetSec = 0;
          try { a.currentTime = target; } catch { /* ignore */ }
        }
      }, { once: true });
    }
    if (!shouldPlay) return;
    player.state = 'loading'; pushPlayer();
    playCurrent();
  }
  function ensureRenditions(...ids) {
    if (!extensions.has('sonusRenditions')) return;
    const need = [...new Set(ids.filter(id => id && !isRenditionsFresh(renditionsCache.get(id)) && !renditionsLoading.has(id)))];
    if (!need.length) return;
    for (const id of need) renditionsLoading.add(id);
    call('getSonusRenditions', { id: need }).then(r => {
      for (const id of need) renditionsLoading.delete(id);
      const root = r.sonusRenditions;
      if (!root?.enabled) return;
      const now = Date.now();
      let hitCurrent = false;
      for (const s of root.songs ?? []) {
        if (!s?.id) continue;
        renditionsCache.set(s.id, { data: s, fetchedAt: now });
        if (s.id === player.trackId) hitCurrent = true;
      }
      if (hitCurrent) { applyVolume(); pushPlayer(); }
    }).catch(() => {
      for (const id of need) renditionsLoading.delete(id);
    });
  }
  const gain = t => {
    if (!t || player.replayGain === 'off') return 1;
    const g = player.replayGain === 'album' ? t.replayGain.album ?? t.replayGain.track : t.replayGain.track ?? t.replayGain.album;
    return g == null ? 1 : Math.min(1, 10 ** (g / 20)); // an <audio> element cannot go above full volume
  };
  const applyVolume = ({ fromGesture = false } = {}) => {
    const t = T.get(player.trackId);
    let targetScaled;
    if (player.muted) {
      targetScaled = 0;
    } else if (player.loudnessLevel !== 'off') {
      const loudness = t ? getCachedRenditions(t.id)?.loudness ?? null : null;
      const g = computeLoudnessGain({
        level: player.loudnessLevel,
        mode: player.loudnessMode,
        loudness,
        rgAlbum: t?.replayGain?.album ?? null,
        rgTrack: t?.replayGain?.track ?? null,
        rgAlbumPeak: t?.replayGain?.albumPeak ?? null,
        rgTrackPeak: t?.replayGain?.trackPeak ?? null,
        allowBoost: true,
      });
      targetScaled = player.volume * g;
    } else {
      targetScaled = player.volume * gain(t);
    }
    if (audioWired || targetScaled > 1.001) {
      if (setBoostGain(targetScaled, { fromGesture })) {
        for (const a of audio) a.volume = 1;
        return;
      }
    }
    const v = Math.max(0, Math.min(1, targetScaled));
    for (const a of audio) a.volume = v;
  };
  const unload = a => { a.pause(); a.removeAttribute('src'); a.load(); };
  const MEDIA_ERRORS = { 1: '播放被中止', 2: '网络错误', 3: '解码失败', 4: '格式不受支持或文件无法读取' };

  let lastMetered = isMeteredConnection();
  globalThis.navigator?.connection?.addEventListener?.('change', () => {
    const metered = isMeteredConnection();
    if (metered === lastMetered) return;
    lastMetered = metered;
    qualityAnew();
    if (preloadId) { unload(audio[1 - cur]); preloadId = null; }
  });

  /** `again`: the same play of the same song, tried once more. */
  function load(trackId, { autoplay = true, at = 0, again = false } = {}) {
    listen();
    const my = ++ticket;
    trouble = null;
    if (!again) { triedMs = null; waited = false; }
    if (!sess && !again) heard.begin(trackId);
    const t = T.get(trackId);
    waitingSince = 0; transcodeOffsetSec = 0; pendingSeekSec = null;
    Object.assign(player, { trackId, state: autoplay ? 'loading' : 'paused', error: null, position: at, duration: t?.duration || null });
    if (!t) { // added since the library was read, perhaps; what played before does not sound on under it
      unload(audio[0]); unload(audio[1]); preloadId = null; pendingSeekSec = at; pushPlayer(); // (where it is meanwhile)
      meet(trackId).then(known => {
        if (my !== ticket) return;
        if (known) load(trackId, { autoplay: player.state !== 'paused', at: pendingSeekSec ?? at, again: true }); else fail(null, '服务器上没有这首歌');
      }, () => { if (my === ticket) serverGone(); });
      return;
    }
    resumeAudioContextIfNeeded();
    // (one that could not be loaded ahead is loaded anew)
    if (preloadId === trackId && at < 1 && !audio[1 - cur].error) { const old = el(); cur = 1 - cur; unload(old); }
    else {
      unload(audio[1 - cur]);
      const startUrl = streamUrl(t);
      if (at >= 1 && isPendingLiveTranscode(t)) {
        transcodeOffsetSec = Math.floor(at);
        el().src = streamUrl(t, transcodeOffsetSec);
      } else {
        el().src = startUrl;
      }
    }
    preloadId = null; announced = false;
    ensureRenditions(trackId, peekNext());
    if (at > 0 && transcodeOffsetSec === 0) seekWhenReady(at, true);
    applyVolume(); pushPlayer();
    if (autoplay) playCurrent();
  }

  // play() can reject before OR after the element's error event. A new entry invalidates the ticket;
  // a direct retry keeps the ticket (and pending metadata listeners) but changes src.
  async function playCurrent(manual = false) {
    const a = el(), my = ticket, src = a.getAttribute('src');
    const stale = () => my !== ticket || a !== el() || src !== a.getAttribute('src') || player.state === 'error';
    overSaid = null;
    try { await a.play(); }
    catch (err) {
      if (stale() || err?.name === 'AbortError') return;
      if (err?.name !== 'NotAllowedError') { streamFailed(a); return; }
      player.state = 'paused'; pushPlayer(); say('paused');
      if (manual) throw new Error('浏览器没有允许播放：先点一下页面再试。');
      if (sess) emit({ type: 'notice', kind: 'warn', message: '浏览器没有允许自动播放：点一下播放键，就在这里接着放。' });
      return;
    }
    if (stale() || a.paused) return;
    resumeAudioContextIfNeeded();
    failures = 0;
    player.state = 'playing'; pushPlayer(); say('playing');
    if (!announced) {
      announced = true;
      saveQueue({ soon: true });
      if (scrobble) call('scrobble', { id: player.trackId, submission: false }).catch(() => {});
    }
  }

  function streamFailed(a) {
    const src = a.getAttribute('src');
    if (!src || (sess && !soundsHere())) return;
    const direct = directMediaUrl(src);
    if (a !== el()) {
      // Don't touch playback or report a failure on behalf of the *current* Connect key. Retain the
      // preload id even after both attempts fail, so the 250 ms timer doesn't start it over and over.
      if (direct && preloadId) a.src = direct;
      return;
    }
    if (player.state === 'error' || player.state === 'stopped') return;
    if (!direct) { giveUp(a, MEDIA_ERRORS[a.error?.code]); return; }
    // Don't call load(): a failed Range after a long pause is still the very same play and queue entry.
    const at = pendingSeekSec ?? (currentPos() || player.position);
    const autoplay = player.state !== 'paused';
    if (autoplay) player.state = 'loading';
    player.position = at;
    waitingSince = 0;
    a.src = direct;
    if (at > transcodeOffsetSec) seekWhenReady(at);
    pushPlayer();
    if (autoplay) playCurrent();
  }
  /** The audio failed: with a server that answers it is the song; with one that does not, nothing is wrong with it (rule T9).
   *  `stalled`: it only waits, and has for long (a browser whose server is gone may wait for ever and say nothing). */
  async function giveUp(a, detail, stalled = false) {
    const my = ticket, asked = Date.now(), network = a.error?.code === 2, output = /render|output device/i.test(a.error?.message ?? '');
    const answers = await call('ping', {}, { signal: AbortSignal.timeout?.(5000) }).then(() => true, err => !!err?.refused);
    if (my !== ticket || a !== el() || player.state === 'error' || player.state === 'stopped' || (stalled && !waitingSince)) return;
    if (!answers) { serverGone(); return; }
    if (stalled) return;
    if (output) { hold(`声音输出出错，“${titleHere()}”停在这里。`, { gone: true }); return; }
    // the network was away a moment ago and is back: once more from the same place (and again when it has sounded since)
    const sounded = heard.current?.ms ?? 0;
    if ((network || Date.now() - asked > 1000) && (triedMs === null || sounded > triedMs + 3000)) {
      triedMs = sounded;
      load(player.trackId, { autoplay: player.state !== 'paused', at: player.position, again: true });
      return;
    }
    fail(T.get(player.trackId), detail);
  }
  const titleHere = () => T.get(player.trackId)?.title ?? '这首歌';
  const serverGone = () => hold(`连不上服务器，“${titleHere()}”停在这里。`, { gone: true });
  /** The song stays where it is, silent, to be tried again. The session hears "paused" when nothing is wrong with the song,
   *  "failed" when there is; nothing when it is paused already (told that a song it is not playing cannot play, it would move on),
   *  and is not just being told to play. */
  function hold(message, { gone = false } = {}) {
    trouble = { gone, told: !!sess && !sess.state.session.playing && wish !== 'play', rev: sess?.state.session.rev ?? 0, play: sess?.state.session.play };
    Object.assign(player, { state: 'error', error: message });
    el().pause();
    pushPlayer();
    if (gone) { // (what was pressed to play ends here: nothing sounds by itself when the server is back)
      stops++; goesOn = false;
      if (playOut) { wish = 'pause'; wishedAt = picked; owe(ask('pause')); } // (the server has it, or gets it yet, of another song perhaps)
      else if (wish === 'play') wish = moved ? 'place' : null;
    }
    if (!trouble.told) say(gone ? 'paused' : 'failed');
  }
  /** This song cannot play here: with a session the server skips it and says so; without one this does (rule T8). */
  function fail(t, detail) {
    const name = `“${t?.title ?? '这首歌'}”`, cannot = `无法播放${name}：${detail || '未知错误'}`;
    if (sess || player.state === 'paused') { hold(cannot); return; }
    const next = ++failures < 5 ? mine.next() : null;
    if (next != null) {
      emit({ type: 'notice', kind: 'warn', message: `无法播放${name}，已跳到下一首。` });
      goOn(next);
      return;
    }
    hold(failures < 5 ? `无法播放${name}，后面没有歌曲了。` : `无法播放${name}；连续 5 首都无法播放，已停止播放。`);
    failures = 0;
  }
  const strangers = new Map(); // ids the library was read without → the question under way, or its answer when the server has none
  /** A song added since the library was read (a session names it): asked for, and known from then on. Resolves false when the server has none. */
  function meet(id) {
    if (T.has(id)) return Promise.resolve(true);
    if (!strangers.has(id)) strangers.set(id, call('getSong', { id }).then(r => {
      if (!r.song) { strangers.set(id, Promise.resolve(false)); return false; }
      strangers.delete(id);
      const t = trackOf(r.song); T.set(t.id, t);
      emit({ type: 'tracks', tracks: [{ ...t }] });
      return true;
    }).catch(err => { if (err?.refused) { strangers.set(id, Promise.resolve(false)); return false; } strangers.delete(id); throw err; }));
    return strangers.get(id);
  }
  function stop() { transcodeOffsetSec = 0; pendingSeekSec = null; el().pause(); Object.assign(player, { state: 'stopped', position: 0 }); try { el().currentTime = 0; } catch { /* nothing loaded */ } pushPlayer(); }
  /** Another network or setting: the automatic quality begins anew. */
  function qualityAnew() { autoDowngradeSteps = 0; smoothTracksSinceDowngrade = 0; waited = waitingSince > 0; } // (a wait that began before is not held against the new one)
  function stepDown() {
    if (!extensions.has('sonusRenditions') || player.alwaysOriginal || activeQuality() !== 'auto' || autoDowngradeSteps >= (isMeteredConnection() ? 1 : 3)) return;
    autoDowngradeSteps += 1;
    smoothTracksSinceDowngrade = 0;
    if (preloadId) { unload(audio[1 - cur]); preloadId = null; } // loaded ahead in the better quality
  }
  /** What plays after the current song, without moving there (for loading it early). */
  const peekNext = () => (sess ? sess.state.session.next : mine.peek());
  /** Without Connect: this browser's own queue, as the interface shows it. */
  function showMine() {
    contextIds = mine.context; pointer = mine.pointer; queue = mine.manual.map(m => ({ id: m.key, trackId: m.trackId }));
    Object.assign(player, { order: orderOf(mine.order), stopAfterCurrent: mine.stopAfterCurrent });
    pushQueue();
  }
  /** It was changed while a song plays: what was loaded ahead may not be what follows any more. */
  function rearranged() {
    if (preloadId && preloadId !== mine.peek()) { unload(audio[1 - cur]); preloadId = null; }
    showMine(); pushPlayer();
  }
  /** On to the song the queue moved to; null: the end, where the last song waits to be played again (rule T2). */
  function goOn(trackId) { showMine(); if (trackId == null) stop(); else load(trackId); }

  // ---------------------------------------------------------------- what was heard, and who counts it (docs/protocol/connect.md, Plays)
  const heard = createHeard();
  const serverCounts = () => !!sess?.state.can('counts');
  /** Looks where the sound is (a few times a second, and before anything moves). A play that was heard long enough is
   *  counted: by the server, which is told now, or by this client when it has no number for it. */
  function listen() {
    const a = el(), p = heard.current;
    heard.sample(`${cur} ${a.src}`, a.currentTime || 0, { rate: a.playbackRate || 1, paused: a.paused });
    if (!p || p.counted) return;
    const length = T.get(p.trackId)?.duration || (Number.isFinite(a.duration) ? a.duration : 0) || (a.ended ? currentPos(a) : 0);
    if (!enough(p.ms, length * 1000)) return;
    p.counted = true;
    if (p.play !== null) { tellHeard(); return; }
    if (scrobble) call('scrobble', { id: p.trackId, submission: true, time: p.at }).then(() => {
      const t = T.get(p.trackId); if (!t) return;
      t.playCount += 1; t.lastPlayed = p.at; emit({ type: 'tracks', tracks: [{ ...t }] });
    }).catch(() => {});
  }
  /** Tells the server what it does not know yet of the plays that have a number. */
  function tellHeard() {
    if (serverCounts()) for (const p of heard.untold()) { const what = heard.saying(p); if (sess.send(heardReport(what))) heard.told(p, what); }
  }

  /** The data is there again. The session's position moved on meanwhile: it is told, or the next change of it would make this
   *  device jump over as much as it waited. */
  function waitOver() {
    if (waitingSince && player.state === 'playing' && (behind += Date.now() - waitingSince) >= 500) sayPositionAt = Date.now();
    waitingSince = 0;
  }

  for (const a of audio) {
    a.preload = 'auto';
    a.addEventListener('ended', () => {
      if (a !== el()) return;
      // Keep any already-preloaded next song so it starts without a cold gap; the recovered tier takes effect on the song after it.
      if (waited) smoothTracksSinceDowngrade = 0;
      else if (autoDowngradeSteps > 0 && ++smoothTracksSinceDowngrade >= 2) {
        autoDowngradeSteps -= 1;
        smoothTracksSinceDowngrade = 0;
      }
      waitingSince = 0; waited = false;
      resumeAudioContextIfNeeded();
      listen();
      if (sess) { overSaid = say('ended'); return; } // the session says what follows
      const next = mine.next(true);
      if (next != null && mine.order === 'repeatOne') { // the same again, without loading it anew
        heard.begin(next); announced = false;
        const t = transcodeOffsetSec > 0 && T.get(next);
        if (t) { seekLiveTranscode(t, 0, { autoplay: true }); return; }
        a.currentTime = 0; playCurrent(); return;
      }
      goOn(next);
    });
    a.addEventListener('waiting', () => { if (a === el() && !a.paused) waitingSince ||= Date.now(); });
    a.addEventListener('playing', () => { if (a === el()) { waitOver(); resumeAudioContextIfNeeded(); } });
    a.addEventListener('canplay', () => { if (a === el()) waitOver(); });
    a.addEventListener('error', () => { if (a.error) streamFailed(a); }); // src changes clear .error
    a.addEventListener('durationchange', () => { if (a === el() && Number.isFinite(a.duration) && a.duration > 0 && !player.duration) { player.duration = a.duration; pushPlayer(); } });
    // paused or resumed from outside (the system's media controls, a headset button)
    a.addEventListener('pause', () => { if (a === el()) waitingSince = 0; });
    a.addEventListener('pause', () => { if (a === el() && a.paused && !a.error && !a.ended && player.state === 'playing') { player.state = 'paused'; pushPlayer(); pressedOutside('pause'); } });
    a.addEventListener('play', () => { if (a === el() && !a.paused && !a.error && player.state === 'paused') { resumeAudioContextIfNeeded(); player.state = 'playing'; pushPlayer(); pressedOutside('play'); } });
  }
  setInterval(() => {
    listen();
    if (sess && !soundsHere()) {
      // another device plays the session (or none does): its position, moving on while it plays there
      if (player.state !== 'playing') return;
      player.position = sessPosition();
      emit({ type: 'position', position: player.position });
      return;
    }
    if (sess && sayPositionAt && Date.now() >= sayPositionAt && wish === null) { sayPositionAt = 0; if (!el().ended) say('position'); } // a seek done
    if (waitingSince && ['playing', 'loading'].includes(player.state) && Date.now() - Math.max(waitingSince, stallSeenAt) >= STALL) { stallSeenAt = Date.now(); giveUp(el(), '', true); }
    // a song that waits this long is not smooth, and the next one is asked for a step lower: one step for a song (rule S2)
    if (waitingSince && !waited && Date.now() - waitingSince >= 4500) { waited = true; smoothTracksSinceDowngrade = 0; stepDown(); }
    if (player.state !== 'playing') return;
    player.position = currentPos();
    emit({ type: 'position', position: player.position });
    if (sess && Date.now() - saidAt > 30_000) say('position'); // at least every 30 s
    if (Date.now() - savedAt > 30_000) saveQueue({ soon: true }); // the position, for another device
    const d = player.duration || el().duration;
    if (d > 0 && d - player.position < 20 && !preloadId) { // load what comes next while this one plays
      const next = peekNext();
      if (next && next !== player.trackId && T.has(next)) { preloadId = next; ensureRenditions(next); audio[1 - cur].src = streamUrl(T.get(next)); applyVolume(); }
    }
  }, 250);

  // the system's media controls (Windows shows them for the browser or the shell window)
  let mediaTrackId = null;
  function mediaSession() {
    const ms = navigator.mediaSession; if (!ms) return;
    const t = T.get(player.trackId);
    if (t && mediaTrackId !== t.id) {
      mediaTrackId = t.id;
      const art = A.get(t.albumId)?.coverArt ?? t.coverArt;
      try {
        const metadata = new MediaMetadata({ title: t.title, artist: t.artist, album: t.album });
        ms.metadata = metadata;
        // Media Session has no image-error callback. Resolve (and retry) here, giving the OS only pixels.
        if (art) readCover(mediaUrl('getCoverArt', { id: art, size: 512 })).then(img => {
          if (ms.metadata !== metadata) return;
          const canvas = document.createElement('canvas'); canvas.width = canvas.height = 512;
          canvas.getContext('2d').drawImage(img, 0, 0, 512, 512);
          metadata.artwork = [{ src: canvas.toDataURL(), sizes: '512x512' }];
        }).catch(() => {});
      } catch { /* an older engine */ }
    }
    ms.playbackState = player.state === 'playing' ? 'playing' : player.state === 'paused' ? 'paused' : 'none';
    mediaPosition();
  }
  /** The system's controls draw their own progress from this (set on every change of state, and after a seek). */
  function mediaPosition() {
    const d = player.duration;
    try { if (d > 0 && Number.isFinite(d)) navigator.mediaSession?.setPositionState?.({ duration: d, position: Math.min(d, Math.max(0, player.position || 0)), playbackRate: 1 }); } catch { /* an older engine */ }
  }
  if (navigator.mediaSession) {
    const on = (action, fn) => { try { navigator.mediaSession.setActionHandler(action, fn); } catch { /* not supported */ } };
    on('play', () => api.resume()); on('pause', () => api.pause()); on('nexttrack', () => api.next()); on('previoustrack', () => api.previous());
    on('seekto', e => api.seek(e.seekTime));
    on('seekbackward', e => api.seek(player.position - (e.seekOffset || 10))); on('seekforward', e => api.seek(player.position + (e.seekOffset || 10)));
    on('stop', () => api.pause());
  }

  // ---------------------------------------------------------------- output devices: what the browser can reach
  let outputs = [{ id: 'default', name: '系统默认设备', kind: 'computer', state: 'connected', detail: '跟随 Windows 的默认输出' }];
  async function refreshOutputs() {
    if (!navigator.mediaDevices?.enumerateDevices || !el().setSinkId) return;
    try {
      const devices = (await navigator.mediaDevices.enumerateDevices()).filter(d => d.kind === 'audiooutput' && d.deviceId && d.deviceId !== 'default' && d.label);
      const kind = n => (/headphone|耳机|airpods|buds|bluetooth|蓝牙/i.test(n) ? 'headphones' : /usb|dac|hdmi|spdif|speaker|扬声器/i.test(n) ? 'speaker' : 'computer');
      outputs = [outputs[0], ...devices.map(d => ({ id: d.deviceId, name: d.label, kind: kind(d.label), state: 'available', detail: '浏览器音频输出' }))]
        .map(o => ({ ...o, state: o.id === player.output ? 'connected' : 'available' }));
      emit({ type: 'outputs', outputs: outputs.map(o => ({ ...o })) });
    } catch { /* keep the default */ }
  }
  navigator.mediaDevices?.addEventListener?.('devicechange', refreshOutputs);

  // ---------------------------------------------------------------- the play queue on the server: continue on another device
  let savedAt = 0, saveT = 0;
  function queueForServer() {
    if (!player.trackId) return null;
    const before = contextIds.slice(0, pointer + 1);
    if (before.at(-1) !== player.trackId) before.push(player.trackId); // playing a queued song
    const ids = [...before, ...queue.map(q => q.trackId), ...contextIds.slice(pointer + 1)], from = Math.max(0, before.length - 100);
    return { id: ids.slice(from, from + 500), current: player.trackId, position: Math.round((player.position || 0) * 1000) };
  }
  function saveQueue({ soon = false } = {}) {
    if (sess) return; // with a session the server keeps it (rule 6)
    clearTimeout(saveT);
    saveT = setTimeout(() => { const q = queueForServer(); if (!q) return; savedAt = Date.now(); call('savePlayQueue', q, { post: true }).catch(() => {}); }, soon ? 0 : 1500);
  }
  // closing the window: the position as it is (a beacon still goes out while the page unloads)
  addEventListener('pagehide', () => {
    if (sess) { leaveSession(); return; }
    const q = queueForServer(); if (q && player.state !== 'stopped') navigator.sendBeacon?.(`${rest}savePlayQueue.view`, authParams(login, q));
  });
  // back from the browser's page cache: the connection was closed on the way out
  addEventListener('pageshow', e => { if (e.persisted && versions.get('sonusConnect')?.includes(2)) location.reload(); });
  async function remoteQueue() {
    if (sess) return null; // the session is the user's, on the server: nothing to offer
    const r = (await call('getPlayQueue')).playQueue;
    if (!r?.entry?.length || !r.current) return null;
    for (const s of r.entry) if (!T.has(s.id)) T.set(s.id, trackOf(s));
    return { trackIds: r.entry.map(e => e.id), current: r.current, position: (r.position ?? 0) / 1000, changed: Date.parse(r.changed) || 0, changedBy: r.changedBy || '', mine: r.changedBy === clientName() };
  }

  // ---------------------------------------------------------------- Sonus Connect version 2: the user's one session
  let sess = null;              // the session's connection (api/session.js), on a server that offers version 2
  let engKey = null;            // the session entry this browser's <audio> has loaded
  let loadedSaid = false, saidAt = 0, sayPositionAt = 0;
  let pending = [];             // what ended here while the connection was down (this device plays on): said when it is back
  // Play, pause and a seek pressed here are done here when the server cannot be told, or does not answer soon. What was pressed
  // last ('play', 'pause', or 'place' after a seek alone) then stands, whatever an older session says, while the connection is
  // away, while the server is told at its return, and while one of our own commands is unanswered. When none of these is so, the
  // session is right.
  let wish = null, telling = null, owed = 0;
  let moved = false;            // sought here, too, while the connection was away
  let line = Promise.resolve(), inLine = 0; // commands that wait for the connection, or for the telling, in their order
  let welcomed = null;          // the session as the last `welcome` brought it, before this device said anything
  let soundedThen = false;      // something sounded here then
  let stops = 0;                // how often the music stopped here by itself (rule T9): what was asked for before has ended with it
  let unheard = null;           // the last command for a song without an answer, as it was pressed: the server may have done it
  let playOut = false;          // the server is being told that it plays here: sent, and not answered yet
  let songOut = null;           // the last command for a song that was sent, until its answer
  let goesOn = false;           // a song was asked for here on a dead connection, and nobody knows whether the server heard it
  let picked = 0, songsSent = 0; // the commands for another song: pressed, and sent
  let wishedAt = 0;             // `picked` when play or pause was pressed last
  let overSaid = null;          // the song that ended here last: whether the server was told (or will be, at the welcome)
  const presses = { play: 0, seek: 0 };
  let lastPress = null;         // 'play' or 'pause'
  const SONGS = ['next', 'previous', 'jump', 'playContext']; // the commands that go to a song
  let sentVolume = null;
  const here = () => !!sess?.state.isActive && !sess.replaced; // another tab of this browser may be this device now
  const sounds = () => ['playing', 'loading'].includes(player.state) && !el().ended;
  const sessPosition = () => sess.state.positionAt(sess.state.serverNow()) / 1000;
  /** A goodbye: the session stops at once if it played here. */
  function leaveSession() { listen(); tellHeard(); sess.close(); sess = null; }

  function startSession() {
    if (sess || !versions.get('sonusConnect')?.includes(2)) return;
    const wsUrl = `${rest}connect.view?${authParams(login, { protocol: 2 })}`.replace(/^http/, 'ws');
    sess = openSession({
      url: () => wsUrl, deviceId: connectDeviceId(), name: browserName(), kind: deviceKind(), client: `Sonus ${VERSION} (web)`,
      volume: () => ({ volume: player.volume, muted: player.muted }),
      // this device was the active one and still plays (a short network loss)
      resume: st => {
        saidMs = [];
        if (!st.isActive || !engKey || !player.trackId) return null;
        const positionMs = Math.round((currentPos() || player.position || 0) * 1000);
        saidMs = [positionMs]; // (this device's own word, too: no reason to go there when the welcome says it)
        return { rev: st.session.rev, key: engKey, playing: player.state === 'playing' || player.state === 'loading', positionMs };
      },
      onConnection: status => {
        if (status === 'online') { sentVolume = null; sayVolume(); } // (the session: onChange, `welcome`)
        if (status === 'replaced') { // another tab of this browser is this device now: this one is silent
          wish = null; silence();
          Object.assign(player, { state: player.trackId ? 'paused' : 'stopped' }); pushPlayer();
          emit({ type: 'notice', kind: 'info', message: '这个浏览器的另一个标签页接管了播放。在这里按播放就回到这个标签页。' });
        }
        emit({ type: 'devices', devices: devices() });
      },
      onChange: (what, st) => {
        if (what.volume) { // another device changed this one's volume (rule 8)
          if (what.volume.muted !== undefined) setMutedHere(what.volume.muted);
          if (what.volume.volume !== undefined) setVolumeHere(what.volume.volume);
        }
        // errors that answer a command come back to the caller; the others (a song this device could not play) are said here
        if (what.error && (what.error.ref == null || what.error.code === 'unplayable') && !QUIET_ERRORS.has(what.error.code)) emit({ type: 'notice', kind: what.error.code === 'unplayable' ? 'warn' : 'error', message: what.error.message || '服务器拒绝了这个操作。' });
        if (what.welcome) { welcomed = st.session; soundedThen = sounds(); rejoin(); } else if (what.session || what.queue) applySession();
        if (what.welcome && st.can('marks')) marks.from(st.serverNow(readAt));
        if (what.marks || what.welcome) lookForMarks();
        if (what.devices || what.session) { emit({ type: 'devices', devices: devices() }); if (!here()) pushPlayer(); }
      },
    });
  }

  let appliedRev = -1, appliedQueueRev = -1;
  let followed = null; // how the session played when it was last followed
  /** The session changed: its queue is shown; this browser's audio follows it while this is the active device, and is
   *  silent otherwise (the device playback leaves stops at once, rule 4). */
  function applySession(force = false, { follow: following = true, sought = false } = {}) {
    const st = sess.state, s = st.session, q = st.queue;
    if (!st.queueReady) return; // the queue message comes first: wait for it when the session names a newer one
    if (!force && s.rev === appliedRev && q.queueRev === appliedQueueRev) return;
    const before = followed;
    appliedRev = s.rev; appliedQueueRev = q.queueRev; followed = s;
    listen();
    if (s.playing && !here() || !s.current) { wish = null; moved = false; } // another device sounds
    // begun again by a command, and paused here: it plays, and the answer to the seek brings its place
    if (wish === 'place' && el().paused && s.playing && s.current.key === engKey && before && s.play !== before.play) { wish = null; moved = false; saidMs = []; }
    if (here() && s.current && serverCounts() && (wish === null || s.current.key === engKey)) heard.begin(s.current.trackId, s.play);
    contextIds = q.order; pointer = q.pointer; queue = q.manual.map(m => ({ id: m.key, trackId: m.trackId }));
    Object.assign(player, { order: orderOf(s.mode), stopAfterCurrent: s.stopAfterCurrent, context: s.context ? { kind: s.context.kind, id: s.context.id, label: s.context.label } : null });
    emit({ type: 'queue', queue: queueEntries() });
    if (s.current?.trackId) {
      const soon = [s.current.trackId, ...queueEntries().slice(0, 19).map(e => e.trackId)];
      ensureRenditions(...soon);
      for (const id of soon) if (!T.has(id)) meet(id).then(known => { if (known) { emit({ type: 'queue', queue: queueEntries() }); pushPlayer(); } }, () => {}); // (added since the library was read)
    }
    if (wish !== null && engKey !== null) pushPlayer(); // (as it is, until the session has heard of it)
    else if (!here()) showElsewhere(s); else if (following) followHere(s, before, sought); else pushPlayer();
    tellHeard();
  }
  /** The connection is there, or there again. What ended here meanwhile is said first. When nobody played, paused or sought in
   *  the session since this device last followed it, what this device does now is what is true, and is said; otherwise it follows. */
  function rejoin() {
    const s = sess.state.session;
    const same = here() && engKey !== null && s.current?.key === engKey;
    const over = same ? pending.filter(r => r.key === engKey) : [];
    if (pending.length && !over.length) overSaid = false; // (it is not told: this is not the active device now)
    pending = [];
    // paused here, then a song was picked, and the server had heard both: it plays
    if (wish === 'pause' && wishedAt !== picked && here() && s.playing && s.current?.key !== engKey) wish = null;
    // the server had heard it, and the session stopped at the new song because this device was away
    if (goesOn && sounds() && wish !== 'pause' && engKey !== null && s.current && s.current.key !== engKey && stoppedWithoutUs(s)) wish = 'play';
    goesOn = false;
    // it plays a song that was asked for before the music stopped here
    if (unheard && unheard.stops !== stops && wish !== 'play' && here() && s.playing && engKey !== null && s.current?.key !== engKey) { wish = 'pause'; wishedAt = picked; }
    unheard = null;
    if (over.length ? wish !== 'pause' : same && !moved && s.playing === (wish === 'play')) wish = null; // (as it was pressed here: the `resume` said so)
    moved = false;
    if (wish !== null && !over.length) { applySession(true); if (wish !== null) telling = tell(wish).finally(() => { telling = null; if (sess?.connected) wish ??= 'place'; settle(); }); return; } // (followed once more after it, also when the wish ended meanwhile)
    const left = same && ['playing', 'positionMs', 'at', 'play'].every(k => s[k] === followed?.[k]);
    if (same && (over.length || left)) {
      applySession(true, { follow: false });
      for (const r of over) sess.send(report(r.event, r.key, r.positionMs, s.rev), true);
      if (over.length) { if (wish !== null) owe(ask('pause')); return; } // (the next song waits, then)
      if (player.state === 'error') { if (trouble?.gone) say('paused'); else if (trouble && !trouble.told) say('failed'); }
      else if (el().ended) { if (s.playing) say('ended'); } // (it was said to a connection that was dead already; the songs are over: the place is the start)
      else if (player.state !== 'loading') say(player.state === 'playing' ? 'playing' : 'paused');
    } else applySession(true);
  }
  /** Nobody plays, and this device was the last that did. */
  const stoppedWithoutUs = s => !s.playing && !s.activeDevice && s.lastDevice?.id === sess.state.deviceId;
  /** The server is told what was pressed here meanwhile: what the person hears goes on, where it is, also when another device has
   *  the session paused, and a pause stays one. Each command with the rev it was decided on, and decided again when that is no
   *  longer the session's; at last without one (a device that keeps sending). Not when another device plays by now. */
  async function tell(what) {
    for (let tries = 0; tries < 8 && sess?.connected; tries++) {
      const s = sess.state.session, me = sess.state.deviceId, other = !!s.activeDevice && s.activeDevice !== me;
      if (!s.current || (other && (s.playing || what !== 'play'))) return;
      let rev = tries < 5 ? s.rev : undefined, r = { ok: true };
      if (s.current.key === engKey) {
        const positionMs = Math.max(0, Math.round(currentPos() * 1000));
        ownWord(positionMs); r = await sess.request(command('seek', { positionMs, rev })); if (rev !== undefined) rev = r.rev;
      }
      if (overSaid && el().ended) return; // it ended meanwhile, and the session goes on from there
      if (what === 'play' && !['play', 'pause'].includes(wish)) return; // it stopped here meanwhile
      if (r.ok && sess && (what === 'play' || (what === 'pause' && s.activeDevice))) {
        playOut = what === 'play';
        r = await sess.request(other ? command('transfer', { to: me, play: true, rev }) : command(what, { rev }));
        playOut = false;
      }
      if (r.ok && what === 'play' && overSaid === false && el().ended) say('ended'); // (it was not this device's to say when it ended)
      if (r.code !== 'stale') return;
    }
  }
  const ownWord = positionMs => { saidMs = [...saidMs.slice(-4), positionMs]; };
  /** One of our own commands for something that is done here already: until it is answered, that stands. */
  function owe(asked) { owed++; asked.finally(() => { owed--; settle(); }); }
  function settle() {
    if (wish === null || telling || owed || !sess?.connected) return;
    const sought = moved; // (the answer to the place, and to what was asked for after it, may have come together)
    wish = null; moved = false; applySession(true, { sought });
    if (here()) sayPositionAt = Date.now() + 500;
  }
  function silence() {
    listen(); heard.leave(); trouble = null;
    if (engKey || el().getAttribute('src')) { ++ticket; unload(audio[0]); unload(audio[1]); }
    engKey = null; preloadId = null; transcodeOffsetSec = 0; pendingSeekSec = null;
  }
  function showElsewhere(s) {
    silence();
    const t = s.current && T.get(s.current.trackId);
    Object.assign(player, {
      trackId: s.current?.trackId ?? null, state: !s.current ? 'stopped' : s.playing ? 'playing' : 'paused', error: null,
      position: sessPosition(), duration: s.durationMs > 0 ? s.durationMs / 1000 : t?.duration || null,
    });
    pushPlayer();
  }
  function engineNow() {
    const a = el();
    const state = !engKey ? 'none' : player.state === 'error' ? (trouble?.told ? 'held' : 'error') : a.ended ? 'ended' : player.state === 'loading' ? 'loading' : player.state === 'playing' ? 'playing' : 'paused';
    return { key: engKey, trackId: player.trackId, state, position: currentPos(a) * 1000 };
  }
  /** The active device's audio made to match the session: the current entry loaded, the position (when more than 1.5 s
   *  off), playing or paused, the next song preloaded. */
  function followHere(s, before = null, sought = false) {
    if (trouble && (!s.playing || s.play > trouble.play)) trouble.told = true; // (a higher number: the same song begins once more)
    else if (trouble?.gone && !trouble.told && s.rev !== trouble.rev) { trouble.rev = s.rev; say('paused'); } // it was said of a session that had changed meanwhile
    const answered = saidMs.indexOf(s.positionMs);
    if (answered >= 0) { ownPlace = { at: s.at, positionMs: s.positionMs }; saidMs.splice(0, answered + 1); }
    const plan = follow(s, sess.state.deviceId, engineNow(), sess.state.positionAt(sess.state.serverNow()));
    // While it is loading, the session's clock goes ahead of it: only a place that somebody went to is gone to, and the start of the
    // song when it begins again (unless it is there: what the clock is ahead by would be missing). `sought`: a place was gone to here
    // already, and the session has heard of it.
    if (player.state === 'loading' && !plan.load && !plan.stop && before?.playing && s.playing && before.current?.key === s.current.key
      && Math.abs(s.positionMs - (before.play === s.play && !sought ? before.positionMs + s.at - before.at : currentPos() * 1000)) > 1500) plan.seek = sessPosition() * 1000;
    if (ownPlace?.at === s.at && ownPlace.positionMs === s.positionMs) delete plan.seek; // (both: a seek may come in the same millisecond)
    if (plan.stop) { silence(); Object.assign(player, { trackId: null, state: 'stopped', position: 0, error: null }); pushPlayer(); return; }
    if (plan.load) {
      engKey = plan.load.key; loadedSaid = false; saidMs = [];
      if (!serverCounts()) heard.begin(plan.load.trackId);
      load(plan.load.trackId, { autoplay: plan.load.play, at: plan.load.at / 1000 });
      if (!plan.load.play && player.state !== 'error') whenLoaded(() => say('paused'));
      return;
    }
    if (plan.idle) {
      // the song ended here and the session stopped there (the end of the queue, stop after current)
      if (!s.playing && el().ended) Object.assign(player, { state: 'paused', position: sessPosition() });
      if (!s.playing && player.state === 'error') player.position = sessPosition(); // (somebody may have moved it: it is tried again from there)
      pushPlayer(); return;
    }
    const a = el();
    let liveSought = false;
    if (plan.seek !== undefined) {
      const to = plan.seek / 1000;
      const curTrack = T.get(player.trackId);
      if (curTrack && isNonSeekableElement(a, curTrack, to)) {
        seekLiveTranscode(curTrack, to, { autoplay: plan.play ? true : plan.pause ? false : undefined });
        liveSought = true;
        sayPositionAt = Date.now() + 500;
      } else {
        seekWhenReady(to);
        player.position = to; emit({ type: 'position', position: player.position }); sayPositionAt = Date.now() + 500;
      }
    }
    if (plan.play && !liveSought) { resumeAudioContextIfNeeded(); player.state = 'loading'; playCurrent(); }
    if (plan.pause) { a.pause(); player.state = 'paused'; player.position = liveSought ? player.position : (currentPos(a) || player.position); say('paused'); }
    if (plan.preload && plan.preload !== preloadId && T.has(plan.preload)) { preloadId = plan.preload; audio[1 - cur].src = streamUrl(T.get(plan.preload)); applyVolume(); }
    else if (!plan.preload && preloadId) { unload(audio[1 - cur]); preloadId = null; }
    pushPlayer();
  }
  function whenLoaded(fn) { const a = el(), key = engKey; if (a.readyState >= 1) fn(); else a.addEventListener('loadedmetadata', () => { if (a === el() && engKey === key) fn(); }, { once: true }); }
  /** What this browser's audio really did, for the session (the active device only), with `loaded` for a new entry. */
  function say(event) {
    if (!sess || !here() || !engKey) return false;
    listen();
    behind = 0;
    const key = engKey, a = el(), at = (player.state === 'error' ? player.position : currentPos(a)) * 1000;
    if (!sess.connected) { // an ending is kept for when the connection is back; how things are is said then, as they are then
      if (event === 'ended' || event === 'failed') pending.push({ event, key, positionMs: at });
      return true;
    }
    const send = (ev, extra) => {
      const p = serverCounts() && ev !== 'loaded' && heard.current?.play != null && heard.current.ms > 0 ? heard.current : null, what = p && heard.saying(p);
      if (sess.send(report(ev, key, at, sess.state.session.rev, { ...extra, heard: what ?? undefined }), ev === 'ended' || ev === 'failed') && p) heard.told(p, what);
    };
    send(event);
    if (['position', 'playing', 'paused'].includes(event)) saidMs = [...saidMs.slice(-4), Math.max(0, Math.round(at))];
    // (after how it plays, so that the session that answers knows that; a song that is over needs no more words)
    if (!loadedSaid && event !== 'failed' && event !== 'ended') {
      loadedSaid = true;
      const t = T.get(player.trackId), d = Number.isFinite(a.duration) && a.duration > 0 ? a.duration : t?.duration;
      send('loaded', { durationMs: d ? d * 1000 : undefined, now: t ? { title: t.title, artist: t.artist, album: t.album, albumId: t.albumId, coverArt: A.get(t.albumId)?.coverArt ?? t.coverArt } : undefined });
    }
    saidAt = Date.now();
    return true;
  }
  /** This device's own volume, for the others' pickers (on every change). */
  function sayVolume() {
    if (!sess?.connected) return;
    const v = Math.round(player.volume * 1000) / 1000, key = `${v}|${player.muted}`;
    if (key === sentVolume) return;
    sentVolume = key; sess.send({ type: 'device', volume: v, muted: player.muted });
  }
  function setVolumeHere(v, { fromGesture = false } = {}) { player.volume = Math.max(0, Math.min(1, v)); if (v > 0) player.muted = false; storage.set('sonus.volume', player.volume); applyVolume({ fromGesture }); pushPlayer(); sayVolume(); }
  function setMutedHere(m) { player.muted = m; applyVolume(); pushPlayer(); sayVolume(); }

  // a volume slider dragged while another device plays: the latest value, at most every 100 ms
  let volumeWanted = null, volumeTimer = 0, volumeFailed = 0;
  function remoteVolume(device, v) {
    volumeWanted = { device: device.id, volume: Math.max(0, Math.min(1, v)), muted: v > 0 && device.muted ? false : undefined };
    if (volumeTimer) return;
    const send = () => { const w = volumeWanted; volumeWanted = null; if (!w) { volumeTimer = 0; return; } cmd('volume', w).catch(err => { if (Date.now() - volumeFailed > 10_000) emit({ type: 'notice', kind: 'error', message: err.message }); volumeFailed = Date.now(); }); volumeTimer = setTimeout(send, 100); };
    send();
  }
  const pausedSince = as => as.presses !== presses.play && lastPress === 'pause';
  /** A command goes out. */
  function sent(action, fields) {
    const answer = sess.request(command(action, fields));
    if (SONGS.includes(action)) { songOut = answer; answer.finally(() => { if (songOut === answer) songOut = null; }); }
    return answer;
  }
  /** A command for the session (connect.md, Commands), and its answer. It waits a moment for the connection, and until the server
   *  has been told that it plays here (the next song is to be heard here, too), in one line with the others that wait. What is
   *  about the music heard here is dropped when another device plays by then. `as`: only when the session the new connection
   *  began with is still as it was then, by its rev, or because nobody has played, paused, sought or gone to a song since. (Not
   *  the session of now: this device has told what plays here, and others in the line went before.) */
  async function ask(action, fields, { as } = {}) {
    const made = () => (typeof fields === 'function' ? fields() : fields);
    const until = Date.now() + 3000, alone = soundsHere(), songs = songsSent, song = SONGS.includes(action), stopsThen = as?.stops ?? stops;
    const entry = () => sess?.state.session.current?.key, about = alone && engKey !== null ? engKey : entry();
    const first = action === 'seek' ? songOut : null, pressed = picked;
    const before = () => action === 'seek' && (songs !== songsSent || (first && picked !== pressed) || (sess?.connected && entry() !== about)); // (it is about the song before)
    if (first) await first; // (its answer says whether this is still about the song it was pressed for; what is pressed next does not wait for that)
    if (sess?.connected && !as && !first && (action === 'volume' || (!telling && !inLine))) return before() ? { ok: true } : sent(action, made());
    const turn = line.then(async () => {
      if (!sess?.connected && !(await sess?.ready(Math.max(0, until - Date.now())))) return [{ ok: false, code: 'away', message: '正在重新连接服务器，稍后再试。' }];
      if (telling) await telling;
      if (alone && sess?.connected && sess.state.session.playing && !here() && ['play', 'pause', 'seek', 'next', 'previous'].includes(action)) return [{ ok: true }];
      if (before() || (action === 'play' && stopsThen !== stops)) return [{ ok: true }];
      if (song && stopsThen !== stops) return [{ ok: false, code: 'stopped', message: '服务器没有回应。' }];
      if (as && sess?.connected) {
        const was = welcomed, paused = pausedSince(as);
        if (was.rev !== as.rev && !((song || ['play', 'pause', 'seek'].includes(action)) && was.at <= Math.min(as.now, sess.state.serverNow(as.here)))) { // (also by this connection's word of the server's clock: what was known of it at the press may have been old)
          const f = made(), s = sess.state.session, done = {
            play: was.playing, pause: !was.playing, seek: was.positionMs === f?.positionMs, jump: was.current?.key === f?.entry, mode: was.mode === f?.mode,
            playContext: was.playing && was.context?.id === f?.context?.id && was.context?.kind === f?.context?.kind && (!f?.startId || was.current?.trackId === f.startId),
          }[action];
          // (it was done, and the session stopped because this device was away: the new song is to be heard here when the old one
          // still was, unless paused since)
          if (song && as.sounded && soundedThen && stoppedWithoutUs(s) && (was.play !== as.play || was.current?.key !== as.key)) return [paused ? { ok: true } : sess.request(command('play', { rev: s.rev }))];
          return [{ ok: !!done, code: 'changed', message: '服务器没有回应。' }];
        }
        if (song && paused && soundsHere()) { // (paused since: the new song waits)
          songsSent++; wish = 'pause'; wishedAt = picked; const asked = sent(action, made()); owe(sess.request(command('pause'))); return [asked];
        }
      }
      if (song) songsSent++;
      return [sess ? sent(action, made()) : { ok: false, code: 'offline', message: '未连接到服务器。' }]; // (sent: the next one's turn)
    });
    inLine++; line = turn.then(() => { inLine--; }, () => { inLine--; });
    return (await turn)[0];
  }
  /** A refusal is thrown (stale and notActive are not: the session moved on, and what it is now is on its way). */
  const refused = r => { if (!r.ok && !QUIET_ERRORS.has(r.code)) throw new Error(r.message || '服务器拒绝了这个操作。'); };
  /** A command, when there is a session: true then. Unanswered, the connection is gone and there is a new one: it is sent once
   *  more when the session is still as it was, so nothing is done twice, and nobody's later press undone. Else, unless the
   *  session is what was asked for, the person is told. */
  async function cmd(action, fields) {
    if (!sess) return false;
    if (SONGS.includes(action)) picked++;
    const s = sess.state.session, as = { rev: s.rev, play: s.play, key: s.current?.key, now: sess.state.serverNow(), here: Date.now(), presses: presses.play, stops };
    let r = await ask(action, fields);
    const unanswered = () => ['timeout', 'offline', 'away'].includes(r.code);
    if (unanswered() && r.code !== 'away' && sess && !sess.replaced && action !== 'volume') {
      if (SONGS.includes(action) && soundsHere()) unheard = as;
      as.sounded = sounds();
      r = await ask(action, fields, { as });
      // away for longer, or again, and it may have been done: seen at the `welcome`
      if (unanswered() && SONGS.includes(action) && soundsHere()) unheard = as;
      if (unanswered() && soundsHere() && sounds() && SONGS.includes(action) && !pausedSince(as) && wish !== 'pause') goesOn = true;
    }
    refused(r);
    return true;
  }
  /** This device has the sound: the session says so, or it plays by itself. */
  const soundsHere = () => here() || (wish !== null && !sess.replaced);
  /** Play, pause or a seek pressed here, with a session. The session does it; on the device that has the sound `byItself` does,
   *  at once when the server cannot be told now, or after 3 s without an answer, unless the same was pressed again since. */
  async function press(action, fields, byItself) {
    const kind = action === 'seek' ? 'seek' : 'play', n = ++presses[kind], songs = picked, alone = soundsHere();
    if (kind === 'play') lastPress = action;
    const doIt = () => {
      if (kind === 'play') { wish = action; wishedAt = songs; } else wish ??= 'place';
      ownWord(fields?.positionMs ?? Math.max(0, Math.round(currentPos() * 1000)));
      if (kind === 'seek') moved = true;
      if (action === 'play' && !sess.connected) sess.reconnect(); // (now, not when the time between two tries is over)
      return byItself();
    };
    if (alone && (!sess.connected || wish !== null || telling)) {
      const done = doIt();
      if (sess.connected || inLine) owe(ask(action, fields)); // (in its place behind the others; else it is told at the welcome)
      return done;
    }
    if (!alone) { await cmd(action, fields); return; }
    const asked = ask(action, fields);
    const r = await Promise.race([asked, new Promise(answer => { setTimeout(answer, 3000, null); })]);
    if (r && !['offline', 'timeout', 'away'].includes(r.code)) { refused(r); return; }
    if (!r) owe(asked);
    if (sess && n === presses[kind] && (action !== 'pause' || songs === picked) && soundsHere()) await doIt(); // (a pause: not when a song was picked since)
  }
  /** Paused or played not by this page (the system, a headset): done already. */
  function pressedOutside(action) {
    if (sess && soundsHere() && (wish !== null || !sess.connected)) { press(action, undefined, () => {}); return; }
    say(action === 'play' ? 'playing' : 'paused');
    if (sess && here()) { presses.play++; lastPress = action; wish = action; wishedAt = picked; owe(ask(action)); } // (a report is refused when the session has just changed)
  }
  /** What a server that does not arrange albums and folders itself is sent (connect.md, Albums and folders); undefined: nothing. */
  function arranged(mode, ids, startId, startIndex) {
    if (sess.state.can('arrange') || !grouped(mode)) return undefined;
    const q = newQueue(); q.order = mode;
    q.start(ids, startId ?? null, false, null, startIndex ?? null);
    return q.context;
  }
  function devices() {
    if (!sess) return [];
    const t = T.get(player.trackId) ?? null;
    return pickerDevices(sess.state, { hereKind: deviceKind(), volumeHere: player.volume, mutedHere: player.muted, title: t?.title ?? sess.state.session.now?.title ?? null })
      .map(d => ({ ...d, connected: sess.connected }));
  }

  // ---------------------------------------------------------------- staying in step with other clients
  // Likes and plays made elsewhere (rule L1): the server says when there are some, and which, on its Connect
  const marks = createMarks({
    ask: async since => {
      const was = reads, { sonusMarks } = await call('getSonusMarks', { since });
      if (was !== reads) throw new Error('the library was read anew meanwhile'); // (and is asked about again after that)
      return sonusMarks;
    },
    use: ({ song = [] }, skip) => {
      const changed = [];
      for (const m of song) {
        const t = T.get(m.id); if (!t || skip(m.id)) continue;
        const now = marksOf(m);
        if (Object.keys(now).every(k => now[k] === t[k])) continue;
        changed.push({ ...Object.assign(t, now) });
      }
      if (changed.length) { emit({ type: 'tracks', tracks: changed }); emitPlaylists(); }
    },
  });
  const lookForMarks = () => { if (sess?.state.can('marks')) marks.want(); };
  function showLiked(trackId, liked, at) {
    const t = T.get(trackId); if (!t) return;
    t.liked = liked; t.starredAt = at;
    emit({ type: 'tracks', tracks: [{ ...t }] }); emitPlaylists();
  }
  const liking = new Map(); // id → a like under way: { want, is, at (as the server has it), done }

  let refreshedAt = 0;
  async function refresh() {
    refreshedAt = Date.now();
    const before = library.tracks.length;
    try {
      const scan = (await call('getScanStatus').catch(() => null))?.scanStatus;
      if (scan && typeof scan.count === 'number' && scan.count !== before) { renditionsCache.clear(); await loadLibrary(); emit({ type: 'library', library: libCopy(), changed: true }); }
      await loadPlaylists(); emitPlaylists();
    } catch (err) { console.warn('refresh failed', err); }
    lookForMarks();
  }
  const lookAgain = () => { if (Date.now() - refreshedAt > 60_000) refresh(); };
  window.addEventListener('focus', lookAgain);
  globalThis.document?.addEventListener?.('visibilitychange', () => { if (document.visibilityState === 'visible') lookAgain(); }); // (a phone's browser has no focus event)
  setInterval(() => { if (document.visibilityState === 'visible') refresh(); }, 10 * 60_000);

  // ---------------------------------------------------------------- the contract
  const api = {
    capabilities: { replayGain: true },
    async connect() {
      const r = await call('ping');
      try { for (const x of (await call('getOpenSubsonicExtensions')).openSubsonicExtensions ?? []) { extensions.add(x.name); versions.set(x.name, x.versions ?? []); } } catch { /* plain Subsonic */ }
      // Even a same-origin stream can redirect off-origin. Without anonymous CORS Web Audio silently
      // outputs zeroes instead of raising an error we can retry. Leave legacy non-CORS servers alone.
      if (canUseWebAudio()) {
        for (const a of audio) if (!a.getAttribute('src')) a.crossOrigin = 'anonymous';
      }
      const name = [...extensions].some(x => x.startsWith('sonus')) ? 'Sonus' : r.type ? r.type[0].toUpperCase() + r.type.slice(1) : 'Subsonic';
      server = { name, version: `${name} ${r.serverVersion ?? ''}`.trim(), api: r.version };
      return { ...server };
    },
    async library() { await loadLibrary(); await loadPlaylists(); refreshedAt = Date.now(); refreshOutputs(); startSession(); return libCopy(); },
    async playlists() { return appPlaylists(); },
    player: snapshot,
    queue: queueEntries,
    outputs: () => outputs.map(o => ({ ...o })),
    subscribe(fn) { listeners.add(fn); return () => listeners.delete(fn); },
    about: () => ({ player: server.version || server.name, plugin: `Subsonic API ${server.api ?? API_VERSION}${extensions.size ? ' + OpenSubsonic' : ''}` }),
    account: () => ({ server: base, user: login.user, client: clientName(), kind: login.apiKey ? 'key' : 'token' }),
    /** The server's OpenSubsonic extensions by name (known after connect). */
    extensions: () => new Set(extensions),
    /**
     * Whether this account is an admin, as the Subsonic API says (`getUser`'s `adminRole`): only to show the way to the
     * admin area before the web session is opened, which checks it again (docs/sonus-admin.md 6.2). False when unknown.
     */
    isAdmin: () => call('getUser', { username: login.user }).then(r => r?.user?.adminRole === true).catch(() => false),
    async signOut() { if (sess) leaveSession(); renditionsCache.clear(); renditionsLoading.clear(); requestedTiers.clear(); transcodeOffsetSec = 0; unload(audio[0]); unload(audio[1]); await signOut(); },
    loginStorage,
    refresh,
    /** The <audio> element playing now (diagnostics and acceptance checks). */
    mediaElement: () => el(),

    async play({ context, trackId, shuffle, index }) {
      unlockAudioContext();
      const list = context.trackIds.filter(id => T.has(id));
      if (!list.length) return;
      const what = { kind: context.kind, id: context.id, label: context.label };
      // the place of the copy that was picked, among the songs that are left
      const at = context.trackIds[index] === trackId ? context.trackIds.slice(0, index).filter(id => T.has(id)).length : null;
      if (sess) {
        const { ids, startIndex } = startOf(list, trackId, at);
        if (!shuffle && !ORDERS_SHUFFLE(player.order)) ensureRenditions(...ids.slice(startIndex ?? 0, (startIndex ?? 0) + 20));
        else if (trackId) ensureRenditions(trackId); // the rest as the server shuffles it (applySession)
        await cmd('playContext', () => ({ // (made when it is sent: what the server can do is known then)
          context: what, ids, startId: trackId, startIndex: sess.state.can('startIndex') ? startIndex : undefined, shuffle: shuffle ? true : undefined,
          order: arranged(shuffle && !ORDERS_SHUFFLE(player.order) ? 'shuffleTracks' : modeOf(player.order), ids, trackId, startIndex),
        }));
        return;
      }
      failures = 0;
      const song = mine.start(list, trackId ?? null, !!shuffle, null, at);
      storage.set('sonus.order', orderOf(mine.order)); // (`shuffle` may have changed it)
      player.context = what;
      ensureRenditions(...mine.context.slice(mine.pointer, mine.pointer + 20));
      goOn(song);
    },
    async pause() {
      const byItself = () => { if (player.state === 'playing' || player.state === 'loading') { el().pause(); player.state = 'paused'; player.position = currentPos() || player.position; pushPlayer(); saveQueue({ soon: true }); } };
      if (sess) await press('pause', undefined, byItself); else byItself();
    },
    async resume() {
      unlockAudioContext();
      const byItself = async () => {
        failures = 0;
        if (!player.trackId) { if (mine.manual.length) goOn(mine.next()); return; } // nothing but songs queued by hand (rule P6)
        if (player.state === 'error') { load(player.trackId, { at: player.position, again: true }); return; }
        if (player.state === 'stopped' || !el().getAttribute('src')) { load(player.trackId); return; }
        player.state = 'playing'; pushPlayer();
        await playCurrent(true);
      };
      if (!sess) { await byItself(); return; }
      if (sess.replaced) { sess.reconnect(); await cmd('play'); } // this tab takes the device back
      else await press('play', undefined, byItself);
      // The session that answers has a song that failed here tried again (followHere), with `playing` true there before the
      // sound starts; one that was playing all the while has nothing new to say.
      if (sess && here() && player.state === 'error' && sess.state.session.playing) load(player.trackId, { at: player.position, again: true });
    },
    async next() { unlockAudioContext(); if (await cmd('next')) return; failures = 0; goOn(mine.next()); },
    async previous() { unlockAudioContext(); if (await cmd('previous')) return; failures = 0; const song = player.position > 3 ? null : mine.previous(); if (song == null) await api.seek(0); else goOn(song); },
    async previousTrack() { unlockAudioContext(); if (await cmd('previous', { force: true })) return; failures = 0; const song = mine.previous(); if (song == null) await api.seek(0); else goOn(song); },
    around: () => around(sess ? { context: contextIds, pointer, manual: queue, order: sess.state.session.mode, currentKey: sess.state.session.current?.key } : mine),
    async seek(s) {
      unlockAudioContext();
      const byItself = () => {
        const to = Math.max(0, Math.min(player.duration ?? Infinity, s));
        const curTrack = T.get(player.trackId);
        if (curTrack && isNonSeekableElement(el(), curTrack, to)) {
          seekLiveTranscode(curTrack, to);
          saveQueue();
          if (to < (player.duration ?? 0) - 20 && preloadId) { unload(audio[1 - cur]); preloadId = null; }
          return;
        }
        seekWhenReady(to);
        player.position = to; emit({ type: 'position', position: to }); saveQueue(); mediaPosition();
        if (to < (player.duration ?? 0) - 20 && preloadId) { unload(audio[1 - cur]); preloadId = null; } // seeking back: load the next one again later
      };
      if (sess) await press('seek', { positionMs: Math.max(0, Math.round(s * 1000)) }, byItself); else byItself();
    },
    async setVolume(v) {
      const away = sess?.state.activeElsewhere;
      if (away) { remoteVolume(away, v); return; } // rule 8: the device that plays
      if (sess) { setVolumeHere(v, { fromGesture: true }); return; }
      player.volume = Math.max(0, Math.min(1, v)); if (v > 0) player.muted = false; storage.set('sonus.volume', player.volume); applyVolume({ fromGesture: true }); pushPlayer(); },
    async setMuted(m) {
      const away = sess?.state.activeElsewhere;
      if (away) { await cmd('volume', { device: away.id, muted: m }); return; }
      if (sess) { setMutedHere(m); return; }
      player.muted = m; applyVolume(); pushPlayer(); },
    async setOrder(order) {
      if (sess) {
        const mode = modeOf(order), list = appPlaylists().find(p => p.id === player.context?.id)?.trackIds ?? [], inList = new Set(list), inQueue = new Set(contextIds);
        const own = [...list.filter(id => inQueue.has(id)), ...contextIds.filter(id => !inList.has(id))]; // as the list has them, as far as it is known here
        await cmd('mode', { mode, order: contextIds.length ? arranged(mode, own, contextIds[pointer]) : undefined });
        return;
      }
      mine.setOrder(modeOf(order)); storage.set('sonus.order', order);
      rearranged();
    },
    async setStopAfterCurrent(on) { if (await cmd('stopAfterCurrent', { on: !!on })) return; mine.stopAfterCurrent = !!on; rearranged(); },
    async setReplayGain(mode) { player.replayGain = mode; storage.set('sonus.replaygain', mode); applyVolume(); pushPlayer(); },
    async setWifiQuality(q) {
      player.wifiQuality = q; storage.set('sonus.quality.wifi', q);
      qualityAnew();
      if (preloadId) { unload(audio[1 - cur]); preloadId = null; }
      pushPlayer();
    },
    async setCellularQuality(q) {
      player.cellularQuality = q; storage.set('sonus.quality.cellular', q);
      qualityAnew();
      if (preloadId) { unload(audio[1 - cur]); preloadId = null; }
      pushPlayer();
    },
    async setLoudnessLevel(level) {
      player.loudnessLevel = level; storage.set('sonus.loudness.level', level);
      applyVolume({ fromGesture: true }); pushPlayer();
    },
    async setLoudnessMode(mode) { player.loudnessMode = mode; storage.set('sonus.loudness.mode', mode); applyVolume({ fromGesture: true }); pushPlayer(); },
    async setAlwaysOriginal(on) {
      player.alwaysOriginal = !!on; storage.set('sonus.quality.original', player.alwaysOriginal);
      qualityAnew();
      if (preloadId) { unload(audio[1 - cur]); preloadId = null; }
      pushPlayer();
    },
    // ---- Sonus Connect version 2 (contract.js, ConnectClient): the user's devices, and moving playback between them
    /** True while this client shows the user's session on the server (the server offers version 2). */
    connected: () => !!sess,
    /** The devices for the picker: this browser first ({ id, name, kind, canPlay, volume, muted, active, self, status, connected }). */
    devices,
    /** Moves playback to that device (rule 4): the one it leaves stops. This browser included ("play here"). */
    async transfer(deviceId) {
      if (deviceId === sess?.state.deviceId) {
        unlockAudioContext();
        if (sess.replaced) sess.reconnect();
      }
      await cmd('transfer', { to: deviceId });
    },
    /** Any device's volume (rule 8): this one's here, another's through the server. */
    async setDeviceVolume(deviceId, volume, muted) {
      if (sess && deviceId !== sess.state.deviceId && volume !== undefined && muted === undefined) { remoteVolume(sess.state.devices.find(x => x.id === deviceId) ?? { id: deviceId }, volume); return; } // a slider
      if (!sess || deviceId === sess.state.deviceId) { if (muted !== undefined) setMutedHere(muted); if (volume !== undefined) setVolumeHere(volume, { fromGesture: true }); return; }
      await cmd('volume', { device: deviceId, volume, muted });
    },

    async setOutput(id) {
      if (!el().setSinkId) throw new Error('这个浏览器不能切换输出设备。');
      const o = outputs.find(x => x.id === id); if (!o) return;
      outputs = outputs.map(x => (x.id === id ? { ...x, state: 'connecting' } : x)); emit({ type: 'outputs', outputs: outputs.map(x => ({ ...x })) });
      try {
        const sink = id === 'default' ? '' : id;
        if (audioWired && audioCtx && typeof audioCtx.setSinkId !== 'function' && id !== 'default') {
          throw new Error('已启用音量均衡正向提升，当前浏览器无法在运行时切换 Web Audio 输出设备；请刷新页面后再切换输出设备。');
        }
        await Promise.all(audio.map(a => a.setSinkId(sink)));
        if (audioCtx) {
          if (typeof audioCtx.setSinkId === 'function') {
            audioCtxSinkReady = false;
            await audioCtx.setSinkId(sink);
            audioCtxSinkId = id;
            audioCtxSinkReady = true;
          } else {
            audioCtxSinkReady = id === 'default';
            if (id === 'default') audioCtxSinkId = 'default';
          }
        }
      }
      catch (err) { outputs = outputs.map(x => (x.id === id ? { ...x, state: 'error', detail: err?.message || '无法使用' } : x)); emit({ type: 'outputs', outputs: outputs.map(x => ({ ...x })) }); throw new Error(`无法切换到 ${o.name}：${err?.message || '设备不可用'}`); }
      player.output = id;
      outputs = outputs.map(x => ({ ...x, state: x.id === id ? 'connected' : x.state === 'unavailable' ? x.state : 'available', detail: x.id === id ? o.detail : x.detail }));
      emit({ type: 'outputs', outputs: outputs.map(x => ({ ...x })) }); pushPlayer();
    },

    async queueAdd(trackIds, { next = false } = {}) {
      if (await cmd('add', { ids: trackIds.filter(id => T.has(id)), next: !!next })) return;
      mine.add(trackIds, !!next);
      rearranged();
    },
    async queueMove({ order, keys, section }) {
      if (await cmd('move', { order, keys, manual: section === 'queue' })) return;
      mine.move(order, keys, section === 'queue');
      rearranged();
    },
    async queueRemove(ids) { if (await cmd('remove', { entries: ids })) return; mine.remove(ids); rearranged(); },
    async queueClear(section) { if (await cmd('clear', { manual: section === 'queue' })) return; mine.clear(section === 'queue'); rearranged(); },
    async playQueueEntry(entryId) {
      unlockAudioContext();
      if (await cmd('jump', { entry: entryId })) return;
      const song = mine.jump(entryId);
      if (song != null) { failures = 0; goOn(song); }
    },

    /** Shown at once; when the server refuses it, back as it was (rule L6). A change of mind meanwhile is sent after it. */
    async setLiked(trackId, liked) {
      const t = T.get(trackId); if (!t) return;
      const now = liking.get(trackId);
      if (now) { now.want = liked; showLiked(trackId, liked, liked ? Date.now() : 0); await now.done; return; }
      if (t.liked === liked) return;
      const c = { want: liked, is: t.liked, at: t.starredAt };
      liking.set(trackId, c);
      showLiked(trackId, liked, liked ? Date.now() : 0);
      c.done = marks.own(trackId, async () => {
        try {
          while (c.is !== c.want) { const to = c.want; await call(to ? 'star' : 'unstar', { id: trackId }); c.is = to; c.at = to ? Date.now() : 0; }
          if ((T.get(trackId)?.liked ?? c.is) !== c.is) showLiked(trackId, c.is, c.at); // (the library was read anew meanwhile)
        } catch (err) { showLiked(trackId, c.is, c.at); throw err; }
        finally { liking.delete(trackId); }
      });
      await c.done;
    },
    async playlistCreate(name, trackIds = []) {
      const r = await call('createPlaylist', { name, songId: trackIds }, { post: true });
      let id = r.playlist?.id;
      if (!id) { await loadPlaylists(); id = [...pls].filter(p => p.name === name).sort((a, b) => b.changed - a.changed)[0]?.id; } // an older server answers without the playlist
      else { pls.push({ id, name, owner: login.user, comment: '', changed: Date.now(), readonly: false, entries: [...trackIds] }); touched.set(id, Date.now()); }
      emitPlaylists();
      return appPlaylists().find(p => p.id === id) ?? { id, name, kind: 'user', trackIds: [...trackIds], updated: Date.now() };
    },
    async playlistRename(id, name) { own(id, { songs: false }); await call('updatePlaylist', { playlistId: id, name }, { post: true }); keep(id, { name }); },
    async playlistDelete(id) { own(id, { songs: false }); await call('deletePlaylist', { id }, { post: true }); pls = pls.filter(p => p.id !== id); keep(id); },
    // smart playlists' rules (the server's own methods, extension `sonusSmartPlaylists`)
    canEditSmart: () => extensions.has('sonusSmartPlaylists'),
    /** Reads one playlist again: the server picks a smart playlist's songs anew when it is read. */
    async playlistReload(id) {
      const p = pls.find(x => x.id === id), d = (await call('getPlaylist', { id })).playlist;
      if (!p || !d || !pls.includes(p)) return;
      const entries = (d.entry ?? []).map(s => { if (!T.has(s.id)) T.set(s.id, trackOf(s)); return s.id; });
      if (entries.join() === p.entries.join()) return;
      p.entries = entries; p.changed = Date.parse(d.changed) || Date.now(); emitPlaylists();
    },
    async smartRules(id) {
      const s = (await call('getSonusSmartPlaylist', { id })).sonusSmartPlaylist, p = pls.find(x => x.id === id);
      if (p && !p.smart) { p.smart = true; emitPlaylists(); } // one that was never filled: its rules cannot be followed
      return s;
    },
    async smartPreview({ id, rules }, signal) {
      const p = (await call('previewSonusSmartPlaylist', { id, rules }, { post: true, signal })).sonusSmartPreview;
      return { count: p.songCount, duration: p.duration, trackIds: p.songId ?? [] };
    },
    async smartSave({ id, name, comment, public: shared, rules }) {
      const about = { name, comment, public: shared };
      let saved = null;
      if (rules !== undefined) { saved = (await call('saveSonusSmartPlaylist', { id, ...about, rules }, { post: true })).sonusSmartPlaylist; id = saved.id; }
      else if (Object.values(about).some(v => v !== undefined)) await call('updatePlaylist', { playlistId: id, ...about }, { post: true });
      // saved is saved: when its songs cannot be read now, they are when its page opens
      const was = pls.find(p => p.id === id), d = await call('getPlaylist', { id }).then(r => r.playlist, () => null) ?? { name: name ?? saved?.name ?? was?.name, owner: was?.owner, comment: comment ?? saved?.comment ?? was?.comment, entry: null };
      const entries = d.entry === null ? was?.entries ?? [] : (d.entry ?? []).map(s => { if (!T.has(s.id)) T.set(s.id, trackOf(s)); return s.id; });
      const next = { id, name: d.name, owner: d.owner || login.user, comment: d.comment, changed: Date.now(), readonly: true, smart: true, entries };
      const at = pls.findIndex(p => p.id === id);
      if (at < 0) pls.push(next); else pls[at] = next;
      touched.set(id, Date.now());
      emitPlaylists();
      return appPlaylists().find(p => p.id === id);
    },
    async playlistAdd(id, trackIds) {
      if (id === 'liked') { for (const t of trackIds) await api.setLiked(t, true); return; }
      own(id);
      await inTurn(id, async () => {
        const p = own(id);
        await call('updatePlaylist', { playlistId: id, songIdToAdd: trackIds }, { post: true });
        keep(id, { entries: await songsOf(p).catch(() => [...p.entries, ...trackIds]) }); // (as the server has it: another device may have changed it, too)
      });
    },
    /** `at`: the places of these songs in the playlist (one of two copies); without them every copy goes. Resolves with
     *  what takes it back: these songs at their places again, whatever has changed since. */
    async playlistRemove(id, trackIds, { at } = {}) {
      if (id === 'liked') { for (const t of trackIds) await api.setLiked(t, false); return async () => { for (const t of trackIds) await api.setLiked(t, true); }; }
      own(id);
      return inTurn(id, async () => {
        const p = own(id);
        await unchanged(p);
        const before = p.entries;
        if (at && !trackIds.every((t, i) => t !== undefined && before[at[i]] === t)) throw new Error(CHANGED);
        const drop = new Set(at ?? before.flatMap((t, i) => (trackIds.includes(t) ? [i] : []))), indices = [...drop].sort((a, b) => a - b);
        if (!indices.length) return undefined;
        await call('updatePlaylist', { playlistId: id, songIndexToRemove: indices }, { post: true });
        keep(id, { entries: before.filter((_, i) => !drop.has(i)) });
        return () => inTurn(id, async () => {
          const now = own(id), entries = [...await songsOf(now)];
          for (const i of indices) entries.splice(Math.min(i, entries.length), 0, before[i]);
          await rewrite(now, entries);
        });
      });
    },
    /** The songs at the places `from` now stand before the one at `before` (null: at the end). */
    async playlistMove(id, from, before = null) {
      const shown = own(id).entries;
      await inTurn(id, async () => {
        const p = own(id);
        await unchanged(p);
        if (p.entries !== shown) { // another change of it was under way: the same rows, where they are now
          const was = rowKeys(shown), now = new Map(rowKeys(p.entries).map((k, i) => [k, i])), place = i => now.get(was[i]);
          from = from.map(place); if (before !== null) before = place(before);
          if (before === undefined || from.includes(undefined)) throw new Error(CHANGED);
        }
        const moving = new Set(from), at = before ?? p.entries.length, kept = i => !moving.has(i);
        await rewrite(p, [...p.entries.filter((_, i) => i < at && kept(i)), ...p.entries.filter((_, i) => moving.has(i)), ...p.entries.filter((_, i) => i >= at && kept(i))]);
      });
    },

    // artwork: the server scales it; the URL is the same every time (a fixed salt), so the browser's cache keeps it
    artworkNow: (albumId, size = 600) => { const art = A.get(albumId)?.coverArt; return art ? mediaUrl('getCoverArt', { id: art, size }) : null; },
    artwork(albumId) { return Promise.resolve(api.artworkNow(albumId)); },
    /** Null or none: the server says there are none. When it could not be asked this fails (rule L4). */
    async lyrics(trackId, signal) {
      const t = T.get(trackId); if (!t) return null;
      if (extensions.has('songLyrics')) {
        try {
          const list = (await call('getLyricsBySongId', { id: trackId }, { signal })).lyricsList?.structuredLyrics ?? [];
          const pick = list.find(l => l.synced && l.line?.length) ?? list.find(l => l.line?.length);
          // OpenSubsonic: a positive offset shows the lyrics sooner (as the Windows app reads it)
          if (pick) return pick.synced ? pick.line.map(l => ({ time: Math.max(0, (l.start ?? 0) / 1000 - (pick.offset ?? 0) / 1000), text: l.value ?? '' })) : pick.line.map(l => ({ text: l.value ?? '' }));
        } catch (err) { if (!err?.refused) throw err; }
      }
      const r = await call('getLyrics', { artist: t.artist, title: t.title }, { signal }).catch(err => { if (!err?.refused) throw err; return null; });
      return parseLyrics(r?.lyrics?.value ?? '');
    },
    async search(query) {
      const q = String(query ?? '').trim(); if (!q) return { tracks: [], albums: [], artists: [], playlists: [] };
      const has = s => lower(s).includes(lower(q));
      const playlists = appPlaylists().filter(p => has(p.name)).map(p => p.id);
      try {
        const r = (await call('search3', { query: q, songCount: 200, albumCount: 60, artistCount: 30 })).searchResult3 ?? {};
        const artistIds = new Set(library.artists.map(a => a.id));
        return {
          tracks: (r.song ?? []).map(s => s.id).filter(id => T.has(id)),
          albums: (r.album ?? []).map(a => a.id).filter(id => A.get(id)?.trackIds.length),
          artists: (r.artist ?? []).map(a => a.id).filter(id => artistIds.has(id)),
          playlists,
        };
      } catch (err) {
        if (connection === 'offline') throw err;
        return { // the server refused the words: search what is loaded here
          tracks: library.tracks.filter(t => has(t.title) || has(t.artist) || has(t.album)).map(t => t.id),
          albums: library.albums.filter(a => has(a.title) || has(a.artist)).map(a => a.id),
          artists: library.artists.filter(a => has(a.name)).map(a => a.id), playlists,
        };
      }
    },
    /** The queue saved on the server (by another device, or by this one last time), or null. */
    remoteQueue,
    /** When this client last saved its queue to the server (ms). */
    queueSavedAt: () => savedAt,
    /** Takes over a saved queue: its song at its position, paused unless `autoplay`. */
    continueQueue(q, label, { autoplay = false } = {}) {
      const ids = q.trackIds.filter(id => T.has(id)); if (!ids.includes(q.current)) return;
      const pointer = ids.indexOf(q.current); // (in the order it was played in: a shuffled one is not shuffled again)
      mine.restore({ context: ids, source: ids, places: ids.map((_, i) => i), pointer, manual: [], current: q.current, currentKey: `c${pointer}:${q.current}` });
      player.context = { kind: 'queue', id: 'continue', label };
      showMine(); load(q.current, { autoplay, at: q.position });
    },
    /** A radio from a song: the song, then up to 50 similar ones (getSimilarSongs2; without Last.fm on the server,
     *  songs of the same artist or genre from the library). */
    async similar(trackId) {
      let ids = [];
      try { ids = ((await call('getSimilarSongs2', { id: trackId, count: 50 })).similarSongs2?.song ?? []).map(s => { if (!T.has(s.id)) T.set(s.id, trackOf(s)); return s.id; }); }
      catch (err) { if (connection === 'offline') throw err; }
      if (!ids.length) { const t = T.get(trackId); ids = shuffled(library.tracks.filter(x => x.id !== trackId && (x.artistId === t?.artistId || x.genre === t?.genre))).slice(0, 50).map(x => x.id); }
      return [trackId, ...ids.filter(id => id !== trackId)];
    },
    /** The artist's biography and Last.fm page (getArtistInfo2), or null. */
    async artistInfo(artistId, signal) {
      const r = (await call('getArtistInfo2', { id: artistId }, { signal }).catch(err => { if (err?.name === 'AbortError') throw err; return null; }))?.artistInfo2;
      const bio = String(r?.biography ?? '').replace(/<a\b[^>]*>[\s\S]*?<\/a>\.?/gi, '').replace(/<[^>]+>/g, '').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, '&').trim();
      return bio || r?.lastFmUrl ? { bio, url: r?.lastFmUrl || null } : null;
    },
    goOnline() { setConnection('connecting'); call('ping').then(() => refresh()).catch(() => setConnection('offline')); },
    orderToBar, barToOrder,
  };
  return api;
}
