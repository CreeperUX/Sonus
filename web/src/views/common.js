// Parts the views share: the coloured header, the action row, the sticky title bar, track lists, shelves of cards,
// filter chips, file information and the Properties dialog.
import { h, ic, playButton, audioSummary, isHiRes, isLossless, fitCount, lightened, shade } from '../dom.js';
import { readCover } from '../api/mirror.js';
import { rowKeys } from '../api/queue.js';
import { TINT } from '../values.js';

/** Collects what a view must undo: kit handles, listeners, observers. */
export function scope() {
  const items = [];
  return {
    add(x) { if (x) items.push(x); return x; },
    destroy() { for (const x of items.splice(0).reverse()) { try { typeof x === 'function' ? x() : x.destroy?.(); } catch (e) { console.error(e); } } },
  };
}

/** A 2 × 2 cover of four albums for a playlist, drawn once and cached. Falls back to the first cover. */
const mosaics = new Map();
export function mosaic(sources, key) {
  if (mosaics.has(key)) return mosaics.get(key);
  const resolver = async signal => {
    const urls = (await Promise.all(sources.map(s => (typeof s === 'function' ? s(signal) : s)))).filter(Boolean);
    if (urls.length < 4) return urls[0] ?? null; // an album without artwork: no mosaic
    try {
      const imgs = await Promise.all(urls.map(readCover));
      const c = document.createElement('canvas'); c.width = c.height = 300;
      const g = c.getContext('2d');
      imgs.forEach((im, i) => g.drawImage(im, (i % 2) * 150, Math.floor(i / 2) * 150, 150, 150));
      const url = c.toDataURL('image/png');
      mosaics.set(key, url);
      return url;
    } catch { return urls[0] ?? null; } // a cover from another origin taints the canvas: show the first one
  };
  mosaics.set(key, resolver);
  return resolver;
}

/** Tints a view with an album's colour once it is known (app.js albumColor: sampled from the cover, once per album). */
export function tintFrom(holder, ctx, albumId) { if (albumId) ctx.albumColor(albumId).then(c => { if (c && holder.isConnected) tint(holder, c); }); }

/** The page's colour, and the darker one halfway down, for each theme: styles.css takes the one or the other. */
export function tint(holder, color) {
  const dark = color || TINT.neutral, light = lightened(dark);
  for (const [name, c] of [['dark', dark], ['light', light]]) {
    holder.style.setProperty(`--cm-${name}-tint`, c);
    holder.style.setProperty(`--cm-${name}-tint-deep`, shade(c, -TINT.middleShade));
  }
}

// ---------------------------------------------------------------- header
export function hero(holder, ctx, bag, { kind, title, art, meta = [], description, placeholder, round = false, banner = false, tintAlbum }) {
  const artBox = h('div', { class: 'cm-hero-art' });
  const titleEl = h('h1', { class: 'cm-hero-title', 'data-len': title.length > 26 ? 'long' : title.length > 14 ? 'mid' : 'short' }, title);
  const el = h('header', { class: 'cm-hero', 'data-round': round || null, 'data-banner': banner || null },
    banner ? null : artBox,
    h('div', { class: 'cm-hero-text' },
      kind ? h('span', { class: 'cm-hero-kind' }, kind) : null,
      titleEl,
      description ? h('p', { class: 'cm-hero-desc' }, description) : null,
      meta.filter(Boolean).length ? h('p', { class: 'cm-hero-meta' }, meta.filter(Boolean).map((m, i) => [i ? h('span', { class: 'cm-dot', 'aria-hidden': 'true' }, '•') : null, m])) : null));
  if (!banner) {
    // tintAlbum: the header takes that album's colour. It is read from a copy of the cover asked for with CORS, never
    // from the picture shown here: that one is loaded without it, and reading it across origins taints the canvas.
    const im = bag.add(ctx.P.createImage(artBox, { src: art ?? null, alt: '', lazy: false, placeholder: placeholder || 'album', shape: round ? 'circle' : 'rounded' }, ctx.S));
    tintFrom(holder, ctx, tintAlbum);
    if (placeholder && !art) im.root.dataset.special = placeholder;
  }
  holder.append(el);
  return { root: el, titleEl };
}

