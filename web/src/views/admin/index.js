// Admin area shell (#/admin, #/admin/users, …): opens with the same in-memory web session gate as #/account, verifies
// live admin privileges against /sonus/v1/me, and mounts the active management section. Non-admins never see management
// controls even if they type the hash directly.
import { h } from '../../dom.js';
import { scope } from '../common.js';
import { createAdminApi, createAuthApi } from '../../api/sonus.js';
import { sessionGate } from '../twostep.js';
import { usersPanel } from './users.js';

export function adminView(holder, route, ctx) {
  const t = ctx.t, A = t.acc, M = t.admin, bag = scope(), { UI, S } = ctx;
  const acc = ctx.adapter.account();
  const auth = createAuthApi(acc.server);
  const admin = createAdminApi(acc.server);

  holder.classList.add('cm-settings', 'cm-admin');
  const body = h('div', { class: 'cm-pad' }, h('h1', { class: 'cm-greeting' }, M.title), h('p', { class: 'cm-set-intro' }, M.intro));
  holder.append(body);
  const area = h('div', { class: 'cm-account' });
  body.append(area);

  let alive = true;
  let panelCleanup = null;
  bag.add(() => {
    alive = false;
    panelCleanup?.();
    panelCleanup = null;
  });

  const guard = fn => async (...args) => {
    const sentWith = admin.session?.token;
    try {
      return await fn(...args);
    } catch (err) {
      if (err.status !== 401 || err.twoFactor || !alive) throw err;
      // sent with a token a newer one has since replaced (a renewal, a password change): the server refused it
      // before doing anything, so it is sent once more with the session in hand
      const held = admin.session?.token;
      if (held && held !== sentWith) {
        try {
          return await fn(...args);
        } catch (again) {
          if (again.status !== 401 || again.twoFactor || !alive) throw again;
        }
      }
      start();
      return undefined;
    }
  };

  function clearPanel() {
    panelCleanup?.();
    panelCleanup = null;
  }

  function start() {
    clearPanel();
    area.replaceChildren();
    if (!ctx.adapter.extensions?.().has('sonusDeviceLogin')) {
      area.append(h('section', { class: 'cm-set' }, h('h2', { class: 'cm-set-title' }, M.title), h('p', { class: 'cm-set-status' }, M.unsupported)));
      return;
    }
    sessionGate(area, { UI, S, t, auth, user: acc.user, onReady: () => { if (alive) enter(); } });
  }

  async function enter() {
    clearPanel();
    area.replaceChildren(h('p', { class: 'cm-set-status', role: 'status' }, M.loading));
    let me, boot = null;
    try {
      [me, boot] = await Promise.all([
        guard(admin.me)(),
        admin.bootstrap().catch(() => null),
      ]);
    } catch (err) {
      if (!alive) return;
      const msg = err.status === 404 ? M.unsupported : err.message;
      area.replaceChildren(h('section', { class: 'cm-set' }, h('h2', { class: 'cm-set-title' }, M.title), h('p', { class: 'cm-login-error', role: 'alert' }, msg)));
      return;
    }
    if (!me || !alive) return;

    area.replaceChildren();
    const top = h('div', { class: 'cm-account-top' }, h('span', { class: 'cm-set-status' }, A.verified(me.userName)));
    const topActions = h('div', { class: 'cm-admin-top-actions' }, h('a', { class: 'cm-linkbtn', href: '#/account' }, h('span', {}, t.account)));
    UI.createButton(topActions, { label: A.lock, icon: 'lock', variant: 'ghost', onClick: () => { auth.forget(); start(); } }, S);
    top.append(topActions);
    area.append(top);

    if (!me.isAdmin) {
      const denied = h('section', { class: 'cm-set', 'aria-label': M.deniedTitle },
        h('h2', { class: 'cm-set-title' }, M.deniedTitle),
        h('p', { class: 'cm-set-intro' }, M.deniedMsg),
        h('a', { class: 'cm-linkbtn', href: '#/account' }, h('span', {}, M.backToAccount)));
      area.append(denied);
      return;
    }

    const section = (route.id || 'users').split('/')[0];
    const nav = h('nav', { class: 'cm-admin-nav', 'aria-label': M.nav },
      h('a', { class: 'cm-admin-tab', href: '#/admin/users', 'aria-current': section === 'users' || !section ? 'page' : null }, M.users));
    const stage = h('div', { class: 'cm-admin-stage' });
    area.append(nav, stage);

    const mounted = usersPanel(stage, { UI, S, t, auth, admin, me, boot, guard, alive: () => alive });
    panelCleanup = mounted?.destroy ?? null;
  }

  start();
  return { title: `${M.users} · ${M.title}`, destroy: () => bag.destroy() };
}
