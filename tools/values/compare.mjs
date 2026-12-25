// Reads the values the clients have written in their own code and lists every one that is not docs/experience/values.json's:
// the client, the value's name, theirs, ours and where theirs stands. Then the colours in their code that the file does not
// have at all. It says what is written, not what is on screen: a size a layout stretches is given as it is written.
// Usage: node tools/values/compare.mjs [--all] [--client=windows|android|web|mac]
// --all lists the values that agree too. Exits with 1 when it no longer finds a value in the code: a client changed, and
// this file must look elsewhere (or no longer: the client uses the generated one).
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { root, load, kitColor, alphaByte } from './values.mjs';
import { FILES } from './generate.mjs';

const v = load();
const all = process.argv.includes('--all'), only = process.argv.find(a => a.startsWith('--client='))?.slice(9);
const texts = new Map();
const text = f => texts.get(f) ?? texts.set(f, readFileSync(join(root, f), 'utf8')).get(f);
const rows = [], lost = [];

/** A colour as it is listed: #RRGGBB, and the opacity as a whole per cent. */
const say = c => (c.opacity === 1 ? c.color : `${c.color} ${Math.round(c.opacity * 100)}%`);
const sameColor = (a, b) => a.color === b.color && alphaByte(a.opacity) === alphaByte(b.opacity);
const argb = s => ({ color: `#${s.slice(2).toUpperCase()}`, opacity: parseInt(s.slice(0, 2), 16) / 255 });
const rgb = s => ({ color: `#${s.toUpperCase()}`, opacity: 1 });

/** The checks of one client; `dir` is where its files are. */
function client(id, dir) {
  if (only && only !== id) return null;
  const add = (name, theirs, ours, where, note = '') => {
    const color = theirs?.color && ours?.color;
    const equal = theirs === null ? false : color ? sameColor(theirs, ours) : theirs === ours;
    const show = x => (x === null ? '–' : x?.color ? say(x) : String(x));
    rows.push({ client: id, name, theirs: show(theirs), ours: show(ours), where, note, equal });
  };
  /** What `re` finds in a file: its first group (or what `read` makes of the match), and the place. */
  const find = (file, re, read = m => +m[1]) => {
    const t = text(dir + file), m = re.exec(t);
    return m ? { value: read(m), where: `${file.split('/').pop()}:${t.slice(0, m.index + m[0].search(/\S/)).split('\n').length}` } : null;
  };
  return {
    find,
    /** Theirs, read from the code, beside ours. */
    is(name, ours, file, re, read, note) {
      const f = find(file, re, read);
      if (f) add(name, f.value, ours, f.where, note); else lost.push(`${id}: ${name} (${file}, ${re})`);
    },
    /** Something they do not have (or have in words): `theirs` null or a description. `proof` must still be in the code. */
    has(name, theirs, ours, file, proof, note) {
      const f = find(file, proof, () => theirs);
      if (f) add(name, theirs, ours, theirs === null ? '' : f.where, note); else lost.push(`${id}: ${name} (${file}, ${proof})`);
    },
    add,
  };
}

const themes = ['dark', 'light'];
const TINT = v.tint, SIZE = v.size, SPACE = v.space, CORNER = v.corner, FONT = v.fontSize, MOTION = v.motion;
const bezier = m => m.slice(1, 5).map(Number).join(', ');
const curve = n => v.curve[n].bezier.join(', ');

// ---------------------------------------------------------------- Android
const droid = client('android', 'android/app/src/main/');
if (droid) { // its theme takes the generated values; what is left are choices of its own, and what the system draws before the app does
  droid.is('minTarget, the position', SIZE.minTarget.phone, 'kotlin/com/creeperux/sonus/ui/screens/Player.kt', /\.height\((\d+)\.dp\)\.testTag\("seek"\)/, undefined, 'as drawn, the bar has no room for more; Compose counts a tap a little beside it too');
  for (const [t, dir] of [['light', 'values'], ['dark', 'values-night']]) droid.is(`window (${t}), while the app starts`, v.color.window[t], `res/${dir}/colors.xml`, /<color name="window">#(\w{6})</, m => rgb(m[1]));
}

// ---------------------------------------------------------------- the web
const web = client('web', 'web/');
if (web) { // its styles and code take the generated values; what is left are choices of its own
  web.has('artistCover', null, SIZE.artistCover.mouse, 'src/views/artist.js', /banner: true/, 'a blurred banner instead of a round picture');
  web.is('topBar, phone', '– (N8)', 'src/styles.css', /\.cm-top \{ min-height: (\d+)px; \}/);
}

// ---------------------------------------------------------------- the Mac
const mac = client('mac', 'apple/Sources/SonusMac/');
if (mac) { // its code takes the generated values; what is left are choices of its own
  mac.is('pageCover, a narrow page', SIZE.pageCover.mouse, 'DesktopContentDetails.swift', /let side: CGFloat = small \? (\d+) :/, undefined, 'over the title, not beside it');
  mac.is('fontSize hero, a narrow page', FONT.hero.mouse, 'DesktopContentDetails.swift', /width >= 700 \? FontSize\.hero : (\d+)\)/);
  mac.has('press and release', null, `${MOTION.press.ms} and ${MOTION.release.ms}`, 'DesktopMotion.swift', /enum Motion/, 'buttons do not move when they are pressed');
}

