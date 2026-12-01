// What the admin panels share: paging, the "there are updates" bar, a code field emptied after a refusal, CSV and
// downloads (docs/sonus-admin.md 6).
import { h } from '../../dom.js';

export const PAGE_SIZE = 25;

/**
 * After a refusal the code field is emptied, so a new try takes a new code: an authenticator's code lasts half a
 * minute, and one sent again after that counts as a wrong one (ten an hour and the account takes no code for a while).
 */
export function freshCode(fCode) {
  if (!fCode) return;
  fCode.input.value = ''; // the field leaves a focused input as it is (Enter in the code field keeps the focus there)
  fCode.update({ value: '' });
}

/** Previous / page n of m / next, under a list; nothing when it fits one page. */
export function renderPager(pager, { UI, S, M, total, offset, size = PAGE_SIZE, onPage }) {
  pager.replaceChildren();
  if (total <= size) return;
  const page = Math.floor(offset / size) + 1;
  const pages = Math.max(1, Math.ceil(total / size));
  UI.createButton(pager, { label: M.prevPage, variant: 'secondary', disabled: offset <= 0, onClick: () => onPage(Math.max(0, offset - size)) }, S);
  pager.append(h('span', { class: 'cm-set-status' }, M.pageOf(page, pages)));
  UI.createButton(pager, { label: M.nextPage, variant: 'secondary', disabled: offset + size >= total, onClick: () => onPage(offset + size) }, S);
}

/**
 * The bar a list shows when the server says something in it changed (decided 2026-12-01): the list is not refreshed
 * by itself, which would drop a selection or an open panel. The page's own changes do not show it: it refreshes after
 * them anyway, so the events they cause are let through quietly for a few seconds (`quiet`).
 */
export function updatesBar(container, { UI, S, M, onRefresh }) {
  const box = h('div', { class: 'cm-admin-updates', role: 'status', hidden: '' });
  container.append(box);
  let quietUntil = 0;
  const button = UI.createButton(box, { label: M.updates, icon: 'refresh', variant: 'secondary', onClick: () => { hide(); onRefresh(); } }, S);
  function hide() { box.hidden = true; }
  return {
    notice() {
      if (Date.now() < quietUntil || !box.hidden) return;
      box.hidden = false;
    },
    /** The events of the page's own write that follow are not news; one shown already stays until a load. */
    quiet(ms = 3000) { quietUntil = Date.now() + ms; },
    hide,
    get shown() { return !box.hidden; },
    focus: () => button.focus?.(),
  };
}

/** Every user (the server lists at most 200 at once), by user name; null when the session ran out. */
export async function everyone(admin, guard) {
  const all = [];
  for (let offset = 0; ; offset += 200) {
    const page = await guard(admin.users)({ limit: 200, offset, sort: 'userName', order: 'asc' });
    if (!page) return null;
    all.push(...(page.items ?? []));
    if (!page.items?.length || offset + 200 >= (page.total ?? 0)) return all;
  }
}

/** A local date as YYYY-MM-DD, and with the time as YYYY-MM-DD HH:mm. */
export function localDay(d = new Date()) {
  const two = n => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}`;
}
export function localDateTime(text) {
  if (!text) return '';
  const d = new Date(text);
  if (Number.isNaN(d.getTime())) return '';
  const two = n => String(n).padStart(2, '0');
  return `${localDay(d)} ${two(d.getHours())}:${two(d.getMinutes())}`;
}

/**
 * One CSV field. A value a spreadsheet would read as a formula (=, +, -, @, a tab or a return first: a tag in someone's
 * music can say anything) gets a ' in front, so it stays text.
 */
export function csvField(value) {
  let text = value == null ? '' : String(value);
  if (/^[=+\-@\t\r]/.test(text)) text = `'${text}`;
  // a ; too: where it separates fields (a locale's list separator), a=1;=SUM(…) would start a cell with a formula
  return /[",;\r\n]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;
}

/** Rows as CSV, with a byte order mark so a spreadsheet reads the Chinese in it as UTF-8. */
export function toCsv(rows) {
  return `﻿${rows.map(row => row.map(csvField).join(',')).join('\r\n')}\r\n`;
}

/** Hands the browser a file to save. */
export function download(name, text, type) {
  const url = URL.createObjectURL(new Blob([text], { type }));
  const a = h('a', { href: url, download: name, hidden: '' });
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/** A file name from something a user typed: no path separators or characters Windows refuses. */
export function safeFileName(name, fallback = 'playlist') {
  // and no direction marks (U+200E/F, U+202A–202E, U+2066–2069), which can make a name read as another type of file
  const clean = String(name ?? '').replace(/[\u200e\u200f\u202a-\u202e\u2066-\u2069\u007f]/g, '').replace(/[\\/:*?"<>|\u0000-\u001f]/g, '_').replace(/^[\s.]+|[\s.]+$/g, '').slice(0, 120);
  return clean || fallback;
}

/** The pieces of a row: the head (title, badges, small text) and its buttons. */
export function rowHead({ title, sub, badges = [], meta = [] }) {
  return h('div', { class: 'cm-admin-main' },
    h('div', { class: 'cm-admin-ident' },
      h('strong', { class: 'cm-admin-name' }, title),
      sub ? h('span', { class: 'cm-admin-username' }, sub) : null,
      badges.length ? h('div', { class: 'cm-admin-badges' }, ...badges) : null),
    ...meta.filter(Boolean).map(line => h('p', { class: 'cm-set-status cm-admin-meta' }, line)));
}

export const badge = (text, kind = '') => h('span', { class: `cm-badge${kind ? ` cm-badge-${kind}` : ''}` }, text);
