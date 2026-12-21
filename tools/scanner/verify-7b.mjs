// Steps 7b and 7c's verification (docs/scanner.md §4.9, §4.10): the frozen Go's scan and the Rust scan of two copies of
// the same database, compared table by table; and each copy before and after its scan (the zero-change runs). Full by
// default; --quick for Go's quick scan (`navidrome scan`), --target <folder> (repeatable) for a selective one
// (`navidrome scan --target 1:<folder>`), --purge <never|always|full> for Scanner.PurgeMissing (both sides).
//
//   node tools/scanner/verify-7b.mjs --source <navidrome.db> --music <dir> --out <new dir> [--go-reads-dff]
//        [--quick] [--target <folder>]... [--purge <mode>]
//        [--key <ND_PASSWORDENCRYPTIONKEY>] [--sonus <sonus-server>] [--navidrome <navidrome>] [--prep <module.mjs>]
//
// Copies are made with `sonus-server scan-copy` (the source and the music folder are only read; their hashes are taken
// before and after). Go runs `navidrome scan --full` on its copy, moved to <out>/go-data/navidrome.db (the fork ignores
// ND_DBPATH, so Navidrome opens the database of its data folder, with its usual options: WAL, foreign keys on); the
// library path it scans is the one the database stores (`--prep` may change it: a module exporting
// `prepare(sourceCopy, music)`). Rust runs `sonus-server scan --full` on its own copy. Everything runs hidden.
// Exit code 0: no difference between Go and Rust, the inputs unchanged, and Go's scan did not fail. `goErrors` in
// <out>/summary.json has every error Go logged, also one it scanned on from (a playlist it could not parse).
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { cpSync, existsSync, mkdirSync, readdirSync, readFileSync, renameSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
const { values: o } = parseArgs({
  options: {
    source: { type: 'string' }, music: { type: 'string' }, out: { type: 'string' }, 'go-reads-dff': { type: 'boolean' },
    key: { type: 'string' }, sonus: { type: 'string' }, navidrome: { type: 'string' }, prep: { type: 'string' },
    quick: { type: 'boolean' }, target: { type: 'string', multiple: true }, purge: { type: 'string' },
  },
});
if (!o.source || !o.music || !o.out) throw new Error('usage: verify-7b.mjs --source <db> --music <dir> --out <new dir> [...]');
if (existsSync(o.out)) throw new Error(`${o.out} exists: name a new folder`);
// Every tool runs in <out>: paths given relative to here are made absolute first.
for (const k of ['source', 'music', 'prep', 'sonus', 'navidrome']) if (o[k]) o[k] = resolve(o[k]);
const exe = process.platform === 'win32' ? '.exe' : '';
const SONUS = o.sonus ?? join(ROOT, 'server', 'target', 'debug', `sonus-server${exe}`);
const ND = o.navidrome ?? join(ROOT, 'tools', 'fixtures', '.work', 'bin', `navidrome${exe}`);
const out = resolve(o.out);
for (const d of ['src', 'go', 'rust', 'go-data']) mkdirSync(join(out, d), { recursive: true });

const sha = p => createHash('sha256').update(readFileSync(p)).digest('hex');
function treeHash(dir) {
  const lines = [];
  const walk = d => {
    for (const e of readdirSync(d, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      const p = join(d, e.name);
      if (e.isDirectory()) walk(p);
      else { const s = statSync(p); lines.push(`${p}|${s.size}|${s.mtimeMs}|${sha(p)}`); }
    }
  };
  walk(dir);
  return `${createHash('sha256').update(lines.join('\n')).digest('hex')} (${lines.length} files)`;
}
const inputs = () => ({
  db: ['', '-wal', '-shm'].filter(s => existsSync(o.source + s)).map(s => `${s || 'db'}:${sha(o.source + s)}:${statSync(o.source + s).mtimeMs}`).join(' '),
  music: treeHash(o.music),
});
const log = [];
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.toUpperCase().startsWith('ND_')));
function run(cmd, args, env = {}, cwd = out) {
  const r = spawnSync(cmd, args, { cwd, env: { ...cleanEnv(), ...env }, windowsHide: true, encoding: 'utf8', maxBuffer: 1 << 28 });
  log.push(`$ ${cmd} ${args.join(' ')}\nexit ${r.status}\n${r.stdout}\n${r.stderr}`);
  return r;
}
function must(r, what) {
  if (r.status !== 0) { writeFileSync(join(out, 'log.txt'), log.join('\n')); throw new Error(`${what} failed (${r.status}): ${(r.stderr || r.stdout).slice(0, 4000)}`); }
  return r;
}

