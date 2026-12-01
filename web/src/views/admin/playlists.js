// Playlists (#/admin/playlists): everyone's playlists, to see where the .m3u ones come from and who owns what
// (decision 1); each changed (name, comment, public, sync, owner), exported as M3U8, or deleted (docs/sonus-admin.md
// 6.3; what a row shows decided 2026-12-01).
import { h, longDuration } from '../../dom.js';
import { scope } from '../common.js';
import { PAGE_SIZE, renderPager, updatesBar, rowHead, badge, download, safeFileName, everyone } from './common.js';

export function playlistsPanel(container, { UI, S, t, admin, guard, alive, hub }) {
  const M = t.admin, L = t.login, bag = scope();
  const state = { q: '', sort: 'name', order: 'asc', offset: 0, total: 0, items: [], open: null, users: null };
  let searchTimer = 0, loadToken = 0;
  bag.add(() => clearTimeout(searchTimer));

  const sec = h('section', { class: 'cm-set cm-admin-playlists', 'aria-label': M.playlists });
  const countEl = h('span', { class: 'cm-set-status cm-admin-count', role: 'status' });
  const toolbar = h('div', { class: 'cm-admin-toolbar' });
  const updatesSlot = h('div');
  const list = h('ul', { class: 'cm-admin-list' });
  const pager = h('div', { class: 'cm-admin-pager' });
  sec.append(h('div', { class: 'cm-admin-head' }, h('h2', { class: 'cm-set-title' }, M.playlists), countEl), toolbar, updatesSlot, list, pager);
  container.append(sec);
  const updates = updatesBar(updatesSlot, { UI, S, M, onRefresh: () => load() });

  const searchWrap = h('div', { class: 'cm-admin-search' });
  const sortWrap = h('div', { class: 'cm-admin-sort' });
  toolbar.append(searchWrap, sortWrap);
  bag.add(UI.createSearchField(searchWrap, {
    label: M.searchPlaylists, hideLabel: true, placeholder: M.searchPlaylists, value: state.q,
    onInput: e => {
      clearTimeout(searchTimer);
      searchTimer = setTimeout(() => { state.q = e.value.trim(); state.offset = 0; load(); }, 220);
    },
  }, S));
  bag.add(UI.createSelect(sortWrap, {
    label: t.sort, value: 'name:asc', presentation: 'popup',
    options: [
      { value: 'name:asc', label: M.sortPlaylistName },
      { value: 'updatedAt:desc', label: M.sortPlaylistUpdated },
      { value: 'ownerName:asc', label: M.sortPlaylistOwner },
      { value: 'songCount:desc', label: M.sortPlaylistSongs },
    ],
    onChange: e => {
      const [sort, order] = String(e.value || 'name:asc').split(':');
      Object.assign(state, { sort, order: order || 'asc', offset: 0 });
      load();
    },
  }, S));

  async function load() {
    const seq = ++loadToken;
    list.setAttribute('aria-busy', 'true');
    let res;
    try {
      res = await guard(admin.playlists)({ limit: PAGE_SIZE, offset: state.offset, sort: state.sort, order: state.order, q: state.q });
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
    countEl.textContent = M.playlistTotal(state.total);
    renderList();
    renderPager(pager, { UI, S, M, total: state.total, offset: state.offset, onPage: offset => { state.offset = offset; load(); } });
  }

  /** The users a playlist can be given to, asked for once. */
  async function users() {
    if (state.users) return state.users;
    state.users = (await everyone(admin, guard)) ?? [];
    return state.users;
  }

  /** Draws the rows; `focus` (after they are in the page) puts the focus where the change left it. */
  function renderList(focus) {
    if (!state.items.length) {
      list.replaceChildren(h('li', { class: 'cm-set-status cm-admin-empty' }, state.q ? M.noPlaylistsMatch : M.noPlaylists));
      return;
    }
    list.replaceChildren(...state.items.map(renderRow));
    focus?.();
  }
  const buttonOf = (id, mode) => () => list.querySelector(`li[data-id="${CSS.escape(id)}"] button[data-mode="${mode}"]`)?.focus();

  function renderRow(p) {
    // as decided 2026-12-01: name, owner, song count, duration, public, sync, updated; the file path in the panel
    const head = rowHead({
      title: p.name || '—',
      badges: [
        p.public ? badge(M.badgePublic, 'accent') : null,
        p.sync ? badge(M.badgeSync, 'good') : null,
        p.isSmart ? badge(M.badgeSmart) : null,
      ].filter(Boolean),
      meta: [[
        `${M.owner} ${p.ownerName || '—'}`,
        M.songCount(p.songCount ?? 0),
        longDuration(p.duration ?? 0, t),
        p.updatedAt ? M.updatedAt(S.format.relative(Date.parse(p.updatedAt))) : null,
      ].filter(Boolean).join(' · ')],
    });
    const btns = h('div', { class: 'cm-admin-row-actions' });
    const isOpen = mode => state.open?.id === p.id && state.open?.mode === mode;
    const toggle = mode => {
      const closing = isOpen(mode);
      state.open = closing ? null : { id: p.id, mode };
      // closed: back to its button; opened: the panel takes the focus
      renderList(closing ? buttonOf(p.id, mode) : null);
    };
    const bEdit = UI.createButton(btns, { label: M.edit, variant: isOpen('edit') ? 'primary' : 'secondary', onClick: () => toggle('edit') }, S);
    bEdit.element.setAttribute('aria-label', M.editX(p.name));
    bEdit.element.setAttribute('aria-expanded', String(isOpen('edit')));
    bEdit.element.dataset.mode = 'edit';
    const bExport = UI.createButton(btns, { label: M.exportM3u, icon: 'download', variant: 'secondary', onClick: () => exportOne(p, bExport) }, S);
    const exportName = `${M.exportM3u} · ${p.name}`;
    bExport.element.setAttribute('aria-label', exportName);
    bExport.element.dataset.name = exportName;
    const bDel = UI.createButton(btns, { label: M.delete, variant: isOpen('delete') ? 'primary' : 'danger', onClick: () => toggle('delete') }, S);
    bDel.element.setAttribute('aria-label', M.deleteX(p.name));
    bDel.element.setAttribute('aria-expanded', String(isOpen('delete')));
    bDel.element.dataset.mode = 'delete';
    const li = h('li', { class: 'cm-admin-row', 'data-id': p.id }, h('div', { class: 'cm-admin-row-top' }, head, btns));
    if (state.open?.id === p.id) {
      const drawer = h('div', { class: 'cm-admin-drawer' });
      li.append(drawer);
      if (state.open.mode === 'edit') mountEdit(drawer, p);
      else mountDelete(drawer, p);
    }
    return li;
  }

  function mountEdit(drawer, p) {
    if (p.path) drawer.append(h('dl', { class: 'cm-facts' }, h('div', { 'data-wide': '' }, h('dt', {}, M.filePath), h('dd', { dir: 'ltr' }, p.path))));
    const form = h('form', { class: 'cm-login-form cm-admin-form', novalidate: '' });
    drawer.append(form);
    const fName = UI.createTextField(form, { label: t.name, value: p.name, name: 'playlist-name', autocomplete: 'off', maxLength: 255 }, S);
    // several lines, as a comment can have (a one-line field would join them on any save)
    const fComment = UI.createTextArea(form, { label: M.comment, value: p.comment ?? '', name: 'playlist-comment', rows: 2, maxLength: 4096 }, S);
    let isPublic = !!p.public, sync = !!p.sync;
    UI.createSwitch(form, { label: M.publicPlaylist, checked: isPublic, onChange: e => { isPublic = e.checked; } }, S);
    // only a playlist that comes from a file can follow it
    if (p.path) UI.createSwitch(form, { label: M.syncPlaylist, checked: sync, onChange: e => { sync = e.checked; } }, S);
    const ownerWrap = h('div');
    form.append(ownerWrap);
    let ownerId = p.ownerId;
    users().then(list => {
      if (!form.isConnected) return;
      const options = list.map(u => ({ value: u.id, label: u.name && u.name !== u.userName ? `${u.name} (@${u.userName})` : u.userName }));
      if (!options.some(o => o.value === p.ownerId)) options.unshift({ value: p.ownerId, label: p.ownerName || p.ownerId });
      UI.createSelect(ownerWrap, { label: M.owner, value: p.ownerId, options, presentation: 'popup', onChange: e => { ownerId = e.value; } }, S);
    }).catch(() => {});
    const alert = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' });
    const btns = h('div', { class: 'cm-login-actions' });
    form.append(alert, btns);
    const save = UI.createButton(btns, { label: M.save, variant: 'primary', type: 'submit' }, S);
    UI.createButton(btns, { label: L.cancel, variant: 'ghost', onClick: () => { state.open = null; renderList(buttonOf(p.id, 'edit')); } }, S);
    form.addEventListener('submit', async e => {
      e.preventDefault();
      alert.hidden = true;
      // a name is kept as it was typed (the server stores it as sent), but not an empty one
      const name = fName.value;
      if (!name.trim()) { alert.textContent = M.nameRequired; alert.hidden = false; fName.input.focus(); return; }
      // only what changed
      const patch = {};
      if (name !== p.name) patch.name = name;
      if (fComment.value !== (p.comment ?? '')) patch.comment = fComment.value;
      if (isPublic !== !!p.public) patch.public = isPublic;
      if (p.path && sync !== !!p.sync) patch.sync = sync;
      if (ownerId && ownerId !== p.ownerId) patch.ownerId = ownerId;
      if (!Object.keys(patch).length) { state.open = null; renderList(buttonOf(p.id, 'edit')); return; }
      save.update({ busy: true });
      updates.quiet();
      try {
        const updated = await guard(admin.updatePlaylist)(p.id, patch);
        if (!updated || !alive()) return;
        state.open = null;
        UI.toast({ kind: 'ok', message: M.playlistSaved(updated.name) }, S);
        await load();
        buttonOf(p.id, 'edit')();
      } catch (err) {
        if (!form.isConnected) return;
        alert.textContent = err.message;
        alert.hidden = false;
        save.update({ busy: false });
      }
    });
    queueMicrotask(() => fName.input.focus()); // once the panel is in the page
  }

  function mountDelete(drawer, p) {
    const alert = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' });
    const btns = h('div', { class: 'cm-login-actions' });
    drawer.append(
      h('p', { class: 'cm-set-intro cm-admin-confirm' }, M.deletePlaylistConfirm(p.name)),
      // one that comes from a file comes back with the next full scan while the file is there (decided 2026-12-01)
      p.path ? h('p', { class: 'cm-set-intro cm-admin-confirm' }, M.deletePlaylistFromFile(p.path)) : null,
      alert, btns);
    const submit = UI.createButton(btns, { label: M.delete, variant: 'danger', onClick: async () => {
      alert.hidden = true;
      submit.update({ busy: true });
      updates.quiet();
      try {
        // undefined: the session ran out, and the password is asked again; nothing was deleted
        if ((await guard(admin.deletePlaylist)(p.id)) === undefined || !alive()) return;
        state.open = null;
        UI.toast({ kind: 'ok', message: M.playlistDeleted(p.name) }, S);
        if (state.items.length === 1 && state.offset > 0) state.offset = Math.max(0, state.offset - PAGE_SIZE);
        await load();
      } catch (err) {
        if (!drawer.isConnected) return;
        alert.textContent = err.message;
        alert.hidden = false;
        submit.update({ busy: false });
      }
    } }, S);
    UI.createButton(btns, { label: L.cancel, variant: 'ghost', onClick: () => { state.open = null; renderList(buttonOf(p.id, 'delete')); } }, S);
    queueMicrotask(() => submit.element.focus()); // once the panel is in the page
  }

  async function exportOne(p, button) {
    // the kit drops a text button's own name when it is updated: it is put back each time
    const named = () => button.element.setAttribute('aria-label', button.element.dataset.name);
    button.update({ busy: true });
    named();
    try {
      const text = await guard(admin.exportPlaylist)(p.id);
      if (text != null && alive()) download(`${safeFileName(p.name, M.playlists)}.m3u8`, text, 'audio/x-mpegurl;charset=utf-8');
    } catch (err) {
      if (alive()) UI.toast({ kind: 'fail', message: err.message }, S);
    }
    if (button.element.isConnected) { button.update({ busy: false }); named(); }
  }

  bag.add(hub.on((name, data) => {
    if (name === 'resync' || (name === 'resourceChanged' && data?.resource === 'playlists')) updates.notice();
  }));

  load();
  return { destroy: () => bag.destroy() };
}
