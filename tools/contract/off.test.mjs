// What the tools say about the Rust server without Navidrome (lib/off.mjs), tested without either: the switch, answers
// taken apart in each format, and the diff runner between two small stand-ins, one that answers as Navidrome does and
// one as the server is meant to without it. What it must catch: an answer that is otherwise than described, and a
// difference that is written down and is not there.
//   node --test tools/contract/off.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { readFileSync, readdirSync } from 'node:fs';
import { EXTENSIONS, KNOWN_DIFFERENCES, envelopeOf, knownDifference, refusal, withoutNavidrome } from './lib/off.mjs';
import { ANSWERED_BY_RUST, runDiff } from './diff.mjs';
import { tapResults } from './run.mjs';

const read = file => JSON.parse(readFileSync(new URL(file, import.meta.url), 'utf8'));

test('one switch, and nothing but yes or no', () => {
  assert.deepEqual([{}, { SONUS_TEST_NAVIDROME_OFF: '' }, { SONUS_TEST_NAVIDROME_OFF: '0' }].map(withoutNavidrome), [false, false, false]);
  assert.equal(withoutNavidrome({ SONUS_TEST_NAVIDROME_OFF: '1' }), true);
  assert.throws(() => withoutNavidrome({ SONUS_TEST_NAVIDROME_OFF: 'off' }), /1 or 0/);
});

test('every known difference is met by a request of a corpus, and every request names one there is', () => {
  const requests = readdirSync(new URL('corpus/', import.meta.url)).flatMap(f => read(`corpus/${f}`).requests);
  const named = new Set(requests.map(r => r.off).filter(Boolean));
  assert.deepEqual([...named].sort(), Object.keys(KNOWN_DIFFERENCES).sort());
  for (const r of requests) assert.doesNotThrow(() => knownDifference(r));
  // what is not supported is not answered by the Rust server while Navidrome runs either
  for (const r of requests.filter(x => x.off === 'method not supported')) for (const method of r.for ?? [r.method]) assert.ok(!ANSWERED_BY_RUST.includes(method.replace(/\.view$/, '')), method);
});

test('the extensions are the same in the manifest of the suite and in the known differences', () => {
  const { server } = read('manifests/off.json');
  assert.deepEqual(server.extensionVersions, EXTENSIONS);
  assert.deepEqual(server.openSubsonicExtensions, Object.keys(EXTENSIONS).filter(n => !['sonusAdmin', 'sonusSmartPlaylists'].includes(n)).sort());
});

