// The editor of smart playlists (#/smart/new, #/smart/<id>): a name, conditions, an order and a number, and what they
// pick now, worked out by the server without saving anything. Everything goes through a model (../smart.js); a rule the
// editor does not know is shown as it is and saved as it is.
import { h, ic, longDuration } from '../dom.js';
import { scope, trackList } from './common.js';
import { FIELDS, OPS, SORTS, DESCENDING, fieldOf, newRule, newModel, keepValue, parseRules, writeRules, lacks, boundsOf, isReady, rulesOf } from '../smart.js';

const PREVIEW_AFTER = 450; // ms without a change
const SHOWN = 50;          // songs of the preview
/** What was not saved when the page was left, and what it was before, by playlist ('new': a new one): kept until this tab is closed. */
const drafts = new Map();

export function smartView(holder, route, ctx) {
  const t = ctx.t, w = t.smart, UI = ctx.UI, bag = scope(), isNew = route.id === 'new' || !route.id, key = isNew ? 'new' : route.id;
  let alive = true, view = null;
  bag.add(() => { alive = false; });
  holder.classList.add('cm-settings', 'cm-smart');
  const body = h('div', { class: 'cm-pad' }, h('h1', { class: 'cm-greeting' }, isNew ? w.newTitle : w.editTitle));
  holder.append(body);
  const status = h('p', { class: 'cm-set-status', role: 'status' });
  body.append(status);
  const stop = text => { status.textContent = text; if (!isNew) body.append(h('p', {}, h('a', { href: `#/playlist/${encodeURIComponent(key)}` }, w.back))); };

  if (!ctx.adapter.canEditSmart?.()) stop(w.unsupported);
  else if (isNew) view = editor(body, status, { model: newModel(), name: '', comment: '', public: false });
  else {
    status.textContent = w.loading;
    ctx.adapter.smartRules(key).then(s => {
      if (!alive) return;
      if (!s.editable) { stop(s.readOnly === 'file' ? w.fromFile : w.othersOwn); return; }
      let model; try { model = parseRules(s.rules); } catch { model = newModel(); }
      view = editor(body, status, { model, name: s.name, comment: s.comment, public: s.public }, s.problem);
    }, err => { if (alive) stop(err.message); });
  }

  function editor(body, status, start, problem) {
    // what was changed last time goes on from what the playlist is now, not from what it was then
    const kept = drafts.get(key), form = structuredClone(start), same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
    if (kept) for (const k of Object.keys(form)) if (!same(kept.form[k], kept.from[k])) form[k] = structuredClone(kept.form[k]);
    const { model } = form;
    // the rules were changed here and elsewhere: said until one of them has won
    const older = !!kept && !same(kept.form.model, kept.from.model) && !same(kept.from.model, start.model) && !same(kept.form.model, start.model), from = older ? { ...start, model: kept.from.model } : start;
    let dirty = !!kept, saving = false, timer = 0, asking = null;
    status.textContent = w.intro;
    if (kept) {
      const note = h('div', { class: 'cm-smart-draft', role: 'status' }, h('span', {}, older ? w.draftOlder : w.draft));
      bag.add(UI.createButton(note, { label: w.discard, variant: 'ghost', onClick: () => { dirty = false; drafts.delete(key); ctx.refreshView(); } }, ctx.S));
      body.append(note);
    } else if (problem) body.append(h('p', { class: 'cm-smart-problem' }, w.problem(problem)));
    const section = title => { const s = h('section', { class: 'cm-set', 'aria-label': title }, h('h2', { class: 'cm-set-title' }, title)); body.append(s); return s; };
    const changed = () => { dirty = true; ask(); };

    // ------------------------------------------------ the name
    const about = section(w.about);
    const name = bag.add(UI.createTextField(about, { label: w.name, value: form.name, required: true, maxLength: 200, onInput: e => { form.name = e.value; dirty = true; name.update({ value: form.name, error: null }); } }, ctx.S));
    bag.add(UI.createTextField(about, { label: w.comment, value: form.comment, maxLength: 1000, optional: true, onInput: e => { form.comment = e.value; dirty = true; } }, ctx.S));
    const shared = bag.add(UI.createSwitch(about, { label: w.public, checked: form.public, onChange: e => { form.public = e.checked; dirty = true; shared.update({ checked: e.checked }); } }, ctx.S));

    // ------------------------------------------------ the conditions
    const conditions = section(w.conditions), rows = new Map(); // node → its row's { check }
    const names = nameLists(conditions);
    const none = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' }, w.noRules);
    list(conditions, model, 0);
    conditions.append(none);

    /** The conditions of the model or of a group: all or any, one row each, and buttons for more. */
    function list(into, group, depth) {
      const matchName = depth ? w.groupLead : w.matchLead;
      const lead = h('div', { class: 'cm-smart-match' }, h('span', { 'aria-hidden': 'true' }, matchName));
      bag.add(UI.createSegmented(lead, { label: matchName, value: group.match, options: ['all', 'any'].map(value => ({ value, label: w.match[value] })),
        onChange: e => { group.match = e.value; changed(); } }, ctx.S));
      const ul = h('ul', { class: 'cm-smart-rules' }), more = h('div', { class: 'cm-smart-more' });
      into.append(lead, ul, more);
      const add = node => { group.rules.push(node); const r = row(ul, group, node, depth); none.hidden = true; changed(); r.focus(); };
      const addButton = bag.add(UI.createButton(more, { label: w.addRule, icon: 'plus', variant: 'secondary', onClick: () => add(newRule()) }, ctx.S));
      if (depth === 0) bag.add(UI.createButton(more, { label: w.addGroup, icon: 'plus', variant: 'ghost', onClick: () => add({ kind: 'group', match: group.match === 'all' ? 'any' : 'all', rules: [newRule()] }) }, ctx.S));
      ul._add = addButton; // where the focus goes when the last row of the list is removed
      for (const node of group.rules) row(ul, group, node, depth);
    }
    function row(ul, group, node, depth) {
      const li = h('li', { class: 'cm-smart-rule', 'data-kind': node.kind }), own = scope();
      ul.append(li);
      const remove = () => {
        const next = li.nextElementSibling ?? li.previousElementSibling;
        group.rules.splice(group.rules.indexOf(node), 1);
        for (const n of node.kind === 'group' ? rulesOf(node.rules) : [node]) rows.delete(n);
        own.destroy(); li.remove(); changed();
        (next?.querySelector('select, button, input') ?? ul._add.root).focus();
      };
      bag.add(() => own.destroy());
      const removeButton = label => own.add(UI.createIconButton(li, { label, icon: 'close', onClick: remove }, ctx.S)).root.classList.add('cm-smart-remove');
      if (node.kind === 'group') {
        const box = h('div', { class: 'cm-smart-group', role: 'group', 'aria-label': w.group });
        li.append(box); list(box, node, depth + 1); removeButton(w.removeGroup);
        return { focus: () => box.querySelector('.cm-smart-rules select, .cm-smart-rules button')?.focus() };
      }
      if (node.kind === 'raw') { li.append(h('div', { class: 'cm-smart-raw' }, h('code', { dir: 'ltr' }, JSON.stringify(node.rule)), h('span', {}, w.raw))); removeButton(w.removeRule); return { focus() {} }; }

      let parts = scope(), value = null; // the controls: made anew when the field or the operator changes
      own.add(() => parts.destroy());
      const draw = focus => {
        parts.destroy(); parts = scope(); li.replaceChildren();
        const f = fieldOf(node.field), slot = cls => { const s = h('div', { class: cls }); li.append(s); return s; };
        const turn = (field, op, at) => { node.value = keepValue(node, fieldOf(field), op); node.field = field; node.op = op; draw(at); changed(); };
        const field = parts.add(UI.createSelect(slot('cm-smart-field'), { label: w.field, hideLabel: true, value: f.id, presentation: 'auto',
          options: FIELDS.filter(x => !x.hidden || x.id === f.id).map(x => ({ value: x.id, label: w.fields[x.id], group: w.groups[x.group ?? 'song'] })), onChange: e => turn(e.value, OPS[fieldOf(e.value).type].includes(node.op) ? node.op : OPS[fieldOf(e.value).type][0], 'field') }, ctx.S));
        const op = parts.add(UI.createSelect(slot('cm-smart-op'), { label: w.op, hideLabel: true, value: node.op, presentation: 'auto',
          options: OPS[f.type].map(o => ({ value: o, label: w.ops[`${f.type}:${o}`] ?? w.ops[o] })), onChange: e => turn(node.field, e.value, 'op') }, ctx.S));
        value = valueControl(slot('cm-smart-value'), parts, f, node);
        parts.add(UI.createIconButton(li, { label: w.removeRule, icon: 'close', onClick: remove }, ctx.S)).root.classList.add('cm-smart-remove');
        if (focus) (focus === 'op' ? op : field).focus();
      };
      draw();
      rows.set(node, { check() { if (value?.unread?.()) return false; const what = lacks(node), { min, max } = boundsOf(node); value?.error({ empty: w.fillIn, range: w.fillRange, bounds: w.fillBounds(min, max) }[what] ?? null); return !what; }, focus: () => value?.focus() });
      return { focus: () => li.querySelector('select, button')?.focus() };
    }
    /** What cannot be read as a number: the field says so itself, and goes on showing what was typed. */
    function unread(...fields) { return () => fields.some(c => c.input.value.trim() && Number.isNaN(ctx.S.format.parseNumber(c.input.value))); }
    /** What a condition compares with. null: nothing to fill in. (An update of a field draws it anew: always with its value.) */
    function valueControl(into, parts, f, node) {
      const set = v => { node.value = v; one?.update({ value: v, error: null }); changed(); };
      const wrap = c => ({ error: error => c.update({ value: node.value, error }), focus: () => c.focus() });
      let one = null;
      if (f.type === 'flag' || node.op === 'isPresent' || node.op === 'isMissing') { into.remove(); return null; }
      if (f.type === 'text' || f.type === 'names') {
        one = parts.add(UI.createTextField(into, { label: w.value, hideLabel: true, value: node.value, maxLength: 500, onInput: e => set(e.value) }, ctx.S));
        if (names[f.id]) one.input.setAttribute('list', names[f.id]());
        return wrap(one);
      }
      if (f.type === 'playlist' || f.type === 'choice') {
        const options = f.type === 'choice' ? [...new Set(ctx.lib.trackList.map(x => x.suffix).filter(Boolean))].sort().map(v => ({ value: v, label: v.toUpperCase() }))
          : ctx.playlists.filter(p => !['liked', 'library'].includes(p.kind) && p.id !== key).map(p => ({ value: p.id, label: p.name }));
        if (node.value && !options.some(o => o.value === node.value)) options.unshift({ value: node.value, label: f.type === 'choice' ? String(node.value).toUpperCase() : w.goneList });
        one = parts.add(UI.createSelect(into, { label: w.value, hideLabel: true, value: node.value, options, placeholder: f.type === 'playlist' ? w.chooseList : undefined, presentation: 'auto', searchable: options.length > 12, onChange: e => set(e.value) }, ctx.S));
        return wrap(one);
      }
      if (f.type === 'date' && (node.op === 'after' || node.op === 'before')) {
        one = parts.add(UI.createDatePicker(into, { label: w.value, hideLabel: true, value: node.value, onChange: e => set(e.value) }, ctx.S));
        return wrap(one);
      }
      const days = f.type === 'date', { min, max } = boundsOf(node), number = (label, value, onInput) => parts.add(UI.createNumberField(into, { label, hideLabel: true, value, min: Number.isFinite(min) ? min : undefined, max: Number.isFinite(max) ? max : undefined, step: days ? 1 : f.step ?? 1,
        suffix: w.units[days ? 'days' : f.unit], onInput: e => onInput(e.value), onChange: e => onInput(e.value) }, ctx.S));
      if (node.op !== 'inTheRange') { one = number(w.value, node.value, v => { if (v !== node.value) set(v); }); return { ...wrap(one), unread: unread(one) }; }
      into.classList.add('cm-smart-range');
      const redraw = error => ends.forEach((end, i) => { if (!unread(end)()) end.update({ value: node.value[i], error: i ? null : error }); });
      const ends = [w.from, w.to].map((label, i) => {
        if (i) into.append(h('span', { 'aria-hidden': 'true' }, w.to));
        return number(label, node.value[i], v => { if (v === node.value[i]) return; node.value = node.value.map((x, j) => (j === i ? v : x)); redraw(null); changed(); });
      });
      return { error: redraw, unread: unread(...ends), focus: () => ends[node.value[0] === null ? 0 : 1].focus() };
    }

    // ------------------------------------------------ order and number
    const order = section(w.order), orderRow = h('div', { class: 'cm-smart-order' }), orderNote = h('p', { class: 'cm-set-status' });
    order.append(orderRow, orderNote);
    const sortOptions = [...(model.sort.by === 'custom' ? [{ value: 'custom', label: w.custom(model.sort.text) }] : []), ...Object.keys(SORTS).map(value => ({ value, label: w.sorts[value] }))], custom = model.sort;
    const sortBy = bag.add(UI.createSelect(orderRow, { label: w.sortBy, value: model.sort.by, options: sortOptions, presentation: 'auto', onChange: e => {
      model.sort = e.value === 'custom' ? custom : { by: e.value, descending: DESCENDING.has(e.value) };
      sortBy.update({ value: e.value }); syncOrder(); changed();
    } }, ctx.S));
    const directionBox = h('div', { class: 'cm-smart-direction' }); orderRow.append(directionBox);
    const direction = bag.add(UI.createSelect(directionBox, { label: w.direction, value: 'up', options: [{ value: 'up', label: w.up }, { value: 'down', label: w.downward }], presentation: 'auto',
      onChange: e => { model.sort = { ...model.sort, descending: e.value === 'down' }; direction.update({ value: e.value }); changed(); } }, ctx.S));
    const limit = bag.add(UI.createSelect(orderRow, { label: w.limit, value: model.limit?.kind ?? 'none', options: ['none', 'songs', 'percent'].map(value => ({ value, label: w.limits[value] })), presentation: 'auto', onChange: e => {
      model.limit = e.value === 'none' ? null : { kind: e.value, n: e.value === 'songs' ? 50 : 10 };
      if (!model.limit) model.offset = 0; // (it counts with a number only)
      limit.update({ value: e.value }); syncOrder(); changed();
    } }, ctx.S));
    const limitBox = h('div', { class: 'cm-smart-limit' }); orderRow.append(limitBox);
    const limitN = bag.add(UI.createNumberField(limitBox, { label: w.limitN, value: null, min: 1, step: 1, onInput: e => setLimit(e.value), onChange: e => setLimit(e.value) }, ctx.S));
    const setLimit = n => { if (!model.limit || n === model.limit.n) return; model.limit = { ...model.limit, n: n === null ? null : Math.round(n) }; limitN.update({ value: model.limit.n, error: null }); changed(); };
    function syncOrder() {
      directionBox.hidden = ['random', 'custom'].includes(model.sort.by);
      direction.update({ value: model.sort.descending ? 'down' : 'up' });
      limitBox.hidden = !model.limit;
      if (model.limit) limitN.update({ value: model.limit.n, max: model.limit.kind === 'percent' ? 100 : 100000, suffix: w.units[model.limit.kind] });
      orderNote.textContent = [model.sort.by === 'random' ? w.randomNote : '', model.limit && model.offset ? w.offsetNote(model.offset) : '', model.refreshDelay ? w.refreshNote(model.refreshDelay) : ''].filter(Boolean).join(' ');
    }
    syncOrder();

    // ------------------------------------------------ save, or not
    const failed = h('p', { class: 'cm-login-error', role: 'alert', hidden: '' }), actions = h('div', { class: 'cm-login-actions cm-smart-actions' });
    body.append(failed, actions);
    const saveButton = bag.add(UI.createButton(actions, { label: w.save, variant: 'primary', onClick: save }, ctx.S));
    const leave = () => { dirty = false; drafts.delete(key); ctx.go(isNew ? '/library/playlists' : `/playlist/${encodeURIComponent(key)}`, { replace: true }); };
    bag.add(UI.createButton(actions, { label: w.cancel, variant: 'ghost', onClick: async () => { if (!dirty || await UI.confirm({ title: w.discardTitle, confirmLabel: w.discard, cancelLabel: w.cancel, danger: true }, ctx.S)) leave(); } }, ctx.S));
    async function save() {
      if (saving) return;
      failed.hidden = true;
      const wrong = [...rows.values()].filter(r => !r.check()), empty = !rulesOf(model.rules).length;
      none.hidden = !empty;
      if (!form.name.trim()) { name.update({ value: form.name, error: w.nameNeeded }); name.focus(); return; }
      if (empty) { conditions.querySelector('.cm-smart-more button').focus(); return; }
      if (wrong.length) { wrong[0].focus(); return; }
      const most = model.limit?.kind === 'percent' ? 100 : Infinity;
      if (model.limit && unread(limitN)()) { limitN.focus(); return; }
      if (model.limit && !(model.limit.n > 0 && model.limit.n <= most)) { limitN.update({ value: model.limit.n, error: model.limit.n === null ? w.fillIn : w.fillBounds(1, most) }); limitN.focus(); return; }
      saving = true; saveButton.update({ busy: true });
      try {
        // of one that is there, only what was changed here: the rest may have been changed elsewhere meanwhile
        const said = { name: form.name.trim(), comment: form.comment, public: form.public, rules: isNew || !same(model, start.model) ? writeRules(model) : undefined };
        if (!isNew) for (const k of ['name', 'comment', 'public']) if (said[k] === start[k]) delete said[k];
        const p = await ctx.adapter.smartSave({ id: isNew ? undefined : key, ...said });
        dirty = false; drafts.delete(key);
        UI.toast({ kind: 'ok', message: w.saved(p.name) }, ctx.S);
        if (alive) ctx.go(`/playlist/${encodeURIComponent(p.id)}`, { replace: true });
      } catch (err) {
        if (alive) { failed.textContent = err.message; failed.hidden = false; }
      } finally { saving = false; if (alive) saveButton.update({ busy: false }); }
    }

    // ------------------------------------------------ what they pick now
    const preview = section(w.preview), said = h('p', { class: 'cm-set-status', role: 'status' }), songs = h('div', { class: 'cm-smart-songs' });
    preview.append(said, songs);
    let shown = null;
    function show(ids) {
      if (!ids.length) { songs.hidden = true; return; }
      songs.hidden = false;
      if (shown) { shown.setIds(ids); return; }
      shown = trackList(songs, ctx, bag, { kind: 'library', id: 'smart-preview', ids, numbered: true, label: w.preview, columns: ['index', 'title', 'album', 'duration'], sortable: false, contextIds: () => shown?.ids ?? ids });
    }
    /** Asks the server what the rules pick, once nothing has changed for a moment; the last question wins. */
    function ask(after = PREVIEW_AFTER) {
      clearTimeout(timer); asking?.abort(); asking = null;
      if (!isReady(model)) { said.textContent = w.previewWait; show([]); return; }
      said.textContent = w.previewing;
      timer = setTimeout(async () => {
        const mine = asking = new AbortController();
        try {
          const p = await ctx.adapter.smartPreview({ id: isNew ? undefined : key, rules: writeRules(model) }, mine.signal);
          if (!alive || asking !== mine) return;
          said.textContent = [w.previewCount(p.count, longDuration(p.duration, t)), p.count > SHOWN ? w.previewFirst(SHOWN) : ''].filter(Boolean).join(' ');
          show(p.trackIds.slice(0, SHOWN));
        } catch (err) { if (alive && asking === mine && err?.name !== 'AbortError') { said.textContent = err.message; show([]); } }
      }, after);
    }
    ask(0);
    bag.add(() => { clearTimeout(timer); asking?.abort(); if (dirty) drafts.set(key, structuredClone({ form, from })); });
    return { name };
  }

  /** The library's own genres, artists and albums, to complete what is typed: one <datalist> each, made when first used. */
  function nameLists(into) {
    const made = new Map(), id = `smart-${Math.random().toString(36).slice(2, 8)}`;
    const make = (kind, values) => () => {
      if (!made.has(kind)) {
        made.set(kind, `${id}-${kind}`);
        into.append(h('datalist', { id: `${id}-${kind}` }, [...new Set(values())].filter(v => v && v !== '—').sort((a, b) => a.localeCompare(b, ctx.prefs.locale)).map(value => h('option', { value }))));
      }
      return made.get(kind);
    };
    return { genre: make('genre', () => ctx.lib.trackList.map(x => x.genre)), artist: make('artist', () => ctx.lib.artistList.map(x => x.name)), albumartist: make('artist', () => ctx.lib.artistList.map(x => x.name)), album: make('album', () => ctx.lib.albumList.map(x => x.title)) };
  }
  // staysOpen: the library changing under it is no reason to draw what somebody is filling in anew
  return { title: isNew ? w.newTitle : w.editTitle, staysOpen: true, destroy: () => bag.destroy() };
}
