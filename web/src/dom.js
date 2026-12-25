// Small DOM and formatting helpers shared by the shell and the views.
import { icon } from '../vendor/creeperux-gui/ui/index.js';
import { readCover } from './api/mirror.js';
import { TINT } from './values.js';

/** h('div', { class: 'x', onClick: fn }, ...children): attributes, `on*` listeners, and text or nodes as children. */
export function h(tag, attrs = {}, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v == null || v === false) continue;
    if (k.startsWith('on') && typeof v === 'function') e.addEventListener(k.slice(2).toLowerCase(), v);
    else if (k === 'style' && typeof v === 'object') Object.assign(e.style, v);
    else e.setAttribute(k, v === true ? '' : v);
  }
  e.append(...kids.flat(Infinity).filter(x => x != null && x !== false));
  return e;
}
export const ic = (name, size) => icon(name, size ? { size } : undefined);

/** A round accent play button, Spotify's big green one in the kit's accent. */
export function playButton({ label, playing = false, size = 'lg', onClick }) {
  const b = h('button', { type: 'button', class: 'cm-play', 'data-size': size, 'aria-label': label, onClick }, ic(playing ? 'pause' : 'play'));
  b.set = ({ playing: on, label: l }) => { b.replaceChildren(ic(on ? 'pause' : 'play')); if (l) b.setAttribute('aria-label', l); b.toggleAttribute('data-playing', !!on); };
  b.toggleAttribute('data-playing', playing);
  return b;
}

/** Seconds → "1 小时 12 分钟" / "1 hr 12 min". */
export function longDuration(seconds, t) { const m = Math.max(1, Math.round(seconds / 60)); return t.hours(Math.floor(m / 60), m % 60); }

// codec names: "FLAC", "Monkey's Audio", "DSD64", "DST64", "PCM", "MP3", "AAC" …
const SHORT = { "Monkey's Audio": 'APE', WavPack: 'WV', 'True Audio': 'TTA' };
const isDsd = t => /^(DSD|DST)/i.test(t?.codec ?? '') || t?.bitDepth === 1;
export function audioSummary(track) {
  if (!track) return '';
  if (isDsd(track)) return /^(DSD|DST)\d+/i.test(track.codec) ? track.codec.toUpperCase() : `DSD${Math.round(track.sampleRate / 44100)}`;
  const codec = SHORT[track.codec] ?? track.codec;
  if (track.bitDepth) return `${codec} ${track.bitDepth}/${+(track.sampleRate / 1000).toFixed(1)}`;
  return track.bitrate ? `${codec} ${track.bitrate}k` : codec;
}
export const isHiRes = t => !!t && (t.bitDepth > 16 || t.sampleRate > 48000); // rule N7
export const isLossless = t => !!t && (isDsd(t) || ['FLAC', 'ALAC', 'WavPack', 'PCM', 'APE', "Monkey's Audio", 'TAK', 'True Audio', 'TTA', 'WAV', 'AIFF', 'OptimFROG'].includes(t.codec));

/** Mixes a colour with black (amount < 0) or white (amount > 0), for gradients from an artwork colour. */
export function shade(hex, amount) {
  const n = parseInt((hex || '#404040').slice(1), 16), c = [(n >> 16) & 255, (n >> 8) & 255, n & 255];
  const to = amount < 0 ? 0 : 255, a = Math.abs(amount);
  return `#${c.map(v => Math.round(v + (to - v) * a).toString(16).padStart(2, '0')).join('')}`;
}

/** Keeps `count` children of a row: as many tiles as fit one line of a shelf (re-rendered on resize). `box()` → { min, gap }. */
export function fitCount(el, box, cb) {
  let last = -1, frame = 0;
  // rendering changes the row's height: do it in the next frame, never inside the observer's callback (a loop)
  const ro = new ResizeObserver(() => { cancelAnimationFrame(frame); frame = requestAnimationFrame(() => { const b = box(), n = b ? Math.max(1, Math.floor((el.clientWidth + b.gap) / (b.min + b.gap))) : Infinity; if (n !== last) { last = n; cb(n); } }); });
  ro.observe(el);
  return () => { cancelAnimationFrame(frame); ro.disconnect(); };
}

const luminance = rgb => TINT.luminance.reduce((sum, k, i) => sum + k * rgb[i], 0);
/** A page's colour in the light theme (rule V2): a dark one is mixed with white, so that text reads on the page. */
export function lightened(hex) {
  const n = parseInt(hex.slice(1), 16), l = luminance([(n >> 16) & 255, (n >> 8) & 255, n & 255]);
  return l < TINT.lightMinLuminance ? shade(hex, (TINT.lightMinLuminance - l) / (255 - l)) : hex;
}

/** The average colour of a loaded image, for tinting a header after real artwork arrives, no brighter than the limit so that text
 *  reads on it (rule V2); null if it cannot be read. */
export function sampleColor(img) {
  try {
    const c = document.createElement('canvas'); c.width = c.height = TINT.sample;
    const g = c.getContext('2d', { willReadFrequently: true });
    g.drawImage(img, 0, 0, TINT.sample, TINT.sample);
    const d = g.getImageData(0, 0, TINT.sample, TINT.sample).data; let r = 0, gr = 0, b = 0;
    for (let i = 0; i < d.length; i += 4) { r += d[i]; gr += d[i + 1]; b += d[i + 2]; }
    const rgb = [r, gr, b].map(v => v / (d.length / 4)), light = luminance(rgb);
    return `#${rgb.map(v => Math.round(light > TINT.maxLuminance ? v * TINT.maxLuminance / light : v).toString(16).padStart(2, '0')).join('')}`;
  } catch { return null; } // another origin's image taints the canvas
}

/** The colour of an image by its address (asked for with CORS, so the canvas can be read whatever origin serves it); null when it cannot be loaded or read. */
export async function sampleUrl(url) {
  if (!url) return null;
  try { return sampleColor(await readCover(url)); } catch { return null; }
}

export function greeting(t, d = new Date()) { const hr = d.getHours(); return hr < 5 ? t.greetNight : hr < 12 ? t.greetMorning : hr < 18 ? t.greetAfternoon : t.greetEvening; }
