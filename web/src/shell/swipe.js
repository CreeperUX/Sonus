// Changing the song with a swipe (rule I3): what plays follows the finger, the songs before and after it at its sides. Past
// 30 % of the way, or with a flick, it goes on to the one that shows; at an end of the list it gives a little and comes
// back. To the left is the next song, to the right the one that is seen there: the song before, also when this one has
// been playing for more than three seconds (rule T1 is the button's).
import { h, ic } from '../dom.js';
import { MOTION_ROLES } from '../../vendor/creeperux-gui/tokens.js';

const FAR = 0.3, FLICK = 700;     // of the way; px a second
const GIVE = 0.18;                // how far it gives at an end, of the way
const REFUSED = 1500;             // ms: another device or the server has the word, and did not say anything
const SETTLE = MOTION_ROLES.push.d * 1000, SLOWEST = MOTION_ROLES.sheet.r * 1000, FASTEST = 100;
const give = (d, most) => Math.sign(d) * most * Math.abs(d) / (Math.abs(d) + most * 2);
const pace = (way, speed) => ({ ms: speed > 1 ? Math.min(SLOWEST, Math.max(FASTEST, way / speed * 1000)) : SETTLE });

/**
 * `strip` shows the song that plays. `beside(song, dir)` makes what shows another one next to it, 1 after it and −1 before:
 * { el, image } (null: chosen at random, so nobody knows yet); `gap`: px between them; `ready()`: resolves once `strip` shows
 * the new song. Answers with what follow() takes for `x`, and `destroy`.
 */
export function trackSwipe(ctx, strip, { beside, gap = 0, ready = async () => {} }) {
  const { adapter } = ctx, sides = new Map(); // 1: after it, −1: before it → { id, el }
  let busy = false, x = 0, ticket = 0, owed = null;
  strip.style.setProperty('--cm-gap', `${gap}px`);
  /** What is at the sides now. An id, null: nothing, undefined: nobody knows yet. */
  function fill() {
    if (busy || !ctx.phone) return;
    const a = adapter.around?.() ?? { next: null, previous: null };
    for (const [dir, id] of [[-1, a.previous], [1, a.next]]) {
      const was = sides.get(dir);
      if (was && was.id === id) continue;
      was?.destroy(); sides.delete(dir);
      if (id === null) continue;
      const { el, image } = beside(id === undefined ? null : ctx.track(id) ?? null, dir);
      el.classList.add('cm-beside'); el.dataset.side = dir > 0 ? 'after' : 'before'; el.setAttribute('aria-hidden', 'true');
      strip.append(el); sides.set(dir, { id, destroy() { image?.destroy(); el.remove(); } });
    }
  }
  const place = to => { x = to; ctx.motion.place(strip, { x }); };
  const glide = (to, how) => { x = to; return ctx.motion.glide(strip, { x }, how); };
  /** The song is changed at the end of the way. A finger that comes sooner, or the end of all this, does not lose it. */
  const pay = () => { const go = owed; owed = null; go?.(); };
  const free = () => { busy = false; strip.removeAttribute('data-swiping'); fill(); };
  async function back(speed = 0) { const my = ++ticket; if (await glide(0, pace(Math.abs(x), speed)) !== false && my === ticket) free(); }
  async function skip(dir, speed) {
    const my = ++ticket;
    owed = () => ctx.run(dir > 0 ? adapter.next() : (adapter.previousTrack ?? adapter.previous)());
    if (ctx.motion.still) { place(0); free(); pay(); return; }
    const to = -dir * (strip.clientWidth + gap);
    busy = true;
    await glide(to, pace(Math.abs(to - x), speed));
    if (my !== ticket) return;
    const from = ctx.player.trackId;
    // the other song stays where it is until this one is it: no flash of the one that played
    let off, timer;
    const came = new Promise(done => {
      off = ctx.on('player', ({ player }) => { if (player.trackId !== from) done(true); });
      timer = setTimeout(done, REFUSED, false);
      if (sides.get(dir)?.id === from) done(true); // (a list of one song, repeated)
    });
    pay();
    const yes = await came; off(); clearTimeout(timer);
    if (my !== ticket) return;
    if (!yes) { back(); return; }
    await Promise.race([ready(), new Promise(r => setTimeout(r, 500))]);
    if (my === ticket) { place(0); free(); }
  }
  const offs = ['player', 'queue'].map(type => ctx.on(type, fill));
  fill();
  return {
    start() { ticket++; pay(); busy = false; fill(); strip.toggleAttribute('data-swiping', true); },
    move(d) { const way = strip.clientWidth + gap; place(sides.has(d < 0 ? 1 : -1) ? Math.max(-way, Math.min(way, d)) : give(d, way * GIVE)); },
    end(v) {
      const dir = x < 0 ? 1 : -1, on = -dir * v, far = Math.abs(x) > (strip.clientWidth + gap) * FAR; // on: px a second the way it went
      if (x && sides.has(dir) && (far && on > -FLICK || on > FLICK)) skip(dir, Math.max(0, on)); else back(Math.abs(v));
    },
    cancel: () => back(),
    destroy() { ticket++; for (const off of offs) off(); for (const side of sides.values()) side.destroy(); sides.clear(); pay(); },
  };
}

/** The place of a song that is chosen at random: nobody knows it yet. */
export const anySong = cls => h('span', { class: cls }, ic('shuffle'));
