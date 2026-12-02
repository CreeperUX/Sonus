// Step 7e end to end (docs/scanner.md §4.12): the Rust server (cargo run in server/) with SONUS_SCANNER=rust, running
// the frozen Navidrome on a golden copy with a music folder of its own, and every scan entry of §5.1 checked against the
// real Go:
//  - start-up: a condition Go's start-up scans for whatever Scanner.Enabled says (FullScanAfterMigration, set before
//    the start) is scanned by the Rust server first, and Navidrome scans nothing;
//  - Navidrome's watcher and schedule do not start (Scanner.Enabled off in its environment);
//  - Subsonic getScanStatus and startScan (JSON and XML) are answered by the Rust server, whose scan it is;
//  - a scan asked for in the first seconds after Navidrome answers is refused (the start-up hold);
//  - /api/library and /api/missing writes are refused;
//  - the Rust folder watcher scans a file put into the music folder.
// Navidrome's own log lines (level=…) are read for any sign of its scanner the whole time.
// Usage: node tools/scanner/verify-7e.mjs   (runs hidden; prints the checks; exit code 1 when one fails)
import { cp, copyFile, mkdir, readdir } from 'node:fs/promises';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { startGatewayOnGolden } from '../contract/diff.mjs';
import { goldenCopy } from '../fixtures/serve.mjs';

const results = [];
const check = (name, ok, detail = '') => results.push({ name, ok: !!ok, detail });
const sleep = ms => new Promise(done => setTimeout(done, ms));

const copy = await goldenCopy();
const music = join(copy.folder, 'music');
await cp(copy.manifest.server.musicFolder, music, { recursive: true });
const dbFile = join(copy.folder, 'navidrome.db');
const query = (sql, ...args) => {
  const db = new DatabaseSync(dbFile, { readOnly: true });
  try { return db.prepare(sql).get(...args); } finally { db.close(); }
};
{
  const db = new DatabaseSync(dbFile);
  db.prepare('UPDATE library SET path = ? WHERE id = 1').run(music);
  db.prepare("INSERT INTO property (id, value) VALUES ('FullScanAfterMigration', '1') ON CONFLICT(id) DO UPDATE SET value = '1'").run();
  db.close();
}
copy.env.ND_MUSICFOLDER = music;
const before = query("SELECT value FROM property WHERE id = 'LastScanStartTime'")?.value;