const before = inputs();
const S = join(out, 'src', 'source.db'), B = join(out, 'rust', 'rust.db'), A = join(out, 'go-data', 'navidrome.db');
must(run(SONUS, ['scan-copy', '--from', o.source, '--to', S]), 'copy the source');
if (o.prep) await (await import(pathToFileURL(resolve(o.prep)).href)).prepare(S, o.music);
must(run(SONUS, ['scan-copy', '--from', S, '--to', join(out, 'go', 'go.db')]), 'copy for Go');
renameSync(join(out, 'go', 'go.db'), A);
must(run(SONUS, ['scan-copy', '--from', S, '--to', B]), 'copy for Rust');

const goData = join(out, 'go-data');
if (o['go-reads-dff']) {
  mkdirSync(join(goData, 'resources'), { recursive: true });
  cpSync(join(ROOT, 'server', 'navidrome-overlay', 'resources', 'mime_types.yaml'), join(goData, 'resources', 'mime_types.yaml'));
}
const full = o.quick ? [] : ['--full'];
const targets = o.target ?? [];
const purge = o.purge ? { ND_SCANNER_PURGEMISSING: o.purge } : {};
const go = must(run(ND, ['scan', ...full, ...targets.flatMap(t => ['--target', `1:${t}`])], {
  ...purge,
  ND_DATAFOLDER: goData, ND_MUSICFOLDER: o.music, ND_CACHEFOLDER: join(goData, 'cache'), ND_LOGLEVEL: 'info',
  ND_PASSWORDENCRYPTIONKEY: o.key ?? 'a'.repeat(64), ND_ENABLEEXTERNALSERVICES: 'false', ND_ENABLEINSIGHTSCOLLECTOR: 'false',
  ND_SCANNER_SCHEDULE: '0', ND_ENABLEARTWORKPRECACHE: 'false',
}, goData), 'the frozen Go scan');
writeFileSync(join(out, 'go-scan.log'), go.stdout + go.stderr);
// Navidrome's command exits 0 when its scan failed, too: only its log says so (cmd/scan.go).
const goErrors = (go.stdout + go.stderr).split(/\r?\n/).filter(l => /\blevel=(error|fatal)\b/.test(l));
const goFailed = goErrors.some(l => l.includes('msg="Scan error"'));
// exit 1: scanned, with files the database has rows for that could not be read (listed in the report)
const rust = run(SONUS, ['scan', '--db', B, '--music', o.music, ...full, ...targets.flatMap(t => ['--target', t]),
  ...(o['go-reads-dff'] ? ['--go-reads-dff'] : [])], purge);
if (rust.status !== 0 && rust.status !== 1) must(rust, 'the Rust scan');
writeFileSync(join(out, 'rust-scan.txt'), rust.stdout);

const compare = (name, args) => {
  const r = run(SONUS, ['scan-compare-copies', ...args, '--max-diffs', '400']);
  writeFileSync(join(out, `${name}.txt`), r.stdout + r.stderr);
  return { exit: r.status, differences: Number((r.stdout.match(/^differences: (\d+)/m) || [])[1]) };
};
const summary = {
  goErrors,
  rustExit: rust.status,
  goVsRust: compare('compare-go-vs-rust', ['--source', S, '--go', A, '--rust', B]),
  zeroChangeRust: compare('zero-change-rust', ['--before', S, '--after', B]),
  zeroChangeGo: compare('zero-change-go', ['--before', S, '--after', A]),
};
const after = inputs();
summary.inputsUntouched = JSON.stringify(before) === JSON.stringify(after);
summary.inputs = { before, after };
writeFileSync(join(out, 'log.txt'), log.join('\n'));
writeFileSync(join(out, 'summary.json'), JSON.stringify(summary, null, 2));
console.log(JSON.stringify(summary, null, 2));
process.exitCode = summary.goVsRust.differences === 0 && summary.inputsUntouched && !goFailed ? 0 : 1;
