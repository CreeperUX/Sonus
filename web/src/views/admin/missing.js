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
  // `all`: every missing file, whatever is searched for (what "delete all" deletes, and what it says)
  const state = { q: '', sort: 'path', order: 'asc', offset: 0, total: 0, all: 0, items: [], selected: new Set(), open: null, bulk: null };
  let searchTimer = 0, loadToken = 0;
  bag.add(() => clearTimeout(searchTimer));
  const scanning = () => !!hub.scan?.scanning;
  /** The rows' tick boxes, by file, to follow "select this page" without drawing the rows again. */
  const boxes = new Map();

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
    for (const [id, box] of boxes) box.update({ checked: state.selected.has(id) });
    if (state.bulk === 'selected') closeBulk(); // its count is no longer what is ticked
    drawControls();
  } }, S);
  const selectedBtn = UI.createButton(selectRow, { label: M.deleteSelected(0), variant: 'danger', onClick: () => openBulk('selected') }, S);

  function drawControls() {
    const busy = scanning();
    const n = state.selected.size;
    pageBox.update({ checked: n > 0 && n === state.items.length, indeterminate: n > 0 && n < state.items.length, disabled: !state.items.length });
    selectedBtn.update({ label: M.deleteSelected(n), disabled: busy || n === 0 });
    allBtn.update({ disabled: busy || state.all === 0 });
    exportBtn.update({ disabled: state.all === 0 });
    scanNote.textContent = busy ? M.scanBlocksDelete : '';
    scanNote.hidden = !busy;
    selectRow.hidden = !state.items.length;
    // the open panels' delete buttons follow the scan too (their handlers look again before they send)
    for (const b of sec.querySelectorAll('.cm-admin-drawer button[type="submit"], .cm-admin-editor button[type="submit"], .cm-admin-row-actions button')) b.disabled = busy;
  }

  // ------------------------------------------------ list & pagination
  async function load() {
    const seq = ++loadToken;
    list.setAttribute('aria-busy', 'true');
    let res, everything;
    try {
      [res, everything] = await Promise.all([
        guard(admin.missing)({ limit: PAGE_SIZE, offset: state.offset, sort: state.sort, order: state.order, q: state.q }),
        // a search narrows the list; "delete all" counts every missing file
        state.q ? guard(admin.missing)({ limit: 1 }) : null,
      ]);
    } catch (err) {
      if (seq !== loadToken || !alive()) return;
      list.removeAttribute('aria-busy');
      list.replaceChildren(h('li', { class: 'cm-login-error', role: 'alert' }, err.message));
      pager.replaceChildren();
      return;
    }
    if (!res || seq !== loadToken || !alive()) return;
    // a page past the end (the list shrank: deleted here or elsewhere): the last one there is
    if (!res.items?.length && res.total > 0 && state.offset > 0) {
      state.offset = Math.floor((res.total - 1) / PAGE_SIZE) * PAGE_SIZE;
      return load();
    }
    list.removeAttribute('aria-busy');
    updates.hide();
    state.items = res.items ?? [];
    state.total = res.total ?? state.items.length;
    state.all = state.q ? everything?.total ?? state.total : state.total;
    // the page changed: what was ticked on it goes (decided 2026-12-01), and an open delete counted the list before
    state.selected = new Set();
    state.open = null;
    closeBulk();
    countEl.textContent = M.missingCount(state.total);
    renderList();
    renderPager(pager, { UI, S, M, total: state.total, offset: state.offset, onPage: offset => { state.offset = offset; load(); } });
  }

  const label = x => x.title || x.path.split(/[\\/]/).pop() || x.path;

  /** Draws the rows; `focus` (after they are in the page) puts the focus where the change left it. */
  function renderList(focus) {
    boxes.clear();
    if (!state.items.length) {
      list.replaceChildren(h('li', { class: 'cm-set-status cm-admin-empty' }, state.q ? M.noMissingMatch : M.noMissing));
    } else {
      list.replaceChildren(...state.items.map(renderRow));
    }
    drawControls();
    focus?.();
  }

  function renderRow(x) {
    const li = h('li', { class: 'cm-admin-row cm-admin-row-check', 'data-id': x.id });
    const tick = h('div', { class: 'cm-admin-tick' });
    boxes.set(x.id, UI.createCheckbox(tick, { checked: state.selected.has(x.id), ariaLabel: M.selectX(label(x)), onChange: e => {
      if (e.checked) state.selected.add(x.id); else state.selected.delete(x.id);
      if (state.bulk === 'selected') closeBulk(); // its count is no longer what is ticked
      drawControls();
    } }, S));
    // as decided 2026-12-01: path, title, artist, album, size, last updated (one line of small text under the title)
    const head = rowHead({
      title: label(x),
      meta: [[
        h('span', { dir: 'ltr', class: 'cm-admin-path' }, x.path),
        ...[x.artist, x.album, S.format.bytes(x.size ?? 0), x.updatedAt ? `${M.updated} ${S.format.relative(Date.parse(x.updatedAt))}` : null].filter(Boolean).flatMap(part => [' · ', part]),
      ]],
    });
    const btns = h('div', { class: 'cm-admin-row-actions' });
    const open = state.open === x.id;
    const del = UI.createButton(btns, { label: M.delete, variant: open ? 'primary' : 'danger', disabled: scanning(), onClick: () => {
      state.open = open ? null : x.id;
      if (!open) closeBulk(); // one delete panel at a time
      // closed: back to its button; opened: the panel takes the focus (confirmForm)
      renderList(open ? () => list.querySelector(`li[data-id="${CSS.escape(x.id)}"] .cm-admin-row-actions button`)?.focus() : null);
    } }, S);
    del.element.setAttribute('aria-label', M.deleteX(label(x)));
    del.element.setAttribute('aria-expanded', String(open));
    li.append(h('div', { class: 'cm-admin-row-top' }, tick, head, btns));
    if (open) {
      const drawer = h('div', { class: 'cm-admin-drawer' });
      li.append(drawer);
      confirmForm(drawer, {
        message: M.deleteMissingOne(label(x)),
        // the guard answers undefined when the session ran out (the password is asked again): nothing was deleted
        run: code => guard(admin.deleteMissing)(x.id, code).then(r => (r === undefined ? undefined : { deleted: 1 })),
        onCancel: () => { state.open = null; renderList(() => list.querySelector(`li[data-id="${CSS.escape(x.id)}"] .cm-admin-row-actions button`)?.focus()); },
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
    const codeSlot = h('div');
    form.append(codeSlot);
    // asked for when the admin has two-step verification; and if the server asks for one anyway (turned on elsewhere)
    let fCode = me.twoFactorEnabled ? codeField(codeSlot, { UI, S, label: L.code, description: M.codePrompt }) : null;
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
        await load();
      } catch (err) {
        if (!form.isConnected) return;
        if (err.code === 'code_required' && !fCode) fCode = codeField(codeSlot, { UI, S, label: L.code, description: M.codePrompt });
        alert.textContent = err.code === 'scan_in_progress' ? M.scanBlocksDelete : err.message;
        alert.hidden = false;
        submit.update({ busy: false });
        freshCode(fCode);
        fCode?.input.focus();
      }
    });
    // the panel is put in the page after this returns: the focus goes to it then
    queueMicrotask(() => (fCode?.input ?? submit.element).focus());
  }

  // ------------------------------------------------ deleting the ticked ones, or all
  async function openBulk(kind) {
    state.open = null;
    state.bulk = kind;
    renderList();
    bulkBox.hidden = false;
    bulkBox.replaceChildren(h('p', { class: 'cm-set-status', role: 'status' }, M.loading));
    const ids = [...state.selected];
    if (kind === 'all') {
      // what "all" is now, not at the last load
      let now;
      try { now = await guard(admin.missing)({ limit: 1 }); } catch (err) {
        if (state.bulk !== kind) return;
        const btns = h('div', { class: 'cm-login-actions' });
        bulkBox.replaceChildren(h('p', { class: 'cm-login-error', role: 'alert' }, err.message), btns);
        UI.createButton(btns, { label: L.cancel, variant: 'ghost', onClick: () => { closeBulk(); allBtn.focus?.(); } }, S);
        return;
      }
      if (!now || state.bulk !== kind || !alive()) return;
      state.all = now.total ?? state.all;
      drawControls();
      if (!state.all) { closeBulk(); return; }
    }
    bulkBox.replaceChildren();
    const back = kind === 'all' ? allBtn : selectedBtn;
    confirmForm(bulkBox, kind === 'all'
      ? { message: M.deleteMissingAll(state.all), run: code => guard(admin.deleteMissingMany)({ all: true, code }), onCancel: () => { closeBulk(); back.focus?.(); } }
      : { message: M.deleteMissingSelected(ids.length), run: code => guard(admin.deleteMissingMany)({ ids, code }), onCancel: () => { closeBulk(); back.focus?.(); } });
  }
  function closeBulk() {
    state.bulk = null;
    bulkBox.hidden = true;
    bulkBox.replaceChildren();
  }

  // ------------------------------------------------ CSV: every missing file, not only this search (decided)
  // (one read per 200 files, not paced: past about 48,000 files the server's 240 reads a minute would stop it with a 429;
  // far beyond this library's size)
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
    // a scan that ended may have found files again, or lost more
    if (wasScanning && !s.scanning) updates.notice();
    wasScanning = !!s.scanning;
  }));

  drawControls();
  load();
  return { destroy: () => bag.destroy() };
}
