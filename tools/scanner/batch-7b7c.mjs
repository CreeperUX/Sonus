// The 7b and 7c batches (docs/scanner.md §4.9, §4.10): verify-7b.mjs on every input, the frozen Go's scan against the
// Rust scan of copies of the same database. 7b: full scans of the golden database, the reference libraries (go6..go12,
// go-stock, go-dff) and the 7b edge cases (six times: Go's own results vary, see KNOWN). 7c: quick scans of the same,
// and selective and purging scans of the edge cases.
//
//   node tools/scanner/batch-7b7c.mjs --out <new dir> [--reference <dir>] [--golden <dir>]... [--only <regex>]
//                                     [--sonus <sonus-server>] [--navidrome <navidrome>]
//
// --golden: a golden folder (its navidrome.db and manifest.json), more than one for the old ones too;
// tools/fixtures/.work/golden when not given. The edge cases are made from this checkout's own music and golden
// database, into <out>/music-edges (craft-7b-edges.mjs).
// --reference: what reference-libraries.mjs made (made into <out>/reference when not given). ffmpeg from
// SONUS_TEST_FFMPEG (or on PATH). --sonus: server/target/debug's when not given (build it first).
//
// <out> must be new: nothing that is there is emptied, and an old summary can never pass for this run's. <out>/summary.txt
// says what was compared (commit, both programs' hashes, how many of all runs) and has one line per run. Exit code 0
// only when every chosen run was done, Go's scan logged no error, no input changed, the Rust scan had no doubts besides
// STOCK_DOUBTS, and there was no difference besides KNOWN.
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
const { values: o } = parseArgs({
  options: {
    out: { type: 'string' }, reference: { type: 'string' }, golden: { type: 'string', multiple: true }, only: { type: 'string' },
    sonus: { type: 'string' }, navidrome: { type: 'string' },
  },
});
if (!o.out) throw new Error('usage: batch-7b7c.mjs --out <new dir> [--reference <dir>] [--golden <dir>]... [--only <regex>] [--sonus <sonus-server>] [--navidrome <navidrome>]');
const out = resolve(o.out);
if (existsSync(out)) throw new Error(`${out} exists: name a new folder`);
const exe = process.platform === 'win32' ? '.exe' : '';
const WORK = join(ROOT, 'tools', 'fixtures', '.work');
const SONUS = resolve(o.sonus ?? join(ROOT, 'server', 'target', 'debug', `sonus-server${exe}`));
const ND = resolve(o.navidrome ?? join(WORK, 'bin', `navidrome${exe}`));
for (const p of [SONUS, ND]) if (!existsSync(p)) throw new Error(`no ${p}`);

// The one row Go writes on some runs only (Rust always does): the artist "Aurora Lane"'s, on the edge cases' full scans
// (docs/scanner.md §4.9: 9 of 18 of Go's scans).
const KNOWN = "artwork_queue ['ar'|'1MNu0aqmjGxOZOiezuZPxB'|'primary'] (row): absent | present";

// What a full Rust scan of the stock library says before it exits 1: two broken .mpc files Go has rows for (§4.9). Any
// other doubt (a file more, a reader that panicked, a link it did not follow) is a failure: the rows it leaves alone
// would still match Go's.
const STOCK_DOUBTS = ['files the database has a row for that could not be read (rows left as they were): 2', '  bad0/zero.mpc', '  badg/garbage.mpc'];
// The lines between the unreadable files and the moves in its report (scancmd.rs), and a panic.
function doubts(report) {
  const lines = report.split(/\r?\n/);
  const from = lines.findIndex(l => l.startsWith('tracks: ')), to = lines.findIndex(l => l.startsWith('moves: '));
  if (from < 0 || to < from) return ['(no report)'];
  return [...(lines[from].includes('(0 panicked)') ? [] : [lines[from]]), ...lines.slice(from + 1, to).filter(l => !l.startsWith('  failed: '))];
}

