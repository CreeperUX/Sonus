// Unit tests for what the admin pages of phase 6 step 3 use (docs/sonus-admin.md 6): the /sonus/v1 calls of
// web/src/api/sonus.js, the event stream's reading, and the pages' CSV and name helpers.
import { test, beforeEach, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { approvalUrl, createAdminApi, createAuthApi, parseEvents, eventsBackoff } from '../src/api/sonus.js';
import { csvField, toCsv, safeFileName, localDay, localDateTime } from '../src/views/admin/common.js';
import { envName } from '../src/views/admin/settings.js';

const SERVER = 'https://music.example.test/sub';
let realFetch, calls, nextResponder;

/** A fetch answer; `chunks` makes a streamed body (the event stream). */
function answer(status, body, { headers = {}, text = null, chunks = null } = {}) {
  const map = new Map(Object.entries(headers).map(([k, v]) => [k.toLowerCase(), v]));
  const encoder = new TextEncoder();
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: { get: k => map.get(String(k).toLowerCase()) ?? null },
    async json() { if (body === undefined) throw new SyntaxError('no body'); return body; },
    async text() { return text ?? JSON.stringify(body ?? ''); },
    body: chunks ? {
      getReader() {
        const queue = [...chunks];
        return { async read() { return queue.length ? { done: false, value: encoder.encode(queue.shift()) } : { done: true, value: undefined }; } };
      },
    } : null,
  };
}

async function signedIn() {
  nextResponder = () => answer(200, { id: 'u-root', username: 'root', isAdmin: true, token: 'jwt-1' });
  await createAuthApi(SERVER).login({ username: 'root', password: 'pw' });
  return createAdminApi(SERVER);
}

beforeEach(() => {
  realFetch = globalThis.fetch;
  calls = [];
  nextResponder = () => answer(200, {});
  globalThis.fetch = async (url, init) => { calls.push({ url, init }); return nextResponder(url, init); };
});
afterEach(() => {
  globalThis.fetch = realFetch;
  createAuthApi(SERVER).forget();
});

test('the library, scans, system, config and now playing go to their routes', async () => {
  const admin = await signedIn();
  const sent = async (fn, method, path, body) => {
    await fn();
    const c = calls.at(-1);
    assert.equal(c.url, `${SERVER}/sonus/v1${path}`, path);
    assert.equal(c.init.method, method, path);
    assert.equal(c.init.headers['X-ND-Authorization'], 'Bearer jwt-1', path);
    assert.deepEqual(c.init.body === undefined ? undefined : JSON.parse(c.init.body), body, path);
  };
  await sent(() => admin.library(), 'GET', '/library', undefined);
  await sent(() => admin.renameLibrary('音乐'), 'PATCH', '/library', { name: '音乐' });
  await sent(() => admin.scanStatus(), 'GET', '/scan', undefined);
  await sent(() => admin.startScan(), 'POST', '/scan', { full: false });
  await sent(() => admin.startScan({ full: true }), 'POST', '/scan', { full: true });
  await sent(() => admin.system(), 'GET', '/system', undefined);
  await sent(() => admin.config(), 'GET', '/config', undefined);
  await sent(() => admin.nowPlaying(), 'GET', '/now-playing', undefined);
});

