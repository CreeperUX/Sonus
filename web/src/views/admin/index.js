// Admin area shell (#/admin, #/admin/overview, #/admin/users, …): opens with the same in-memory web session gate as
// #/account, verifies live admin privileges against /sonus/v1/me, and mounts the active section. Non-admins never see
// management controls even if they type the hash directly.
//
// The shell holds what every section shares (docs/sonus-admin.md 6.3): the tabs, the scan bar at the top, and the
// event stream (/sonus/v1/events), open while an admin page is shown and closed when the view goes.
import { h, ic } from '../../dom.js';
import { scope } from '../common.js';
import { createAdminApi, createAuthApi } from '../../api/sonus.js';
import { sessionGate, sessionGuard } from '../twostep.js';
import { usersPanel } from './users.js';
import { overviewPanel } from './overview.js';
import { missingPanel } from './missing.js';
import { playersPanel } from './players.js';
import { playlistsPanel } from './playlists.js';
import { settingsPanel } from './settings.js';

/** The tabs, in the order decided 2026-12-01: 概览 · 用户 · 缺失文件 · 播放器 · 歌单 · 设置. */
const SECTIONS = [
  ['overview', overviewPanel],
  ['users', usersPanel],
  ['missing', missingPanel],
  ['players', playersPanel],
  ['playlists', playlistsPanel],
  ['settings', settingsPanel],
];

