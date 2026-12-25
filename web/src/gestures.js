// What fingers do that a page does not get by itself. Everything here has a button that does the same (rule I3).

const PRESS_MS = 500, SLOP = 8;
/**
 * A long press on something with a menu (`selector`) opens it, as a right click does: Safari on an iPhone sends no
 * `contextmenu`, so it is sent for it; where the browser sends its own, one of the two counts. The finger that lets go
 * then presses nothing.
 */
export function longPress(selector) {
  let press = null, opened = 0;
  const cancel = () => { if (press) { clearTimeout(press.timer); press = null; } };
  document.addEventListener('pointerdown', e => {
    cancel(); opened = 0;
    const on = e.pointerType === 'touch' && e.isPrimary && e.target.closest?.(selector);
    if (!on) return;
    press = { x: e.clientX, y: e.clientY, timer: setTimeout(() => {
      press = null;
      e.target.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: e.clientX, clientY: e.clientY }));
    }, PRESS_MS) };
  }, true);
  document.addEventListener('contextmenu', e => {
    if (!e.target.closest?.(selector)) return;
    if (opened) { e.preventDefault(); e.stopPropagation(); return; } // the other one of the two
    if (e.pointerType === 'touch' || !e.isTrusted) { cancel(); opened = 1; }
  }, true);
  document.addEventListener('pointermove', e => { if (press && Math.hypot(e.clientX - press.x, e.clientY - press.y) > SLOP) cancel(); }, true);
  for (const type of ['pointerup', 'pointercancel', 'scroll']) document.addEventListener(type, cancel, true);
  document.addEventListener('click', e => { if (opened && e.target.closest?.(selector)) { e.preventDefault(); e.stopPropagation(); } opened = 0; }, true);
}

/** A finger that comes down beside an open menu closes it, and does nothing else: what is under it is neither pressed, nor
 *  moved, nor held. Also over what the menu belongs to, which the kit leaves open: its button would open it again. */
export function closingTaps(overlays) {
  const menus = () => overlays.stack.map(l => l.element).filter(el => el.matches('.ui-menu, .ui-popover')); // (not the list of a field)
  let were = []; // the ones the finger came down beside
  window.addEventListener('pointerdown', e => {
    were = e.pointerType === 'touch' ? menus() : [];
    if (!were.includes(overlays.top) || were.some(el => el.contains(e.target))) were = [];
  }, true);
  document.addEventListener('pointerdown', e => { if (were.length) e.stopImmediatePropagation(); }, true); // after the kit's own, which closes them
  window.addEventListener('click', e => {
    const beside = e.detail ? were : []; were = [];
    if (!beside.length) return;
    e.preventDefault(); e.stopPropagation();
    for (const _ of beside) if (beside.includes(overlays.top)) overlays.handleBack(); // (a submenu, then its menu)
  }, true);
}

/** The focus goes to `el` because of a finger: the ring stays away until a key is pressed. */
export function focusByFinger(el) {
  if (!el) return;
  const off = () => { el.removeAttribute('data-touched'); el.removeEventListener('blur', off); document.removeEventListener('keydown', off, true); };
  el.setAttribute('data-touched', '');
  el.addEventListener('blur', off); document.addEventListener('keydown', off, true);
  el.focus({ preventScroll: true });
}

const RECENT = 100; // ms: how fast a finger is, is what it did last
/**
 * One finger on `el`, where the page does not scroll with it (touch-action in the stylesheet). Once it has moved it is
 * going sideways (`x`) or up and down (`y`), and stays with that. Each: { dir, start(), move(d), end(speed), cancel() }, or
 * null where nothing answers; `dir`: 1 or −1 when it can only begin that way; `d` in px from where it began, on the
 * screen (what it moves may be `el` itself), `speed` in px a second. The finger that lets go then presses nothing.
 */
export function follow(el, { x = null, y = null }) {
  let g = null, until = 0;
  const see = e => { g.seen.push([e.timeStamp, g.on === x ? e.clientX : e.clientY]); if (g.seen.length > 40) g.seen.splice(0, 20); };
  const speed = () => {
    const [t1, p1] = g.seen.at(-1), [t0, p0] = g.seen.find(([t]) => t1 - t <= RECENT);
    return (p1 - p0) / Math.max(16, t1 - t0) * 1000;
  };
  el.addEventListener('pointerdown', e => {
    until = 0;
    if (e.pointerType === 'mouse' || !e.isPrimary) return;
    g = { id: e.pointerId, x: e.clientX, y: e.clientY, t: e.timeStamp, on: null, from: 0, seen: [] };
  });
  el.addEventListener('pointermove', e => {
    if (e.pointerId !== g?.id) return;
    if (!g.on) {
      const dx = e.clientX - g.x, dy = e.clientY - g.y, sideways = Math.abs(dx) > Math.abs(dy), d = sideways ? dx : dy;
      if (Math.abs(d) <= SLOP) return;
      const on = sideways ? x : y;
      if (!on || on.dir && on.dir !== Math.sign(d)) { g = null; return; }
      g.on = on;
      g.from = sideways ? g.x + Math.sign(d) * SLOP : g.y; // (sideways it starts without a jump)
      g.seen.push([g.t, sideways ? g.x : g.y]);
      try { el.setPointerCapture(g.id); } catch { /* it is gone already */ }
      on.start();
    }
    see(e);
    g.on.move(g.seen.at(-1)[1] - g.from);
  });
  el.addEventListener('pointerup', e => {
    if (e.pointerId !== g?.id) return;
    if (g.on) { see(e); until = e.timeStamp + 400; g.on.end(speed()); }
    g = null;
  });
  el.addEventListener('pointercancel', e => { if (e.pointerId !== g?.id) return; g.on?.cancel(); g = null; });
  el.addEventListener('click', e => { if (e.detail && e.timeStamp < until) { e.preventDefault(); e.stopPropagation(); } until = 0; }, true);
}