test('missing files: the list, and every delete with the code (one in a header, many in the body)', async () => {
  const admin = await signedIn();
  await admin.missing({ limit: 25, offset: 50, sort: 'path', order: 'asc', q: '雨' });
  assert.equal(calls.at(-1).url, `${SERVER}/sonus/v1/missing?limit=25&offset=50&sort=path&order=asc&q=%E9%9B%A8`);

  nextResponder = () => answer(204, undefined);
  await admin.deleteMissing('m/1', '123456');
  let c = calls.at(-1);
  assert.equal(c.url, `${SERVER}/sonus/v1/missing/m%2F1`);
  assert.equal(c.init.method, 'DELETE');
  assert.equal(c.init.headers['X-Sonus-OTP'], '123456', 'a proxy may drop the body of a DELETE: the code goes in a header');
  assert.equal(c.init.body, undefined);

  nextResponder = () => answer(200, { deleted: 2 });
  assert.deepEqual(await admin.deleteMissingMany({ ids: ['a', 'b'], code: '654321' }), { deleted: 2 });
  c = calls.at(-1);
  assert.equal(c.url, `${SERVER}/sonus/v1/missing/delete`);
  assert.equal(c.init.method, 'POST');
  assert.deepEqual(JSON.parse(c.init.body), { ids: ['a', 'b'], code: '654321' });
  await admin.deleteMissingMany({ all: true, code: '111111' });
  assert.deepEqual(JSON.parse(calls.at(-1).init.body), { all: true, code: '111111' }, 'all, and no ids');

  // refused while a scan runs: the code says so, for the page to show its own words
  nextResponder = () => answer(409, { error: 'A scan is running', code: 'scan_in_progress' });
  await assert.rejects(admin.deleteMissingMany({ all: true, code: '1' }), err => err.status === 409 && err.code === 'scan_in_progress');
});

test('players and playlists: lists with their filters, changes, deletes, and the M3U8 as text', async () => {
  const admin = await signedIn();
  await admin.players({ limit: 25, offset: 0, sort: 'lastSeen', order: 'desc', userId: 'u2', q: '' });
  assert.equal(calls.at(-1).url, `${SERVER}/sonus/v1/players?limit=25&offset=0&sort=lastSeen&order=desc&userId=u2`, 'an empty search is not sent');
  await admin.updatePlayer('p1', { clearTranscoding: true });
  assert.equal(calls.at(-1).init.method, 'PATCH');
  assert.deepEqual(JSON.parse(calls.at(-1).init.body), { clearTranscoding: true });
  nextResponder = () => answer(204, undefined);
  await admin.deletePlayer('p 1');
  assert.equal(calls.at(-1).url, `${SERVER}/sonus/v1/players/p%201`);
  assert.equal(calls.at(-1).init.method, 'DELETE');

  nextResponder = () => answer(200, { items: [], total: 0 });
  await admin.playlists({ limit: 1, ownerId: 'u2' });
  assert.equal(calls.at(-1).url, `${SERVER}/sonus/v1/playlists?limit=1&ownerId=u2`);
  await admin.updatePlaylist('pl1', { ownerId: 'u3' });
  assert.deepEqual(JSON.parse(calls.at(-1).init.body), { ownerId: 'u3' });
  nextResponder = () => answer(200, undefined, { text: '#EXTM3U\n#PLAYLIST:雨\n' });
  assert.equal(await admin.exportPlaylist('pl1'), '#EXTM3U\n#PLAYLIST:雨\n');
  assert.equal(calls.at(-1).url, `${SERVER}/sonus/v1/playlists/pl1/export`);
  nextResponder = () => answer(404, { error: 'Not found', code: 'not_found' });
  await assert.rejects(admin.exportPlaylist('gone'), err => err.status === 404);
});

test('the first admin: /auth/createAdmin, signed in at once', async () => {
  const auth = createAuthApi(SERVER);
  nextResponder = () => answer(200, { id: 'u1', username: 'owner', isAdmin: true, token: 'jwt-first' });
  await auth.createAdmin({ username: 'owner', password: 'secret' });
  const c = calls.at(-1);
  assert.equal(c.url, `${SERVER}/auth/createAdmin`);
  assert.deepEqual(JSON.parse(c.init.body), { username: 'owner', password: 'secret' });
  assert.equal(c.init.headers['X-ND-Authorization'], undefined, 'no session sent');
  assert.equal(auth.session.token, 'jwt-first');
  // a server that requires two-step verification answers with its set-up first
  nextResponder = () => answer(401, { error: 'Two-step verification must be set up', twoFactor: 'setup', setupToken: 'setup-1', enrolmentCodeRequired: false });
  await assert.rejects(auth.createAdmin({ username: 'owner', password: 'secret' }), err => err.twoFactor === 'setup' && err.setupToken === 'setup-1' && !err.enrolmentCodeRequired);
});

