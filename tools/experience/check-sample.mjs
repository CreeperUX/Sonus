// Opens every scene of the sample in a browser, hidden and silent, as a computer, a tablet and a phone, in both themes: each
// comes up, nothing goes wrong on the way, and what is measured in it is what values.json says. About a minute.
//
//   node tools/experience/check-sample.mjs [--only=edge|chromium|firefox|webkit] [--form=phone] [--theme=dark] [--scene=album,queue] [--shots=<dir>]
import { existsSync, mkdirSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { FORMS, NAMES, SCENES, SIZES } from '../../docs/experience/sample/scenes.js';
import { serve } from './sample.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const option = name => process.argv.find(a => a.startsWith(`--${name}=`))?.slice(name.length + 3);
const kit = process.env.KIT_DIR || root, load = m => createRequire(join(existsSync(join(kit, 'node_modules', m)) ? kit : root, 'package.json')).resolve(m);
const pw = await import(pathToFileURL(load('playwright')).href), engines = pw.chromium ? pw : pw.default;
const engine = option('only') ?? 'chromium', shots = option('shots'), only = option('scene')?.split(',');
if (shots) mkdirSync(shots, { recursive: true });

const values = JSON.parse(await readFile(join(root, 'docs/experience/values.json'), 'utf8'));
const want = (id, form) => { const [group, name] = SIZES[id].value.split('.'), v = values.sonus[group]?.[name] ?? values.kit[group]?.[name]; return (form === 'desktop' ? ['mouse', 'value'] : [form, 'touch', 'value']).map(k => v[k]).find(x => x != null); };

const server = await serve(), url = `http://127.0.0.1:${server.address().port}/`;
const browser = await (engine === 'edge' ? engines.chromium.launch({ channel: 'msedge', args: ['--mute-audio'] }) : engines[engine].launch());
const wrong = [];
let shown = 0, measured = 0;
async function walk(form, theme) {
  const context = await browser.newContext({ viewport: { width: 1600, height: 1000 }, locale: 'zh-CN' }), page = await context.newPage();
  let id = '', said = null;
  const bad = text => wrong.push(`${form} ${theme} ${id}: ${text}`);
  page.on('pageerror', e => bad(e.stack ?? e.message));
  page.on('console', m => { if (m.type() === 'error') bad(m.text()); });
  await page.exposeFunction('__said', m => said?.(m));
  await page.addInitScript(keep => {
    if (top !== window) return;
    localStorage.setItem('sonus.sample', JSON.stringify(keep));
    addEventListener('message', e => { if (e.data?.from === 'sonus-sample') __said(e.data); });
  }, { form, theme, width: 'wide', tab: 'rules' });
  for (const scene of SCENES.values()) {
    if (!scene.forms.includes(form) || (only && !only.includes(scene.id))) continue;
    const first = !id; id = scene.id;
    const up = new Promise((yes, no) => { const late = setTimeout(() => no(new Error('it did not come up')), 20_000); said = m => { if (m.type === 'error') no(new Error(m.message)); if (m.type === 'sizes' && said.up) { clearTimeout(late); yes(m.sizes ?? {}); } if (m.type === 'shown' && m.id === id) { if (m.wrong) no(new Error(m.wrong)); said.up = true; } }; });
    if (first) await page.goto(`${url}#${id}`); else await page.evaluate(id => document.querySelector(`#scenes button[value="${id}"]`).click(), id); // (as a person does: another address would be an entry in the history the frame shares)
    try {
      const sizes = await up; shown++;
      for (const [k, is] of Object.entries(sizes)) {
        const should = want(k, form), [group, name] = SIZES[k].value.split('.');
        if (should == null || (SIZES[k].forms && !SIZES[k].forms.includes(form))) continue;
        measured++;
        if (is == null) bad(`${NAMES[group][name]}: not there to be measured`); else if (Math.abs(is - should) >= 0.6) bad(`${NAMES[group][name]}: ${is}, not ${should} (${SIZES[k].value})`);
      }
    } catch (e) { bad(e.message); }
    if (shots) { await page.waitForTimeout(400); await page.locator('#device').screenshot({ path: join(shots, `${form}-${theme}-${String([...SCENES.keys()].indexOf(id) + 1).padStart(2, '0')}-${id}.png`) }); }
  }
  await context.close();
}
const forms = option('form')?.split(',') ?? Object.keys(FORMS), themes = option('theme')?.split(',') ?? ['dark', 'light'];
await Promise.all(forms.flatMap(form => themes.map(theme => walk(form, theme))));
await browser.close(); server.close();
for (const w of wrong) console.error(w);
console.log(`${shown} scenes shown, ${measured} sizes measured, ${wrong.length} wrong`);
process.exitCode = wrong.length || !shown ? 1 : 0;
