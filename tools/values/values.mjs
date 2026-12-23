// Reads docs/experience/values.json for generate.mjs and compare.mjs: checks it, and joins its two halves (what the kit
// gives, what Sonus adds) into one table of plain values.
import { readFileSync } from 'node:fs';
import { resolve, dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

export const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
export const VALUES = 'docs/experience/values.json';
export const TOKENS = 'web/vendor/creeperux-gui/tokens.json';

/** The kit's "#0d1114" or "rgba(239, 235, 229, .14)" as this file writes a colour. */
export function kitColor(css) {
  const m = /^rgba?\(\s*(\d+),\s*(\d+),\s*(\d+)(?:,\s*([\d.]+))?\s*\)$/.exec(css);
  if (!m) return { color: css.toUpperCase(), opacity: 1 };
  return { color: `#${m.slice(1, 4).map(n => (+n).toString(16).padStart(2, '0')).join('').toUpperCase()}`, opacity: m[4] === undefined ? 1 : +m[4] };
}

/** An opacity as the byte Windows and Android write. */
export const alphaByte = opacity => Math.round(opacity * 255);

// what an entry of each group must hold (one of the lists) and may hold
const SHAPES = {
  color: { must: [['dark', 'light'], ['as']] },
  tint: { must: [['color'], ['value'], ['dark', 'light']] },
  size: { must: [['mouse', 'touch'], ['mouse', 'phone', 'tablet'], ['mouse', 'tablet']] },
  layout: { must: [['value']] },
  space: { must: [['value']], may: ['phone'] },
  corner: { must: [['value']] },
  font: { must: [['family', 'weight']] },
  fontSize: { must: [['mouse', 'touch']] },
  motion: { must: [['ms']] },
  curve: { must: [['bezier']] },
  move: { must: [['value']] },
};
const NOTES = ['use', 'why', 'token'];
const isNumber = n => typeof n === 'number' && Number.isFinite(n) && n >= 0;

/**
 * The checked values: { color: { window: { dark: { color, opacity }, light, use }, … }, size: { songRow: { mouse, phone, tablet, use } }, … }.
 * Everything wrong is said at once, in one error.
 */
export function joined(source, tokens) {
  const wrong = [], out = {};
  const colorOf = (v, where) => {
    const c = typeof v === 'string' ? { color: v, opacity: 1 } : { ...v };
    if (!/^#[0-9A-F]{6}$/.test(c.color ?? '')) wrong.push(`${where}: a colour is written #RRGGBB, in capitals`);
    if (typeof v !== 'string' && !(typeof c.opacity === 'number' && c.opacity > 0 && c.opacity < 1)) wrong.push(`${where}: an opacity is between 0 and 1`);
    return c;
  };
  const tokenOf = (path, where) => {
    const t = path.split('.').reduce((o, k) => o?.[k], tokens);
    if (!t) wrong.push(`${where}: the kit has no token ${path}`);
    return t;
  };
  const same = (ours, theirs, where) => { if (JSON.stringify(ours) !== JSON.stringify(theirs)) wrong.push(`${where} is ${JSON.stringify(ours)}, but the kit has ${JSON.stringify(theirs)}: take it over, or move the entry to "sonus" and say why`); };

  for (const part of ['kit', 'sonus']) {
    for (const [group, entries] of Object.entries(source[part] ?? {})) {
      if (group === '$description') continue;
      const shape = SHAPES[group];
      if (!shape) { wrong.push(`${part}.${group}: no such group`); continue; }
      out[group] ??= {};
      for (const [name, e] of Object.entries(entries)) {
        if (name === '$description') continue;
        const where = `${part}.${group}.${name}`, keys = Object.keys(e).filter(k => !NOTES.includes(k) && !shape.may?.includes(k)).sort().join();
        if (out[group][name]) wrong.push(`${where}: named twice`);
        if (!e.use) wrong.push(`${where}: say in "use" what it is for`);
        if ((part === 'kit') !== !!e.token) wrong.push(`${where}: "token" belongs to the entries of "kit", all of them`);
        if (!shape.must.some(list => [...list].sort().join() === keys)) { wrong.push(`${where}: has ${keys || 'nothing'}, must have ${shape.must.map(l => l.join(' and ')).join(', or ')}`); continue; }
        const v = { use: e.use, kit: e.token };
        if (group === 'color' || e.color) {
          if (e.as) v.as = e.as;
          else if (e.color) v.color = colorOf(e.color, where);
          else for (const theme of ['dark', 'light']) v[theme] = colorOf(e[theme], `${where}.${theme}`);
        } else {
          for (const k of [...keys.split(','), ...(shape.may ?? []).filter(k => k in e)]) {
            const ok = k === 'family' ? typeof e[k] === 'string' : Array.isArray(e[k]) ? e[k].every(isNumber) && (k !== 'bezier' || e[k].length === 4) : isNumber(e[k]);
            if (!ok) wrong.push(`${where}.${k}: not a number (or not four, for a curve)`);
            v[k] = e[k];
          }
          if (group === 'size' && 'touch' in v) { v.phone = v.tablet = v.touch; delete v.touch; }
        }
        out[group][name] = v;
        if (part !== 'kit' || !e.token) continue;
        if (group === 'color') {
          const t = tokenOf(e.token, where);
          if (t) { same(v.dark, kitColor(t.$value), `${where}.dark`); same(v.light, kitColor(t.$extensions['com.creeperux.modes'].light), `${where}.light`); }
        } else if (group === 'size') {
          for (const k of ['mouse', 'touch']) { const t = tokenOf(e.token[k], where); if (t) same(e[k], parseFloat(t.$value), `${where}.${k}`); }
        } else if (group === 'motion') {
          const t = tokenOf(e.token, where);
          if (t) same(e.ms, parseFloat(t.$value.duration ?? t.$value), where);
        } else if (group === 'curve') {
          const t = tokenOf(e.token, where);
          if (t) same(e.bezier, t.$value.timingFunction, where);
        } else wrong.push(`${where}: values.mjs does not know how to compare a ${group} with the kit`);
      }
    }
  }
  for (const [name, v] of Object.entries(out.color ?? {})) {
    if (!v.as) continue;
    const of = out.color[v.as];
    if (!of?.dark) wrong.push(`sonus.color.${name}: "as" must name a colour that has values of its own, and ${v.as} does not`);
    else { v.dark = of.dark; v.light = of.light; }
  }
  if (wrong.length) throw new Error(`${VALUES}:\n${wrong.map(w => `  ${w}`).join('\n')}`);
  return out;
}

export function load() {
  const read = f => JSON.parse(readFileSync(join(root, f), 'utf8'));
  return joined(read(VALUES), read(TOKENS));
}