test('server-sent events: whole events only, comments skipped, data joined and read as JSON', () => {
  const { events, rest } = parseEvents('event: serverInfo\ndata: {"version":"1","scan":{"scanning":false}}\n\n: keepalive\n\nevent: resync\r\ndata: {"reason":\r\ndata: "lagged"}\r\n\r\nevent: scanStatus\ndata: {"scann');
  assert.deepEqual(events, [
    { event: 'serverInfo', data: { version: '1', scan: { scanning: false } } },
    { event: 'resync', data: { reason: 'lagged' } },
  ]);
  assert.equal(rest, 'event: scanStatus\ndata: {"scann', 'the event not ended yet waits for the rest');
  assert.deepEqual(parseEvents('data: plain text\n\n').events, [{ event: 'message', data: 'plain text' }]);
  assert.deepEqual(parseEvents('event: nothing\n\n').events, [], 'an event without data is no event');
  assert.deepEqual([0, 1, 2, 4, 5, 9].map(eventsBackoff), [1000, 2000, 4000, 16000, 30000, 30000]);
});

test('the event stream: read across pieces, with the token in the header, and not opened again after a 401 or a revocation', async () => {
  const admin = await signedIn();
  nextResponder = () => answer(200, undefined, {
    headers: { 'X-ND-Authorization': 'jwt-2' },
    chunks: ['event: serverInfo\ndata: {"scan":{"scanning":true,"count":3}}\n', '\n: keepalive\n\nevent: resourceChanged\ndata: {"resource":"users","action":"updated"}\n\n',
      'event: sessionRevoked\ndata: {"reason":"demoted"}\n\n'],
  });
  const seen = [];
  const stream = admin.events({ onEvent: (name, data) => seen.push([name, data]) });
  await new Promise(resolve => setTimeout(resolve, 30));
  const c = calls.at(-1);
  assert.equal(c.url, `${SERVER}/sonus/v1/events`);
  assert.equal(c.init.headers['X-ND-Authorization'], 'Bearer jwt-1', 'never ?jwt= in the address');
  assert.ok(!c.url.includes('jwt'));
  assert.equal(admin.session.token, 'jwt-2', 'the answer renews the session');
  assert.deepEqual(seen, [
    ['serverInfo', { scan: { scanning: true, count: 3 } }],
    ['resourceChanged', { resource: 'users', action: 'updated' }],
    ['sessionRevoked', { reason: 'demoted' }],
  ]);
  await new Promise(resolve => setTimeout(resolve, 1100));
  assert.equal(calls.filter(x => x.url.endsWith('/events')).length, 1, 'revoked: not opened again');
  stream.close();

  // a session gone: told once, not tried again
  const before = calls.length;
  nextResponder = () => answer(401, { error: 'Authentication required', code: 'unauthenticated' });
  let refused = null;
  admin.events({ onEvent: () => {}, onAuthError: err => { refused = err; } });
  await new Promise(resolve => setTimeout(resolve, 1100));
  assert.equal(refused?.status, 401);
  assert.equal(calls.length - before, 1);
  assert.equal(admin.session, null, 'the session it was sent with is gone');
});

test('the event stream: one that outlived its token (expired) is opened again, with the session as it is now', async () => {
  const admin = await signedIn();
  let n = 0;
  nextResponder = () => (++n === 1
    ? answer(200, undefined, { chunks: ['event: serverInfo\ndata: {}\n\n', 'event: sessionRevoked\ndata: {"reason":"expired"}\n\n'] })
    : answer(200, undefined, { chunks: ['event: serverInfo\ndata: {}\n\n'] }));
  const seen = [];
  const stream = admin.events({ onEvent: name => seen.push(name) });
  await new Promise(resolve => setTimeout(resolve, 1200));
  stream.close();
  assert.ok(calls.filter(x => x.url.endsWith('/events')).length >= 2, 'opened again after the token it opened with ran out');
  assert.deepEqual(seen.slice(0, 3), ['serverInfo', 'sessionRevoked', 'serverInfo']);
  assert.equal(admin.session?.token, 'jwt-1', 'the session is kept');
});

