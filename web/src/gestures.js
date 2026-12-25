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
