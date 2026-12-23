// The Rust server without Navidrome (SONUS_NAVIDROME=off, docs/navidrome-retirement.md 3.6): what has no counterpart in
// Navidrome to compare with, and the way back to it.
//
//   node --test tools/contract/without-navidrome.test.mjs      (tools/fixtures/build.mjs first)
//
//   1. A new server, from nothing: it makes the database, the first admin comes over HTTP, the music is scanned, a song
//      plays, its covers come; started again it is the same server; started with Navidrome on the same data (the way back)
//      Navidrome itself takes the passwords, the sessions and the covers, scans nothing, and changes none of the secrets; and
//      without it again, with what was changed meanwhile.
//   2. The same way there and back from a database Navidrome made (the golden one), with the Rust scanner on both sides,
//      as a server that switches has it.
//   3. No start where the data folder has a Sonus server's files and no database.
//   4. What is not provided says so and changes nothing, and no credential is in the log.
//
// The switch (SONUS_TEST_NAVIDROME_OFF, lib/off.mjs) changes nothing here: each server says itself how it runs. The tests run
// one after the other, since two of them start Navidrome.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { randomBytes } from 'node:crypto';
import { dirname, join, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';
import { WORK } from '../fixtures/lib/navidrome.mjs';
import { WRITERS } from '../fixtures/lib/formats.mjs';
import { COVERS } from '../fixtures/library.mjs';
import { goldenCopy, readManifest } from '../fixtures/serve.mjs';
import { startGatewayOnGolden } from './diff.mjs';
import { cargoRunArgs } from './lib/cargo.mjs';
import { connectUrl, socket } from './lib/connect.mjs';
import { Subsonic, apiSecret } from './lib/subsonic.mjs';
import { makeUser } from './lib/users.mjs';
import { webJson } from './lib/web.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const CLIENT = 'sonus-without-navidrome';
const sleep = ms => new Promise(done => setTimeout(done, ms));
async function until(what, check, ms = 40_000) {
  for (const end = Date.now() + ms; ; await sleep(250)) {
    const got = await check();
    if (got) return got;
    if (Date.now() > end) throw new Error(`timed out: ${what}`);
  }
}

const query = (file, sql, ...args) => {
  const db = new DatabaseSync(file, { readOnly: true });
  try { return db.prepare(sql).all(...args).map(r => ({ ...r })); } finally { db.close(); }
};
/** What a change of servers must leave alone: the sealed secrets, the note of the key, when the music was scanned, every cover. */
const kept = file => ({
  secrets: query(file, "SELECT id, value FROM property WHERE id IN ('JWTSecret', 'JWTPublicSecret', 'PasswordsEncryptedKey', 'InitialSetup') ORDER BY id"),
  // a scan of any kind moves these, and one Navidrome thinks it needs runs whatever its settings say
  scans: query(file, 'SELECT id, path, last_scan_at, last_scan_started_at, full_scan_in_progress FROM library'),
  covers: query(file, 'SELECT item_kind, item_id, hash, source, source_path, CAST(ref_mtime AS TEXT) AS ref_mtime FROM item_artwork ORDER BY item_kind, item_id'),
  library: query(file, 'SELECT (SELECT count(*) FROM media_file) AS songs, (SELECT count(*) FROM album) AS albums, (SELECT count(*) FROM artist) AS artists, (SELECT count(*) FROM user) AS users')[0],
});
const SECRETS = ['InitialSetup', 'JWTPublicSecret', 'JWTSecret', 'PasswordsEncryptedKey'];

const login = async (base, { username, password }) => {
  const r = await webJson(base, '/auth/login', { method: 'POST', body: { username, password } });
  return r.status === 200 ? r.json.token : `HTTP ${r.status}`;
};
const session = /^[\w-]+\.[\w-]+\.[\w-]+$/;
const as = (base, { username, password }) => new Subsonic(base, { u: username, password }, { client: CLIENT });
const bytes = async res => Buffer.from(await res.arrayBuffer());

/** One data folder, and one server on it at a time: `start` stops the one before; the folder goes with the test. */
function onFolder(t, copy) {
  let server = null;
  const stop = async () => { const running = server; server = null; await running?.stop({ keep: true }); };
  t.after(async () => { await stop(); await copy.remove(); });
  return { stop, start: async options => { await stop(); return (server = await startGatewayOnGolden({ copy: { ...copy, remove: async () => {} }, ...options })); } };
}

/** What everybody sees at either kind of server: signs in anew, goes on with the session from before, and their covers. */
async function sameAsBefore(server, { users, token, userId, covers }) {
  for (const user of users) {
    assert.match(await login(server.url, user), session, `${user.username} signs in with the same password`);
    assert.equal((await as(server.url, user).call('ping')).body.status, 'ok', `${user.username}'s player goes on`);
  }
  assert.equal((await webJson(server.url, '/auth/2fa', { token })).status, 200, 'the session from before goes on');
  assert.equal((await webJson(server.url, '/sonus/v1/me', { token })).json?.id, userId);
  const api = as(server.url, users[0]);
  for (const [id, { coverArt, picture }] of Object.entries(covers)) {
    assert.equal((await api.ok('getAlbum', { id })).album.coverArt, coverArt, 'the cover goes by the same id, so nothing is fetched again');
    assert.ok((await bytes(await api.fetch('getCoverArt', { id: coverArt }))).equals(picture), 'and is the same picture');
  }
}

/** The Navidrome behind the server, asked itself: it opens what the server without it had sealed, signed and noted. */
async function navidromeAgrees(server, { users, token, userId, covers }) {
  const go = server.navidrome;
  for (const user of users) assert.match(await login(go, user), session, `Navidrome opens ${user.username}'s password`);
  const me = await webJson(go, `/api/user/${userId}`, { token });
  assert.deepEqual([me.status, me.json?.id], [200, userId], 'Navidrome takes the session signed without it');
  const api = as(go, users[0]);
  for (const [id, { coverArt, picture }] of Object.entries(covers)) {
    assert.equal((await api.ok('getAlbum', { id })).album.coverArt, coverArt);
    assert.ok((await bytes(await api.fetch('getCoverArt', { id: coverArt }))).equals(picture), 'Navidrome shows the same cover');
  }
  const log = server.log();
  assert.ok(!/level=(error|fatal)/i.test(log), `Navidrome starts without an error:\n${log.slice(-2000)}`);
  // what it would say had it not found its own notes: new secrets end every session, a key noted anew spoils the passwords
  for (const sign of ['Creating new JWT secret', 'New PasswordEncryptionKey set', 'Running initial setup', 'Full scan required', 'PID config changed', 'Resuming interrupted scan']) assert.ok(!log.includes(sign), `Navidrome says: ${sign}`);
}

const covered = async (api, albums) => Object.fromEntries(await Promise.all(albums.map(async id => {
  const { coverArt } = (await api.ok('getAlbum', { id })).album;
  return [id, { coverArt, picture: await bytes(await api.fetch('getCoverArt', { id: coverArt })) }];
})));

test('a new server from nothing, started again, then with Navidrome on the same data, and without it once more', { timeout: 300_000 }, async t => {
  const work = join(WORK, 'runs', `off-${process.pid}-${Date.now()}`), music = join(work, 'music'), folder = join(work, 'data'), db = join(folder, 'navidrome.db');
  const picture = Object.fromEntries(Object.entries(COVERS).map(([k, file]) => [k, readFileSync(join(root, file))]));
  const files = {
    'Ann/First/01.flac': WRITERS.flac({ tags: { title: 'One', artist: 'Ann', albumArtist: 'Ann', album: 'First', track: [1, 2] }, seconds: 2 }),
    'Ann/First/02.mp3': WRITERS.mp3({ tags: { title: 'Two', artist: 'Ann', albumArtist: 'Ann', album: 'First', track: [2, 2] }, seconds: 2 }),
    'Ann/First/cover.jpg': picture.folder,
    'Bob/Second/01.m4a': WRITERS.m4a({ tags: { title: 'Three', artist: 'Bob', albumArtist: 'Bob', album: 'Second', track: [1, 1] }, cover: picture.embedded, seconds: 2 }),
  };
  for (const [path, data] of Object.entries(files)) { const file = join(music, path); mkdirSync(dirname(file), { recursive: true }); writeFileSync(file, data); }
  mkdirSync(folder, { recursive: true });
  const remove = async () => rmSync(work, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
  // a key of the owner's: Navidrome notes which one the passwords are sealed with, and so must a server that ran first
  const copy = { folder, manifest: await readManifest(), remove, env: {
    ND_DATAFOLDER: folder, ND_MUSICFOLDER: music, ND_PASSWORDENCRYPTIONKEY: randomBytes(16).toString('hex'), ND_SONUS_TWOFACTOR: 'off', ND_LOGLEVEL: 'info', ND_AUTHREQUESTLIMIT: '0',
    ND_ENABLEEXTERNALSERVICES: 'false', ND_ENABLEINSIGHTSCOLLECTOR: 'false', ND_SCANNER_WATCHERWAIT: '0',
  } };
  const quiet = { ND_SCANNER_SCANONSTARTUP: 'false' }; // from the second start on: a scan then is one somebody thought necessary
  const { start, stop } = onFolder(t, copy);
  let server = await start({ off: true });

  // nobody is there yet, and whoever comes first is the admin
  const boot = async () => (await webJson(server.url, '/sonus/v1/bootstrap')).json;
  assert.deepEqual([(await boot()).firstTime, (await boot()).legacyRetired], [true, true]);
  const owner = { username: 'owner', password: randomBytes(9).toString('hex') }, guest = { username: 'guest', password: randomBytes(9).toString('hex') };
  const made = await webJson(server.url, '/auth/createAdmin', { method: 'POST', body: owner });
  assert.deepEqual([made.status, made.json.isAdmin], [200, true], JSON.stringify(made.json));
  assert.equal((await webJson(server.url, '/auth/createAdmin', { method: 'POST', body: guest })).status, 403, 'there is one first admin');
  assert.equal((await boot()).firstTime, false);
  const token = made.json.token, userId = made.json.id;
  await makeUser(server.url, token, guest, true);

  // the music is found without being asked for (Scanner.ScanOnStartup is on by default)
  const api = as(server.url, owner);
  const songs = await until('the songs', async () => { const all = await api.allSongs(); return all.length === 3 && !(await api.ok('getScanStatus')).scanStatus.scanning && all; });
  assert.deepEqual(songs.map(s => s.title).sort(), ['One', 'Three', 'Two']);
  assert.equal((await as(server.url, guest).allSongs()).length, 3, 'a user made by the admin sees them too');
  const song = title => songs.find(s => s.title === title);
  for (const [title, path] of [['One', 'Ann/First/01.flac'], ['Two', 'Ann/First/02.mp3'], ['Three', 'Bob/Second/01.m4a']]) {
    const whole = await api.fetch('stream', { id: song(title).id });
    assert.equal(whole.status, 200);
    assert.ok((await bytes(whole)).equals(files[path]), `${title}: the file, byte for byte`);
  }
  const part = await api.fetch('stream', { id: song('One').id }, { headers: { Range: 'bytes=100-199' } });
  assert.equal(part.status, 206);
  assert.ok((await bytes(part)).equals(files['Ann/First/01.flac'].subarray(100, 200)));

  // the covers: shown at once from the files, then settled by the server's own worker, under an id with the picture's hash
  const [first, second] = [song('One').albumId, song('Three').albumId];
  for (const [album, what] of [[first, 'folder'], [second, 'embedded']]) {
    await until(`${what} cover`, async () => (await bytes(await api.fetch('getCoverArt', { id: `al-${album}` }))).equals(picture[what]));
    await until(`${what} cover's id`, async () => /^al-.+_[0-9a-f]{16}$/.test((await api.ok('getAlbum', { id: album })).album.coverArt));
  }
  await until('every cover settled', () => !query(db, 'SELECT 1 FROM artwork_queue WHERE attempts = 0').length);

  assert.deepEqual(kept(db).secrets.map(p => p.id), SECRETS, 'what Navidrome makes at its first start is there');
  assert.equal(resolve(kept(db).scans[0].path), resolve(music));

  await api.ok('star', { id: song('One').id });
  await api.ok('scrobble', { id: song('Two').id, submission: true });
  const list = (await api.ok('createPlaylist', { name: 'Mine', songId: [song('Three').id, song('One').id] })).playlist.id;
  await until('the playlist\'s cover', () => query(db, "SELECT 1 FROM item_artwork WHERE item_kind = 'pl' AND item_id = ? AND hash != ''", list).length);
  const seen = async base => {
    const me = as(base, owner);
    return [(await me.ok('getStarred2')).starred2.song.map(s => s.id), (await me.ok('getPlaylist', { id: list })).playlist.entry.map(s => s.id), (await me.ok('getSong', { id: song('Two').id })).song.playCount];
  };
  const mine = [[song('One').id], [song('Three').id, song('One').id], 1];
  assert.deepEqual(await seen(server.url), mine);
  const before = { users: [owner, guest], token, userId, covers: await covered(api, [first, second]) };
  await stop();
  const state = kept(db);
  // the structure is Navidrome's to the letter, and this server's to change
  const said = await new Promise((done, fail) => execFile('cargo', cargoRunArgs(join(root, 'server/Cargo.toml'), { extra: ['--', 'schema-check', '--db', db] }), { windowsHide: true },
    (error, stdout, stderr) => (error ? fail(new Error(`schema-check: ${stdout}${stderr}`)) : done(stdout))));
  assert.match(said, /the same as the frozen Navidrome makes it/);
  assert.match(said, /structure: the Sonus server's, version 1/);

  await t.test('started again', async () => {
    server = await start({ off: true, env: quiet });
    await sameAsBefore(server, before);
    assert.deepEqual(await seen(server.url), mine);
    await stop();
    assert.deepEqual(kept(db), state);
  });

  await t.test('with Navidrome on the same data: the way back', async () => {
    server = await start({ off: false, env: quiet });
    await sameAsBefore(server, before);
    await navidromeAgrees(server, before);
    assert.deepEqual(await seen(server.navidrome), mine, 'Navidrome has the star, the playlist and the play');
    // (a few seconds after its start Navidrome looks for covers nobody noted, and works through its queue every five)
    await sleep(6000);
    assert.deepEqual(kept(db), state, 'the secrets, the covers and the last scan are what they were');
    assert.ok(!/level=(error|fatal)/i.test(server.log()));
    await as(server.url, owner).ok('star', { id: song('Three').id });
    await as(server.navidrome, guest).ok('star', { id: song('Two').id });
    await stop();
  });

  await t.test('and without it once more', async () => {
    server = await start({ off: true, env: quiet });
    await sameAsBefore(server, before);
    assert.deepEqual((await seen(server.url))[0].sort(), [song('One').id, song('Three').id].sort(), 'what was changed with Navidrome is there');
    assert.deepEqual((await as(server.url, guest).ok('getStarred2')).starred2.song.map(s => s.id), [song('Two').id], 'and what Navidrome itself changed');
    await stop();
    assert.deepEqual(kept(db), state);
  });
});

test('from a database Navidrome made: without it, with it again, and without it, as a server that switches', { timeout: 300_000 }, async t => {
  const copy = await goldenCopy(), db = join(copy.folder, 'navidrome.db');
  const { users: { admin, listener }, ids } = copy.manifest;
  const env = { ND_SONUS_TWOFACTOR: 'off', ND_LOGLEVEL: 'info' };
  const state = kept(db);
  assert.deepEqual(state.secrets.map(p => p.id), SECRETS);
  assert.ok(state.covers.filter(c => c.hash).length > 5, 'the golden database has covers');
  const { start, stop } = onFolder(t, copy);
  let server = await start({ off: true, env });

  // Navidrome's passwords, app passwords and covers, as they are
  const token = await login(server.url, listener), adminToken = await login(server.url, admin);
  assert.match(token, session);
  const covers = await covered(as(server.url, listener), [ids['album.folderCover'], ids['album.compilation'], ids['album.twoDiscs']]);
  const player = new Subsonic(server.url, { u: listener.username, password: apiSecret(listener) }, { client: CLIENT });
  assert.equal((await player.allSongs()).length, copy.manifest.counts.songs);
  // changed without Navidrome: a password of its own making, a user it never saw
  const changed = { username: listener.username, password: randomBytes(9).toString('hex') }, guest = { username: 'guest', password: randomBytes(9).toString('hex') };
  const put = await webJson(server.url, '/sonus/v1/me/password', { method: 'PUT', token, body: { currentPassword: listener.password, newPassword: changed.password } });
  assert.equal(put.status, 200, JSON.stringify(put.json));
  await makeUser(server.url, adminToken, guest, true);
  const before = { users: [changed, guest, admin], token: put.json.token, userId: listener.id, covers };
  await stop();
  const without = { ...state, library: { ...state.library, users: state.library.users + 1 } };
  assert.deepEqual(kept(db), without, 'taking the database over left the secrets, the covers and the last scan alone');

  await t.test('with Navidrome again, the Rust scanner scanning: the way back', async () => {
    server = await start({ off: false, env: { ...env, SONUS_SCANNER: 'rust' } });
    await sameAsBefore(server, before);
    await navidromeAgrees(server, before);
    assert.notEqual((await webJson(server.navidrome, '/api/user', { token })).status, 200, 'the session the new password ended stays ended');
    assert.equal((await new Subsonic(server.url, { u: listener.username, password: apiSecret(listener) }, { client: CLIENT }).call('ping')).body.status, 'ok', 'an app password from before');
    await sleep(6000);
    await stop();
    assert.deepEqual(kept(db), without);
  });

  await t.test('and without it once more', async () => {
    server = await start({ off: true, env });
    await sameAsBefore(server, before);
    await stop();
    assert.deepEqual(kept(db), without);
  });
});

test('a data folder with a Sonus server\'s files and no database is no new server: refused, and nothing is made', { timeout: 120_000 }, async () => {
  // a template that names another folder than before, or a disk that is not there: an empty server would open with its page
  // for the first admin
  const traces = { artwork: 'artwork/hashed/ab/abcdef.jpg', cache: 'cache/images/x', 'the playback library': 'sonus-renditions/00/x.opus', 'the mirror': 'sonus-mirror.db' };
  await Promise.all(Object.entries(traces).map(async ([what, file]) => {
    const copy = await goldenCopy({ empty: true });
    mkdirSync(dirname(join(copy.folder, file)), { recursive: true });
    writeFileSync(join(copy.folder, file), 'x');
    try {
      // (the folder is looked at afterwards: not removed when the start fails)
      await assert.rejects(startGatewayOnGolden({ copy: { ...copy, remove: async () => {} }, off: true }).then(s => s.stop()), e => {
        assert.match(e.message, /the gateway stopped/, what);
        const top = file.split('/')[0];
        assert.ok(e.message.includes('navidrome.db') && e.message.includes(top), `${what}: the log says which file is missing and what is there:\n${e.message}`);
        return true;
      });
      assert.ok(!existsSync(join(copy.folder, 'navidrome.db')), `${what}: no database was made`);
    } finally { await copy.remove(); }
  }));
});

test('what is not provided says so and changes nothing; no credential is logged', { timeout: 120_000 }, async t => {
  const server = await startGatewayOnGolden({ off: true, env: { ND_LOGLEVEL: 'debug', SONUS_LOG: 'debug', ND_SONUS_TWOFACTOR: 'off' } });
  t.after(() => server.stop());
  const { users: { listener, secure }, ids } = server.manifest, db = join(server.data, 'navidrome.db');
  const api = new Subsonic(server.url, { u: listener.username, password: apiSecret(listener) }, { client: CLIENT });
  const marks = () => query(db, 'SELECT user_id, item_id, starred, rating, play_count FROM annotation ORDER BY user_id, item_id');
  const before = marks();

  // told of an error, an app does it again: so nothing may have been done
  const inXml = async (method, params) => (await api.fetch(method, { ...params, f: 'xml' })).text();
  for (const [method, params] of [['star', { id: ids['track.wav'] }], ['setRating', { id: ids['track.wav'], rating: 5 }], ['scrobble', { id: ids['track.wav'] }], ['createPlaylist', { name: 'In XML' }], ['deletePlaylist', { id: ids['playlist.own'] }]]) {
    assert.match(await inXml(method, params), /status="failed".*JSON only/s, method);
  }
  for (const [method, params] of [['createBookmark', { id: ids['track.wav'], position: 1 }], ['createShare', { id: ids['track.wav'] }], ['savePlayQueueByIndex', { id: ids['track.wav'] }]]) {
    assert.match((await api.call(method, params)).body.error?.message ?? '', /not supported/, method);
  }
  assert.deepEqual(marks(), before, 'no star, rating or play');
  assert.deepEqual(query(db, "SELECT name FROM playlist WHERE name IN ('In XML', 'Road Trip')"), [{ name: 'Road Trip' }]);
  assert.deepEqual([query(db, 'SELECT 1 FROM bookmark'), query(db, 'SELECT 1 FROM share')], [[], []]);
  // Sonus Connect version 1 and a web session on the Subsonic API opened for Navidrome's interface only
  const one = socket(connectUrl(server.url, api.query().toString(), { protocol: '' }), 'version 1');
  await assert.rejects(one.opened, /did not open/);
  const two = socket(connectUrl(server.url, api.query().toString()), 'version 2');
  await two.opened;
  await two.close();
  const token = await login(server.url, listener);
  assert.match(token, session);
  assert.equal((await new Subsonic(server.url, {}, { client: CLIENT }).call('ping', { u: listener.username, jwt: token })).body.error?.code, 40);

  await new Subsonic(server.url, { apiKey: secure.apiKey }, { client: CLIENT }).ok('ping');
  const log = server.log();
  assert.ok(!/\blevel=(info|debug|warn|error)\b/.test(log), 'no Navidrome logs here');
  for (const secret of [listener.password, apiSecret(listener), secure.apiKey, token]) assert.ok(!log.includes(secret) && !log.includes(encodeURIComponent(secret)), 'a credential is in the log');
});