// ---------------------------------------------------------------- the action row: Play, Shuffle, extras, More
export function actionRow(ctx, bag, { kind, id, label, ids, shuffle = true, extra = [], menu, onMenu }) {
  const t = ctx.t;
  const playing = () => ctx.isContextPlaying(kind, id);
  const play = playButton({ label: t.playX(label), playing: playing(), onClick: () => ctx.togglePlayContext(kind, id, { ids: ids?.() }) });
  const row = h('div', { class: 'cm-actions' }, play);
  if (shuffle) {
    // shuffles by song (or goes on shuffling as it is set) and plays (rule P5); the bar's button only sets the order
    const shuf = bag.add(ctx.UI.createIconButton(row, { label: t.shuffleX(label), icon: 'shuffle', variant: 'ghost', onClick: () => ctx.playContext(kind, id, { ids: ids?.(), shuffle: true }) }, ctx.S));
    shuf.element.classList.add('cm-action-icon');
  }
  for (const x of extra) row.append(x);
  let more = null; // not there while there is nothing in it
  if (menu) {
    const mb = more = bag.add(ctx.UI.createMenuButton(row, { label: t.moreX(label), icon: 'more', iconOnly: true, variant: 'ghost', items: menu, onSelect: e => onMenu?.(e.item) }, ctx.S));
    mb.element.classList.add('cm-action-icon');
  }
  const sync = () => { play.set({ playing: playing(), label: playing() ? t.pauseX(label) : t.playX(label) }); if (more) more.element.hidden = !menu().length; };
  sync();
  bag.add(ctx.on('player', sync)); bag.add(ctx.on('playlists', sync));
  return { root: row, play, sync };
}

/** The bar that slides in at the top of the main region once the header's title has scrolled away. */
export function stickyBar(holder, ctx, bag, titleEl, { title, kind, id, ids }) {
  const t = ctx.t;
  const play = playButton({ label: t.playX(title), size: 'sm', playing: ctx.isContextPlaying(kind, id), onClick: () => ctx.togglePlayContext(kind, id, { ids: ids?.() }) });
  const bar = h('div', { class: 'cm-sticky', 'aria-hidden': 'true', inert: '' }, play, h('span', { class: 'cm-sticky-title' }, title));
  holder.prepend(bar);
  const io = new IntersectionObserver(([e]) => {
    const shown = !e.isIntersecting && e.boundingClientRect.top < (e.rootBounds?.top ?? 0) + 80;
    bar.toggleAttribute('data-shown', shown);
    // hidden: out of the tab order and the accessibility tree; shown: a real control
    if (shown) { bar.removeAttribute('aria-hidden'); bar.inert = false; } else { bar.setAttribute('aria-hidden', 'true'); bar.inert = true; }
  }, { root: ctx.ws.main, rootMargin: '-64px 0px 0px 0px' });
  io.observe(titleEl);
  bag.add(() => io.disconnect());
  bag.add(ctx.on('player', () => play.set({ playing: ctx.isContextPlaying(kind, id), label: ctx.isContextPlaying(kind, id) ? t.pauseX(title) : t.playX(title) })));
  return bar;
}

// ---------------------------------------------------------------- track lists
/**
 * A kit track list bound to the app: plays within the given context, marks the loaded track wherever it appears,
 * follows likes, and opens the shared track menu (for every selected row when the menu's row is selected), also with a right
 * click or a long press.
 *
 * A list may hold a song twice (D4). The kit knows rows by their id, so the second copy's row has a key of its own (`rowKeys`).
 * A list that shows part of a playlist (filtered) says with `o.rows()` where its rows stand there and which keys they have:
 * { places, keys }; without it they are as listed.
 */
