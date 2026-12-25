// In the frame of the sample: the web client itself, over a server and a player that are only here (server.js), looking
// like the form and the platform the page around it asks for, and brought into a state by it (scenes.js).
//
// What it starts with is in `window.name` (JSON), which a reload keeps: { form, platform, theme, scene, vars, kept: what the
// client keeps in localStorage }. The page around it speaks to it with postMessage; both may have no origin of their own
// (a published page is sandboxed), so each checks the other's window.
import { install, SERVER, USER } from './server.js';
import { ALBUM, SCENES, SIZES } from './scenes.js';
import { md5 } from '../../../web/src/api/md5.js';
import { STRINGS } from '../../../web/src/strings.js';

const boot = (() => { try { return JSON.parse(window.name) ?? {}; } catch { return {}; } })();
const form = boot.form ?? 'desktop', platform = boot.platform ?? 'macos', touch = form !== 'desktop';
const scene = SCENES.get(boot.scene);
const sleep = ms => new Promise(r => setTimeout(r, ms));
const tell = message => { if (parent !== window) parent.postMessage({ from: 'sonus-sample', ...message }, '*'); };

// ---------------------------------------------------------------- what the client keeps: in memory, and over a reload
const kept = new Map(Object.entries(boot.kept ?? {}));
const keep = (next = {}) => { window.name = JSON.stringify({ ...boot, ...next, kept: Object.fromEntries(kept) }); };
const storage = save => ({ map: save ? kept : new Map(), getItem(k) { return this.map.get(k) ?? null; }, setItem(k, v) { this.map.set(k, String(v)); if (save) keep(); }, removeItem(k) { this.map.delete(k); if (save) keep(); } });
for (const [name, value] of [['localStorage', storage(true)], ['sessionStorage', storage(false)]]) Object.defineProperty(window, name, { value, configurable: true });

const signed = { server: SERVER, user: USER, salt: 'sample', token: md5(`${USER}sample`) };
if (scene?.boot === 'signed-out') { if (!boot.again) kept.delete('sonus.login'); } else if (!kept.has('sonus.login')) kept.set('sonus.login', JSON.stringify(signed));
const prefs = { ...JSON.parse(kept.get('sonus.prefs') ?? '{}'), theme: boot.theme ?? 'dark', density: touch ? 'touch' : '' };
kept.set('sonus.prefs', JSON.stringify(prefs));
keep({ again: true, scene: scene?.boot ? null : boot.scene }); // (a reload from inside, such as after signing in, begins anew)

// ---------------------------------------------------------------- a finger, or a mouse: as the form has it, whatever is held in the hand
// The stylesheets ask the device whether it has a pointer that can rest on things; here the form answers.
const media = css => css
  .replace(/\(pointer:\s*coarse\)/g, touch ? '(min-width: 0px)' : '(max-width: 0px)').replace(/\(pointer:\s*fine\)/g, touch ? '(max-width: 0px)' : '(min-width: 0px)')
  .replace(/\(hover:\s*none\)/g, touch ? '(min-width: 0px)' : '(max-width: 0px)').replace(/\(hover:\s*hover\)/g, touch ? '(max-width: 0px)' : '(min-width: 0px)');
const WEB = new URL('../../../web/', import.meta.url).href;
for (const file of ['vendor/creeperux-gui/ui.bundle.css', 'vendor/creeperux-gui/plus.bundle.css', 'vendor/creeperux-gui/media.bundle.css', 'src/values.css', 'src/styles.css']) {
  const style = document.createElement('style');
  style.dataset.file = file;
  style.textContent = media(await (await fetch(WEB + file)).text());
  document.head.append(style);
}
document.head.append(Object.assign(document.createElement('link'), { rel: 'stylesheet', href: new URL('./frame.css', import.meta.url).href }));
if (touch) Object.defineProperty(PointerEvent.prototype, 'pointerType', { get: () => 'touch', configurable: true });

