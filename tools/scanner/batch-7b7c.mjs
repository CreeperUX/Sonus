// The 7b and 7c batches (docs/scanner.md §4.9, §4.10): verify-7b.mjs on every input, the frozen Go's scan against the
// Rust scan of copies of the same database. 7b: full scans of the golden database, the reference libraries (go6..go12,
// go-stock, go-dff) and the 7b edge cases (six times: Go's own results vary, §4.8). 7c: quick scans of the same, and
// selective and purging scans of the edge cases.
//
//   node tools/scanner/batch-7b7c.mjs --out <new dir> [--reference <dir>] [--golden <dir>]... [--only <regex>]
//                                     [--navidrome <navidrome>]
//
// --golden: a golden folder (its navidrome.db and manifest.json), more than one for the old ones too; the first is
// the edge cases' source. tools/fixtures/.work/golden when not given.
// --reference: what reference-libraries.mjs made (made into <out>/reference when not given). The edge cases are made
// into <out>/music-edges (craft-7b-edges.mjs). ffmpeg from SONUS_TEST_FFMPEG (or on PATH); sonus-server as verify-7b
// finds it (build it first). One line per run in <out>/summary.txt; exit code 1 when a run could not be done. A
// difference is printed, not failed on: the one Go writes by chance (an artist's artwork_queue row, §4.8) can show up.
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
const { values: o } = parseArgs({
  options: {
    out: { type: 'string' }, reference: { type: 'string' }, golden: { type: 'string', multiple: true }, only: { type: 'string' },
    navidrome: { type: 'string' },
  },
});
if (!o.out) throw new Error('usage: batch-7b7c.mjs --out <new dir> [--reference <dir>] [--golden <dir>]... [--only <regex>] [--navidrome <navidrome>]');
const out = resolve(o.out);
mkdirSync(out, { recursive: true });
const node = (script, args) => spawnSync(process.execPath, [join(ROOT, 'tools', 'scanner', script), ...args], { cwd: ROOT, encoding: 'utf8', windowsHide: true, maxBuffer: 1 << 28 });

const reference = o.reference ? resolve(o.reference) : join(out, 'reference');
if (!o.reference) {
  const r = node('reference-libraries.mjs', [reference, ...(o.navidrome ? ['--navidrome', o.navidrome] : [])]);
  console.log(r.stdout.trim());
  if (r.status !== 0) throw new Error(`reference-libraries.mjs failed: ${r.stderr}`);
}
const edgesMusic = join(out, 'music-edges');
{
  rmSync(edgesMusic, { recursive: true, force: true });
  const r = node('craft-7b-edges.mjs', [edgesMusic]);
  if (r.status !== 0) throw new Error(`craft-7b-edges.mjs failed: ${r.stderr}`);
}

const goldens = (o.golden ?? [join(ROOT, 'tools', 'fixtures', '.work', 'golden')]).map(dir => {
  dir = resolve(dir);
  const source = join(dir, 'navidrome.db');
  const db = new DatabaseSync(source, { readOnly: true });
  let music;
  try { music = db.prepare('SELECT path FROM library WHERE id = 1').get().path; } finally { db.close(); }
  const key = JSON.parse(readFileSync(join(dir, 'manifest.json'), 'utf8')).server.env.ND_PASSWORDENCRYPTIONKEY;
  return { name: basename(dir), source, music, key };
});
const edges = { source: goldens[0].source, music: edgesMusic, key: goldens[0].key, prep: join(ROOT, 'tools', 'scanner', 'point-library.mjs') };
const refs = [
  ...[6, 7, 8, 9, 10, 11, 12].map(n => ({ name: `go${n}`, source: join(reference, `go${n}`, 'navidrome.db'), music: join(reference, `music${n}`) })),
  { name: 'go-stock', source: join(reference, 'go-stock', 'navidrome.db'), music: join(reference, 'music') },
  { name: 'go-dff', source: join(reference, 'go-dff', 'navidrome.db'), music: join(reference, 'music'), flags: ['--go-reads-dff'] },
];
const runs = [
  // 7b: full scans
  ...goldens,
  ...refs,
  ...[1, 2, 3, 4, 5, 6].map(i => ({ name: `edges-${i}`, ...edges })),
  // 7c: quick, selective and purging scans
  ...goldens.map(g => ({ ...g, name: `${g.name}-quick`, flags: ['--quick'] })),
  ...refs.map(r => ({ ...r, name: `${r.name}-quick`, flags: ['--quick', ...(r.flags ?? [])] })),
  ...[1, 2, 3, 4, 5, 6].map(i => ({ name: `edges-quick-${i}`, ...edges, flags: ['--quick'] })),
  ...[1, 2].map(i => ({ name: `edges-selective-${i}`, ...edges, flags: ['--quick', '--target', 'Aurora Lane', '--target', 'Moved', '--target', 'Kenji Mori'] })),
  { name: 'edges-selective-deleted', ...edges, flags: ['--quick', '--target', 'İlkay Işık', '--target', 'Empty'] },
  { name: 'edges-selective-root', ...edges, flags: ['--quick', '--target', '.'] },
  { name: 'edges-quick-purge-always', ...edges, flags: ['--quick', '--purge', 'always'] },
  { name: 'edges-quick-purge-full', ...edges, flags: ['--quick', '--purge', 'full'] },
  { name: 'edges-full-purge-full', ...edges, flags: ['--purge', 'full'] },
];

const only = o.only ? new RegExp(o.only) : null;
const lines = [];
let failed = 0;
for (const r of runs.filter(r => !only || only.test(r.name))) {
  if (!existsSync(r.source)) throw new Error(`${r.name}: no ${r.source}`);
  const args = ['--source', r.source, '--music', r.music, '--out', join(out, 'runs', r.name), ...(r.flags ?? [])];
  if (r.key) args.push('--key', r.key);
  if (r.prep) args.push('--prep', r.prep);
  if (o.navidrome) args.push('--navidrome', o.navidrome);
  const p = node('verify-7b.mjs', args);
  let s;
  try { s = JSON.parse(readFileSync(join(out, 'runs', r.name, 'summary.json'), 'utf8')); } catch { s = null; }
  if (!s) failed++;
  lines.push(s
    ? `${r.name.padEnd(26)} go-vs-rust ${s.goVsRust.differences}  before/after rust ${s.zeroChangeRust.differences} go ${s.zeroChangeGo.differences}  rust exit ${s.rustExit}  inputs untouched ${s.inputsUntouched}`
    : `${r.name.padEnd(26)} FAILED: ${(p.stderr || p.stdout).slice(0, 800)}`);
  console.log(lines.at(-1));
}
writeFileSync(join(out, 'summary.txt'), lines.join('\n') + '\n');
process.exit(failed ? 1 : 0);