// The manifest names the music folder and the key; the database itself is not opened here (SQLite would leave -wal and
// -shm files beside it).
function golden(dir) {
  dir = resolve(dir);
  const env = JSON.parse(readFileSync(join(dir, 'manifest.json'), 'utf8')).server.env;
  return { name: basename(dir), source: join(dir, 'navidrome.db'), music: env.ND_MUSICFOLDER, key: env.ND_PASSWORDENCRYPTIONKEY };
}
const reference = o.reference ? resolve(o.reference) : join(out, 'reference');
const ref = (name, music, more = {}) => ({ name, source: join(reference, name, 'navidrome.db'), music: join(reference, music), reference: join(reference, name), ...more });
const goldens = (o.golden ?? [join(WORK, 'golden')]).map(golden);
const edgesMusic = join(out, 'music-edges');
const edges = { ...golden(join(WORK, 'golden')), music: edgesMusic, prep: join(ROOT, 'tools', 'scanner', 'point-library.mjs'), edges: true };
const refs = [
  ...[6, 7, 8, 9, 10, 11, 12].map(n => ref(`go${n}`, `music${n}`)),
  ref('go-stock', 'music'),
  ref('go-dff', 'music', { flags: ['--go-reads-dff'] }),
];
const runs = [
  // 7b: full scans
  ...goldens,
  ...refs.map(r => ({ ...r, doubts: r.music.endsWith('music') ? STOCK_DOUBTS : [] })),
  ...[1, 2, 3, 4, 5, 6].map(i => ({ ...edges, name: `edges-${i}`, known: true })),
  // 7c: quick, selective and purging scans
  ...goldens.map(g => ({ ...g, name: `${g.name}-quick`, flags: ['--quick'] })),
  ...refs.map(r => ({ ...r, name: `${r.name}-quick`, flags: ['--quick', ...(r.flags ?? [])] })),
  ...[1, 2, 3, 4, 5, 6].map(i => ({ ...edges, name: `edges-quick-${i}`, flags: ['--quick'] })),
  ...[1, 2].map(i => ({ ...edges, name: `edges-selective-${i}`, flags: ['--quick', '--target', 'Aurora Lane', '--target', 'Moved', '--target', 'Kenji Mori'] })),
  { ...edges, name: 'edges-selective-deleted', flags: ['--quick', '--target', 'İlkay Işık', '--target', 'Empty'] },
  { ...edges, name: 'edges-selective-root', flags: ['--quick', '--target', '.'] },
  { ...edges, name: 'edges-quick-purge-always', flags: ['--quick', '--purge', 'always'] },
  { ...edges, name: 'edges-quick-purge-full', flags: ['--quick', '--purge', 'full'] },
  { ...edges, name: 'edges-full-purge-full', flags: ['--purge', 'full'], known: true },
];
// Two runs of one name would share a folder, and the second would read the first's summary.
const names = runs.map(r => r.name.toLowerCase());
const twice = names.filter((n, i) => names.indexOf(n) !== i);
if (twice.length) throw new Error(`two runs named ${twice[0]}: give the golden folders different names`);
const only = o.only ? new RegExp(o.only) : null;
const chosen = runs.filter(r => !only || only.test(r.name));
if (!chosen.length) throw new Error(`--only ${o.only} names no run (${names.join(', ')})`);

mkdirSync(out, { recursive: true });
const node = (script, args) => spawnSync(process.execPath, [join(ROOT, 'tools', 'scanner', script), ...args], { cwd: ROOT, encoding: 'utf8', windowsHide: true, maxBuffer: 1 << 28 });
const lines = [];
const say = line => { lines.push(line); console.log(line); writeFileSync(join(out, 'summary.txt'), lines.join('\n') + '\n'); };
const git = (...args) => { try { return execFileSync('git', args, { cwd: ROOT, encoding: 'utf8', windowsHide: true }).trim(); } catch { return '(no git)'; } };
const program = p => `${basename(p)} ${createHash('sha256').update(readFileSync(p)).digest('hex').slice(0, 16)}, built ${statSync(p).mtime.toISOString()}`;
say(`checkout ${git('rev-parse', '--short=12', 'HEAD')}${git('status', '--porcelain', '--untracked-files=no') ? ' with changes' : ''} | ${program(SONUS)} | ${program(ND)}`);
say(`${chosen.length} of ${runs.length} runs`);

