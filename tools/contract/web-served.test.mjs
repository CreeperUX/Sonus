// The web client served by the Rust server itself (phase 6 step 4, docs/sonus-admin.md 7 and 8), in front of the
// frozen Go Navidrome on the golden fixtures: the page at / with its config.js, caching and security headers; in a
// headless browser it signs in on its own origin (no address to type), lists the library and plays a song, opens the
// admin area, and the browser reports no Content-Security-Policy violation and no error; what it played is counted by the
// server when it was really heard, and what other devices like or play shows in it; the browser sign-in's link
// goes to the web client's approval page; Navidrome's own interface is still at /app/. Then with
// SONUS_RETIRE_LEGACY_UI=true: /api and /app no longer reach Navidrome, /app/ goes to /, /rest works, and the admin
// pages are told.
//
// Run after `node tools/fixtures/build.mjs` (SONUS_CARGO_NO_TLS=1 on a machine without clang):
//   node --test tools/contract/web-served.test.mjs
// With SONUS_TEST_NAVIDROME_OFF=1 (lib/off.mjs) the server runs without Navidrome: its interface is then retired from the
// start, whatever SONUS_RETIRE_LEGACY_UI says.
// Needs Playwright (the repository's node_modules) and Microsoft Edge (the Chromium Playwright drives); throwaway
// copies of the golden database, never printed credentials.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { startGatewayOnGolden } from './diff.mjs';
import { withoutNavidrome } from './lib/off.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '../..');
const WEB = join(repo, 'web');
const OFF = withoutNavidrome();
/** Navidrome's interface at `path`: its page while Navidrome runs, sent on to the web client's page without it. */
async function oldInterface(base, path, to) {
  const res = await fetch(`${base}${path}`, { redirect: 'manual' });
  if (OFF) return assert.deepEqual([res.status, res.headers.get('location')], [302, to], path);
  assert.equal(res.status, 200, path);
  assert.match(await res.text(), /Navidrome/i);
}

function loadPlaywright() {
  const common = execFileSync('git', ['rev-parse', '--path-format=absolute', '--git-common-dir'], { cwd: here }).toString().trim();
  for (const root of [repo, resolve(common, '..')]) {
    try { return createRequire(join(root, 'package.json'))('playwright'); } catch { /* not here */ }
  }
  throw new Error('Playwright not found: run `npm install` in the repository');
}

const sleep = ms => new Promise(r => setTimeout(r, ms));
async function until(what, check, ms = 30_000) {
  const end = Date.now() + ms;
  for (;;) {
    const got = await check();
    if (got) return got;
    if (Date.now() > end) throw new Error(`timed out: ${what}`);
    await sleep(200);
  }
}

