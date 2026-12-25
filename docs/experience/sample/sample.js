// The page around the sample: it chooses the form, the platform, the theme and the scene, and says beside it which rules of
// the standard are to be seen there. What is in the frame is the web client itself (frame.js); nothing here draws any of it.
import { FORMS, GROUPS, NAMES, SCENES, SIZES } from './scenes.js';

const $ = id => document.getElementById(id), here = url => new URL(url, import.meta.url).href;
const el = (tag, attrs = {}, ...kids) => {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) if (k.startsWith('on')) e.addEventListener(k.slice(2), v); else if (v === true) e.setAttribute(k, ''); else if (v != null && v !== false) e.setAttribute(k, v);
  e.append(...kids.flat().filter(x => x != null && x !== false));
  return e;
};
const [{ rules, platforms }, values] = await Promise.all([here('./data.json'), here('../values.json')].map(async url => (await fetch(url)).json()));

// ---------------------------------------------------------------- what is chosen
const PLATFORMS = {
  desktop: { macos: 'Mac', windows: 'Windows', web: '网页' }, tablet: { ios: 'iPad', android: '安卓' }, phone: { ios: 'iPhone', android: '安卓', web: '网页' },
};
const COLUMN = { macos: 'macOS', windows: 'Windows', web: '网页', ios: 'iOS（以后）', android: '安卓' }; // of section 11
const LIKE = { macos: 'windows', ios: 'android', web: 'windows' }; // whom a new client follows first (section 1, principle 2; section 16)
const WIDTHS = { wide: ['宽', 1440], middle: ['中', 1000], narrow: ['窄', 700] }; // one of each tier of section 2
const SCREEN = { tablet: { ios: [1210, 834], android: [1280, 800] }, phone: { ios: [402, 874], android: [411, 891], web: [411, 891] } };
const small = matchMedia('(max-width: 980px)');
const KEY = 'sonus.sample';
const chosen = { form: small.matches ? 'phone' : 'desktop', width: 'wide', platform: { desktop: 'macos', tablet: 'ios', phone: 'ios' }, theme: 'dark', tab: 'rules' };
try { const old = JSON.parse(localStorage.getItem(KEY)); if (FORMS[old?.form] && WIDTHS[old.width]) Object.assign(chosen, old, { platform: { ...chosen.platform, ...old.platform } }); } catch { /* nothing kept */ }
const keep = () => { try { localStorage.setItem(KEY, JSON.stringify(chosen)); } catch { /* it is only a convenience */ } };
const platform = () => (PLATFORMS[chosen.form][chosen.platform[chosen.form]] ? chosen.platform[chosen.form] : Object.keys(PLATFORMS[chosen.form])[0]);
/** The values being tried, by the property the client's stylesheets read: each form has its own. */
const vars = () => (tries[chosen.form] ??= {});
const tried = () => Object.fromEntries(Object.values(vars()).flatMap(v => v.names.map(n => [n, v.css])));
let scene = SCENES.get(location.hash.slice(1)) ?? SCENES.get('home'), tries = {}, sizes = {}, frame = null, live = false;