export function trackList(container, ctx, bag, o) {
  let ids = o.ids, keys = [], places = null, at = new Map(); // at: a row's key → its index in `ids`
  let sorted = false, touch = false, menuShown = false;
  function index() {
    const rows = o.rows?.();
    keys = rows?.keys ?? rowKeys(ids); places = rows?.places ?? null;
    at = new Map(keys.map((k, i) => [k, i]));
  }
  index();
  /** Plays the list as it is on the screen, from this row (rule P2): sorted by a column, in that order. */
  function play(key) {
    const rows = sorted ? list.table.rows.map(r => at.get(r.id)) : null, id = ids[at.get(key)];
    const all = rows ? rows.map(i => ids[i]) : o.contextIds ? o.contextIds() : ids;
    if (id === undefined) return;
    ctx.playedRows = { kind: o.kind, id: o.id, keys: rows ? rows.map(i => keys[i]) : o.contextIds ? null : keys }; // to mark the copy that plays
    ctx.playContext(o.kind, o.id, { trackId: id, ids: all, index: rows ? rows.indexOf(at.get(key)) : o.contextIds ? all.indexOf(id) : at.get(key) });
  }
  const tracks = () => ids.map((id, i) => { const t = ctx.kitTrack(ctx.track(id), { numbered: !!o.numbered }); return t && { ...t, id: keys[i] }; }).filter(Boolean);
  /** The row of the song that is loaded: the copy that plays, where that is known. */
  const currentKey = () => {
    const { trackId, at: place } = ctx.player;
    if (place == null || !ctx.isContext(o.kind, o.id)) return trackId;
    const played = ctx.playedRows, key = played?.kind === o.kind && played.id === o.id ? played.keys?.[place] : keys[place];
    return key !== undefined && ids[at.get(key)] === trackId ? key : trackId;
  };
  // What a menu acts on: the row, or every selected one when it is one of them, as they were when it opened (the list may
  // change under an open menu).
  let targets = { ids: [], at: [] };
  function menuOf(key) {
    const sel = list.selected, rows = (sel.length > 1 && sel.includes(key) ? sel : [key]).map(k => at.get(k)).filter(i => i !== undefined);
    targets = { ids: rows.map(i => ids[i]), at: rows.map(i => places?.[i] ?? i) };
    return rows.length ? ctx.trackMenu(targets.ids, { playlistId: o.playlistId }) : [];
  }
  const onMenu = item => { if (targets.ids.length) ctx.onTrackMenu(item, targets.ids, { playlistId: o.playlistId, at: targets.at }); };
  const list = bag.add(ctx.M.createTrackList(container, {
    tracks: tracks(), label: o.label, columns: o.columns || ['index', 'title', 'album', 'like', 'duration'], virtual: o.virtual ?? false, height: o.height,
    selectable: o.selectable ?? false, // rows are selected only while a playlist is being edited (playlist.js)
    current: currentKey(), playing: ctx.isActive(), groupBy: o.groupBy, groupLabel: o.groupLabel, reorderable: !!o.onReorder, sortable: o.sortable ?? true,
    onPlay: e => { if (!(touch && e.via === 'double-click')) play(e.id); }, // (the first tap of two played it)
    onPause: () => ctx.run(ctx.adapter.pause()),
    onLike: e => ctx.setLiked(ids[at.get(e.id)], e.liked),
    menu: t => menuOf(t.id), onMenu: e => onMenu(e.item),
    onReorder: o.onReorder && (e => o.onReorder({ from: e.keys.map(k => at.get(k)), before: e.before == null ? null : at.get(e.before) })), onSortChange: e => { sorted = !!e; o.onSortChange?.(e); }, empty: o.empty, stacked: 'auto', animateRows: !!o.onReorder,
  }, ctx.S));
  // a finger plays a song with one tap (rule P1): there is no pointer to rest on a row, and nothing to select by
  list.root.addEventListener('pointerdown', e => { touch = e.pointerType === 'touch'; menuShown = false; }, true);
  list.table.update({ onRowClick: e => {
    if (ctx.pressedOverMenu) rowMenu.close(); // (that press was to close it)
    else if (touch && !menuShown && !list.root.closest('[data-editing]') && !(e.key === currentKey() && ctx.isActive())) play(e.key);
  } });
  // the row's menu at the pointer: a right click, or a long press (after which the finger that lets go plays nothing); the
  // table opens it itself for the keyboard
  const rowMenu = bag.add(ctx.UI.createContextMenu(list.root, {
    items: e => {
      const key = e.type === 'keydown' ? null : e.target.closest?.('.ui-tr')?._key;
      if (!at.has(key)) return [];
      menuShown = true;
      return menuOf(key);
    },
    onSelect: e => onMenu(e.item),
  }, ctx.S));
  // The kit table re-renders all its rows on every update; with a row focused (after a double-click) Chromium then
  // resets the main area's scroll position to the top. Keep it where it was (restored before the next paint).
  const update = n => { const main = ctx.ws.main, top = main.scrollTop; list.update(n); if (Math.abs(main.scrollTop - top) > 1) main.scrollTop = top; };
  bag.add(ctx.on('player', ({ player, prev }) => { if (player.trackId !== prev?.trackId || player.state !== prev?.state || player.at !== prev?.at) update({ current: currentKey(), playing: ctx.isActive() }); }));
  bag.add(ctx.on('tracks', changed => { if (ids.some(id => changed.has(id))) update({ tracks: tracks() }); }));
  // Opening a list that holds the song that is playing: bring its row to the middle of the main area. Rows of a long
  // list are laid out with estimated heights until they come near the screen, so it is corrected over two more frames.
  function revealCurrent() {
    const id = ctx.player.trackId;
    if (!id || !ids.includes(id)) return false;
    const main = ctx.ws.main;
    const centre = () => {
      const row = list.root.querySelector('.ui-tr[aria-current]');
      if (!row) return false;
      const m = main.getBoundingClientRect(), r = row.getBoundingClientRect();
      main.scrollTop += r.top + r.height / 2 - (m.top + m.height / 2);
      return true;
    };
    if (!centre()) return false;
    requestAnimationFrame(() => { centre(); requestAnimationFrame(centre); });
    return true;
  }
  return { list, revealCurrent, update, /** `changed`: other songs, not another part of the same ones: what was ticked is not any more. */
    setIds(next, { changed = false } = {}) { ids = next; index(); update({ tracks: tracks(), current: currentKey(), ...(changed && list.selected.length ? { selected: [] } : {}) }); }, get ids() { return ids; } };
}

