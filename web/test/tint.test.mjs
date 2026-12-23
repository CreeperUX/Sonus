// A page's colour (rule V2): in the light theme never so dark that text cannot be read on it.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { lightened } from '../src/dom.js';
import { TINT } from '../src/values.js';

const brightness = hex => TINT.luminance.reduce((sum, k, i) => sum + k * parseInt(hex.slice(1 + 2 * i, 3 + 2 * i), 16), 0);

test('a dark cover is lightened as far as the limit and no further, and keeps its hue; a brighter one stays', () => {
  for (const hex of ['#000000', '#3a4148', '#0000ff', '#5a1010']) assert.ok(Math.abs(brightness(lightened(hex)) - TINT.lightMinLuminance) < 1, hex);
  const [r, g, b] = lightened('#5a1010').match(/[0-9a-f]{2}/g).map(x => parseInt(x, 16));
  assert.ok(r > g && g === b);
  assert.equal(lightened('#c0c0c0'), '#c0c0c0');
});
