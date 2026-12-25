// Where the music plays. On a server with Sonus Connect version 2 (the user's one session, docs/protocol/connect.md):
// the device picker lists this browser and the user's other devices; picking one moves playback there (a transfer, the
// only way it moves: rule 4), and each row says what that device is doing and its volume. Without it the picker lists
// this browser's audio outputs, as before. Used by the playback bar and the Now playing page (a phone has no bar).
// `whereText` is the "正在「手机」上播放" line the bar, the mini player and Now playing show.
import { h, ic } from '../dom.js';
import { focusByFinger } from '../gestures.js';

const ICON = { desktop: 'computer', web: 'computer', speaker: 'speaker', phone: 'speaker', tablet: 'speaker', other: 'speaker' };

/** "正在「手机」上播放" while another device plays the session, "上次在「书房电脑」播放" when none does; '' otherwise. */
export function whereText(ctx) {
  const w = ctx.player.where;
  return !w ? '' : w.playing ? ctx.t.playingOn(w.name) : ctx.t.playedOn(w.name);
}

/** A line saying where the session plays, kept up to date; hidden when there is nothing to say. Pressed, it opens the list of
 *  devices (rule C2); `text`: only words (inside a link of its own). */
export function whereLine(ctx, cls = '', { text: words = false } = {}) {
  const text = h('span', {});
  const el = h(words ? 'p' : 'button', { type: words ? null : 'button', class: `cm-where ${cls}`.trim(), hidden: '', onClick: words ? null : () => openDevices(ctx, el) }, ic('speaker'), text);
  const render = () => { const s = whereText(ctx); text.textContent = s; el.hidden = !s; el.dataset.playing = String(!!ctx.player.where?.playing); };
  render();
  return { el, off: ctx.on('player', render) };
}
const lists = new Set(); // the device lists there are: { button, open }
/** Opens the list that is on the screen: the one of the same page part, or the bar's; on a phone it is a sheet of its own. */
function openDevices(ctx, from) {
  if (onPhone) { openSheet(ctx); return; }
  const seen = [...lists].filter(l => l.button.getClientRects().length);
  (seen.find(l => l.button.closest('.cm-now') === from.closest('.cm-now')) ?? seen[0])?.open();
}

/** The button that says where the music plays, and what opens from it. `phone`: a sheet from the bottom edge. */
export function mountDevicePicker(slot, ctx, { placement = 'top-end', phone = false } = {}) {
  return ctx.adapter.connected?.() ? sessionPicker(slot, ctx, { placement, phone }) : outputPicker(slot, ctx, placement);
}

// a phone's sheet with the list: one, for the player's button and the mini player's strip
let onPhone = false, sheet = null;
/** Whether the list opens as that sheet, or from its button: the window got narrower, or wider. */
export function devicesOnPhone(on) { onPhone = on; if (!on && sheet?.isOpen) sheet.close(); else inHistory(); }
/** Another page came: the sheet goes. */
export const closeDevices = () => sheet?.close();
function openSheet(ctx) {
  if (!sheet) {
    sheet = ctx.UI.createSheet({ title: ctx.t.dev.label, content: deviceList(ctx, () => sheet?.element, { heading: true }).content, side: 'bottom', onClose() {
      inHistory();
      // (what opened it is gone when this device plays now)
      const on = document.activeElement;
      if (on === document.body || sheet.element.contains(on)) focusByFinger(ctx.root.querySelector(ctx.sheet.isOpen ? '.cm-now-devices button' : '.cm-mini-open'));
    } }, ctx.S);
    sheet.element.classList.add('cm-sheet');
  }
  if (sheet.isOpen) return;
  sheet.open();
  history.pushState({ ...history.state, sheet: true }, '');
}
/** The sheet has an entry of its own in the history, at the same address: back closes it, and nothing else. Closed another
 *  way it takes its entry back; one that is come to when the sheet is closed is passed over. */
function inHistory() {
  if (!history.state?.sheet) sheet?.close(); else if (!sheet?.isOpen) history.back();
}
window.addEventListener('popstate', inHistory);

/**
 * "Connect to a device" (rule C1): the device that plays on top, with its volume; the others under it, each with its own;
 * choosing one moves playback there.
 */
function sessionPicker(slot, ctx, { placement, phone }) {
  const { UI, S, t } = ctx, d = t.dev;
  const button = UI.createIconButton(slot, { label: d.label, icon: 'speaker', variant: 'ghost', onClick: phone ? () => openSheet(ctx) : undefined }, S);
  button.element.classList.add('ui-media-button', 'ui-device-button');
  const sync = now => {
    const w = ctx.player.where;
    slot.toggleAttribute('data-elsewhere', !!w?.playing); // in the accent colour, as the Windows app's devices button
    button.update({ label: w?.playing ? d.elsewhere(w.name) : d.label, icon: ICON[now?.kind] ?? 'speaker' });
  };
  if (phone) {
    button.element.setAttribute('aria-haspopup', 'dialog');
    const again = () => sync(ctx.devices.find(x => x.active));
    again();
    const offs = [ctx.on('devices', again), ctx.on('player', ({ player, prev }) => { if (player.where?.name !== prev?.where?.name || player.where?.playing !== prev?.where?.playing) again(); })];
    return { destroy() { for (const off of offs) off(); button.destroy(); } };
  }
  const list = deviceList(ctx, () => pop.root, { onRender: sync });
  const pop = UI.createPopover(button.element, { content: list.content, title: d.label, placement }, S);
  const mine = { button: button.element, open: () => pop.open() };
  lists.add(mine);
  return { destroy() { lists.delete(mine); list.destroy(); pop.destroy(); button.destroy(); } };
}