test('the web client served by the Rust server: its files and headers, a real browser on its own origin, and the switch that retires the old interface', { timeout: 900_000 }, async t => {
  const rust = await startGatewayOnGolden({ env: { ND_SONUS_TWOFACTOR: 'off', SONUS_WEB_DIR: WEB } });
  t.after(() => rust.stop());
  const base = rust.url;
  const { admin } = rust.manifest.users;
  // a Subsonic sign-in (the password: two-step verification is off on these copies)
  const signedIn = new URLSearchParams({ u: admin.username, p: admin.password, v: '1.16.1', c: 'web-served', f: 'json' }).toString();

  await t.test('the page, config.js, the files, the headers', async () => {
    const page = await fetch(`${base}/`);
    assert.equal(page.status, 200);
    assert.match(page.headers.get('content-type'), /^text\/html/);
    assert.match(await page.text(), /<script type="module" src="\.\/src\/app\.js"><\/script>/);
    const csp = page.headers.get('content-security-policy');
    for (const rule of ["default-src 'self'", "script-src 'self'", "object-src 'none'", "frame-ancestors 'none'"]) assert.ok(csp.includes(rule), `${rule} in ${csp}`);
    assert.equal(page.headers.get('x-content-type-options'), 'nosniff');
    assert.equal(page.headers.get('x-frame-options'), 'DENY');
    assert.equal(page.headers.get('cache-control'), 'no-cache');
    const etag = page.headers.get('etag');
    assert.equal((await fetch(`${base}/`, { headers: { 'If-None-Match': etag } })).status, 304);
    const config = await fetch(`${base}/config.js`);
    assert.equal(await config.text(), "window.SONUS_CONFIG = { server: 'same-origin', base: \"\" };\n");
    assert.equal(config.headers.get('cache-control'), 'no-store');
    for (const path of ['/src/app.js', '/vendor/creeperux-gui/ui/index.js', '/assets/icon-32.png', '/assets/icon.svg']) assert.equal((await fetch(base + path)).status, 200, path);
    // (a `..` is not tried here: fetch resolves it before sending; tests/web.rs and the image's smoke test send it as is)
    for (const path of ['/vendor/creeperux-gui/README.md', '/src/', '/src/.hidden.js', '/vendor/creeperux-gui/VERSION']) {
      assert.equal((await fetch(base + path)).status, 404, path);
    }
    // the old interface, still Navidrome's, and the APIs as before
    await oldInterface(base, '/app/', '/');
    assert.equal((await (await fetch(`${base}/rest/ping?${signedIn}`)).json())['subsonic-response'].status, 'ok');
    // the browser sign-in sends apps to the web client's approval page
    const start = await (await fetch(`${base}/auth/device/start`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ client: 'Sonus', device: 'web-served' }) })).json();
    assert.match(start.verificationPath, /^\/#\/device\?code=[A-Z]{4}-[A-Z]{4}$/);
    // the admin pages are told the web client is served here, the old interface kept
    const login = await (await fetch(`${base}/auth/login`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ username: admin.username, password: admin.password }) })).json();
    const system = await (await fetch(`${base}/sonus/v1/system`, { headers: { 'X-ND-Authorization': `Bearer ${login.token}` } })).json();
    assert.deepEqual([system.webServing, system.legacyRetired, system.mode], [true, OFF, OFF ? 'standalone' : 'gateway']);
  });

  await t.test('a real browser on the server\'s own origin: sign-in, the library, a song playing, the admin area; no policy violation, no error', async () => {
    const { chromium } = loadPlaywright();
    const browser = await chromium.launch({ channel: 'msedge', args: ['--autoplay-policy=no-user-gesture-required'] });
    t.after(() => browser.close());
    const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    const page = await context.newPage();
    const problems = [];
    page.on('pageerror', e => problems.push(`page error: ${e.message}`));
    page.on('console', m => { if (m.type() === 'error' && !/status of 404/.test(m.text())) problems.push(`console: ${m.text()}`); });
    // what the policy blocks, as the page sees it
    await context.addInitScript(() => {
      window.__violations = [];
      document.addEventListener('securitypolicyviolation', e => window.__violations.push(`${e.violatedDirective} ${e.blockedURI}`));
    });
    await page.goto(`${base}/`);
    await page.locator('.cm-login').waitFor();
    assert.equal(await page.getByLabel('服务器地址').count(), 0, 'on its own origin the page asks for no address');
    await page.getByLabel('用户名').fill(admin.username);
    await page.getByLabel('密码', { exact: true }).fill(admin.password);
    await page.getByRole('button', { name: '登录', exact: true }).click();
    await page.waitForFunction(() => window.__ready === true, null, { timeout: 60_000 });
    // the library, and a song from it playing (its file and cover from the same origin)
    await page.evaluate(() => { location.hash = '#/library/songs'; });
    const rows = page.locator('.cm-libpage .ui-tracklist .ui-tr:not(.ui-tr-head)');
    await until('songs listed', async () => (await rows.count()) > 0);
    const at = await page.evaluate(() => __app.playlist('library').trackIds.findIndex(id => !__app.track(id).unavailable));
    await rows.nth(at).dblclick();
    await until('a song playing', () => page.evaluate(() => { const a = __app.adapter.mediaElement(); return !a.paused && a.currentTime > 0; }));
    await page.evaluate(() => { location.hash = '#/library/albums'; });
    await until('albums listed, with covers', async () => (await page.locator('.cm-libpage .ui-mcard img').count()) > 0);
    // the admin area: the session gate (the password again), then the overview with its live stream
    await page.evaluate(() => { location.hash = '#/admin'; });
    await page.getByRole('heading', { name: '确认是你' }).waitFor();
    await page.getByLabel('密码', { exact: true }).fill(admin.password);
    await page.getByRole('button', { name: '继续', exact: true }).click();
    await until('the overview', async () => (await page.locator('.cm-admin-card').count()) === 6);
    const oldLink = page.getByRole('link', { name: '打开旧界面' });
    if (OFF) assert.equal(await oldLink.count(), 0, 'no link to an interface that is gone');
    else assert.equal(await oldLink.getAttribute('href'), `${base}/app/`);
    await sleep(1500);
    const violations = await page.evaluate(() => window.__violations);
    assert.deepEqual(violations, [], `the Content-Security-Policy blocked: ${violations.join(' | ')}`);
    assert.deepEqual(problems, []);
    // and the policy is in force, and its refusals seen: an inline script is not run
    await page.evaluate(() => { const s = document.createElement('script'); s.textContent = 'window.__ran = true'; document.body.append(s); });
    await until('the inline script refused', () => page.evaluate(() => window.__violations.some(v => v.startsWith('script-src'))));
    assert.equal(await page.evaluate(() => window.__ran), undefined, 'an inline script ran');
    await browser.close();
  });

  await t.test('the server counts what was heard, once; a jump past half of it is not hearing it; likes and plays from elsewhere show here', async () => {
    const ask = async (method, params) => (await (await fetch(`${base}/rest/${method}?${signedIn}&${new URLSearchParams(params)}`)).json())['subsonic-response'];
    const { chromium } = loadPlaywright();
    const browser = await chromium.launch({ channel: 'msedge', args: ['--autoplay-policy=no-user-gesture-required'] });
    t.after(() => browser.close());
    const page = await browser.newPage();
    await page.goto(`${base}/`);
    await page.getByLabel('用户名').fill(admin.username);
    await page.getByLabel('密码', { exact: true }).fill(admin.password);
    await page.getByRole('button', { name: '登录', exact: true }).click();
    await page.waitForFunction(() => window.__ready === true, null, { timeout: 60_000 });
    await until('the session', () => page.evaluate(() => __app.adapter.connected()));
    const [a, b] = await page.evaluate(() => __app.lib.trackList.filter(t => t.duration >= 4 && t.duration <= 20 && ['FLAC', 'MP3'].includes(t.codec)).slice(0, 2).map(t => t.id));
    assert.ok(a && b, 'two short songs');
    const plays = async id => (await ask('getSong', { id })).song.playCount ?? 0;
    const play = (trackIds, index) => page.evaluate(([trackIds, index]) => __app.adapter.play({ context: { kind: 'search', id: 'x', label: 'x', trackIds }, trackId: trackIds[index], index }), [trackIds, index]);
    const over = () => page.evaluate(() => __app.player.state === 'paused' && __app.player.position < 0.5);
    const before = [await plays(a), await plays(b)];
    // the second copy of a song the list holds twice: nothing is left after it; heard to the end
    await play([a, b, a], 2);
    await until('the last of the list, playing', () => page.evaluate(id => __app.player.trackId === id && __app.player.state === 'playing' && !__app.queue.length, a));
    await until('its end', over);
    await until('counted', async () => (await plays(a)) === before[0] + 1);
    // a jump to near the end
    await play([b], 0);
    await until('the other song', () => page.evaluate(id => __app.player.trackId === id && __app.player.state === 'playing', b));
    await page.evaluate(() => __app.adapter.seek(__app.player.duration - 0.8));
    await until('its end', over);
    await sleep(1500);
    assert.deepEqual([await plays(a), await plays(b)], [before[0] + 1, before[1]]);
    // the page follows: its own counted play, a like and a play from elsewhere
    const shown = id => page.evaluate(id => { const t = __app.track(id); return [t.playCount, t.liked]; }, id);
    const was = await shown(b);
    await ask(was[1] ? 'unstar' : 'star', { id: b }); await ask('scrobble', { id: b, submission: true });
    await until('shown here', async () => JSON.stringify([await shown(a), await shown(b)].flat()) === JSON.stringify([before[0] + 1, (await ask('getSong', { id: a })).song.starred !== undefined, before[1] + 1, !was[1]]));
    await browser.close();
  });

  await t.test('under a BaseURL (/music): the page and config.js there, Navidrome\'s paths as before, and the browser sign-in\'s link not doubling it', async () => {
    const music = await startGatewayOnGolden({ env: { ND_SONUS_TWOFACTOR: 'off', SONUS_WEB_DIR: WEB, ND_BASEURL: '/music' } });
    t.after(() => music.stop());
    const m = music.url;
    // up under its base path (the start-up's own check asks /rest/ping, outside it): the sign-ins checked here
    await until('the server ready under /music', async () => {
      const res = await fetch(`${m}/music/rest/ping?${signedIn}`).catch(() => null);
      return res?.status === 200 && (await res.json().catch(() => null))?.['subsonic-response']?.status === 'ok';
    }, 60_000);
    const bare = await fetch(`${m}/music`, { redirect: 'manual' });
    assert.deepEqual([bare.status, bare.headers.get('location')], [302, '/music/']);
    assert.equal((await fetch(`${m}/music/`)).status, 200);
    assert.equal(await (await fetch(`${m}/music/config.js`)).text(), "window.SONUS_CONFIG = { server: 'same-origin', base: \"/music\" };\n");
    assert.equal((await fetch(`${m}/music/assets/icon-32.png`)).status, 200);
    await oldInterface(m, '/music/app/', '/music/');
    assert.equal((await (await fetch(`${m}/music/rest/ping?${signedIn}`)).json())['subsonic-response'].status, 'ok');
    // the sign-in page on its own origin and base path: the browser sign-in's link is the approval page, once
    const { chromium } = loadPlaywright();
    const browser = await chromium.launch({ channel: 'msedge' });
    t.after(() => browser.close());
    const page = await browser.newPage();
    await page.goto(`${m}/music/`);
    await page.locator('.cm-login').waitFor();
    await page.getByRole('button', { name: '在浏览器中登录' }).click();
    const link = page.locator('a.cm-linkbtn');
    await link.waitFor();
    assert.match(await link.getAttribute('href'), new RegExp(`^${m.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}/music/#/device\\?code=[A-Z]{4}-[A-Z]{4}$`));
  });

  await t.test('retired: /api, /app and /share never reach Navidrome, /app/ goes to the new page, /rest works, the pages are told', async () => {
    const retired = await startGatewayOnGolden({ env: { ND_SONUS_TWOFACTOR: 'off', SONUS_WEB_DIR: WEB, ...(OFF ? {} : { SONUS_RETIRE_LEGACY_UI: 'true' }) } });
    t.after(() => retired.stop());
    const r = retired.url;
    for (const path of ['/api/user', '/api/song?_start=0&_end=1', '/api/missing']) {
      const res = await fetch(r + path);
      assert.equal(res.status, 404, path);
      assert.deepEqual(await res.json(), { error: 'Legacy API retired', code: 'not_found' }, path);
    }
    for (const path of ['/app', '/app/']) {
      const res = await fetch(r + path, { redirect: 'manual' });
      assert.deepEqual([res.status, res.headers.get('location')], [302, '/'], path);
    }
    assert.equal((await fetch(`${r}/app/index.html`)).status, 404);
    // the share pages go too, the public pictures under /share/img/ with them (the owner's decision, 2026-12-02)
    for (const path of ['/share', '/share/abc', '/share/abc/m3u', '/share/s/abc', '/share/img/x', '/%73hare/abc']) {
      const res = await fetch(r + path);
      assert.equal(res.status, 404, path);
      assert.deepEqual(await res.json(), { error: 'Sharing retired', code: 'not_found' }, path);
    }
    assert.equal((await fetch(`${r}/`)).status, 200);
    assert.equal((await (await fetch(`${r}/rest/ping?${signedIn}`)).json())['subsonic-response'].status, 'ok');
    // so an artist's picture as the Subsonic answers still link to it (`artistImageUrl`, written as
    // server/src/library/links.rs and Navidrome write it) is gone too: third-party clients show none (Sonus's own do
    // not use these links; the golden library's artists have no picture, so none is linked here)
    const picture = await fetch(`${r}/share/img/eyJhbGciOiJIUzI1NiJ9.eyJpZCI6ImFyLTEifQ.c2ln?size=600`);
    assert.equal(picture.status, 404);
    assert.deepEqual(await picture.json(), { error: 'Sharing retired', code: 'not_found' });
    const boot = await (await fetch(`${r}/sonus/v1/bootstrap`)).json();
    assert.equal(boot.legacyRetired, true);
  });
});