// ---------------------------------------------------------------- the platform (section 11)
const HERE = { macos: '这台 Mac', windows: '这台电脑', ios: form === 'tablet' ? '这台 iPad' : '这台 iPhone', android: form === 'tablet' ? '这台平板' : '这台手机', web: '这个浏览器' }; // rule C3
for (const s of Object.values(STRINGS)) if (s.dev) s.dev = { ...s.dev, here: HERE[platform] };
const root = document.getElementById('app');
Object.assign(document.documentElement.dataset, { form, platform });
if (platform !== 'web') root.dataset.artistHead = 'round';
const night = matchMedia('(prefers-color-scheme: light)');
function look(theme) {
  const light = theme === 'light' || (theme === 'system' && night.matches);
  document.documentElement.dataset.theme = light ? 'light' : 'dark';
}
look(prefs.theme);
function values(vars) { boot.vars = vars; for (const [name, value] of Object.entries(vars ?? {})) if (value == null) root.style.removeProperty(name); else root.style.setProperty(name, value); }
values(boot.vars);

// ---------------------------------------------------------------- the server, and the client over it
const world = install();
world.signed = params => new URLSearchParams({ u: USER, t: signed.token, s: signed.salt, ...params });
scene?.prepare?.(world);
// pictures of the client are beside it, not beside this page
new MutationObserver(list => { for (const { addedNodes } of list) for (const n of addedNodes) for (const img of n.querySelectorAll?.('img[src^="./assets/"]') ?? []) img.src = new URL(`../../../${img.getAttribute('src').slice(2)}`, import.meta.url).href; }).observe(root, { childList: true, subtree: true });
import('../../../web/src/app.js').catch(e => tell({ type: 'error', message: String(e) }));

// ---------------------------------------------------------------- what the scenes work with
let devices = null;
const k = {
  form, platform, world,
  get ctx() { return window.__app; },
  all: selector => [...document.querySelectorAll(selector)].filter(e => e.getClientRects().length),
  /** The first button or link of that name that is on the screen; within `inside`, if one of those is there. */
  named(name, inside) {
    const boxes = inside ? k.all(inside) : [], from = boxes.length ? boxes : [document];
    for (const box of from) for (const e of box.querySelectorAll('button, a, [role="button"]')) if (e.getClientRects().length && (e.getAttribute('aria-label') || e.textContent).trim() === name) return e;
    return null;
  },
  more: () => k.all('.cm-view [aria-label$="的更多选项"], .cm-view .cm-actions [aria-haspopup="menu"]')[0],
  async until(is, ms = 3000) { for (const end = Date.now() + ms; Date.now() < end; await sleep(30)) { const v = is(); if (v) return v; } return null; },
  async settled() { await k.until(() => k.ctx.player.trackId && k.ctx.player.state === 'playing'); await sleep(60); },
  async go(path) { k.ctx.go(path); await k.until(() => k.ctx.route === undefined || `#${path}` === location.hash); await sleep(260); },
  home: () => k.go('/'),
  async press(e) { if (!e) return; e.focus?.({ preventScroll: true }); e.click(); await sleep(260); },
  async menu(e) {
    if (!e) return;
    const r = e.getBoundingClientRect(), at = { bubbles: true, cancelable: true, clientX: r.left + r.width * 0.45, clientY: r.top + r.height / 2, button: 2 };
    e.scrollIntoView({ block: 'nearest' });
    e.dispatchEvent(new PointerEvent('pointerdown', at)); e.dispatchEvent(new MouseEvent('contextmenu', at));
    await sleep(200);
  },
  async play(kind, id, index = 0) { const ids = k.ctx.lib.albums.get(id).trackIds; await k.ctx.playContext(kind, id, { trackId: ids[index] }); await k.settled(); },
  /** Something plays: the sample opens in the middle of a song. */
  async playing() { if (k.ctx.isActive()) return; await k.play('album', ALBUM, 2); await k.ctx.run(k.ctx.adapter.seek(42)); },
  others() { return devices ??= { desk: world.addDevice({ id: 'sample-desk', name: '书房电脑', kind: 'desktop' }), phone: world.addDevice({ id: 'sample-phone', name: '备用手机', kind: 'phone' }) }; },
  async fill(texts) {
    const inputs = await k.until(() => { const all = k.all('.cm-login input'); return all.length >= 3 && all; });
    inputs?.forEach((e, i) => { if (texts[i] === undefined) return; e.value = texts[i]; e.dispatchEvent(new Event('input', { bubbles: true })); });
  },
  /** The server goes away, and the client asks it something: it finds out then. */
  async offline() { world.setOffline(true); await k.ctx.adapter.refresh().catch(() => {}); await k.until(() => k.ctx.connection === 'offline'); },
  /** The page from its top: opening what is playing scrolls to the song (N5), which has a scene of its own. */
  top() { k.ctx.ws.main.scrollTop = 0; },
  clean() { for (const e of document.querySelectorAll('[data-outline]')) delete e.dataset.outline; },
  outline(selector) { k.clean(); const e = k.all(selector)[0]; if (e) { e.dataset.outline = ''; setTimeout(() => { delete e.dataset.outline; }, 1600); } },
};
const ready = () => (scene?.boot === 'signed-out' ? k.all('.cm-login input').length >= 3 : scene?.prepare && !scene.run ? k.all('.cm-loading, .ui-empty').length : window.__ready);

