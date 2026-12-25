// The play queue as a list (rules Q1, Q2): the song that plays, those queued by hand, then the rest of what is playing.
// The panel on the right has it, and a phone's player (shell/player.js).
import { h, ic } from '../dom.js';

const SHOWN = 100; // a phone lists so many songs of what is playing (as the Android app)

/** Plays a song of the queue at once. */
export async function playEntry(ctx, entry) {
  if (!entry) return;
  if (ctx.adapter.playQueueEntry) { await ctx.run(ctx.adapter.playQueueEntry(entry.id)); return; }
  await ctx.run(ctx.adapter.queueRemove([entry.id]));
  await ctx.run(ctx.adapter.queueAdd([entry.trackId], { next: true }));
  await ctx.run(ctx.adapter.next());
}

/** `phone`: a row has a button that takes the song out, and its handle at the end; each part's heading has its own Clear. */
export function mountQueue(slot, ctx, { phone = false } = {}) {
  const { UI, M, t, adapter } = ctx;
  const entry = id => ctx.queue.find(q => q.id === id);
  const toKit = e => ({ ...ctx.kitTrack(ctx.track(e.trackId)), id: e.id, section: e.section, _trackId: e.trackId });
  let rest = []; // the entries that are not listed: they stay behind the others
  const ql = M.createQueueList(slot, { tracks: [], label: t.queue, sections: {}, clearable: phone ? [] : ['queue', 'context'],
    onPlay: e => playEntry(ctx, entry(e.id)),
    onReorder: e => ctx.run(adapter.queueMove({ order: [...e.order, ...rest], keys: e.keys, section: e.section })), // shown once the client confirms
    onRemove: e => ctx.run(adapter.queueRemove(e.ids)),
    onClear: e => clear(e.section) }, ctx.S);
  // a queued song's menu (rule M1): play it now, take it out, then what any song's menu has; also with a right click or a long
  // press. With a finger one tap plays it (rule P1).
  const entryMenu = tr => [{ id: 'now', label: t.playNow, icon: 'play' }, { id: 'unqueue', label: t.removeQueue, icon: 'close' }, { separator: true }, ...ctx.trackMenu([tr._trackId]).filter(i => i.id !== 'queue')];
  const onEntryMenu = (item, tr) => (item.id === 'now' ? playEntry(ctx, entry(tr.id)) : item.id === 'unqueue' ? ctx.run(adapter.queueRemove([tr.id])) : ctx.onTrackMenu(item, [tr._trackId]));
  let touch = false, pressed = false, menuSong = null; // pressed: this press opened a menu, that of menuSong
  if (phone) ql.list.table.update({ rowMenu: undefined, columns: columns() });
  else ql.list.update({ menu: entryMenu, onMenu: e => onEntryMenu(e.item, e.track) });
  ql.list.root.addEventListener('pointerdown', e => { touch = e.pointerType === 'touch'; pressed = false; }, true);
  const rowMenu = UI.createContextMenu(ql.list.root, {
    items: e => { const row = e.type === 'keydown' && !phone ? null : e.target.closest?.('.ui-tr')?._row; if (!row) return []; pressed = true; menuSong = row; return entryMenu(row); },
    onSelect: e => onEntryMenu(e.item, menuSong),
  }, ctx.S);
  ql.list.table.update({ onRowClick: e => { if (ctx.pressedOverMenu) rowMenu.close(); else if (touch && !pressed) playEntry(ctx, entry(e.key)); } });

  /** The phone's: the cover with the song over the artist, and the button that takes it out. */
  function columns() {
    const cover = src => { const im = h('img', { alt: '', loading: 'lazy', decoding: 'async', draggable: 'false' }); Promise.resolve(typeof src === 'function' ? src() : src).then(url => { if (url) im.src = url; }, () => {}); return im; };
    return [
      { id: 'title', label: ctx.S.t('tracks.title'), role: 'primary', text: tr => tr.title ?? '', cell: tr => h('span', { class: 'ui-track-title' }, h('span', { class: 'ui-track-art', 'aria-hidden': 'true' }, tr.artwork ? cover(tr.artwork) : ic('music')),
        h('span', { class: 'ui-track-text' }, h('span', { class: 'ui-track-name' }, tr.title ?? ''), h('span', { class: 'ui-track-sub' }, h('span', { class: 'ui-visually-hidden' }, ', '), tr.artist ?? ''))) },
      { id: 'remove', label: t.removeQueue, hideLabel: true, text: () => '', cell: tr => h('button', { type: 'button', class: 'cm-round-btn cm-unqueue', 'aria-label': t.removeQueueX(tr.title ?? ''), onClick: () => ctx.run(adapter.queueRemove([tr.id])) }, ic('close')) },
    ];
  }
  // a phone's headings: the part's name, and Clear at its end. Kept, so that a press on it is not lost to a new song
  const heads = {};
  function heading(section, text) {
    if (!phone) return text;
    const head = heads[section] ??= (() => { const name = h('span', { class: 'cm-queue-name' }); return { name, el: h('span', { class: 'cm-queue-head' }, name, h('button', { type: 'button', class: 'cm-queue-clear', onClick: () => clear(section) }, t.kit['queue.clear'])) }; })();
    head.name.textContent = text; head.el.lastChild.setAttribute('aria-label', `${t.kit['queue.clear']} · ${text}`);
    return head.el;
  }

  /** Clearing asks nothing; what was queued by hand can be taken back (rule W6). */
  async function clear(section) {
    const ids = ctx.queue.filter(q => q.section === section).map(q => q.trackId);
    if (!(await ctx.run(adapter.queueClear(section))) || section !== 'queue' || !ids.length) return;
    UI.toast({ message: t.clearedQueue(ids.length), duration: 12_000, undo: () => ctx.run(adapter.queueAdd(ids, { next: true })) }, ctx.S);
  }
  function render() {
    const c = ctx.currentTrack(), byHand = ctx.queue.filter(q => q.section === 'queue').length;
    const listed = phone ? ctx.queue.slice(0, byHand + SHOWN) : ctx.queue;
    rest = ctx.queue.slice(listed.length).map(q => q.id);
    ql.update({ tracks: listed.map(toKit), current: c ? { ...ctx.kitTrack(c), id: `now:${c.id}` } : null, playing: ctx.isActive(),
      sections: { queue: heading('queue', t.nextUp), context: heading('context', t.nextFrom(ctx.player.context?.label ?? t.library)) } });
  }
  render();
  const offs = [ctx.on('queue', render), ctx.on('player', ({ player, prev }) => { if (player.trackId !== prev?.trackId || player.state !== prev?.state || player.context?.label !== prev?.context?.label) render(); })];
  return { destroy() { for (const off of offs) off(); rowMenu.destroy?.(); ql.destroy(); } };
}
