// Users management panel (#/admin/users): paginated/searchable user list, create user (with optional first-sign-in
// enrolment code), edit profile/username/admin role, reset password, delete user, and integrated per-user two-step
// verification status/enrolment/reset (reusing /auth/2fa/users/:id*).
import { h } from '../../dom.js';
import { scope } from '../common.js';
import { codeField, copyButton } from '../twostep.js';
import { PAGE_SIZE, freshCode, updatesBar, everyone } from './common.js';
import { errorText } from '../../api/sonus.js';

/** The most a list gives at once (the server's `MAX_LIMIT`). */
const ALL = 200;
/** Past this many playlists to give away, one a little more than a second apart: the server takes 60 writes a minute. */
const PACE_AFTER = 40, PACE_MS = 1100;

export function usersPanel(container, { UI, S, t, auth, admin, me, boot, guard, alive, hub }) {
  const M = t.admin, L = t.login, A = t.acc, bag = scope();
  const state = { q: '', sort: 'userName', order: 'asc', offset: 0, total: 0, items: [], creating: false, open: null };
  let searchTimer = 0;
  let loadToken = 0;

  bag.add(() => clearTimeout(searchTimer));

  const sec = h('section', { class: 'cm-set cm-admin-users', 'aria-label': M.users });
  const header = h('div', { class: 'cm-admin-head' },
    h('h2', { class: 'cm-set-title' }, M.users),
    h('span', { class: 'cm-set-status cm-admin-count', role: 'status' }));
  const countEl = header.lastChild;
  const toolbar = h('div', { class: 'cm-admin-toolbar' });
  const banner = h('div', { class: 'cm-made', role: 'status' });
  const createBox = h('div', { class: 'cm-admin-editor', hidden: '' });
  const updatesSlot = h('div');
  const list = h('ul', { class: 'cm-admin-list' });
  const pager = h('div', { class: 'cm-admin-pager' });
  sec.append(header, toolbar, updatesSlot, banner, createBox, list, pager);
  container.append(sec);
  // another admin's changes (or a resync) show a bar, not a refresh that would close what is open (decided 2026-12-01)
  const updates = updatesBar(updatesSlot, { UI, S, M, onRefresh: () => load() });
  if (hub) {
    bag.add(hub.on((name, data) => {
      if (name === 'resync' || (name === 'resourceChanged' && data?.resource === 'users')) updates.notice();
    }));
  }

  // ------------------------------------------------ toolbar: search, sort, new user
  const searchWrap = h('div', { class: 'cm-admin-search' });
  const sortWrap = h('div', { class: 'cm-admin-sort' });
  const actionsWrap = h('div', { class: 'cm-admin-actions' });
  toolbar.append(searchWrap, sortWrap, actionsWrap);

  bag.add(UI.createSearchField(searchWrap, {
    label: M.searchUsers,
    hideLabel: true,
    placeholder: M.searchUsers,
    value: state.q,
    onInput: e => {
      clearTimeout(searchTimer);
      searchTimer = setTimeout(() => {
        state.q = e.value.trim();
        state.offset = 0;
        load();
      }, 220);
    },
  }, S));

  bag.add(UI.createSelect(sortWrap, {
    label: t.sort,
    value: `${state.sort}:${state.order}`,
    options: [
      { value: 'userName:asc', label: M.sortUserAsc },
      { value: 'name:asc', label: M.sortNameAsc },
      { value: 'createdAt:desc', label: M.sortNewest },
      { value: 'lastLoginAt:desc', label: M.sortLastLogin },
    ],
    presentation: 'popup',
    onChange: e => {
      const [sort, order] = String(e.value || 'userName:asc').split(':');
      state.sort = sort;
      state.order = order || 'asc';
      state.offset = 0;
      load();
    },
  }, S));

  const newBtn = bag.add(UI.createButton(actionsWrap, {
    label: M.newUser,
    icon: 'plus',
    variant: 'primary',
    onClick: () => toggleCreate(!state.creating),
  }, S));

  const relDate = v => (v ? S.format.relative(Date.parse(v)) : t.never);

  function showCodeBanner(title, code, expiresAt) {
    const codeEl = h('code', { class: 'cm-secret', dir: 'ltr' }, code);
    const row = h('div', { class: 'cm-made-row' }, codeEl);
    copyButton(row, { UI, S, L, text: () => code, target: codeEl });
    UI.createButton(row, { label: M.dismiss, variant: 'ghost', onClick: () => banner.replaceChildren() }, S);
    const expNote = expiresAt ? h('p', { class: 'cm-set-status' }, M.enrolExpires(relDate(expiresAt))) : null;
    banner.replaceChildren(h('p', { class: 'cm-set-status' }, title), row, expNote);
  }

  // ------------------------------------------------ create user form
  function toggleCreate(open) {
    state.creating = open;
    createBox.hidden = !open;
    createBox.replaceChildren();
    newBtn.update({ label: open ? L.cancel : M.newUser, variant: open ? 'ghost' : 'primary' });
    if (!open) return;

    const form = h('form', { class: 'cm-login-form cm-admin-form', novalidate: '' });
    createBox.append(h('h3', { class: 'cm-admin-sub' }, M.newUser), form);
    const fUser = UI.createTextField(form, { label: L.user, name: 'new-username', autocomplete: 'off', required: true, maxLength: 255 }, S);
    const fName = UI.createTextField(form, { label: M.displayName, name: 'new-name', autocomplete: 'off', maxLength: 255, description: M.displayNameHint }, S);
    const fEmail = UI.createTextField(form, { label: M.email, name: 'new-email', type: 'email', autocomplete: 'off', maxLength: 255 }, S);
    const fPass = UI.createTextField(form, { label: L.password, name: 'new-password', type: 'password', reveal: true, autocomplete: 'new-password' }, S);
    let isAdmin = false;
    UI.createSwitch(form, { label: M.adminRole, checked: false, onChange: e => { isAdmin = e.checked; showCode(); } }, S);
    let issueEnrol = boot?.twoFactorMode === 'required';
    if (boot?.twoFactorMode === 'required') {
      UI.createSwitch(form, { label: M.issueEnrolOnCreate, checked: issueEnrol, onChange: e => { issueEnrol = e.checked; showCode(); } }, S);
    }
    // making an admin, or an enrolment code, takes your own code (when you have two-step verification)
    const needsCode = () => isAdmin || issueEnrol;
    const fCode = me.twoFactorEnabled ? codeField(form, { UI, S, label: L.code, description: M.adminCodeForCreate }) : null;
    function showCode() { if (fCode) fCode.root.hidden = !needsCode(); }
    showCode();
    const alert = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' });
    const btns = h('div', { class: 'cm-login-actions' });
    form.append(alert, btns);
    const submit = UI.createButton(btns, { label: A.create, variant: 'primary', type: 'submit' }, S);
    UI.createButton(btns, { label: L.cancel, variant: 'ghost', onClick: () => toggleCreate(false) }, S);

    form.addEventListener('submit', async e => {
      e.preventDefault();
      alert.hidden = true;
      const userName = fUser.value.trim(), password = fPass.value;
      if (!userName || !password) {
        alert.textContent = M.userPassRequired;
        alert.hidden = false;
        (!userName ? fUser : fPass).input.focus();
        return;
      }
      submit.update({ busy: true });
      try {
        updates.quiet();
        const res = await guard(admin.createUser)({
          userName,
          name: fName.value.trim() || undefined,
          email: fEmail.value.trim() || undefined,
          password,
          isAdmin,
          issueEnrolmentCode: issueEnrol,
          code: needsCode() ? fCode?.value.trim() || undefined : undefined,
        });
        if (!res || !alive()) return;
        toggleCreate(false);
        UI.toast({ kind: 'ok', message: M.userCreated(res.user.userName) }, S);
        if (res.enrolmentCode) {
          showCodeBanner(M.enrolCreated(res.user.userName), res.enrolmentCode, res.enrolmentExpiresAt);
        }
        await load();
      } catch (err) {
        if (!form.isConnected) return;
        alert.textContent = err.message;
        alert.hidden = false;
        submit.update({ busy: false });
        freshCode(fCode);
      }
    });
    fUser.input.focus();
  }

  // ------------------------------------------------ list & pagination
  async function load() {
    const seq = ++loadToken;
    list.setAttribute('aria-busy', 'true');
    let res;
    try {
      res = await guard(admin.users)({ limit: PAGE_SIZE, offset: state.offset, sort: state.sort, order: state.order, q: state.q });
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
    countEl.textContent = M.userCount(state.total);
    renderList();
    renderPager();
  }

  function renderList() {
    if (!state.items.length) {
      list.replaceChildren(h('li', { class: 'cm-set-status cm-admin-empty' }, state.q ? M.noUsersMatch : M.noUsers));
      return;
    }
    list.replaceChildren(...state.items.map(renderRow));
  }

  function renderRow(u) {
    const isSelf = u.id === me.id;
    const badges = h('div', { class: 'cm-admin-badges' },
      u.isAdmin ? h('span', { class: 'cm-badge cm-badge-accent' }, M.badgeAdmin) : null,
      isSelf ? h('span', { class: 'cm-badge' }, M.badgeSelf) : null,
      u.twoFactorEnabled
        ? h('span', { class: 'cm-badge cm-badge-good' }, M.badge2faOn)
        : u.hasPendingEnrolment
          ? h('span', { class: 'cm-badge' }, M.badgeEnrolWaiting)
          : h('span', { class: 'cm-badge' }, M.badge2faOff));

    const metaParts = [
      u.email || null,
      `${M.lastLogin}: ${relDate(u.lastLoginAt)}`,
      M.appCount(u.appPasswordCount ?? 0),
      M.playerCount(u.playerCount ?? 0),
    ].filter(Boolean);

    const head = h('div', { class: 'cm-admin-main' },
      h('div', { class: 'cm-admin-ident' },
        h('strong', { class: 'cm-admin-name' }, u.name || u.userName),
        h('span', { class: 'cm-admin-username' }, `@${u.userName}`),
        badges),
      h('p', { class: 'cm-set-status cm-admin-meta' }, metaParts.join(' · ')));

    const btns = h('div', { class: 'cm-admin-row-actions' });
    const toggle = mode => {
      const closing = state.open?.id === u.id && state.open?.mode === mode;
      state.open = closing ? null : { id: u.id, mode };
      renderList();
      if (closing) list.querySelector(`li[data-id="${CSS.escape(u.id)}"] button[data-mode="${mode}"]`)?.focus();
    };
    const mark = (b, mode) => { b.element.dataset.mode = mode; b.element.setAttribute('aria-expanded', String(state.open?.id === u.id && state.open?.mode === mode)); };
    const bEdit = UI.createButton(btns, { label: M.edit, variant: state.open?.id === u.id && state.open?.mode === 'edit' ? 'primary' : 'secondary', onClick: () => toggle('edit') }, S);
    bEdit.element.setAttribute('aria-label', M.editX(u.userName));
    mark(bEdit, 'edit');
    // one's own password is changed on the account page, with the current one
    if (!isSelf) {
      const bPw = UI.createButton(btns, { label: M.resetPassword, variant: state.open?.id === u.id && state.open?.mode === 'password' ? 'primary' : 'secondary', onClick: () => toggle('password') }, S);
      bPw.element.setAttribute('aria-label', M.resetPasswordX(u.userName));
      mark(bPw, 'password');
    }
    const b2fa = UI.createButton(btns, { label: A.twoStep, variant: state.open?.id === u.id && state.open?.mode === '2fa' ? 'primary' : 'secondary', onClick: () => toggle('2fa') }, S);
    b2fa.element.setAttribute('aria-label', M.twoFactorX(u.userName));
    mark(b2fa, '2fa');
    if (!isSelf) {
      // deleting is confirmed in the row's drawer, where your own code is asked for
      const bDel = UI.createButton(btns, { label: M.delete, variant: 'danger', onClick: () => toggle('delete') }, S);
      bDel.element.setAttribute('aria-label', M.deleteX(u.userName));
      mark(bDel, 'delete');
    }

    const top = h('div', { class: 'cm-admin-row-top' }, head, btns);
    const li = h('li', { class: 'cm-admin-row', 'data-id': u.id }, top);
    if (state.open?.id === u.id) {
      const drawer = h('div', { class: 'cm-admin-drawer' });
      li.append(drawer);
      if (state.open.mode === 'edit') mountEdit(drawer, u, isSelf);
      else if (state.open.mode === 'password') mountPassword(drawer, u);
      else if (state.open.mode === '2fa') mountTwoFactor(drawer, u);
      else if (state.open.mode === 'delete') mountDelete(drawer, u);
    }
    return li;
  }

  function mountEdit(drawer, u, isSelf) {
    const form = h('form', { class: 'cm-login-form cm-admin-form', novalidate: '' });
    drawer.append(h('h3', { class: 'cm-admin-sub' }, M.editX(u.userName)), form);
    const fUser = UI.createTextField(form, { label: L.user, value: u.userName, name: 'edit-username', autocomplete: 'off', required: true, maxLength: 255 }, S);
    const fName = UI.createTextField(form, { label: M.displayName, value: u.name, name: 'edit-name', autocomplete: 'off', maxLength: 255 }, S);
    const fEmail = UI.createTextField(form, { label: M.email, value: u.email, name: 'edit-email', type: 'email', autocomplete: 'off', maxLength: 255 }, S);
    const wasAdmin = !!u.isAdmin;
    let isAdmin = wasAdmin;
    UI.createSwitch(form, {
      label: isSelf ? M.adminRoleSelfHint : M.adminRole,
      checked: isAdmin,
      disabled: isSelf,
      onChange: e => { isAdmin = e.checked; showCode(); },
    }, S);
    // making someone an admin, taking an admin's role away and renaming an admin take your own code (when you have
    // two-step verification): as the server decides it (admin/users.rs, update_takes_code)
    const needsCode = () => (isAdmin !== wasAdmin && !isSelf) || (wasAdmin && fUser.value.trim() !== u.userName);
    const fCode = me.twoFactorEnabled ? codeField(form, { UI, S, label: L.code, description: M.adminCodeForPromote }) : null;
    const showCode = () => { if (fCode) fCode.root.hidden = !needsCode(); };
    showCode();
    fUser.input.addEventListener('input', showCode);
    const alert = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' });
    const btns = h('div', { class: 'cm-login-actions' });
    form.append(alert, btns);
    const save = UI.createButton(btns, { label: M.save, variant: 'primary', type: 'submit' }, S);
    UI.createButton(btns, { label: L.cancel, variant: 'ghost', onClick: () => { state.open = null; renderList(); } }, S);
    form.addEventListener('submit', async e => {
      e.preventDefault();
      alert.hidden = true;
      const userName = fUser.value.trim();
      if (!userName) { alert.textContent = M.usernameRequired; alert.hidden = false; fUser.input.focus(); return; }
      save.update({ busy: true });
      try {
        updates.quiet();
        const updated = await guard(admin.updateUser)(u.id, {
          userName,
          name: fName.value.trim(),
          email: fEmail.value.trim(),
          ...(isSelf ? {} : { isAdmin }),
          ...(fCode && needsCode() && fCode.value.trim() ? { code: fCode.value.trim() } : {}),
        });
        if (!updated || !alive()) return;
        state.open = null;
        UI.toast({ kind: 'ok', message: M.userSaved(updated.userName) }, S);
        await load();
      } catch (err) {
        if (!form.isConnected) return;
        alert.textContent = err.message;
        alert.hidden = false;
        save.update({ busy: false });
        // the target changed since the list was read (promoted, renamed): the server asks after all
        if (err.twoFactor === 'code' && fCode) fCode.root.hidden = false;
        freshCode(fCode);
      }
    });
    queueMicrotask(() => fName.input.focus()); // once the panel is in the page
  }

  function mountPassword(drawer, u) {
    const form = h('form', { class: 'cm-login-form cm-admin-form', novalidate: '' });
    drawer.append(h('h3', { class: 'cm-admin-sub' }, M.resetPasswordX(u.userName)), h('p', { class: 'cm-set-intro' }, M.resetPasswordIntro), form);
    const fPass = UI.createTextField(form, { label: M.newPassword, name: 'reset-password', type: 'password', reveal: true, autocomplete: 'new-password' }, S);
    const fCode = me.twoFactorEnabled ? codeField(form, { UI, S, label: L.code, description: M.adminCodeForPassword }) : null;
    const alert = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' });
    const btns = h('div', { class: 'cm-login-actions' });
    form.append(alert, btns);
    const save = UI.createButton(btns, { label: M.resetPassword, variant: 'primary', type: 'submit' }, S);
    UI.createButton(btns, { label: L.cancel, variant: 'ghost', onClick: () => { state.open = null; renderList(); } }, S);
    form.addEventListener('submit', async e => {
      e.preventDefault();
      alert.hidden = true;
      if (!fPass.value) { alert.textContent = M.passwordRequired; alert.hidden = false; fPass.input.focus(); return; }
      save.update({ busy: true });
      try {
        updates.quiet();
        await guard(admin.resetPassword)(u.id, fPass.value, fCode?.value.trim() || undefined);
        if (!alive()) return;
        state.open = null;
        UI.toast({ kind: 'ok', message: M.passwordReset(u.userName) }, S);
        renderList();
      } catch (err) {
        if (!form.isConnected) return;
        alert.textContent = err.message;
        alert.hidden = false;
        save.update({ busy: false });
        freshCode(fCode);
      }
    });
    queueMicrotask(() => fPass.input.focus()); // once the panel is in the page
  }

  function mountDelete(drawer, u) {
    const form = h('form', { class: 'cm-login-form cm-admin-form', novalidate: '' });
    drawer.append(h('h3', { class: 'cm-admin-sub' }, M.deleteConfirm(u.userName)), h('p', { class: 'cm-set-intro' }, M.deleteMsg), form);
    // their playlists can go to someone else first (decision 1; option a, decided 2026-12-01): one picker, all of them
    const transferBox = h('div', { class: 'cm-admin-transfer', hidden: '' });
    const transferText = h('p', { class: 'cm-set-intro' });
    transferBox.append(transferText);
    form.append(transferBox);
    let recipient = '', recipientName = '';
    /** Says how many of their playlists are left to give away; none: the picker goes. */
    async function count() {
      const owned = await guard(admin.playlists)({ ownerId: u.id, limit: 1 });
      if (!owned || !form.isConnected) return;
      transferText.textContent = M.userHasPlaylists(u.userName, owned.total ?? 0);
      transferBox.hidden = !owned.total;
      if (!owned.total) recipient = '';
    }
    (async () => {
      let people;
      try {
        [people] = await Promise.all([everyone(admin, guard), count()]);
      } catch { return; } // the delete still says that they go with the user
      if (!people || !form.isConnected || transferBox.hidden) return;
      const options = [{ value: 'none', label: M.transferNone },
        ...people.filter(x => x.id !== u.id).map(x => ({ value: x.id, label: x.name && x.name !== x.userName ? `${x.name} (@${x.userName})` : x.userName }))];
      const names = new Map(options.map(o => [o.value, o.label]));
      UI.createSelect(transferBox, { label: M.transferTo, value: 'none', options, presentation: 'popup', onChange: e => {
        recipient = e.value && e.value !== 'none' ? e.value : '';
        recipientName = names.get(recipient) ?? '';
      } }, S);
    })();

    // what was given away so far, to whom, kept across tries: a delete refused after it (a wrong code) leaves them given
    const given = new Map();
    const givenList = () => [...given].map(([to, n]) => [n, to]);
    let skippedSeen = false;
    /** Whether this panel is still the one shown: closed (取消, a refresh, another row's panel), its work stops. */
    const shown = () => alive() && form.isConnected;
    /**
     * Gives every playlist of `u` to the one picked: { skipped } when it got through them, null when the session ran
     * out, 'closed' when the panel was closed meanwhile. A smart playlist whose rules cannot be read cannot be given
     * (409 `unreadable_rules`): it is left, and goes with the user. Writes are paced past a few dozen, as the server
     * takes 60 a minute.
     */
    async function transfer() {
      const ids = [];
      for (let offset = 0; ; offset += ALL) {
        const page = await guard(admin.playlists)({ ownerId: u.id, limit: ALL, offset, sort: 'name', order: 'asc' });
        if (!page) return null;
        if (!shown()) return 'closed';
        ids.push(...(page.items ?? []).map(p => p.id));
        if (!page.items?.length || offset + ALL >= (page.total ?? 0)) break;
      }
      const paced = ids.length > PACE_AFTER;
      let skipped = 0;
      const to = recipientName || recipient;
      for (const [i, id] of ids.entries()) {
        // said now and then, not at each one (a screen reader reads each change of it)
        if (i === 0 || (i + 1) % 10 === 0 || i === ids.length - 1) progress.textContent = M.transferring(i + 1, ids.length);
        if (paced && i) await new Promise(resolve => setTimeout(resolve, PACE_MS));
        if (!shown()) return 'closed';
        try {
          if (!await guard(admin.updatePlaylist)(id, { ownerId: recipient })) return null;
          given.set(to, (given.get(to) ?? 0) + 1);
        } catch (err) {
          if (err.code !== 'unreadable_rules') throw err;
          skipped++;
        }
      }
      progress.textContent = '';
      return shown() ? { skipped } : 'closed';
    }
    /** The panel was closed while it worked: the user is not deleted, and what went is said. */
    // with the panel gone this is the only record of it: a warning, which stays until it is dismissed
    const closed = () => { if (given.size) UI.toast({ kind: 'warn', message: M.transferCancelled(givenList()) }, S); };
    const fCode = me.twoFactorEnabled ? codeField(form, { UI, S, label: L.code, description: M.adminCodeForDelete }) : null;
    const progress = h('p', { class: 'cm-set-status', 'aria-live': 'polite' });
    // a lasting line once playlists have gone and the user has not (a refusal, a stop part-way)
    const note = h('p', { class: 'cm-set-status cm-admin-transfer-note', hidden: '' });
    const alert = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' });
    const btns = h('div', { class: 'cm-login-actions' });
    form.append(progress, note, alert, btns);
    const submit = UI.createButton(btns, { label: M.delete, variant: 'danger', type: 'submit' }, S);
    UI.createButton(btns, { label: L.cancel, variant: 'ghost', onClick: () => { state.open = null; renderList(); } }, S);
    const say = (text, field) => { alert.textContent = text; alert.hidden = false; field?.input.focus(); };
    form.addEventListener('submit', async e => {
      e.preventDefault();
      alert.hidden = true;
      // nothing is given away for a delete the server would refuse anyway: one that takes a code needs one typed, and
      // under required two-step verification an admin without it can do none (two_factor_setup_required)
      if (boot?.twoFactorMode === 'required' && !me.twoFactorEnabled) { say(errorText('two_factor_setup_required')); return; }
      if (fCode && !fCode.value.trim()) { say(M.codePrompt, fCode); return; }
      submit.update({ busy: true });
      try {
        if (recipient) {
          const done = await transfer();
          if (done === null) return;
          if (done === 'closed') { closed(); return; }
          if (done.skipped && !skippedSeen) {
            // said once; the next 删除 deletes them with the user
            skippedSeen = true;
            note.textContent = `${given.size ? M.transferStopped(givenList()) : ''}${M.transferSkipped(done.skipped)}`;
            note.hidden = false;
            submit.update({ busy: false });
            await count();
            return;
          }
        }
        // closed between the transfer and here: no delete
        if (!shown()) { closed(); return; }
        updates.quiet();
        // undefined: the session ran out, and the password is asked again; nothing was deleted
        if ((await guard(admin.deleteUser)(u.id, fCode?.value.trim() || undefined)) === undefined || !alive()) return;
        state.open = null;
        if (given.size) UI.toast({ kind: 'ok', message: M.transferred(givenList()) }, S);
        UI.toast({ kind: 'ok', message: M.userDeleted(u.userName) }, S);
        await load();
      } catch (err) {
        if (!form.isConnected) { closed(); return; }
        progress.textContent = '';
        if (given.size) {
          note.textContent = M.transferStopped(givenList());
          note.hidden = false;
          count().catch(() => {});
        }
        say(err.message);
        submit.update({ busy: false });
        freshCode(fCode);
        fCode?.input.focus();
      }
    });
    queueMicrotask(() => (fCode?.input ?? submit.element).focus()); // once the panel is in the page
  }

  function mountTwoFactor(drawer, u) {
    drawer.append(h('h3', { class: 'cm-admin-sub' }, M.twoFactorX(u.userName)), h('p', { class: 'cm-set-status', role: 'status' }, M.loading));
    const statusBox = h('div', { class: 'cm-set-row' });
    drawer.append(statusBox);
    (async () => {
      let info;
      try { info = await guard(auth.userTwoFactor)(u.id); }
      catch (err) {
        if (!drawer.isConnected) return;
        drawer.querySelector('[role="status"]')?.remove();
        statusBox.replaceChildren(h('p', { class: 'cm-login-error', role: 'alert' }, err.message));
        return;
      }
      if (!info || !drawer.isConnected) return;
      drawer.querySelector('[role="status"]')?.remove();

      const draw = () => {
        statusBox.replaceChildren(
          h('p', { class: 'cm-state', 'data-on': info.enabled || null }, info.enabled ? A.on : A.off,
            info.enabled && info.enabledAt ? h('span', { class: 'cm-set-status' }, ` · ${relDate(info.enabledAt)}`) : null),
          info.enabled ? h('p', { class: 'cm-set-status' }, A.recoveryLeft(info.recoveryCodesLeft ?? 0)) : null,
          !info.enabled && info.enrolmentExpiresAt ? h('p', { class: 'cm-set-status' }, M.enrolExpires(relDate(info.enrolmentExpiresAt))) : null);
        const btns = h('div', { class: 'cm-login-actions' });
        statusBox.append(btns);
        if (!info.enabled && info.mode !== 'off') {
          UI.createButton(btns, {
            label: M.issueEnrol,
            variant: 'primary',
            onClick: () => askEnrolCode(),
          }, S);
        }
        if (info.enabled) {
          UI.createButton(btns, {
            label: M.reset2fa,
            variant: 'danger',
            onClick: () => askResetCode(),
          }, S);
        }
        UI.createButton(btns, { label: L.cancel, variant: 'ghost', onClick: () => { state.open = null; renderList(); } }, S);
      };

      // an enrolment code takes your own code (when you have two-step verification), as a reset does; your own enrolment
      // code takes your password as well
      async function issueEnrol(code, password) {
        updates.quiet();
        const issued = await guard(auth.issueEnrolmentCode)(u.id, code, password);
        if (!issued || !alive()) return;
        showCodeBanner(M.enrolCreated(u.userName), issued.enrolmentCode, issued.expiresAt);
        state.open = null;
        await load();
      }
      function askEnrolCode() {
        const own = u.id === me.id;
        if (!me.twoFactorEnabled && !own) {
          issueEnrol().catch(err => UI.toast({ kind: 'fail', message: err.message }, S));
          return;
        }
        const form = h('form', { class: 'cm-login-form', novalidate: '' });
        statusBox.replaceChildren(form);
        const fPass = own
          ? UI.createTextField(form, { label: L.password, name: 'enrol-password', type: 'password', reveal: true, autocomplete: 'current-password', description: M.ownTwoFactorPassword }, S)
          : null;
        const fCode = me.twoFactorEnabled ? codeField(form, { UI, S, label: L.code, description: M.adminCodeForEnrol }) : null;
        const alert = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' });
        const btns = h('div', { class: 'cm-login-actions' });
        form.append(alert, btns);
        const submit = UI.createButton(btns, { label: M.issueEnrol, variant: 'primary', type: 'submit' }, S);
        UI.createButton(btns, { label: L.cancel, variant: 'ghost', onClick: draw }, S);
        form.addEventListener('submit', async e => {
          e.preventDefault();
          alert.hidden = true;
          submit.update({ busy: true });
          try {
            await issueEnrol(fCode?.value.trim() || undefined, fPass?.value || undefined);
          } catch (err) {
            if (!form.isConnected) return;
            alert.textContent = err.message;
            alert.hidden = false;
            submit.update({ busy: false });
            freshCode(fCode);
            (fPass ?? fCode).input.focus();
          }
        });
        (fPass ?? fCode).input.focus();
      }

      function askResetCode() {
        const form = h('form', { class: 'cm-login-form', novalidate: '' });
        statusBox.replaceChildren(h('p', { class: 'cm-set-intro' }, M.reset2faIntro), form);
        // resetting your own takes your password as well
        const fPass = u.id === me.id
          ? UI.createTextField(form, { label: L.password, name: 'reset-own-password', type: 'password', reveal: true, autocomplete: 'current-password', description: M.ownTwoFactorPassword }, S)
          : null;
        const fCode = me.twoFactorEnabled ? codeField(form, { UI, S, label: L.code, description: M.adminCodeForReset }) : null;
        const alert = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' });
        const btns = h('div', { class: 'cm-login-actions' });
        form.append(alert, btns);
        const submit = UI.createButton(btns, { label: M.reset2fa, variant: 'danger', type: 'submit' }, S);
        UI.createButton(btns, { label: L.cancel, variant: 'ghost', onClick: draw }, S);
        form.addEventListener('submit', async e => {
          e.preventDefault();
          alert.hidden = true;
          submit.update({ busy: true });
          try {
            updates.quiet();
            const res = await guard(auth.resetUserTwoFactor)(u.id, fCode?.value.trim() || undefined, fPass?.value || undefined);
            if (!alive()) return;
            UI.toast({ kind: 'ok', message: M.twoFactorReset(u.userName) }, S);
            if (res?.enrolmentCode) showCodeBanner(M.enrolCreated(u.userName), res.enrolmentCode, res.expiresAt);
            state.open = null;
            await load();
          } catch (err) {
            if (!form.isConnected) return;
            alert.textContent = err.message;
            alert.hidden = false;
            submit.update({ busy: false });
            freshCode(fCode);
            (fPass ?? fCode)?.input.focus();
          }
        });
        (fPass?.input ?? fCode?.input ?? submit.element).focus();
      }
      draw();
    })();
  }

  function renderPager() {
    if (state.total <= PAGE_SIZE) { pager.replaceChildren(); return; }
    const page = Math.floor(state.offset / PAGE_SIZE) + 1;
    const pages = Math.max(1, Math.ceil(state.total / PAGE_SIZE));
    pager.replaceChildren();
    UI.createButton(pager, {
      label: M.prevPage,
      variant: 'secondary',
      disabled: state.offset <= 0,
      onClick: () => { state.offset = Math.max(0, state.offset - PAGE_SIZE); load(); },
    }, S);
    pager.append(h('span', { class: 'cm-set-status' }, M.pageOf(page, pages)));
    UI.createButton(pager, {
      label: M.nextPage,
      variant: 'secondary',
      disabled: state.offset + PAGE_SIZE >= state.total,
      onClick: () => { state.offset += PAGE_SIZE; load(); },
    }, S);
  }

  load();
  return { destroy: () => bag.destroy() };
}