// ---------------------------------------------------------------- colours in the code that values.json does not have
const LITERALS = {
  windows: ['src/Sonus', /\.(cs|xaml)$/, [[/"#(\w{8})"|>#(\w{8})</g, m => argb(m[1] ?? m[2])], [/new\(0x(\w\w), 0x(\w\w), 0x(\w\w)\)/g, m => rgb(m[1] + m[2] + m[3])], [/FromArgb\(0x(\w\w), 0x(\w\w), 0x(\w\w), 0x(\w\w)\)/g, m => argb(m[1] + m[2] + m[3] + m[4])]]],
  android: ['android/app/src/main', /\.(kt|xml)$/, [[/Color\(0x(\w{8})\)/g, m => argb(m[1])], [/<color name="\w+">#(\w{6})</g, m => rgb(m[1])], [/Color\.White(?:\.copy\(alpha = ([\d.]+)f\))?/g, m => ({ color: '#FFFFFF', opacity: +(m[1] ?? 1) })]]],
  web: ['web/src', /\.(css|js)$/, [[/#([0-9a-f]{6})\b/gi, m => rgb(m[1])], [/#(fff)\b/g, () => rgb('FFFFFF')], [/rgba\([^)]*\)/g, m => kitColor(m[0])]]],
  mac: ['apple/Sources', /\.swift$/, [[/0x([0-9A-F]{6})\b/g, m => rgb(m[1])]]],
};
const ours = [...Object.values(v.color).flatMap(c => [c.dark, c.light]), TINT.neutral.color];
const extra = [];
for (const [id, [dir, kind, patterns]] of Object.entries(LITERALS)) {
  if (only && only !== id) continue;
  const found = new Map();
  for (const f of readdirSync(join(root, dir), { recursive: true }).map(f => `${dir}/${f.replaceAll('\\', '/')}`).filter(f => kind.test(f) && !/\/(obj|bin)\//.test(f) && !(f in FILES)).sort()) {
    for (const [re, read] of patterns) for (const m of text(f).matchAll(re)) {
      const c = read(m);
      if (ours.some(o => sameColor(o, c)) || c.opacity === 0) continue;
      const places = found.get(say(c)) ?? found.set(say(c), new Set()).get(say(c));
      places.add(`${f.split('/').pop()}:${text(f).slice(0, m.index).split('\n').length}`);
    }
  }
  for (const [c, places] of [...found].sort()) extra.push({ client: id, color: c, where: [...places] });
}

// ---------------------------------------------------------------- the list
const table = (head, lines) => {
  const widths = head.map((h, i) => Math.max(h.length, ...lines.map(l => l[i].length)));
  return [head, widths.map(w => '-'.repeat(w)), ...lines].map(l => l.map((c, i) => c.padEnd(widths[i])).join('  ').trimEnd()).join('\n');
};
const listed = rows.filter(r => all || !r.equal);
console.log(table(all ? ['client', '', 'value', 'theirs', 'ours', 'where', 'note'] : ['client', 'value', 'theirs', 'ours', 'where', 'note'], listed.map(r => [r.client, ...(all ? [r.equal ? '=' : 'x'] : []), r.name, r.theirs, r.ours, r.where, r.note])));
const count = id => `${id} ${rows.filter(r => r.client === id && !r.equal).length} of ${rows.filter(r => r.client === id).length}`;
console.log(`\nDifferent: ${[...new Set(rows.map(r => r.client))].map(count).join(', ')}.`);
if (extra.length) console.log(`\nColours in their code that values.json does not have:\n${table(['client', 'colour', 'where'], extra.map(e => [e.client, e.color, e.where.length > 4 ? `${e.where.slice(0, 4).join(', ')} and ${e.where.length - 4} more` : e.where.join(', ')]))}`);
if (lost.length) { console.error(`\nNo longer found in the code (look elsewhere in compare.mjs):\n${lost.map(l => `  ${l}`).join('\n')}`); process.exit(1); }