export function adminView(holder, route, ctx) {
  const t = ctx.t, A = t.acc, M = t.admin, bag = scope(), { UI, S } = ctx;
  const acc = ctx.adapter.account();
  const auth = createAuthApi(acc.server);
  const admin = createAdminApi(acc.server);
  // a server of phase 6 step 1 only (users, no `sonusAdmin` yet; the account routes say `sonusDeviceLogin`) keeps the
  // users page it had: the other sections, the scans and the event stream need step 2's routes (web/README.md)
  const extensions = ctx.adapter.extensions?.() ?? new Set();
  const full = extensions.has('sonusAdmin'), usersOnly = !full && extensions.has('sonusDeviceLogin');
  const sections = full ? SECTIONS : SECTIONS.filter(([id]) => id === 'users');
  const asked = (route.id || '').split('/')[0];
  const section = sections.some(([id]) => id === asked) ? asked : sections[0][0];

  holder.classList.add('cm-settings', 'cm-admin');
  const body = h('div', { class: 'cm-pad' }, h('h1', { class: 'cm-greeting' }, M.title), h('p', { class: 'cm-set-intro' }, full ? M.intro : M.introUsers));
  holder.append(body);
  const area = h('div', { class: 'cm-account' });
  body.append(area);

  let alive = true;
  let panelCleanup = null;
  let stream = null;
  // each mounted section's own life: over when it is swapped out (another gate, the password asked again), so an answer
  // that comes after says nothing on a page no longer there
  let panelSeq = 0;
  bag.add(() => {
    alive = false;
    closeStream();
    panelCleanup?.();
    panelCleanup = null;
  });

  const guard = sessionGuard(admin, { alive: () => alive, start: () => start() });

  // ------------------------------------------------ what the sections share: the events and the scan
  const listeners = new Set();
  const scanListeners = new Set();
  let scanState = null;
  const hub = {
    /** Each event of the stream, as (name, data); returns the way to stop listening. */
    on(fn) { listeners.add(fn); return () => listeners.delete(fn); },
    /** The scan's state, now and as it changes. */
    get scan() { return scanState; },
    onScan(fn) { scanListeners.add(fn); return () => scanListeners.delete(fn); },
    setScan,
  };
  function emit(name, data) {
    for (const fn of [...listeners]) {
      try { fn(name, data); } catch (e) { console.error(e); }
    }
  }
  /**
   * The scan's state. `askedAt`: when a state from a request (`GET /scan`, the answer to `POST /scan`) was asked for;
   * the stream's word, when it came after that, is the newer one and stays.
   */
  let streamSaidAt = 0;
  function setScan(status, askedAt) {
    if (!status || typeof status !== 'object') return;
    if (askedAt === undefined) streamSaidAt = Date.now();
    else if (streamSaidAt > askedAt) return;
    scanState = status;
    drawScanBar();
    for (const fn of [...scanListeners]) {
      try { fn(status); } catch (e) { console.error(e); }
    }
  }
  function closeStream() {
    stream?.close();
    stream = null;
  }
  function openStream() {
    closeStream();
    stream = admin.events({
      onEvent: (name, data) => {
        if (!alive) return;
        if (name === 'serverInfo') setScan(data?.scan);
        else if (name === 'scanStatus') setScan(data);
        else if (name === 'resync') {
          // events were lost, the scan's end perhaps among them: its state is asked for again
          const askedAt = Date.now();
          guard(admin.scanStatus)().then(s => { if (alive && s) setScan(s, askedAt); }).catch(() => {});
        } else if (name === 'sessionRevoked') {
          // the stream outlived the token it opened with: it opens again with the session as it is now (api/sonus.js)
          if (data?.reason === 'expired') return;
          // deleted, demoted, or signed out by a password change: ask again
          closeStream();
          auth.forget();
          start();
          return;
        }
        emit(name, data);
      },
      // the session is gone (401) or no longer an admin's (403): the gate and the check of /me say which
      onAuthError: () => { if (alive) start(); },
    });
  }

  // a line at the top while a scan runs (docs/sonus-admin.md 6.4): what it has done so far, gone when it ends. Its start
  // and end are said once to a screen reader (the counts as they go are not)
  const scanBar = h('div', { class: 'cm-admin-scanbar', hidden: '' });
  const scanSaid = h('p', { class: 'ui-visually-hidden', role: 'status' });
  let scanProgress = null, scanWas = null;
  function drawScanBar() {
    const s = scanState;
    const running = !!s?.scanning;
    if (scanWas !== null && running !== scanWas) scanSaid.textContent = running ? (s.scanType === 'full' ? M.scanningFull : M.scanning) : M.scanEnded;
    scanWas = running;
    if (!running) {
      scanBar.hidden = true;
      return;
    }
    const label = `${s.scanType === 'full' ? M.scanningFull : M.scanning} · ${M.scanProgress(s.count ?? 0, s.folderCount ?? 0)}`;
    if (!scanProgress) scanProgress = UI.createProgress(scanBar, { label, value: null }, S);
    else scanProgress.update({ label });
    scanBar.hidden = false;
  }

  function clearPanel() {
    panelSeq++;
    panelCleanup?.();
    panelCleanup = null;
  }

  function start() {
    clearPanel();
    closeStream();
    area.replaceChildren();
    scanProgress = null;
    scanBar.replaceChildren();
    scanBar.hidden = true;
    // a server that speaks /sonus/v1 says so (docs/sonus-admin.md 3.1); any other gets no admin area
    if (!full && !usersOnly) {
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
    const topActions = h('div', { class: 'cm-admin-top-actions' });
    // the old interface stays at /app/ until it is retired (decision 2): the switch that retires it hides the link
    if (me.isAdmin && boot && !boot.legacyRetired) {
      topActions.append(h('a', { class: 'cm-linkbtn cm-admin-legacy', href: `${admin.server}/app/`, target: '_blank', rel: 'noopener' }, ic('external'), h('span', {}, M.legacyUi)));
    }
    topActions.append(h('a', { class: 'cm-linkbtn', href: '#/account' }, h('span', {}, t.account)));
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

    const nav = h('nav', { class: 'cm-admin-nav', 'aria-label': M.nav },
      sections.map(([id]) => h('a', { class: 'cm-admin-tab', href: `#/admin/${id}`, 'aria-current': id === section ? 'page' : null }, M[id])));
    const stage = h('div', { class: 'cm-admin-stage' });
    area.append(nav, scanSaid, scanBar, stage);
    if (full) {
      openStream();
      // the scan's state before the stream's first word (and on a server whose stream is slow to come)
      const askedAt = Date.now();
      guard(admin.scanStatus)().then(s => { if (alive && s) setScan(s, askedAt); }).catch(() => {});
    }

    const panel = sections.find(([id]) => id === section)[1];
    const seq = ++panelSeq;
    const mounted = panel(stage, { UI, S, t, ctx, auth, admin, me, boot, guard, alive: () => alive && seq === panelSeq, hub });
    panelCleanup = mounted?.destroy ?? null;
  }

  start();
  return { title: `${M[section]} · ${M.title}`, destroy: () => bag.destroy() };
}
