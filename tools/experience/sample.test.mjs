// The sample stands on other files of the repository: the specification, the values, the demo server, the web client. These
// tests say so when one of them changes under it. How it looks is for check-sample.mjs, which opens it in a browser.
import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, posix } from 'node:path';
import test from 'node:test';
import { check, out, rulesOf } from './sample.mjs';

test('every rule and value the scenes name is in README.md and values.json, and every value has its name', async () => assert.deepEqual(await check(), []));

test('the rules are read with their layer, their section and the table under them', () => {
  const { rules, platforms } = rulesOf(['## 7. 队列（四个端）', '', '- **Q3（值）** 从**那里**接着放。', '', '  | 甲 | 乙 |', '  |---|---|', '  | 1 | 2 |', '', '- **Q4** 没有表。', '', '## 11. 按平台不同的地方', '', '说明。', '', '| | macOS | 网页 |', '|---|---|---|', '| 手势 | — | 同安卓 |'].join('\n'));
  assert.deepEqual(rules, [{ id: 'Q3', layer: '值', section: '队列', text: '从**那里**接着放。', table: [['甲', '乙'], ['1', '2']] }, { id: 'Q4', layer: '同', section: '队列', text: '没有表。', table: undefined }]);
  assert.deepEqual(platforms, { columns: ['macOS', '网页'], rows: [['手势', '—', '同安卓']] });
});

test('the folder to publish holds everything its pages ask for, and overwrites nothing else', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'sonus-sample-'));
  try {
    const files = new Set(await out(dir)), missing = [];
    assert.ok(files.has('index.html') && files.size < 256, `${files.size} files`); // (what one publishing takes)
    for (const from of files) {
      if (!/\.(js|css|html)$/.test(from)) continue;
      const text = (await readFile(join(dir, from), 'utf8')).replace(/\/\*[\s\S]*?\*\/|^\s*(\/\/|\*).*$/gm, '');
      const found = from.endsWith('.css') ? text.matchAll(/url\(["']?([^"')]+)["']?\)/g) : from.endsWith('.html') ? text.matchAll(/(?:src|href)="([^"#]+)"/g) : text.matchAll(/(?:from |import\()'(\.[^']+)'/g);
      for (const [, to] of found) if (!/^(data:|https?:)/.test(to) && !files.has(posix.join(dirname(from).replaceAll('\\', '/'), to))) missing.push(`${from}: ${to}`);
    }
    assert.deepEqual(missing, []);
    await out(dir); // again, over its own
  } finally { await rm(dir, { recursive: true, force: true }); }
  const other = await mkdtemp(join(tmpdir(), 'sonus-other-'));
  try { await writeFile(join(other, 'mine.txt'), 'mine'); await assert.rejects(out(other), /something else/); assert.equal(await readFile(join(other, 'mine.txt'), 'utf8'), 'mine'); } finally { await rm(other, { recursive: true, force: true }); }
});
