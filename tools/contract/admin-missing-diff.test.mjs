// Deleting missing files, Navidrome's way and the Rust server's, compared table by table: two copies of the golden
// database, the same songs marked missing (with a bookmark, annotations and scrobbles on them), the frozen Navidrome
// alone on one (`DELETE /api/missing`), the Rust server on the other (`/sonus/v1/missing`, which ports Go's
// `deleteMissing`, `SQLStore.GC` and the stats refresh after it: `server/src/admin/maintenance.rs`). First a few by
// id (one of them a song that is there, which stays), then all the rest; after each, once both background refreshes
// are done, every table they touch must hold the same rows, but for the times written during the run.
//
// Run after `node tools/fixtures/build.mjs`:
//   node --test tools/contract/admin-missing-diff.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { startGatewayOnGolden } from './diff.mjs';
import { goldenCopy } from '../fixtures/serve.mjs';
import { freePort, startNavidrome } from '../fixtures/lib/navidrome.mjs';

const TIME = /^(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d)(\.\d{1,9})?([+-]\d\d:\d\d)$/;
const TABLES = ['album', 'album_artists', 'album_tags', 'artist', 'library_artist', 'folder', 'annotation', 'bookmark', 'scrobbles', 'tag',
  'library_tag', 'playlist', 'playlist_tracks', 'media_file', 'media_file_artists', 'media_file_tags'];

function open(file, readOnly = true) {
  const db = new DatabaseSync(file, { readOnly });
  db.exec('PRAGMA busy_timeout = 10000');
  return db;
}

/** Every touched table's rows, sorted; a time written during the run (at or after `since`) as `<now OFFSET>`. */
function dump(file, since) {
  const db = open(file);
  const norm = v => {
    if (typeof v !== 'string') return v;
    const m = TIME.exec(v);
    if (!m) return v;
    const t = Date.parse(`${m[1].replace(' ', 'T')}${(m[2] ?? '').slice(0, 4)}${m[3]}`);
    return t >= since - 1000 ? `<now ${m[3]}>` : v;
  };
  const out = {};
  try {
    for (const table of TABLES) {
      out[table] = db.prepare(`SELECT * FROM ${table}`).all().map(r => {
        const row = Object.fromEntries(Object.entries(r).map(([k, v]) => [k, norm(v)]));
        // Go joins the participants' names in its map's (random) order
        if (table === 'album' && typeof row.search_participants === 'string') row.search_participants = row.search_participants.split(' ').sort().join(' ');
        return JSON.stringify(row);
      }).sort();
    }
    // a playlist's cover queued anew; one Navidrome's artwork worker took from the queue during the run counts too
    const queued = db.prepare("SELECT item_id FROM artwork_queue WHERE item_kind = 'pl'").all().map(r => r.item_id);
    const done = db.prepare("SELECT item_id, attempted_at FROM item_artwork WHERE item_kind = 'pl'").all()
      .filter(r => String(norm(r.attempted_at)).startsWith('<now')).map(r => r.item_id);
    out.playlist_covers_queued = [...new Set([...queued, ...done])].sort();
  } finally { db.close(); }
  return out;
}

/** Waits until the album, artist and playlist rows stop changing (the background refreshes are done). */
async function settled(file, { still = 2500, most = 60_000 } = {}) {
  const print = () => {
    const db = open(file);
    try { return JSON.stringify(['album', 'library_artist', 'artist', 'album_artists', 'playlist'].map(t => db.prepare(`SELECT * FROM ${t}`).all())); } finally { db.close(); }
  };
  const start = Date.now();
  let last = print(), since = Date.now();
  for (;;) {
    await new Promise(r => setTimeout(r, 250));
    const now = print();
    if (now !== last) { last = now; since = Date.now(); }
    if (Date.now() - since >= still) return;
    if (Date.now() - start > most) throw new Error('the database never settled');
  }
}

function differences(a, b) {
  const out = [];
  for (const table of Object.keys(a)) {
    const left = new Set(a[table]), right = new Set(b[table]);
    for (const row of a[table]) if (!right.has(row)) out.push(`${table}: Navidrome only: ${row}`);
    for (const row of b[table]) if (!left.has(row)) out.push(`${table}: Rust only: ${row}`);
  }
  return out;
}

/** The songs this test marks missing, picked the same way on any golden database. */
function pick(file) {
  const db = open(file);
  try {
    const albums = db.prepare("SELECT album_id, count(*) AS n FROM media_file WHERE album_id != '' GROUP BY album_id ORDER BY album_id").all();
    const lone = albums.find(a => a.n === 1);
    const big = albums.filter(a => a.n >= 3);
    assert.ok(lone && big.length >= 2, 'an album with one song and two with three or more');
    const inPlaylist = db.prepare(`SELECT mf.id FROM media_file mf JOIN playlist_tracks pt ON pt.media_file_id = mf.id
      WHERE mf.album_id = ? ORDER BY mf.path LIMIT 1`).get(big[0].album_id)
      ?? db.prepare('SELECT id FROM media_file WHERE album_id = ? ORDER BY path LIMIT 1').get(big[0].album_id);
    const loneSong = db.prepare('SELECT id FROM media_file WHERE album_id = ?').get(lone.album_id).id;
    const other = db.prepare('SELECT id FROM media_file WHERE album_id = ? ORDER BY path LIMIT 1').get(big[1].album_id).id;
    const kept = db.prepare('SELECT id FROM media_file WHERE album_id = ? ORDER BY path DESC LIMIT 1').get(big[1].album_id).id;
    return { byId: [loneSong, inPlaylist.id], laterAll: [other], kept };
  } finally { db.close(); }
}