// ---------------------------------------------------------------- lyrics
/** Fetches a song's lyrics into the kit's lyrics view: there, none, or not to be had now (rule L4), with Retry. Returns what
 *  stops it; `was`: that of the song before. */
export function showLyrics(ctx, view, track, was) {
  const t = ctx.t, ctl = new AbortController();
  was?.abort();
  const load = () => {
    view.update({ lines: null, state: 'loading' });
    ctx.adapter.lyrics(track.id, ctl.signal).then(lines => {
      if (ctl.signal.aborted) return;
      view.update(lines?.length ? { lines, synced: lines.some(l => l.time != null), state: 'ready', position: ctx.player.position } : { lines: [{ text: track.instrumental ? t.instrumental : t.noLyrics }], synced: false, state: 'ready' });
    }, () => { if (!ctl.signal.aborted) view.update({ state: 'error', onRetry: load }); });
  };
  load();
  return ctl;
}

// ---------------------------------------------------------------- cards and shelves
export function cardProps(ctx, ref, layout = 'tile') {
  const t = ctx.t, menu = { menu: () => ctx.cardMenu(ref), onMenu: e => ctx.onRefMenu(ref, e.item) };
  if (ref.type === 'album') {
    const a = ctx.lib.albums.get(ref.id); if (!a) return null;
    const kind = { album: t.kindAlbum, ep: t.kindEp, single: t.kindSingle, compilation: t.kindCompilation }[a.type];
    return { title: a.title, subtitle: layout === 'row' ? `${kind} · ${a.artist}` : (a.year ? `${a.year} · ${a.artist}` : a.artist), artwork: { src: ctx.art(a.id), alt: '' }, playing: ctx.isContextPlaying('album', a.id),
      onOpen: () => ctx.go(`/album/${a.id}`), onPlay: () => ctx.togglePlayContext('album', a.id), playLabel: t.playX(a.title),
      ...menu };
  }
  if (ref.type === 'artist') {
    const a = ctx.lib.artists.get(ref.id); if (!a) return null;
    const cover = ctx.lib.albums.get(a.albumIds[0]);
    return { title: a.name, subtitle: t.kindArtist, artwork: { src: ctx.art(cover?.id), shape: 'circle', alt: '', placeholder: 'artist' }, playing: ctx.isContextPlaying('artist', a.id),
      onOpen: () => ctx.go(`/artist/${a.id}`), onPlay: () => ctx.togglePlayContext('artist', a.id), playLabel: t.playX(a.name), ...menu };
  }
  if (ref.type === 'playlist') {
    const p = ctx.playlist(ref.id); if (!p) return null;
    const kind = p.smart ? t.kindSmart : p.kind === 'auto' ? t.kindAuto : p.kind === 'library' ? t.kindLibrary : t.kindPlaylist;
    return { title: p.name, subtitle: `${kind} · ${t.nSongs(p.trackIds.length)}`, artwork: { src: ctx.playlistArt(p), alt: '', placeholder: p.kind === 'liked' ? 'heart-filled' : p.kind === 'library' ? 'library' : 'playlist' },
      playing: ctx.isContextPlaying('playlist', p.id), onOpen: () => ctx.go(`/playlist/${p.id}`), onPlay: () => ctx.togglePlayContext('playlist', p.id), playLabel: t.playX(p.name),
      ...menu, _special: p.kind };
  }
  return null;
}
/** A card (or a row) for an album, artist or playlist. It follows the player by itself: data-playing while it plays, and
 *  data-loaded as long as what is loaded comes from it. */
