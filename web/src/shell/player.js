// A phone's Now playing: a sheet over the page (#/now, app.js), out of the mini player. It has the parts the page has on a
// wide window (views/now.js), placed for a hand: the cover, or the lyrics or the queue in its place, then the song, the
// seek bar and the controls. A finger draws it up and down (rule I3), and changes the song on the cover (shell/swipe.js);
// every such move has a button. It is always dark (rule V2), and made anew each time: closed, there is nothing of it.
import { h, ic } from '../dom.js';
import { scope } from '../views/common.js';
import { nowParts } from '../views/now.js';
import { mountDevicePicker, whereLine } from './devices.js';
import { mountQueue } from './queue.js';
import { trackSwipe, anySong } from './swipe.js';
import { follow, focusByFinger } from '../gestures.js';
import { MOTION_ROLES } from '../../vendor/creeperux-gui/tokens.js';

const FAR = 0.33, FLICK = 900;                                  // where a finger lets go: of the way; px a second (rule I3)
const OPEN = MOTION_ROLES.sheet.r * 1000, CLOSE = 200;          // ms, when nothing says how fast
const within = (v, from, to) => Math.min(to, Math.max(from, v));

/** → { isOpen, open(how), close(how), finger }: `how`: { quiet } for at once, or the pace a finger gave it ({ ms, curve }). `finger`: what follow() takes for
 *  `y` on the mini player, which draws the sheet up. */
