// Step 7e's Subsonic scan methods against the real Go (docs/scanner.md §4.12): the Rust server (cargo run in server/)
// is started twice on fresh copies of the golden database, once with SONUS_SCANNER=go (Navidrome answers and scans) and
// once with SONUS_SCANNER=rust (the Rust server does), and the two are compared:
//  - idle getScanStatus, JSON and XML, byte for byte (the same golden copy: the same last scan);
//  - a set of startScan calls, one after another, each waited out: the error code and message (or that it started),
//    then the LastScanType and LastScanError the scan left. fullScan on / t / TRUE; target 1:<absolute folder inside
//    the library>, x, 2:x, 1:; a user who is no admin.
// Usage: node tools/scanner/compare-7e-scan.mjs   (runs hidden; prints each difference; exit code 1 when one differs)
import { cp, readdir } from 'node:fs/promises';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { startGatewayOnGolden } from '../contract/diff.mjs';
import { goldenCopy } from '../fixtures/serve.mjs';

const sleep = ms => new Promise(done => setTimeout(done, ms));

async function run(mode) {
  const copy = await goldenCopy();
  const music = join(copy.folder, 'music');
  await cp(copy.manifest.server.musicFolder, music, { recursive: true });
  const dbFile = join(copy.folder, 'navidrome.db');
  const property = id => {
    const db = new DatabaseSync(dbFile, { readOnly: true });
    try { return db.prepare('SELECT value FROM property WHERE id = ?').get(id)?.value ?? ''; } finally { db.close(); }
  };
  {
    const db = new DatabaseSync(dbFile);
    db.prepare('UPDATE library SET path = ? WHERE id = 1').run(music);
    db.close();
  }
  copy.env.ND_MUSICFOLDER = music;
  const gw = await startGatewayOnGolden({ env: { SONUS_SCANNER: mode, SONUS_LOG: 'info', ND_LOGLEVEL: 'info' }, copy });
  const out = {};
  try {
    const auth = user => `u=${encodeURIComponent(user.username)}&p=${encodeURIComponent(user.appPassword ?? user.password)}&v=1.16.1&c=compare-7e`;
    const admin = auth(gw.manifest.users.admin), listener = auth(gw.manifest.users.listener);
    const get = async path => {
      const response = await fetch(`${gw.url}${path}`);
      return { answered: response.headers.get('x-sonus-answered') ?? 'navidrome', text: await response.text() };
    };
    out['idle getScanStatus (JSON)'] = (await get(`/rest/getScanStatus?${admin}&f=json`)).text;
    out['idle getScanStatus (XML)'] = (await get(`/rest/getScanStatus?${admin}`)).text;
    // past the Rust server's start-up hold (scans begin a few seconds after Navidrome answers); the same wait for Go
    await sleep(12_000);
    const folder = (await readdir(music, { withFileTypes: true })).find(e => e.isDirectory()).name;
    const cases = [
      ['fullScan=on', `${admin}&fullScan=on`],
      ['fullScan=t', `${admin}&fullScan=t`],
      ['fullScan=TRUE', `${admin}&fullScan=TRUE`],
      ['target 1:<absolute folder in the library>', `${admin}&target=${encodeURIComponent(`1:${join(music, folder)}`)}`],
      ['target x', `${admin}&target=x`],
      ['target 2:x', `${admin}&target=2:x`],
      ['target 1:', `${admin}&target=1:`],
      ['no admin', listener],
    ];
    for (const [name, query] of cases) {
      // LastScanStartTime is to the second: a scan must not start in the same second as the last one, or it is not seen
      await sleep(1_100);
      const startedBefore = property('LastScanStartTime');
      const r = await get(`/rest/startScan?${query}&f=json`);
      const answer = JSON.parse(r.text)['subsonic-response'];
      // the scan, if one started: waited out (it may begin a moment after the answer)
      if (answer?.status === 'ok') {
        for (let i = 0; i < 40 && property('LastScanStartTime') === startedBefore; i++) await sleep(100);
        for (let i = 0; i < 480; i++) {
          const s = JSON.parse((await get(`/rest/getScanStatus?${admin}&f=json`)).text)['subsonic-response']?.scanStatus;
          if (s && !s.scanning) break;
          await sleep(250);
        }
      }
      out[`startScan ${name}`] = JSON.stringify({
        status: answer?.status,
        error: answer?.error ?? null,
        scanned: property('LastScanStartTime') !== startedBefore,
        LastScanType: property('LastScanType'),
        LastScanError: property('LastScanError'),
      });
      out[`startScan ${name}: answered by`] = r.answered === 'rust' ? (mode === 'rust' ? 'its scanner' : 'rust (wrong)') : (mode === 'go' ? 'its scanner' : 'navidrome (wrong)');
    }
  } finally {
    await gw.stop();
  }
  return out;
}

const go = await run('go');
const rust = await run('rust');
let differences = 0;
for (const key of Object.keys(go)) {
  if (go[key] === rust[key]) {
    console.log(`same  ${key}`);
  } else {
    differences++;
    console.log(`DIFF  ${key}\n      go:   ${go[key]}\n      rust: ${rust[key]}`);
  }
}
console.log(`${Object.keys(go).length - differences} of ${Object.keys(go).length} the same`);
process.exit(differences ? 1 : 0);
