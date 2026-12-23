// Lyrics in the main view, large, on the playing album's colour; the kit's lyrics view follows the song, stops
// following when the person scrolls, and seeks when a line is chosen.
import { h } from '../dom.js';
import { scope, tint, tintFrom, showLyrics } from './common.js';

export function lyricsView(holder, route, ctx) {
  const t = ctx.t, bag = scope();
  holder.classList.add('cm-lyrics-page');
  const head = h('div', { class: 'cm-lyrics-head' });
  const box = h('div', { class: 'cm-lyrics-box' });
  holder.append(head, box);
  const view = bag.add(ctx.M.createLyricsView(box, { label: t.lyrics, height: '100%', resumeAfter: 5000, state: 'loading', onSeek: e => ctx.run(ctx.adapter.seek(e.time)) }, ctx.S));
  let shownId = null, ctl = null;
  const load = () => {
    const tr = ctx.currentTrack();
    if (tr?.id === shownId) return;
    shownId = tr?.id ?? null;
    const al = tr && ctx.lib.albums.get(tr.albumId);
    tint(holder, al?.color); tintFrom(holder, ctx, al?.id);
    head.replaceChildren(...(tr ? [h('span', { class: 'cm-hero-kind' }, t.lyrics), h('h1', {}, tr.title), h('p', {}, tr.artist)] : [h('h1', {}, t.lyrics)]));
    if (!tr) { view.update({ lines: null, state: 'empty' }); return; }
    ctl = showLyrics(ctx, view, tr, ctl);
  };
  load();
  bag.add(ctx.on('player', load));
  bag.add(ctx.on('position', pos => view.update({ position: pos })));
  bag.add(() => ctl?.abort());
  return { title: t.lyrics, destroy: () => bag.destroy() };
}