export function mountPlayer(ctx, mini) {
  const { t, UI, P, S, root } = ctx;
  const el = h('section', { class: 'cm-now cm-player cx-ui', role: 'dialog', 'aria-modal': 'true', 'aria-label': t.nowPlaying, 'data-theme': 'dark', hidden: '' });
  root.append(el);
  // a link in it leads to a page that takes its place, as ctx.go() does it
  el.addEventListener('click', e => {
    const link = e.target.closest?.('a[href^="#/"]');
    if (link && !e.defaultPrevented && e.button === 0 && !(e.ctrlKey || e.metaKey || e.shiftKey || e.altKey)) { e.preventDefault(); ctx.go(link.getAttribute('href').slice(1)); }
  });
  let isOpen = false, bag = null, ticket = 0;

  // ------------------------------------------------ what is in it
  function build() {
    bag = scope();
    // (a theme of its own begins the kit's values anew: the density goes with it)
    if (root.dataset.density) el.dataset.density = root.dataset.density; else delete el.dataset.density;
    const song = () => ctx.currentTrack();
    const head = h('div', { class: 'cm-now-head' }, h('button', { type: 'button', class: 'cm-round-btn cm-now-close', 'aria-label': t.collapse, onClick: () => ctx.closeNow() }, ic('chevron-down')));
    const from = h('p', { class: 'cm-now-from' }), where = whereLine(ctx, 'cm-now-where');
    bag.add(where.off);
    head.append(h('div', { class: 'cm-now-context' }, where.el, h('p', { class: 'cm-now-kind' }, t.nowPlaying), from));
    const more = bag.add(UI.createMenuButton(head, { label: t.more, icon: 'more', iconOnly: true, variant: 'ghost', placement: 'bottom-end',
      items: () => (song() ? ctx.trackMenu([song().id]) : []), onSelect: e => { if (song()) ctx.onTrackMenu(e.item, [song().id]); } }, S));
    more.element.classList.add('cm-now-more');

    const strip = h('div', { class: 'cm-now-strip' }), cover = h('div', { class: 'cm-now-cover' }, strip);
    const queueBox = h('div', { class: 'cm-now-queue' }), body = h('div', { class: 'cm-now-body' });
    const empty = h('div', { class: 'cm-now-empty' });
    bag.add(UI.createEmptyState(empty, { title: t.nothingPlaying, message: t.nothingPlayingMsg }, S));
    const parts = nowParts(ctx, bag, { box: el, render(c) {
      empty.hidden = !!c; body.hidden = !c; more.element.hidden = !c;
      from.textContent = c ? ctx.player.context?.label ?? '' : '';
    } });
    strip.append(parts.artBox);

    // the lyrics or the queue in the cover's place
    const place = { cover, lyrics: parts.lyricsBox, queue: queueBox }, buttons = {};
    let shown = 'cover', queue = null;
    function show(part) {
      shown = part;
      if (part === 'queue') queue ??= bag.add(mountQueue(queueBox, ctx, { phone: true }));
      for (const [id, box] of Object.entries(place)) box.hidden = id !== part;
      for (const [id, b] of Object.entries(buttons)) b.element.setAttribute('aria-pressed', String(id === part));
      ctx.motion?.reveal(place[part], { y: 0 });
    }
    const foot = h('div', { class: 'cm-now-links' });
    const toggle = (id, label, icon) => { buttons[id] = bag.add(UI.createIconButton(foot, { label, icon, onClick: () => show(shown === id ? 'cover' : id) }, S)); buttons[id].element.classList.add('cm-now-part'); };
    toggle('lyrics', t.lyrics, 'lyrics');
    const devices = h('span', { class: 'cm-output cm-now-devices' });
    foot.append(devices);
    bag.add(mountDevicePicker(devices, ctx, { placement: 'top', phone: true }));
    toggle('queue', t.queue, 'queue');
    show('cover');

    body.append(h('div', { class: 'cm-now-middle' }, cover, parts.lyricsBox, queueBox), parts.meta, parts.seekBox, parts.transport, foot);
    el.replaceChildren(head, empty, body);
    parts.start();

    const image = parts.art.root.querySelector('img');
    const swipe = bag.add(trackSwipe(ctx, strip, { gap: 20, ready: () => image.decode().catch(() => {}),
      beside(c) {
        const el = h('div', { class: 'cm-now-art' }), image = c && P.createImage(el, { alt: '', lazy: false, placeholder: 'album', shape: 'rounded', src: ctx.art(c.albumId) }, S);
        if (!c) el.append(anySong('cm-now-any'));
        return { el, image };
      } }));
    follow(cover, { x: swipe, y: finger(false) });
    follow(head, { y: finger(false) });
  }
  function show() { ticket++; el.inert = false; if (!el.hidden) return; build(); el.hidden = false; }
  function hide() { el.hidden = true; bag?.destroy(); bag = null; el.replaceChildren(); ctx.motion?.reset(el); }

  // ------------------------------------------------ open and closed
  // The page under it can be used only while the sheet is closed, or on its way there; the focus goes with that.
  const focus = (el, { ms }) => { if (ms) focusByFinger(el); else el?.focus({ preventScroll: true }); };
  const miniTop = () => mini.getBoundingClientRect().top || el.clientHeight;
  function open({ quiet = false, ...pace } = {}) {
    if (isOpen) return;
    const drawn = !el.hidden; // the finger brought it, or it had not gone yet: on from where it is
    isOpen = true; show();
    ctx.ws.root.inert = true; root.dataset.player = 'open';
    focus(el.querySelector('.cm-now-close'), pace);
    if (quiet) { ctx.motion?.place(el, { y: 0, o: 1 }); return; }
    if (drawn) { ctx.motion.glide(el, { y: 0, o: 1 }, { ms: OPEN, ...pace }); return; }
    const my = ticket;
    ctx.motion.place(el, { y: ctx.motion.still ? 0 : miniTop(), o: ctx.motion.still ? 0 : 1 });
    requestAnimationFrame(() => { if (my === ticket) ctx.motion.glide(el, { y: 0, o: 1 }, { ms: OPEN }); }); // (once it has been drawn)
  }
  async function close({ quiet = false, ...pace } = {}) {
    if (!isOpen) return;
    isOpen = false;
    const had = el.contains(document.activeElement) || document.activeElement === document.body;
    ctx.ws.root.inert = false; delete root.dataset.player; el.inert = true;
    if (had) focus(mini.querySelector('a'), pace);
    await leave(quiet ? null : { y: el.clientHeight }, { ms: CLOSE, curve: 'in', ...pace });
  }
  async function leave(to, pace) {
    const my = ++ticket;
    if (to && await ctx.motion.glide(el, ctx.motion.still ? { o: 0 } : to, pace) === false) return;
    if (my === ticket) hide();
  }
  document.addEventListener('keydown', e => { if (e.key === 'Escape' && isOpen && !e.defaultPrevented) { e.preventDefault(); ctx.closeNow(); } });

  // ------------------------------------------------ a finger draws it: up from the mini player, down from its top or cover
  function finger(up) {
    let way = 1, share = 0;
    const put = () => ctx.motion.place(el, up ? { y: way * (1 - share), o: Math.min(1, share * 6) } : { y: way * share, o: 1 });
    /** The rest of the way at the finger's pace, within reason. */
    const pace = (left, speed, opens) => {
      const ms = speed > 0 ? left / speed * 1000 : Infinity;
      return opens ? { ms: within(ms, 140, OPEN) } : { ms: within(ms, 100, CLOSE), curve: speed >= FLICK ? 'line' : 'in' };
    };
    const left = () => !up && !isOpen; // closed another way under the finger: it is on its way out, and goes on
    return {
      dir: up ? -1 : 1,
      start() { if (left()) return; way = up ? miniTop() : el.clientHeight; share = 0; if (up) show(); else ticket++; put(); },
      move(d) { if (left()) return; share = within((up ? -d : d) / way, 0, 1); put(); },
      end(v) {
        const on = up ? -v : v;
        if (!left()) settle(share > FAR && on > -FLICK || on > FLICK, on);
      },
      cancel: () => { if (!left()) settle(false, 0); },
    };
    function settle(done, on) {
      const p = pace(way * (done ? 1 - share : share), done ? on : -on, up === done);
      if (up) { if (done) { ctx.go('/now'); open(p); } else leave({ y: way, o: 0 }, p); }
      else if (done) ctx.closeNow(p); else ctx.motion.glide(el, { y: 0 }, p);
    }
  }
  return { get isOpen() { return isOpen; }, open, close, finger: finger(true) };
}
