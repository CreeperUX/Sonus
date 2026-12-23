// The menus of albums, artists and playlists (rules M1, M2 of docs/experience/README.md): the same items in the same order on
// their page ("More"), on their card and in the sidebar, where Play and Shuffle come first. What cannot be done is left out.
// (The menu of songs is app.js's ctx.trackMenu.)

/** Nothing for a list without songs: what cannot be done is left out. */
const queueing = (ctx, ref) => (songsOf(ctx, ref).length ? [{ id: 'queue', label: ctx.t.addQueue, icon: 'queue' }, { id: 'next', label: ctx.t.playNext, icon: 'skip-next' }] : []);

/** The songs a menu acts on: an album's, an artist's (newest album first), a playlist's. */
export function songsOf(ctx, { type, id }) {
  return type === 'album' ? ctx.lib.albums.get(id)?.trackIds ?? [] : type === 'artist' ? ctx.artistTracks(id) : ctx.playlist(id)?.trackIds ?? [];
}

/** What "More" offers on the page of an album, an artist or a playlist. `editable`: false once the server has said that this
 *  smart playlist cannot be changed here (it follows a file). */
export function pageMenu(ctx, ref, { editable = true } = {}) {
  const t = ctx.t;
  if (ref.type === 'album') return [...queueing(ctx, ref), ctx.playlistMenu(), { separator: true }, { id: 'artist', label: t.goArtist, icon: 'artist' }];
  if (ref.type === 'artist') return queueing(ctx, ref);
  const p = ctx.playlist(ref.id), mine = !!p && p.mine !== false && (p.kind === 'user' || (p.smart && editable)), rules = mine && p.smart && ctx.adapter.canEditSmart?.();
  const queue = queueing(ctx, ref);
  return [...queue,
    ...(mine ? [...(queue.length ? [{ separator: true }] : []), ...(rules ? [{ id: 'rules', label: t.smart.edit, icon: 'filter' }] : []), { id: 'rename', label: t.rename, icon: 'edit' }, { id: 'delete', label: t.delete, icon: 'trash', danger: true }] : [])];
}
/** The same on a card or a sidebar entry: Play and Shuffle first. */
export function cardMenu(ctx, ref) {
  const page = pageMenu(ctx, ref);
  if (!songsOf(ctx, ref).length) return page;
  return [{ id: 'play', label: ctx.t.play, icon: 'play' }, { id: 'shuffle', label: ctx.t.shuffle, icon: 'shuffle' }, { separator: true }, ...page];
}

export async function onRefMenu(ctx, ref, item) {
  const t = ctx.t, { type, id } = ref;
  if (item.id === 'play') ctx.playContext(type, id);
  else if (item.id === 'shuffle') ctx.playContext(type, id, { shuffle: true });
  else if (item.id === 'artist') ctx.go(`/artist/${ctx.lib.albums.get(id)?.artistId}`);
  else if (item.id === 'rules') ctx.go(`/smart/${encodeURIComponent(id)}`);
  else if (item.id === 'rename') rename(ctx, ctx.playlist(id));
  else if (item.id === 'delete') {
    const p = ctx.playlist(id);
    if (!p || !(await ctx.UI.confirm({ title: t.deleteConfirm(p.name), message: t.deleteMessage, confirmLabel: t.delete, danger: true }, ctx.S))) return;
    if (!(await ctx.run(ctx.adapter.playlistDelete(id)))) return;
    if (ctx.route.name === 'playlist' && ctx.route.id === id) ctx.go('/'); else redraw(ctx);
  } else ctx.onTrackMenu(item, songsOf(ctx, ref));
}

/** Pages that show playlists as they were when they opened. */
const redraw = ctx => { if (['home', 'shelf', 'search'].includes(ctx.route.name)) ctx.refreshView(); };

function rename(ctx, p) {
  const t = ctx.t;
  if (!p) return;
  let field;
  const dlg = ctx.UI.createDialog({ title: t.renameTitle, size: 'sm',
    content: b => { field = ctx.UI.createTextField(b, { label: t.name, value: p.name, maxLength: 80 }, ctx.S); },
    initialFocus: () => field?.input,
    actions: [{ label: t.closePanel, value: null }, { label: t.rename, variant: 'primary', value: 'ok', onClick: () => { const v = field.value.trim(); if (!v) return false; ctx.run(ctx.adapter.playlistRename(p.id, v)).then(done => { if (done) redraw(ctx); }); } }],
    onClose: () => setTimeout(() => dlg.destroy(), 400) }, ctx.S);
  dlg.open();
}