test('the event stream: one silent for longer than it may be is given up and opened again', async () => {
  const admin = await signedIn();
  // the first stream says its first word, then nothing (a computer that slept); its read ends only when aborted
  let opened = 0;
  nextResponder = (url, init) => {
    opened++;
    const encoder = new TextEncoder();
    let first = true;
    return {
      ok: true, status: 200, headers: { get: () => null },
      body: { getReader: () => ({ read: () => (first ? (first = false, Promise.resolve({ done: false, value: encoder.encode('event: serverInfo\ndata: {}\n\n') }))
        : new Promise((_, reject) => init.signal.addEventListener('abort', () => reject(Object.assign(new Error('aborted'), { name: 'AbortError' }))))) }) },
    };
  };
  const stream = admin.events({ onEvent: () => {}, idleMs: 60 });
  await new Promise(resolve => setTimeout(resolve, 1300));
  stream.close();
  assert.ok(opened >= 2, `opened again after the silence: ${opened}`);
});

/** A token the client can read (it never checks the signature): `uid`, `iat` and `ep`. */
const jwt = claims => `h.${Buffer.from(JSON.stringify(claims)).toString('base64url')}.s`;

test('a late answer for an account locked meanwhile renews nothing of the next account to unlock the page', async () => {
  const auth = createAuthApi(SERVER), admin = createAdminApi(SERVER);
  const tokenA = jwt({ uid: 'u-a', iat: 100, ep: 0 }), tokenB = jwt({ uid: 'u-b', iat: 150, ep: 0 });
  nextResponder = () => answer(200, { id: 'u-a', username: 'alice', isAdmin: true, token: tokenA });
  await auth.login({ username: 'alice', password: 'pw' });
  // alice's slow request, answered later with her renewed token (newer than bob's)
  let release;
  nextResponder = () => new Promise(resolve => { release = () => resolve(answer(200, { id: 'u-a', userName: 'alice', isAdmin: true }, { headers: { 'X-ND-Authorization': jwt({ uid: 'u-a', iat: 300, ep: 0 }) } })); });
  const late = admin.me();
  await new Promise(resolve => setTimeout(resolve, 5));
  // alice locks the page; bob unlocks it
  auth.forget();
  nextResponder = () => answer(200, { id: 'u-b', username: 'bob', isAdmin: false, token: tokenB });
  await auth.login({ username: 'bob', password: 'pw' });
  release();
  await late;
  assert.deepEqual(admin.session, { token: tokenB, id: 'u-b', username: 'bob', isAdmin: false }, 'bob\'s session, untouched');
  // even in the same session object, another account's token is never taken
  nextResponder = () => answer(200, {}, { headers: { 'X-ND-Authorization': jwt({ uid: 'u-a', iat: 400, ep: 0 }) } });
  await admin.system();
  assert.equal(admin.session.token, tokenB);
  // and bob's own renewal is
  const renewed = jwt({ uid: 'u-b', iat: 500, ep: 0 });
  nextResponder = () => answer(200, {}, { headers: { 'X-ND-Authorization': renewed } });
  await admin.system();
  assert.equal(admin.session.token, renewed);
});