let turn = 0;
async function show(id) {
  const s = SCENES.get(id), mine = ++turn;
  if (!s) return;
  k.clean();
  if (!s.boot && k.ctx?.ready) { // back to where a scene can begin: nothing open, nothing said, the panel as it was at first
    for (let i = 0; i < 4 && k.ctx.S.overlays.stack.some(l => l.kind !== 'toast'); i++) { (document.activeElement ?? document).dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); await sleep(120); }
    for (const e of k.all('.ui-toast [aria-label="关闭"], .ui-toast [data-icon-only]')) e.click();
    if (form !== 'phone' && k.ctx.panel.mode !== 'now') k.ctx.panel.show('now');
  }
  try { await s.run?.(k); } catch (e) { console.error(e); }
  k.all('[role="tooltip"]').forEach(e => { e.hidden = true; }); // (what was focused by the scene says its name, as for the keyboard)
  if (mine === turn) { tell({ type: 'shown', id }); measure(s.sizes ?? []); }
}

// ---------------------------------------------------------------- what the page around it asks for
const px = v => Math.round(parseFloat(v) * 100) / 100;
function measure(ids) {
  tell({ type: 'sizes', sizes: Object.fromEntries(ids.map(id => {
    const { find, side } = SIZES[id], e = k.all(find)[0];
    return [id, !e ? null : side in { width: 0, height: 0 } ? (side === 'width' ? e.offsetWidth : e.offsetHeight) : px(getComputedStyle(e)[side])];
  })) });
}
addEventListener('message', ({ source, data }) => {
  if (source !== parent || data?.to !== 'sonus-sample') return;
  if (data.type === 'scene') show(data.id);
  else if (data.type === 'theme') { boot.theme = data.theme; if (data.theme === 'system') delete root.dataset.theme; else root.dataset.theme = data.theme; if (k.ctx) { k.ctx.prefs.theme = data.theme; k.ctx.savePrefs(); } look(data.theme); }
  else if (data.type === 'values') values(data.vars);
  else if (data.type === 'measure') measure(data.ids);
  else if (data.type === 'outline') k.outline(SIZES[data.id]?.find ?? data.find);
});
// what a scene opens is focused as if with the keyboard; the ring is for who does use one
addEventListener('keydown', e => { if (e.isTrusted) document.documentElement.dataset.keys = ''; }, { capture: true });

if (await k.until(ready, 15000)) { tell({ type: 'ready' }); await show(boot.scene); } else tell({ type: 'error', message: '样板没有打开。' });
