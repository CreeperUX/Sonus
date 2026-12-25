// The demo server: a small Subsonic / OpenSubsonic server (the API Navidrome speaks) over a fictitious catalogue with
// generated music, so Sonus can be tried, and tested, without a real server. It also serves the web client
// (web/) at /, as Navidrome serves its own web page.
//
// What it answers (from subsonic.org/pages/api.jsp and opensubsonic.netlify.app): token authentication, ping,
// getOpenSubsonicExtensions, getScanStatus, search3 (an empty query lists every song), getAlbumList2, getAlbum,
// getSong, getPlaylists / getPlaylist / createPlaylist (new, or overwrite with playlistId) / updatePlaylist /
// deletePlaylist, star / unstar, getStarred2, scrobble, getNowPlaying, savePlayQueue / getPlayQueue,
// getSimilarSongs2, getTopSongs, getArtistInfo2, getCoverArt, stream (WAV, with byte ranges), getLyricsBySongId and
// getLyrics; and Sonus Connect (rest/connect, a WebSocket): version 1 as the CreeperUX/navidrome fork serves it
// (connect.mjs), version 2 at rest/connect?protocol=2 (connect2.mjs, docs/protocol/connect.md).
// Signing in: token (u, t, s) or password (u, p), and OpenSubsonic apiKeyAuthentication (apiKey, tokenInfo) with the
// fork's browser sign-in (sonusDeviceLogin: POST /auth/device/start, /poll, /revoke), which hands an app a key.
// GET query parameters and POSTed forms are both read; every /rest answer carries
// Access-Control-Allow-Origin: * as Navidrome's do. It is not Navidrome: passing against it shows the client follows the
// API, not that a real server behaves the same.
//
// Accounts: demo / demo (yours), friend / friend (owns one public playlist).
// Test hooks (not part of the API): GET /__test/log → the stream, scrobble and cover requests seen, and how many streams
// are open;
// GET /__test/offline?on=1|0 drops every /rest connection (Connect's WebSockets too, but with sockets=keep) while on;
// GET /__test/devices?u=demo → the user's connected devices and what they play (Connect version 1);
// GET /__test/connect2?u=demo, /__test/connect2/drop → Connect version 2's session (connect2.mjs);
// GET /__test/device?code=BCDF-GHJK&decide=allow|deny[&u=demo] → decides a browser sign-in as the user would on the
// approval page; without decide, lists the sign-ins waiting and the API keys given (names, not the keys).
// Usage: node tools/demo-server/demo-server.mjs [port]   (default 4533, Navidrome's)
import { createServer } from 'node:http';
import { Readable } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { readFile, stat } from 'node:fs/promises';
import { extname, join, resolve, dirname, normalize } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createDemo } from './demo-api.mjs';
import { wav } from './synth.mjs';
import { EventEmitter } from 'node:events';
import { attachConnect } from './connect.mjs';
import { attachConnect2, isV2, EXTENSION as CONNECT } from './connect2.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..'); // the repository (web/, assets/)
const port = Number(process.argv.slice(2).find(a => /^\d+$/.test(a)) || 4533);
// --scale=N, --page-cap=N: a larger library, smaller pages (demo-api.mjs)
const option = name => Number(process.argv.find(a => a.startsWith(`--${name}=`))?.split('=')[1]) || undefined;
const demo = createDemo({ scale: option('scale'), pageCap: option('page-cap'), connect: CONNECT, onMarks: user => connect2.marked(user) });
const { songs, missing, log, signIn, api, err } = demo;
const auth = q => signIn(q).error ?? null;
let offline = false;

// ---------------------------------------------------------------- binary answers: artwork and audio
// JPEG as real servers send (rendered once by tools/render-covers.mjs), or the generated SVG when there is none
async function coverArt(q, res) {
  const id = q.get('id'), art = demo.artOf(id);
  if (!art) { res.writeHead(404, { 'Access-Control-Allow-Origin': '*' }).end(); return; }
  const headers = { 'Cache-Control': 'public, max-age=31536000', 'Access-Control-Allow-Origin': '*' };
  try { res.writeHead(200, { ...headers, 'Content-Type': 'image/jpeg' }).end(await readFile(join(root, 'tools/demo-server/covers', `${id.replace(/x\d+$/, '')}.jpg`))); } // copies share the cover
  catch { res.writeHead(200, { ...headers, 'Content-Type': 'image/svg+xml' }).end(decodeURIComponent(art.slice(art.indexOf(',') + 1))); }
}
function stream(q, req, res) {
  const id = q.get('id'), t = songs.get(id);
  log.streams.push({ id, format: q.get('format'), maxBitRate: q.get('maxBitRate'), range: req.headers.range ?? null });
  if (!t || missing.has(id)) { res.writeHead(404, { 'Content-Type': 'application/json', 'Access-Control-Allow-Origin': '*' }).end(JSON.stringify({ 'subsonic-response': err(70, 'File not found') })); return; }
  const { total, read } = wav(t);
  const m = /bytes=(\d*)-(\d*)/.exec(req.headers.range ?? '');
  const start = m && m[1] !== '' ? Number(m[1]) : 0, end = m && m[2] !== '' ? Math.min(Number(m[2]), total - 1) : total - 1;
  if (start >= total) { res.writeHead(416, { 'Content-Range': `bytes */${total}`, 'Access-Control-Allow-Origin': '*' }).end(); return; }
  res.writeHead(m ? 206 : 200, { 'Content-Type': 'audio/wav', 'Content-Length': end - start + 1, 'Accept-Ranges': 'bytes', 'Access-Control-Allow-Origin': '*', ...(m ? { 'Content-Range': `bytes ${start}-${end}/${total}` } : {}) });
  if (req.method === 'HEAD') { res.end(); return; }
  // made as it is sent, 256 KB at a time, at the pace the player reads (a whole song up front would hold up every other
  // request while it is computed; a player that moves on closes the connection and the rest is never made)
  async function* chunks() { for (let at = start; at <= end; at += CHUNK) { yield read(at, Math.min(end, at + CHUNK - 1)); await new Promise(r => setImmediate(r)); } }
  pipeline(Readable.from(chunks()), res).catch(() => { /* the player closed the connection */ });
}
const CHUNK = 256 * 1024;