// ---------------------------------------------------------------- the frame
function open() {
  live = false; sizes = {};
  $('stage').dataset.loading = '';
  frame = el('iframe', { title: 'Sonus', allow: 'autoplay' });
  frame.name = JSON.stringify({ form: chosen.form, platform: platform(), theme: chosen.theme, scene: scene.id, vars: tried() });
  frame.src = here('./frame.html');
  $('screen').replaceChildren(frame);
  fit();
}
const ask = message => { if (live) frame.contentWindow.postMessage({ to: 'sonus-sample', ...message }, '*'); };
function fit() {
  const full = 'full' in document.body.dataset, stage = $('stage'), box = $('device');
  Object.assign(document.body.dataset, { form: chosen.form, platform: platform() });
  let [w, h] = chosen.form === 'desktop' ? [WIDTHS[chosen.width][1], 900] : SCREEN[chosen.form][platform()];
  if (full && (chosen.form !== 'desktop' || small.matches === false)) [w, h] = chosen.form === 'phone' && innerWidth < 600 ? [innerWidth, innerHeight] : [w, h];
  const edge = full ? 0 : chosen.form === 'phone' ? 20 : chosen.form === 'tablet' ? 28 : 0, pad = full ? 0 : 12;
  const wide = stage.clientWidth - 2 * pad;
  if (small.matches && !full) stage.style.height = `${Math.min(1, wide / (w + edge)) * (h + edge) + 2 * pad}px`; else stage.style.height = '';
  const scale = Math.min(full ? 2 : 1, wide / (w + edge), (stage.clientHeight - 2 * pad) / (h + edge));
  Object.assign(box.style, { width: `${w}px`, height: `${h}px`, transform: `scale(${scale}) translate(-50%, -50%)` });
}
addEventListener('resize', fit);
new ResizeObserver(fit).observe($('stage'));
addEventListener('message', ({ source, data }) => {
  if (source !== frame?.contentWindow || data?.from !== 'sonus-sample') return;
  if (data.type === 'ready') { live = true; delete $('stage').dataset.loading; sendValues(); if (data.scene !== scene.id) { choose(SCENES.get(data.scene) ?? SCENES.get('home')); notes(); hint(); } }
  else if (data.type === 'shown') hint();
  else if (data.type === 'night') document.body.toggleAttribute('data-night', data.on);
  else if (data.type === 'sizes') { sizes = data.sizes; if (chosen.tab === 'sizes') notes(); }
  else if (data.type === 'error') { delete $('stage').dataset.loading; $('hint').textContent = data.message; }
});
const hint = () => { $('hint').textContent = scene.boot === 'signed-out' ? '这里的登录是假的：填什么都只留在这个页面里，不会发出去。' : chosen.form === 'desktop' ? '可以直接操作：双击播放，右键打开菜单，空格暂停。曲库是虚构的，没有声音。' : '可以直接操作：单击播放，长按打开菜单，左右划封面切歌。曲库是虚构的，没有声音。'; };

// ---------------------------------------------------------------- choosing
function choose(next) {
  scene = next;
  if (location.hash.slice(1) !== next.id) history.replaceState(null, '', `#${next.id}`);
  for (const b of $('scenes').querySelectorAll('button')) if (b.value === next.id) b.setAttribute('aria-current', 'true'); else b.removeAttribute('aria-current');
  $('pick').value = next.id;
}
function show(id, { fresh = false } = {}) {
  const next = SCENES.get(id); if (!next) return;
  const again = fresh || !live || next.boot || scene.boot;
  choose(next);
  if (again) open(); else ask({ type: 'scene', id });
  notes();
}
function choices(id, of, value, choose) {
  const legend = $(id).querySelector('legend');
  $(id).replaceChildren(legend, ...Object.entries(of).map(([v, name]) => el('label', {}, el('input', { type: 'radio', name: id, value: v, checked: v === value, onchange: () => choose(v) }), name)));
}
function stageTheme() {
  const light = chosen.theme === 'light' || (chosen.theme === 'system' && matchMedia('(prefers-color-scheme: light)').matches);
  document.body.dataset.stage = light ? 'light' : 'dark';
}
function controls() {
  choices('form', FORMS, chosen.form, v => { chosen.form = v; keep(); controls(); show(scene.id, { fresh: true }); });
  choices('width', Object.fromEntries(Object.entries(WIDTHS).map(([k, [name, px]]) => [k, `${name} ${px}`])), chosen.width, v => { chosen.width = v; keep(); fit(); setTimeout(() => ask({ type: 'measure', ids: scene.sizes }), 400); });
  $('width').hidden = chosen.form !== 'desktop';
  choices('platform', PLATFORMS[chosen.form], platform(), v => { chosen.platform[chosen.form] = v; keep(); show(scene.id, { fresh: true }); });
  choices('theme', { dark: '深色', light: '浅色' }, chosen.theme, v => { chosen.theme = v; keep(); stageTheme(); clearValues('color'); ask({ type: 'theme', theme: v }); show(scene.id, { fresh: !live }); });
  stageTheme();
}
$('scenes').append(...GROUPS.flatMap(g => [el('h2', {}, g.title), ...g.scenes.map(s => el('button', { type: 'button', value: s.id, onclick: () => show(s.id) }, s.title))]));
$('pick').append(...GROUPS.map(g => el('optgroup', { label: g.title }, g.scenes.map(s => el('option', { value: s.id }, s.title)))));
$('pick').addEventListener('change', e => show(e.target.value));
addEventListener('hashchange', () => show(location.hash.slice(1)));
$('full').addEventListener('click', () => {
  const on = document.body.toggleAttribute('data-full');
  $('full').setAttribute('aria-pressed', String(on)); $('full').textContent = on ? '收起' : '铺满';
  fit();
});

