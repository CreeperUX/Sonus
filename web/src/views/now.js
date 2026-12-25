// Now playing: the cover, the song, the seek bar, the transport and the lyrics on the album's colour. On a wide window it
// is a page (#/now), a large "stage" view; on a phone the same parts make a sheet over the page (shell/player.js). It
// holds no state: it shows the player and sends it commands, like the bar.
import { h, ic } from '../dom.js';
import { scope, tint, showLyrics } from './common.js';
import { orderToBar, barToOrder } from '../api/contract.js';
import { formatQualityBadge } from '../api/quality.js';
import { mountDevicePicker, whereLine } from '../shell/devices.js';

/**
 * What Now playing is made of: { artBox, art, meta, seekBox, transport, lyricsBox, start }. The page and the sheet place
 * them their own way. `box` takes the album's colour; `render(song, isAnother)` draws what only that place has (song:
 * null when nothing is loaded).
 */
export function nowParts(ctx, bag, { box, render: also }) {
  const { t, UI, M, P, S, adapter } = ctx;
  // ------------------------------------------------ the song
  const artBox = h('div', { class: 'cm-now-art' });
  const art = bag.add(P.createImage(artBox, { alt: '', lazy: false, placeholder: 'album', shape: 'rounded' }, S));
  const title = h('a', { class: 'cm-now-title' }), artist = h('a', { class: 'cm-now-artist' });
  const qualityBadge = h('span', { class: 'cm-quality-badge cm-now-quality', hidden: true });
  const names = h('div', { class: 'cm-now-names' }, h('h1', {}, title), artist, qualityBadge);
  const meta = h('div', { class: 'cm-now-meta' }, names);
  const like = bag.add(UI.createToggleButton(meta, { label: t.like, icon: 'heart', iconOnly: true, variant: 'ghost', pressed: false,
    onPressedChange: e => { const c = ctx.currentTrack(); if (c) ctx.setLiked(c.id, e.pressed); } }, S));
  like.element.classList.add('cm-now-like');

  // ------------------------------------------------ seek and transport
  const seekBox = h('div', { class: 'cm-now-seek' });
  const seek = bag.add(M.createSeekBar(seekBox, { position: ctx.player.position, duration: ctx.player.duration, onSeek: e => ctx.run(adapter.seek(e.position)) }, S));
  const transport = h('div', { class: 'cm-now-transport', role: 'group', 'aria-label': t.player });
  const btn = (label, icon, onClick, cls = '') => { const b = bag.add(UI.createIconButton(transport, { label, icon, onClick }, S)); if (cls) b.element.classList.add(...cls.split(' ')); return b; };
  const shuffle = btn(t.shuffle, 'shuffle', () => ctx.run(adapter.setOrder(barToOrder({ shuffle: !orderToBar(ctx.player.order).shuffle, repeat: 'off' }))), 'cm-now-toggle');
  btn(t.previous, 'skip-previous', () => ctx.run(adapter.previous()), 'cm-now-skip');
  const play = btn(t.play, 'play', () => ctx.togglePlay(), 'cm-now-play');
  btn(t.next, 'skip-next', () => ctx.run(adapter.next()), 'cm-now-skip');
  const NEXT_REPEAT = { off: 'all', all: 'one', one: 'off' };
  const repeat = btn(t.repeat, 'repeat', () => ctx.run(adapter.setOrder(barToOrder({ shuffle: false, repeat: NEXT_REPEAT[orderToBar(ctx.player.order).repeat] }))), 'cm-now-toggle');

  const lyricsBox = h('div', { class: 'cm-now-lyrics' });
  const lyrics = bag.add(M.createLyricsView(lyricsBox, { label: t.lyrics, height: '100%', resumeAfter: 5000, state: 'empty', onSeek: e => ctx.run(adapter.seek(e.time)) }, S));

  let shown = null, ctl = null, gone = false;
  bag.add(() => { gone = true; }); // (`box` may outlive these parts)
  function render() {
    const c = ctx.currentTrack(), p = ctx.player;
    if (!c) { tint(box, null); also(null); return; }
    const o = orderToBar(p.order), playing = ctx.isActive();
    like.update({ pressed: !!c.liked, icon: c.liked ? 'heart-filled' : 'heart', label: c.liked ? t.unlike : t.like });
    play.update({ icon: playing ? 'pause' : 'play', label: playing ? t.pause : t.play });
    shuffle.element.setAttribute('aria-pressed', String(o.shuffle));
    repeat.update({ icon: o.repeat === 'one' ? 'repeat-one' : 'repeat', label: o.repeat === 'one' ? t.repeatOne : o.repeat === 'all' ? t.repeatAll : t.repeat });
    repeat.element.setAttribute('aria-pressed', String(o.repeat !== 'off'));
    seek.update({ position: p.position, duration: p.duration });
    const qb = !p.remote && p.state !== 'error' && p.state !== 'stopped'
      ? formatQualityBadge({ ...(p.qualitySource ?? {}), track: c, locale: ctx.prefs.locale })
      : { text: '', isLossless: false };
    qualityBadge.hidden = !qb.text;
    qualityBadge.textContent = qb.text;
    qualityBadge.toggleAttribute('data-lossless', qb.isLossless);
    if (qb.text) qualityBadge.setAttribute('aria-label', t.currentQuality(qb.text));
    else qualityBadge.removeAttribute('aria-label');
    const another = shown !== c.id;
    if (another) {
      shown = c.id;
      art.update({ src: ctx.art(c.albumId) });
      title.textContent = c.title; title.href = `#/album/${c.albumId}`;
      artist.textContent = c.artist; artist.href = `#/artist/${c.artistId}`;
      tint(box, ctx.lib.albums.get(c.albumId)?.color);
      ctx.albumColor(c.albumId).then(col => { if (col && !gone && shown === c.id) tint(box, col); });
      ctl = showLyrics(ctx, lyrics, c, ctl);
    }
    also(c, another);
  }
  /** Begins to follow the player: once the parts are where they belong. */
  function start() {
    render();
    bag.add(ctx.on('player', render));
    bag.add(ctx.on('tracks', ids => { if (ids.has(ctx.player.trackId)) render(); }));
    bag.add(ctx.on('position', pos => { if (!seek.dragging) seek.update({ position: pos }); lyrics.update({ position: pos }); }));
    bag.add(() => ctl?.abort());
  }
  return { artBox, art, meta, seekBox, transport, lyricsBox, start };
}