test('the tests manifests/off.json names are there, each once', () => {
  const names = readdirSync(new URL('test/', import.meta.url)).flatMap(f => [...readFileSync(new URL(`test/${f}`, import.meta.url), 'utf8').matchAll(/^test\('((?:[^'\\]|\\.)*)'/gm)].map(m => m[1]));
  for (const { test: name } of read('manifests/off.json').knownDifferences) assert.equal(names.filter(n => n.includes(name)).length, 1, name);
});

test('a TAP report: which tests passed, failed, were skipped', () => {
  const tap = ['TAP version 13', '# Subtest: a', 'ok 1 - a', '  ---', '  ...', '# Subtest: b: c', 'not ok 2 - b: c', 'ok 3 - d # SKIP no such thing', 'ok 4 - e \\# 5', '1..4'].join('\n');
  assert.deepEqual(tapResults(tap), { a: 'ok', 'b: c': 'not ok', d: 'skipped', 'e # 5': 'ok' });
});

// ---------------------------------------------------------------- two stand-ins

const escaped = v => String(v).replace(/&/g, '&amp;').replace(/"/g, '&#34;').replace(/</g, '&lt;');
/** A Subsonic answer as either server writes it: `members`, or an error. */
function subsonic(res, q, who, { error, xml = '', ...members } = {}) {
  const format = q.get('f');
  const head = { status: error ? 'failed' : 'ok', version: '1.16.1', ...who, openSubsonic: true };
  const json = JSON.stringify({ 'subsonic-response': { ...head, ...(error ? { error } : members) } });
  const attributes = Object.entries(head).map(([k, v]) => ` ${k}="${escaped(v)}"`).join('');
  const [type, body] = format === 'json' ? ['application/json', json] : format === 'jsonp' ? ['application/javascript', `${q.get('callback')}(${json})`]
    : ['application/xml', `<subsonic-response xmlns="http://subsonic.org/restapi"${attributes}>${error ? `<error code="${error.code}" message="${escaped(error.message)}"></error>` : xml}</subsonic-response>`];
  res.writeHead(200, { 'Content-Type': type, 'Content-Length': Buffer.byteLength(body), Vary: 'Origin' }).end(body);
}
const FILE = Buffer.from('0123456789'.repeat(5));
const NAVIDROME = { type: 'navidrome', serverVersion: '0.64.2-sonus.12 (abc)' }, SONUS = { type: 'sonus', serverVersion: '0.1.0 (def)' };

function navidrome(req, res) {
  const { pathname, searchParams: q } = new URL(req.url, 'http://x'), answer = members => subsonic(res, q, NAVIDROME, members);
  switch (pathname) {
    case '/rest/getOpenSubsonicExtensions': return answer({ openSubsonicExtensions: [{ name: 'songLyrics', versions: [1, 2] }, { name: 'indexBasedQueue', versions: [1] }] });
    case '/rest/getMusicFolders': return answer({ musicFolders: { musicFolder: [{ id: 1, name: 'Music' }] }, xml: '<musicFolders></musicFolders>' });
    case '/rest/getSong': return answer({ song: { id: q.get('id') }, xml: '<song id="x"></song>' });
    case '/rest/getStarred2': return answer({ starred2: { artist: [{ id: 'a', artistImageUrl: 'http://x/share/img/y' }] } });
    case '/rest/stream':
      if (q.has('format')) return answer({ error: { code: 0, message: 'Internal Server Error: ffmpeg: /music/a song.flac' } });
      if (req.headers.range) return res.writeHead(206, { 'Content-Type': 'multipart/byteranges; boundary=random' }).end('--random');
      return res.writeHead(200, { 'Content-Type': 'audio/mpeg' }).end(FILE);
    case '/api/song': return res.writeHead(401, { 'Content-Type': 'application/json' }).end('{"error":"Not authenticated"}');
    default: return answer({ xml: '' });
  }
}
function sonus(req, res) {
  const { pathname, searchParams: q } = new URL(req.url, 'http://x'), answer = members => subsonic(res, q, SONUS, members);
  if (pathname.startsWith('/rest/') && q.get('f') !== 'json' && pathname === '/rest/getSong') return answer({ error: { code: 0, message: 'this server answers in JSON only (f=json)' } });
  switch (pathname) {
    case '/rest/getOpenSubsonicExtensions': return answer({ openSubsonicExtensions: Object.entries(EXTENSIONS).reverse().map(([name, versions]) => ({ name, versions })) });
    case '/rest/getMusicFolders': return answer({ error: { code: 0, message: 'getMusicFolders is not supported by this server' } });
    case '/rest/getSong': return answer({ song: { id: q.get('id') } });
    case '/rest/getStarred2': return answer({ starred2: { artist: [{ id: 'a' }] } });
    case '/rest/stream':
      if (q.has('format')) return answer({ error: { code: 0, message: 'the song could not be transcoded' } });
      return res.writeHead(200, { 'Content-Type': 'audio/mpeg' }).end(FILE);
    case '/api/song': return res.writeHead(404, { 'Content-Type': 'application/json' }).end('{"error":"Legacy API retired","code":"not_found"}');
    default: return answer({ xml: '' });
  }
}
const CORPUS = { volatile: ['subsonic-response.serverVersion'], requests: [
  { name: 'ping', method: 'ping' },
  { name: 'ping in XML', method: 'ping', params: { f: null } },
  { name: 'ping in JSONP', method: 'ping', params: { f: 'jsonp', callback: 'cb' } },
  { name: 'the extensions', method: 'getOpenSubsonicExtensions', off: 'extensions' },
  { name: 'a song', method: 'getSong', params: { id: 'x' } },
  { name: 'a song in XML', method: 'getSong', params: { id: 'x', f: null }, off: 'JSON only' },
  { name: 'a song in JSONP', method: 'getSong', params: { id: 'x', f: 'jsonp', callback: 'cb' }, off: 'JSON only' },
  { name: 'not supported', method: 'getMusicFolders', off: 'method not supported' },
  { name: 'not supported, in XML', method: 'getMusicFolders', params: { f: 'xml' }, off: 'method not supported' },
  { name: 'an artist with a picture', method: 'getStarred2' },
  { name: 'several ranges', method: 'stream', params: { id: 'x' }, headers: { Range: 'bytes=0-1,4-5' }, volatile: ['@sha256', '@headers.content-type'], off: 'several ranges' },
  { name: 'a transcode that fails', method: 'stream', params: { id: 'x', format: 'opus' } },
  { name: 'the old API', path: '/api/song', off: 'the old interface' },
] };

/** The report of the corpus asked of the stand-ins: what is different, by name, with the words of the report. */
async function run(t, b = sonus, options = { off: true }) {
  const [one, other] = await Promise.all([navidrome, b].map(handler => new Promise(done => { const s = createServer(handler); s.listen(0, '127.0.0.1', () => done(s)); })));
  t.after(() => { one.close(); other.close(); });
  const lines = [], url = s => `http://127.0.0.1:${s.address().port}`;
  const report = await runDiff({ a: url(one), b: url(other), manifest: { primaryUser: 'u', users: { u: { username: 'u', password: 'p' } }, ids: {} }, corpus: CORPUS, log: l => lines.push(l), ...options });
  return { ...report, lines, wrong: Object.fromEntries(report.results.filter(r => !r.same).map(r => [r.name, r.diffs.map(d => `${d.path}: ${typeof d.b === 'string' ? d.b : JSON.stringify(d.b)}`).join('; ')])) };
}

test('the server as it is meant to be: no difference left, and each known one came up', async t => {
  const { wrong, cameUp, lines } = await run(t);
  assert.deepEqual(wrong, {});
  // (the envelope: in every answer of Navidrome's that has one, those a difference describes among them)
  assert.deepEqual(cameUp, { envelope: 11, artistImageUrl: 1, 'a failed transcode': 1, extensions: 1, 'JSON only': 2, 'method not supported': 2, 'several ranges': 1, 'the old interface': 1 });
  assert.ok(lines.some(l => /2 {2}method not supported: /.test(l)), lines.join('\n'));
});

test('without the switch the same answers are differences, every one', async t => {
  const { wrong } = await run(t, sonus, {});
  assert.deepEqual(Object.keys(wrong), CORPUS.requests.map(r => r.name));
});

test('an answer otherwise than described is reported, and so is a difference that does not come up', async t => {
  const { wrong } = await run(t, (req, res) => {
    const { pathname, searchParams: q } = new URL(req.url, 'http://x');
    // answered as Navidrome does, under the server's own name
    if (pathname === '/rest/getMusicFolders' && q.get('f') === 'json') return subsonic(res, q, SONUS, { musicFolders: { musicFolder: [{ id: 1, name: 'Music' }] } });
    // the error is there, but in JSON for a client that asked for XML
    if (pathname === '/rest/getMusicFolders') { q.set('f', 'json'); return subsonic(res, q, SONUS, { error: { code: 0, message: 'getMusicFolders is not supported by this server' } }); }
    // the parts instead of the whole file; an extension missing; another song
    if (pathname === '/rest/stream') return res.writeHead(200, { 'Content-Type': 'audio/mpeg' }).end(FILE.subarray(0, 10));
    if (pathname === '/rest/getSong' && q.get('f') === 'json') return subsonic(res, q, SONUS, { song: { id: 'another' } });
    if (pathname === '/rest/getSong') return subsonic(res, q, SONUS, { error: { code: 70, message: 'data not found' } });
    if (pathname === '/api/song') return res.writeHead(502).end();
    return sonus(req, res);
  });
  assert.deepEqual(Object.keys(wrong), ['a song', 'a song in XML', 'a song in JSONP', 'not supported', 'not supported, in XML', 'several ranges', 'a transcode that fails', 'the old API']);
  assert.match(wrong['a song'], /song\.id: another/);
  assert.match(wrong['a song in XML'], /error 70, not 0.*words/);
  assert.match(wrong['not supported'], /it does not: the answer is Navidrome's/);
  assert.match(wrong['not supported, in XML'], /content type is application\/json.*no Subsonic answer in xml/);
  assert.match(wrong['several ranges'], /length: 10/);
  assert.match(wrong['the old API'], /HTTP 502, not 404/);
});

test('a server that goes by Navidrome\'s name is refused before anything is compared', async t => {
  await assert.rejects(run(t, navidrome), /not "sonus"/);
});

test('an error in each format is read back with its code and words', () => {
  const xml = { status: 200, headers: { 'content-type': 'application/xml' }, body: Buffer.from('<subsonic-response xmlns="x" status="failed" version="1.16.1" type="sonus" serverVersion="0.1.0" openSubsonic="true"><error code="0" message="&#34;hls&#34; isn&#39;t supported"></error></subsonic-response>') };
  assert.deepEqual(envelopeOf(xml).error, { code: 0, message: '"hls" isn\'t supported' });
  assert.deepEqual(refusal({ params: { f: null } }, xml, { code: 0, says: /support/ }), []);
  assert.equal(refusal({}, xml, { code: 0, says: /support/ }).length, 2, 'JSON was asked for');
  assert.equal(envelopeOf({ body: Buffer.from('404 page not found') }), null);
});
