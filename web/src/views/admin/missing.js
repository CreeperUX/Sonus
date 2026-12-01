// Missing files (#/admin/missing): what a scan no longer found, searchable and in pages; deleted one at a time, the
// ones ticked on this page, or all of them; exported as CSV (docs/sonus-admin.md 6.3, decided 2026-12-01).
//
// Every delete takes the admin's own code (decision 5, 2026-12-01), and none is possible while a scan runs: the
// buttons are off then, with the reason beside them (the server refuses with 409 anyway).
import { h } from '../../dom.js';
import { scope } from '../common.js';
import { codeField } from '../twostep.js';
import { PAGE_SIZE, freshCode, renderPager, updatesBar, rowHead, toCsv, download, localDay, localDateTime } from './common.js';

/** The most the server lists at once (`MAX_LIMIT`): the export reads the whole list in pages of this. */
const EXPORT_PAGE = 200;

export function missingPanel(container, { UI, S, t, admin, me, guard, alive, hub }) {
  const M = t.admin, L = t.login, bag = scope();
  const state = { q: '', sort: 'path', order: 'asc', offset: 0, total: 0, items: [], selected: new Set(), open: null, bulk: null };
  let searchTimer = 0, loadToken = 0;
  bag.add(() => clearTimeout(searchTimer));
  const scanning = () => !!hub.scan?.scanning;

  const sec = h('section', { class: 'cm-set cm-admin-missing', 'aria-label': M.missing });
  const countEl = h('span', { class: 'cm-set-status cm-admin-count', role: 'status' });
  const header = h('div', { class: 'cm-admin-head' }, h('h2', { class: 'cm-set-title' }, M.missing), countEl);
  const toolbar = h('div', { class: 'cm-admin-toolbar' });
  const updatesSlot = h('div');
  const selectRow = h('div', { class: 'cm-admin-selectrow' });
  const scanNote = h('p', { class: 'cm-set-status cm-admin-scannote', role: 'status' });
  const bulkBox = h('div', { class: 'cm-admin-editor', hidden: '' });
  const list = h('ul', { class: 'cm-admin-list' });
  const pager = h('div', { class: 'cm-admin-pager' });
  sec.append(header, toolbar, updatesSlot, selectRow, scanNote, bulkBox, list, pager);
  container.append(sec);
  const updates = updatesBar(updatesSlot, { UI, S, M, onRefresh: () => load() });

  // ------------------------------------------------ toolbar: search, sort, export, delete all
  const searchWrap = h('div', { class: 'cm-admin-search' });
  const sortWrap = h('div', { class: 'cm-admin-sort' });
  const actionsWrap = h('div', { class: 'cm-admin-actions' });
  toolbar.append(searchWrap, sortWrap, actionsWrap);
  bag.add(UI.createSearchField(searchWrap, {
    label: M.searchMissing, hideLabel: true, placeholder: M.searchMissing, value: state.q,
    onInput: e => {
      clearTimeout(searchTimer);
      searchTimer = setTimeout(() => { state.q = e.value.trim(); state.offset = 0; load(); }, 220);
    },
  }, S));
  bag.add(UI.createSelect(sortWrap, {
    label: t.sort, value: `${state.sort}:${state.order}`, presentation: 'popup',
    options: [
      { value: 'path:asc', label: M.sortPath },
      { value: 'updatedAt:desc', label: M.sortUpdated },
      { value: 'size:desc', label: M.sortSize },
    ],
    onChange: e => {
      const [sort, order] = String(e.value || 'path:asc').split(':');
      Object.assign(state, { sort, order: order || 'asc', offset: 0 });
      load();
    },
  }, S));
  const exportBtn = UI.createButton(actionsWrap, { label: M.exportCsv, icon: 'download', variant: 'secondary', onClick: () => exportAll() }, S);
  const allBtn = UI.createButton(actionsWrap, { label: M.deleteAll, icon: 'trash', variant: 'danger', onClick: () => openBulk('all') }, S);

  // ------------------------------------------------ ticking this page's files (decided: the page only)
  const pageBox = UI.createCheckbox(selectRow, { label: M.selectPage, onChange: e => {
    state.selected = e.checked ? new Set(state.items.map(x => x.id)) : new Set();
    if (state.bulk === 'selected') closeBulk();
    renderList();
  } }, S);
  const selectedBtn = UI.createButton(selectRow, { label: M.deleteSelected(0), variant: 'danger', onClick: () => openBulk('selected') }, S);

  function drawControls() {
    const busy = scanning();
    const n = state.selected.size;
    pageBox.update({ checked: n > 0 && n === state.items.length, indeterminate: n > 0 && n < state.items.length, disabled: !state.items.length });
    selectedBtn.update({ label: M.deleteSelected(n), disabled: busy || n === 0 });
    allBtn.update({ disabled: busy || state.total === 0 });
    exportBtn.update({ disabled: state.total === 0 && !state.q });
    scanNote.textContent = busy ? M.scanBlocksDelete : '';
    scanNote.hidden = !busy;
    selectRow.hidden = !state.items.length;
  }

  // ------------------------------------------------ list & pagination
  async function load() {
    const seq = ++loadToken;
    list.setAttribute('aria-busy', 'true');
    let res;
    try {
      res = await guard(admin.missing)({ limit: PAGE_SIZE, offset: state.offset, sort: state.sort, order: state.order, q: state.q });
    } catch (err) {
      if (seq !== loadToken || !alive()) return;
      list.removeAttribute('aria-busy');
      list.replaceChildren(h('li', { class: 'cm-login-error', role: 'alert' }, err.message));
      pager.replaceChildren();
      return;
    }
    if (!res || seq !== loadToken || !alive()) return;
    list.removeAttribute('aria-busy');
    updates.hide();
    state.items = res.items ?? [];
    state.total = res.total ?? state.items.length;
    // the page changed: what was ticked on it goes (decided 2026-12-01), and an open delete counted the list before
    state.selected = new Set();
    state.open = null;
    closeBulk();
    countEl.textContent = M.missingCount(state.total);
    renderList();
    renderPager(pager, { UI, S, M, total: state.total, offset: state.offset, onPage: offset => { state.offset = offset; load(); } });
  }

  const label = x => x.title || x.path.split(/[\\/]/).pop() || x.path;

  function renderList() {
    drawControls();
    if (!state.items.length) {
      list.replaceChildren(h('li', { class: 'cm-set-status cm-admin-empty' }, state.q ? M.noMissingMatch : M.noMissing));
      return;
    }
    list.replaceChildren(...state.items.map(renderRow));
  }

  function renderRow(x) {
    const li = h('li', { class: 'cm-admin-row cm-admin-row-check' });
    const tick = h('div', { class: 'cm-admin-tick' });
    UI.createCheckbox(tick, { checked: state.selected.has(x.id), ariaLabel: M.selectX(label(x)), onChange: e => {
      if (e.checked) state.selected.add(x.id); else state.selected.delete(x.id);
      if (state.bulk === 'selected') closeBulk(); // its count is no longer what is ticked
      drawControls();
    } }, S);
    // as decided 2026-12-01: path, title, artist, album, size, last updated
    const head = rowHead({
      title: label(x),
      meta: [
        h('span', { dir: 'ltr', class: 'cm-admin-path' }, x.path),
        [x.artist, x.album, S.format.bytes(x.size ?? 0), x.updatedAt ? `${M.updated} ${S.format.relative(Date.parse(x.updatedAt))}` : null].filter(Boolean).join(' · '),
      ],
    });
    const btns = h('div', { class: 'cm-admin-row-actions' });
    const open = state.open === x.id;
    const del = UI.createButton(btns, { label: M.delete, variant: open ? 'primary' : 'danger', disabled: scanning(), onClick: () => { state.open = open ? null : x.id; renderList(); } }, S);
    del.element.setAttribute('aria-label', M.deleteX(label(x)));
    li.append(h('div', { class: 'cm-admin-row-top' }, tick, head, btns));
    if (open) {
      const drawer = h('div', { class: 'cm-admin-drawer' });
      li.append(drawer);
      confirmForm(drawer, {
        message: M.deleteMissingOne(label(x)),
        run: code => guard(admin.deleteMissing)(x.id, code).then(() => ({ deleted: 1 })),
        onCancel: () => { state.open = null; renderList(); },
      });
    }
    return li;
  }

  /**
   * The confirmation and the admin's code in one panel, as for deleting a user. `run(code)` resolves to the server's
   * answer ({ deleted }), or undefined when the session ran out (the gate takes over).
   */
  function confirmForm(box, { message, run, onCancel }) {
    const form = h('form', { class: 'cm-login-form cm-admin-form', novalidate: '' });
    box.append(h('p', { class: 'cm-set-intro cm-admin-confirm' }, message), form);
    const fCode = me.twoFactorEnabled ? codeField(form, { UI, S, label: L.code, description: M.codePrompt }) : null;
    const alert = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' });
    const btns = h('div', { class: 'cm-login-actions' });
    form.append(alert, btns);
    const submit = UI.createButton(btns, { label: M.delete, variant: 'danger', type: 'submit', disabled: scanning() }, S);
    UI.createButton(btns, { label: L.cancel, variant: 'ghost', onClick: onCancel }, S);
    form.addEventListener('submit', async e => {
      e.preventDefault();
      alert.hidden = true;
      if (scanning()) { alert.textContent = M.scanBlocksDelete; alert.hidden = false; return; }
      submit.update({ busy: true });
      updates.quiet(5000);
      try {
        const res = await run(fCode?.value.trim() || undefined);
        if (!res || !alive()) return;
        UI.toast({ kind: 'ok', message: M.missingDeleted(res.deleted ?? 0) }, S);
        closeBulk();
        if (state.items.length <= (res.deleted ?? 0) && state.offset > 0) state.offset = Math.max(0, state.offset - PAGE_SIZE);
        await load();
      } catch (err) {
        if (!form.isConnected) return;
        alert.textContent = err.code === 'scan_in_progress' ? M.scanBlocksDelete : err.message;
        alert.hidden = false;
        submit.update({ busy: false });
        freshCode(fCode);
        fCode?.input.focus();
      }
    });
    (fCode?.input ?? submit.element).focus();
  }

  // ------------------------------------------------ deleting the ticked ones, or all
  function openBulk(kind) {
    state.open = null;
    state.bulk = kind;
    renderList();
    bulkBox.hidden = false;
    bulkBox.replaceChildren();
    const ids = [...state.selected];
    confirmForm(bulkBox, kind === 'all'
      ? { message: M.deleteMissingAll(state.total), run: code => guard(admin.deleteMissingMany)({ all: true, code }), onCancel: closeBulk }
      : { message: M.deleteMissingSelected(ids.length), run: code => guard(admin.deleteMissingMany)({ ids, code }), onCancel: closeBulk });
  }
  function closeBulk() {
    state.bulk = null;
    bulkBox.hidden = true;
    bulkBox.replaceChildren();
  }

  // ------------------------------------------------ CSV: every missing file, not only this search (decided)
  async function exportAll() {
    exportBtn.update({ busy: true, label: M.exporting });
    try {
      const rows = [[M.path, M.songTitle, M.artist, M.album, M.size, M.updated, M.duration, M.format]];
      for (let offset = 0; ; offset += EXPORT_PAGE) {
        const page = await guard(admin.missing)({ limit: EXPORT_PAGE, offset, sort: 'path', order: 'asc' });
        if (!page || !alive()) return;
        for (const x of page.items ?? []) {
          rows.push([x.path, x.title, x.artist, x.album, S.format.bytes(x.size ?? 0), localDateTime(x.updatedAt), S.format.duration(x.duration ?? 0), x.suffix]);
        }
        if (!page.items?.length || offset + EXPORT_PAGE >= (page.total ?? 0)) break;
      }
      download(M.csvName(localDay()), toCsv(rows), 'text/csv;charset=utf-8');
      UI.toast({ kind: 'ok', message: M.exported(rows.length - 1) }, S);
    } catch (err) {
      if (alive()) UI.toast({ kind: 'fail', message: err.message }, S);
    }
    if (alive()) exportBtn.update({ busy: false, label: M.exportCsv });
  }

  // ------------------------------------------------ what the server says
  bag.add(hub.on((name, data) => {
    if (name === 'resync' || (name === 'resourceChanged' && data?.resource === 'missing') || name === 'libraryUpdated') updates.notice();
  }));
  let wasScanning = scanning();
  bag.add(hub.onScan(s => {
    drawControls();
    // the open panels' delete buttons follow the scan too
    for (const b of sec.querySelectorAll('.cm-admin-drawer button[type="submit"], .cm-admin-editor button[type="submit"]')) b.disabled = !!s.scanning;
    for (const b of list.querySelectorAll('.cm-admin-row-actions button')) b.disabled = !!s.scanning;
    // a scan that ended may have found files again, or lost more
    if (wasScanning && !s.scanning) updates.notice();
    wasScanning = !!s.scanning;
  }));

  drawControls();
  load();
  return { destroy: () => bag.destroy() };
}
