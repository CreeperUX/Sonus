// Where the music plays. On a server with Sonus Connect version 2 (the user's one session, docs/protocol/connect.md):
// the device picker lists this browser and the user's other devices; picking one moves playback there (a transfer, the
// only way it moves: rule 4), and each row says what that device is doing and its volume. Without it the picker lists
// this browser's audio outputs, as before. Used by the playback bar and the Now playing page (a phone has no bar).
// `whereText` is the "正在「手机」上播放" line the bar, the mini player and Now playing show.
import { h, ic } from '../dom.js';

const ICON = { desktop: 'computer', web: 'computer', speaker: 'speaker', phone: 'speaker', tablet: 'speaker', other: 'speaker' };

/** "正在「手机」上播放" while another device plays the session, "上次在「书房电脑」播放" when none does; '' otherwise. */
export function whereText(ctx) {
  const w = ctx.player.where;
  return !w ? '' : w.playing ? ctx.t.playingOn(w.name) : ctx.t.playedOn(w.name);
}

/** A line saying where the session plays, kept up to date; hidden when there is nothing to say. */
export function whereLine(ctx, cls = '') {
  const text = h('span', {});
  const el = h('p', { class: `cm-where ${cls}`.trim(), hidden: '' }, ic('speaker'), text);
  const render = () => { const s = whereText(ctx); text.textContent = s; el.hidden = !s; el.dataset.playing = String(!!ctx.player.where?.playing); };
  render();
  return { el, off: ctx.on('player', render) };
}

/** The button that says where the music plays, and what opens from it. */
export function mountDevicePicker(slot, ctx, { placement = 'top-end' } = {}) {
  return ctx.adapter.connected?.() ? sessionPicker(slot, ctx, placement) : outputPicker(slot, ctx, placement);
}

/**
 * "Connect to a device" (rule C1): the device that plays on top, with its volume; the others under it, each with its own;
 * choosing one moves playback there.
 */
function sessionPicker(slot, ctx, placement) {
  const { UI, M, S, t, adapter } = ctx, d = t.dev;
  let moving = null;       // the device playback is being moved to, until the session says it plays there
  let rows = new Map();    // device id → { el, update(device) }: kept while the devices are the same, so a slider in use stays
  let shape = '';
  const nowBox = h('div', { class: 'cm-dev-now' }), list = h('ul', { class: 'cm-dev-list', 'aria-label': d.others });
  const content = h('div', { class: 'cm-dev' }, nowBox, list, h('p', { class: 'cm-dev-help' }, d.missing));
  const button = UI.createIconButton(slot, { label: d.label, icon: 'speaker', variant: 'ghost' }, S);
  button.element.classList.add('ui-media-button', 'ui-device-button');
  const pop = UI.createPopover(button.element, { content, title: d.label, placement }, S);

  function row(id, on) {
    const icon = h('span', { class: 'cm-dev-icon' }), name = h('span', { class: 'ui-device-name' }), state = h('span', { class: 'ui-device-state' });
    const text = h('span', { class: 'ui-device-text' }, name, state);
    const head = on ? h('div', { class: 'ui-device cm-dev-on' }, icon, text) : h('button', { type: 'button', class: 'ui-device', onClick: () => move(id) }, icon, text);
    const volBox = h('div', { class: 'cm-dev-volume' }), el = h(on ? 'div' : 'li', { class: 'cm-dev-row' }, head, volBox);
    let volume = null;
    return {
      el, destroy: () => volume?.destroy(),
      update(x) {
        const busy = moving === x.id && !x.active, shown = x.self ? d.here : x.name;
        icon.replaceChildren(ic(ICON[x.kind] ?? 'speaker')); name.textContent = shown;
        state.textContent = busy ? d.moving : x.status;
        if (!on) { head.disabled = !x.canPlay || busy; head.toggleAttribute('data-busy', busy); }
        volBox.hidden = !x.canPlay;
        if (!x.canPlay) return;
        const p = { volume: x.volume ?? 1, muted: !!x.muted, label: d.volumeOf(shown) };
        if (volume) { volume.update(p); return; }
        volume = M.createVolumeControl(volBox, { ...p, onVolume: e => ctx.run(adapter.setDeviceVolume(x.id, e.volume)), onMuteChange: e => ctx.run(adapter.setDeviceVolume(x.id, undefined, e.muted)) }, S);
      },
    };
  }
  function move(id) {
    moving = id; render();
    ctx.run(adapter.transfer(id)).finally(() => { moving = null; render(); });
  }
  function render() {
    const all = ctx.devices, now = all.find(x => x.active), next = all.map(x => `${x.id}${x.active ? '*' : ''}`).join();
    if (next !== shape) {
      const had = content.contains(document.activeElement);
      shape = next;
      for (const r of rows.values()) r.destroy();
      rows = new Map(all.map(x => [x.id, row(x.id, x.active)]));
      nowBox.replaceChildren(...(now ? [rows.get(now.id).el] : []));
      list.replaceChildren(...all.filter(x => !x.active).map(x => rows.get(x.id).el));
      if (had && pop.isOpen) (list.querySelector('button:not([disabled])') ?? pop.root).focus({ preventScroll: true }); // what had the focus is gone
    }
    nowBox.hidden = !now; list.hidden = all.length <= (now ? 1 : 0);
    for (const x of all) rows.get(x.id).update(x);
    const w = ctx.player.where, label = w?.playing ? d.elsewhere(w.name) : d.label;
    slot.toggleAttribute('data-elsewhere', !!w?.playing); // in the accent colour, as the Windows app's devices button
    button.update({ label, icon: ICON[now?.kind] ?? 'speaker' });
  }
  render();
  const offs = [ctx.on('devices', render), ctx.on('player', ({ player, prev }) => { if (player.where?.name !== prev?.where?.name || player.where?.playing !== prev?.where?.playing || player.state !== prev?.state) render(); })];
  return { destroy() { for (const off of offs) off(); for (const r of rows.values()) r.destroy(); pop.destroy(); button.destroy(); } };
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