/** The same state on a copy before any server opens it: songs missing, a bookmark, annotations and a scrobble on them. */
function prepare(file, songs, user) {
  const db = open(file, false);
  try {
    const missing = [...songs.byId, ...songs.laterAll];
    db.exec(`UPDATE media_file SET missing = 1 WHERE id IN (${missing.map(id => `'${id}'`).join(',')})`);
    const bookmark = db.prepare(`INSERT OR REPLACE INTO bookmark (user_id, item_id, item_type, comment, position, changed_by, created_at, updated_at)
      VALUES (?, ?, 'media_file', '', 1000, 'test', '2026-01-01 13:00:00+01:00', '2026-01-01 13:00:00+01:00')`);
    bookmark.run(user, songs.byId[0]);
    bookmark.run(user, songs.kept);
    const annotation = db.prepare("INSERT OR REPLACE INTO annotation (user_id, item_id, item_type, play_count, starred) VALUES (?, ?, 'media_file', 2, 1)");
    for (const id of missing) annotation.run(user, id);
    db.prepare('INSERT INTO scrobbles (media_file_id, user_id, submission_time) VALUES (?, ?, 1767268800)').run(songs.byId[1], user);
  } finally { db.close(); }
}

test('deleting missing files leaves the Rust server\'s database as Navidrome leaves its own', { timeout: 900_000 }, async t => {
  const env = { ND_SONUS_TWOFACTOR: 'off' };
  const [copyA, copyB] = [await goldenCopy(), await goldenCopy()];
  const songs = pick(join(copyA.folder, 'navidrome.db'));
  const { admin, listener } = copyA.manifest.users;
  for (const copy of [copyA, copyB]) prepare(join(copy.folder, 'navidrome.db'), songs, listener.id);

  const go = await startNavidrome(copyA.manifest.server.navidrome, { ...copyA.env, ...env, ND_PORT: String(await freePort()) });
  t.after(async () => { await go.stop(); await copyA.remove(); });
  const rust = await startGatewayOnGolden({ copy: copyB, env });
  t.after(() => rust.stop());
  const [fileA, fileB] = [join(copyA.folder, 'navidrome.db'), join(copyB.folder, 'navidrome.db')];

  const login = async base => {
    const res = await fetch(`${base}/auth/login`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ username: admin.username, password: admin.password }) });
    assert.equal(res.status, 200);
    return (await res.json()).token;
  };
  const [goToken, rustToken] = [await login(go.url), await login(rust.url)];
  const goDelete = query => fetch(`${go.url}/api/missing${query}`, { method: 'DELETE', headers: { 'X-ND-Authorization': `Bearer ${goToken}` } });
  const rustDelete = body => fetch(`${rust.url}/sonus/v1/missing/delete`, {
    method: 'POST', headers: { 'X-ND-Authorization': `Bearer ${rustToken}`, 'Content-Type': 'application/json' }, body: JSON.stringify(body),
  });
  await Promise.all([settled(fileA), settled(fileB)]);
  const since = Date.now();

  // 1. by id: two missing songs, and one that is there (which stays)
  const ids = [...songs.byId, songs.kept];
  const [byIdGo, byIdRust] = [await goDelete(`?${ids.map(id => `id=${id}`).join('&')}`), await rustDelete({ ids })];
  assert.equal(byIdGo.status, 200, await byIdGo.text());
  assert.deepEqual([byIdRust.status, await byIdRust.json()], [200, { deleted: 2 }]);
  await Promise.all([settled(fileA), settled(fileB)]);
  const first = differences(dump(fileA, since), dump(fileB, since));
  assert.deepEqual(first, [], `after the delete by id:\n${first.join('\n')}`);
  const db = open(fileB);
  try {
    assert.equal(db.prepare('SELECT count(*) AS n FROM media_file WHERE id = ?').get(songs.kept).n, 1, 'the song that is there stays');
    assert.equal(db.prepare('SELECT count(*) AS n FROM media_file WHERE missing = 1').get().n, 1);
  } finally { db.close(); }

  // 2. all the rest
  const [allGo, allRust] = [await goDelete(''), await rustDelete({ all: true })];
  assert.equal(allGo.status, 200, await allGo.text());
  assert.deepEqual([allRust.status, await allRust.json()], [200, { deleted: 1 }]);
  await Promise.all([settled(fileA), settled(fileB)]);
  const second = differences(dump(fileA, since), dump(fileB, since));
  assert.deepEqual(second, [], `after deleting all:\n${second.join('\n')}`);
});