export function mediaCard(container, ctx, ref, layout = 'tile') {
  const props = cardProps(ctx, ref, layout); if (!props) return null;
  const { _special, ...rest } = props;
  const card = ctx.P.createMediaCard(container, { ...rest, layout }, ctx.S), destroy = card.destroy;
  if (_special === 'liked' || _special === 'library') card.root.dataset.special = _special;
  if (layout === 'row') card.root.append(levels());
  let playing = rest.playing;
  const sync = () => {
    card.root.toggleAttribute('data-loaded', ctx.isContext(ref.type, ref.id));
    const now = ctx.isContextPlaying(ref.type, ref.id);
    if (now !== playing) { playing = now; card.update({ playing }); }
  };
  sync();
  const off = ctx.on('player', sync);
  card.ref = ref;
  card.destroy = () => { off(); destroy(); };
  return card;
}
/** The level bars of what plays: they move while [data-playing] says so (styles.css). */
export const levels = () => h('span', { class: 'cm-eq', 'aria-hidden': 'true' }, h('i'), h('i'), h('i'));
/** The menu of a tile that is no card, for a finger that rests on it (gestures.js, longPress). */
export function onLongPress(el, ctx, ref) {
  el.addEventListener('contextmenu', e => {
    if (e.isTrusted && e.pointerType !== 'touch') return;
    e.preventDefault();
    ctx.UI.openMenu(ctx.S, { items: ctx.cardMenu(ref), point: { x: e.clientX, y: e.clientY }, trigger: el.querySelector('a'), onSelect: item => ctx.onRefMenu(ref, item) });
  });
}

/** The least width of a card's box and the gap between two, for grids that work out their columns in code: what styles.css has
 *  for the others (`--cm-card-min`, `--cm-card-gap`). They change with the window's width and with touch: ask when measuring. */
export function cardBox(ctx) {
  const css = getComputedStyle(ctx.root), px = name => parseFloat(css.getPropertyValue(name)) || 0, pad = 2 * px('--cm-card-pad');
  return { min: px('--sonus-size-card') - 20 + pad, gap: px('--sonus-space-card-gap') - pad };
}
/** A virtual grid of cards that follows them. */
export function cardGrid(ctx, bag, body, props) {
  const box = () => { const b = cardBox(ctx); return { minItemWidth: b.min, gap: b.gap }; };
  const grid = bag.add(ctx.P.createVirtualGrid(body, { height: null, scroller: ctx.ws.main, ...box(), ...props }, ctx.S));
  bag.add(ctx.on('layout', e => { if (e.reason === 'mode') grid.update(box()); }));
  return grid;
}

const SHELF_MOST = 12; // cards in a row that scrolls
/** One row of cards, as many as fit; on a phone the first twelve, scrolling sideways. "Show all" opens the whole collection. */
export function shelf(container, ctx, bag, { title, refs, more }) {
  if (!refs.length) return null;
  const row = h('div', { class: 'cm-shelf-row', role: 'list' });
  const headId = `shelf-${Math.random().toString(36).slice(2, 8)}`;
  const el = h('section', { class: 'cm-shelf', 'aria-labelledby': headId },
    h('div', { class: 'cm-shelf-head' }, h('h2', { id: headId }, more ? h('a', { href: `#${more}` }, title) : title), more ? h('a', { class: 'cm-showall', href: `#${more}` }, ctx.t.showAll) : null), row);
  container.append(el);
  let cards = [];
  const render = n => {
    for (const c of cards) c.destroy();
    const all = n === Infinity;
    row.toggleAttribute('data-scrolls', all);
    if (!all) row.style.setProperty('--cm-cols', n);
    row.replaceChildren();
    cards = refs.slice(0, all ? SHELF_MOST : n).map(ref => { const cell = h('div', { role: 'listitem' }); row.append(cell); return mediaCard(cell, ctx, ref); }).filter(Boolean);
  };
  bag.add(fitCount(row, () => (ctx.phone ? null : cardBox(ctx)), render));
  bag.add(() => cards.forEach(c => c.destroy()));
  return el;
}