// ---------------------------------------------------------------- the server
const TYPES = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.css': 'text/css', '.json': 'application/json', '.woff2': 'font/woff2', '.svg': 'image/svg+xml', '.png': 'image/png', '.ico': 'image/x-icon' };
const server = createServer(async (req, res) => {
  const url = new URL(req.url, 'http://x');
  if (url.pathname.startsWith('/__test/')) {
    if (url.pathname === '/__test/offline') { offline = url.searchParams.get('on') === '1'; if (offline && url.searchParams.get('sockets') !== 'keep') { connect.dropAll(); connect2.dropAll(); } }
    const body = url.pathname.startsWith('/__test/connect2') ? connect2.test(url) : url.pathname === '/__test/log' ? log : url.pathname === '/__test/devices' ? connect.devices(url.searchParams.get('u') ?? 'demo')
      : url.pathname === '/__test/device' ? demo.decideLogin(url.searchParams) : { offline };
    res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(body));
    return;
  }
  if (url.pathname.startsWith('/auth/device/')) {
    if (offline) { req.socket.destroy(); return; }
    const chunks = []; for await (const c of req) chunks.push(c);
    let body; try { body = JSON.parse(Buffer.concat(chunks).toString() || 'null'); } catch { body = null; }
    const answer = demo.deviceLogin(url.pathname.slice('/auth/device/'.length), req.method === 'POST' ? body : null);
    res.writeHead(answer.status, { 'Content-Type': 'application/json' }).end(answer.body === undefined ? undefined : JSON.stringify(answer.body));
    return;
  }
  if (url.pathname.startsWith('/rest/')) {
    if (offline) { req.socket.destroy(); return; }
    if (req.method === 'OPTIONS') { res.writeHead(204, { 'Access-Control-Allow-Origin': '*', 'Access-Control-Allow-Methods': 'GET, POST', 'Access-Control-Allow-Headers': '*' }).end(); return; }
    const q = new URLSearchParams(url.search);
    if (req.method === 'POST' && /application\/x-www-form-urlencoded|text\/plain/.test(req.headers['content-type'] ?? '')) {
      const chunks = []; for await (const c of req) chunks.push(c);
      for (const [k, v] of new URLSearchParams(Buffer.concat(chunks).toString())) q.append(k, v);
    }
    const method = url.pathname.slice(6).replace(/\.view$/, '');
    if (method === 'getCoverArt' || method === 'stream') {
      const denied = auth(q);
      if (denied) { res.writeHead(200, { 'Content-Type': 'application/json', 'Access-Control-Allow-Origin': '*' }).end(JSON.stringify({ 'subsonic-response': denied })); return; }
      if (method === 'getCoverArt') log.covers.push({ id: q.get('id'), size: q.get('size'), at: Date.now(), open: log.open });
      else { log.open++; res.on('close', () => log.open--); }
      return method === 'stream' ? stream(q, req, res) : coverArt(q, res);
    }
    res.writeHead(200, { 'Content-Type': 'application/json', 'Access-Control-Allow-Origin': '*' }).end(JSON.stringify({ 'subsonic-response': api(method, q) }));
    return;
  }
  try {
    // the web client (web/), and the shared icons (assets/)
    const rel = normalize(decodeURIComponent(url.pathname)).replace(/^([/\\])+/, '');
    const base = /^assets([/\\]|$)/.test(rel) ? root : join(root, 'web');
    const file = join(base, rel);
    if (!file.startsWith(base) || rel.startsWith('.')) { res.writeHead(403).end(); return; }
    const real = (await stat(file)).isDirectory() ? join(file, 'index.html') : file;
    res.writeHead(200, { 'Content-Type': TYPES[extname(real)] || 'application/octet-stream', 'Cache-Control': 'no-store' }).end(await readFile(real));
  } catch { res.writeHead(404).end('not found'); }
});
// Connect: version 2's upgrades go to connect2.mjs, the rest to version 1 (which sees only those)
const v1 = new EventEmitter();
server.on('upgrade', (req, socket) => (isV2(req) ? connect2.upgrade(req, socket) : v1.emit('upgrade', req, socket)));
const connect = attachConnect(v1, { authenticate: q => signIn(q).user ?? null, isOffline: () => offline });
const connect2 = attachConnect2({ authenticate: q => signIn(q).user ?? null, isOffline: () => offline, has: id => songs.has(id), lookup: demo.about,
  played: play => { log.plays.push(play); demo.played(play.trackId, play.at); } });
server.listen(port, '127.0.0.1', () => console.log(`demo server: http://127.0.0.1:${port}/ (${songs.size} songs, ${demo.albums.size} albums; sign in as demo / demo)`));
export { server };