export function nowView(holder, route, ctx) {
  const { t, UI, S } = ctx, bag = scope();
  holder.classList.add('cm-now');
  const empty = h('div', { class: 'cm-now-empty' });
  const stage = h('div', { class: 'cm-now-stage' });
  holder.append(empty, stage);
  bag.add(UI.createEmptyState(empty, { title: t.nothingPlaying, message: t.nothingPlayingMsg, action: { label: t.home, onClick: () => ctx.go('/') } }, S));

  const context = h('p', { class: 'cm-now-context' });
  const parts = nowParts(ctx, bag, { box: holder, render(c, another) {
    empty.hidden = !!c; stage.hidden = !c;
    if (!c) return;
    const from = ctx.player.context?.label;
    context.textContent = from ? `${t.nowPlaying} · ${from}` : t.nowPlaying;
    if (another) albumLink.href = `#/album/${c.albumId}`;
  } });

  // ------------------------------------------------ what else: the queue, the album, the full lyrics
  const links = h('div', { class: 'cm-now-links' });
  bag.add(UI.createButton(links, { label: t.queue, icon: 'queue', variant: 'ghost', onClick: () => ctx.panel.show('queue') }, S));
  links.append(h('a', { class: 'cm-now-link', href: '#/lyrics' }, ic('lyrics'), h('span', {}, t.lyrics)));
  const albumLink = h('a', { class: 'cm-now-link' }, ic('album'), h('span', {}, t.goAlbum));
  links.append(albumLink);
  // where it plays, and the device picker
  const pickSlot = h('span', { class: 'cm-output cm-now-devices' });
  links.append(pickSlot);
  const devicePicker = mountDevicePicker(pickSlot, ctx, { placement: 'top' });
  bag.add(() => devicePicker.destroy());
  const where = whereLine(ctx, 'cm-now-where');
  bag.add(where.off);

  stage.append(h('div', { class: 'cm-now-main' }, context, parts.artBox, parts.meta, parts.seekBox, parts.transport, where.el, links), parts.lyricsBox);
  parts.start();
  return { title: t.nowPlaying, destroy: () => bag.destroy() };
}