// Navidrome logs at info, so that any scan of its would show
const env = { SONUS_SCANNER: 'rust', SONUS_LOG: 'info', ND_LOGLEVEL: 'info', ND_SCANNER_WATCHERWAIT: '1s' };
const gw = await startGatewayOnGolden({ env, copy });
// Navidrome's lines are logfmt (level=… msg="…"); a scan of its says one of these
const GO_SCAN = /msg="(Full scan required after migration|Resuming interrupted scan|PID config changed|Executing initial scan|Scanner: |Scan completed|Scan failed|Triggering on-demand scan|On-demand scan complete|Watcher started|Started watcher|Scheduling periodic scan|Watcher: Triggering)/;
const goScans = () => gw.log().split(/\r?\n/).filter(line => /level=/.test(line) && GO_SCAN.test(line));
try {
  const admin = gw.manifest.users.admin;
  // two-step verification is required on the golden server: Subsonic signs in with an app password
  const auth = `u=${encodeURIComponent(admin.username)}&p=${encodeURIComponent(admin.appPassword ?? admin.password)}&v=1.16.1&c=verify-7e`;
  const get = async (path, init) => {
    const response = await fetch(`${gw.url}${path}`, init);
    return { status: response.status, answered: response.headers.get('x-sonus-answered'), text: await response.text() };
  };

  // start-up
  const log = gw.log();
  check('the start-up condition was scanned by the Rust server first', log.includes('the Sonus scanner scans first') && log.includes('start-up scan done'));
  check('the migration flag is cleared', query("SELECT value FROM property WHERE id = 'FullScanAfterMigration'") === undefined);
  const startTime = query("SELECT value FROM property WHERE id = 'LastScanStartTime'")?.value;
  check('the start-up scan is the Rust server\'s (a full one)', startTime !== before && query("SELECT value FROM property WHERE id = 'LastScanType'")?.value === 'full', `${before} -> ${startTime}`);
  check('Navidrome says its automatic scanning is off', /Automatic Scanning is DISABLED/.test(log));

  // Subsonic
  const songs = query('SELECT total_songs AS n FROM library WHERE id = 1').n;
  let r = await get(`/rest/getScanStatus?${auth}&f=json`);
  const status = JSON.parse(r.text)['subsonic-response']?.scanStatus;
  check('getScanStatus (JSON) is answered by the Rust server', r.answered === 'rust' && status && status.scanning === false && status.count === songs, r.text.slice(0, 300));
  r = await get(`/rest/getScanStatus?${auth}`);
  check('getScanStatus (XML) is answered by the Rust server', r.answered === 'rust' && r.text.includes('<scanStatus scanning="false"'), r.text.slice(0, 300));
  // the first seconds after Navidrome answers: no scan starts (its start-up reads whether one is in progress)
  r = await get(`/rest/startScan?${auth}&f=json`);
  check('a scan asked for in the first seconds after Navidrome answers is refused', r.answered === 'rust' && JSON.parse(r.text)['subsonic-response']?.status === 'failed' && gw.log().includes('the server is starting'), r.text.slice(0, 300));
  for (let i = 0; i < 60 && JSON.parse(r.text)['subsonic-response']?.status === 'failed'; i++) {
    await sleep(500);
    r = await get(`/rest/startScan?${auth}&f=json`);
  }
  check('startScan is answered by the Rust server', r.answered === 'rust' && JSON.parse(r.text)['subsonic-response']?.scanStatus, r.text.slice(0, 300));
  let polled = '';
  for (let i = 0; i < 240; i++) {
    polled = (await get(`/rest/getScanStatus?${auth}&f=json`)).text;
    const s = JSON.parse(polled)['subsonic-response']?.scanStatus;
    if (!s || !s.scanning) break;
    await sleep(250);
  }
  check('getScanStatus answers while the scan runs and after', JSON.parse(polled)['subsonic-response']?.scanStatus?.scanning === false, polled.slice(0, 300));
  const afterStart = query("SELECT value FROM property WHERE id = 'LastScanStartTime'")?.value;
  check('the scan startScan asked for ran (in the Rust server)', afterStart !== startTime, `${startTime} -> ${afterStart}`);

  // Navidrome's own API
  r = await get('/api/library', { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{"name":"x","path":"/x"}' });
  check('POST /api/library is refused', r.status === 403, `${r.status} ${r.text.slice(0, 120)}`);
  r = await get('/api/library/1', { method: 'PUT', headers: { 'content-type': 'application/json' }, body: '{}' });
  check('PUT /api/library/1 is refused', r.status === 403, `${r.status}`);
  r = await get('/api/missing', { method: 'DELETE' });
  check('DELETE /api/missing is refused', r.status === 403, `${r.status}`);

  // the Rust folder watcher: a file put into the music folder is scanned in
  const source = (await readdir(music, { recursive: true })).find(f => /\.mp3$/i.test(f));
  await mkdir(join(music, 'Verify 7e'), { recursive: true });
  let found = false;
  for (let i = 0; i < 6 && !found; i++) {
    await copyFile(join(music, source), join(music, 'Verify 7e', `0${i} - new.mp3`));
    for (let j = 0; j < 40 && !found; j++) {
      await sleep(250);
      found = query("SELECT count(*) AS n FROM media_file WHERE path LIKE 'Verify 7e%'").n > 0;
    }
  }
  check('the Rust folder watcher scanned a new file', found);
  check('a selective quick scan scanned it', query("SELECT value FROM property WHERE id = 'LastScanType'")?.value === 'quick-selective');

  const scans = goScans();
  check('Navidrome scanned nothing the whole time', scans.length === 0, scans.slice(0, 5).join('\n'));
} finally {
  await gw.stop();
}
for (const { name, ok, detail } of results) console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${ok || !detail ? '' : `\n     ${detail}`}`);
const failed = results.filter(r => !r.ok).length;
console.log(`${results.length - failed} of ${results.length} checks passed`);
process.exit(failed ? 1 : 0);
