// Settings (#/admin/settings): what the server runs with, and where each setting came from, to be seen only
// (decision 3). Each shows its name and the variable it is set with on Unraid; a secret shows only whether it is set
// (decided 2026-12-01).
import { h } from '../../dom.js';
import { scope } from '../common.js';
import { badge } from './common.js';

/**
 * The environment variable a setting is set with: Navidrome's `ND_` and the name with its dots as underscores
 * (`Scanner.Schedule` → `ND_SCANNER_SCHEDULE`, as server/src/config.rs reads them); the gateway's own are already
 * that (`SONUS_R2_BUCKET`).
 */
export function envName(key) {
  const name = String(key ?? '');
  return /^SONUS_[A-Z0-9_]+$/.test(name) ? name : `ND_${name.replace(/\./g, '_').toUpperCase()}`;
}

export function settingsPanel(container, { UI, S, t, admin, guard, alive }) {
  const M = t.admin, bag = scope();
  const state = { groups: null, changedOnly: false };

  const intro = h('section', { class: 'cm-set cm-admin-settings', 'aria-label': M.settings },
    h('h2', { class: 'cm-set-title' }, M.settings),
    h('p', { class: 'cm-set-intro' }, M.settingsIntro));
  const filterRow = h('div', { class: 'cm-set-row' });
  intro.append(filterRow);
  const groupsBox = h('div', { class: 'cm-admin-setgroups' });
  container.append(intro, groupsBox);
  UI.createSwitch(filterRow, { label: M.onlyChanged, checked: false, onChange: e => { state.changedOnly = e.checked; draw(); } }, S);

  function value(item) {
    if (item.sensitive) return item.configured ? M.configured : M.notConfigured;
    const v = item.value;
    return v === null || v === undefined || v === '' ? '—' : String(v);
  }

  function draw() {
    if (!state.groups) return;
    const shown = state.groups
      .map(g => ({ ...g, items: (g.items ?? []).filter(i => !state.changedOnly || i.source !== 'default') }))
      .filter(g => g.items.length);
    if (!shown.length) {
      groupsBox.replaceChildren(h('section', { class: 'cm-set' }, h('p', { class: 'cm-set-status' }, M.noneChanged)));
      return;
    }
    groupsBox.replaceChildren(...shown.map(g => {
      const title = M.groups[g.id] ?? g.label ?? g.id;
      return h('section', { class: 'cm-set', 'aria-label': title },
        h('h2', { class: 'cm-set-title' }, title),
        h('ul', { class: 'cm-admin-list cm-admin-setlist' }, g.items.map(item => {
          const name = M.settingNames[item.key] ?? item.key;
          return h('li', { class: 'cm-admin-setting' },
            h('div', { class: 'cm-admin-setname' },
              h('strong', {}, name),
              h('code', { class: 'cm-admin-env', dir: 'ltr' }, envName(item.key))),
            h('div', { class: 'cm-admin-setvalue' },
              h('span', { class: item.sensitive ? 'cm-admin-secret' : 'cm-admin-val', dir: item.sensitive ? null : 'ltr' }, value(item)),
              badge(M.sources[item.source] ?? item.source, item.source === 'default' ? '' : 'accent')));
        })));
    }));
  }

  (async () => {
    groupsBox.replaceChildren(h('p', { class: 'cm-set-status', role: 'status' }, M.loading));
    let res;
    try { res = await guard(admin.config)(); } catch (err) {
      if (alive()) groupsBox.replaceChildren(h('p', { class: 'cm-login-error', role: 'alert' }, err.message));
      return;
    }
    if (!res || !alive()) return;
    state.groups = res.groups ?? [];
    draw();
  })();

  return { destroy: () => bag.destroy() };
}
