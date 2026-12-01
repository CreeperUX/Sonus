// Players (#/admin/players, and "My players" on #/account): the devices that have connected, the last active first
// (decided 2026-12-01). A player's name is the device's own, sent again with its next request, so it is not changed
// here (decision 1); its transcoding is only shown, with a button that clears an old limit (decision 4).
import { h } from '../../dom.js';
import { scope } from '../common.js';
import { PAGE_SIZE, renderPager, updatesBar, rowHead } from './common.js';

/** Whether a player still has a transcoding limit set the old way (Navidrome's per-player transcoding). */
const limited = p => !!p.transcodingId || (p.maxBitRate ?? 0) > 0;

/**
 * The list itself, for an admin (everyone's, by user) or for one's own (`own`: no user column, no filter).
 * @returns {{ destroy(): void, reload(): Promise<void> }}
 */
export function playersList(container, { UI, S, t, admin, guard, alive, hub = null, own = false, userId = '' }) {
  const M = t.admin, L = t.login, bag = scope();
  const state = { q: '', userId: own ? userId : '', sort: 'lastSeen', order: 'desc', offset: 0, total: 0, items: [], open: null };
  let searchTimer = 0, loadToken = 0;
  bag.add(() => clearTimeout(searchTimer));

  const countEl = h('span', { class: 'cm-set-status cm-admin-count', role: 'status' });
  const toolbar = h('div', { class: 'cm-admin-toolbar' });
  const updatesSlot = h('div');
  const list = h('ul', { class: 'cm-admin-list' });
  const pager = h('div', { class: 'cm-admin-pager' });
  container.append(...(own ? [] : [h('div', { class: 'cm-admin-head' }, h('h2', { class: 'cm-set-title' }, M.players), countEl), toolbar]), updatesSlot, list, pager);
  const updates = hub ? updatesBar(updatesSlot, { UI, S, M, onRefresh: () => load() }) : null;

  if (!own) {
    const searchWrap = h('div', { class: 'cm-admin-search' });
    const userWrap = h('div', { class: 'cm-admin-sort' });
    const sortWrap = h('div', { class: 'cm-admin-sort' });
    toolbar.append(searchWrap, userWrap, sortWrap);
    bag.add(UI.createSearchField(searchWrap, {
      label: M.searchPlayers, hideLabel: true, placeholder: M.searchPlayers, value: state.q,
      onInput: e => {
        clearTimeout(searchTimer);
        searchTimer = setTimeout(() => { state.q = e.value.trim(); state.offset = 0; load(); }, 220);
      },
    }, S));
    const userSelect = bag.add(UI.createSelect(userWrap, {
      label: M.byUser, value: 'all', presentation: 'popup', options: [{ value: 'all', label: M.allUsers }],
      onChange: e => { state.userId = e.value && e.value !== 'all' ? e.value : ''; state.offset = 0; load(); },
    }, S));
    guard(admin.users)({ limit: 200, sort: 'userName', order: 'asc' }).then(res => {
      if (!res || !alive()) return;
      userSelect.update({ options: [{ value: 'all', label: M.allUsers }, ...(res.items ?? []).map(u => ({ value: u.id, label: u.name && u.name !== u.userName ? `${u.name} (@${u.userName})` : u.userName }))] });
    }).catch(() => {});
    bag.add(UI.createSelect(sortWrap, {
      label: t.sort, value: 'lastSeen:desc', presentation: 'popup',
      options: [
        { value: 'lastSeen:desc', label: M.sortLastSeen },
        { value: 'name:asc', label: M.sortPlayerName },
        { value: 'userName:asc', label: M.sortPlayerUser },
      ],
      onChange: e => {
        const [sort, order] = String(e.value || 'lastSeen:desc').split(':');
        Object.assign(state, { sort, order: order || 'asc', offset: 0 });
        load();
      },
    }, S));
  }

  async function load() {
    const seq = ++loadToken;
    list.setAttribute('aria-busy', 'true');
    let res;
    try {
      res = await guard(admin.players)({ limit: PAGE_SIZE, offset: state.offset, sort: state.sort, order: state.order, q: state.q, userId: state.userId });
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
    updates?.hide();
    state.items = res.items ?? [];
    state.total = res.total ?? state.items.length;
    countEl.textContent = M.playerTotal(state.total);
    renderList();
    renderPager(pager, { UI, S, M, total: state.total, offset: state.offset, onPage: offset => { state.offset = offset; load(); } });
  }

  const transcoding = p => {
    if (p.transcodingId) return M.transcodingAs(p.transcodingName || p.transcodingFormat || p.transcodingId, p.maxBitRate || 0);
    if ((p.maxBitRate ?? 0) > 0) return M.maxBitRate(p.maxBitRate);
    return M.noTranscoding;
  };

  /** Draws the rows; `focus` (after they are in the page) puts the focus where the change left it. */
  function renderList(focus) {
    if (!state.items.length) {
      list.replaceChildren(h('li', { class: 'cm-set-status cm-admin-empty' }, state.q || state.userId && !own ? M.noPlayersMatch : M.noPlayers));
      return;
    }
    list.replaceChildren(...state.items.map(renderRow));
    focus?.();
  }
  const buttonOf = (id, mode) => () => list.querySelector(`li[data-id="${CSS.escape(id)}"] button[data-mode="${mode}"]`)?.focus();

  function renderRow(p) {
    const name = p.name || p.client || p.id;
    // as decided 2026-12-01: name, user, client, last active, transcoding (own: without the user)
    const head = rowHead({
      title: name,
      sub: own ? null : `@${p.userName}`,
      meta: [[p.client, `${M.lastActive} ${p.lastSeen ? S.format.relative(Date.parse(p.lastSeen)) : t.never}`, M.transcodingLine(transcoding(p))].filter(Boolean).join(' · ')],
    });
    const btns = h('div', { class: 'cm-admin-row-actions' });
    const isOpen = mode => state.open?.id === p.id && state.open?.mode === mode;
    const toggle = mode => {
      const closing = isOpen(mode);
      state.open = closing ? null : { id: p.id, mode };
      // closed: back to its button; opened: the panel takes the focus
      renderList(closing ? buttonOf(p.id, mode) : null);
    };
    const bDetails = UI.createButton(btns, { label: M.details, variant: isOpen('details') ? 'primary' : 'secondary', onClick: () => toggle('details') }, S);
    bDetails.element.setAttribute('aria-label', M.detailsX(name));
    bDetails.element.setAttribute('aria-expanded', String(isOpen('details')));
    bDetails.element.dataset.mode = 'details';
    const bDel = UI.createButton(btns, { label: M.delete, variant: isOpen('delete') ? 'primary' : 'danger', onClick: () => toggle('delete') }, S);
    bDel.element.setAttribute('aria-label', M.deleteX(name));
    bDel.element.setAttribute('aria-expanded', String(isOpen('delete')));
    bDel.element.dataset.mode = 'delete';
    const li = h('li', { class: 'cm-admin-row', 'data-id': p.id }, h('div', { class: 'cm-admin-row-top' }, head, btns));
    if (state.open?.id === p.id) {
      const drawer = h('div', { class: 'cm-admin-drawer' });
      li.append(drawer);
      if (state.open.mode === 'details') mountDetails(drawer, p, name);
      else mountDelete(drawer, p, name);
    }
    return li;
  }

  function mountDetails(drawer, p, name) {
    drawer.append(h('dl', { class: 'cm-facts' },
      h('div', {}, h('dt', {}, M.ip), h('dd', { dir: 'ltr' }, p.ip || '—')),
      h('div', { 'data-wide': '' }, h('dt', {}, M.userAgent), h('dd', { dir: 'ltr' }, p.userAgent || '—'))));
    const row = h('div', { class: 'cm-set-row' });
    drawer.append(row);
    const realPath = UI.createSwitch(row, {
      label: M.reportRealPath, checked: !!p.reportRealPath,
      action: async next => {
        updates?.quiet();
        const updated = await guard(admin.updatePlayer)(p.id, { reportRealPath: next });
        if (!updated) throw new Error('signed out');
        Object.assign(p, updated);
      },
    }, S);
    queueMicrotask(() => realPath.focus());
    if (limited(p)) {
      // no second question for this one (decided 2026-12-01): it only lifts a limit
      const btns = h('div', { class: 'cm-login-actions' });
      drawer.append(h('p', { class: 'cm-set-status' }, M.transcodingLine(transcoding(p))), btns);
      const clear = UI.createButton(btns, { label: M.clearTranscoding, variant: 'secondary', onClick: async () => {
        clear.update({ busy: true });
        updates?.quiet();
        try {
          const updated = await guard(admin.updatePlayer)(p.id, { clearTranscoding: true });
          if (!updated || !alive()) return;
          Object.assign(p, updated);
          UI.toast({ kind: 'ok', message: M.transcodingCleared(name) }, S);
          // the button is gone with the limit: the focus goes back to the details button
          renderList(buttonOf(p.id, 'details'));
        } catch (err) {
          if (alive()) UI.toast({ kind: 'fail', message: err.message }, S);
          if (clear.element.isConnected) clear.update({ busy: false });
        }
      } }, S);
    }
  }

  function mountDelete(drawer, p, name) {
    const alert = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' });
    const btns = h('div', { class: 'cm-login-actions' });
    drawer.append(h('p', { class: 'cm-set-intro cm-admin-confirm' }, M.deletePlayerConfirm(name)), alert, btns);
    const submit = UI.createButton(btns, { label: M.delete, variant: 'danger', onClick: async () => {
      alert.hidden = true;
      submit.update({ busy: true });
      updates?.quiet();
      try {
        // undefined: the session ran out, and the password is asked again; nothing was deleted
        if ((await guard(admin.deletePlayer)(p.id)) === undefined || !alive()) return;
        state.open = null;
        UI.toast({ kind: 'ok', message: M.playerDeleted(name) }, S);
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

  if (hub) {
    bag.add(hub.on((name, data) => {
      if (name === 'resync' || (name === 'resourceChanged' && data?.resource === 'players')) updates.notice();
    }));
  }

  load();
  return { destroy: () => bag.destroy(), reload: load };
}

/** The admin section: everyone's players. */
export function playersPanel(container, ctx) {
  const sec = h('section', { class: 'cm-set cm-admin-players', 'aria-label': ctx.t.admin.players });
  container.append(sec);
  return playersList(sec, ctx);
}
