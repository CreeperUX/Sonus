// The shared values (docs/experience/values.json) and what generate.mjs writes from them.
import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { root, load, joined, kitColor, VALUES, TOKENS } from './values.mjs';
import { FILES, run, xaml, csharp, kotlin, swift, css, js, kitProperty } from './generate.mjs';

const json = f => JSON.parse(readFileSync(join(root, f), 'utf8'));
const v = load();

test('the committed files are what values.json gives', () => assert.deepEqual(run(v, { check: true }), []));

test('the check runs in CI when any of its files changes', () => {
  const workflow = readFileSync(join(root, '.github/workflows/web.yml'), 'utf8');
  const paths = [...workflow.matchAll(/^ {6}- '([^']+)'$/gm)].map(m => m[1]);
  for (const f of [VALUES, TOKENS, 'tools/values/generate.mjs', ...Object.keys(FILES)]) assert.ok(paths.some(p => (p.endsWith('/**') ? f.startsWith(p.slice(0, -2)) : f === p)), f);
  assert.match(workflow, /node tools\/values\/generate\.mjs --check/);
});

test('a changed value reaches every client that uses it, and only a run without --check writes', () => {
  const dir = mkdtempSync(join(tmpdir(), 'sonus-values-'));
  try {
    for (const f of Object.keys(FILES)) mkdirSync(dirname(join(dir, f)), { recursive: true });
    assert.deepEqual(run(v, { dir, check: true }), Object.keys(FILES), 'files that are not there are stale');
    assert.deepEqual(run(v, { dir }), Object.keys(FILES));
    assert.deepEqual(run(v, { dir, check: true }), []);
    const changed = structuredClone(v);
    changed.color.window.dark.color = '#010203';
    const colours = Object.keys(FILES).filter(f => f !== 'web/src/values.js');
    assert.deepEqual(run(changed, { dir, check: true }), colours);
    assert.deepEqual(run(changed, { dir, check: true }), colours, '--check wrote nothing');
    assert.deepEqual(run(changed, { dir }), colours);
    // a file changed by hand is put right
    writeFileSync(join(dir, 'web/src/values.js'), 'export const TINT = {};\n');
    assert.deepEqual(run(changed, { dir }), ['web/src/values.js']);
  } finally { rmSync(dir, { recursive: true, force: true }); }
});

test('a colour with an opacity is the same colour in every client', () => {
  // the line: #EFEBE5 at 14 %, 36 of 255
  assert.match(xaml(v), /<SolidColorBrush x:Key="SonusLineBrush" Color="#24EFEBE5" \/>/);
  assert.match(csharp(v), /Line = Color\.FromArgb\(0x24, 0xEF, 0xEB, 0xE5\)/);
  assert.match(kotlin(v), /line = Color\(0x24EFEBE5\)/);
  assert.match(swift(v), /line: Shade\(0xEFEBE5, 0\.14\)/);
  assert.match(css(v), /--sonus-hover: rgba\(239, 235, 229, \.07\)/);
  assert.deepEqual(kitColor('rgba(5, 6, 7, .15)'), { color: '#050607', opacity: 0.15 });
  assert.deepEqual(kitColor('#0d1114'), { color: '#0D1114', opacity: 1 });
});

