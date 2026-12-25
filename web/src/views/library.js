// The music library as pages (#/library/playlists | albums | artists | songs): what the sidebar lists on a wide
// window, laid out for the main view as grids. On a phone this is the "Library" tab, and has that list itself. Albums and artists are virtual grids, the songs a virtual list, so a large library costs nothing extra.
import { h, ic } from '../dom.js';
import { scope, mediaCard, trackList, chips, cardGrid } from './common.js';
import { createMenu, libraryList, KINDS as FILTERS } from '../shell/library.js';

const KINDS = ['playlists', 'albums', 'artists', 'songs'];

/** A phone's: the title and +, the kinds, finding and sorting, then one list. The kind is in the address, and kept. */
function phoneLibrary(holder, route, ctx) {
  const t = ctx.t, bag = scope();
  holder.classList.add('cm-libpage', 'cm-lib', 'cm-lib-phone');
  const head = h('div', { class: 'cm-lib-head' }, h('span', { class: 'cm-lib-mark', 'aria-hidden': 'true' }, ic('library')), h('h1', { class: 'cm-greeting' }, t.library));
  const filters = h('div', { class: 'cm-lib-filters' }), tools = h('div', { class: 'cm-lib-tools' }), songs = h('div', { class: 'cm-lib-songs' });
  holder.append(head, filters, tools);
  bag.add(createMenu(head, ctx));
  let kind, part = scope(), tracks = null;
  bag.add(() => part.destroy());
  const kindOf = r => (r.id === 'songs' ? 'song' : KINDS.includes(r.id) ? r.id.slice(0, -1) : ctx.prefs.libFilter);
  const row = chips(filters, { label: t.library, value: kindOf(route), clearLabel: t.clearFilter, options: [...FILTERS(t), { value: 'song', label: t.songs }],
    onChange: v => { show(v); ctx.go(v ? `/library/${v}s` : '/library', { replace: true }); } });
  const list = libraryList(ctx, bag, { tools, slot: holder, scroller: ctx.ws.main });
  holder.append(songs);
  function show(next) {
    if (next === kind) return;
    if (kind !== undefined) ctx.ws.main.scrollTop = 0;
    kind = next; row.set(kind);
    part.destroy(); part = scope(); tracks = null;
    tools.hidden = list.root.hidden = kind === 'song'; songs.hidden = kind !== 'song'; songs.replaceChildren();
    if (kind === 'song') { tracks = allSongs(songs, ctx, part); return; }
    if (ctx.prefs.libFilter !== kind) { ctx.prefs.libFilter = kind; ctx.savePrefs(); ctx.emit('library-filter'); }
  }
  show(kindOf(route));
  return { title: t.library, reflow: true, revealCurrent: () => tracks?.revealCurrent(), destroy: () => bag.destroy(),
    route(next) { if (next.name !== 'library') return false; show(kindOf(next)); return true; } };
}
/** Every song, as the "media library" playlist plays them: a tap plays from there on. */
function allSongs(body, ctx, bag) {
  const ids = ctx.playlist('library')?.trackIds ?? ctx.lib.trackList.map(x => x.id);
  return trackList(body, ctx, bag, { kind: 'playlist', id: 'library', ids, label: ctx.t.songs, columns: ['title', 'album', 'like', 'duration'],
    virtual: ids.length > 600 ? { height: 'calc(100dvh - 15rem)' } : false, contextIds: () => ids });
}

export function libraryView(holder, route, ctx) {
  if (ctx.phone) return phoneLibrary(holder, route, ctx);
  const t = ctx.t, bag = scope();
  const kind = KINDS.includes(route.id) ? route.id : (KINDS.includes(ctx.prefs.libPage) ? ctx.prefs.libPage : 'playlists');
  if (ctx.prefs.libPage !== kind) { ctx.prefs.libPage = kind; ctx.savePrefs(); }
  holder.classList.add('cm-libpage');
  const names = { playlists: t.playlists, albums: t.albums, artists: t.artists, songs: t.songs };
  const top = h('div', { class: 'cm-home-top' });
  holder.append(top);
  chips(top, { label: t.library, value: kind, options: KINDS.map(k => ({ value: k, label: names[k] })), onChange: v => ctx.go(`/library/${v}`, { replace: true }) });
  const body = h('div', { class: 'cm-pad' });
  holder.append(body);
  const head = h('div', { class: 'cm-libpage-head' }, h('h1', { class: 'cm-greeting' }, t.library));
  body.append(head);
  const by = (a, b) => a.localeCompare(b, ctx.prefs.locale);
  const grid = refs => cardGrid(ctx, bag, body, { items: refs, itemKey: r => `${r.type}:${r.id}`, label: names[kind], estimate: 230, render: ref => mediaCard(document.createElement('div'), ctx, ref) });
  let list = null;

  if (kind === 'playlists') {
    const create = bag.add(ctx.UI.createButton(head, { label: t.newPlaylist, icon: 'plus', variant: 'secondary', onClick: async () => {
      const p = await ctx.adapter.playlistCreate(t.newPlaylistName(ctx.playlists.filter(x => x.kind === 'user').length + 1)).catch(err => { ctx.run(Promise.reject(err)); });
      if (p) ctx.go(`/playlist/${p.id}`);
    } }, ctx.S));
    create.element.classList.add('cm-libpage-new');
    if (ctx.adapter.canEditSmart?.()) bag.add(ctx.UI.createButton(head, { label: t.smart.newTitle, icon: 'filter', variant: 'secondary', onClick: () => ctx.go('/smart/new') }, ctx.S));
    const refs = () => ctx.playlists.map(p => ({ type: 'playlist', id: p.id }));
    const g = grid(refs());
    bag.add(ctx.on('playlists', () => g.update({ items: refs() })));
  } else if (kind === 'albums') {
    grid([...ctx.lib.albumList].sort((a, b) => by(a.title, b.title)).map(a => ({ type: 'album', id: a.id })));
  } else if (kind === 'artists') {
    grid([...ctx.lib.artistList].sort((a, b) => by(a.name, b.name)).map(a => ({ type: 'artist', id: a.id })));
  } else {
    list = allSongs(body, ctx, bag);
    head.append(h('span', { class: 'cm-libpage-count' }, t.nSongs(list.ids.length)));
  }
  return { title: `${t.library} · ${names[kind]}`, reflow: true, revealCurrent: () => list?.revealCurrent(), destroy: () => bag.destroy() };
}