test('the approval page of a browser sign-in: the server\'s path carries its base path, which is not added twice', () => {
  assert.equal(approvalUrl('https://h.example/music', '/music/#/device?code=ABCD-EFGH'), 'https://h.example/music/#/device?code=ABCD-EFGH');
  assert.equal(approvalUrl('https://h.example/music/', '/music/#/device?code=ABCD-EFGH'), 'https://h.example/music/#/device?code=ABCD-EFGH');
  assert.equal(approvalUrl('http://192.168.1.10:4533', '/#/device?code=ABCD-EFGH'), 'http://192.168.1.10:4533/#/device?code=ABCD-EFGH');
  assert.equal(approvalUrl('http://h:4533', '/app/#/device?code=X'), 'http://h:4533/app/#/device?code=X', 'a server without the web client: the old page');
  assert.equal(approvalUrl('https://h.example/music', 'https://h.example/music/#/device?code=ABCD-EFGH', 'ABCD-EFGH'), 'https://h.example/music/#/device?code=ABCD-EFGH', 'a whole address on the server\'s own origin');
});

test('the approval page of a browser sign-in: only on the server\'s own origin, never another site or a script', () => {
  const own = 'https://h.example/music/#/device?code=ABCD-EFGH';
  for (const path of [
    'https://elsewhere.example/#/device?code=ABCD-EFGH',
    '//elsewhere.example/music/#/device?code=ABCD-EFGH',
    'http://h.example/music/#/device?code=ABCD-EFGH', // the same host, but not the same origin (http)
    'https://h.example:8443/music/#/device?code=ABCD-EFGH',
    'javascript:alert(1)',
    'JavaScript:alert(1)',
    'data:text/html,<script>alert(1)</script>',
    'https://[bad/',
    '',
    undefined,
    null,
    42,
  ]) {
    assert.equal(approvalUrl('https://h.example/music', path, 'ABCD-EFGH'), own, String(path));
  }
  assert.equal(approvalUrl('http://h:4533', 'javascript:alert(1)', 'AB CD'), 'http://h:4533/#/device?code=AB%20CD', 'the code is escaped');
});

test('CSV: quoted where needed, formulas kept as text, and marked as UTF-8', () => {
  assert.equal(csvField('plain'), 'plain');
  assert.equal(csvField('a,b'), '"a,b"');
  assert.equal(csvField('say "hi"'), '"say ""hi"""');
  assert.equal(csvField('two\nlines'), '"two\nlines"');
  assert.equal(csvField('a;=SUM(1)'), '"a;=SUM(1)"', 'a ; separates fields in some locales');
  for (const formula of ['=HYPERLINK("x")', '+1', '-1', '@SUM(A1)']) assert.ok(csvField(formula).replace(/^"/, '').startsWith("'"), formula);
  assert.equal(csvField(null), '');
  assert.equal(csvField(12), '12');
  assert.equal(toCsv([['路径', '标题'], ['/music/a.flac', '雨']]), '﻿路径,标题\r\n/music/a.flac,雨\r\n');
});

test('names: files, days, and the variable a setting is set with', () => {
  assert.equal(safeFileName('Rock/Pop: "best"?'), 'Rock_Pop_ _best__');
  assert.equal(safeFileName('  .. '), 'playlist');
  assert.equal(safeFileName('song‮gpj.exe'), 'songgpj.exe', 'no direction marks');
  assert.equal(safeFileName('', '歌单'), '歌单');
  assert.equal(localDay(new Date(2026, 11, 1, 23, 59)), '2026-12-01');
  assert.equal(localDateTime(''), '');
  assert.equal(localDateTime('not a date'), '');
  assert.match(localDateTime('2026-12-01T08:05:00Z'), /^2026-12-0[12] \d\d:05$/);
  assert.equal(envName('Scanner.Schedule'), 'ND_SCANNER_SCHEDULE');
  assert.equal(envName('Sonus.TwoFactor'), 'ND_SONUS_TWOFACTOR');
  assert.equal(envName('PasswordEncryptionKey'), 'ND_PASSWORDENCRYPTIONKEY');
  assert.equal(envName('SONUS_R2_BUCKET'), 'SONUS_R2_BUCKET');
});
