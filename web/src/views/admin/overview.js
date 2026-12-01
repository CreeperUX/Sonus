// Overview (#/admin, #/admin/overview): the library and its scans, the counts, the server, and what is playing
// (docs/sonus-admin.md 6.3; what it shows decided 2026-12-01). It refreshes itself when the server says something
// changed: nothing on it is selected or typed into that a refresh would drop.
import { h, longDuration } from '../../dom.js';
import { scope } from '../common.js';

export function overviewPanel(container, { UI, S, t, admin, guard, alive, hub }) {
  const M = t.admin, L = t.login, bag = scope();
  const state = { system: null, library: null, playing: [], renaming: false, loadedAt: 0 };
  let loadToken = 0, refreshTimer = 0;
  bag.add(() => clearTimeout(refreshTimer));

  // ------------------------------------------------ the library and its scans
  const libSec = h('section', { class: 'cm-set cm-admin-overview', 'aria-label': M.library });
  const libTitle = h('h2', { class: 'cm-set-title' }, M.library);
  const libHead = h('div', { class: 'cm-admin-head' }, libTitle);
  const libFacts = h('dl', { class: 'cm-facts cm-admin-libfacts' });
  const renameBox = h('div', { class: 'cm-admin-editor', hidden: '' });
  const scanRow = h('div', { class: 'cm-set-row cm-set-buttons cm-admin-scan' });
  const scanNote = h('p', { class: 'cm-set-status', role: 'status', hidden: '' });
  const cards = h('dl', { class: 'cm-admin-cards' });
  const totals = h('p', { class: 'cm-set-status cm-admin-totals' });
  libSec.append(libHead, libFacts, renameBox, scanRow, scanNote, cards, totals);

  const serverSec = h('section', { class: 'cm-set', 'aria-label': M.server }, h('h2', { class: 'cm-set-title' }, M.server));
  const serverFacts = h('dl', { class: 'cm-facts' });
  serverSec.append(serverFacts);

  const playingSec = h('section', { class: 'cm-set', 'aria-label': M.nowPlaying }, h('h2', { class: 'cm-set-title' }, M.nowPlaying));
  const playingList = h('ul', { class: 'cm-admin-list' });
  playingSec.append(playingList);
  container.append(libSec, serverSec, playingSec);

  // made once, so a refresh (they follow the events) does not take the focus from it
  const renameBtn = UI.createButton(libHead, { label: M.rename, icon: 'edit', variant: 'ghost', onClick: () => openRename() }, S);
  const quick = UI.createButton(scanRow, { label: M.quickScan, icon: 'refresh', variant: 'primary', onClick: () => scan(false) }, S);
  const full = UI.createButton(scanRow, { label: M.fullScan, variant: 'secondary', onClick: () => scan(true) }, S);

  const fact = (k, v) => h('div', {}, h('dt', {}, k), h('dd', {}, v));
  const rel = v => (v ? S.format.relative(Date.parse(v)) : M.neverScanned);

  function drawLibrary() {
    const lib = state.library;
    libTitle.textContent = lib?.name || M.library;
    renameBtn.element.hidden = !lib || state.renaming;
    libFacts.replaceChildren(
      fact(M.libraryPath, h('span', { dir: 'ltr' }, lib?.path ?? '—')),
      fact(M.lastScan, lib ? rel(lib.lastScanAt) : '—'));
    drawScan();
  }

  function drawScan() {
    const s = hub.scan;
    const running = !!s?.scanning;
    quick.update({ disabled: running });
    full.update({ disabled: running });
    const error = !running && s?.error ? M.scanError(s.error) : '';
    scanNote.textContent = error;
    scanNote.hidden = !error;
  }

  function drawCounts() {
    const st = state.system?.stats ?? {};
    const n = v => (typeof v === 'number' ? S.format.integer(v) : '—');
    // decided 2026-12-01: songs, albums, artists, playlists, users, missing files; players get no card
    cards.replaceChildren(...[
      [M.songs, st.songs], [M.albums, st.albums], [M.artists, st.artists],
      [M.playlists, st.playlists], [M.users, st.users], [M.missingFiles, st.missingFiles],
    ].map(([label, value]) => h('div', { class: 'cm-admin-card' }, h('dt', {}, label), h('dd', {}, n(value)))));
    const lib = state.library;
    totals.textContent = lib ? M.totals(S.format.bytes(lib.totalSize ?? 0), longDuration(lib.totalDuration ?? 0, t)) : '';
  }

  function drawServer() {
    const sys = state.system;
    if (!sys) { serverFacts.replaceChildren(); return; }
    const uptime = (sys.uptimeSeconds ?? 0) + Math.floor((Date.now() - state.loadedAt) / 1000);
    const policy = sys.twoFactorMode === 'required' ? M.policyRequired : sys.twoFactorMode === 'off' ? M.policyOff : M.policyOptional;
    serverFacts.replaceChildren(
      fact(M.version, h('span', { dir: 'ltr' }, sys.version ?? '—')),
      fact(M.uptime, M.since(uptime)),
      fact(M.twoFactorPolicy, policy),
      fact(M.renditions, sys.renditions?.enabled ? M.on : M.off),
      fact(M.mirror, sys.mirror?.enabled ? M.on : M.off));
  }

  function drawPlaying() {
    const items = state.playing;
    if (!items.length) {
      playingList.replaceChildren(h('li', { class: 'cm-set-status cm-admin-empty' }, M.nobodyPlaying));
      return;
    }
    // as decided 2026-12-01: user, song (title — artist), album, player, minutes ago
    playingList.replaceChildren(...items.map(p => h('li', { class: 'cm-admin-row' },
      h('div', { class: 'cm-admin-main' },
        h('div', { class: 'cm-admin-ident' },
          h('strong', { class: 'cm-admin-name' }, p.userName || '—'),
          h('span', { class: 'cm-admin-song' }, [p.title, p.artist].filter(Boolean).join(' — ') || '—')),
        h('p', { class: 'cm-set-status cm-admin-meta' }, [p.album, p.playerName || p.client, M.minutesAgo(p.minutesAgo ?? 0)].filter(Boolean).join(' · '))))));
  }

  async function load() {
    const seq = ++loadToken, askedAt = Date.now();
    let system, library, playing;
    try {
      [system, library, playing] = await Promise.all([guard(admin.system)(), guard(admin.library)(), guard(admin.nowPlaying)()]);
    } catch (err) {
      if (seq !== loadToken || !alive()) return;
      cards.replaceChildren();
      totals.replaceChildren(h('span', { class: 'cm-login-error', role: 'alert' }, err.message));
      return;
    }
    if (seq !== loadToken || !alive() || !system || !library) return;
    Object.assign(state, { system, library, playing: playing?.items ?? [], loadedAt: Date.now() });
    if (system.scan) hub.setScan(system.scan, askedAt);
    drawLibrary();
    drawCounts();
    drawServer();
    drawPlaying();
  }

  /** Events come in bursts (a scan's end, a batch of deletes): one refresh for them. */
  function refreshSoon() {
    clearTimeout(refreshTimer);
    refreshTimer = setTimeout(() => { if (alive()) load(); }, 400);
  }

  bag.add(hub.on(name => {
    if (['libraryUpdated', 'resourceChanged', 'nowPlaying', 'resync'].includes(name)) refreshSoon();
  }));
  let wasScanning = !!hub.scan?.scanning;
  bag.add(hub.onScan(s => {
    drawScan();
    // a scan that ended has new counts and a new last-scan time
    if (wasScanning && !s.scanning) refreshSoon();
    wasScanning = !!s.scanning;
  }));

  async function scan(isFull) {
    if (isFull && !await UI.confirm({ title: M.fullScan, message: M.fullScanConfirm, confirmLabel: M.fullScanStart }, S)) return;
    const button = isFull ? full : quick;
    button.update({ busy: true });
    const askedAt = Date.now();
    try {
      const status = await guard(admin.startScan)({ full: isFull });
      if (!alive()) return;
      if (status) hub.setScan(status, askedAt);
      UI.toast({ kind: 'ok', message: M.scanStarted }, S);
    } catch (err) {
      if (alive()) UI.toast({ kind: 'fail', message: err.message }, S);
    }
    if (alive()) { button.update({ busy: false }); drawScan(); }
  }

  function openRename() {
    state.renaming = true;
    drawLibrary();
    renameBox.hidden = false;
    renameBox.replaceChildren();
    const form = h('form', { class: 'cm-login-form cm-admin-form', novalidate: '' });
    renameBox.append(form);
    const field = UI.createTextField(form, { label: M.libraryName, value: state.library?.name ?? '', name: 'library-name', autocomplete: 'off', maxLength: 255 }, S);
    const alert = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' });
    const btns = h('div', { class: 'cm-login-actions' });
    form.append(alert, btns);
    const save = UI.createButton(btns, { label: M.save, variant: 'primary', type: 'submit' }, S);
    UI.createButton(btns, { label: L.cancel, variant: 'ghost', onClick: () => closeRename() }, S);
    form.addEventListener('submit', async e => {
      e.preventDefault();
      alert.hidden = true;
      const name = field.value.trim();
      if (!name) { alert.textContent = M.nameRequired; alert.hidden = false; field.input.focus(); return; }
      save.update({ busy: true });
      try {
        const updated = await guard(admin.renameLibrary)(name);
        if (!updated || !alive()) return;
        state.library = { ...state.library, ...updated };
        closeRename();
        UI.toast({ kind: 'ok', message: M.libraryRenamed(updated.name) }, S);
      } catch (err) {
        if (!form.isConnected) return;
        alert.textContent = err.message;
        alert.hidden = false;
        save.update({ busy: false });
      }
    });
    field.input.focus();
  }
  function closeRename() {
    state.renaming = false;
    renameBox.hidden = true;
    renameBox.replaceChildren();
    drawLibrary();
    renameBtn.focus();
  }

  drawLibrary();
  drawCounts();
  drawPlaying();
  load();
  return { destroy: () => bag.destroy() };
}