if (!o.reference && chosen.some(r => r.reference)) {
  const r = node('reference-libraries.mjs', [reference, '--navidrome', ND]);
  if (r.status !== 0) throw new Error(`reference-libraries.mjs failed: ${r.stderr}`);
  r.stdout.trim().split(/\r?\n/).forEach(say);
}
if (chosen.some(r => r.edges)) {
  const r = node('craft-7b-edges.mjs', [edgesMusic]);
  if (r.status !== 0) throw new Error(`craft-7b-edges.mjs failed: ${r.stderr}`);
}
for (const r of chosen) {
  if (!existsSync(r.source)) throw new Error(`${r.name}: no ${r.source}`);
  // (reference-libraries.mjs writes it last: without it, Go's scan there failed or was stopped)
  if (r.reference && !existsSync(join(r.reference, 'complete.json'))) throw new Error(`${r.name}: ${r.reference} is not complete, make it again`);
}

let failed = 0;
for (const r of chosen) {
  const dir = join(out, 'runs', r.name);
  if (existsSync(dir)) throw new Error(`${r.name}: ${dir} exists`);
  const args = ['--source', r.source, '--music', r.music, '--out', dir, '--sonus', SONUS, '--navidrome', ND, ...(r.flags ?? [])];
  if (r.key) args.push('--key', r.key);
  if (r.prep) args.push('--prep', r.prep);
  const p = node('verify-7b.mjs', args);
  const name = r.name.padEnd(26);
  let s;
  try { s = JSON.parse(readFileSync(join(dir, 'summary.json'), 'utf8')); } catch { s = null; }
  if (!s) {
    failed++;
    say(`${name} FAILED: ${(p.stderr || p.stdout || String(p.error)).slice(0, 800)}`);
    continue;
  }
  const wrong = [];
  let known = false;
  // (a comparison that could not be made has no number of differences)
  if ([s.goVsRust, s.zeroChangeRust, s.zeroChangeGo].some(c => typeof c.differences !== 'number')) wrong.push('not compared');
  else if (s.goVsRust.differences !== 0) {
    const text = readFileSync(join(dir, 'compare-go-vs-rust.txt'), 'utf8');
    known = Boolean(r.known) && s.goVsRust.differences === 1 && text.split(/\r?\n/).some(l => l.trim() === KNOWN);
    if (!known) wrong.push('differences');
  }
  if (s.goErrors.length) wrong.push(`Go logged ${s.goErrors.length} errors`);
  if (!s.inputsUntouched) wrong.push('inputs changed');
  const expected = r.doubts ?? [], found = doubts(readFileSync(join(dir, 'rust-scan.txt'), 'utf8'));
  if (s.rustExit !== (expected.length ? 1 : 0) || found.join('\n') !== expected.join('\n')) wrong.push(`rust's doubts: ${found.map(l => l.trim()).join('; ') || 'none'}`);
  if (wrong.length) failed++;
  say(`${name} go-vs-rust ${s.goVsRust.differences}${known ? ' (known)' : ''}  before/after rust ${s.zeroChangeRust.differences} go ${s.zeroChangeGo.differences}  rust exit ${s.rustExit}  inputs untouched ${s.inputsUntouched}${wrong.length ? `  FAILED: ${wrong.join(', ')}` : ''}`);
}
say(failed ? `${failed} of ${chosen.length} FAILED` : `all ${chosen.length} as expected`);
process.exit(failed ? 1 : 0);
