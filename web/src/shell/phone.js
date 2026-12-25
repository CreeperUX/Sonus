// The bottom of a phone-width window: a mini player (cover, song, like, play / pause, a line of progress; tapping it, or
// drawing it up, opens Now playing, #/now: shell/player.js; swiping it changes the song) above three tabs (Home, Search,
// Library). It sits in the workspace's bottom region next to the playback bar; the stylesheet shows one or the other by
// width (--cm-phone, styles.css), so nothing here measures the window, and both follow the same player.
import { h, ic } from '../dom.js';
import { tint } from '../views/common.js';
import { whereLine } from './devices.js';
import { mountPlayer } from './player.js';
import { trackSwipe, anySong } from './swipe.js';
import { follow } from '../gestures.js';
import { TABS } from '../views/index.js';

export function mountPhone(slot, ctx) {
  const { t, P, S } = ctx;
  const root = h('div', { class: 'cm-phone' });
  slot.append(root);

  // ------------------------------------------------ the mini player
  const artBox = h('span', { class: 'cm-mini-art' });
  const art = P.createImage(artBox, { alt: '', lazy: false, placeholder: 'music', shape: 'rounded' }, S);
  const title = h('span', { class: 'cm-mini-title' }), artist = h('span', { class: 'cm-mini-artist' });
  // Sonus Connect: while another device plays, a strip under the song says which (pressed: the devices); when none does,
  // where it played last stands in the artist's place
  const last = whereLine(ctx, 'cm-mini-last', { text: true }).el, where = whereLine(ctx, 'cm-mini-where').el;
  const strip = h('span', { class: 'cm-mini-strip' }, artBox, h('span', { class: 'cm-mini-text' }, title, last, artist));
  const open = h('a', { class: 'cm-mini-open', href: '#/now', title: t.openNow, draggable: 'false' }, strip);
  const like = h('button', { type: 'button', class: 'cm-mini-btn', onClick: () => { const c = ctx.currentTrack(); if (c) ctx.setLiked(c.id, !c.liked); } });
  const play = h('button', { type: 'button', class: 'cm-mini-btn cm-mini-play', onClick: () => ctx.togglePlay() });
  const line = h('span', { class: 'cm-mini-line', 'aria-hidden': 'true' }, h('i'));
  const mini = h('div', { class: 'cm-mini', role: 'group', 'aria-label': t.player }, h('div', { class: 'cm-mini-row' }, open, like, play), line, where);
  root.append(mini);

  let shown;
  function render() {
    const c = ctx.currentTrack(), playing = ctx.isActive();
    mini.hidden = !c;
    if (!c) { shown = null; return; }
    if (shown !== c.id) {
      shown = c.id; art.update({ src: ctx.art(c.albumId) }); title.textContent = c.title; artist.textContent = c.artist;
      tint(mini, ctx.lib.albums.get(c.albumId)?.color);
      ctx.albumColor(c.albumId).then(col => { if (col && shown === c.id) tint(mini, col); });
    }
    like.replaceChildren(ic(c.liked ? 'heart-filled' : 'heart')); like.setAttribute('aria-label', c.liked ? t.unlike : t.like); like.setAttribute('aria-pressed', String(!!c.liked));
    play.replaceChildren(ic(playing ? 'pause' : 'play')); play.setAttribute('aria-label', playing ? t.pause : t.play);
    mini.dataset.state = ctx.player.state;
    progress(ctx.player.position);
  }
  const progress = pos => { const d = ctx.player.duration; line.firstChild.style.width = d > 0 ? `${Math.min(100, Math.max(0, pos / d * 100))}%` : '0'; };
  render();
  ctx.on('player', render);
  ctx.on('tracks', ids => { if (ids.has(ctx.player.trackId)) render(); });
  ctx.on('position', progress);

  // ------------------------------------------------ the player it opens, and the finger on it
  const player = mountPlayer(ctx, mini), image = art.root.querySelector('img');
  const swipe = trackSwipe(ctx, strip, { ready: () => image.decode().catch(() => {}),
    beside(c, dir) {
      const box = h('span', { class: 'cm-mini-art' });
      const image = c && P.createImage(box, { alt: '', lazy: false, placeholder: 'music', shape: 'rounded', src: ctx.art(c.albumId) }, S);
      if (!c) box.append(anySong('cm-mini-any'));
      return { image, el: h('span', { class: 'cm-mini-strip' }, box, h('span', { class: 'cm-mini-text' }, h('span', { class: 'cm-mini-title' }, c?.title ?? (dir > 0 ? t.randomNext : t.randomPrevious)), h('span', { class: 'cm-mini-artist' }, c?.artist ?? t.randomPick))) };
    } });
  follow(mini, { x: swipe, y: player.finger });

  // ------------------------------------------------ the tabs
  // (their names are icons' names too: home, search, library)
  const tabs = new Map(Object.entries(TABS).map(([id, path]) => [id, h('a', { class: 'cm-tab', href: `#${path}` }, h('span', { class: 'cm-tab-icon' }, ic(id)), h('span', {}, t[id]))]));
  root.append(h('nav', { class: 'cm-tabs', 'aria-label': t.nav }, [...tabs.values()]));
  const mark = () => { for (const [id, a] of tabs) { if (id === ctx.tab) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current'); } };
  mark();
  ctx.on('route', mark);
  return player;
}