// ---------------------------------------------------------------- the notes
/** The little Markdown of the specification, as nodes: **bold**, `code`, ~~gone~~, [a link](…) as its words. */
function words(text) {
  return text.split(/(\*\*.+?\*\*|`[^`]+`|\[[^\]]+\]\([^)]+\))/).map(part => {
    if (/^\*\*/.test(part)) return el('strong', {}, part.slice(2, -2));
    if (/^`/.test(part)) return el('code', {}, part.slice(1, -1));
    const link = /^\[([^\]]+)\]\(/.exec(part);
    return link ? words(link[1]) : part;
  }).flat();
}
const LAYERS = { 同: '各端相同', 值: '同一份数值', 随: '随平台' };
const seen = id => [...SCENES.values()].filter(s => s.rules.includes(id));
const rule = (r, { where = false } = {}) => el('div', { class: 'rule' }, el('b', { class: 'id' }, r.id), el('small', {}, LAYERS[r.layer]), ...words(r.text),
  r.table && el('table', {}, r.table.map((row, i) => el('tr', {}, row.map(c => el(i ? 'td' : 'th', {}, ...words(c)))))),
  where && seen(r.id).length ? el('div', { class: 'seen' }, seen(r.id).map(s => el('button', { type: 'button', onclick: () => show(s.id) }, `看「${s.title}」`))) : null);

