// Runs the contract suite (test/*.test.mjs, node:test) against a server.
//
//   node tools/contract/run.mjs                              the frozen Navidrome on a fresh copy of the golden database
//                                                            (tools/fixtures/build.mjs makes it; stopped afterwards)
//   node tools/contract/run.mjs --base <url> --manifest <file>   a server that runs already
//   node tools/contract/run.mjs --demo                       the demo server (tools/demo-server), started for the run
//   node tools/contract/run.mjs --through-gateway            the Rust server (cargo run in server/) running the golden
//                                                            Navidrome behind it, as its image does: it checks sign-ins
//   node tools/contract/run.mjs --off                        the Rust server without Navidrome (SONUS_NAVIDROME=off), on a copy
//                                                            of the same golden database (lib/off.mjs: the switch)
//   … [--only <name pattern>] [test file names…]
//
// A manifest's `knownDifferences` are the tests a server is not expected to pass, and why: they are skipped, and with
// --off run by themselves afterwards: one that passes after all is no difference, and fails the run.
//
// The tests run one file at a time: some change the user's state (stars, the play queue) and put it back.
import { spawn } from 'node:child_process';
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { SWITCH, withoutNavidrome } from './lib/off.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, '../..');

async function startDemo() {
  const { freePort } = await import('../fixtures/lib/navidrome.mjs');
  const port = await freePort();
  const proc = spawn(process.execPath, [join(root, 'tools/demo-server/demo-server.mjs'), String(port)], { stdio: ['ignore', 'pipe', 'pipe'] });
  const url = `http://127.0.0.1:${port}`;
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${url}/rest/ping?f=json`)).status) break; } catch { /* starting */ }
    await new Promise(done => setTimeout(done, 100));
  }
  return { url, stop: async () => { proc.kill(); } };
}

const escape = s => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** The suite's files, all or those named. */
const chosenFiles = files => {
  const all = readdirSync(join(here, 'test')).filter(f => f.endsWith('.test.mjs')).sort();
  return (files.length ? all.filter(f => files.some(x => f.includes(x))) : all).map(f => join(here, 'test', f));
};
const environment = (base, manifest) => ({ ...process.env, CONTRACT_BASE_URL: base, CONTRACT_MANIFEST: manifest });

export async function runSuite({ base, manifest, only, files = [] }) {
  // A server's known differences (its manifest's knownDifferences: tests it is not expected to pass, and why).
  const known = JSON.parse(readFileSync(manifest, 'utf8')).knownDifferences ?? [];
  for (const k of known) console.log(`  skipped, a known difference: “${k.test}”: ${k.why}`);
  const args = ['--test', '--test-concurrency=1', ...(only ? ['--test-name-pattern', only] : []),
    ...known.flatMap(k => ['--test-skip-pattern', escape(k.test)]), ...chosenFiles(files)];
  const child = spawn(process.execPath, args, { stdio: 'inherit', env: environment(base, manifest) });
  return new Promise(done => child.once('exit', code => done(code ?? 1)));
}

/** What became of each test in a TAP report: { name: 'ok' | 'not ok' | 'skipped' }. */
export function tapResults(tap) {
  const out = {};
  for (const [, not, name, directive] of tap.matchAll(/^\s*(not )?ok \d+ - (.*?)(?: # (SKIP|TODO)\b.*)?$/gm)) out[name.replace(/\\([\\#])/g, '$1')] = directive === 'SKIP' ? 'skipped' : not ? 'not ok' : 'ok';
  return out;
}

/** The known differences by themselves: those that are none, because the test passes (or there is no such test). */
export async function staleDifferences({ base, manifest, files = [] }) {
  const known = JSON.parse(readFileSync(manifest, 'utf8')).knownDifferences ?? [];
  if (!known.length) return [];
  const args = ['--test', '--test-concurrency=1', '--test-reporter=tap', ...known.flatMap(k => ['--test-name-pattern', escape(k.test)]), ...chosenFiles(files)];
  const child = spawn(process.execPath, args, { stdio: ['ignore', 'pipe', 'inherit'], env: environment(base, manifest) });
  let tap = '';
  child.stdout.setEncoding('utf8').on('data', d => { tap += d; });
  await new Promise(done => child.once('close', done));
  const results = Object.entries(tapResults(tap));
  return known.flatMap(k => {
    const met = results.filter(([name]) => name.includes(k.test));
    if (!met.length) return files.length ? [] : [`“${k.test}”: there is no such test`];
    return met.filter(([, result]) => result !== 'not ok').map(([name, result]) => `“${name}”: ${result === 'ok' ? 'it passes' : result}`);
  });
}

/** The manifest of the golden database as the server without Navidrome is to be asked: manifests/off.json over it. */
export function offManifest(manifest, { version, folder }) {
  const golden = JSON.parse(readFileSync(manifest, 'utf8')), off = JSON.parse(readFileSync(join(here, 'manifests', 'off.json'), 'utf8'));
  const file = join(folder, 'manifest-off.json');
  // (its own version: what /sonus/v1/bootstrap says it is)
  writeFileSync(file, JSON.stringify({ ...golden, server: { ...golden.server, ...off.server, serverVersion: version }, knownDifferences: off.knownDifferences }));
  return file;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const { values, positionals } = parseArgs({ allowPositionals: true, options: {
    base: { type: 'string' }, manifest: { type: 'string' }, demo: { type: 'boolean' }, only: { type: 'string' },
    'through-gateway': { type: 'boolean' }, off: { type: 'boolean' },
  } });
  if (values.off) process.env[SWITCH] = '1';
  if (values.off && (values.demo || values.base)) throw new Error('--off starts the Rust server itself: not with --demo or --base');
  const stops = [];
  // the switch is about the Rust server started here: Navidrome alone, the demo server and one that runs already are what they are
  const off = withoutNavidrome() && !values.demo && !values.base && (values.off || values['through-gateway']);
  let manifest = values.manifest && resolve(values.manifest), base = values.base, what = '';
  if (values.demo) {
    const demo = await startDemo(); stops.push(demo.stop);
    base = demo.url;
    manifest ??= join(here, 'manifests', 'demo.json');
    what = ' (the demo server)';
  } else if (!base && (values['through-gateway'] || values.off)) {
    const { MANIFEST } = await import('../fixtures/serve.mjs');
    const { startGatewayOnGolden } = await import('./diff.mjs');
    console.log('Starting the Rust server (cargo run in server/)…');
    const gw = await startGatewayOnGolden(); stops.push(gw.stop);
    base = gw.url;
    manifest ??= MANIFEST;
    if (off) manifest = offManifest(manifest, { version: (await (await fetch(`${base}/sonus/v1/bootstrap`)).json()).version, folder: gw.data });
    what = off ? ' (the Rust server without Navidrome, golden database)' : ` (the Rust server, running Navidrome ${gw.manifest.server.serverVersion} behind it, golden database)`;
  } else if (!base) {
    const { serveGolden, MANIFEST } = await import('../fixtures/serve.mjs');
    const go = await serveGolden(); stops.push(go.stop);
    base = go.url;
    manifest ??= MANIFEST;
    what = ` (Navidrome ${go.manifest.server.serverVersion}, golden database)`;
  }
  if (!manifest) throw new Error('--manifest is needed with --base');
  console.log(`Contract suite against ${base}${what}`);
  let code = 1;
  try {
    code = await runSuite({ base, manifest, only: values.only, files: positionals });
    if (off && !values.only) {
      const stale = await staleDifferences({ base, manifest, files: positionals });
      for (const what of stale) console.log(`✗ listed as a known difference (manifests/off.json), and it is none: ${what}`);
      if (stale.length) code ||= 1; else console.log('Each known difference is there: its test fails without Navidrome');
    }
  } finally { for (const stop of stops.reverse()) await stop(); }
  process.exit(code);
}