/** The list itself, wherever it opens: { content, destroy }. `host()`: what it is in, which takes the focus when the
 *  control that had it goes. `heading`: words over the other devices. */
function deviceList(ctx, host, { heading = false, onRender } = {}) {
  const { M, S, t, adapter } = ctx, d = t.dev;
  let moving = null;       // the device playback is being moved to, until the session says it plays there
  let rows = new Map();    // device id → { el, on, update(device) }: kept while the device is there, so a slider in use stays
  const nowBox = h('div', { class: 'cm-dev-now' }), list = h('ul', { class: 'cm-dev-list', 'aria-label': d.others });
  const others = heading ? h('h3', { class: 'cm-dev-others' }, d.choose) : null;
  const content = h('div', { class: 'cm-dev' }, nowBox, others, list, h('p', { class: 'cm-dev-help' }, d.missing));

  function row(id, on) {
    const icon = h('span', { class: 'cm-dev-icon' }), name = h('span', { class: 'ui-device-name' }), state = h('span', { class: 'ui-device-state' });
    const text = h('span', { class: 'ui-device-text' }, name, state);
    const head = on ? h('div', { class: 'ui-device cm-dev-on' }, icon, text) : h('button', { type: 'button', class: 'ui-device', onClick: () => move(id) }, icon, text);
    const volBox = h('div', { class: 'cm-dev-volume' }), el = h(on ? 'div' : 'li', { class: 'cm-dev-row' }, head, volBox);
    let volume = null;
    return {
      el, on, destroy() { volume?.destroy(); el.remove(); },
      update(x) {
        const busy = moving === x.id && !x.active, shown = x.self ? d.here : x.name;
        icon.replaceChildren(ic(ICON[x.kind] ?? 'speaker')); name.textContent = shown;
        state.textContent = busy ? d.moving : x.status;
        if (!on) { head.setAttribute('aria-disabled', String(!x.canPlay || busy)); head.toggleAttribute('data-busy', busy); }
        volBox.hidden = !x.canPlay;
        if (!x.canPlay) return;
        const p = { volume: x.volume ?? 1, muted: !!x.muted, label: d.volumeOf(shown) };
        if (volume) { volume.update(p); return; }
        volume = M.createVolumeControl(volBox, { ...p, onVolume: e => ctx.run(adapter.setDeviceVolume(x.id, e.volume)), onMuteChange: e => ctx.run(adapter.setDeviceVolume(x.id, undefined, e.muted)) }, S);
        volBox.querySelector('button')?.setAttribute('aria-label', d.muteOf(shown)); // (every row has one)
      },
    };
  }
  function move(id) {
    if (moving || !ctx.devices.find(x => x.id === id)?.canPlay) return;
    moving = id; render();
    ctx.run(adapter.transfer(id)).finally(() => { moving = null; render(); });
  }
  function render() {
    const all = ctx.devices, now = all.find(x => x.active), focus = content.contains(document.activeElement) ? document.activeElement : null;
    const was = focus && [...rows].find(([, r]) => r.el.contains(focus))?.[0], slider = focus?.getAttribute('role') === 'slider';
    for (const [id, r] of rows) if (r.on !== all.find(x => x.id === id)?.active) { r.destroy(); rows.delete(id); } // gone, or it began or stopped to play
    for (const x of all) if (!rows.has(x.id)) rows.set(x.id, row(x.id, x.active));
    if (now && rows.get(now.id).el.parentNode !== nowBox) nowBox.append(rows.get(now.id).el);
    let before = null; // (rows that are where they belong are not touched: moving one would end a drag)
    for (const x of all.filter(x => !x.active)) { const el = rows.get(x.id).el; if (el.previousElementSibling !== before || el.parentNode !== list) list.insertBefore(el, before ? before.nextSibling : list.firstChild); before = el; }
    nowBox.hidden = !now; list.hidden = all.length <= (now ? 1 : 0); if (others) others.hidden = list.hidden;
    for (const x of all) rows.get(x.id).update(x);
    if (focus && !content.contains(document.activeElement)) { // the control that had the focus went: the same one of that device, or the list
      const again = rows.get(was)?.el;
      ((slider ? again?.querySelector('[role="slider"]') : again?.querySelector('button.ui-device')) ?? again?.querySelector('[role="slider"]') ?? host())?.focus({ preventScroll: true });
    }
    onRender?.(now);
  }
  render();
  const offs = [ctx.on('devices', render), ctx.on('player', ({ player, prev }) => { if (player.where?.name !== prev?.where?.name || player.where?.playing !== prev?.where?.playing || player.state !== prev?.state) render(); })];
  return { content, destroy() { for (const off of offs) off(); for (const r of rows.values()) r.destroy(); } };
}

/** Without Sonus Connect: this browser's audio outputs. */
function outputPicker(slot, ctx, placement) {
  const { M, t, adapter } = ctx;
  const rows = () => ({ devices: ctx.outputs.map(o => ({ ...o })), current: ctx.player.output });
  const picker = M.createDevicePicker(slot, { ...rows(), label: t.output, placement, onSelect: e => ctx.run(adapter.setOutput(e.id)) }, ctx.S);
  picker.button.title = t.output;
  const offs = [ctx.on('outputs', () => picker.update(rows())), ctx.on('player', ({ player, prev }) => { if (player.output !== prev?.output) picker.update(rows()); })];
  return { picker, destroy() { for (const off of offs) off(); picker.destroy(); } };
}
