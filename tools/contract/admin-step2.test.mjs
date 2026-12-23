// Real Go parity for `/sonus/v1` phase 6 step 2: every write the Rust server makes through the management API is
// read back through the frozen Go Navidrome's own `/api` (and its Subsonic scan methods), and what the Rust server
// shows is what Go shows: the library and its rename, scan control, missing files and Go's clean-up after deleting
// them, players, the admin's playlist view and its M3U8 export (byte for byte), and that every admin route refuses
// non-admins and never reaches Go.
//
// Run after `node tools/fixtures/build.mjs`:
//   node --test tools/contract/admin-step2.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { startGatewayOnGolden } from './diff.mjs';
import { besideNavidrome } from './lib/off.mjs';

async function login(base, username, password) {
  const res = await fetch(`${base}/auth/login`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ username, password }),
  });
  return { status: res.status, body: await res.json().catch(() => null) };
}

async function sonus(base, method, path, { token, body } = {}) {
  const headers = {};
  if (token) headers['X-ND-Authorization'] = `Bearer ${token}`;
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  const res = await fetch(`${base}/sonus/v1${path}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  const text = await res.text();
  let json = null;
  try { json = text ? JSON.parse(text) : null; } catch { /* not JSON */ }
  return { status: res.status, headers: res.headers, json, text };
}

async function goApi(goBase, path, token, headers = {}) {
  const res = await fetch(`${goBase}/api${path}`, { headers: { 'X-ND-Authorization': `Bearer ${token}`, ...headers } });
  const text = await res.text();
  let json = null;
  try { json = text ? JSON.parse(text) : null; } catch { /* not JSON */ }
  return { status: res.status, headers: res.headers, json, text };
}

const sleep = ms => new Promise(r => setTimeout(r, ms));

async function until(what, check, ms = 60_000) {
  const end = Date.now() + ms;
  for (;;) {
    const got = await check();
    if (got) return got;
    if (Date.now() > end) throw new Error(`timed out: ${what}`);
    await sleep(250);
  }
}

test('Rust /sonus/v1 step 2 writes read back identically through Go /api, and non-admins are refused', { timeout: 900_000, skip: besideNavidrome('it reads every write back') }, async t => {
  const rust = await startGatewayOnGolden({ env: { ND_SONUS_TWOFACTOR: 'off', ND_LOGLEVEL: 'debug' } });
  t.after(() => rust.stop());
  const { admin, listener } = rust.manifest.users;
  const file = join(rust.data, 'navidrome.db');
  const sql = (statement, ...args) => {
    const db = new DatabaseSync(file);
    try {
      db.exec('PRAGMA busy_timeout = 10000');
      return statement.trim().toUpperCase().startsWith('SELECT') ? db.prepare(statement).all(...args) : db.prepare(statement).run(...args);
    } finally { db.close(); }
  };

  const adminToken = (await login(rust.url, admin.username, admin.password)).body.token;
  const listenerToken = (await login(rust.url, listener.username, listener.password)).body.token;
  const goToken = (await login(rust.navidrome, admin.username, admin.password)).body.token;
  assert.ok(adminToken && listenerToken && goToken, 'signed in');
  const goRest = (method, query = '') =>
    fetch(`${rust.navidrome}/rest/${method}?u=${encodeURIComponent(admin.username)}&p=${encodeURIComponent(admin.password)}&v=1.16.1&c=step2-test&f=json${query}`)
      .then(r => r.json()).then(j => j['subsonic-response']);

  // 1. a listener is refused every admin route; their own players are theirs
  for (const [method, path, body] of [
    ['GET', '/library'], ['PATCH', '/library', { name: 'x' }], ['GET', '/scan'], ['POST', '/scan', {}],
    ['GET', '/missing'], ['POST', '/missing/delete', { all: true }], ['DELETE', '/missing/x'],
    ['GET', '/playlists'], ['PATCH', '/playlists/x', { public: true }], ['DELETE', '/playlists/x'], ['GET', '/playlists/x/export'],
    ['GET', '/now-playing'], ['GET', '/system'], ['GET', '/config'], ['GET', '/events'],
  ]) {
    const r = await sonus(rust.url, method, path, { token: listenerToken, body });
    assert.equal(r.status, 403, `listener ${method} ${path}: ${r.text}`);
    assert.equal(r.json?.code, 'forbidden');
  }
  assert.equal((await sonus(rust.url, 'GET', '/players', { token: listenerToken })).status, 200);

  // 2. the library: shown as Go shows it, renamed as Go reads it back
  const library = await sonus(rust.url, 'GET', '/library', { token: adminToken });
  assert.equal(library.status, 200, library.text);
  const goLibrary = await goApi(rust.navidrome, `/library/${library.json.id}`, goToken);
  assert.equal(goLibrary.status, 200, goLibrary.text);
  for (const [ours, go] of [['name', 'name'], ['path', 'path'], ['totalSongs', 'totalSongs'], ['totalAlbums', 'totalAlbums'], ['totalMissingFiles', 'totalMissingFiles']]) {
    assert.deepEqual(library.json[ours], goLibrary.json[go], `library ${ours}`);
  }
  const renamed = await sonus(rust.url, 'PATCH', '/library', { token: adminToken, body: { name: 'Sonus 曲库' } });
  assert.equal(renamed.status, 200, renamed.text);
  const goRenamed = await goApi(rust.navidrome, `/library/${library.json.id}`, goToken);
  assert.equal(goRenamed.json.name, 'Sonus 曲库', 'Go reads the new name at once');
  assert.equal(goRenamed.json.path, goLibrary.json.path, 'the path is untouched');
  assert.notEqual(goRenamed.json.updatedAt, goLibrary.json.updatedAt, 'updated_at moved');

  // 3. scan control: Rust shows Go's status, starts Go's scanner, and Go's own status agrees
  const goBefore = (await goRest('getScanStatus')).scanStatus;
  const before = await sonus(rust.url, 'GET', '/scan', { token: adminToken });
  assert.equal(before.status, 200, before.text);
  assert.equal(before.json.scanning, goBefore.scanning);
  assert.equal(before.json.count, goBefore.count);
  assert.equal(before.json.folderCount, goBefore.folderCount);
  assert.equal(Date.parse(before.json.lastScan), Date.parse(goBefore.lastScan), 'the same last scan');
  const started = await sonus(rust.url, 'POST', '/scan', { token: adminToken, body: { full: false } });
  assert.equal(started.status, 202, started.text);
  const after = await until('Go\'s scan to finish', async () => {
    const s = (await goRest('getScanStatus')).scanStatus;
    return !s.scanning && Date.parse(s.lastScan) > Date.parse(goBefore.lastScan) ? s : null;
  });
  const ours = await sonus(rust.url, 'GET', '/scan', { token: adminToken });
  assert.equal(ours.json.scanning, false);
  assert.equal(Date.parse(ours.json.lastScan), Date.parse(after.lastScan), 'the scan Rust started is the one Go ran');
  assert.equal(ours.json.scanType, after.scanType);
  // Go registered the gateway's scan requests as a player of the admin's: hidden from the admin's list
  assert.ok(sql("SELECT id FROM player WHERE client = 'sonus-admin'").length >= 1, 'Go registered a sonus-admin player');
  const players = await sonus(rust.url, 'GET', '/players?limit=200', { token: adminToken });
  assert.ok(!players.json.items.some(p => p.client === 'sonus-admin'), 'never shown');
  assert.equal((await sonus(rust.url, 'POST', '/scan', { token: adminToken, body: { targets: [{ libraryId: 99, folderPath: '' }] } })).status, 404);

  // 4. a player: made by a Subsonic request of the listener's, an old limit set as the old UI would, then changed here
  const ping = await fetch(`${rust.url}/rest/getAlbumList2?type=newest&u=${listener.username}&p=${encodeURIComponent(listener.password)}&v=1.16.1&c=step2-client&f=json`);
  assert.equal(ping.status, 200);
  const mine = await sonus(rust.url, 'GET', '/players', { token: listenerToken });
  const player = mine.json.items.find(p => p.client === 'step2-client');
  assert.ok(player, `the listener's player: ${mine.text}`);
  assert.ok(mine.json.items.every(p => p.userId === listener.id), 'a listener sees their own only');
  const transcoding = sql('SELECT id FROM transcoding ORDER BY name LIMIT 1')[0].id;
  sql('UPDATE player SET transcoding_id = ?, max_bit_rate = 96 WHERE id = ?', transcoding, player.id);
  const goPlayerBefore = (await goApi(rust.navidrome, `/player/${player.id}`, goToken)).json;
  assert.equal(goPlayerBefore.transcodingId, transcoding);
  const renamed2 = await sonus(rust.url, 'PATCH', `/players/${player.id}`, { token: listenerToken, body: { name: 'Step 2 phone' } });
  assert.equal(renamed2.status, 400, "no renames: the device's next request would name it again");
  const changed = await sonus(rust.url, 'PATCH', `/players/${player.id}`, { token: listenerToken, body: { reportRealPath: true, clearTranscoding: true } });
  assert.equal(changed.status, 200, changed.text);
  const goPlayer = (await goApi(rust.navidrome, `/player/${player.id}`, goToken)).json;
  assert.equal(goPlayer.name, goPlayerBefore.name);
  assert.equal(goPlayer.reportRealPath, true);
  assert.equal(goPlayer.transcodingId, '');
  assert.equal(goPlayer.maxBitRate, 0);
  for (const kept of ['userId', 'client', 'userAgent', 'ip', 'lastSeen', 'scrobbleEnabled']) assert.deepEqual(goPlayer[kept], goPlayerBefore[kept], `player ${kept} kept`);
  assert.equal((await sonus(rust.url, 'DELETE', `/players/${player.id}`, { token: listenerToken })).status, 204);
  assert.equal((await goApi(rust.navidrome, `/player/${player.id}`, goToken)).status, 404);

  // 5. playlists: the flags alone leave updatedAt; a name moves it; the export is Go's, byte for byte; deleted
  const own = rust.manifest.ids['playlist.own'];
  const goPl = async id => (await goApi(rust.navidrome, `/playlist/${id}`, goToken)).json;
  const list = await sonus(rust.url, 'GET', '/playlists?limit=200', { token: adminToken });
  assert.equal(list.status, 200, list.text);
  const ourPl = list.json.items.find(p => p.id === own);
  const goPl0 = await goPl(own);
  for (const key of ['name', 'comment', 'ownerId', 'ownerName', 'public', 'songCount', 'path', 'sync']) assert.deepEqual(ourPl[key], goPl0[key], `playlist ${key}`);
  assert.equal(Date.parse(ourPl.updatedAt), Date.parse(goPl0.updatedAt));
  const flags = await sonus(rust.url, 'PATCH', `/playlists/${own}`, { token: adminToken, body: { public: !goPl0.public } });
  assert.equal(flags.status, 200, flags.text);
  const goPl1 = await goPl(own);
  assert.equal(goPl1.public, !goPl0.public);
  assert.equal(goPl1.updatedAt, goPl0.updatedAt, 'flags only: updatedAt left alone, as Go\'s applyFlagsOnly');
  const content = await sonus(rust.url, 'PATCH', `/playlists/${own}`, { token: adminToken, body: { name: 'Step 2 list', comment: 'renamed by Rust', ownerId: admin.id ?? sql('SELECT id FROM user WHERE user_name = ?', admin.username)[0].id } });
  assert.equal(content.status, 200, content.text);
  const goPl2 = await goPl(own);
  assert.equal(goPl2.name, 'Step 2 list');
  assert.equal(goPl2.comment, 'renamed by Rust');
  assert.equal(goPl2.ownerName, admin.username);
  assert.notEqual(goPl2.updatedAt, goPl0.updatedAt);
  assert.equal(goPl2.songCount, goPl0.songCount, 'the counters as Go counts them');
  assert.equal(Math.fround(goPl2.duration), Math.fround(goPl0.duration));
  const ourExport = await fetch(`${rust.url}/sonus/v1/playlists/${own}/export`, { headers: { 'X-ND-Authorization': `Bearer ${adminToken}` } });
  const goExport = await goApi(rust.navidrome, `/playlist/${own}/tracks`, goToken, { Accept: 'audio/x-mpegurl' });
  assert.equal(ourExport.status, 200);
  assert.equal(goExport.status, 200, goExport.text);
  assert.equal(await ourExport.text(), goExport.text, 'the M3U8 Go exports, byte for byte');
  assert.equal(ourExport.headers.get('content-disposition'), goExport.headers.get('content-disposition'));
  // a smart playlist renamed: Go still loads it, its rules as they were
  const smart = rust.manifest.ids['playlist.smart'];
  const goSmart0 = await goPl(smart);
  const renamedSmart = await sonus(rust.url, 'PATCH', `/playlists/${smart}`, { token: adminToken, body: { name: 'Smart renamed', comment: 'by Rust' } });
  assert.equal(renamedSmart.status, 200, renamedSmart.text);
  assert.equal(renamedSmart.json.isSmart, true);
  const goSmart1 = await goPl(smart);
  assert.equal(goSmart1.name, 'Smart renamed');
  assert.equal(goSmart1.comment, 'by Rust');
  assert.deepEqual(goSmart1.rules, goSmart0.rules, 'the rules Go reads are the same');
  assert.notEqual(goSmart1.updatedAt, goSmart0.updatedAt);
  // a smart playlist made here (docs/protocol/smart-playlists.md): Go reads the rules, picks the same songs, and writes
  // them back as they are stored
  const made = await fetch(`${rust.url}/rest/saveSonusSmartPlaylist`, { method: 'POST', body: new URLSearchParams({ u: admin.username, p: admin.password, v: '1.16.1', c: 'step2-test', f: 'json', name: 'Made by Rust', comment: 'a & b', public: 'true',
    rules: JSON.stringify({ any: [{ contains: { title: 'a <b> & "c"' } }, { all: [{ gt: { duration: 0.5 } }, { isNot: { loved: true } }] }, { inTheLast: { dateadded: 30 } }], sort: '-title,album', limit: 12 }) }) })
    .then(r => r.json()).then(j => j['subsonic-response'].sonusSmartPlaylist);
  assert.ok(made?.id, 'a smart playlist was made');
  const stored = () => sql('SELECT typeof(rules) AS kind, CAST(rules AS TEXT) AS rules, song_count FROM playlist WHERE id = ?', made.id)[0], tracks = () => sql('SELECT media_file_id FROM playlist_tracks WHERE playlist_id = ? ORDER BY id', made.id).map(r => r.media_file_id);
  const rulesOfRust = stored().rules, kindOfRust = stored().kind, songsOfRust = tracks();
  assert.equal(songsOfRust.length, 12); assert.equal(stored().song_count, 12); assert.equal(made.rules, rulesOfRust);
  const goMade = await goPl(made.id);
  assert.deepEqual([goMade.name, goMade.comment, goMade.public, goMade.ownerName, goMade.songCount], ['Made by Rust', 'a & b', true, admin.username, 12]);
  assert.deepEqual(goMade.rules, JSON.parse(rulesOfRust));
  sql('UPDATE playlist SET evaluated_at = NULL WHERE id = ?', made.id);
  assert.deepEqual((await goRest('getPlaylist', `&id=${made.id}`)).playlist.entry.map(s => s.id), songsOfRust, 'Go picks the same songs, in the same order');
  assert.deepEqual(tracks(), songsOfRust);
  assert.equal((await goRest('updatePlaylist', `&playlistId=${made.id}&name=Renamed+by+Go`)).status, 'ok');
  assert.deepEqual([stored().rules, stored().kind], [rulesOfRust, kindOfRust], 'the bytes Go writes the rules in');

  assert.equal((await sonus(rust.url, 'DELETE', `/playlists/${own}`, { token: adminToken })).status, 204);
  assert.equal((await goApi(rust.navidrome, `/playlist/${own}`, goToken)).status, 404);

  // 6. missing files: listed as Go lists them; deleted, then Go's clean-up, as Go reads it
  const albums = sql("SELECT album_id, count(*) AS n FROM media_file WHERE missing = 0 AND album_id != '' GROUP BY album_id ORDER BY album_id");
  const lone = albums.find(a => a.n === 1), several = albums.find(a => a.n >= 3);
  assert.ok(lone && several, 'an album with one song and one with three or more');
  const loneSong = sql('SELECT id FROM media_file WHERE album_id = ?', lone.album_id)[0].id;
  const someSong = sql('SELECT id FROM media_file WHERE album_id = ? ORDER BY path LIMIT 1', several.album_id)[0].id;
  sql(`UPDATE media_file SET missing = 1 WHERE id IN (?, ?)`, loneSong, someSong);
  const missing = await sonus(rust.url, 'GET', '/missing?limit=200', { token: adminToken });
  assert.equal(missing.status, 200, missing.text);
  const goMissing = await goApi(rust.navidrome, '/missing?_end=200&_start=0', goToken);
  assert.deepEqual(missing.json.items.map(m => m.id).sort(), goMissing.json.map(m => m.id).sort(), 'the same missing files');
  assert.deepEqual(missing.json.items.map(m => m.id).sort(), [loneSong, someSong].sort());
  assert.equal((await sonus(rust.url, 'DELETE', `/missing/${loneSong}`, { token: adminToken })).status, 204);
  assert.equal((await goApi(rust.navidrome, `/song/${loneSong}`, goToken)).status, 404);
  assert.equal((await goApi(rust.navidrome, `/album/${lone.album_id}`, goToken)).status, 404, 'Go no longer has the album the GC purged');
  // (every missing-file delete takes the admin's own code; two-step verification is off on this server, so none is
  // asked: server/tests/admin.rs checks the codes)
  const all = await sonus(rust.url, 'POST', '/missing/delete', { token: adminToken, body: { all: true } });
  assert.deepEqual([all.status, all.json], [200, { deleted: 1 }]);
  assert.deepEqual((await goApi(rust.navidrome, '/missing', goToken)).json, [], 'Go lists none');
  await until('the album recomputed from the songs it has left', async () => (await goApi(rust.navidrome, `/album/${several.album_id}`, goToken)).json?.songCount === several.n - 1, 20_000);

  // 7. the read-only pages answer, and the settings show no secret
  assert.equal((await sonus(rust.url, 'GET', '/now-playing', { token: adminToken })).status, 200);
  const system = await sonus(rust.url, 'GET', '/system', { token: adminToken });
  assert.equal(system.status, 200, system.text);
  assert.equal(system.json.stats.missingFiles, 0);
  const config = await sonus(rust.url, 'GET', '/config', { token: adminToken });
  assert.equal(config.status, 200, config.text);
  const key = config.json.groups.flatMap(g => g.items).find(i => i.key === 'PasswordEncryptionKey');
  assert.ok(key && key.value === null && key.sensitive === true, JSON.stringify(key));

  // 8. Navidrome never received a single /sonus/v1 request (its log lines carry `level=`)
  const navidromeSonusLines = rust.log().split(/\r?\n/).filter(l => /\blevel=/.test(l) && l.includes('/sonus/v1'));
  assert.deepEqual(navidromeSonusLines, [], 'Navidrome debug log must contain zero /sonus/v1 requests');
});
