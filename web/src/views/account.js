// Account and security (#/account): two-step verification, app passwords, and the way to the approval page for apps
// that sign in through the browser. These are the Sonus server's /auth routes (api/sonus.js); the page opens them with
// a web session of its own (the password again, and a code), which is kept in memory only.
//
// On a server with /sonus/v1 it also has one's profile and password, and one's own players; an admin finds the way to
// the admin area (#/admin) here (docs/sonus-admin.md 6.2).
import { h } from '../dom.js';
import { scope } from './common.js';
import { createAdminApi, createAuthApi } from '../api/sonus.js';
import { refreshLoginAfterPasswordChange } from '../api/subsonic.js';
import { codeField, copyButton, setupPanel, recoveryPanel, sessionGate, sessionGuard } from './twostep.js';
import { playersList } from './admin/players.js';

export function accountView(holder, route, ctx) {
  const t = ctx.t, A = t.acc, L = t.login, bag = scope(), { UI, S } = ctx;
  const acc = ctx.adapter.account(), auth = createAuthApi(acc.server), admin = createAdminApi(acc.server);
  holder.classList.add('cm-settings');
  const body = h('div', { class: 'cm-pad' }, h('h1', { class: 'cm-greeting' }, t.account), h('p', { class: 'cm-set-intro' }, A.intro));
  holder.append(body);
  const area = h('div', { class: 'cm-account' });
  body.append(area);
  let alive = true;
  bag.add(() => { alive = false; });
  const date = v => (v ? S.format.relative(Date.parse(v)) : '');
  const section = (title, intro) => { const sec = h('section', { class: 'cm-set', 'aria-label': title }, h('h2', { class: 'cm-set-title' }, title), intro ? h('p', { class: 'cm-set-intro' }, intro) : null); area.append(sec); return sec; };
  const fail = (sec, err) => sec.append(h('p', { class: 'cm-login-error', role: 'alert' }, err.message));
  // the session ran out while the page was open: ask again
  const guard = sessionGuard(auth, { alive: () => alive, start: () => start() });

  function start() {
    area.replaceChildren();
    if (!ctx.adapter.extensions?.().has('sonusDeviceLogin')) { section(t.account).append(h('p', { class: 'cm-set-status' }, A.unsupported)); return; }
    sessionGate(area, { UI, S, t, auth, user: acc.user, onReady: () => { if (alive) render(); } });
  }

  function render() {
    area.replaceChildren();
    const top = h('div', { class: 'cm-account-top' }, h('span', { class: 'cm-set-status' }, A.verified(auth.session?.username ?? acc.user)));
    const topActions = h('div', { class: 'cm-admin-top-actions' });
    if (auth.session?.isAdmin) {
      topActions.append(h('a', { class: 'cm-linkbtn', href: '#/admin/overview' }, h('span', {}, t.admin.title)));
    }
    UI.createButton(topActions, { label: A.lock, icon: 'lock', variant: 'ghost', onClick: () => { auth.forget(); start(); } }, S);
    top.append(topActions);
    area.append(top);
    twoStep(section(A.twoStep));
    appPasswords(section(A.appPasswords, A.appIntro));
    const dev = section(A.devices, A.devicesIntro);
    dev.append(h('a', { class: 'cm-linkbtn', href: '#/device' }, h('span', {}, A.devOpen)));
    const profileSlot = h('div');
    area.append(profileSlot);
    loadProfile(profileSlot, topActions);
  }

  async function loadProfile(slot, topActions) {
    let me;
    try { me = await admin.me(); } catch { return; } // older server without /sonus/v1, or network hiccup
    if (!me || !alive) return;
    if (me.isAdmin && !topActions.querySelector('a[href="#/admin/overview"]')) {
      topActions.prepend(h('a', { class: 'cm-linkbtn', href: '#/admin/overview' }, h('span', {}, t.admin.title)));
    }
    // one's own players (docs/sonus-admin.md 6.2): as on the admin page, without the user (decided 2026-12-01); on a
    // server with /sonus/v1's players (`sonusAdmin`) only
    let players = null;
    if (ctx.adapter.extensions?.().has('sonusAdmin')) {
      players = h('section', { class: 'cm-set cm-account-players', 'aria-label': A.myPlayers },
        h('h2', { class: 'cm-set-title' }, A.myPlayers), h('p', { class: 'cm-set-intro' }, A.myPlayersIntro));
      bag.add(playersList(players, { UI, S, t, admin, guard, alive: () => alive, own: true, userId: me.id }));
    }
    const sec = h('section', { class: 'cm-set', 'aria-label': A.profile },
      h('h2', { class: 'cm-set-title' }, A.profile),
      h('p', { class: 'cm-set-intro' }, me.canEditProfile ? A.profileIntro : A.profileReadOnly));
    slot.replaceChildren(...[sec, players].filter(Boolean));
    if (!me.canEditProfile) return;

    const pForm = h('form', { class: 'cm-login-form cm-admin-form', novalidate: '' });
    const fName = UI.createTextField(pForm, { label: A.displayName, value: me.name, name: 'profile-name', maxLength: 255 }, S);
    const fEmail = UI.createTextField(pForm, { label: A.email, value: me.email, name: 'profile-email', type: 'email', maxLength: 255 }, S);
    const pAlert = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' });
    const pActions = h('div', { class: 'cm-login-actions' });
    pForm.append(pAlert, pActions);
    const pSave = UI.createButton(pActions, { label: A.saveProfile, variant: 'secondary', type: 'submit' }, S);
    pForm.addEventListener('submit', async e => {
      e.preventDefault();
      pAlert.hidden = true;
      pSave.update({ busy: true });
      try {
        await guard(admin.updateMe)({ name: fName.value.trim(), email: fEmail.value.trim() });
        if (alive) UI.toast({ kind: 'ok', message: A.profileSaved }, S);
      } catch (err) {
        if (pForm.isConnected) { pAlert.textContent = err.message; pAlert.hidden = false; }
      }
      if (pForm.isConnected) pSave.update({ busy: false });
    });

    const pwForm = h('form', { class: 'cm-login-form cm-admin-form cm-admin-pw-form', novalidate: '' });
    const fCur = UI.createTextField(pwForm, { label: A.currentPassword, name: 'current-password', type: 'password', reveal: true, autocomplete: 'current-password' }, S);
    const fNew = UI.createTextField(pwForm, { label: A.newPassword, name: 'new-password', type: 'password', reveal: true, autocomplete: 'new-password' }, S);
    const pwAlert = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' });
    const pwActions = h('div', { class: 'cm-login-actions' });
    pwForm.append(pwAlert, pwActions);
    const pwSave = UI.createButton(pwActions, { label: A.changePassword, variant: 'primary', type: 'submit' }, S);
    pwForm.addEventListener('submit', async e => {
      e.preventDefault();
      pwAlert.hidden = true;
      if (!fNew.value) { pwAlert.textContent = A.passwordRequired; pwAlert.hidden = false; fNew.input.focus(); return; }
      pwSave.update({ busy: true });
      try {
        const newPassword = fNew.value;
        await guard(admin.changePassword)({ currentPassword: fCur.value, newPassword });
        // the music's sign-in, kept as md5(password + salt), is made again from the new password
        await refreshLoginAfterPasswordChange(newPassword).catch(() => false);
        if (alive) {
          fCur.update({ value: '' });
          fNew.update({ value: '' });
          UI.toast({ kind: 'ok', message: A.passwordChanged }, S);
        }
      } catch (err) {
        if (pwForm.isConnected) { pwAlert.textContent = err.message; pwAlert.hidden = false; }
      }
      if (pwForm.isConnected) pwSave.update({ busy: false });
    });
    sec.append(pForm, h('h3', { class: 'cm-admin-sub' }, A.changePassword), pwForm);
  }

  // ------------------------------------------------ two-step verification
  async function twoStep(sec) {
    const box = h('div', { class: 'cm-set-row' });
    sec.append(box);
    let st;
    try { st = await guard(auth.status)(); } catch (err) { fail(sec, err); return; }
    if (!st || !alive) return;
    const draw = () => {
      box.replaceChildren(
        h('p', { class: 'cm-state', 'data-on': st.enabled || null }, st.enabled ? A.on : A.off, st.enabled && st.enabledAt ? h('span', { class: 'cm-set-status' }, ` · ${date(st.enabledAt)}`) : null),
        h('p', { class: 'cm-set-status' }, st.mode === 'required' ? A.modeRequired : st.mode === 'off' ? A.modeOff : A.modeOptional),
        st.enabled ? h('p', { class: 'cm-set-status' }, A.recoveryLeft(st.recoveryCodesLeft ?? 0)) : null);
      const actions = h('div', { class: 'cm-set-row cm-set-buttons' });
      box.append(actions);
      if (!st.enabled && st.mode !== 'off') UI.createButton(actions, { label: A.setUp, variant: 'primary', onClick: setUp }, S);
      if (st.enabled) UI.createButton(actions, { label: A.newCodes, variant: 'secondary', onClick: () => askCode(async code => showCodes((await auth.newRecoveryCodes(code)).recoveryCodes)) }, S);
      if (st.enabled && st.mode === 'optional') UI.createButton(actions, { label: A.disable, variant: 'danger', onClick: () => askCode(async code => { await auth.disable(code); UI.toast({ kind: 'ok', message: A.turnedOff }, S); reload(); }) }, S);
    };
    const reload = async () => { try { st = (await guard(auth.status)()) ?? st; } catch { /* keep what is shown */ } if (alive) draw(); };
    const showCodes = codes => { box.replaceChildren(h('h3', { class: 'cm-card-title' }, L.recoveryTitle)); recoveryPanel(box, { UI, S, L, codes: codes ?? [], onDone: reload }); };
    function setUp() {
      box.replaceChildren(h('p', { class: 'cm-set-intro' }, A.setupIntro));
      setupPanel(box, { UI, S, L, auth, onCancel: draw, onDone: payload => { UI.toast({ kind: 'ok', message: A.turnedOn }, S); showCodes(payload.recoveryCodes); } });
    }
    /** A code first (the server asks for one before it changes anything), then the action. */
    function askCode(action) {
      const form = h('form', { class: 'cm-login-form', novalidate: '' });
      box.replaceChildren(form);
      const field = codeField(form, { UI, S, label: L.code, description: A.codeFor });
      const alert = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' });
      const actions = h('div', { class: 'cm-login-actions' });
      form.append(alert, actions);
      const submit = UI.createButton(actions, { label: L.confirm, variant: 'primary', type: 'submit' }, S);
      UI.createButton(actions, { label: L.cancel, variant: 'ghost', onClick: draw }, S);
      form.addEventListener('submit', async e => {
        e.preventDefault();
        alert.hidden = true; submit.update({ busy: true });
        try { await action(field.value.trim()); }
        catch (err) { if (!form.isConnected) return; alert.textContent = err.message; alert.hidden = false; submit.update({ busy: false }); field.input.focus(); field.input.select(); }
      });
      field.input.focus();
    }
    draw();
  }

  // ------------------------------------------------ app passwords (and the keys of apps signed in through the browser)
  function appPasswords(sec) {
    const made = h('div', { class: 'cm-made', role: 'status' });
    const list = h('ul', { class: 'cm-app-list' });
    const form = h('form', { class: 'cm-app-form', novalidate: '' });
    sec.append(form, made, list);
    const name = UI.createTextField(form, { label: A.appName, placeholder: A.appNameHint, maxLength: 64, name: 'app-password-name' }, S);
    // with two-step verification on, the server makes one only with a code: the field comes when it asks for one
    const codeBox = h('div', { hidden: '' });
    form.append(codeBox);
    let code = null;
    const create = UI.createButton(form, { label: A.create, icon: 'plus', variant: 'primary', type: 'submit' }, S);
    form.addEventListener('submit', async e => {
      e.preventDefault();
      create.update({ busy: true });
      try {
        const r = await guard(auth.createAppPassword)(name.value.trim() || clientLabel(), code?.value.trim() || undefined);
        if (r && alive) {
          if (code) { codeBox.replaceChildren(); codeBox.hidden = true; code = null; }
          const secret = h('code', { class: 'cm-secret', dir: 'ltr' }, r.password);
          const row = h('div', { class: 'cm-made-row' }, secret);
          made.replaceChildren(h('p', { class: 'cm-set-status' }, A.newPassword), row);
          copyButton(row, { UI, S, L, text: () => r.password, target: secret });
          name.update({ value: '' });
          await load();
        }
      } catch (err) {
        if (err.twoFactor === 'code' && !code) {
          code = codeField(codeBox, { UI, S, label: L.code, description: A.appCode });
          codeBox.hidden = false; made.replaceChildren(); code.input.focus();
        } else {
          made.replaceChildren(h('p', { class: 'cm-login-error', role: 'alert' }, err.message));
          if (code) { code.input.focus(); code.input.select(); }
        }
      }
      create.update({ busy: false });
    });
    const clientLabel = () => acc.client;
    async function load() {
      let items;
      try { items = await guard(auth.appPasswords)(); } catch (err) { list.replaceChildren(h('li', { class: 'cm-login-error', role: 'alert' }, err.message)); return; }
      if (!items || !alive) return;
      if (!items.length) { list.replaceChildren(h('li', { class: 'cm-set-status' }, A.none)); return; }
      list.replaceChildren(...items.map(p => {
        const li = h('li', { class: 'cm-app-row' },
          h('div', { class: 'cm-app-text' }, h('strong', {}, p.name || '—'),
            h('span', { class: 'cm-set-status' }, `${A.createdAt(date(p.createdAt))} · ${p.lastUsedAt ? A.lastUsed(date(p.lastUsedAt), p.lastUsedBy) : A.neverUsed}`)));
        const b = UI.createButton(li, { label: A.revoke, variant: 'secondary', onClick: async () => {
          if (!await UI.confirm({ title: A.revokeConfirm(p.name), message: A.revokeMsg, confirmLabel: A.revoke, danger: true }, S)) return;
          try { await guard(auth.deleteAppPassword)(p.id); UI.toast({ kind: 'ok', message: A.revoked(p.name) }, S); } catch (err) { UI.toast({ kind: 'fail', message: err.message }, S); }
          load();
        } }, S);
        b.element.setAttribute('aria-label', A.revokeX(p.name));
        return li;
      }));
    }
    load();
  }

  start();
  return { title: t.account, destroy: () => bag.destroy() };
}
