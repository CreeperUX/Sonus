// The experience sample (docs/experience/sample): the standard as something to look at and to click, made of the web client
// itself. It has no copy of anything: its rules are read from docs/experience/README.md, its values from values.json, its
// songs from the demo server's catalogue. So there is nothing to build, only files to serve side by side:
//
//   node tools/experience/sample.mjs              serve it at http://127.0.0.1:4680/ (another port as an argument)
//   node tools/experience/sample.mjs --out <dir>  the same files in a folder, to publish as a page (index.html at its root)
//   node tools/experience/sample.mjs --check      every rule the scenes name is in README.md, every value too
import { createServer } from 'node:http';
import { mkdir, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { dirname, extname, join, posix, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { NAMES, SCENES, SIZES } from '../../docs/experience/sample/scenes.js';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..'), SAMPLE = 'docs/experience/sample';
const read = path => readFile(join(root, path), 'utf8');

/** The rules of README.md: { id, layer, section, text, table } with the table that follows a rule, if one does; and section 11's. */
export function rulesOf(markdown) {
  const lines = markdown.split(/\r?\n/), rules = [], platforms = { columns: [], rows: [] };
  const cells = line => line.trim().replace(/^\||\|$/g, '').split('|').map(c => c.trim());
  const table = from => {
    while (lines[from] === '') from++;
    const rows = []; for (let i = from; lines[i]?.trim().startsWith('|'); i++) if (!/^[\s|:-]+$/.test(lines[i])) rows.push(cells(lines[i]));
    return rows.length ? rows : undefined;
  };
  let section = '';
  lines.forEach((line, i) => {
    const title = /^#{2,3} (?:\d+\. )?(.+)$/.exec(line);
    if (title) { section = title[1].replace(/（.*）$/, ''); if (section === '按平台不同的地方') { const [head, ...rows] = table(i + 4) ?? [[]]; Object.assign(platforms, { columns: head.slice(1), rows }); } return; }
    const rule = /^(?:- )?\*\*([A-Z]\d+)(?:（([同值随])）)?\*\* +(.+)$/.exec(line);
    if (rule) rules.push({ id: rule[1], layer: rule[2] ?? '同', section, text: rule[3], table: /^\s*\|/.test(lines[i + 2] ?? '') && !lines[i + 1] ? table(i + 2) : undefined });
  });
  return { rules, platforms };
}

const data = async () => JSON.stringify(rulesOf(await read('docs/experience/README.md')));

/** What is wrong with the names the scenes use: [] when nothing is. */
export async function check() {
  const { rules, platforms } = rulesOf(await read('docs/experience/README.md')), ids = new Set(rules.map(r => r.id)), values = JSON.parse(await read('docs/experience/values.json'));
  const wrong = [];
  if (rules.length < 70 || platforms.rows.length < 10 || !platforms.columns.includes('macOS')) wrong.push(`README.md was not understood: ${rules.length} rules, ${platforms.rows.length} rows about the platforms`);
  for (const s of SCENES.values()) {
    for (const id of s.rules) if (!ids.has(id)) wrong.push(`${s.id}: there is no rule ${id}`);
    for (const id of s.sizes) if (!SIZES[id]) wrong.push(`${s.id}: there is no size ${id}`);
  }
  for (const [id, s] of Object.entries(SIZES)) { const [group, name] = s.value.split('.'); if (!values.kit[group]?.[name] && !values.sonus[group]?.[name]) wrong.push(`${id}: there is no value ${s.value}`); }
  for (const group of Object.keys(NAMES)) {
    const all = Object.entries({ ...values.kit[group], ...values.sonus[group] }).filter(([k, v]) => !k.startsWith('$') && typeof v === 'object' && !v.as).map(([k]) => k);
    for (const name of all) if (!NAMES[group][name]) wrong.push(`the value ${group}.${name} has no name in scenes.js`);
    for (const name of Object.keys(NAMES[group])) if (!all.includes(name)) wrong.push(`there is no value ${group}.${name} any more`);
  }
  return wrong;
}

// what the page and its frame load, and nothing else of the repository
const FILES = [SAMPLE, 'docs/experience/values.json', 'web/src', 'web/vendor/creeperux-gui', 'assets/icon.svg', 'assets/icon-128.png',
  ...['catalogue', 'demo-api', 'connect-room', 'connect-session', 'smart'].map(f => `tools/demo-server/${f}.mjs`)];
const LEFT_OUT = /\.(md|min\.js|d\.ts)$|\/(ui\/ui|media\/media|plus\/plus|foundation)\.css$|\/(SOURCE|VERSION|tokens\.json)$/;
async function* files(path) {
  const entries = await readdir(join(root, path), { withFileTypes: true }).catch(() => null);
  if (!entries) { yield path; return; }
  for (const e of entries) yield* files(posix.join(path, e.name));
}
const TYPES = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.mjs': 'text/javascript', '.css': 'text/css', '.json': 'application/json', '.woff2': 'font/woff2', '.svg': 'image/svg+xml', '.png': 'image/png' };
/** The page stands at the root when it is published, its own files where they are in the repository. */
const page = async () => (await read(`${SAMPLE}/index.html`)).replaceAll('="./', `="./${SAMPLE}/`).replaceAll('="../../../', '="./');
/** .mjs is served as .js: not every host knows it for a script. */
const plain = async path => (/\.m?js$/.test(path) ? (await read(path)).replace(/(from '|import\(')([./][^']*)\.mjs'/g, "$1$2.js'") : readFile(join(root, path)));
const served = path => path.replace(/\.mjs$/, '.js');

/** Serves the sample. → the server, listening; `port` 0: a free one. */
export async function serve(port = 0) {
  const server = createServer(async (req, res) => {
    try {
      const path = decodeURIComponent(new URL(req.url, 'http://x').pathname).slice(1);
      if (path.split(/[\\/]/).includes('..')) throw new Error('outside');
      const send = (type, body) => res.writeHead(200, { 'Content-Type': type, 'Cache-Control': 'no-store' }).end(body);
      if (!path) return send(TYPES['.html'], await page());
      if (path === `${SAMPLE}/data.json`) return send(TYPES['.json'], await data());
      if (!FILES.some(f => served(f) === path || path.startsWith(`${f}/`))) throw new Error('not of the sample');
      const from = path.startsWith('tools/demo-server/') ? path.replace(/\.js$/, '.mjs') : path;
      send(TYPES[extname(path)] ?? 'application/octet-stream', await plain(from));
    } catch { res.writeHead(404).end('not found'); }
  });
  await new Promise((yes, no) => server.once('error', no).listen(port, '127.0.0.1', yes));
  return server;
}

const LIST = '.sample-files.json'; // what an export wrote, for the next one
/** Writes the sample into a folder. → its files */
export async function out(dir) {
  // over an earlier export only: what that one wrote is replaced, and anything else in the folder stops it
  const old = JSON.parse(await readFile(join(dir, LIST), 'utf8').catch(() => '[]')), there = await readdir(dir, { recursive: true, withFileTypes: true }).catch(e => { if (e.code === 'ENOENT') return []; throw e; });
  const other = there.filter(e => !e.isDirectory()).map(e => relative(dir, join(e.parentPath, e.name)).replaceAll('\\', '/')).filter(f => f !== LIST && !old.includes(f));
  if (other.length) throw new Error(`${dir} holds something else: ${other[0]}`);
  for (const f of old) await rm(join(dir, f), { force: true });
  const list = [];
  const put = async (path, body) => { await mkdir(dirname(join(dir, path)), { recursive: true }); await writeFile(join(dir, path), body); list.push(path); };
  await put('index.html', await page());
  await put(`${SAMPLE}/data.json`, await data());
  for (const from of FILES) for await (const path of files(from)) if (path !== `${SAMPLE}/index.html` && !LEFT_OUT.test(path)) await put(served(path), await plain(path));
  await writeFile(join(dir, LIST), JSON.stringify(list));
  return list;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2), at = args.indexOf('--out');
  if (args.includes('--check')) { const wrong = await check(); for (const w of wrong) console.error(w); console.log(wrong.length ? `${wrong.length} wrong` : `${SCENES.size} scenes: every rule and value they name is there`); process.exitCode = wrong.length ? 1 : 0; }
  else if (at >= 0) { if (!args[at + 1]) throw new Error('--out <dir>'); console.log((await out(resolve(args[at + 1]))).join('\n')); }
  else { const server = await serve(Number(args.find(a => /^\d+$/.test(a)) ?? 4680)); console.log(`the sample: http://127.0.0.1:${server.address().port}/`); }
}