const NOTES = {
  rules() {
    const mine = scene.rules.map(id => rules.find(r => r.id === id)).filter(Boolean), list = el('div', {}), rest = rules.filter(r => !seen(r.id).length);
    const draw = q => list.replaceChildren(...(q
      ? rules.filter(r => `${r.id} ${r.text} ${r.section}`.toLowerCase().includes(q)).map(r => rule(r, { where: true }))
      : [...mine.map(r => rule(r)), el('details', {}, el('summary', {}, `看不出来的规则（${rest.length} 条）`), el('p', {}, '它们管声音、同步和重启之后的事，样板里看不到，做客户端时一样要守。'), ...rest.map(r => rule(r)))]));
    draw('');
    return [el('h2', {}, scene.title), el('input', { class: 'find', type: 'search', id: 'find', placeholder: '搜规则编号或文字，例如 Q3', 'aria-label': '搜规则', oninput: e => draw(e.target.value.trim().toLowerCase()) }), list];
  },
  sizes() {
    const kind = chosen.form === 'desktop' ? ['mouse', 'value'] : [chosen.form, 'touch', 'value'];
    const lines = scene.sizes.map(id => {
      const s = SIZES[id], [group, name] = s.value.split('.'), v = values.sonus[group]?.[name] ?? values.kit[group]?.[name], want = kind.map(x => v[x]).find(x => x != null), got = sizes[id];
      if (want == null || (s.forms && !s.forms.includes(chosen.form)) || s.not === platform()) return null;
      return el('button', { type: 'button', class: 'line', onclick: () => ask({ type: 'outline', id }) }, el('span', {}, NAMES[group][name]), el('em', {}, `母版 ${want}`), el('span', { 'data-ok': got == null ? null : String(Math.abs(got - want) < 0.6) }, got == null ? '没量到' : `实测 ${got}`));
    }).filter(Boolean);
    return [el('h2', {}, '尺寸'), el('p', {}, lines.length ? '在样板里实际量出来的，单位是逻辑像素。点一行，会在样板里圈出量的地方。' : '这个画面没有要量的尺寸。可以看「首页」「专辑」「播放队列」。'), ...lines];
  },
  values() {
    const light = document.body.dataset.stage === 'light' ? 'light' : 'dark', kebab = s => s.replace(/[A-Z]/g, c => `-${c.toLowerCase()}`);
    const lines = [], kind = chosen.form === 'desktop' ? ['mouse', 'value', 'ms'] : [chosen.form, 'touch', 'value', 'ms'];
    for (const [group, title, prefix, unit] of [['color', '颜色', ''], ['corner', '圆角', 'corner-', 'px'], ['size', '尺寸', 'size-', 'px'], ['space', '间距', 'space-', 'px'], ['fontSize', '字号', 'font-size-', 'rem'], ['motion', '动画，毫秒（只列出，不能在这里改）']]) {
      const colour = group === 'color', rows = Object.entries({ ...values.kit[group], ...values.sonus[group] }).map(([name, v]) => {
        const is = !NAMES[group][name] ? null : colour ? v[light] : kind.map(x => v[x]).find(x => x != null);
        if (is == null) return null; // (it is another one of these, or this form has none)
        const label = [NAMES[group][name], ' ', el('code', {}, name)];
        if (!prefix && !colour) return el('div', { class: 'line' }, el('span', {}, ...label), el('em', {}, String(is)));
        if (typeof is === 'object') return el('div', { class: 'line' }, el('span', {}, ...label), el('em', {}, `${is.color} · ${Math.round(is.opacity * 100)}%`), el('i', { class: 'swatch', style: `background: color-mix(in srgb, ${is.color} ${is.opacity * 100}%, transparent)` }));
        // what the client's stylesheets read: the kit's own property, where the value is the kit's
        const key = `--sonus-${prefix}${kebab(name)}`, names = [key, ...(colour && typeof v.token === 'string' ? [`--cx-${v.token.split('.')[1]}`] : [])];
        const write = x => (colour ? x : unit === 'rem' ? `${x / 16}rem` : `${x}px`), now = vars()[key]?.is ?? is;
        const row = el('label', { class: 'line', 'data-changed': key in vars() }, el('span', {}, ...label), el('em', {}, colour ? String(now).toUpperCase() : ''),
          el('input', { type: colour ? 'color' : 'number', value: colour ? now.toLowerCase() : now, min: 0, 'aria-label': `${title} ${name}`, oninput: e => {
            const x = colour ? e.target.value : Number(e.target.value); if (!colour && !(e.target.value && x >= 0)) return;
            vars()[key] = { group, is: x, names, css: write(x) };
            row.toggleAttribute('data-changed', true); if (colour) row.querySelector('em').textContent = x.toUpperCase();
            sendValues();
          } }));
        return row;
      }).filter(Boolean);
      lines.push(el('h3', {}, title), ...rows);
    }
    return [el('h2', {}, '数值'), el('p', {}, '改一个，样板马上跟着变，只在这里试，别人看不到。定下来以后写进 values.json，各端的代码都由它生成。'),
      el('button', { type: 'button', class: 'reset', onclick: () => { clearValues(); notes(); } }, '全部还原'), ...lines];
  },
  platforms() {
    const mine = platform(), at = platforms.columns.indexOf(COLUMN[mine]), like = LIKE[mine], other = platforms.columns.indexOf(COLUMN[like]);
    const name = PLATFORMS[chosen.form][mine];
    return [el('h2', {}, `${name} 的习惯`), el('p', {}, '只有这里写明的可以不一样，没写的就该和其他端相同。'),
      el('dl', {}, platforms.rows.map(([what, ...cells]) => el('div', { class: 'plat' }, el('dt', {}, ...words(what)), el('dd', {}, ...words(cells[at] ?? '—')),
        like && cells[other] !== cells[at] ? el('dd', {}, `${COLUMN[like]}：`, ...words(cells[other])) : null)))];
  },
};
/** (a colour is tried in one theme) */
function clearValues(group) { for (const form of group ? Object.keys(tries) : [chosen.form]) for (const [key, v] of Object.entries(tries[form] ?? {})) if (!group || v.group === group) delete tries[form][key]; sendValues(); }
const sendValues = () => ask({ type: 'values', vars: tried() });
function notes() {
  for (const name of Object.keys(NOTES)) { const t = $(`tab-${name}`), on = name === chosen.tab; t.setAttribute('aria-selected', String(on)); t.tabIndex = on ? 0 : -1; }
  $('notes').setAttribute('aria-labelledby', `tab-${chosen.tab}`);
  $('notes').replaceChildren(...NOTES[chosen.tab]());
  if (!small.matches) $('notes').scrollTop = 0;
}
for (const name of Object.keys(NOTES)) $(`tab-${name}`).addEventListener('click', () => { chosen.tab = name; keep(); notes(); });
document.querySelector('.tabs').addEventListener('keydown', e => {
  const names = Object.keys(NOTES), step = { ArrowRight: 1, ArrowLeft: -1 }[e.key]; if (!step) return;
  chosen.tab = names[(names.indexOf(chosen.tab) + step + names.length) % names.length]; keep(); notes(); $(`tab-${chosen.tab}`).focus();
});

// the page follows the viewer's theme: the kit's variables stand on <body>
const follow = () => { const t = document.documentElement.dataset.theme; if (t) document.body.dataset.theme = t; else delete document.body.dataset.theme; };
new MutationObserver(follow).observe(document.documentElement, { attributeFilter: ['data-theme'] }); follow();
controls();
// published, a new version loads the page again: the values that are being tried stay
const start = was => { tries = was?.tries ?? {}; show(scene.id, { fresh: true }); };
window.claude?.hot?.snapshot(() => ({ tries }));
if (window.claude?.hot?.ready) window.claude.hot.ready(start); else start(window.claude?.hot?.data);
