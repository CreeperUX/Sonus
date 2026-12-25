// The top bar: brand, Home and the search field in the middle, the server connection, settings and the Now playing
// toggle at the end. No back / forward buttons; Alt+←/→ and the mouse's
// back / forward buttons still go through the history. A phone has no top bar (rule N8): what its Home and Search pages
// show instead is made here too.
import { h, ic } from '../dom.js';
import { mountSearchField } from './search.js';

/** The server's connection: its name and a dot; pressed, it connects again or says more. `off` stops it. */
export function connection(ctx) {
  const { UI, t } = ctx, conn = h('button', { type: 'button', class: 'cm-conn' });
  const render = () => {
    const s = ctx.connection;
    conn.dataset.state = s;
    const text = s === 'online' ? (ctx.server?.name ?? t.connectedShort) : s === 'connecting' ? t.connecting : t.offline;
    conn.replaceChildren(h('span', { class: 'cm-conn-dot', 'aria-hidden': 'true' }), h('span', { class: 'cm-conn-text' }, text));
    conn.title = s === 'online' ? t.connected(`${ctx.server?.version ?? ''} · ${ctx.adapter.account().server.replace(/^https?:\/\//, '')}`) : s === 'offline' ? t.offlineMsg : t.connecting;
    conn.setAttribute('aria-label', conn.title.includes(text) ? conn.title : `${text}：${conn.title}`); // the name starts with what is shown (WCAG 2.5.3)
    conn.disabled = s === 'connecting';
  };
  conn.addEventListener('click', () => { if (ctx.connection === 'offline') ctx.adapter.goOnline?.(); else UI.toast({ message: conn.title }, ctx.S); });
  render();
  return { el: conn, off: ctx.on('connection', render) };
}
/** The way to the settings page. */
export const settingsLink = (ctx, cls) => h('a', { class: cls, href: '#/settings', 'aria-label': ctx.t.settings, title: ctx.t.settings }, ic('settings'));

export function mountTopbar(slot, ctx) {
  const { UI, t } = ctx;
  const bar = h('div', { class: 'cm-top' });
  slot.append(bar);

  const start = h('div', { class: 'cm-top-start' });
  start.append(h('a', { class: 'cm-brand', href: '#/', 'aria-label': t.app }, h('img', { class: 'cm-brand-mark', src: './assets/icon.svg', alt: '', width: 26, height: 26 }), h('span', { class: 'cm-brand-name', 'aria-hidden': 'true' }, 'Sonus')));
  // Your Library, when it is closed or floats (narrow windows)
  const libBtn = UI.createIconButton(start, { label: t.toggleLibrary, icon: 'library', variant: 'ghost', onClick: () => ctx.ws.toggle('start', { focus: true }) }, ctx.S);
  libBtn.element.classList.add('cm-round', 'cm-lib-toggle');
  const syncLib = () => { libBtn.element.hidden = ctx.ws.mode !== 'narrow' && ctx.ws.layout.start.open; libBtn.element.setAttribute('aria-expanded', String(ctx.ws.layout.start.open)); };
  syncLib(); ctx.on('layout', syncLib);
  bar.append(start);

  // centre: Home and the search pill
  const center = h('div', { class: 'cm-top-center' });
  const home = h('a', { class: 'cm-home-btn', href: '#/', 'aria-label': t.home }, ic('home'));
  const pill = h('div', { class: 'cm-search-pill' });
  center.append(home, pill);
  bar.append(center);
  const { field: search, focus } = mountSearchField(pill, ctx);
  search.input.addEventListener('focus', () => { if (ctx.route.name !== 'search') ctx.go(`/search/${encodeURIComponent(search.value.trim())}`); });
  const browse = h('a', { class: 'cm-browse', href: '#/search/', 'aria-label': t.browse, title: t.browse }, ic('browse'));
  pill.append(h('span', { class: 'cm-pill-sep', 'aria-hidden': 'true' }), browse);
  ctx.on('focus-search', () => { if (!ctx.phone) focus(); });

  // end: connection, settings, panel toggle
  const end = h('div', { class: 'cm-top-end' });
  bar.append(end);
  end.append(connection(ctx).el);

  // settings: a page of its own (#/settings), marked while it is open
  const gear = settingsLink(ctx, 'cm-icon-link');
  end.append(gear);
  const panel = UI.createIconButton(end, { label: t.togglePanel, icon: 'panel-right', variant: 'ghost', onClick: () => ctx.panel.toggle('now') }, ctx.S);
  panel.element.setAttribute('aria-pressed', String(ctx.ws.layout.end.open));
  ctx.on('layout', () => panel.element.setAttribute('aria-pressed', String(ctx.ws.layout.end.open)));

  ctx.on('route', ({ route }) => {
    home.toggleAttribute('aria-current', route.name === 'home');
    if (route.name === 'home') home.setAttribute('aria-current', 'page');
    if (route.name === 'settings') gear.setAttribute('aria-current', 'page'); else gear.removeAttribute('aria-current');
    if (route.name === 'search' ? ctx.phone : document.activeElement !== search.input) search.update({ value: route.name === 'search' ? route.id : '' }); // (typed on the phone's page: the same here)
  });
}