// ---------------------------------------------------------------- filter chips
export function chips(container, { label, options, value, onChange, clearLabel }) {
  const el = h('div', { class: 'cm-chips', role: 'group', 'aria-label': label });
  // the buttons stay in place (focus stays on the pressed chip); Clear appears in front while a chip is on
  const clear = clearLabel ? h('button', { type: 'button', class: 'cm-chip', 'data-clear': '', 'aria-label': clearLabel, title: clearLabel, onClick: () => { value = null; render(); buttons[0]?.focus(); onChange(null); } }, ic('close')) : null;
  const buttons = options.map(o => h('button', { type: 'button', class: 'cm-chip', onClick: () => { value = value === o.value && clearLabel ? null : o.value; render(); onChange(value); } }, o.label));
  el.append(...[clear, ...buttons].filter(Boolean));
  const render = () => {
    if (clear) clear.hidden = !value;
    options.forEach((o, i) => buttons[i].setAttribute('aria-pressed', String(value === o.value)));
  };
  render(); container.append(el);
  return { root: el, set(v) { value = v; render(); } };
}

// ---------------------------------------------------------------- file information (Properties)
export function fileFacts(ctx, tr) {
  const t = ctx.t, f = ctx.S.format;
  const rate = tr.sampleRate > 1e6 ? `${(tr.sampleRate / 1e6).toFixed(4)} MHz` : `${+(tr.sampleRate / 1000).toFixed(1)} kHz`;
  const rg = v => (v == null ? '—' : `${v > 0 ? '+' : ''}${v.toFixed(2)} dB`);
  return [
    [t.codec, `${tr.codec}${isLossless(tr) ? ` · ${t.lossless}` : ` · ${t.lossy}`}`], [t.bitrate, `${f.number(tr.bitrate)} kbps`], [t.sampleRate, rate],
    [t.bitDepth, tr.bitDepth ? `${tr.bitDepth} bit` : '—'], [t.channels, tr.channels === 2 ? `2 · ${t.stereo}` : String(tr.channels)], [t.fileSize, f.bytes(tr.size)],
    [t.replayGain, `${t.rgTrack} ${rg(tr.replayGain?.track)} · ${t.rgAlbum} ${rg(tr.replayGain?.album)}`],
    [t.playCount, f.number(tr.playCount)], [t.lastPlayed, tr.lastPlayed ? f.relative(tr.lastPlayed) : t.never],
  ];
}
export function badges(ctx, tr) {
  return h('div', { class: 'cm-badges' },
    h('span', { class: 'cm-badge', 'data-strong': isHiRes(tr) || null }, audioSummary(tr)),
    isHiRes(tr) ? h('span', { class: 'cm-badge', 'data-accent': '' }, ctx.t.hiRes) : isLossless(tr) ? h('span', { class: 'cm-badge' }, ctx.t.lossless) : null);
}
export function factsList(ctx, tr, { path = true } = {}) {
  return h('dl', { class: 'cm-facts' },
    fileFacts(ctx, tr).map(([k, v]) => h('div', {}, h('dt', {}, k), h('dd', {}, v))),
    path ? h('div', { 'data-wide': '' }, h('dt', {}, ctx.t.path), h('dd', { class: 'cm-path', dir: 'ltr' }, tr.path)) : null);
}
export function showProperties(ctx, trackId) {
  const tr = ctx.track(trackId); if (!tr) return;
  const t = ctx.t;
  const tags = [[t.title, tr.title], [t.artist, tr.artist], [t.album, tr.album], ['#', `${tr.disc > 1 ? `${tr.disc}.` : ''}${tr.number}`], ['genre', tr.genre], ['date', String(tr.year)], [t.duration, ctx.S.format.duration(tr.duration)]];
  const dlg = ctx.UI.createDialog({
    title: t.properties, size: 'md',
    content: body => body.append(
      h('div', { class: 'cm-props-head' }, h('strong', {}, tr.title), h('span', {}, `${tr.artist} — ${tr.album}`), badges(ctx, tr)),
      h('dl', { class: 'cm-facts' }, tags.map(([k, v]) => h('div', {}, h('dt', {}, k), h('dd', {}, v)))),
      factsList(ctx, tr)),
    actions: [{ label: t.closePanel, variant: 'primary', value: 'close' }],
    onClose: () => setTimeout(() => dlg.destroy(), 400),
  }, ctx.S);
  dlg.open();
}
