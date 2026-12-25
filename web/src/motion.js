// The app's own motion, on top of what the kit's components already do (menus, overlays, toasts, the side panels,
// reordering): a view rises in as it opens, with what is on screen following in a short stagger; a new track settles
// into the bar and the Now playing panel; liking a song pops the heart; play / pause buttons give a small bounce.
// It runs on the kit's motion core (transform and opacity only, on the compositor; a new target interrupts from where
// the element is) with a few extra roles. With prefers-reduced-motion every movement becomes at most a short fade.
// Lists are never animated as they update (the kit keeps them instant), and nothing runs while scrolling or dragging.
import { createMotion } from '../vendor/creeperux-gui/motion-core.js';
import { MOTION_ROLES } from '../vendor/creeperux-gui/tokens.js';
import { MOVE } from './values.js';

const ROLES = {
  ...MOTION_ROLES,
  'cm-view': { t: 'tween', d: 0.15, e: [0.2, 0.8, 0.2, 1] },  // the view itself (rule V4, as the Windows app)
  'cm-rise': { t: 'tween', d: 0.22, e: [0.2, 0.8, 0.2, 1] },  // the parts of a view, staggered
  'cm-cover': { t: 'spring', r: 0.5, z: 0.86 },              // artwork settling in
  'cm-pop': { t: 'spring', r: 0.3, z: 0.5 },                  // a toggle answering a press
};
const STAGGER = MOVE.rowDelay, MAX_PARTS = MOVE.rowCount;
// what rises in when a view opens, in reading order; only what is on screen moves
const PARTS = '.cm-hero-art, .cm-hero-text, .cm-greeting, .cm-actions, .cm-quick-item, .cm-shelf-head, .cm-shelf-row > [role="listitem"], .cm-grid > [role="listitem"], .cm-genres > [role="listitem"]';

export function createAppMotion(ctx, root) {
  const m = createMotion({ roles: ROLES });
  const onScreen = (el, box) => { const b = el.getBoundingClientRect(); return b.width > 0 && b.bottom > box.top && b.top < box.bottom; };

  // ------------------------------------------------ what a finger draws (the phone's player, a swipe to another song)
  const CURVE = { out: MOTION_ROLES.enter.e, in: MOTION_ROLES.exit.e, line: [1 / 3, 1 / 3, 2 / 3, 2 / 3] };
  /** Puts `el` there: { x, y, o }, at once. */
  const place = (el, to) => m.animate(el, to, { role: 'instant' });
  /** On from where it is, in `ms`. False when something else took over on the way. With reduced motion it is there at once. */
  function glide(el, to, { ms, curve = 'out' }) {
    ROLES['cm-glide'] = { t: 'tween', d: ms / 1000, e: CURVE[curve] };
    return m.animate(el, to, { role: 'cm-glide' });
  }

  /**
   * A phone's page in place of another (rule V4): one that is opened comes in from the right, going back turns that round, and
   * another tab only fades. `old` lies over the page where it stood, and is there until the promise resolves.
   */
  function turnPage(holder, old, how) {
    const part = (el, frames, role, delay = 0) => el.animate(frames, { duration: role.d * 1000, delay: delay * 1000, easing: `cubic-bezier(${role.e})`, fill: 'both' });
    const step = m.isReduced || how === 'tab' ? 0 : ctx.ws.main.clientWidth * MOVE.pushShare * (how === 'back' ? -1 : 1);
    const { push, enter, exit, view } = MOTION_ROLES, runs = [];
    // (the page coming back, and the one that makes room, are under the other: they go half the way)
    if (step) runs.push(part(holder, [{ translate: `${step > 0 ? step : step / 2}px` }, { translate: '0px' }], push), part(old, [{ translate: '0px' }, { translate: `${step > 0 ? -step / 2 : -step}px` }], push));
    runs.push(part(holder, [{ opacity: 0 }, { opacity: 1 }], step ? enter : view, step ? 0.03 : 0.04));
    Promise.all(runs.map(r => r.finished)).then(() => { for (const r of runs) r.cancel(); }, () => {});
    return part(old, [{ opacity: 1 }, { opacity: 0 }], exit).finished.catch(() => {});
  }

  /** A view that was just mounted (not one re-rendered in place): rise in. `how`: 'quiet' (search results replacing each
   *  other while typing): only a short fade, so the page does not jump on every key. (A phone's pages: turnPage.) */
  function enterView(holder, { how = 'forward' } = {}) {
    if (how === 'quiet') { m.animate(holder, { o: 1 }, { role: 'cm-view', from: { o: 0.4 } }); return; }
    m.animate(holder, { o: 1, y: 0 }, { role: 'cm-view', from: { o: 0, y: MOVE.pageRise } });
    const box = ctx.ws.main.getBoundingClientRect();
    const parts = [...holder.querySelectorAll(PARTS)].filter(el => onScreen(el, box)).slice(0, MAX_PARTS);
    parts.forEach((el, i) => {
      const art = el.classList.contains('cm-hero-art');
      m.animate(el, art ? { o: 1, sx: 1, sy: 1 } : { o: 1, y: 0 }, { role: art ? 'cm-cover' : 'cm-rise', from: art ? { o: 0, sx: 0.94, sy: 0.94 } : { o: 0, y: MOVE.rowRise }, delay: i * STAGGER });
    });
  }

  /** New content in place of other (the panel's Now playing / queue, search results by kind): fade and rise a little. */
  function reveal(el, { y = 8 } = {}) { if (el && !el.hidden) m.animate(el, { o: 1, y: 0 }, { role: 'cm-rise', from: { o: 0, y } }); }

  /** A different track is loaded: its artwork and title settle into the bar and the Now playing panel. */
  function newTrack() {
    for (const el of root.querySelectorAll('.ui-pb-art, .ui-np-art')) m.animate(el, { o: 1, sx: 1, sy: 1 }, { role: 'cm-cover', from: { o: 0.2, sx: 0.9, sy: 0.9 } });
    for (const el of root.querySelectorAll('.ui-pb-text, .ui-np-text')) m.animate(el, { o: 1, x: 0 }, { role: 'cm-rise', from: { o: 0, x: -10 }, delay: 0.04 });
  }
  const offPlayer = ctx.on('player', ({ player, prev }) => { if (prev && player.trackId && player.trackId !== prev.trackId) newTrack(); });

  // presses: liking pops the heart (only when it turns on); play / pause bounce their icon
  const onClick = e => {
    const like = e.target.closest?.('.ui-pb-like, .ui-np-like, .ui-track-like');
    if (like && like.getAttribute('aria-pressed') === 'false') { m.animate(like, { sx: 1, sy: 1 }, { role: 'cm-pop', from: { sx: 1.35, sy: 1.35 } }); return; }
    // play / pause, and the bar's toggles (shuffle, repeat, lyrics, queue, mute) answer with their icon
    const play = e.target.closest?.('.ui-pb-play, .cm-play, .ui-mcard-play, .ui-pb .ui-media-toggle, .ui-volume-mute');
    const icon = play?.querySelector('svg');
    if (icon) m.animate(icon, { sx: 1, sy: 1 }, { role: 'cm-pop', from: { sx: 0.7, sy: 0.7 } });
  };
  root.addEventListener('click', onClick);

  return {
    enterView, turnPage, reveal, place, glide, reset: m.reset,
    /** Movement is reduced: it is asked for by the system, and what a finger does not hold does not move (rule V5). */
    get still() { return m.isReduced; },
    destroy() { offPlayer(); root.removeEventListener('click', onClick); m.destroy?.(); },
  };
}
