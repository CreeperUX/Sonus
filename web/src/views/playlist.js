// A playlist: liked songs, the whole library, one of yours (reorder by dragging or Alt + ↑ ↓; the server confirms the
// order) or one whose songs you cannot change (another user's, or a smart playlist, which shows its rules in words).
import { h, longDuration } from '../dom.js';
import { parseRules, describe } from '../smart.js';
import { scope, tint, hero, actionRow, stickyBar, trackList } from './common.js';
import { rowKeys } from '../api/queue.js';

export function playlistView(holder, route, ctx) {
  const t = ctx.t, bag = scope();
  let p = ctx.playlist(route.id);
  if (!p) { holder.append(h('p', { class: 'cm-pad' }, t.noResults(route.id))); return null; }
  tint(holder, ctx.playlistColor(p));
  holder.classList.add('cm-tinted');
  const own = p.kind === 'user';
  let smart = null, gone = false; // a smart playlist's rules, once the server has said them
  const kind = p.smart ? t.kindSmart : p.kind === 'auto' ? t.kindAuto : p.kind === 'library' ? t.kindLibrary : t.kindPlaylist;
  const total = () => p.trackIds.reduce((s, id) => s + (ctx.track(id)?.duration ?? 0), 0);
  const metaText = h('span', {}, `${t.nSongs(p.trackIds.length)}，${t.about(longDuration(total(), t))}`);
  const { titleEl } = hero(holder, ctx, bag, {
    kind, title: p.name, art: ctx.playlistArt(p), tintAlbum: ['liked', 'library'].includes(p.kind) ? null : ctx.track(p.trackIds[0])?.albumId, placeholder: p.kind === 'liked' ? 'heart-filled' : p.kind === 'library' ? 'library' : 'playlist',
    description: p.description, meta: [h('span', { class: 'cm-meta-strong' }, p.owner ?? ctx.adapter.account().user), metaText],
  });
  stickyBar(holder, ctx, bag, titleEl, { title: p.name, kind: 'playlist', id: p.id });

  const body = h('div', { class: 'cm-body' });
  holder.append(body);
  let filter = '', sorted = false;
  // the places of the rows in the playlist: all of them, or those the filter leaves
  let places = [], keys = [];
  function visible() {
    const all = rowKeys(p.trackIds);
    places = p.trackIds.map((_, i) => i);
    if (filter) places = places.filter(i => { const x = ctx.track(p.trackIds[i]); return [x.title, x.artist, x.album].some(s => s.toLowerCase().includes(filter)); });
    keys = places.map(i => all[i]);
    return places.map(i => p.trackIds[i]);
  }

  const ref = { type: 'playlist', id: p.id };
  const menu = () => ctx.pageMenu(ref, { editable: smart ? smart.editable : true }), onMenu = item => ctx.onRefMenu(ref, item);
  const row = actionRow(ctx, bag, { kind: 'playlist', id: p.id, label: p.name, ids: () => p.trackIds, menu, onMenu });
  // find in playlist (Spotify's search-in-playlist), at the row's end
  // Edit playlist (yours only): rows can be selected, and the row menu then acts on every selected song
  // (remove from this playlist, add to another, queue). Done clears the selection.
  if (own) {
    const editBtn = bag.add(ctx.UI.createToggleButton(row.root, { label: t.editPlaylist, icon: 'edit', variant: 'ghost', pressed: false,
      onPressedChange: e => {
        editBtn.update({ pressed: e.pressed });
        holder.toggleAttribute('data-editing', e.pressed);
        list.update(e.pressed ? { selectable: 'multiple' } : { selectable: false, selected: [] });
        list.list.table.update({ selectOnClick: e.pressed }); // the media list sets click-to-select only when it is created
      } }, ctx.S));
    editBtn.element.classList.add('cm-edit-toggle', 'cm-action-text');
  }
  if (p.smart) ctx.adapter.playlistReload?.(p.id).catch(() => { /* the songs of before */ });
  if ((p.smart || (p.kind === 'auto' && p.mine)) && ctx.adapter.canEditSmart?.()) {
    ctx.adapter.smartRules(p.id).then(s => {
      if (gone) return;
      smart = s;
      holder.querySelector('.cm-hero-kind').textContent = t.kindSmart;
      let words; try { words = describe(parseRules(s.rules), t.smart, id => ctx.playlist(id)?.name ?? t.smart.goneList); } catch { words = s.rules; }
      titleEl.after(h('p', { class: 'cm-query' }, h('span', {}, t.smart.rules), h('span', { class: 'cm-query-words' }, words)));
      if (s.problem) body.prepend(h('p', { class: 'cm-smart-problem', role: 'status' }, t.smart.problem(s.problem)));
      if (!s.editable) return;
      const b = bag.add(ctx.UI.createButton(row.root, { label: t.smart.edit, icon: 'edit', variant: 'ghost', onClick: () => onMenu({ id: 'rules' }) }, ctx.S));
      b.element.classList.add('cm-action-text');
      row.root.insertBefore(b.element, tools);
    }).catch(() => { /* the playlist plays all the same */ });
  }
  const tools = h('div', { class: 'cm-actions-end' });
  // (a phone has the field under the row, once it is asked for)
  const finder = bag.add(ctx.UI.createToggleButton(row.root, { label: t.findInPlaylist, icon: 'search', iconOnly: true, variant: 'ghost', pressed: false,
    onPressedChange: e => { finder.update({ pressed: e.pressed }); row.root.toggleAttribute('data-finding', e.pressed); if (e.pressed) find.focus(); else if (filter) { find.input.value = ''; find.input.dispatchEvent(new Event('input', { bubbles: true })); } } }, ctx.S));
  finder.element.classList.add('cm-action-icon', 'cm-phone-only');
  const find = bag.add(ctx.UI.createSearchField(tools, { label: t.findInPlaylist, hideLabel: true, placeholder: t.findInPlaylist, onInput: e => { filter = e.value.trim().toLowerCase(); list.setIds(visible()); list.list.update({ reorderable: own && !filter && !sorted }); } }, ctx.S));
  row.root.append(tools);
  body.append(row.root);

  const list = trackList(body, ctx, bag, {
    kind: 'playlist', id: p.id, playlistId: p.id, ids: visible(), rows: () => ({ places, keys }), numbered: true, label: p.name,
    virtual: p.trackIds.length > 600 ? { height: 'calc(100dvh - 15rem)' } : false, // a whole media library: only the rows in view
    columns: ['index', 'title', 'album', 'added', 'like', 'duration'],
    empty: { title: t.emptyPlaylist, message: t.emptyPlaylistMsg },
    onSortChange: e => { sorted = !!e; list.list.update({ reorderable: own && !filter && !sorted }); },
    onReorder: own ? e => ctx.run(ctx.adapter.playlistMove(p.id, e.from, e.before)) : undefined, // shown only once the server confirms
  });
  if (!own) list.list.update({ reorderable: false });
  bag.add(ctx.on('playlists', () => {
    const next = ctx.playlist(p.id);
    if (!next) return;
    const changed = next.trackIds.join() !== p.trackIds.join(), renamed = next.name !== p.name;
    p = next;
    if (renamed) { titleEl.textContent = p.name; }
    if (changed) { list.setIds(visible(), { changed: true }); metaText.textContent = `${t.nSongs(p.trackIds.length)}，${t.about(longDuration(total(), t))}`; }
  }));
  return { title: p.name, revealCurrent: () => list.revealCurrent(), destroy: () => { gone = true; bag.destroy(); } };
}