test('each client has every value it can use', () => {
  const pascal = s => s[0].toUpperCase() + s.slice(1), kebab = s => s.replace(/[A-Z]/g, c => `-${c.toLowerCase()}`);
  const x = xaml(v), light = x.slice(x.indexOf('x:Key="Light"')), c = csharp(v), k = kotlin(v), s = swift(v), w = css(v);
  for (const n of Object.keys(v.color)) {
    for (const kind of ['Color', 'Brush']) assert.equal(x.split(`x:Key="Sonus${pascal(n)}${kind}"`).length, 3, `XAML: ${n} in both themes`);
    assert.ok(light.includes(`"Sonus${pascal(n)}Brush"`), `XAML: ${n} in the light theme`);
    assert.equal(c.split(` ${pascal(n)} = Color.`).length, 3, `C#: ${n}`);
    assert.equal(k.split(` ${n} = Color(`).length, 3, `Kotlin: ${n}`);
    assert.equal(s.split(` ${n}: Shade(`).length, 3, `Swift: ${n}`);
    assert.ok(w.includes(`--sonus-${kebab(n)}: `), `CSS: ${n}`);
  }
  for (const [group, key] of [['size', 'Size'], ['space', 'Space'], ['corner', 'Corner'], ['fontSize', 'FontSize']]) {
    for (const n of Object.keys(v[group])) {
      assert.ok(x.includes(`x:Key="Sonus${key}${pascal(n)}"`), `XAML: ${group}.${n}`);
      assert.match(c, new RegExp(`const double ${pascal(n)} = \\d`), `C#: ${group}.${n}`);
      assert.match(k, new RegExp(`val ${n}(Phone)? = [\\d.]+\\.(dp|sp)`), `Kotlin: ${group}.${n}`);
      assert.match(s, new RegExp(`let ${n}: CGFloat = \\d`), `Swift: ${group}.${n}`);
      assert.ok(w.includes(`--sonus-${kebab(key[0].toLowerCase() + key.slice(1))}-${kebab(n)}: `), `CSS: ${group}.${n}`);
    }
  }
  for (const n of Object.keys(v.motion)) for (const [client, text, at] of [['C#', c, `TimeSpan ${pascal(n)} =`], ['Kotlin', k, `const val ${kebab(n).replaceAll('-', '_').toUpperCase()} =`], ['Swift', s, `let ${n}: TimeInterval`], ['CSS', w, `--sonus-motion-${kebab(n)}:`]]) assert.ok(text.includes(at), `${client}: ${n}`);
  // no value of the tables is lost on the way to a text: nothing undefined, nothing that is not a number
  for (const [f, write] of Object.entries(FILES)) assert.doesNotMatch(write(v), /undefined|NaN|\[object/, f);
});

test('on the web: the same light values when chosen and when the system is light, and the kit has every property used', () => {
  const text = css(v), foundation = readFileSync(join(root, 'web/vendor/creeperux-gui/foundation.css'), 'utf8');
  const block = selector => { const at = text.indexOf(`${selector} {`); assert.ok(at >= 0, selector); return text.slice(text.indexOf('{', at) + 1, text.indexOf('}', at)).replace(/\s+/g, ' '); };
  assert.equal(block('.cx-ui[data-theme="light"]'), block('.cx-ui:not([data-theme])'));
  assert.equal(block('.cx-ui[data-density="touch"]'), block('.cx-ui:not([data-density="compact"])'));
  const used = [...new Set([...text.matchAll(/var\((--cx-[\w-]+)\)/g)].map(m => m[1]))];
  assert.ok(used.length > 20);
  for (const p of used) assert.ok(foundation.includes(`${p}:`), `${p} is not the kit's`);
  // and that property has the value the other clients get
  const base = /:where\(\.cx-ui\)\{([^}]*)\}/.exec(foundation)[1], theirs = Object.fromEntries(base.split(';').map(d => { const i = d.indexOf(':'); return [d.slice(0, i), d.slice(i + 1)]; }));
  for (const [n, c] of Object.entries(v.color)) if (c.kit) assert.deepEqual(kitColor(theirs[kitProperty('color', c.kit)]), c.dark, n);
  for (const [n, m] of Object.entries(v.motion)) if (m.kit) assert.equal(theirs[kitProperty('motion', m.kit)], `${m.ms}ms`, n);
  for (const [n, e] of Object.entries(v.curve)) assert.equal(theirs[kitProperty('curve', e.kit)].replace(/cubic-bezier\(|\)/g, '').split(',').map(Number).join(), e.bezier.join(), n);
});

test('the module for the web\'s code loads', async () => {
  const m = await import(`data:text/javascript,${encodeURIComponent(js(v))}`);
  assert.deepEqual(m.MOVE, { pageRise: 6, rowRise: 12, rowCount: 8, pushShare: 0.125, tint: 0.6, rowDelay: 0.024 });
  assert.equal(m.TINT.neutral, '#3a4148');
  assert.equal(m.LAYOUT.phoneBelow, 600);
});

test('XML and block comments stay whole', () => {
  for (const m of xaml(v).matchAll(/<!--([\s\S]*?)-->/g)) assert.ok(!m[1].includes('--'), m[0]);
  assert.equal(css(v).split('/*').length, css(v).split('*/').length);
});

test('mistakes in values.json are refused, all of them at once', () => {
  const values = json(VALUES), tokens = json(TOKENS);
  const refused = (change, ...says) => {
    const bad = structuredClone(values);
    change(bad);
    assert.throws(() => joined(bad, tokens), e => { for (const s of says) assert.match(e.message, s); return true; });
  };
  refused(b => { b.kit.color.panel.dark = '#000000'; }, /kit\.color\.panel\.dark is .*#000000.* but the kit has .*#151B1F/);
  refused(b => { b.kit.motion.press.ms = 70; b.kit.size.minTarget.touch = 40; b.kit.curve.exit.bezier[0] = 0.5; }, /motion\.press/, /minTarget\.touch/, /curve\.exit/);
  refused(b => { b.kit.color.panel.token = 'color.nothing'; }, /no token color\.nothing/);
  refused(b => { delete b.kit.color.panel.token; }, /"token" belongs/);
  refused(b => { b.sonus.color.panel = b.sonus.color.window; }, /sonus\.color\.panel: named twice/);
  refused(b => { b.sonus.color.window.ligth = b.sonus.color.window.light; delete b.sonus.color.window.light; }, /sonus\.color\.window: has dark,ligth/);
  refused(b => { b.sonus.color.window.dark = '#40607'; }, /RRGGBB/);
  refused(b => { b.sonus.color.hover.dark.opacity = 7; }, /between 0 and 1/);
  refused(b => { b.sonus.color.play.as = 'txet'; }, /txet/);
  refused(b => { b.sonus.size.songRow.mouse = '54px'; }, /songRow\.mouse: not a number/);
  refused(b => { delete b.sonus.size.card.tablet; }, /size\.card/);
  refused(b => { delete b.sonus.space.cardGap.use; }, /cardGap: say in "use"/);
  refused(b => { b.sonus.colour = {}; }, /no such group/);
});
