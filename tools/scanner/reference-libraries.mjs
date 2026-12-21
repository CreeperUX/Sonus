// The reference libraries of phase 7's step 1 (docs/scanner.md §4.9), and the frozen Go's database of each: the inputs
// of the 7b and 7c batches (batch-7b7c.mjs) besides the golden database and the 7b edge cases. Made from ffmpeg's sine
// waves and hand-written bytes (reference/stock.mjs, reference/rounds.mjs), never from a real library's files.
//
//   node tools/scanner/reference-libraries.mjs <new dir> [--only stock,6,...,12] [--navidrome <navidrome>]
//
// with ffmpeg from SONUS_TEST_FFMPEG (or on PATH). In <dir>: music (the stock library) with go-stock and go-dff (the
// same folder, Go reading DFF through the overlay's mime types), music6..music12 with go6..go12. Each go* folder is the
// data folder of one start of the frozen Navidrome on its music folder (a fresh database, its start-up scan waited
// out, then stopped and checkpointed): go*/navidrome.db is Go's database, and go*/complete.json, written last, says that
// its scan ended without an error. <dir> must be new: nothing that is there is emptied or added to. Everything runs hidden.
import { cpSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
const { values: o, positionals } = parseArgs({ allowPositionals: true, options: { only: { type: 'string' }, navidrome: { type: 'string' } } });
const out = positionals[0] && resolve(positionals[0]);
if (!out) throw new Error('usage: reference-libraries.mjs <new dir> [--only stock,6,...,12] [--navidrome <navidrome>]');
if (existsSync(out)) throw new Error(`${out} exists: name a new folder`);
const LIBRARIES = ['stock', '6', '7', '8', '9', '10', '11', '12'];
const only = new Set(o.only ? o.only.split(',') : LIBRARIES);
for (const name of only) if (!LIBRARIES.includes(name)) throw new Error(`--only: no library "${name}" (${LIBRARIES.join(', ')})`);
const lib = await import(pathToFileURL(join(ROOT, 'tools', 'fixtures', 'lib', 'navidrome.mjs')).href);
const ND = resolve(o.navidrome ?? join(ROOT, 'tools', 'fixtures', '.work', 'bin', `navidrome${process.platform === 'win32' ? '.exe' : ''}`));
if (!existsSync(ND)) throw new Error(`no frozen Navidrome at ${ND} (--navidrome)`);
mkdirSync(out, { recursive: true });

function craft(script, args) {
  const r = spawnSync(process.execPath, [join(ROOT, 'tools', 'scanner', 'reference', script), ...args], { encoding: 'utf8', windowsHide: true });
  if (r.status !== 0) throw new Error(`${script} ${args.join(' ')} failed (${r.status}): ${r.stderr || r.stdout}`);
  return r.stdout.trim().split('\n').filter(l => !l.startsWith('crafted')).join('; ');
}

// One start of the frozen Navidrome on <music> with a fresh data folder <data>: its start-up scan, then stopped.
async function scanWithGo(music, data, { crafted, dff = false }) {
  mkdirSync(data, { recursive: true });
  if (dff) {
    // Navidrome overlays <DataFolder>/resources on its embedded resources (resources/embed.go)
    mkdirSync(join(data, 'resources'), { recursive: true });
    cpSync(join(ROOT, 'server', 'navidrome-overlay', 'resources', 'mime_types.yaml'), join(data, 'resources', 'mime_types.yaml'));
  }
  const env = lib.navidromeEnv({ data, music, port: await lib.freePort(), encryptionKey: 'a'.repeat(64), scanOnStartup: true });
  env.ND_LOGLEVEL = 'info';
  const nd = await lib.startNavidrome(ND, env);
  const t0 = Date.now();
  try {
    for (;;) {
      const log = nd.log();
      if (/Scan completed|Scan failed/.test(log)) break;
      if (Date.now() - t0 > 180_000) throw new Error('the scan did not finish:\n' + log.slice(-3000));
      await new Promise(r => setTimeout(r, 250));
    }
    await new Promise(r => setTimeout(r, 1500));
  } finally {
    const log = nd.log();
    await nd.stop();
    writeFileSync(join(data, 'navidrome-run.log'), log);
  }
  await lib.checkpoint(join(data, 'navidrome.db'));
  const log = readFileSync(join(data, 'navidrome-run.log'), 'utf8');
  if (/\blevel=(error|fatal)\b/.test(log)) throw new Error(`Go's scan of ${music} failed: see ${join(data, 'navidrome-run.log')}`);
  const ms = Date.now() - t0;
  writeFileSync(join(data, 'complete.json'), JSON.stringify({ crafted, ms }) + '\n');
  return ms;
}

if (only.has('stock')) {
  const music = join(out, 'music');
  const note = craft('stock.mjs', [music]);
  console.log(`stock: crafted ${note ? `(${note}) ` : ''}| go-stock ${await scanWithGo(music, join(out, 'go-stock'), { crafted: note })} ms | go-dff ${await scanWithGo(music, join(out, 'go-dff'), { crafted: note, dff: true })} ms`);
}
for (let n = 6; n <= 12; n++) {
  if (!only.has(String(n))) continue;
  const music = join(out, `music${n}`);
  const note = craft('rounds.mjs', [String(n), music]);
  console.log(`round ${n}: crafted ${note ? `(${note}) ` : ''}| go${n} ${await scanWithGo(music, join(out, `go${n}`), { crafted: note })} ms`);
}
