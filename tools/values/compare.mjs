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
const droid = client('android', 'android/app/src/main/kotlin/com/creeperux/sonus/ui/');
if (droid) {
  const THEME = 'theme/Theme.kt', COMPONENTS = 'components/Components.kt', LISTS = 'components/Lists.kt', TINTS = 'components/Tint.kt', PLAYER = 'screens/Player.kt', PAGES = 'screens/Pages.kt', HOME = 'screens/Home.kt', LIB = 'screens/Library.kt', MOVES = 'Motion.kt', HOST = 'PageHost.kt';
  const names = { raisedHi: 'raisedHover', line: 'divider', muted: 'textMuted', quiet: 'textQuiet', accentHi: 'accentPressed', play: 'playButton', onPlay: 'onPlayButton' };
  for (const t of themes) {
    for (const n of Object.keys(v.color)) {
      if (['progress', 'progressActive', 'pagePlay', 'tileHover'].includes(n)) continue; // below; and nothing hovers over a tile
      droid.is(`${n} (${t})`, v.color[n][t], THEME, new RegExp(`val ${t === 'dark' ? 'Dark' : 'Light'}Colors = [\\s\\S]*?\\b${names[n] ?? n} = Color\\(0x(\\w{8})\\)`), m => argb(m[1]));
    }
    droid.has(`progress (${t})`, v.color.text[t], v.color.progress[t], PLAYER, /activeTrackColor = if \(slider\.isDragging\) c\.accent else text\b/);
    droid.has(`progressActive (${t})`, v.color.accent[t], v.color.progressActive[t], PLAYER, /activeTrackColor = if \(slider\.isDragging\) c\.accent else/);
    droid.has(`pagePlay (${t})`, v.color.accent[t], v.color.pagePlay[t], COMPONENTS, /fun PlayButton\([\s\S]*?background\(c\.accent\)/);
  }
  droid.has('text on a toast (light)', rgb('F4F1EB'), v.color.text.light, 'Shell.kt', /contentColor = Sonus\.colors\.text\.takeIf \{ c\.isDark \} \?: .*?Color\(0xFFF4F1EB\)/, 'goes with its dark toast');
  droid.is('songRow', SIZE.songRow.phone, LISTS, /\.heightIn\(min = (\d+)\.dp\)/);
  droid.is('songCover', SIZE.songCover.phone, LISTS, /Cover\(session\.trackCoverUrl\(t, 44\.dp\.px\(\)\), (\d+)\.dp\)/);
  droid.is('queueRow', SIZE.queueRow.phone, PLAYER, /padding\(vertical = (\d+)\.dp\)\.testTag\("queue-row"\)[\s\S]*?px\(\)\), (\d+)\.dp\)/, m => 2 * m[1] + +m[2]);
  droid.is('libraryRow', SIZE.libraryRow.phone, LIB, /vertical = (\d+)\.dp\)\s*\.testTag\("library-row"\)[\s\S]*?EntryCover\(e\.type, e\.id, (\d+)\)/, m => 2 * m[1] + +m[2]);
  droid.is('card, phone', SIZE.card.phone, HOME, /Layout\.Phone\) (\d+)\.dp else \d+\.dp/);
  droid.is('card, tablet', SIZE.card.tablet, HOME, /Layout\.Phone\) \d+\.dp else (\d+)\.dp/);
  droid.is('pageCover and artistCover, phone', SIZE.pageCover.phone, PAGES, /if \(phone\) \{\s*Box[\s\S]*?art\((\d+)\.dp/);
  droid.is('pageCover and artistCover, tablet', SIZE.pageCover.tablet, PAGES, /\} else \{\s*Row\(verticalAlignment = Alignment\.Bottom\) \{\s*Box[^\n]*?art\((\d+)\.dp/);
  droid.is('topBar, tablet', SIZE.topBar.tablet, PLAYER, /fun TabletTopBar\(\)[\s\S]*?\.height\((\d+)\.dp\)/);
  droid.is('playbackBar, tablet', SIZE.playbackBar.tablet, PLAYER, /\.height\((\d+)\.dp\)[^\n]*testTag\("playback-bar"\)/);
  const small = (what, file, re) => droid.is(`minTarget, ${what}`, SIZE.minTarget.phone, file, re, undefined, 'as drawn; Compose counts a tap a little beside it too');
  small('"more" and the heart of a song\'s row', LISTS, /RoundButton\("more-vertical".*?size = (\d+)\.dp/);
  small('taking a song out of the queue', PLAYER, /RoundButton\("close", "从队列中移除", remove, size = (\d+)\.dp/);
  small('shuffle, previous, next in the tablet\'s bar', PLAYER, /RoundButton\("skip-next".*?if \(big\) \d+\.dp else (\d+)\.dp/);
  small('play in the tablet\'s bar', PLAYER, /val playSize = if \(big\) \d+\.dp else (\d+)\.dp/);
  small('a new playlist', LIB, /raised = true, size = (\d+)\.dp, iconSize = 16\.dp\)/);
  small('back', HOME, /RoundButton\("arrow-left".*?size = (\d+)\.dp/);
  small('play on a card', LISTS, /PlayButton\(playing, (\d+)\.dp/);
  small('the position', PLAYER, /\.height\((\d+)\.dp\)\.testTag\("seek"\)/);
  small('a device\'s volume button', 'screens/Devices.kt', /testTag\("device-volume-\$\{d\.id\}"\), size = (\d+)\.dp/);
  droid.is('panelGap, tablet', SPACE.panelGap.value, 'Shell.kt', /padding\(horizontal = 8\.dp\), horizontalArrangement = Arrangement\.spacedBy\((\d+)\.dp\)/);
  droid.is('pageEdge, phone', SPACE.pageEdge.phone, PAGES, /pageTint\(tint\)\.pageTop\(\)\.padding\(horizontal = (\d+)\.dp\)/);
  droid.is('pageEdge, tablet', SPACE.pageEdge.value, PAGES, /pageTint\(tint\)\.pageTop\(\)\.padding\(horizontal = (\d+)\.dp\)/, undefined, 'one number for both');
  droid.is('cardGap, phone', SPACE.cardGap.phone, HOME, /LazyRow\(.*?spacedBy\((\d+)\.dp\)/);
  droid.is('cardGap, tablet', SPACE.cardGap.value, HOME, /LazyRow\(.*?spacedBy\((\d+)\.dp\)/, undefined, 'one number for both');
  for (const n of Object.keys(CORNER)) droid.is(`corner ${n}`, CORNER[n].value, THEME, new RegExp(`object Shapes[\\s\\S]*?val ${n} = (\\d+)\\.dp`));
  for (const [n, key] of Object.entries({ hero: 'hero', pageTitle: 'pageTitle', section: 'section', songTitle: 'body', secondary: 'bodySmall', figures: 'numbers', lyrics: 'lyric' })) droid.is(`fontSize ${n}`, FONT[n].touch, THEME, new RegExp(`\\b${key} = TextStyle\\(.*?fontSize = (\\d+)\\.sp`));
  droid.is('fontSize secondary, a song\'s artist', FONT.secondary.touch, THEME, /\bcaption = TextStyle\(.*?fontSize = (\d+)\.sp/, undefined, 'caption: also what is under a card\'s title');
  for (const [n, key] of Object.entries({ press: 'PRESS', release: 'RELEASE', enter: 'ENTER', exit: 'EXIT', control: 'CONTROL', push: 'PUSH', sheet: 'SHEET', tint: 'TINT' })) droid.is(`motion ${n}`, MOTION[n].ms, MOVES, new RegExp(`const val ${key} = (\\d+)`));
  droid.has('motion view, another tab fading in', MOTION.enter.ms, MOTION.view.ms, HOST, /Move\.Tab -> fadeIn\(tween\(Motion\.ENTER/, 'ENTER: it has no view');
  droid.is('curve enter', curve('enter'), MOVES, /EaseOut = CubicBezierEasing\(([\d.]+)f, ([\d.]+)f, ([\d.]+)f, ([\d.]+)f\)/, bezier);
  droid.has('curve exit', '0.4, 0, 1, 1', curve('exit'), 'PlayerSheet.kt', /tween\(Motion\.CLOSE, easing = FastOutLinearInEasing\)/, 'Compose\'s FastOutLinearInEasing');
  droid.is('rowRise', v.move.rowRise.value, MOVES, /translationY = \(1f - p\) \* (\d+)\.dp/, undefined, 'phones too; the table has it for computers');
  droid.is('rowCount', v.move.rowCount.value, MOVES, /min\(index, (\d+)\) \* \d+L/);
  droid.is('motion rowDelay', MOTION.rowDelay.ms, MOVES, /min\(index, \d+\) \* (\d+)L/);
  droid.is('pushShare', v.move.pushShare.value, HOST, /Move\.Forward -> \(slideInHorizontally\(slide\) \{ it \/ (\d+) \}/, m => 1 / m[1]);
  droid.is('tint neutral', TINT.neutral.color, THEME, /val Neutral = Color\(0xFF(\w{6})\)/, m => rgb(m[1]));
  droid.is('tint sample', TINT.sample.value, TINTS, /createScaledBitmap\(b, (\d+)/);
  droid.is('tint luminance', TINT.luminance.value.join(', '), TINTS, /val luma = ([\d.]+) \* rr \+ ([\d.]+) \* gg \+ ([\d.]+) \* bb/, m => m.slice(1, 4).join(', '));
  droid.is('tint maxLuminance', TINT.maxLuminance.value, TINTS, /luma > (\d+)/);
  droid.is('tint height', TINT.height.value, TINTS, /pageTint\(color: Color\?, height: Dp = (\d+)\.dp/);
  droid.is('tint height, home', TINT.height.value, HOME, /pageTint\(Tints\.Neutral, (\d+)\.dp\)/);
  droid.is('tint height, search', TINT.height.value, 'screens/Search.kt', /pageTint\(Tints\.Search, (\d+)\.dp\)/);
  const strength = droid.find(TINTS, /val strength = if \(c\.isDark\) 1f else ([\d.]+)f/)?.value ?? NaN, two = n => Math.round(n * 100) / 100;
  for (const [n, re] of [['topMix', /lerp\(panel, tint, ([\d.]+)f \* strength\)/], ['middleMix', /tint\.shade\([\d.]+f\), ([\d.]+)f \* strength\)/]]) {
    droid.is(`tint ${n} (dark)`, TINT[n].dark, TINTS, re);
    droid.is(`tint ${n} (light)`, TINT[n].light, TINTS, re, m => two(m[1] * strength));
  }
  droid.is('tint middleShade', TINT.middleShade.value, TINTS, /tint\.shade\(([\d.]+)f\)/);
  droid.is('tint middle', TINT.middle.value, TINTS, /0f to top, ([\d.]+)f to middle/);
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
