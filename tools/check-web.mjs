// Acceptance run for Sonus. It starts the demo server (tools/demo-server/demo-server.mjs), signs in through the sign-in
// page, then: the interface acts and the server's own state is read back through the Subsonic API; playback is checked on
// the page's real <audio> element; the library pages, the phone layout (tabs, mini player, Now playing), the keyboard and
// the system's media controls; covers from another origin; the browser sign-in against the demo server, and two-step
// verification, the account pages and the approval page against a stand-in for the Sonus server's /auth routes; every
// view is opened in seven layouts (themes, densities, widths from a phone up, 200 % zoom) and checked for console
// errors, page overflow and axe WCAG 2.1 A/AA; and 50 route changes must not grow the page.
// Usage: node tools/check-web.mjs [--only=chromium|webkit|edge] [--part=playing|accounts|layouts] [--shots] [--grep=words] [--server=https://music.example.com]
// --part: a third of it (the three together are everything, and can run at the same time).
// --grep (while working on one thing): after the sign-in, only the checks whose name matches the pattern, and no layouts.
// Any test server: SONUS_TEST_SERVER, SONUS_TEST_CREDENTIALS and SONUS_TEST_MANIFEST (tools/e2e/target.mjs, README.md):
// every check runs, through the recording proxy, with that server's library; one its library cannot give is skipped.
// --server runs READ-ONLY against a real server: MUSIC_USER and MUSIC_PASSWORD from the environment (use a separate
// test user); it reads the library, artwork, lyrics, search and artist info and runs axe, and plays nothing.
import { createHash } from 'node:crypto';
import { mkdir, readFile } from 'node:fs/promises';
import { resolve, dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';
import { startDemoServer } from './e2e/e2e.mjs';
import { startTarget } from './e2e/target.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
function load(name) {
  for (const dir of [root, process.env.KIT_DIR, resolve(root, '../CreeperUX UI Kit')].filter(Boolean)) { try { return createRequire(join(dir, 'package.json')).resolve(name); } catch { /* next */ } }
  throw new Error(`${name} not found: run npm install`);
}
const pw = await import(pathToFileURL(load('playwright')).href);
const { chromium, webkit } = pw.chromium ? pw : pw.default;
const AXE = load('axe-core/axe.min.js');
const only = process.argv.find(a => a.startsWith('--only='))?.slice(7), shots = process.argv.includes('--shots');
const grep = (g => (g ? new RegExp(g, 'i') : null))(process.argv.find(a => a.startsWith('--grep='))?.slice(7));
const part = process.argv.find(a => a.startsWith('--part='))?.slice(7) ?? null;
const ACCOUNTS = /sign in through the browser|browser sign-in|two-step|account|approval page|admin/;
/** Whether this run has that check: the sign-in always, then by --grep or --part. */
const wanted = name => /sign-in page shows \(|wrong password is refused/.test(name) || (grep ? grep.test(name) : !part || (part === 'accounts') === ACCOUNTS.test(name) && part !== 'layouts');
const layouts = !grep && (!part || part === 'layouts');
const real = process.argv.find(a => a.startsWith('--server='))?.slice(9)?.replace(/\/$/, '');
const sleep = ms => new Promise(r => setTimeout(r, ms));
const md5 = s => createHash('md5').update(s).digest('hex');
if (real && (!process.env.MUSIC_USER || !process.env.MUSIC_PASSWORD)) { console.error('Set MUSIC_USER and MUSIC_PASSWORD (a test user) to check a real server.'); process.exit(2); }
// the server: read-only (--server), or the target of the tests (the demo server, or SONUS_TEST_SERVER behind the
// recording proxy, tools/e2e/target.mjs) with what the checks take from its library
const target = real ? null : await startTarget();
const cat = target ? await target.catalogue() : null;
const demo = target?.demo ?? false;
const account = real ? { user: process.env.MUSIC_USER, password: process.env.MUSIC_PASSWORD } : { user: target.user.username, password: target.user.password };
// the page is served by a demo server in every case; against another server only its static files are used
const pages = demo ? null : await startDemoServer();
const site = demo ? target.url : pages.url, server = real ?? target.url;
const out = join(root, 'qa');
await mkdir(out, { recursive: true });

/** The Subsonic API, as another client would call it (to read back what the interface did). */
async function api(method, params = {}) {
  const salt = Math.random().toString(16).slice(2, 10);
  const q = new URLSearchParams({ u: account.user, t: md5(account.password + salt), s: salt, v: '1.16.1', c: 'check', f: 'json' });
  for (const [k, v] of Object.entries(params)) for (const x of [].concat(v)) q.append(k, String(x));
  const r = (await (await fetch(`${server}/rest/${method}.view?${q}`)).json())['subsonic-response'];
  if (r.status !== 'ok') throw new Error(`${method}: ${r.error?.message}`);
  return r;
}
const testLog = () => target.log();      // the demo server's hook, or the recording proxy's
const setOffline = on => target.offline(on);

const LAYOUTS = [
  { id: 'wide-dark-zh', w: 1440, h: 900, q: 'theme=dark&locale=zh-CN' },
  { id: 'wide-light-en', w: 1440, h: 900, q: 'theme=light&locale=en' },
  { id: 'laptop-touch', w: 1180, h: 760, q: 'theme=dark&density=touch&panel=queue' },
  { id: 'narrow', w: 700, h: 820, q: 'theme=dark&panel=closed' },
  { id: 'zoom-200', w: 720, h: 450, q: 'theme=light' },
  { id: 'phone-dark', w: 390, h: 844, q: 'theme=dark' },
  { id: 'phone-light', w: 390, h: 844, q: 'theme=light' },
];
const e = encodeURIComponent;
// the library as pages, Now playing as a page, and the account/admin pages (closed: they show their password form)
const PAGES = ['#/library/playlists', '#/library/albums', '#/library/artists', '#/library/songs', '#/now', '#/account', '#/device', '#/admin/users', '#/smart/new'];
// the demo's al0, pl1, ar5, 夜 and Jazz; another server's own
const ROUTES = cat ? ['#/', `#/album/${cat.browse.id}`, `#/playlist/${cat.ownPlaylist.id}`, '#/playlist/liked', '#/playlist/library', `#/artist/${cat.artist.id}`, '#/search/', `#/search/${e(cat.search.term)}`, ...(cat.genre ? [`#/genre/${e(cat.genre)}`] : []), '#/shelf/recent', '#/lyrics', '#/settings', ...PAGES]
  : ['#/', '#/album/al0', '#/playlist/pl1', '#/playlist/liked', '#/playlist/library', '#/artist/ar5', '#/search/', '#/search/%E5%A4%9C', '#/genre/Jazz', '#/shelf/recent', '#/lyrics', '#/settings', ...PAGES];
const engines = [['chromium', () => chromium.launch({ args: ['--autoplay-policy=no-user-gesture-required', '--mute-audio'] })], ['webkit', () => webkit.launch()], ['edge', () => chromium.launch({ channel: 'msedge', args: ['--autoplay-policy=no-user-gesture-required', '--mute-audio'] })]]
  .filter(([n]) => (only ? n === only : n !== 'edge'));
const settle = page => page.waitForFunction(() => document.getAnimations().every(a => a.playState !== 'running' || a.effect?.getTiming().iterations === Infinity), null, { timeout: 4000 }).catch(() => {});
let failed = 0, skipped = 0;

for (const [engine, launch] of engines) {
  const browser = await launch();
  console.log(`\n${engine}${real ? ` (real server at ${real}, read-only)` : demo ? ' (demo server)' : ` (${target.origin}, through the recording proxy)`}`);
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();
  const errors = [];
  const watch = p => {
    p.on('pageerror', e => errors.push(e.message));
    p.on('console', m => { if (m.type() === 'error' && !/Failed to load resource|status of 404/.test(m.text())) errors.push(m.text()); });
  };
  watch(page);
  const check = async (name, fn) => { if (!wanted(name)) return; const t0 = Date.now(); try { await fn(); console.log(`  ✓ ${name} (${Date.now() - t0} ms)`); } catch (e) { failed++; console.log(`  ✗ ${name}: ${e.message.split('\n')[0]}`); } };
  /** A check this server's library cannot give the data for (never against the demo server). */
  const skip = (name, reason) => { skipped++; console.log(`  – ${name}: skipped (${reason})`); };
  const assert = (ok, msg) => { if (!ok) throw new Error(msg); };
  const app = (fn, arg, p = page) => p.evaluate(fn, arg);
  const until = async (fn, what, ms = 6000) => { const t0 = Date.now(); for (;;) { const v = await fn(); if (v) return v; if (Date.now() - t0 > ms) throw new Error(`timed out: ${what}`); await sleep(100); } };
  const axe = async (p = page) => {
    if (!(await p.evaluate(() => !!window.axe))) await p.addScriptTag({ path: AXE });
    return p.evaluate(async () => (await axe.run(document, { runOnly: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'] })).violations.map(x => `${x.id} (${x.nodes.length}): ${x.nodes[0].target}`));
  };
  /** With --shots: a picture of a state the layouts below do not reach (a step of the sign-in, an open account page). */
  const snap = async (p, name) => { if (shots) { await settle(p); await p.screenshot({ path: join(out, `${engine}-state-${name}.png`) }); } };
  const audio = (p = page) => app(() => { const a = __app.adapter.mediaElement(); return { paused: a.paused, time: a.currentTime, src: a.src, volume: a.volume }; }, undefined, p);
  const barTitle = (p = page) => p.locator('.ui-pb-title').textContent();
  async function signIn(p, password = account.password) {
    await p.getByLabel('服务器地址').fill(server);
    await p.getByLabel('用户名').fill(account.user);
    await p.getByLabel('密码', { exact: true }).fill(password);
    await p.getByRole('button', { name: '登录', exact: true }).click();
  }

  // ---------------------------------------------------------------- sign-in
  await page.goto(`${site}/?theme=dark#/`);
  await check('without a saved sign-in the sign-in page shows (0 axe violations)', async () => {
    await page.locator('.cm-login').waitFor({ timeout: 15000 });
    const v = await axe(); assert(!v.length, v.join(' | '));
    assert((await page.title()) === 'Sonus', await page.title());
  });
  await check('a wrong password is refused and says so; the right one signs in and loads the library', async () => {
    await signIn(page, `${account.password}-wrong`);
    await until(async () => (await page.locator('.cm-login-error').textContent()).includes('用户名或密码不正确'), 'error shown');
    await page.getByLabel('密码', { exact: true }).fill(account.password);
    await page.getByRole('button', { name: '登录', exact: true }).click();
    await page.waitForFunction(() => window.__ready === true, null, { timeout: 60000 });
    const s = await app(() => ({ tracks: __app.lib.trackList.length, albums: __app.lib.albumList.length, artists: __app.lib.artistList.length, pl: __app.playlists.map(p => p.kind), server: __app.server?.version }));
    assert(s.tracks > 0 && s.albums > 0 && s.pl[0] === 'liked' && s.pl[1] === 'library', JSON.stringify(s));
    if (cat) assert(s.tracks === cat.counts.songs && s.albums === cat.counts.albums && s.pl.length === cat.counts.playlists + 2, JSON.stringify({ ...s, server: cat.counts })); // the demo's: 293, 34, 5
    console.log(`    ${s.server}: ${s.tracks} songs, ${s.albums} albums, ${s.artists} artists, ${s.pl.length - 2} playlists`);
  });
  await check('the password is not kept (only the salt and token), and nothing says foobar2000', async () => {
    const login = await app(() => JSON.parse(localStorage.getItem('sonus.login') || 'null'));
    assert(login?.token?.length === 32 && login.salt && Object.keys(login).sort().join() === 'salt,server,token,user', JSON.stringify(Object.keys(login ?? {})));
    assert(!JSON.stringify({ ...await app(() => ({ ...localStorage })) }).includes(account.password === 'demo' ? '"demo"}' : account.password), 'password kept');
    for (const hash of ['#/', '#/settings']) { await app(h => { location.hash = h; }, hash); await sleep(600); assert(!/foobar|beefweb/i.test(await page.locator('body').innerText()), `${hash} mentions foobar2000`); }
  });
  await check('artwork comes from getCoverArt and loads', async () => {
    const u = await app(() => __app.lib.albumList.map(a => __app.adapter.artworkNow(a.id)).find(Boolean));
    assert(u?.includes('/rest/getCoverArt.view?'), u);
    assert(await app(async u => { const img = new Image(); img.src = u; await img.decode(); return img.naturalWidth; }, u) > 0, 'image did not decode');
  });
  await check('search goes to the server (search3)', async () => {
    const al = await app(() => __app.lib.albumList.find(a => a.title.length >= 2));
    const r = await app(q => __app.adapter.search(q), al.title);
    assert(r.albums.includes(al.id), `"${al.title}" not found`);
  });
  await check('lyrics: synced lines from getLyricsBySongId', async () => {
    if (real) {
      let found = null;
      for (const id of await app(() => __app.lib.trackList.slice(0, 30).map(t => t.id))) { const l = await app(id => __app.adapter.lyrics(id), id); if (l?.length) { found = l; break; } }
      console.log(`    ${found ? `${found.length} lines (${found[0].time != null ? 'synced' : 'plain'})` : 'none of the first 30 songs has lyrics'}`);
      return;
    }
    if (!demo) {
      // the song the server has synced lyrics for: its first line, when the server says
      if (!cat.lyrics) { console.log('    no song with synced lyrics on this server (manifest key track.syncedLyrics)'); return; }
      const lines = await app(id => __app.adapter.lyrics(id), cat.lyrics.id);
      assert(lines?.length >= 3 && Math.abs(lines[0].time - cat.lyrics.firstTime) < 0.01, JSON.stringify(lines?.slice(0, 2)));
      return;
    }
    const id = await app(() => __app.lib.trackList.find(t => t.genre === 'City Pop').id);
    const lines = await app(id => __app.adapter.lyrics(id), id);
    assert(lines?.length > 5 && lines[0].time === 8 && lines[0].text, JSON.stringify(lines?.slice(0, 2)));
  });
  await check('an artist page shows the biography from getArtistInfo2', async () => {
    const id = await app(() => __app.lib.artistList[0].id);
    await app(id => { location.hash = `#/artist/${id}`; }, id);
    if (real) { await sleep(1500); console.log(`    ${(await page.locator('.cm-bio:not([hidden])').count()) ? 'has a biography' : 'no biography (Last.fm not set up?)'}`); return; }
    if (!demo) {
      // shown when the server has one (the text without its HTML), not shown when it has none
      const bio = String((await api('getArtistInfo2', { id }).catch(() => null))?.artistInfo2?.biography ?? '').replace(/<[^>]+>/g, '').trim();
      if (bio) await until(() => page.locator('.cm-bio:not([hidden]) .cm-bio-text').count(), 'biography shown');
      else { await sleep(1500); assert(!(await page.locator('.cm-bio:not([hidden]) .cm-bio-text').count()), 'a biography the server does not have'); }
      console.log(`    ${bio ? 'the server has a biography: shown' : 'the server has no biography: none shown'}`);
      return;
    }
    await until(() => page.locator('.cm-bio:not([hidden]) .cm-bio-text').count(), 'biography shown');
    assert(/演示数据/.test(await page.locator('.cm-bio-text').textContent()), 'text');
  });

  if (!real) {
    // ---------------------------------------------------------------- playback, against the demo server or a test server
    // an album of four songs or more that stream (the demo's first such FLAC album; another server's album.playable)
    const album = demo ? await app(() => __app.lib.albumList.find(a => a.trackIds.length >= 4 && __app.lib.tracks.get(a.trackIds[0]).codec === 'FLAC' && a.trackIds.every(id => !__app.track(id).unavailable)))
      : { id: cat.playable.id };

    /** Something plays here: what is loaded, or the album (a check that runs alone, --grep). */
    const playing = async () => {
      await app(id => (__app.player.trackId ? __app.adapter.resume() : __app.playContext('album', id)), album.id);
      await until(async () => !(await audio()).paused, 'playing', 8000);
    };

    await check('double-click a track: the <audio> element plays its stream and the server shows it as now playing', async () => {
      await app(id => { location.hash = `#/album/${id}`; }, album.id); await sleep(800);
      await page.locator('.cm-view .ui-tracklist .ui-tr:not(.ui-tr-head)').nth(1).dblclick();
      const id = await app(a => __app.lib.albums.get(a).trackIds[1], album.id), want = await app(id => __app.track(id).title, id);
      await until(async () => { const a = await audio(); return !a.paused && a.time > 0.3 && a.src.includes(`id=${id}`); }, 'audio playing', 8000);
      await until(async () => (await barTitle()) === want, 'bar title');
      await until(async () => (await api('getNowPlaying')).nowPlaying.entry?.some(e => e.id === id), 'server now playing');
    });
    await check('the big Play button pauses the audio, and resumes it', async () => {
      await page.locator('.cm-actions .cm-play').click();
      await until(async () => (await audio()).paused && (await app(() => __app.player.state)) === 'paused', 'paused');
      await page.locator('.cm-actions .cm-play').click();
      await until(async () => !(await audio()).paused, 'playing again');
    });
    await check('seeking moves the audio, and the position follows', async () => {
      await app(() => __app.adapter.seek(30));
      await until(async () => Math.abs((await audio()).time - 30) < 1.5, 'audio at 30 s');
      await sleep(800);
      const [ui, el] = [await app(() => __app.player.position), (await audio()).time];
      assert(Math.abs(ui - el) < 0.6, `interface ${ui.toFixed(1)} s, audio ${el.toFixed(1)} s`);
    });
    await check('a play counts once, when half the song was heard: not when the position is past it (T10)', async () => {
      await playing();
      const id = await app(() => __app.player.trackId), d = await app(() => __app.player.duration);
      const counted = async () => (await api('getSong', { id })).song.playCount ?? 0, before = await counted(); // left out when 0 (Navidrome)
      await app(s => __app.adapter.seek(s), Math.min(d / 2 + 2, 245));
      await sleep(1500);
      assert((await counted()) === before, 'counted for the jump');
      // half of it, sixteen times as fast
      await app(() => __app.adapter.seek(0));
      await until(async () => (await audio()).time < 2, 'back at the start');
      await app(() => { __app.adapter.mediaElement().playbackRate = 16; });
      await until(async () => (await counted()) === before + 1, 'server count +1', 25000);
      await app(() => { __app.adapter.mediaElement().playbackRate = 1; });
      await until(() => app(([id, n]) => __app.track(id).playCount === n, [id, before + 1]), 'interface count +1');
      await sleep(1000);
      assert((await counted()) === before + 1, 'counted more than once');
    });
    await check('the next song is loaded before this one ends, and plays when it does', async () => {
      const next = await app(a => { const ids = __app.lib.albums.get(a).trackIds; return ids[ids.indexOf(__app.player.trackId) + 1]; }, album.id);
      await app(s => __app.adapter.seek(s), (await app(() => __app.player.duration)) - 12);
      await until(async () => (await testLog()).streams.some(s => s.id === next), 'next stream requested early', 8000);
      await until(() => app(n => __app.player.trackId === n && __app.player.state === 'playing', next), 'next playing', 20000);
      assert(!(await audio()).paused, 'audio paused');
      await until(async () => (await barTitle()) === (await app(n => __app.track(n).title, next)), 'bar title');
    });
    // Sonus Connect version 2 (docs/protocol/connect.md): on a server that offers it the queue and what plays are the
    // user's one session, shown by every browser and played by one; without it, the queue is saved for another device
    const v2 = await app(() => __app.adapter.connected?.() === true);
    console.log(`    Sonus Connect version 2: ${v2 ? 'offered, the session is on the server' : 'not offered, the queue is this browser\'s own'}`);
    if (!v2) {
      await check('the queue is saved on the server for another device (savePlayQueue)', async () => {
        const id = await app(() => __app.player.trackId);
        await app(() => __app.adapter.pause());
        await until(async () => { const q = (await api('getPlayQueue')).playQueue; return q.current === id && /Sonus/.test(q.changedBy); }, 'server queue current');
      });
      await check('another device signs in and is offered to continue where this one stopped', async () => {
        const ctx2 = await browser.newContext({ viewport: { width: 1280, height: 800 } }), p2 = await ctx2.newPage();
        watch(p2);
        const [id, pos] = await app(() => [__app.player.trackId, __app.player.position]);
        await p2.goto(`${site}/?theme=dark#/`);
        await p2.locator('.cm-login').waitFor();
        await signIn(p2);
        await p2.waitForFunction(() => window.__ready === true, null, { timeout: 60000 });
        await until(() => app(id => __app.player.trackId === id && __app.player.state === 'paused', id, p2), 'the other device shows the song, paused');
        assert(Math.abs((await app(() => __app.player.position, undefined, p2)) - pos) < 2, 'position');
        const toast = p2.locator('.ui-toast').filter({ hasText: '接着听' });
        await until(() => toast.count(), 'continue toast');
        await toast.getByRole('button', { name: '接着播放' }).click();
        await until(async () => { const a = await audio(p2); return !a.paused && Math.abs(a.time - pos) < 4; }, 'plays from the saved position', 8000);
        await app(() => __app.adapter.pause(), undefined, p2);
        await ctx2.close();
      });
    } else {
      // two browsers signed in as the same user are two devices (each its own id in its own storage)
      let ctx2 = null, p2 = null;
      const silent = async (p = page) => { const a = await audio(p); return a.paused || !a.src; };
      const playable = () => app(([demo, missing]) => __app.lib.trackList.find(t => (demo ? t.codec === 'FLAC' : !/^DSD/.test(t.codec ?? '') && t.id !== missing) && !t.unavailable && t.id !== __app.player.trackId).id, [demo, cat?.missing ?? '']);
      await check('Sonus Connect: another browser shows what plays here, where, and the position moving; it stays silent', async () => {
        ctx2 = await browser.newContext({ viewport: { width: 1280, height: 800 } }); p2 = await ctx2.newPage();
        watch(p2);
        if (!(await app(() => __app.player.trackId))) await app(id => __app.playContext('album', id), album.id); // run alone (--grep)
        else if ((await audio()).paused) await app(() => __app.adapter.resume());
        await until(async () => !(await audio()).paused, 'playing here', 8000);
        const id = await app(() => __app.player.trackId);
        await p2.goto(`${site}/?theme=dark#/`);
        await p2.locator('.cm-login').waitFor();
        await signIn(p2);
        await p2.waitForFunction(() => window.__ready === true, null, { timeout: 60000 });
        await until(() => app(id => __app.player.trackId === id && __app.player.state === 'playing' && __app.player.where?.playing === true, id, p2), 'the other browser shows the song, playing elsewhere');
        const a = await app(() => __app.player.position, undefined, p2); await sleep(1500);
        const [b, here] = [await app(() => __app.player.position, undefined, p2), await app(() => __app.player.position)];
        assert(b - a > 0.8, `the position moves there: ${a.toFixed(1)} → ${b.toFixed(1)} s`);
        assert(Math.abs(b - here) < 2, `the same position: ${b.toFixed(1)} s there, ${here.toFixed(1)} s here`);
        assert(await silent(p2), 'the other browser plays audio too');
        await until(async () => /正在「.+」上播放/.test(await p2.locator('.cm-bar-where').textContent()) && p2.locator('.cm-bar-where').isVisible(), 'its strip says where it plays');
        assert(await page.locator('.cm-bar-where').isHidden(), 'the playing browser shows a strip about itself');
        await snap(p2, 'connect-elsewhere');
        // at phone width: the strip under the mini player's song (it opens the devices), and Now playing with the device picker
        await p2.setViewportSize({ width: 390, height: 844 });
        await until(async () => /正在「.+」上播放/.test(await p2.locator('.cm-mini-where').textContent()) && p2.locator('.cm-mini-where').isVisible(), 'the mini player says where it plays');
        await snap(p2, 'connect-phone-mini');
        await p2.locator('.cm-mini-where').click();
        await until(async () => (await p2.locator('.ui-sheet .cm-dev-now').count()) === 1 && (await p2.locator('.ui-sheet .cm-dev-list .ui-device').count()) > 0, 'its strip opens the devices');
        await p2.keyboard.press('Escape');
        await until(() => p2.locator('.ui-sheet').isHidden(), 'Escape closes them');
        await app(() => { location.hash = '#/now'; }, undefined, p2);
        await until(() => p2.locator('.cm-now .cm-now-devices .ui-device-button').isVisible(), 'Now playing has the device picker');
        await until(() => p2.locator('.cm-now-where').isVisible(), 'and says where it plays');
        await snap(p2, 'connect-phone-now');
        await app(() => { location.hash = '#/'; }, undefined, p2);
        await p2.setViewportSize({ width: 1280, height: 800 });
      });
      await check('Sonus Connect: the other browser\'s controls steer this one: next, pause, one queue, play', async () => {
        const before = await app(() => __app.player.trackId);
        await app(() => __app.adapter.next(), undefined, p2);
        await until(async () => { const id = await app(() => __app.player.trackId), a = await audio(); return id !== before && !a.paused && a.src.includes(`id=${id}`); }, 'this browser plays the next song');
        const now = await app(() => __app.player.trackId);
        await until(() => app(id => __app.player.trackId === id, now, p2), 'the other shows it');
        assert(await silent(p2), 'the other browser plays audio');
        await app(() => __app.adapter.pause(), undefined, p2);
        await until(async () => (await audio()).paused && (await app(() => __app.player.state)) === 'paused', 'paused here');
        await until(() => app(() => __app.player.state === 'paused', undefined, p2), 'paused there');
        const q = await playable();
        await app(id => __app.adapter.queueAdd([id], { next: true }), q, p2);
        await until(() => app(id => __app.queue[0]?.trackId === id && __app.queue[0].section === 'queue', q), 'queued there, listed here');
        await app(() => __app.adapter.resume(), undefined, p2);
        await until(async () => !(await audio()).paused, 'plays here again');
        assert(await silent(p2), 'the other browser plays audio');
        await app(() => __app.adapter.queueClear('queue'), undefined, p2); // songs queued by hand outlive a new context
        await until(() => app(() => !__app.queue.some(e => e.section === 'queue')), 'cleared there, gone here');
      });
      await check('Sonus Connect: the device picker moves playback; the browser it leaves stops and shows where it plays', async () => {
        const pos = await app(() => __app.player.position);
        await p2.locator('.cm-bar .cm-output .ui-device-button').click();
        await snap(p2, 'connect-picker');
        await p2.locator('.cm-dev').getByRole('button', { name: /^这个浏览器/ }).click();
        await until(async () => { const a = await audio(p2); return !a.paused && a.time > 0; }, 'plays in the other browser', 8000);
        await until(() => silent(page), 'this browser stops');
        const t2 = (await audio(p2)).time;
        assert(Math.abs(t2 - pos) < 4, `from where it was: ${pos.toFixed(1)} s → ${t2.toFixed(1)} s`);
        await until(() => app(() => __app.player.where?.playing === true && __app.player.state === 'playing'), 'this browser shows it playing there');
        await p2.keyboard.press('Escape');
      });
      await check('Sonus Connect: each device has its own volume; the bar sets the playing device\'s', async () => {
        const mine = await app(() => __app.adapter.devices().find(d => d.self).volume);
        await app(() => __app.adapter.setVolume(0.3)); // the other browser plays: this sets its volume
        await until(() => app(() => Math.abs(__app.player.volume - 0.3) < 0.01, undefined, p2), 'the playing browser at 30 %');
        await until(() => app(() => Math.abs(__app.player.volume - 0.3) < 0.01), 'this bar shows the playing browser\'s volume');
        assert(Math.abs((await app(() => __app.adapter.devices().find(d => d.self).volume)) - mine) < 0.01, 'this browser\'s own volume changed');
        // in the list every device has its own (C1): this one's, while the other plays
        await page.locator('.cm-bar .cm-output .ui-device-button').click();
        await page.locator('.cm-dev-now').getByRole('slider').waitFor();
        assert(/70 ?%|30 ?%/.test(await page.locator('.cm-dev-now').getByRole('slider').getAttribute('aria-valuetext')), 'the card on top has the playing device\'s volume');
        const own = page.locator('.cm-dev-list .cm-dev-row').filter({ hasText: '这个浏览器' }).getByRole('slider');
        await own.focus(); await page.keyboard.press('ArrowLeft');
        await until(() => app(mine => Math.abs(__app.adapter.devices().find(d => d.self).volume - (mine - 0.05)) < 0.02, mine), 'this browser\'s volume from the list');
        assert(Math.abs((await app(() => __app.player.volume)) - 0.3) < 0.01, 'the playing device\'s changed with it');
        await snap(page, 'connect-list');
        await page.keyboard.press('Escape'); await until(() => page.locator('.cm-dev').isHidden(), 'closed');
        await page.locator('.cm-bar-where').click(); // the strip opens it, too (C2)
        await page.locator('.cm-dev-now').waitFor();
        { const v = await axe(); assert(!v.length, v.join(' | ')); }
        await page.keyboard.press('Escape');
        await app(() => __app.adapter.setVolume(1), undefined, p2);
      });
      await check('Sonus Connect: the playing browser goes away; the session stops where it was, and play here continues it', async () => {
        const id = await app(() => __app.player.trackId, undefined, p2);
        await p2.goto('about:blank'); // the page says goodbye (WebSocket close 1000): no grace period
        await ctx2.close(); p2 = null;
        await until(() => app(() => __app.player.state === 'paused' && __app.player.where?.playing === false), 'stopped, saying where it played last');
        await until(async () => /上次在「.+」播放/.test(await page.locator('.cm-bar-where').textContent()), 'the strip');
        const pos = await app(() => __app.player.position);
        await page.locator('.cm-bar .ui-pb-play').click();
        await until(async () => { const a = await audio(); return !a.paused && a.src.includes(`id=${id}`) && Math.abs(a.time - pos) < 4; }, 'plays here, from where it stopped', 8000);
      });
    }
    await check('start radio from a song: the song, then similar ones from getSimilarSongs2', async () => {
      const seed = demo ? await app(() => __app.lib.trackList.find(t => t.genre === 'City Pop' && !t.unavailable)) : await app(id => __app.track(id), cat.radio.id);
      await app(id => __app.onTrackMenu({ id: 'radio' }, [id]), seed.id);
      await until(() => app(id => __app.player.context?.kind === 'radio' && __app.player.trackId === id, seed.id), 'radio playing the seed');
      const ctxLabel = await app(() => __app.player.context.label), genres = await app(() => [...new Set(__app.queue.slice(0, 10).map(q => __app.track(q.trackId).genre))]);
      assert(ctxLabel.includes(seed.title) && ctxLabel.includes('电台'), ctxLabel);
      if (demo) assert(genres.every(g => ['City Pop', 'J-Pop', 'Dream Pop'].includes(g)), genres.join());
      else {
        // after the seed: the songs the server answered, in its order (what the recording proxy saw: a server may pick
        // them at random each time); with none, songs of the same artist or genre from the library
        const answer = (await testLog()).similar.filter(x => x.id === seed.id).at(-1)?.songs?.filter(id => id !== seed.id);
        const queue = await app(() => __app.queue.filter(q => q.section === 'context').map(q => q.trackId)); // after the seed
        assert(answer, 'no getSimilarSongs2 answer seen');
        assert(queue.length >= 1 && !queue.includes(seed.id) && new Set(queue).size === queue.length, JSON.stringify(queue.slice(0, 5)));
        if (answer.length) assert(JSON.stringify(queue) === JSON.stringify(answer), `the radio is not the server's answer: ${JSON.stringify(queue.slice(0, 3))} vs ${JSON.stringify(answer.slice(0, 3))}`);
        console.log(`    the server gave ${answer.length} similar songs${answer.length ? '' : ' (the radio takes the same artist or genre)'}; the radio has ${queue.length + 1}`);
      }
      await app(() => __app.adapter.pause());
    });
    await check('a list sorted by a column plays in the order on the screen (P2)', async () => {
      await app(() => { location.hash = '#/library/songs'; });
      const rows = page.locator('.cm-libpage .ui-tracklist .ui-tr:not(.ui-tr-head)');
      await rows.first().waitFor();
      await page.locator('.cm-libpage .ui-tracklist').getByRole('button', { name: '标题' }).click();
      const [title, second] = await until(async () => { const t = await page.locator('.cm-libpage .ui-tracklist .ui-track-name').allTextContents(); return (await app(() => __app.lib.trackList[0].title)) !== t[2] && t.slice(2, 4); }, 'sorted');
      await rows.nth(2).dblclick();
      await until(async () => (await barTitle()) === title, 'plays the row');
      await until(() => app(s => __app.track(__app.queue.filter(q => q.section === 'context')[0]?.trackId)?.title === s, second), 'and then the row under it');
      await app(() => __app.adapter.pause());
    });
    await check('the shuffle button of a page shuffles and plays (P5)', async () => {
      await app(id => { location.hash = `#/album/${id}`; }, album.id);
      const button = page.locator('.cm-view[data-view="album"] .cm-actions .cm-action-icon').first();
      await button.waitFor(); await button.click();
      await until(async () => !(await audio()).paused && await app(id => __app.player.order === 'shuffle-tracks' && __app.player.context?.id === id, album.id), 'shuffled and playing');
      await app(() => __app.adapter.setOrder('default'));
      await app(() => __app.adapter.pause());
    });
    await check('shuffle and repeat in the bar set the playback order', async () => {
      await page.locator('.ui-pb-transport > .ui-media-toggle').first().click();
      await until(() => app(() => __app.player.order === 'shuffle-tracks'), 'shuffle');
      await page.locator('.ui-pb-transport > .ui-media-toggle').last().click();
      await until(() => app(() => __app.player.order === 'repeat-playlist'), 'repeat');
      await app(() => __app.adapter.setOrder('default'));
    });
    await check('a queued song plays next', async () => {
      // a song the browser plays as it is: on the demo server a FLAC one; elsewhere any but DSD and the missing one
      const id = await app(([demo, missing]) => __app.lib.trackList.find(t => (demo ? t.codec === 'FLAC' : !/^DSD/.test(t.codec ?? '') && t.id !== missing) && !t.unavailable && t.id !== __app.player.trackId).id, [demo, cat.missing ?? '']);
      await app(id => __app.onTrackMenu({ id: 'next' }, [id]), id);
      await app(() => __app.panel.show('queue'));
      const title = await app(id => __app.track(id).title, id);
      await until(async () => (await page.locator('.cm-panel-queue .ui-tr:not(.ui-tr-head, .ui-tr-group) .ui-track-name').allTextContents()).includes(title), 'queue panel');
      await app(() => __app.adapter.next());
      await until(async () => { const a = await audio(); return !a.paused && a.src.includes(`id=${id}`); }, 'audio on it');
    });
    await check('replay gain lowers the volume by the song\'s gain', async () => {
      await app(() => __app.adapter.setVolume(1));
      await app(() => __app.adapter.setReplayGain('track'));
      const [g, v] = [await app(() => __app.currentTrack().replayGain.track), (await audio()).volume];
      assert(g != null && Math.abs(v - 10 ** (g / 20)) < 0.01, `gain ${g} dB, volume ${v}`);
      await app(() => __app.adapter.setReplayGain('off'));
    });
    await check('quality settings, loudness normalization, always-original and playback bar badge', async () => {
      if (!(await app(() => __app.player.trackId))) {
        await app(id => __app.playContext('album', id), album.id);
        await until(async () => !(await audio()).paused, 'playing', 8000);
      }
      const badge = page.locator('.cm-bar .cm-quality-badge');
      await until(async () => (await badge.isVisible()) && (await badge.textContent()).trim().length > 0, 'quality badge visible');
      await app(() => { location.hash = '#/settings'; });
      await page.locator('.cm-settings').waitFor();
      const s0 = await app(() => ({ w: __app.player.wifiQuality, c: __app.player.cellularQuality, l: __app.player.loudnessLevel, m: __app.player.loudnessMode, o: __app.player.alwaysOriginal }));
      assert(s0.w === 'auto' && s0.c === 'auto' && s0.l === 'off' && s0.m === 'album' && s0.o === false, JSON.stringify(s0));
      await app(() => __app.adapter.setWifiQuality('lossless'));
      await app(() => __app.adapter.setCellularQuality('high'));
      await app(() => __app.adapter.setLoudnessLevel('normal'));
      await app(() => __app.adapter.setLoudnessMode('track'));
      await app(() => __app.adapter.setAlwaysOriginal(true));
      const s1 = await app(() => ({ w: __app.player.wifiQuality, c: __app.player.cellularQuality, l: __app.player.loudnessLevel, m: __app.player.loudnessMode, o: __app.player.alwaysOriginal }));
      assert(s1.w === 'lossless' && s1.c === 'high' && s1.l === 'normal' && s1.m === 'track' && s1.o === true, JSON.stringify(s1));
      await snap(page, 'settings-loudness-on');
      // restore clean defaults
      await app(() => __app.adapter.setWifiQuality('auto'));
      await app(() => __app.adapter.setCellularQuality('auto'));
      await app(() => __app.adapter.setLoudnessLevel('off'));
      await app(() => __app.adapter.setLoudnessMode('album'));
      await app(() => __app.adapter.setAlwaysOriginal(false));
    });
    const dsdId = await app(() => __app.lib.trackList.find(t => t.codec?.startsWith('DSD'))?.id ?? null);
    if (!dsdId && !demo) skip('a DSD song is asked for as Opus (the browser cannot decode DSD)', 'no DSD song on this server');
    else await check('a DSD song is asked for as Opus (the browser cannot decode DSD)', async () => {
      const id = await app(() => __app.lib.trackList.find(t => t.codec.startsWith('DSD')).id);
      await app(id => __app.playContext('library', 'all', { trackId: id }), id);
      await until(async () => (await testLog()).streams.some(s => s.id === id && s.format === 'opus'), 'format=opus');
    });
    if (!demo && !cat.missing) skip('a song the server cannot stream shows an error, not silence', 'no song whose file is gone (manifest key track.missingFile)');
    else await check('a song that cannot play is skipped, and a toast names it (T8)', async () => {
      const id = demo ? await app(() => __app.lib.trackList[57].id) : cat.missing;
      await app(id => __app.playContext('library', 'all', { trackId: id }), id);
      await until(() => page.locator('.ui-toast').filter({ hasText: '无法播放' }).count(), 'the toast');
      await until(() => app(id => !!__app.player.trackId && __app.player.trackId !== id, id), 'on to the next song');
    });
    await check('a like shows at once, and goes back when the server refuses it (L6)', async () => {
      const id = await app(() => __app.lib.trackList.find(t => !t.liked).id), liked = () => app(id => __app.track(id).liked, id);
      const refuse = r => setTimeout(() => r.fulfill({ json: { 'subsonic-response': { status: 'failed', version: '1.16.1', error: { code: 0, message: 'the disk is full' } } } }), 600);
      await page.route('**/rest/star.view*', refuse);
      await app(id => { __app.setLiked(id, true); }, id);
      assert(await liked(), 'not shown before the server answered');
      await until(async () => !(await liked()), 'taken back');
      await until(() => page.locator('.ui-toast').filter({ hasText: 'the disk is full' }).count(), 'and said');
      await page.unroute('**/rest/star.view*', refuse);
    });
    if (!v2 || !(await api('getSonusMarks').catch(() => null))) skip('a like from another device shows here at once', 'this server has no getSonusMarks');
    else await check('a like from another device shows here at once (L1)', async () => {
      const id = await app(() => __app.lib.trackList.find(t => !t.liked).id);
      await api('star', { id });
      await until(() => app(id => __app.track(id).liked && __app.playlist('liked').trackIds[0] === id, id), 'liked here');
      await api('unstar', { id });
      await until(() => app(id => !__app.track(id).liked && !__app.playlist('liked').trackIds.includes(id), id), 'and not any more');
    });
    await check('liking stars the song on the server; unliking unstars it', async () => {
      const id = await app(() => __app.lib.trackList.find(t => !t.liked).id);
      const starred = async () => ((await api('getStarred2')).starred2.song ?? []).some(s => s.id === id);
      await app(id => __app.setLiked(id, true), id);
      await until(starred, 'server starred');
      await until(() => app(id => __app.playlist('liked').trackIds[0] === id, id), 'first in Liked Songs');
      await app(id => __app.setLiked(id, false), id);
      await until(async () => !(await starred()), 'server unstarred');
    });
    await check('playlists: create, reorder, remove, rename and delete reach the server', async () => {
      const ids = await app(() => __app.lib.trackList.slice(__app.lib.trackList.length >= 13 ? 10 : 0).slice(0, 3).map(t => t.id)), [a, b, c] = ids;
      const p = await app(ids => __app.adapter.playlistCreate(`check ${Date.now()}`, ids), ids);
      const entries = async () => ((await api('getPlaylist', { id: p.id })).playlist.entry ?? []).map(e => e.id).join();
      assert(await entries() === ids.join(), 'created');
      await until(() => page.locator('.cm-lib .ui-mcard-title', { hasText: p.name }).count(), 'sidebar shows it');
      await app(id => __app.adapter.playlistMove(id, [0], 2), p.id);
      assert(await entries() === [b, a, c].join(), `reordered: ${await entries()}`);
      await app(([id, b]) => __app.adapter.playlistRemove(id, [b]), [p.id, b]);
      assert(await entries() === [a, c].join(), `removed: ${await entries()}`);
      await app(id => __app.adapter.playlistRename(id, 'check renamed'), p.id);
      assert((await api('getPlaylists')).playlists.playlist.some(x => x.id === p.id && x.name === 'check renamed'), 'renamed');
      await app(id => __app.adapter.playlistDelete(id), p.id);
      assert(!(await api('getPlaylists')).playlists.playlist.some(x => x.id === p.id), 'deleted');
      await until(async () => (await page.locator('.cm-lib .ui-mcard-title', { hasText: 'check renamed' }).count()) === 0, 'sidebar drops it');
    });
    await check('undoing a removal puts back a song the playlist holds twice, both times', async () => {
      const [a, b] = await app(() => __app.lib.trackList.slice(0, 2).map(t => t.id));
      const { id } = (await api('createPlaylist', { name: `twice ${Date.now()}`, songId: [a, b, a] })).playlist;
      const entries = async () => ((await api('getPlaylist', { id })).playlist.entry ?? []).map(e => e.id).join();
      await app(() => __app.adapter.refresh());
      await app(([id, a]) => __app.onTrackMenu({ id: 'remove' }, [a], { playlistId: id }), [id, a]);
      await until(async () => (await entries()) === b, 'removed');
      await page.locator('.ui-toast').filter({ hasText: '移除' }).getByRole('button', { name: '撤销' }).last().click();
      await until(async () => (await entries()) === [a, b, a].join(), 'both are back');
      await app(id => __app.adapter.playlistDelete(id), id);
    });
    await check('a song a playlist holds is not added again unasked; two copies are two rows, played and removed one by one (D4, P3)', async () => {
      const [a, b] = await app(() => __app.lib.trackList.filter(t => t.codec === 'FLAC' && !t.unavailable).slice(0, 2).map(t => t.id));
      const { id } = (await api('createPlaylist', { name: `copies ${Date.now()}`, songId: [a, b] })).playlist;
      const entries = async () => ((await api('getPlaylist', { id })).playlist.entry ?? []).map(e => e.id).join();
      await app(() => __app.adapter.refresh());
      await app(([id, a]) => __app.onTrackMenu({ id: `pl:${id}` }, [a]), [id, a]);
      const toast = page.locator('.ui-toast').filter({ hasText: '已经在' });
      await until(() => toast.count(), 'said that it is there');
      assert(await entries() === [a, b].join(), 'added all the same');
      await toast.getByRole('button', { name: '仍要添加' }).click();
      await until(async () => await entries() === [a, b, a].join(), 'added when asked to');
      await app(id => { location.hash = `#/playlist/${id}`; }, id);
      const rows = page.locator('.cm-view[data-view="playlist"] .ui-tracklist .ui-tr:not(.ui-tr-head)');
      await until(async () => (await rows.count()) === 3, 'three rows');
      await app(() => __app.adapter.setOrder('default'));
      await rows.nth(2).dblclick();
      await until(() => app(a => __app.player.trackId === a && __app.player.state === 'playing' && !__app.queue.some(q => q.section === 'context'), a), 'the last copy plays, nothing follows');
      await until(async () => (await rows.nth(2).getAttribute('aria-current')) && !(await rows.nth(0).getAttribute('aria-current')), 'the row that plays is marked');
      // a right click has the song's menu
      await rows.nth(0).click({ button: 'right' });
      await page.getByRole('menuitem', { name: '从歌单中移除' }).click();
      await until(async () => await entries() === [b, a].join(), 'the first copy went, the other stays');
      await app(() => __app.adapter.pause());
      await app(id => __app.adapter.playlistDelete(id), id);
    });
    await check('songs ticked in a playlist: only those are removed, and none stays ticked after; Undo puts back what it took, whatever was done since', async () => {
      const five = await app(() => __app.lib.trackList.filter(t => !t.unavailable).slice(0, 5).map(t => t.id)), [a, b, c, d, e5] = five;
      const { id } = (await api('createPlaylist', { name: `ticks ${Date.now()}`, songId: [a, b, a, c, d, e5] })).playlist;
      const entries = async () => ((await api('getPlaylist', { id })).playlist.entry ?? []).map(e => e.id).join();
      await app(() => __app.adapter.refresh());
      await app(id => { location.hash = `#/playlist/${id}`; }, id);
      const rows = page.locator('.cm-view[data-view="playlist"] .ui-tracklist .ui-tr:not(.ui-tr-head)');
      await until(async () => (await rows.count()) === 6, 'six rows');
      await page.getByRole('button', { name: '编辑歌单' }).click();
      const old = page.locator('.ui-toast').filter({ hasText: '已移除' }).getByRole('button', { name: '关闭' });
      while (await old.count()) { await old.first().click(); await sleep(300); } // (those of the checks before)
      const remove = async at => { await rows.nth(at).click({ button: 'right' }); await page.getByRole('menuitem', { name: '从歌单中移除' }).click(); };
      await rows.nth(0).click(); await remove(0); // the first of the two copies
      await until(async () => await entries() === [b, a, c, d, e5].join(), 'the first copy went');
      await until(async () => (await rows.count()) === 5, 'five rows');
      assert(await page.locator('.cm-view .ui-tr[aria-selected="true"]').count() === 0, 'something is still ticked');
      await rows.nth(2).click(); await remove(2);
      await until(async () => await entries() === [b, a, d, e5].join(), 'and then only the one that was ticked');
      // the first removal is taken back after the second: the second stays
      const undo = page.locator('.ui-toast').filter({ hasText: '已移除' }).getByRole('button', { name: '撤销' });
      const offered = await undo.count();
      await undo.first().click(); await until(async () => (await undo.count()) === offered - 1, 'the first is taken back');
      await undo.last().click();
      await until(async () => (await entries()).split(',').length === 6, `both are back (${offered} offered): ${[a, b, c, d, e5]} | ${await entries()}`);
      assert((await entries()).split(',').filter(x => x === a).length === 2, await entries());
      // two moves, the second before the first is answered: each moves the song it was asked for
      const was = (await entries()).split(','), first = was[0], second = was[1];
      await app(id => Promise.all([__app.adapter.playlistMove(id, [0], null), __app.adapter.playlistMove(id, [1], null)]), id);
      assert(await entries() === [...was.slice(2), first, second].join(), `moved: ${was} → ${await entries()}`);
      // changed on another device: nothing is done to it, and it is shown
      await api('updatePlaylist', { playlistId: id, songIdToAdd: b });
      const all = await entries();
      await app(id => __app.adapter.playlistMove(id, [0], null).catch(() => {}), id);
      assert(await entries() === all, 'the other device\'s song was lost');
      await until(() => app(([id, all]) => __app.playlist(id).trackIds.join() === all, [id, all]), 'the new one is shown');
      await app(id => __app.adapter.playlistDelete(id), id);
    });
    await check('cards have the menu of their page, with Play and Shuffle first (M2)', async () => {
      await app(() => { location.hash = '#/library/artists'; });
      const card = page.locator('.cm-libpage .ui-mcard').first();
      await card.waitFor(); await card.click({ button: 'right' });
      await until(async () => (await page.getByRole('menuitem').allTextContents()).map(s => s.trim()).join() === '播放,随机播放,加入播放队列,下一首播放', 'an artist\'s menu');
      await page.keyboard.press('Escape');
      await app(() => { location.hash = '#/library/albums'; });
      await until(async () => (await page.locator('.cm-libpage .cm-chip[aria-pressed="true"]').textContent()) === '专辑', 'albums');
      await page.locator('.cm-libpage .ui-mcard').first().click({ button: 'right' });
      await until(async () => (await page.getByRole('menuitem').allTextContents()).map(s => s.trim()).join() === '播放,随机播放,加入播放队列,下一首播放,加入歌单,查看艺人', 'an album\'s menu');
      await page.keyboard.press('Escape');
    });
    await check('both parts of the queue can be cleared; what was queued by hand comes back with Undo (Q2, W6)', async () => {
      await app(id => __app.playContext('album', id), album.id);
      const ids = await app(() => __app.lib.trackList.slice(20, 22).map(t => t.id));
      await app(ids => __app.adapter.queueAdd(ids), ids);
      await app(() => __app.panel.show('queue'));
      const left = section => app(s => __app.queue.filter(q => q.section === s).length, section);
      await until(async () => (await left('queue')) === 2 && (await left('context')) > 0, 'both parts there');
      await page.locator('.cm-panel-queue .ui-queue-bar').getByRole('button', { name: /接下来：/ }).click();
      await until(async () => (await left('context')) === 0 && (await left('queue')) === 2, 'the rest of the list cleared');
      await page.locator('.cm-panel-queue .ui-queue-bar').getByRole('button').click();
      await until(async () => (await left('queue')) === 0, 'the queued songs cleared');
      await page.locator('.ui-toast').filter({ hasText: '已清除' }).getByRole('button', { name: '撤销' }).click();
      await until(async () => (await left('queue')) === 2, 'and back');
      await app(() => __app.adapter.queueClear('queue')); await app(() => __app.adapter.pause());
    });
    await check('the light theme that follows the system reads as well as the chosen one (D3)', async () => {
      await page.emulateMedia({ colorScheme: 'light' });
      const theme = await app(() => { const was = __app.root.dataset.theme ?? ''; delete __app.root.dataset.theme; return was; });
      for (const hash of [`#/album/${album.id}`, `#/artist/${await app(id => __app.lib.albums.get(id).artistId, album.id)}`]) {
        await app(h => { location.hash = h; }, hash); await sleep(900);
        for (const top of [0, 400]) {
          await app(top => { __app.ws.main.scrollTop = top; }, top); await sleep(400);
          const v = await axe(); assert(!v.length, `${hash} at ${top}: ${v.join(' | ')}`);
        }
      }
      assert(await page.evaluate(() => getComputedStyle(document.body).backgroundColor) === 'rgb(218, 212, 202)', 'the page behind it is dark');
      await app(theme => { if (theme) __app.root.dataset.theme = theme; }, theme);
      await page.emulateMedia({ colorScheme: null });
    });
    await check('a theme that was chosen is everywhere, whatever the system\'s; Now playing on a phone is dark in both (V2)', async () => {
      const theme = await app(() => __app.root.dataset.theme ?? '');
      await app(id => __app.playContext('album', id), album.id); await until(() => app(() => !!__app.currentTrack()), 'a song is on'); await app(() => __app.adapter.pause());
      const bright = await app(() => { const c = document.createElement('canvas').getContext('2d', { willReadFrequently: true }); window.__bright = color => { c.clearRect(0, 0, 1, 1); c.fillStyle = color; c.fillRect(0, 0, 1, 1); const [r, g, b] = c.getImageData(0, 0, 1, 1).data; return (r + g + b) / 3; }; return true; });
      assert(bright, 'no canvas');
      const title = () => app(() => window.__bright(getComputedStyle(document.querySelector('.cm-now h1, .cm-now-title')).color));
      for (const [chosen, system] of [['light', 'dark'], ['dark', 'light']]) {
        await page.emulateMedia({ colorScheme: system }); await app(t => { __app.root.dataset.theme = t; location.hash = '#/now'; }, chosen); await sleep(900);
        const v = await axe(); assert(!v.length, `Now playing, ${chosen} on a ${system} system: ${v.join(' | ')}`);
        const wide = await title(), behind = await app(() => window.__bright(getComputedStyle(document.querySelector('.cm-now')).getPropertyValue('--cx-panel')));
        assert(chosen === 'light' ? wide < 90 && behind > 200 : wide > 200 && behind < 60, `${chosen} on a ${system} system: a title of the brightness ${wide} on ${behind}`);
        await page.setViewportSize({ width: 390, height: 844 }); await sleep(900);
        const phone = await title(), tint = await app(() => { const s = getComputedStyle(document.querySelector('.cm-now')); return [s.getPropertyValue('--cm-tint'), s.getPropertyValue('--cm-dark-tint')].map(window.__bright); });
        assert(phone > 200 && Math.abs(tint[0] - tint[1]) < 1, `on a phone, ${chosen} chosen: the title's brightness ${phone}, the page's ${tint[0]} for ${tint[1]}`);
        await page.setViewportSize({ width: 1440, height: 900 }); await sleep(300);
        await app(() => { location.hash = '#/'; }); await sleep(300);
      }
      await app(theme => { if (theme) __app.root.dataset.theme = theme; else delete __app.root.dataset.theme; }, theme);
      await page.emulateMedia({ colorScheme: null });
    });
    await check('lyrics that cannot be fetched are not "no lyrics" (L4)', async () => {
      const cut = r => r.abort();
      await page.route(/getLyrics/, cut);
      const failed = await app(id => __app.adapter.lyrics(id).then(() => false, () => true), await app(() => __app.lib.trackList[0].id));
      await page.unroute(/getLyrics/, cut);
      assert(failed, 'the song was said to have none');
      await app(() => __app.adapter.goOnline()); await until(async () => (await page.locator('.cm-conn').getAttribute('data-state')) === 'online', 'online again');
    });
    await check('the window\'s width: a column of covers under 860, the panel beside the page from 1100 and over it below; nothing of it kept (N1, N4)', async () => {
      const sides = () => page.evaluate(() => { const s = document.querySelector('.ui-ws-start'), e = document.querySelector('.ui-ws-end'); return { lib: s.hidden ? 0 : Math.round(s.getBoundingClientRect().width), panel: e.hidden ? '' : e.hasAttribute('data-floating') ? 'over' : 'beside' }; });
      const kept = await app(() => __app.prefs.startWidth);
      if (!(await app(() => __app.ws.layout.end.open))) await app(() => __app.panel.show('now'));
      for (const [w, lib, panel] of [[1440, kept, 'beside'], [1100, kept, 'beside'], [1000, kept, ''], [860, kept, ''], [840, 72, ''], [780, 72, ''], [620, 72, ''], [1440, kept, 'beside']]) {
        await page.setViewportSize({ width: w, height: 900 });
        await until(async () => { const s = await sides(); return Math.abs(s.lib - lib) <= 1 && s.panel === panel; }, `${w}: ${JSON.stringify(await sides())}`);
        if (!panel) { // the button still opens it, over the page
          await app(() => __app.panel.show('queue'));
          await until(async () => (await sides()).panel === 'over', `${w}: opens over the page`);
          await app(() => __app.ws.close('end'));
        }
      }
      assert((await app(() => __app.prefs.startWidth)) === kept, 'the narrow width was kept');
      assert(await app(() => __app.prefs.endOpen), 'closing it in a narrow window was kept');
      // closed in a wide window: the first press in a narrow one opens it, and it is closed in the wide one again
      await app(() => __app.ws.close('end'));
      await page.setViewportSize({ width: 1000, height: 900 });
      await page.locator('.cm-bar').getByRole('button', { name: '播放队列' }).click();
      await until(async () => (await sides()).panel === 'over', 'the first press opens it');
      await page.setViewportSize({ width: 1440, height: 900 });
      await until(async () => { const s = await sides(); return s.panel === '' && Math.abs(s.lib - kept) <= 1; }, `closed again: ${JSON.stringify(await sides())}`);
      await app(() => __app.panel.show('now'));
    });
    if (!cat.othersPlaylist) skip('another user\'s playlist plays but cannot be changed', 'no other user\'s public playlist on this server, and no second test user (users.other)');
    else await check('another user\'s playlist plays but cannot be changed', async () => {
      const p = await app(id => __app.playlists.find(x => x.id === id), cat.othersPlaylist.id); // the demo's 朋友的歌单, friend's
      assert(p.name === cat.othersPlaylist.name && p.kind === 'auto' && p.owner === cat.othersPlaylist.owner, `${p.name} ${p.kind} ${p.owner}`);
      const msg = await app(id => __app.adapter.playlistAdd(id, [__app.lib.trackList[0].id]).then(() => '', e => e.message), p.id);
      assert(msg.includes('只能播放'), msg);
    });
    if (!(await app(() => !!__app.adapter.canEditSmart?.()))) skip('a smart playlist: made, tried out, changed and deleted', 'this server has no sonusSmartPlaylists');
    else await check('a smart playlist: made, tried out, changed and deleted', async () => {
      const genre = await app(() => { const n = {}; for (const t of __app.lib.trackList) if (t.genre && t.genre !== '—') n[t.genre] = (n[t.genre] ?? 0) + 1; return Object.entries(n).sort((a, b) => b[1] - a[1])[0]?.[0]; });
      const row = n => page.locator('.cm-smart-rules > .cm-smart-rule').nth(n), said = () => page.locator('.cm-smart .cm-set-status[role="status"]').last().textContent();
      const choose = async (at, name) => { await at.locator('[role="combobox"], select').first().click(); await page.getByRole('option', { name, exact: true }).click(); };
      const picked = async () => { await until(async () => /选出 \d+ 首|没有歌/.test(await said()), 'worked out'); return Number(/选出 (\d+) 首/.exec(await said())?.[1] ?? 0); };
      const name = `smart ${engine} ${Date.now()}`;
      // from the sidebar's + menu
      await page.locator('.cm-lib-head').getByRole('button', { name: '创建歌单' }).click();
      await page.getByRole('menuitem', { name: '新建智能歌单…' }).click();
      await page.locator('.cm-smart .cm-smart-rule').waitFor();
      assert((await said()).includes('条件填完整后'), 'nothing is asked before the condition is filled in');
      // saving without a name or a value says what is missing, at the field
      await page.getByRole('button', { name: '保存', exact: true }).click();
      await until(async () => (await page.locator('.cm-smart').getByText('给歌单起个名字。').count()) === 1, 'the name is asked for');
      await page.getByRole('textbox', { name: '名称' }).fill(name);
      await page.getByRole('button', { name: '保存', exact: true }).click();
      await until(() => page.evaluate(() => document.activeElement?.closest('.cm-smart-value') !== null), 'the focus is on the empty value');
      await row(0).getByLabel('值', { exact: true }).fill(genre);
      // what is refused stays as it was typed
      await page.getByRole('textbox', { name: '名称' }).fill('');
      await page.getByRole('button', { name: '保存', exact: true }).click();
      await until(async () => (await page.locator('.cm-smart').getByText('给歌单起个名字。').count()) === 1, 'the name is asked for again');
      const typed = await row(0).getByLabel('值', { exact: true }).inputValue(); assert(typed === genre, `the condition says "${typed}", not what was typed`);
      await page.getByRole('textbox', { name: '名称' }).fill(name);
      const all = await picked(); assert(all > 0, await said());
      assert(await page.locator('.cm-smart-songs .ui-tr').count() > 0, 'the songs are shown');
      // a second condition; then either of them
      await page.locator('.cm-smart-more').first().getByRole('button', { name: '添加条件', exact: true }).click();
      await choose(row(1).locator('.cm-smart-field'), '时长');
      await choose(row(1).locator('.cm-smart-op'), '小于');
      await row(1).getByLabel('值', { exact: true }).fill('0');
      await until(async () => (await said()).includes('没有歌'), 'both together: none');
      // two values, and the arrow keys: the fields show what is asked
      await choose(row(1).locator('.cm-smart-field'), '年份');
      await choose(row(1).locator('.cm-smart-op'), '在范围内');
      const [least, most] = ['从', '到'].map(l => row(1).getByRole('spinbutton', { name: l }));
      await least.fill('1900'); await most.fill('2100'); await page.keyboard.press('ArrowUp'); await page.keyboard.press('ArrowUp');
      assert(await least.inputValue() === '1900' && await most.inputValue() === '2102', `${await least.inputValue()} – ${await most.inputValue()}`);
      await until(async () => await picked() > 0, 'songs of those years');
      await choose(row(1).locator('.cm-smart-field'), '添加时间'); await row(1).getByRole('spinbutton').focus();
      for (let i = 0; i < 3; i++) await page.keyboard.press('ArrowUp');
      assert(await row(1).getByRole('spinbutton').inputValue() === '33', await row(1).getByRole('spinbutton').inputValue());
      await row(1).getByRole('spinbutton').fill('-5');
      await page.getByRole('button', { name: '保存', exact: true }).click();
      await until(async () => (await row(1).textContent()).includes('要在 0 到 36500 之间'), 'a number that is too small says so');
      await row(1).getByRole('spinbutton').fill('19x9');
      await page.getByRole('button', { name: '保存', exact: true }).click(); await sleep(200);
      assert(await app(() => __app.route.name) === 'smart' && await row(1).getByRole('spinbutton').inputValue() === '19x9', 'what is no number is not saved as part of it');
      await choose(row(1).locator('.cm-smart-field'), '时长'); await choose(row(1).locator('.cm-smart-op'), '小于');
      await row(1).getByLabel('值', { exact: true }).fill('0');
      await until(async () => (await said()).includes('没有歌'), 'none again');
      await page.getByRole('radio', { name: '任意一个' }).click();
      await until(async () => await picked() === all, 'either of them: as many as before');
      await snap(page, 'smart-editor');
      const v = await axe(); assert(!v.length, v.join(' | '));
      await page.getByRole('button', { name: '保存', exact: true }).click();
      await until(() => app(n => __app.route.name === 'playlist' && __app.playlist(__app.route.id)?.name === n, name), 'its page opens');
      const id = await app(() => __app.route.id), entries = async () => (await api('getPlaylist', { id })).playlist.entry ?? [];
      assert((await entries()).length === all, 'the server has the songs');
      await until(async () => (await page.locator('.cm-query-words').textContent()).includes(genre), 'its rules in words');
      assert((await page.locator('.cm-hero-kind').textContent()) === '智能歌单', 'a smart playlist');
      const refused = await app(id => __app.adapter.playlistAdd(id, [__app.lib.trackList[0].id]).then(() => '', e => e.message), id);
      assert(refused.includes('由规则决定'), refused);
      // changed: left without saving, it is still there; then three songs at most
      await page.getByRole('button', { name: '修改规则' }).click();
      await until(async () => (await page.locator('.cm-smart-rules > .cm-smart-rule').count()) === 2, 'both conditions are back');
      await row(1).getByRole('button', { name: '删除这个条件' }).click();
      await page.goBack(); await page.locator('.cm-query-words').waitFor(); await page.goForward();
      await page.getByText('上次没保存的内容还在。').waitFor();
      assert(await page.locator('.cm-smart-rules > .cm-smart-rule').count() === 1, 'the change is still there');
      // renamed elsewhere meanwhile: the change goes on from there
      await api('updatePlaylist', { playlistId: id, name: `${name} again` });
      await page.goBack(); await page.locator('.cm-query-words').waitFor(); await page.goForward();
      await until(async () => await page.getByRole('textbox', { name: '名称' }).inputValue() === `${name} again`, 'the name of now');
      assert(await page.locator('.cm-smart-rules > .cm-smart-rule').count() === 1, 'and the change');
      assert(await page.getByText('但这个歌单后来又改过').count() === 0, 'its rules were not changed elsewhere');
      await page.locator('.cm-smart-order').getByLabel('数量').click(); await page.getByRole('option', { name: '最多几首' }).click();
      await page.getByLabel('取多少').fill('3');
      await until(async () => await picked() === Math.min(3, all), 'three at most');
      await page.getByRole('button', { name: '保存', exact: true }).click();
      await until(async () => (await entries()).length === Math.min(3, all), 'saved');
      await until(() => app(n => __app.route.name === 'playlist' && __app.playlist(__app.route.id)?.trackIds.length === n, Math.min(3, all)), 'and shown');
      await app(id => __app.adapter.playlistRename(id, 'smart renamed'), id);
      assert((await api('getPlaylists')).playlists.playlist.some(x => x.id === id && x.name === 'smart renamed'), 'renamed');
      await app(id => __app.adapter.playlistDelete(id), id);
      assert(!(await api('getPlaylists')).playlists.playlist.some(x => x.id === id), 'deleted');
      await page.goto(`${site}/?theme=dark#/`); await page.waitForFunction(() => window.__ready === true);
    });
    await check('a playlist made on another device appears after a refresh', async () => {
      const made = (await api('createPlaylist', { name: `other device ${engine}`, songId: cat.songIds.slice(0, 2) })).playlist;
      await app(() => __app.adapter.refresh());
      await until(() => page.locator('.cm-lib .ui-mcard-title', { hasText: `other device ${engine}` }).count(), 'sidebar shows it');
      await api('deletePlaylist', { id: made.id });
    });
    await check('losing the server shows offline; reconnecting brings it back', async () => {
      await setOffline(true);
      await app(() => __app.adapter.refresh());
      await until(async () => (await page.locator('.cm-conn').getAttribute('data-state')) === 'offline', 'badge offline');
      await setOffline(false);
      await page.locator('.cm-conn').click();
      await until(async () => (await page.locator('.cm-conn').getAttribute('data-state')) === 'online', 'badge online');
    });
    await check('the server goes away in the middle of a song: it stays there, is not skipped, and is tried again (T9)', async () => {
      const id = await app(id => { __app.playContext('album', id); return __app.lib.albums.get(id).trackIds[0]; }, album.id);
      await until(async () => { const a = await audio(); return !a.paused && a.time > 0.3 && a.time < 5 && a.src.includes(`id=${id}`); }, 'playing its beginning', 8000);
      await setOffline(true);
      const to = await app(() => { const a = __app.adapter.mediaElement(); a.currentTime = a.duration - 5; return a.currentTime; }); // where nothing is loaded yet
      await until(() => app(() => __app.player.state === 'error' && /连不上服务器/.test(__app.player.error)), 'said that the server is gone', 20000);
      assert((await app(() => __app.player.trackId)) === id, 'the song was skipped');
      await setOffline(false);
      await until(() => page.locator('.cm-bar .ui-pb-play').count(), 'the bar');
      await page.locator('.cm-bar .ui-pb-play').click();
      await until(async () => { const a = await audio(); return !a.paused && a.src.includes(`id=${id}`) && Math.abs(a.time - to) < 5; }, 'the same song from there', 15000);
      await app(() => __app.adapter.pause());
      for (let i = errors.length; i--;) if (/WebSocket connection to/.test(errors[i])) errors.splice(i, 1); // (it tried to be back all the while)
    });
    await check('eight rapid song changes end on the last one everywhere', async () => {
      const last = await app(async missing => { const ids = __app.lib.trackList.filter(t => !t.unavailable && t.id !== missing).map(t => t.id), from = Math.max(0, Math.min(100, ids.length - 8)); for (let i = 0; i < 8; i++) { __app.playContext('library', 'all', { trackId: ids[from + i] }); await new Promise(r => setTimeout(r, 70)); } return ids[from + 7]; }, demo ? null : cat.missing);
      await until(async () => (await app(() => __app.player.trackId)) === last && (await barTitle()) === (await app(id => __app.track(id).title, last)), 'ended on the last', 6000);
      await until(async () => (await audio()).src.includes(`id=${last}`), 'audio on the last');
      await app(() => __app.adapter.pause());
    });

    // ---------------------------------------------------------------- the library pages, the keyboard, the system's media controls
    await check('the library pages list playlists, albums, artists and songs; a song there plays within the library', async () => {
      for (const [kind, name, n] of [['playlists', '歌单', await app(() => __app.playlists.length)], ['albums', '专辑', await app(() => __app.lib.albumList.length)], ['artists', '艺人', await app(() => __app.lib.artistList.length)]]) {
        await app(k => { location.hash = `#/library/${k}`; }, kind);
        await until(async () => (await page.locator('.cm-libpage .ui-mcard').count()) > 0 && (await page.locator('.cm-libpage .cm-chip[aria-pressed="true"]').allTextContents()).join() === name, `${kind} listed`); // the page of this kind, not the one before it
        assert((await page.locator('.cm-libpage .ui-mcard').count()) <= n, `${kind}: more cards than the library has`);
      }
      await app(() => { location.hash = '#/library/songs'; });
      // the first song of the library the server can stream
      const at = await app(missing => __app.playlist('library').trackIds.findIndex(id => !__app.track(id).unavailable && id !== missing), cat.missing ?? '');
      await page.locator('.cm-libpage .ui-tracklist .ui-tr:not(.ui-tr-head)').nth(at).dblclick();
      await until(() => app(i => __app.player.context?.kind === 'playlist' && __app.player.context?.id === 'library' && __app.player.trackId === __app.playlist('library').trackIds[i], at), 'plays that song, in the library');
      await until(async () => !(await audio()).paused, 'audio playing');
    });
    await check('the system media controls show the song and its state; Space pauses and resumes', async () => {
      const ms = () => app(() => ({ title: navigator.mediaSession?.metadata?.title, state: navigator.mediaSession?.playbackState, want: __app.currentTrack().title, has: 'mediaSession' in navigator }));
      const m = await ms();
      if (!m.has) { console.log('    this engine has no Media Session API'); return; }
      await until(async () => { const x = await ms(); return x.title === x.want && x.state === 'playing'; }, 'media session shows the playing song');
      await app(() => document.activeElement?.blur?.());
      await page.keyboard.press('Space');
      await until(async () => (await audio()).paused && (await ms()).state === 'paused', 'Space pauses');
      await page.keyboard.press('Space');
      await until(async () => !(await audio()).paused, 'Space resumes');
      await app(() => __app.adapter.pause());
    });
    await check('Space presses the button the keyboard went to, and plays or pauses after a click on one (I1)', async () => {
      const shuffle = page.locator('.ui-pb-transport > .ui-media-toggle').first(), on = () => app(() => __app.player.order === 'shuffle-tracks');
      await playing();
      await page.keyboard.press('Tab'); await shuffle.focus();
      await page.keyboard.press('Space');
      await until(on, 'the button was pressed');
      assert(!(await audio()).paused, 'and the music paused as well');
      await app(() => document.activeElement?.blur?.());
      await shuffle.click();
      await until(async () => !(await on()), 'off by the pointer');
      await page.keyboard.press('Space');
      await until(async () => (await audio()).paused, 'Space pauses');
      assert(!(await on()), 'Space pressed the button that was clicked before');
    });
    await check('with a finger one tap plays a song (P1)', async () => {
      const state = await context.storageState();
      for (const o of state.origins) o.localStorage = o.localStorage.filter(x => x.name !== 'sonus.connect.device'); // a device of its own
      const ctx3 = await browser.newContext({ viewport: { width: 390, height: 844 }, hasTouch: true, storageState: state }), pt = await ctx3.newPage();
      watch(pt);
      await pt.goto(`${site}/?theme=dark#/album/${album.id}`);
      await pt.waitForFunction(() => window.__ready === true, null, { timeout: 30000 });
      const want = await app(id => __app.lib.albums.get(id).trackIds[2], album.id, pt);
      await app(() => __app.adapter.queueClear('queue').then(() => __app.onTrackMenu({ id: 'queue' }, [__app.lib.trackList[0].id])), undefined, pt);
      await pt.locator('.ui-toast').first().waitFor(); // with something said on the screen
      await pt.locator('.cm-view .ui-tracklist .ui-tr:not(.ui-tr-head)').nth(2).tap();
      await until(() => app(id => __app.player.trackId === id && __app.player.state === 'playing', want, pt), 'the song plays', 8000);
      await app(() => __app.adapter.queueClear('queue'), undefined, pt);
      await app(() => __app.adapter.pause(), undefined, pt);
      await ctx3.close();
    });

    // ---------------------------------------------------------------- a phone: tabs and a mini player in place of the bar
    await check('at phone width tabs and a mini player replace the bar; the mini player opens Now playing, which controls playback', async () => {
      const pp = await context.newPage();
      watch(pp);
      await pp.setViewportSize({ width: 390, height: 844 });
      await pp.goto(`${site}/?theme=dark#/`);
      await pp.waitForFunction(() => window.__ready === true, null, { timeout: 30000 });
      assert(await pp.locator('.cm-tabs').isVisible() && !(await pp.locator('.cm-bar').isVisible()), 'the tabs show and the playback bar does not');
      await app(al => __app.playContext('album', al), album.id, pp);
      await until(async () => !(await audio(pp)).paused, 'playing', 8000);
      const first = await app(() => __app.player.trackId, undefined, pp);
      assert((await pp.locator('.cm-mini-title').first().textContent()) === (await app(() => __app.currentTrack().title, undefined, pp)), 'the mini player names the song');
      await pp.locator('.cm-mini-play').click();
      await until(async () => (await audio(pp)).paused, 'paused from the mini player');
      await pp.locator('.cm-mini-open').click();
      const sheet = pp.getByRole('dialog', { name: '正在播放' });
      await sheet.waitFor();
      assert(await app(() => __app.ws.root.inert && __app.page.name === 'home' && location.hash === '#/now', undefined, pp), 'Home is still there, and out of reach');
      assert((await pp.locator('.cm-now-title').textContent()) === (await app(() => __app.currentTrack().title, undefined, pp)), 'Now playing names the song');
      await pp.locator('.cm-now-play').click();
      await until(async () => !(await audio(pp)).paused, 'playing from Now playing');
      await pp.getByRole('button', { name: '下一首', exact: true }).click();
      await until(() => app(id => __app.player.trackId !== id, first, pp), 'next song');
      await pp.locator('.cm-now-toggle').first().click();
      await until(() => app(() => __app.player.order === 'shuffle-tracks', undefined, pp), 'shuffle from Now playing');
      await app(() => __app.adapter.setOrder('default'), undefined, pp);
      await pp.locator('.cm-now-like').click();
      await until(() => app(() => __app.currentTrack().liked === true, undefined, pp), 'liked from Now playing');
      await pp.locator('.cm-now-like').click();
      await until(() => app(() => __app.currentTrack().liked === false, undefined, pp), 'unliked');
      await snap(pp, 'phone-now-playing');
      // the lyrics and the queue come in the cover's place, the devices from below
      await sheet.getByRole('button', { name: '歌词', exact: true }).click();
      assert(await pp.locator('.cm-now-lyrics').isVisible() && !(await pp.locator('.cm-now-cover').isVisible()), 'the lyrics in the cover\'s place');
      await sheet.getByRole('button', { name: '播放队列', exact: true }).click();
      await until(() => sheet.locator('.cm-now-queue .ui-tr').count(), 'the queue opens');
      await snap(pp, 'phone-queue');
      const queued = () => app(() => __app.queue.map(q => q.trackId), undefined, pp), before = await queued();
      await sheet.locator('.cm-unqueue').first().click();
      await until(async () => (await queued()).length === before.length - 1 && (await queued())[0] === before[1], 'a song is taken out');
      await sheet.getByRole('button', { name: /^清除 · 接下来：/ }).click();
      await until(async () => !(await queued()).length, 'the rest is cleared');
      await sheet.getByRole('button', { name: '播放队列', exact: true }).click();
      assert(await pp.locator('.cm-now-cover').isVisible(), 'pressed again, the cover is back');
      if (await sheet.locator('.cm-now-devices .ui-device-button').count()) {
        await sheet.locator('.cm-now-devices .ui-device-button').click();
        await until(() => pp.locator('.ui-sheet[data-side="bottom"] .cm-dev-now').isVisible(), 'the devices');
        await settle(pp); const v = await axe(pp); assert(!v.length, `the devices: ${v.join(' | ')}`);
        await pp.keyboard.press('Escape');
        await until(() => pp.locator('.ui-sheet').isHidden(), 'Escape closes the devices');
        assert(await app(() => __app.sheet.isOpen, undefined, pp), 'and not the player with them');
      }
      await sheet.getByRole('button', { name: '收起' }).click();
      await until(async () => !(await sheet.count()) && (await pp.evaluate(() => location.hash)) === '#/', 'the player closes');
      await pp.locator('.cm-tabs').getByRole('link', { name: '音乐库' }).click();
      await until(async () => (await pp.evaluate(() => location.hash)).startsWith('#/library') && (await pp.locator('.cm-tab[aria-current]').textContent()) === '音乐库', 'the Library tab');
      await pp.locator('.cm-tabs').getByRole('link', { name: '搜索' }).click();
      await until(async () => (await pp.evaluate(() => location.hash)) === '#/search/', 'the Search tab');
      await app(() => __app.adapter.pause(), undefined, pp);
      await pp.close();
    });

    /** A phone of its own: a finger, and a device of its own. */
    const phoneAt = async hash => {
      const state = await context.storageState();
      for (const o of state.origins) o.localStorage = o.localStorage.filter(x => x.name !== 'sonus.connect.device');
      const cx = await browser.newContext({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true, storageState: state }), p = await cx.newPage();
      watch(p);
      await p.goto(`${site}/?theme=dark${hash}`);
      await p.waitForFunction(() => window.__ready === true, null, { timeout: 30000 });
      return { p, hash: () => p.evaluate(() => location.hash), close: () => cx.close() };
    };
    await check('a phone has no top bar: the settings at the top of Home, an arrow on every page of a tab, the search and the library on their pages (N8)', async () => {
      const { p, hash, close } = await phoneAt(`#/album/${album.id}`), back = p.locator('.cm-back').getByRole('button', { name: '后退' });
      assert(!(await p.locator('.ui-ws-top').isVisible()), 'there is a top bar');
      await back.tap(); // opened at this page: to the tab's first page
      await until(async () => (await hash()) === '#/library' && !(await back.isVisible()), 'the arrow leads to the library, which has none');
      await p.locator('.cm-tabs').getByRole('link', { name: '首页' }).tap();
      const box = await p.locator('.cm-home-head').getByRole('link', { name: '设置' }).boundingBox();
      assert(box.width >= 44 && box.height >= 44, `the settings' target is ${box.width} × ${box.height}`);
      await p.locator('.cm-home-head').getByRole('link', { name: '设置' }).tap();
      await until(async () => (await hash()) === '#/settings' && back.isVisible(), 'the settings, with an arrow');
      await back.tap();
      await until(async () => (await hash()) === '#/', 'back');
      await p.locator('.cm-tabs').getByRole('link', { name: '搜索' }).tap();
      await until(() => p.locator('.cm-genres > *').count(), 'the genres');
      assert(await p.evaluate(() => getComputedStyle(document.querySelector('.cm-genres')).gridTemplateColumns.split(' ').length) === 2, 'the genres are not in two columns');
      await p.locator('.cm-search-box input').fill(cat?.search.term ?? '夜');
      await until(async () => (await hash()).startsWith('#/search/%') && p.locator('.cm-best-card').isVisible(), 'the results under the field');
      await p.locator('.cm-tabs').getByRole('link', { name: '音乐库' }).tap();
      const rows = p.locator('.cm-lib-phone .cm-lib-list .ui-mcard[data-layout="row"]');
      await until(() => rows.count(), 'the library is a list of rows');
      const { height } = await rows.first().boundingBox();
      assert(height === 60, `a row is ${height} high`);
      const names = await rows.locator('.ui-mcard-title').allTextContents();
      assert(['全部歌曲', '我喜欢的音乐'].every(n => names.slice(0, 2).includes(n)), `first are ${names.slice(0, 2)}`);
      await p.locator('.cm-lib-phone .cm-lib-find input').fill(album.title);
      await until(async () => (await rows.locator('.ui-mcard-title').allTextContents()).every(n => n.toLowerCase().includes(album.title.toLowerCase())), 'the field narrows the list');
      await rows.first().tap();
      await until(async () => (await hash()) === `#/album/${album.id}` && (await p.locator('.cm-tab[aria-current]').textContent()) === '音乐库', 'a row opens its page, in the same tab');
      assert(await p.locator('.cm-view .ui-tracklist [data-col="duration"]').first().isHidden() && await p.locator('.cm-view .cm-hero-art').evaluate(e => e.offsetWidth) === 220, 'the page is not a phone\'s');
      await close();
    });
    await check('a phone\'s player is a sheet over the page: it closes with the button, back and Escape, and leaves the page as it was', async () => {
      const { p, hash, close } = await phoneAt('#/now'), sheet = p.getByRole('dialog', { name: '正在播放' });
      const isOpen = () => p.evaluate(() => __app.sheet.isOpen), page = () => p.evaluate(() => __app.page.hash);
      assert(await isOpen() && (await page()) === '#/', 'opened at #/now it is over Home');
      await sheet.getByRole('button', { name: '收起' }).click();
      await until(async () => !(await sheet.count()) && (await hash()) === '#/', 'closed, Home is there');
      await app(id => __app.playContext('album', id), album.id, p);
      await p.locator('.cm-mini-open').waitFor();
      await app(() => __app.adapter.pause(), undefined, p);
      await p.evaluate(() => { location.hash = '#/playlist/library'; }); await sleep(600);
      await p.evaluate(() => { __app.ws.main.scrollTop = 900; window.__view = document.querySelector('.cm-view'); });
      const entries = () => p.evaluate(() => history.length), was = await entries();
      for (const [how, act] of [['the button', () => sheet.getByRole('button', { name: '收起' }).click()], ['back', () => p.goBack()], ['Escape', () => p.keyboard.press('Escape')]]) {
        await p.locator('.cm-mini-open').click();
        await until(async () => (await hash()) === '#/now' && await isOpen(), 'open');
        assert(await p.evaluate(() => __app.ws.root.inert && document.activeElement?.closest('[role="dialog"]') !== null), 'the page under it is in reach, or the focus is not in the player');
        await act();
        await until(async () => !(await sheet.count()) && (await hash()) === '#/playlist/library', `closed with ${how}`);
        assert(await p.evaluate(() => !__app.ws.root.inert && document.querySelector('.cm-view') === window.__view && Math.abs(__app.ws.main.scrollTop - 900) < 2 && document.activeElement?.className === 'cm-mini-open'), `after ${how} the page is another, or elsewhere, or the focus is lost`);
      }
      assert((await entries()) === was + 1, 'the history grows with each opening');
      // from the player to a page: that takes the player's place, and back leads to the page before it
      await p.locator('.cm-mini-open').click(); await until(isOpen, 'open');
      await sheet.locator('.cm-now-title').click();
      await until(async () => (await hash()) === `#/album/${album.id}` && !(await sheet.count()) && (await page()) === `#/album/${album.id}`, 'the album in the player\'s place');
      await p.goBack();
      await until(async () => (await hash()) === '#/playlist/library' && (await page()) === '#/playlist/library', 'back');
      // wider, it is a page again
      await p.locator('.cm-mini-open').click(); await until(isOpen, 'open');
      await p.setViewportSize({ width: 900, height: 800 });
      await until(async () => !(await sheet.count()) && await p.locator('.cm-view.cm-now .cm-now-stage').isVisible(), 'a page of its own in a wide window');
      await p.setViewportSize({ width: 390, height: 844 });
      await until(async () => await isOpen() && (await page()) === '#/playlist/library', 'and the sheet again');
      const kept = why => until(() => p.evaluate(() => Math.abs(__app.ws.main.scrollTop - 900) < 2), `the page under it is where it was ${why}`);
      await kept('after that');
      await p.reload(); await p.waitForFunction(() => window.__ready === true, null, { timeout: 30000 });
      assert(await isOpen() && (await page()) === '#/playlist/library', 'reloaded, it is over another page');
      await kept('after a reload');
      await close();
    });
    await check('over a phone\'s player: back closes the devices first, and the search key goes to the search under it, its words kept', async () => {
      const { p, hash, close } = await phoneAt('#/search/a'), sheet = p.getByRole('dialog', { name: '正在播放' }), devices = p.locator('.cm-sheet');
      const isOpen = () => p.evaluate(() => __app.sheet.isOpen);
      await app(id => __app.playContext('album', id), album.id, p);
      await p.locator('.cm-mini-open').waitFor(); await app(() => __app.adapter.pause(), undefined, p);
      await p.locator('.cm-mini-open').tap(); await until(isOpen, 'open');
      const button = sheet.getByRole('button', { name: '连接到设备' });
      for (const [how, act] of [['back', () => p.goBack()], ['its button', () => devices.getByRole('button', { name: '关闭' }).tap()]]) {
        await button.tap(); await until(() => devices.isVisible(), 'the devices');
        await act();
        await until(async () => !(await devices.isVisible()) && !(await p.evaluate(() => history.state.sheet)), `closed with ${how}`);
        assert(await isOpen() && (await hash()) === '#/now' && await button.evaluate(e => e === document.activeElement), `after ${how} the player is closed, or the focus is elsewhere`);
      }
      await p.keyboard.press('Control+k');
      await until(async () => !(await isOpen()) && (await hash()) === '#/search/a', 'the search page');
      assert(await p.evaluate(() => { const e = document.activeElement; return !!e.closest('.cm-search-box') && e.value === 'a' && !__app.toSearch; }), 'the field has no focus, or lost its words');
      await close();
    });
    if (engine === 'webkit') skip('fingers on a phone\'s player', 'touches are sent through Chromium\'s debugger');
    else await check('fingers on a phone\'s player: it is drawn up and down, a swipe changes the song, a long press opens a menu (I3)', async () => {
      const { p, hash, close } = await phoneAt('#/library'), cdp = await p.context().newCDPSession(p);
      const touch = (type, ...at) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: at.length ? [{ x: at[0], y: at[1] }] : [] });
      /** Slowly there, and held a moment: no flick. */
      const drag = async (from, to, release = true) => { await touch('touchStart', ...from); for (let i = 1; i <= 8; i++) { await touch('touchMove', from[0] + (to[0] - from[0]) * i / 8, from[1] + (to[1] - from[1]) * i / 8); await sleep(16); } await sleep(150); if (release) await touch('touchEnd'); };
      const isOpen = () => p.evaluate(() => __app.sheet.isOpen), song = () => p.evaluate(() => __app.player.trackId), top = () => p.evaluate(() => { const e = document.querySelector('.cm-player'); return e.hidden ? null : Math.round(e.getBoundingClientRect().top); });
      const still = want => until(async () => (await top()) === want, `the player rests at ${want}`);
      await app(id => __app.playContext('album', id), album.id, p);
      await p.locator('.cm-mini-open').waitFor();
      const [a, b, c] = await app(id => __app.lib.albums.get(id).trackIds, album.id, p), mini = await p.locator('.cm-mini-open').boundingBox(), at = [mini.x + 120, mini.y + 30];
      await drag(at, [at[0], at[1] - 60]);
      await still(null); assert(!(await isOpen()) && (await hash()) === '#/library', 'a little up, and it stays closed');
      await drag(at, [at[0], at[1] - 400], false);
      const drawn = await top(); assert(drawn > 200 && drawn < 420, `it does not follow the finger: ${drawn}`);
      await touch('touchEnd');
      await until(async () => (await hash()) === '#/now' && await isOpen(), 'drawn up, it opens'); await still(0);
      await drag([200, 250], [200, 330]); await still(0); assert(await isOpen(), 'a little down, and it stays open');
      await drag([200, 250], [200, 700]);
      await until(async () => (await hash()) === '#/library' && !(await isOpen()), 'drawn down, it closes'); await still(null);
      await drag([at[0] + 100, at[1]], [at[0] - 80, at[1]]);
      await until(async () => (await song()) === b, 'the mini player to the left: the next song');
      await p.locator('.cm-mini-open').tap(); await until(isOpen, 'open'); await still(0);
      await drag([300, 300], [120, 300]);
      await until(async () => (await song()) === c, 'the cover to the left: the next song');
      await app(() => __app.adapter.seek(8), undefined, p); await until(() => app(() => __app.player.position > 5, undefined, p), 'some seconds in');
      await until(() => p.evaluate(() => !document.querySelector('.cm-now-strip').hasAttribute('data-swiping')), 'the swipe is over');
      await drag([100, 300], [280, 300]);
      await until(async () => (await song()) === b, 'the cover to the right: the song before, also after three seconds');
      await until(() => p.evaluate(() => !document.querySelector('.cm-now-strip').hasAttribute('data-swiping')), 'the swipe is over');
      await drag([100, 300], [150, 300]); await sleep(400);
      assert((await song()) === b, 'a little to the side changes the song');
      await app(id => __app.playContext('album', id), album.id, p); await until(async () => (await song()) === a, 'the first song');
      for (let i = 0; i < 2; i++) { await touch('touchStart', 300, 300); for (const x of [250, 200, 150]) { await touch('touchMove', x, 300); await sleep(8); } await touch('touchEnd'); if (!i) await sleep(60); }
      await until(async () => (await song()) === c, 'two quick swipes: two songs on');
      await until(() => p.evaluate(() => !document.querySelector('.cm-now-strip').hasAttribute('data-swiping')), 'the swipe is over');
      await app(id => __app.playContext('album', id), album.id, p); await until(async () => (await song()) === a, 'the first song');
      await drag([60, 300], [360, 300], false);
      const gave = await p.evaluate(() => new DOMMatrix(getComputedStyle(document.querySelector('.cm-now-strip')).transform).e); await touch('touchEnd'); await sleep(400);
      assert(gave > 10 && gave < 70 && (await song()) === a, `at the first song it gives ${gave} px`);
      await app(() => __app.adapter.pause(), undefined, p);
      // beside its menu nothing is moved: not the place in the song, not the player
      const menu = p.getByRole('menu'), bar = await p.locator('.cm-now-seek').boundingBox(), where = () => p.evaluate(() => __app.player.position), was = await where();
      for (const beside of [async () => { await touch('touchStart', bar.x + bar.width / 2, bar.y + 22); await touch('touchEnd'); }, () => drag([100, 300], [100, 600])]) {
        await p.locator('.cm-now-more').tap(); await until(() => menu.isVisible(), 'the player\'s menu');
        await beside(); await until(async () => !(await menu.isVisible()), 'the menu is closed'); await sleep(400);
        assert(await isOpen() && (await top()) === 0 && Math.abs((await where()) - was) < 1, `beside the menu: ${await top()}, ${await where()} instead of ${was}`);
      }
      await shut();
      // the library on a touch screen: a row has no buttons of its own, a long press has the menu
      const row = p.locator('.cm-lib-phone .cm-lib-list .ui-mcard').nth(3), r = await row.boundingBox();
      assert(await row.locator('.ui-mcard-play').evaluate(e => getComputedStyle(e).opacity) === '0', 'a row shows its button');
      await touch('touchStart', r.x + 150, r.y + 30); await sleep(700); await touch('touchEnd');
      await until(() => p.getByRole('menu').isVisible(), 'the menu');
      assert((await hash()) === '#/library', 'the long press opened the page as well');
      const first = await p.locator('.cm-lib-phone .cm-lib-list .ui-mcard').first().boundingBox(), tap = async () => { await touch('touchStart', first.x + 100, first.y + 25); await touch('touchEnd'); };
      await tap(); await until(async () => !(await p.getByRole('menu').isVisible()), 'a tap beside the menu closes it'); await sleep(300);
      assert((await hash()) === '#/library', 'the tap that closed the menu opened a page');
      await tap(); await until(async () => (await hash()) !== '#/library', 'the next tap opens the row');
      await close();
      async function shut() { await p.goBack(); await until(async () => !(await isOpen()), 'closed'); await still(null); }
    });
    await check('the round picture on an artist\'s page (data-artist-head="round"), at both widths', async () => {
      const id = cat?.artist.id ?? 'ar5', { p, close } = await phoneAt('#/');
      await p.evaluate(() => { __app.root.dataset.artistHead = 'round'; });
      for (const [w, size] of [[1280, 200], [390, 220]]) {
        await p.setViewportSize({ width: w, height: 844 });
        await p.evaluate(() => { location.hash = '#/'; }); await sleep(400);
        await p.evaluate(id => { location.hash = `#/artist/${id}`; }, id);
        await p.locator('.cm-view .cm-hero-art').waitFor(); await settle(p);
        const art = await p.evaluate(() => { const e = document.querySelector('.cm-view .cm-hero-art'), b = e.getBoundingClientRect(); return { w: Math.round(b.width), round: getComputedStyle(e).borderRadius, middle: Math.abs(b.x + b.width / 2 - innerWidth / 2) }; });
        assert(art.w === size && art.round === '50%' && (w > 600 || art.middle < 2), `at ${w}: ${JSON.stringify(art)}`);
        const v = await axe(p); assert(!v.length, `at ${w}: ${v.join(' | ')}`);
      }
      await close();
    });

    // ---------------------------------------------------------------- covers from another origin
    await check('the page and the server on different origins: headers take the cover\'s colour, and nothing is logged', async () => {
      const other = demo ? await startDemoServer() : null; // a second demo server gives only the page; the first one stays the music server
      const cx = await browser.newContext({ viewport: { width: 1280, height: 800 } }), p = await cx.newPage();
      watch(p);
      try {
        await p.goto(`${other?.url ?? site}/?theme=dark#/`);
        await p.locator('.cm-login').waitFor();
        await signIn(p);
        await p.waitForFunction(() => window.__ready === true, null, { timeout: 60000 });
        await app(id => { location.hash = `#/album/${id}`; }, album.id, p);
        await until(() => p.evaluate(() => { const v = document.querySelector('.cm-view')?.style.getPropertyValue('--cm-dark-tint'); return !!v && v !== '#3a4148'; }), 'the album page is tinted from its cover');
        await sleep(500);
      } finally { await cx.close(); other?.stop(); }
    });

    // ---------------------------------------------------------------- a deployment that fixes the server (web/config.js)
    if (site !== server) skip('config.js with server "same-origin": the sign-in page does not ask for the address', 'the page is not served by the music server in this run');
    else await check('config.js with server "same-origin": the sign-in page does not ask for the address, and signs in to the server that serves it', async () => {
      const cx = await browser.newContext({ viewport: { width: 1280, height: 800 } }), p = await cx.newPage();
      watch(p);
      await p.route(u => u.pathname === '/config.js', route => route.fulfill({ contentType: 'text/javascript', body: 'window.SONUS_CONFIG = { server: "same-origin", base: "" };' }));
      await p.goto(`${site}/?theme=dark#/`);
      await p.locator('.cm-login').waitFor();
      assert(!(await p.getByLabel('服务器地址').count()), 'the address is asked for');
      const v = await axe(p); assert(!v.length, v.join(' | '));
      await p.getByLabel('用户名').fill(account.user);
      await p.getByLabel('密码', { exact: true }).fill(account.password);
      await p.getByRole('button', { name: '登录', exact: true }).click();
      await p.waitForFunction(() => window.__ready === true, null, { timeout: 60000 });
      assert((await app(() => __app.adapter.account().server, undefined, p)) === server, 'signed in to another server');
      await cx.close();
    });

    // ---------------------------------------------------------------- signing in through the browser, two-step verification, the account pages
    if (!demo) skip('the browser sign-in, two-step verification and the account pages', 'they need the demo server\'s sign-in hook and a stand-in for /auth');
    else {
      const hook = async (q = '') => (await fetch(`${server}/__test/device${q}`)).json();
      const fresh = async (init) => { const cx = await browser.newContext({ viewport: { width: 1280, height: 800 } }); if (init) await cx.addInitScript(init, server); const p = await cx.newPage(); watch(p); return { cx, p }; };
      const startBrowserSignIn = async p => {
        await p.goto(`${site}/?theme=dark#/`);
        await p.locator('.cm-login').waitFor();
        await p.getByLabel('服务器地址').fill(server);
        await p.getByRole('button', { name: '在浏览器中登录' }).click();
        await p.locator('.cm-code').waitFor();
        return (await p.locator('.cm-code').textContent()).trim();
      };
      await check('sign in through the browser: the page shows a code; allowed, it gets a key of its own and no password; signing out gives the key back', async () => {
        const { cx, p } = await fresh();
        const code = await startBrowserSignIn(p);
        assert(/^[A-Z]{4}-[A-Z]{4}$/.test(code), code);
        assert((await p.locator('a.cm-linkbtn').getAttribute('href')) === `${server}/#/device?code=${code}`, 'the link to the approval page');
        const v = await axe(p); assert(!v.length, v.join(' | '));
        await snap(p, 'sign-in-browser');
        await hook(`?code=${code}&decide=allow&u=${account.user}`);
        await p.waitForFunction(() => window.__ready === true, null, { timeout: 60000 });
        const login = await app(() => JSON.parse(localStorage.getItem('sonus.login')), undefined, p);
        assert(login.apiKey && !login.token && !login.salt && login.user === account.user, JSON.stringify(Object.keys(login)));
        const art = await app(() => __app.lib.albumList.map(a => __app.adapter.artworkNow(a.id)).find(Boolean), undefined, p);
        assert(art.includes('apiKey=') && !/[?&](u|t|s|p)=/.test(art), 'requests carry the key, and no user name or token');
        const named = k => k.name.startsWith('Sonus · 浏览器');
        assert((await hook()).keys.filter(named).length === 1, 'the server made one key for this browser');
        await app(() => { location.hash = '#/settings'; }, undefined, p); await sleep(600);
        await p.getByRole('button', { name: '退出登录' }).click();
        await p.locator('[role="alertdialog"], [role="dialog"]').getByRole('button', { name: '退出登录' }).click();
        await p.locator('.cm-login').waitFor({ timeout: 10000 });
        await until(async () => (await hook()).keys.filter(named).length === 0, 'the key is given back');
        await cx.close();
      });
      await check('a browser sign-in that is refused says so, and the sign-in page is back', async () => {
        const { cx, p } = await fresh();
        const code = await startBrowserSignIn(p);
        await hook(`?code=${code}&decide=deny`);
        await until(async () => (await p.locator('.cm-login-error').count()) && (await p.locator('.cm-login-error').textContent()).includes('被拒绝'), 'refused shown', 8000);
        assert(await p.getByLabel('用户名').isVisible(), 'the password form is back');
        await cx.close();
      });

      // A stand-in for the Sonus server's /auth routes, written from the Rust server's handlers (server/src/auth, which
      // ask for more than the fork's did: an enrolment code at a first set-up, a verification code to make an app
      // password or allow an app, an app password made with the sign-in that asks for one): the demo server has only
      // the app's half of the browser sign-in. The account
      // has two-step verification; its account password opens the web session only, and the app password the stand-in
      // hands out is the demo account's own password, so the Subsonic sign-in that follows is the demo server's real one.
      const ACCOUNT_PW = 'account-password-2fa', CODE = '246810', JWT = 'stand-in.jwt', SETUP = 'stand-in.setup', ENROL = 'abcd-efgh-jkmn';
      const codes = n => Array.from({ length: 10 }, (_, i) => `rc${n}-${String(i).padStart(4, '0')}`);
      const standIn = async (p, st) => {
        Object.assign(st, {
          enabled: true, mode: 'optional', isAdmin: false, recovery: codes(0), apps: [], n: 0, made: 0,
          users: [{ id: 'u1', userName: account.user, name: account.user, email: '', isAdmin: false, lastLoginAt: new Date().toISOString(), lastAccessAt: new Date().toISOString(), createdAt: new Date().toISOString(), updatedAt: new Date().toISOString(), twoFactorEnabled: true, hasPendingEnrolment: false, appPasswordCount: 1, playerCount: 1 }],
          userSeq: 1,
          // the admin pages of phase 6 step 3: the library, its scans, missing files, players, playlists, settings
          firstTime: false, events: [], scanKinds: [],
          scan: { scanning: false, count: 120, folderCount: 14, lastScan: new Date(Date.now() - 86400e3).toISOString(), scanType: 'quick', selective: false, elapsedMs: 4200, warnings: 0 },
          library: { id: 1, name: 'Music', path: '/music', totalSongs: 120, totalAlbums: 12, totalArtists: 8, totalFolders: 14, totalFiles: 130, totalMissingFiles: 30, totalSize: 4_812_345_678, totalDuration: 27_000, lastScanAt: new Date(Date.now() - 86400e3).toISOString(), lastScanStartedAt: '0001-01-01T00:00:00Z', fullScanInProgress: false, updatedAt: new Date().toISOString() },
          missing: Array.from({ length: 30 }, (_, i) => ({ id: `m${i + 1}`, path: `/music/Artist ${i % 3}/Album/${String(i + 1).padStart(2, '0')}.flac`, title: i === 29 ? '=cmd' : `Song ${String(i + 1).padStart(2, '0')}`, album: 'Album', artist: `Artist ${i % 3}`, size: 24_000_000 + i, duration: 200 + i, suffix: 'flac', bitRate: 900, updatedAt: new Date(Date.now() - i * 3600e3).toISOString() })),
          players: [
            { id: 'p2', name: 'Den TV', userId: 'u1', userName: account.user, client: 'DSub', userAgent: 'DSub/5.5', ip: '192.168.1.30', lastSeen: new Date(Date.now() - 7200e3).toISOString(), transcodingId: '', maxBitRate: 0, reportRealPath: false, scrobbleEnabled: true, transcodingName: null, transcodingFormat: null },
            { id: 'p1', name: '书房电脑', userId: 'u1', userName: account.user, client: 'Sonus', userAgent: 'Mozilla/5.0 (Windows NT 10.0; ARM64) Sonus/0.9', ip: '192.168.1.20', lastSeen: new Date(Date.now() - 60e3).toISOString(), transcodingId: 't-mp3', maxBitRate: 192, reportRealPath: false, scrobbleEnabled: true, transcodingName: 'mp3 audio', transcodingFormat: 'mp3' },
          ],
          playlists: [
            { id: 'pl1', name: 'Road trip', comment: '', ownerId: 'u1', ownerName: account.user, public: true, songCount: 12, duration: 3000, size: 1, path: '', sync: false, isSmart: false, createdAt: new Date().toISOString(), updatedAt: new Date(Date.now() - 3600e3).toISOString() },
            { id: 'pl2', name: 'Imported', comment: 'from the NAS', ownerId: 'u1', ownerName: account.user, public: false, songCount: 40, duration: 9000, size: 1, path: '/music/playlists/imported.m3u', sync: true, isSmart: false, createdAt: new Date().toISOString(), updatedAt: new Date().toISOString() },
            { id: 'pl3', name: 'Recently added', comment: '', ownerId: 'u1', ownerName: account.user, public: false, songCount: 50, duration: 10000, size: 1, path: '/music/playlists/recent.nsp', sync: true, isSmart: true, createdAt: new Date().toISOString(), updatedAt: new Date().toISOString() },
          ],
          config: { groups: [
            { id: 'scan', label: 'Scanning', items: [
              { key: 'Scanner.Enabled', value: 'true', source: 'default', sensitive: false, configured: false },
              { key: 'Scanner.Schedule', value: '@every 24h', source: 'environment', sensitive: false, configured: true },
            ] },
            { id: 'auth', label: 'Sign-in and security', items: [
              { key: 'SessionTimeout', value: '48h', source: 'default', sensitive: false, configured: false },
              { key: 'PasswordEncryptionKey', value: null, source: 'file', sensitive: true, configured: true },
            ] },
            { id: 'mirror', label: 'R2 mirror', items: [{ key: 'SONUS_R2_BUCKET', value: null, source: 'default', sensitive: true, configured: false }] },
          ] },
          ...st,
        });
        const cors = { 'Access-Control-Allow-Origin': '*', 'Access-Control-Allow-Headers': '*', 'Access-Control-Allow-Methods': '*', 'Access-Control-Expose-Headers': 'X-ND-Authorization' };
        const replyJson = (route, status, data, extra = {}) => route.fulfill({ status, headers: { ...cors, ...extra }, contentType: 'application/json', body: data === undefined ? '' : JSON.stringify(data) });
        // the stand-in answers /sonus/v1 (below), so the demo server's list of extensions gets the admin API, as the
        // Rust server's has it
        await p.route(u => u.href.startsWith(`${server}/rest/getOpenSubsonicExtensions`), async route => {
          const res = await route.fetch(), answer = await res.json(), list = answer['subsonic-response']?.openSubsonicExtensions;
          // (not for a stand-in of a server of phase 6 step 1 only, which has no sonusAdmin)
          if (!st.noAdminExtension && Array.isArray(list) && !list.some(e => e.name === 'sonusAdmin')) list.push({ name: 'sonusAdmin', versions: [1] });
          const headers = { ...res.headers() }; // its own (CORS among them), but for the length and encoding of the body it had
          delete headers['content-length']; delete headers['content-encoding'];
          return route.fulfill({ status: res.status(), headers, contentType: 'application/json', body: JSON.stringify(answer) });
        });
        await p.route(u => u.href.startsWith(`${server}/auth/`), async route => {
          const req = route.request(), path = new URL(req.url()).pathname.slice('/auth'.length), m = req.method();
          if (/^\/device\/(start|poll|revoke)$/.test(path)) return route.fallback(); // the demo server's own
          const json = (status, data) => replyJson(route, status, data);
          if (m === 'OPTIONS') return json(204);
          let body = {}; try { body = req.postDataJSON() ?? {}; } catch { /* none */ }
          const session = req.headers()['x-nd-authorization'] === `Bearer ${JWT}`, payload = { id: 'u1', name: account.user, username: account.user, isAdmin: !!st.isAdmin, token: JWT };
          const codeOk = c => c === CODE || (st.recovery.includes(c) && st.recovery.splice(st.recovery.indexOf(c), 1));
          // what a session alone does not do, for an account with two-step verification: null when the code is good
          const ownCode = () => (!st.enabled || codeOk(body.code) ? null : json(401, { error: body.code ? 'Invalid verification code' : 'Verification code required', twoFactor: 'code' }));
          const makeApp = name => { const ap = { id: `ap${++st.made}`, name: name || 'App', createdAt: new Date().toISOString() }; st.apps.push(ap); return { appPassword: ap, password: account.password }; };
          const withApp = answer => (typeof body.appPassword === 'string' ? { ...answer, newAppPassword: makeApp(body.appPassword) } : answer);
          // a first set-up where two-step verification is required: the enrolment code, null when it is good
          const enrolment = () => (st.enabled || st.mode !== 'required' || body.enrolmentCode === ENROL ? null
            : json(401, { error: body.enrolmentCode ? 'Invalid enrolment code' : 'Enrolment code required', twoFactor: 'enrolment' }));
          if (path === '/login' && m === 'POST') {
            if (body.username !== account.user || body.password !== ACCOUNT_PW) return json(401, { error: 'Invalid username or password' });
            if (st.enabled && !body.otp) return json(401, { error: 'Verification code required', twoFactor: 'code' });
            if (st.enabled && !codeOk(body.otp)) return json(401, { error: 'Invalid verification code', twoFactor: 'code' });
            if (!st.enabled && st.mode === 'required') return json(401, { error: 'Two-step verification must be set up', twoFactor: 'setup', setupToken: SETUP, enrolmentCodeRequired: true });
            return json(200, withApp(payload));
          }
          if (path === '/createAdmin' && m === 'POST') {
            if (!st.firstTime) return json(403, { error: 'Cannot create another first admin' });
            if (!body.username || !body.password) return json(422, { error: 'Invalid request payload' });
            st.firstTime = false; st.isAdmin = true; st.createdAdmin = body.username;
            return json(200, { ...payload, isAdmin: true });
          }
          if (path === '/2fa/setup' && m === 'POST') {
            if (body.token !== SETUP && !session) return json(401, { error: 'Not authenticated' });
            // optional: a first set-up started from a session takes the account password (the Rust server's rule)
            if (body.token !== SETUP && st.mode === 'optional' && !st.enabled && body.password !== ACCOUNT_PW) {
              return json(401, { error: body.password ? 'Wrong password' : 'Your password is required for your own two-step verification', twoFactor: 'password' });
            }
            return enrolment() ?? json(200, { secret: 'JBSWY3DPEHPK3PXP', uri: 'otpauth://totp/Sonus:demo?secret=JBSWY3DPEHPK3PXP', qr: 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=', issuer: 'Sonus', account: account.user });
          }
          if (path === '/2fa/confirm' && m === 'POST') {
            if (body.token !== SETUP && !session) return json(401, { error: 'Not authenticated' });
            const refused = enrolment(); if (refused) return refused;
            if (body.code !== CODE) return json(401, { error: 'Invalid verification code', twoFactor: 'setup' });
            st.enabled = true; st.recovery = codes(++st.n);
            return json(200, { ...withApp(payload), recoveryCodes: st.recovery });
          }
          if (!session) return json(401, { error: 'Not authenticated' });
          if (path === '/2fa' && m === 'GET') return json(200, { mode: st.mode, enabled: st.enabled, ...(st.enabled ? { enabledAt: new Date(Date.now() - 3 * 86400e3).toISOString() } : {}), recoveryCodesLeft: st.enabled ? st.recovery.length : 0 });
          if (path === '/2fa/recovery-codes' && m === 'POST') { if (!codeOk(body.code)) return json(401, { error: 'Invalid verification code', twoFactor: 'code' }); st.recovery = codes(++st.n); return json(200, { recoveryCodes: st.recovery }); }
          if (path === '/2fa/disable' && m === 'POST') { if (st.mode === 'required') return json(403, { error: 'Two-step verification is required on this server' }); if (!codeOk(body.code)) return json(401, { error: 'Invalid verification code', twoFactor: 'code' }); st.enabled = false; return json(204); }
          const adm2fa = /^\/2fa\/users\/([^/]+)(\/enrolment-code|\/reset)?$/.exec(path);
          if (adm2fa) {
            if (!st.isAdmin) return json(403, { error: 'Admin privileges required' });
            const target = st.users.find(x => x.id === decodeURIComponent(adm2fa[1]));
            if (!target) return json(404, { error: 'User not found' });
            if (!adm2fa[2] && m === 'GET') return json(200, { mode: st.mode, enabled: !!target.twoFactorEnabled, recoveryCodesLeft: target.twoFactorEnabled ? 10 : 0, ...(target.hasPendingEnrolment ? { enrolmentExpiresAt: new Date(Date.now() + 7 * 86400e3).toISOString() } : {}) });
            if (adm2fa[2] === '/enrolment-code' && m === 'POST') { const refused = ownCode(); if (refused) return refused; target.hasPendingEnrolment = true; return json(200, { enrolmentCode: 'qwer-tyui-opas', expiresAt: new Date(Date.now() + 7 * 86400e3).toISOString() }); }
            if (adm2fa[2] === '/reset' && m === 'POST') { const refused = ownCode(); if (refused) return refused; target.twoFactorEnabled = false; target.hasPendingEnrolment = st.mode === 'required'; return json(200, st.mode === 'required' ? { enrolmentCode: 'zxcv-bnml-kjhg', expiresAt: new Date(Date.now() + 7 * 86400e3).toISOString() } : {}); }
          }
          if (path === '/app-passwords' && m === 'GET') return json(200, st.apps);
          if (path === '/app-passwords' && m === 'POST') return ownCode() ?? json(200, makeApp(body.name));
          if (path.startsWith('/app-passwords/') && m === 'DELETE') { const i = st.apps.findIndex(a => a.id === decodeURIComponent(path.slice(15))); if (i < 0) return json(404, { error: 'No such app password' }); st.apps.splice(i, 1); return json(204); }
          const dev = /^\/device\/([^/]+)(\/approve|\/deny)?$/.exec(path);
          if (dev) {
            const code = decodeURIComponent(dev[1]), waiting = (await hook()).pending.find(x => x.userCode === code && x.status === 'pending');
            if (!waiting) return json(404, { error: 'No sign-in waiting for this code: it may have expired' });
            if (!dev[2]) return json(200, { userCode: waiting.userCode, client: waiting.client, device: waiting.device, address: '203.0.113.7', expiresIn: 540, codeRequired: st.enabled });
            if (dev[2] === '/approve') { const refused = ownCode(); if (refused) return refused; }
            await hook(`?code=${code}&decide=${dev[2] === '/approve' ? 'allow' : 'deny'}&u=${account.user}`);
            return json(204);
          }
          return json(404, { error: 'not found' });
        });
        await p.route(u => u.href.startsWith(`${server}/sonus/v1`), async route => {
          const req = route.request(), url = new URL(req.url()), path = url.pathname.slice('/sonus/v1'.length), m = req.method();
          const json = (status, data, extra) => replyJson(route, status, data, extra);
          if (m === 'OPTIONS') return json(204);
          let body = {}; try { body = req.postDataJSON() ?? {}; } catch { /* none */ }
          if (path === '/bootstrap' && m === 'GET') return json(200, { firstTime: !!st.firstTime, version: '0.1.0', twoFactorMode: st.mode, allowUserEditing: true, legacyRetired: !!st.legacyRetired });
          if (req.headers()['x-nd-authorization'] !== `Bearer ${JWT}`) return json(401, { error: 'Authentication required', code: 'unauthenticated' });
          const me = st.users[0]; me.isAdmin = !!st.isAdmin; me.twoFactorEnabled = !!st.enabled;
          const renew = { 'X-ND-Authorization': JWT };
          const changed = (resource, action, id) => st.events?.push({ event: 'resourceChanged', data: { resource, action, ...(id ? { id } : {}) } });
          // as the server (docs/sonus-admin.md 3.2, decision 5): the acting admin's own code, from X-Sonus-OTP or the
          // body, for an account with two-step verification; 403 with twoFactor when it is missing or wrong
          const otp = req.headers()['x-sonus-otp'] || body.code;
          const recovery = st.recovery ?? [];
          const otpOk = c => c === CODE || (recovery.includes(c) && recovery.splice(recovery.indexOf(c), 1));
          const ownCode = () => (!st.enabled || otpOk(otp) ? null
            : json(403, { error: otp ? 'Invalid verification code' : 'Verification code required', code: otp ? 'invalid_code' : 'code_required', twoFactor: 'code' }, renew));
          if (path === '/me' && m === 'GET') return json(200, { ...me, canEditProfile: true }, renew);
          if (path === '/me' && m === 'PATCH') { if (body.name !== undefined) me.name = body.name; if (body.email !== undefined) me.email = body.email; return json(200, { ...me, canEditProfile: true }, renew); }
          if (path === '/me/password' && m === 'PUT') return json(200, { token: JWT }, renew);
          const listed = items => {
            const limit = Number(url.searchParams.get('limit')) || 50, offset = Number(url.searchParams.get('offset')) || 0;
            return { items: items.slice(offset, offset + limit), total: items.length, limit, offset };
          };
          const q = (url.searchParams.get('q') || '').toLowerCase();
          // players: an admin sees everyone's, anyone else their own (docs/sonus-admin.md 3.5 E)
          if (path === '/players' && m === 'GET') {
            const userId = st.isAdmin ? url.searchParams.get('userId') : me.id;
            let found = st.players.filter(x => (!userId || x.userId === userId) && (!q || `${x.name} ${x.client} ${x.userName} ${x.ip}`.toLowerCase().includes(q)));
            // sorted as asked (the server's PLAYER_SORTS), so the client's choice of order is what the page shows
            const by = url.searchParams.get('sort') || 'lastSeen', desc = (url.searchParams.get('order') || (by === 'lastSeen' ? 'desc' : 'asc')) === 'desc';
            const key = { lastSeen: x => Date.parse(x.lastSeen), name: x => x.name, userName: x => x.userName, client: x => x.client, ip: x => x.ip }[by] ?? (x => Date.parse(x.lastSeen));
            found = [...found].sort((a, b) => { const x = key(a), y = key(b), c = x < y ? -1 : x > y ? 1 : 0; return desc ? -c : c; });
            return json(200, listed(found), renew);
          }
          const pMatch = /^\/players\/([^/]+)$/.exec(path);
          if (pMatch) {
            const player = st.players.find(x => x.id === decodeURIComponent(pMatch[1]));
            if (!player) return json(404, { error: 'Player not found', code: 'not_found' }, renew);
            if (!st.isAdmin && player.userId !== me.id) return json(403, { error: 'Not your player', code: 'forbidden' }, renew);
            if (m === 'PATCH') {
              if ('name' in body) return json(400, { error: 'A player is not renamed', code: 'validation_failed', field: 'name' }, renew);
              if (typeof body.reportRealPath === 'boolean') player.reportRealPath = body.reportRealPath;
              if (body.clearTranscoding === true) Object.assign(player, { transcodingId: '', maxBitRate: 0, transcodingName: null, transcodingFormat: null });
              changed('players', 'updated', player.id);
              return json(200, player, renew);
            }
            if (m === 'DELETE') { st.players.splice(st.players.indexOf(player), 1); changed('players', 'deleted', player.id); return json(204, undefined, renew); }
          }
          if (!st.isAdmin) return json(403, { error: 'Admin privileges required', code: 'forbidden' }, renew);
          // the event stream: what is queued, after the first word; the page reads it and asks again a second later
          if (path === '/events' && m === 'GET') {
            st.eventsAsked = (st.eventsAsked ?? 0) + 1;
            const frames = [{ event: 'serverInfo', data: { version: '0.9.0', legacyRetired: false, scan: st.scan, nowPlayingCount: 1 } }, ...st.events.splice(0)];
            return route.fulfill({ status: 200, headers: { ...cors, ...renew, 'Cache-Control': 'no-cache' }, contentType: 'text/event-stream', body: frames.map(f => `event: ${f.event}\ndata: ${JSON.stringify(f.data)}\n\n`).join('') });
          }
          if (path === '/library' && m === 'GET') return json(200, st.library, renew);
          if (path === '/library' && m === 'PATCH') { st.library.name = body.name; changed('library', 'updated', '1'); return json(200, st.library, renew); }
          if (path === '/scan' && m === 'GET') return json(200, st.scan, renew);
          if (path === '/scan' && m === 'POST') {
            if (st.scan.scanning) return json(409, { error: 'A scan is already running', code: 'scan_in_progress' }, renew);
            st.scanKinds.push(body.full ? 'full' : 'quick');
            st.scan = { ...st.scan, scanning: true, scanType: body.full ? 'full' : 'quick', count: 3, folderCount: 1 };
            st.events.push({ event: 'scanStatus', data: st.scan });
            return json(202, st.scan, renew);
          }
          if (path === '/system' && m === 'GET') {
            return json(200, { version: '0.9.0 (test)', uptimeSeconds: 93_784, mode: 'gateway', legacyRetired: false, webServing: false,
              stats: { users: st.users.length, songs: 120, albums: 12, artists: 8, playlists: st.playlists.length, missingFiles: st.missing.length, players: st.players.length },
              scan: st.scan, transcodings: [{ name: 'mp3 audio', targetFormat: 'mp3', defaultBitRate: 192 }], mirror: { enabled: false }, renditions: { enabled: true }, twoFactorMode: st.mode }, renew);
          }
          if (path === '/now-playing' && m === 'GET') {
            return json(200, { items: [{ playerId: 'p1', playerName: '书房电脑', client: 'Sonus', userId: 'u1', userName: account.user, songId: 's1', title: '雨', artist: '某人', album: '某专辑', albumId: 'al1', duration: 200, state: 'playing', minutesAgo: 2, startedAt: new Date().toISOString() }] }, renew);
          }
          if (path === '/config' && m === 'GET') return json(200, st.config, renew);
          if (path === '/missing' && m === 'GET') {
            return json(200, listed(st.missing.filter(x => !q || `${x.path} ${x.title} ${x.artist} ${x.album}`.toLowerCase().includes(q))), renew);
          }
          // every delete of missing files: refused while scanning, then the admin's own code (decision 5)
          const mOne = path === '/missing/delete' ? null : /^\/missing\/([^/]+)$/.exec(path);
          if ((mOne && m === 'DELETE') || (path === '/missing/delete' && m === 'POST')) {
            if (st.scan.scanning) return json(409, { error: 'A scan is running', code: 'scan_in_progress' }, renew);
            if (mOne && !st.missing.some(x => x.id === decodeURIComponent(mOne[1]))) return json(404, { error: 'Not a missing file', code: 'not_found' }, renew);
            const refused = ownCode(); if (refused) return refused;
            const gone = mOne ? [decodeURIComponent(mOne[1])] : body.all ? st.missing.map(x => x.id) : (body.ids ?? []);
            const before = st.missing.length;
            st.missing = st.missing.filter(x => !gone.includes(x.id));
            changed('missing', 'deleted'); st.events.push({ event: 'libraryUpdated', data: { totalMissingFiles: st.missing.length } });
            return mOne ? json(204, undefined, renew) : json(200, { deleted: before - st.missing.length }, renew);
          }
          if (path === '/playlists' && m === 'GET') {
            const ownerId = url.searchParams.get('ownerId');
            return json(200, listed(st.playlists.filter(x => (!ownerId || x.ownerId === ownerId) && (!q || x.name.toLowerCase().includes(q)))), renew);
          }
          const plMatch = /^\/playlists\/([^/]+)(\/export)?$/.exec(path);
          if (plMatch) {
            const pl = st.playlists.find(x => x.id === decodeURIComponent(plMatch[1]));
            if (!pl) return json(404, { error: 'Playlist not found', code: 'not_found' }, renew);
            if (plMatch[2] && m === 'GET') return route.fulfill({ status: 200, headers: { ...cors, ...renew }, contentType: 'audio/x-mpegurl; charset=utf-8', body: `#EXTM3U\n#PLAYLIST:${pl.name}\n#EXTINF:200,Artist - Song\n/music/a.flac\n` });
            if (m === 'PATCH') {
              // held back while a check acts during a transfer
              if (st.patchGate) await st.patchGate;
              // the server's 60 writes a minute, when a check sets how many are left
              if (st.patchBudget !== undefined && st.patchBudget-- <= 0) return json(429, { error: 'Too many requests', code: 'rate_limited' }, { ...renew, 'Retry-After': '60' });
              // as playlists.rs: no change to a smart playlist whose rules it cannot read
              if (pl.unreadable) return json(409, { error: 'The playlist rules cannot be read', code: 'unreadable_rules' }, renew);
              if (body.ownerId !== undefined) {
                const owner = st.users.find(u => u.id === body.ownerId);
                if (!owner) return json(400, { error: 'No such user', code: 'validation_failed', field: 'ownerId' }, renew);
                Object.assign(pl, { ownerId: owner.id, ownerName: owner.userName });
              }
              for (const k of ['name', 'comment', 'public', 'sync']) if (body[k] !== undefined) pl[k] = body[k];
              changed('playlists', 'updated', pl.id);
              return json(200, pl, renew);
            }
            if (m === 'DELETE') { st.playlists.splice(st.playlists.indexOf(pl), 1); changed('playlists', 'deleted', pl.id); return json(204, undefined, renew); }
          }
          if (path === '/users' && m === 'GET') {
            const filtered = q ? st.users.filter(u => `${u.userName} ${u.name} ${u.email}`.toLowerCase().includes(q)) : st.users;
            return json(200, { items: filtered, total: filtered.length, limit: 25, offset: 0 }, renew);
          }
          if (path === '/users' && m === 'POST') {
            if (st.users.some(u => u.userName.toLowerCase() === String(body.userName || '').toLowerCase())) return json(409, { error: 'Username is already taken', code: 'username_taken', field: 'userName' }, renew);
            if (body.isAdmin || body.issueEnrolmentCode) { const refused = ownCode(); if (refused) return refused; }
            const made = { id: `u${++st.userSeq}`, userName: body.userName, name: body.name || body.userName, email: body.email || '', isAdmin: !!body.isAdmin, lastLoginAt: null, lastAccessAt: null, createdAt: new Date().toISOString(), updatedAt: new Date().toISOString(), twoFactorEnabled: false, hasPendingEnrolment: !!(body.issueEnrolmentCode && st.mode === 'required'), appPasswordCount: 0, playerCount: 0 };
            st.users.push(made);
            changed('users', 'created', made.id);
            return json(201, { user: made, ...(made.hasPendingEnrolment ? { enrolmentCode: 'abcd-efgh-jkmn', enrolmentExpiresAt: new Date(Date.now() + 7 * 86400e3).toISOString() } : {}) }, renew);
          }
          const uMatch = /^\/users\/([^/]+)(\/password)?$/.exec(path);
          if (uMatch) {
            const uid = decodeURIComponent(uMatch[1]), idx = st.users.findIndex(u => u.id === uid);
            if (idx < 0) return json(404, { error: 'User not found', code: 'not_found' }, renew);
            const target = st.users[idx];
            if (!uMatch[2] && m === 'GET') return json(200, target, renew);
            if (!uMatch[2] && m === 'PATCH') {
              // as the Rust server (admin/users.rs, update_takes_code): promoting, demoting another admin, renaming an admin
              const renamed = body.userName !== undefined && body.userName !== target.userName;
              if ((body.isAdmin === true && !target.isAdmin) || (body.isAdmin === false && target.isAdmin) || (target.isAdmin && renamed)) {
                const refused = ownCode(); if (refused) return refused;
              }
              if (body.userName !== undefined) target.userName = body.userName;
              if (body.name !== undefined) target.name = body.name;
              if (body.email !== undefined) target.email = body.email;
              if (body.isAdmin !== undefined) target.isAdmin = !!body.isAdmin;
              changed('users', 'updated', target.id);
              return json(200, target, renew);
            }
            if (uMatch[2] === '/password' && m === 'PUT') {
              if (uid === me.id) return json(403, { error: 'Use /me/password', code: 'use_me_password' }, renew);
              const refused = ownCode(); if (refused) return refused;
              return json(204, undefined, renew);
            }
            if (!uMatch[2] && m === 'DELETE') {
              if (uid === me.id) return json(403, { error: 'Cannot delete self', code: 'cannot_delete_self' }, renew);
              const refused = ownCode(); if (refused) return refused;
              st.users.splice(idx, 1);
              st.playlists = st.playlists.filter(x => x.ownerId !== uid); // theirs go with them
              changed('users', 'deleted', uid);
              return json(204, undefined, renew);
            }
          }
          return json(404, { error: 'Endpoint not found', code: 'not_found' }, renew);
        });
      };

      const st = {};
      const { cx: cx2, p: p2 } = await fresh();
      await standIn(p2, st);
      await check('two-step verification: the password alone is refused for the API; password and one code make this browser an app password, kept as a token', async () => {
        await p2.goto(`${site}/?theme=dark#/`);
        await p2.locator('.cm-login').waitFor();
        await signIn(p2, ACCOUNT_PW);
        await p2.getByRole('heading', { name: '两步验证' }).waitFor({ timeout: 10000 });
        const v = await axe(p2); assert(!v.length, v.join(' | '));
        await snap(p2, 'sign-in-code');
        await p2.getByLabel('验证码').fill('000000');
        await p2.getByRole('button', { name: '验证', exact: true }).click();
        await until(async () => (await p2.locator('.cm-login-error:not([hidden])').count()) && (await p2.locator('.cm-login-error:not([hidden])').textContent()).includes('验证码不正确'), 'a wrong code says so');
        await p2.getByLabel('验证码').fill(CODE);
        await p2.getByRole('button', { name: '验证', exact: true }).click();
        await p2.waitForFunction(() => window.__ready === true, null, { timeout: 60000 });
        const kept = await app(() => ({ ...localStorage }), undefined, p2), login = JSON.parse(kept['sonus.login']);
        assert(Object.keys(login).sort().join() === 'salt,server,token,user' && login.token.length === 32, JSON.stringify(Object.keys(login)));
        assert(!JSON.stringify(kept).includes(ACCOUNT_PW) && !JSON.stringify(kept).includes(CODE) && !JSON.stringify(kept).includes(JWT), 'the account password, the code or the session is kept');
        assert(st.apps.length === 1 && /^Sonus \(浏览器 /.test(st.apps[0].name), `app passwords: ${JSON.stringify(st.apps.map(a => a.name))}`);
      });
      await check('account and security: the password and a code open it; app passwords are made, shown once and revoked; recovery codes are replaced', async () => {
        await app(() => { location.hash = '#/settings'; }, undefined, p2);
        await p2.getByRole('link', { name: '账号与安全' }).click();
        await p2.getByRole('heading', { name: '确认是你' }).waitFor();
        await p2.getByLabel('密码', { exact: true }).fill(ACCOUNT_PW);
        await p2.getByRole('button', { name: '继续', exact: true }).click();
        await p2.getByLabel('验证码').fill(CODE);
        await p2.getByRole('button', { name: '继续', exact: true }).click();
        await p2.getByRole('heading', { name: '应用专用密码' }).waitFor();
        await until(async () => (await p2.locator('.cm-state[data-on]').count()) === 1, 'two-step verification shown as on');
        assert((await p2.locator('.cm-app-row').count()) === 1, 'this browser\'s app password is listed');
        const v = await axe(p2); assert(!v.length, v.join(' | '));
        await p2.getByLabel('名称').fill('客厅的播放器');
        await p2.getByRole('button', { name: '创建', exact: true }).click();
        // the session alone makes none: the page asks for a code, a wrong one is refused
        await p2.locator('.cm-app-form').getByLabel('验证码').waitFor();
        assert(st.apps.length === 1, 'an app password was made without a code');
        const withField = await axe(p2); assert(!withField.length, withField.join(' | '));
        await p2.locator('.cm-app-form').getByLabel('验证码').fill('000000');
        await p2.getByRole('button', { name: '创建', exact: true }).click();
        await until(async () => (await p2.locator('.cm-made .cm-login-error').count()) && (await p2.locator('.cm-made .cm-login-error').textContent()).includes('验证码不正确'), 'a wrong code says so');
        assert(st.apps.length === 1, 'an app password was made with a wrong code');
        await p2.locator('.cm-app-form').getByLabel('验证码').fill(CODE);
        await p2.getByRole('button', { name: '创建', exact: true }).click();
        await until(async () => (await p2.locator('.cm-made .cm-secret').count()) && (await p2.locator('.cm-app-row').count()) === 2, 'the new password is shown, and listed');
        assert(!(await p2.locator('.cm-app-form').getByLabel('验证码').count()), 'the code field goes once it was used');
        assert(st.apps[1]?.name === '客厅的播放器', JSON.stringify(st.apps));
        await snap(p2, 'account');
        await p2.getByRole('button', { name: '撤销 客厅的播放器' }).click();
        await p2.getByRole('alertdialog').getByRole('button', { name: '撤销', exact: true }).click();
        await until(async () => st.apps.length === 1 && (await p2.locator('.cm-app-row').count()) === 1, 'revoked');
        const before = [...st.recovery];
        await p2.getByRole('button', { name: '重新生成恢复代码' }).click();
        await p2.getByLabel('验证码').fill(before[0]); // a recovery code works in place of a code, once
        await p2.getByRole('button', { name: '确认', exact: true }).click();
        await until(async () => (await p2.locator('.cm-codes li').count()) === 10, 'ten new recovery codes');
        assert((await p2.locator('.cm-codes li').first().textContent()) === st.recovery[0] && st.recovery[0] !== before[0], 'the codes shown are the new ones');
        await snap(p2, 'account-recovery-codes');
        await p2.getByRole('button', { name: '我已保存' }).click();
        await until(async () => (await p2.locator('.cm-state[data-on]').count()) === 1, 'back to the state');
      });
      await check('the approval page: another browser\'s sign-in is shown with its code and allowed; that browser is signed in', async () => {
        const { cx, p } = await fresh();
        const code = await startBrowserSignIn(p);
        await app(c => { location.hash = `#/device?code=${c}`; }, code, p2); // the session of the account page is still open
        await until(async () => (await p2.locator('.cm-device .cm-code').count()) && (await p2.locator('.cm-device .cm-code').textContent()) === code, 'the approval page shows the same code');
        const facts = await p2.locator('.cm-device .cm-facts').textContent();
        assert(facts.includes('Sonus') && facts.includes('203.0.113.7'), `it names the app and the address that asked: ${facts}`);
        const v = await axe(p2); assert(!v.length, v.join(' | '));
        await snap(p2, 'approval');
        // one click allows nothing: it takes a code, and a wrong one is refused
        await p2.getByRole('button', { name: '允许', exact: true }).click();
        await sleep(300);
        assert(!(await p2.locator('.cm-device-done').count()) && (await hook()).pending.some(x => x.userCode === code && x.status === 'pending'), 'allowed without a code');
        await p2.locator('.cm-device').getByLabel('验证码').fill('000000');
        await p2.getByRole('button', { name: '允许', exact: true }).click();
        await until(async () => (await p2.locator('.cm-device .cm-login-error:not([hidden])').count()) === 1, 'a wrong code says so');
        await p2.locator('.cm-device').getByLabel('验证码').fill(CODE);
        await p2.getByRole('button', { name: '允许', exact: true }).click();
        await until(async () => (await p2.locator('.cm-device-done').count()) === 1, 'allowed');
        await p.waitForFunction(() => window.__ready === true, null, { timeout: 60000 });
        assert((await app(() => JSON.parse(localStorage.getItem('sonus.login')).apiKey, undefined, p))?.length > 10, 'the other browser got its key');
        await app(() => __app.adapter.signOut(), undefined, p);
        await cx.close();
      });
      await check('the approval page works without a sign-in kept in this browser: it asks for the password and a code, then refuses when told to', async () => {
        const { cx, p } = await fresh();
        const code = await startBrowserSignIn(p);
        const { cx: cx3, p: p3 } = await fresh(s => { try { localStorage.setItem('sonus.server', JSON.stringify(s)); } catch { /* about:blank */ } });
        const st3 = {};
        await standIn(p3, st3);
        await p3.goto(`${site}/?theme=dark#/device?code=${code}`);
        await p3.locator('.cm-device-card').waitFor();
        await p3.getByLabel('用户名').fill(account.user);
        await p3.getByLabel('密码', { exact: true }).fill(ACCOUNT_PW);
        await p3.getByRole('button', { name: '继续', exact: true }).click();
        await p3.getByLabel('验证码').fill(CODE);
        await p3.getByRole('button', { name: '继续', exact: true }).click();
        await until(async () => (await p3.locator('.cm-device .cm-code').count()) === 1, 'the request is shown');
        const v = await axe(p3); assert(!v.length, v.join(' | '));
        await snap(p3, 'approval-alone');
        await p3.getByRole('button', { name: '拒绝', exact: true }).click();
        await until(async () => (await p.locator('.cm-login-error').count()) && (await p.locator('.cm-login-error').textContent()).includes('被拒绝'), 'the other browser is told', 8000);
        assert(!(await app(() => localStorage.getItem('sonus.login'), undefined, p3)), 'approving kept a sign-in in this browser');
        await cx3.close(); await cx.close();
      });
      await check('optional: a first set-up from the account page asks for the account password first', async () => {
        Object.assign(st, { enabled: false, mode: 'optional' });
        await app(() => { location.hash = '#/'; }, undefined, p2);
        await p2.reload();
        await p2.waitForFunction(() => window.__ready === true, null, { timeout: 60000 });
        await app(() => { location.hash = '#/account'; }, undefined, p2);
        await p2.getByRole('heading', { name: '确认是你' }).waitFor();
        await p2.getByLabel('密码', { exact: true }).fill(ACCOUNT_PW);
        await p2.getByRole('button', { name: '继续', exact: true }).click();
        await p2.getByRole('button', { name: '设置两步验证' }).click();
        const setup = p2.locator('.cm-setup');
        await setup.locator('input[name="password"]').waitFor();
        assert(!(await p2.locator('.cm-qr').count()), 'a key to scan was shown before the password');
        assert(!(await setup.locator('.cm-login-error:not([hidden])').count()), 'the question shown as an error');
        await setup.locator('input[name="password"]').fill('not-the-password');
        await setup.getByRole('button', { name: '继续', exact: true }).click();
        await until(async () => (await setup.locator('.cm-login-error:not([hidden])').count()) && (await setup.locator('.cm-login-error:not([hidden])').textContent()).includes('密码不正确'), 'a wrong password said so');
        await setup.locator('input[name="password"]').fill(ACCOUNT_PW);
        await setup.getByRole('button', { name: '继续', exact: true }).click();
        await p2.locator('.cm-qr').waitFor();
        const v = await axe(p2); assert(!v.length, v.join(' | '));
        await p2.locator('.cm-setup').getByRole('button', { name: '取消', exact: true }).click();
      });

      await check('a server that requires two-step verification: it is set up from the account page (the enrolment code, QR code, a code to confirm, recovery codes)', async () => {
        Object.assign(st, { enabled: false, mode: 'required' });
        await app(() => { location.hash = '#/'; }, undefined, p2);
        await p2.reload();
        await p2.waitForFunction(() => window.__ready === true, null, { timeout: 60000 });
        await app(() => { location.hash = '#/account'; }, undefined, p2);
        await p2.getByRole('heading', { name: '确认是你' }).waitFor();
        await p2.getByLabel('密码', { exact: true }).fill(ACCOUNT_PW);
        await p2.getByRole('button', { name: '继续', exact: true }).click();
        // the password alone sets nothing up: the enrolment code an admin handed over comes first
        await p2.getByLabel('绑定码').waitFor();
        assert(!(await p2.locator('.cm-qr').count()), 'a key to scan was shown before the enrolment code');
        const asked = await axe(p2); assert(!asked.length, asked.join(' | '));
        await snap(p2, 'two-step-enrolment');
        await p2.getByLabel('绑定码').fill('aaaa-bbbb-cccc');
        await p2.locator('.cm-setup').getByRole('button', { name: '继续', exact: true }).click();
        await until(async () => (await p2.locator('.cm-setup .cm-login-error:not([hidden])').count()) && (await p2.locator('.cm-setup .cm-login-error:not([hidden])').textContent()).includes('绑定码不正确'), 'a wrong enrolment code says so');
        await p2.getByLabel('绑定码').fill(ENROL);
        await p2.locator('.cm-setup').getByRole('button', { name: '继续', exact: true }).click();
        await p2.locator('.cm-qr').waitFor();
        assert((await p2.locator('.cm-secret').textContent()) === 'JBSWY3DPEHPK3PXP', 'the key to type by hand');
        const v = await axe(p2); assert(!v.length, v.join(' | '));
        await snap(p2, 'two-step-setup');
        await p2.getByLabel('验证码').fill(CODE);
        await p2.getByRole('button', { name: '确认', exact: true }).click();
        await until(async () => (await p2.locator('.cm-codes li').count()) === 10, 'recovery codes shown');
        await p2.getByRole('button', { name: '我已保存' }).click();
        await until(async () => (await p2.locator('.cm-state[data-on]').count()) === 1, 'two-step verification is on');
        assert(!(await p2.getByRole('button', { name: '关闭两步验证' }).count()), 'a required two-step verification cannot be turned off');
      });
      const phoneFits = async (what) => {
        await p2.setViewportSize({ width: 390, height: 844 });
        await sleep(450); await settle(p2);
        const overflow = await p2.evaluate(() => Math.max(...[document.documentElement, document.querySelector('.ui-ws-main')].filter(Boolean).map(e => e.scrollWidth - e.clientWidth)));
        assert(overflow <= 0, `phone ${what} overflows by ${overflow}px`);
        // docs/sonus-admin.md 6.4: 44 px to touch (a switch is its own row; a search field's clear button is inside it)
        const small = await p2.evaluate(() => [...document.querySelectorAll('.cm-admin :is(button, a.cm-linkbtn, a.cm-admin-tab, [role="combobox"]), .cm-account-players button')]
          .filter(e => e.offsetParent !== null && e.getAttribute('role') !== 'switch' && !e.closest('.ui-search, .ui-field-affix, .ui-input-wrap'))
          .map(e => [(e.getAttribute('aria-label') || e.textContent || e.className).trim().slice(0, 30), Math.round(e.getBoundingClientRect().height)])
          .filter(([, height]) => height < 44));
        assert(!small.length, `phone ${what}: under 44 px to touch: ${JSON.stringify(small.slice(0, 6))}`);
        const v = await axe(p2); assert(!v.length, `phone ${what}: ${v.join(' | ')}`);
        await p2.setViewportSize({ width: 1280, height: 800 });
      };
      await check('admin users page: non-admin is refused; admin creates, edits, resets password, checks 2FA, and deletes a user (desktop & phone, 0 axe violations)', async () => {
        // 1. Non-admin sees refusal, no user list or create button
        st.isAdmin = false;
        await app(() => { location.hash = '#/admin/users'; }, undefined, p2);
        await p2.getByRole('heading', { name: '需要管理员权限' }).waitFor({ timeout: 10000 });
        assert(!(await p2.locator('.cm-admin-users').count()), 'non-admin sees no user management controls');
        await sleep(450); await settle(p2);
        const deniedAxe = await axe(p2); assert(!deniedAxe.length, deniedAxe.join(' | '));

        // 2. Admin unlocks and manages users
        st.isAdmin = true;
        await app(() => { location.hash = '#/account'; }, undefined, p2);
        // one's own players are on the account page (docs/sonus-admin.md 6.2), without the user
        await until(async () => (await p2.locator('.cm-account-players .cm-admin-row').count()) === 2, 'my players listed on the account page');
        assert(!(await p2.locator('.cm-account-players .cm-admin-row').first().textContent()).includes(`@${account.user}`), 'my players show no user');
        await p2.getByRole('link', { name: '服务器管理' }).click();
        await p2.locator('.cm-admin-overview').waitFor({ timeout: 10000 });
        await p2.locator('.cm-admin-nav').getByRole('link', { name: '用户', exact: true }).click();
        await p2.locator('.cm-admin-users').waitFor({ timeout: 10000 });
        await until(async () => (await p2.locator('.cm-admin-row').count()) === 1, 'initial admin user listed');
        await sleep(450); await settle(p2);
        const listAxe = await axe(p2); assert(!listAxe.length, listAxe.join(' | '));

        // Create user with enrolment code
        await p2.getByRole('button', { name: '新建用户' }).click();
        await p2.locator('.cm-admin-editor').getByLabel('用户名').fill('bob');
        await p2.locator('.cm-admin-editor').getByLabel('显示名称').fill('Bob Listener');
        await p2.locator('.cm-admin-editor').getByLabel('密码', { exact: true }).fill('bob-secret-1');
        // an enrolment code is asked for: it takes the admin's own code (a wrong one first)
        if (st.enabled) {
          await p2.locator('.cm-admin-editor').getByLabel('验证码').fill('000000');
          await p2.locator('.cm-admin-editor').getByRole('button', { name: '创建', exact: true }).click();
          await until(async () => (await p2.locator('.cm-admin-editor .cm-login-error:not([hidden])').count()) > 0, 'a wrong code is refused');
          assert((await p2.locator('.cm-admin-row').count()) === 1, 'nobody made with a wrong code');
          assert((await p2.locator('.cm-admin-editor').getByLabel('验证码').inputValue()) === '', 'the code field is emptied after a refusal');
          await p2.locator('.cm-admin-editor').getByLabel('验证码').fill(CODE);
        }
        await p2.locator('.cm-admin-editor').getByRole('button', { name: '创建', exact: true }).click();
        await until(async () => (await p2.locator('.cm-admin-row').count()) === 2, 'new user listed');
        await until(async () => (await p2.locator('.cm-made .cm-secret').count()) && (await p2.locator('.cm-made .cm-secret').textContent()) === 'abcd-efgh-jkmn', 'one-time enrolment code shown');

        // Edit user
        await p2.getByRole('button', { name: '编辑 bob' }).click();
        await p2.locator('.cm-admin-drawer').getByLabel('显示名称').fill('Bob Updated');
        await p2.locator('.cm-admin-drawer').getByRole('button', { name: '保存', exact: true }).click();
        await until(async () => (await p2.locator('.cm-admin-list').textContent()).includes('Bob Updated'), 'updated display name shown');
        if (st.enabled) {
          // making bob an admin, then renaming him and taking the role away again, each take the acting admin's code
          const drawer = p2.locator('.cm-admin-drawer');
          const codeShown = async () => (await drawer.getByLabel('验证码').count()) && (await drawer.getByLabel('验证码').isVisible());
          await p2.getByRole('button', { name: '编辑 bob' }).click();
          assert(!(await codeShown()), 'a code asked for before anything that takes one');
          await drawer.getByRole('switch', { name: '管理员权限' }).click();
          await until(codeShown, 'the code field, making bob an admin');
          await drawer.getByLabel('验证码').fill(CODE);
          await drawer.getByRole('button', { name: '保存', exact: true }).click();
          // the list is read again after a save: the next panel opens once it shows the change
          const bobIsAdmin = async () => (await p2.locator('.cm-admin-row', { hasText: 'Bob Updated' }).locator('.cm-badge-accent').count()) > 0;
          await until(bobIsAdmin, 'bob listed as an admin');
          await p2.getByRole('button', { name: '编辑 bob' }).click();
          assert(!(await codeShown()), 'a code asked for an admin\'s display name');
          await drawer.locator('input[name="edit-username"]').fill('bobby');
          await until(codeShown, 'the code field, renaming an admin');
          await drawer.locator('input[name="edit-username"]').fill('bob');
          await until(async () => !(await codeShown()), 'the code field gone with the old name back');
          await drawer.getByRole('switch', { name: '管理员权限' }).click();
          await until(codeShown, 'the code field, taking the role away');
          await drawer.getByRole('button', { name: '保存', exact: true }).click();
          await until(async () => (await drawer.locator('.cm-login-error:not([hidden])').count()) > 0, 'refused without the code');
          await drawer.getByLabel('验证码').fill(CODE);
          await drawer.getByRole('button', { name: '保存', exact: true }).click();
          await until(async () => (await drawer.count()) === 0 && !(await bobIsAdmin()), 'bob is no admin again');
        }

        // Reset password
        await p2.getByRole('button', { name: '重设密码：bob' }).click();
        await p2.locator('.cm-admin-drawer').getByLabel('新密码', { exact: true }).fill('bob-secret-2');
        if (st.enabled) await p2.locator('.cm-admin-drawer').getByLabel('验证码').fill(CODE);
        await p2.locator('.cm-admin-drawer').getByRole('button', { name: '重设密码', exact: true }).click();
        await until(async () => (await p2.locator('.cm-admin-drawer').count()) === 0, 'password drawer closed');

        // Phone width layout, 44 px to touch & axe check while users are listed
        await phoneFits('admin users');

        // An enrolment code from bob's two-step verification: the admin's own code first
        await p2.getByRole('button', { name: 'bob 的两步验证' }).click();
        await p2.locator('.cm-admin-drawer').getByRole('button', { name: '生成绑定码', exact: true }).click();
        if (st.enabled) {
          await p2.locator('.cm-admin-drawer').getByLabel('验证码').fill(CODE);
          await p2.locator('.cm-admin-drawer').getByRole('button', { name: '生成绑定码', exact: true }).click();
        }
        await until(async () => (await p2.locator('.cm-made .cm-secret').count()) && (await p2.locator('.cm-made .cm-secret').textContent()) === 'qwer-tyui-opas', 'enrolment code shown');

        // Delete user: confirmed in the row's drawer, with the admin's own code
        await p2.getByRole('button', { name: '删除 bob' }).click();
        await sleep(600); // the panel has asked how many playlists bob has
        assert(!(await p2.locator('.cm-admin-drawer').getByRole('combobox', { name: '接收歌单的用户' }).count()) && !(await p2.locator('.cm-admin-drawer .cm-admin-transfer:not([hidden])').count()), 'no picker for a user without playlists');
        if (st.enabled) await p2.locator('.cm-admin-drawer').getByLabel('验证码').fill(CODE);
        await p2.locator('.cm-admin-drawer').getByRole('button', { name: '删除', exact: true }).click();
        await until(async () => (await p2.locator('.cm-admin-row').count()) === 1, 'deleted user removed');
      });
      const tab = name => p2.locator('.cm-admin-nav').getByRole('link', { name, exact: true }).click();
      const endScan = () => { st.scan = { ...st.scan, scanning: false }; st.events.push({ event: 'scanStatus', data: st.scan }); };
      await check('admin overview: six counts, the server, now playing; the tabs in order; a full scan asks first, a quick one does not; the scan bar while it runs (desktop & phone, 0 axe violations)', async () => {
        await app(() => { location.hash = '#/admin'; }, undefined, p2);
        await p2.locator('.cm-admin-overview').waitFor({ timeout: 10000 });
        await until(async () => (await p2.locator('.cm-admin-card').count()) === 6, 'six count cards');
        const tabs = await p2.locator('.cm-admin-tab').allTextContents();
        assert(tabs.join(' · ') === '概览 · 用户 · 缺失文件 · 播放器 · 歌单 · 设置', tabs.join(' · '));
        assert((await p2.locator('.cm-admin-tab[aria-current="page"]').textContent()) === '概览', '#/admin opens the overview');
        const cards = await p2.locator('.cm-admin-card dt').allTextContents();
        assert(cards.join() === '歌曲,专辑,艺人,歌单,用户,缺失文件', `cards: ${cards.join()}`);
        assert((await p2.locator('.cm-admin-totals').textContent()).startsWith('曲库共 '), 'the size and duration line');
        const server = await p2.locator('.cm-admin section[aria-label="服务器"]').textContent();
        for (const word of ['版本', '0.9.0 (test)', '运行时间', '1 天 2 小时', '两步验证', '必须', '播放库', '开启', 'R2 镜像', '关闭']) assert(server.includes(word), `the server section says ${word}: ${server}`);
        assert(!server.includes('mp3'), 'the built-in transcodings are not shown');
        const playing = await p2.locator('.cm-admin section[aria-label="正在播放"]').textContent();
        assert(playing.includes(account.user) && playing.includes('雨 — 某人') && playing.includes('某专辑') && playing.includes('书房电脑') && playing.includes('2 分钟前'), playing);
        const legacy = p2.getByRole('link', { name: '打开旧界面' });
        assert((await legacy.getAttribute('href')).endsWith('/app/'), 'the old interface link goes to /app/');
        await sleep(450); await settle(p2);
        const v = await axe(p2); assert(!v.length, v.join(' | '));
        await snap(p2, 'admin-overview');
        // a quick scan starts at once; the bar shows it until it ends
        await p2.getByRole('button', { name: '快速扫描', exact: true }).click();
        await until(async () => st.scanKinds.at(-1) === 'quick', 'a quick scan asked for');
        assert(!(await p2.getByRole('alertdialog').count()), 'a quick scan asks nothing');
        await until(async () => (await p2.locator('.cm-admin-scanbar:not([hidden])').count()) === 1, 'the scan bar shows', 8000);
        assert((await p2.locator('.cm-admin-scanbar').textContent()).includes('正在扫描'), await p2.locator('.cm-admin-scanbar').textContent());
        assert(await p2.getByRole('button', { name: '全量扫描', exact: true }).isDisabled(), 'no second scan while one runs');
        endScan();
        await until(async () => (await p2.locator('.cm-admin-scanbar[hidden]').count()) === 1, 'the bar goes when the scan ends', 8000);
        // a full one asks first, with the drafted words
        await p2.getByRole('button', { name: '全量扫描', exact: true }).click();
        const dialog = p2.getByRole('alertdialog');
        await dialog.waitFor();
        assert((await dialog.textContent()).includes('全量扫描会重新读取所有歌曲的标签，曲库大时要很久。确定开始吗？'), await dialog.textContent());
        await dialog.getByRole('button', { name: '开始全量扫描' }).click();
        await until(async () => st.scanKinds.at(-1) === 'full', 'a full scan asked for');
        await until(async () => (await p2.locator('.cm-admin-scanbar:not([hidden])').count()) === 1 && (await p2.locator('.cm-admin-scanbar').textContent()).includes('正在全量扫描'), 'the bar says it is a full scan', 8000);
        await phoneFits('admin overview while scanning');
        endScan();
        await until(async () => (await p2.locator('.cm-admin-scanbar[hidden]').count()) === 1, 'the full scan ended', 8000);
        // an event refreshes the overview by itself (nothing on it to lose)
        const users = () => p2.locator('.cm-admin-card').filter({ hasText: '用户' }).locator('dd').textContent();
        const before = Number(await users());
        st.users.push({ id: 'u-eve', userName: 'eve', name: 'Eve', email: '', isAdmin: false, lastLoginAt: null, lastAccessAt: null, createdAt: new Date().toISOString(), updatedAt: new Date().toISOString(), twoFactorEnabled: false, hasPendingEnrolment: false, appPasswordCount: 0, playerCount: 0 });
        st.events.push({ event: 'resourceChanged', data: { resource: 'users', action: 'created', id: 'u-eve' } });
        await until(async () => Number(await users()) === before + 1, 'the overview refreshed on the event', 8000);
        st.users.pop();
        // once the old interface is retired, its link goes
        st.legacyRetired = true;
        await tab('用户');
        await p2.locator('.cm-admin-users').waitFor();
        await tab('概览');
        await p2.locator('.cm-admin-overview').waitFor();
        await sleep(300);
        assert(!(await p2.getByRole('link', { name: '打开旧界面' }).count()), 'no link to a retired old interface');
        st.legacyRetired = false;
      });
      await check('admin missing files: pages, ticking this page, deletes that take a code and wait for a scan, and a CSV of all of them (desktop & phone, 0 axe violations)', async () => {
        await tab('缺失文件');
        await until(async () => (await p2.locator('.cm-admin-missing .cm-admin-row').count()) === 25, 'the first page of missing files');
        assert((await p2.locator('.cm-admin-missing .cm-admin-pager').textContent()).includes('第 1 / 2 页'), 'two pages');
        const row = await p2.locator('.cm-admin-missing .cm-admin-row').first().textContent();
        for (const part of ['Song 01', '/music/Artist 0/Album/01.flac', 'Artist 0', 'Album', 'MB', '最后更新']) assert(row.includes(part), `a row shows ${part}: ${row}`);
        // the ticks are this page's: another page and back, and they are gone
        await p2.getByRole('checkbox', { name: '选择 Song 01' }).check();
        await p2.getByRole('button', { name: '下一页' }).click();
        await until(async () => (await p2.locator('.cm-admin-missing .cm-admin-row').count()) === 5, 'the second page');
        await p2.getByRole('button', { name: '上一页' }).click();
        await until(async () => (await p2.locator('.cm-admin-missing .cm-admin-row').count()) === 25, 'the first page again');
        assert(!(await p2.getByRole('checkbox', { name: '选择 Song 01' }).isChecked()) && await p2.getByRole('button', { name: '删除选中的 0 个' }).isDisabled(), 'a page change clears the ticks');
        // this page only: all of it, then two
        await p2.getByRole('checkbox', { name: '全选本页' }).check();
        assert(await p2.getByRole('button', { name: '删除选中的 25 个' }).isEnabled(), 'the whole page ticked');
        await p2.getByRole('checkbox', { name: '全选本页' }).uncheck();
        await p2.getByRole('checkbox', { name: '选择 Song 01' }).check();
        await p2.getByRole('checkbox', { name: '选择 Song 02' }).check();
        // while a scan runs, no delete, and the reason beside the buttons: an open panel's included
        await p2.getByRole('button', { name: '删除 Song 04' }).click();
        const rowPanel = p2.locator('.cm-admin-missing .cm-admin-drawer');
        await rowPanel.waitFor();
        st.scan = { ...st.scan, scanning: true, scanType: 'quick' }; st.events.push({ event: 'scanStatus', data: st.scan });
        await until(async () => p2.getByRole('button', { name: '删除选中的 2 个' }).isDisabled(), 'deletes off while scanning', 8000);
        assert(await p2.getByRole('button', { name: '全部删除' }).isDisabled(), 'delete all off while scanning');
        assert(await rowPanel.getByRole('button', { name: '删除', exact: true }).isDisabled(), 'an open panel\'s delete off while scanning');
        assert(await p2.getByRole('button', { name: '删除 Song 05' }).isDisabled(), 'the rows\' deletes off while scanning');
        assert((await p2.locator('.cm-admin-scannote').textContent()) === '正在扫描。扫描结束后才能删除缺失文件。', 'the reason is shown');
        endScan();
        await until(async () => p2.getByRole('button', { name: '删除选中的 2 个' }).isEnabled(), 'deletes back after the scan', 8000);
        assert(await rowPanel.getByRole('button', { name: '删除', exact: true }).isEnabled(), 'the panel\'s delete back after the scan');
        await rowPanel.getByRole('button', { name: '取消' }).click();
        await p2.getByRole('button', { name: '删除选中的 2 个' }).click();
        const editor = p2.locator('.cm-admin-missing .cm-admin-editor');
        const asked = box => until(async () => !/正在载入/.test(await box.textContent()), 'what the delete asks for is loaded'); // (a code, or a password)
        await asked(editor);
        assert((await editor.textContent()).includes('删除选中的 2 条缺失记录？它们的播放次数和收藏会一起删除，无法恢复。'), await editor.textContent());
        assert((await editor.textContent()).includes('输入你的两步验证码（6 位）以确认。'), 'the code is asked for');
        await editor.getByLabel('验证码').fill('000000');
        await editor.getByRole('button', { name: '删除', exact: true }).click();
        await until(async () => (await editor.locator('.cm-login-error:not([hidden])').count()) === 1, 'a wrong code is refused');
        assert(st.missing.length === 30, 'nothing deleted with a wrong code');
        await editor.getByLabel('验证码').fill(CODE);
        await editor.getByRole('button', { name: '删除', exact: true }).click();
        await until(async () => st.missing.length === 28 && !st.missing.some(x => x.id === 'm1' || x.id === 'm2'), 'the two ticked deleted');
        await until(async () => (await p2.locator('.cm-admin-missing .cm-admin-count').textContent()) === '共 28 个缺失文件', 'the count follows');
        await sleep(2000); // the stream (asked again each second here) has brought the events of that delete
        assert(!(await p2.getByRole('button', { name: '有更新，点此刷新' }).isVisible()), 'the page\'s own delete raises no updates bar');
        // a search narrows the list, not what "delete all" counts (and deletes)
        await p2.getByRole('searchbox', { name: '搜索路径、标题、艺人或专辑' }).fill('Artist 0');
        await until(async () => (await p2.locator('.cm-admin-missing .cm-admin-count').textContent()) === '共 9 个缺失文件', 'the search narrows the list');
        await p2.getByRole('button', { name: '全部删除' }).click();
        await until(async () => (await p2.locator('.cm-admin-missing .cm-admin-editor').textContent()).includes('删除全部 28 条缺失记录？'), 'delete all counts all of them, not the search');
        await p2.locator('.cm-admin-missing .cm-admin-editor').getByRole('button', { name: '取消' }).click();
        await p2.getByRole('searchbox', { name: '搜索路径、标题、艺人或专辑' }).fill('');
        await until(async () => (await p2.locator('.cm-admin-missing .cm-admin-count').textContent()) === '共 28 个缺失文件', 'the whole list again');
        // one, from its row
        await p2.getByRole('button', { name: '删除 Song 03' }).click();
        const drawer = p2.locator('.cm-admin-missing .cm-admin-drawer');
        await asked(drawer);
        assert((await drawer.textContent()).includes('从曲库中删除“Song 03”？文件已经不在了，删除后它的播放次数和收藏也会一起删除，无法恢复。'), await drawer.textContent());
        await sleep(300); await settle(p2);
        const open = await axe(p2); assert(!open.length, open.join(' | '));
        await snap(p2, 'admin-missing');
        await drawer.getByLabel('验证码').fill(CODE);
        await drawer.getByRole('button', { name: '删除', exact: true }).click();
        await until(async () => st.missing.length === 27, 'the one deleted');
        // the CSV has every missing file, whatever is searched for
        const [file] = await Promise.all([p2.waitForEvent('download'), p2.getByRole('button', { name: '导出 CSV' }).click()]);
        const two = n => String(n).padStart(2, '0'), d = new Date();
        assert(file.suggestedFilename() === `sonus-缺失文件-${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}.csv`, file.suggestedFilename());
        const csv = (await readFile(await file.path(), 'utf8')).split('\r\n');
        assert(csv[0] === '﻿路径,标题,艺人,专辑,大小,最后更新,时长,格式', JSON.stringify(csv[0]));
        assert(csv.filter(Boolean).length === 28, `a header and 27 rows: ${csv.length}`);
        assert(csv.some(line => line.includes(",'=cmd,")), 'a formula-like title stays text');
        await phoneFits('admin missing files');
        // all of them
        await p2.getByRole('button', { name: '全部删除' }).click();
        await asked(editor);
        assert((await editor.textContent()).includes('删除全部 27 条缺失记录？它们的播放次数和收藏会一起删除，无法恢复。'), await editor.textContent());
        await editor.getByLabel('验证码').fill(CODE);
        await editor.getByRole('button', { name: '删除', exact: true }).click();
        await until(async () => st.missing.length === 0 && (await p2.locator('.cm-admin-missing').textContent()).includes('没有缺失文件。'), 'all deleted');
      });
      await check('admin players: the last active first; IP and User-Agent in the details only; clearing a transcoding limit asks nothing; delete (desktop & phone, 0 axe violations)', async () => {
        await tab('播放器');
        await until(async () => (await p2.locator('.cm-admin-players .cm-admin-row').count()) === 2, 'two players');
        const first = await p2.locator('.cm-admin-players .cm-admin-row').first().textContent();
        for (const part of ['书房电脑', `@${account.user}`, 'Sonus', '最后活跃', '转码：mp3 audio，最高 192 kbps']) assert(first.includes(part), `the row shows ${part}: ${first}`);
        assert(!first.includes('192.168.1.20') && !first.includes('Mozilla'), 'no IP or User-Agent in the row');
        await p2.getByRole('button', { name: '书房电脑 的详情' }).click();
        const drawer = p2.locator('.cm-admin-players .cm-admin-drawer');
        assert((await drawer.textContent()).includes('192.168.1.20') && (await drawer.textContent()).includes('Mozilla/5.0'), 'IP and User-Agent in the details');
        await sleep(300); await settle(p2);
        const v = await axe(p2); assert(!v.length, v.join(' | '));
        await snap(p2, 'admin-players');
        const study = () => st.players.find(x => x.id === 'p1');
        // another admin's change: the notice, which the page's own write that follows does not take away
        const bar = p2.getByRole('button', { name: '有更新，点此刷新' });
        st.events.push({ event: 'resourceChanged', data: { resource: 'players', action: 'updated', id: 'p2' } });
        await until(async () => bar.isVisible(), 'another admin\'s change shows the bar', 8000);
        await drawer.getByRole('switch', { name: '上报真实文件路径' }).click();
        await until(async () => study().reportRealPath === true, 'report real paths turned on');
        await sleep(1500);
        assert(await bar.isVisible(), 'the notice stays through the page\'s own write');
        await bar.click();
        await until(async () => !(await bar.isVisible()), 'refreshed, the bar goes');
        await drawer.getByRole('button', { name: '清除转码限制' }).click();
        await until(async () => study().transcodingId === '' && study().maxBitRate === 0, 'the limit cleared');
        assert(!(await p2.getByRole('alertdialog').count()), 'no second question');
        await until(async () => (await p2.locator('.cm-admin-players .cm-admin-row').first().textContent()).includes('没有转码限制'), 'the row says so');
        await sleep(2000); // the stream has brought that write's own event
        assert(!(await bar.isVisible()), 'the page\'s own write raises no bar');
        await phoneFits('admin players');
        await p2.getByRole('button', { name: '删除 Den TV' }).click();
        assert((await p2.locator('.cm-admin-players .cm-admin-drawer').textContent()).includes('删除播放器“Den TV”？这台设备下次连接时会重新出现，设置会恢复默认。'), 'the drafted words');
        await p2.locator('.cm-admin-players .cm-admin-drawer').getByRole('button', { name: '删除', exact: true }).click();
        await until(async () => st.players.length === 1 && (await p2.locator('.cm-admin-players .cm-admin-row').count()) === 1, 'deleted');
      });
      await check('admin playlists: the file path in the panel; a new owner; M3U8; deleting one from a file says it comes back; a user deleted with their playlists given away first (0 axe violations)', async () => {
        st.users.push({ id: 'u9', userName: 'carol', name: 'Carol', email: '', isAdmin: false, lastLoginAt: null, lastAccessAt: null, createdAt: new Date().toISOString(), updatedAt: new Date().toISOString(), twoFactorEnabled: false, hasPendingEnrolment: false, appPasswordCount: 0, playerCount: 0 });
        await tab('歌单');
        await until(async () => (await p2.locator('.cm-admin-playlists .cm-admin-row').count()) === 3, 'three playlists');
        const rows = await p2.locator('.cm-admin-playlists .cm-admin-row').allTextContents();
        const imported = rows.find(r => r.includes('Imported'));
        for (const part of ['同步', `拥有者 ${account.user}`, '40 首', '更新于']) assert(imported.includes(part), `the row shows ${part}: ${imported}`);
        assert(!imported.includes('/music/playlists'), 'the path is not in the row');
        assert(rows.find(r => r.includes('Recently added')).includes('智能歌单'), 'smart playlists have a badge');
        assert(rows.find(r => r.includes('Road trip')).includes('公开'), 'public ones say so');
        // the owner, changed in the panel
        await p2.getByRole('button', { name: '编辑 Imported' }).click();
        const drawer = p2.locator('.cm-admin-playlists .cm-admin-drawer');
        assert((await drawer.textContent()).includes('/music/playlists/imported.m3u'), 'the path in the panel');
        await drawer.getByRole('combobox', { name: '拥有者' }).click();
        await p2.getByRole('option', { name: 'Carol (@carol)' }).click();
        await sleep(300); await settle(p2);
        const v = await axe(p2); assert(!v.length, v.join(' | '));
        await drawer.getByRole('button', { name: '保存', exact: true }).click();
        await until(async () => st.playlists.find(x => x.id === 'pl2').ownerId === 'u9', 'given to carol');
        const [file] = await Promise.all([p2.waitForEvent('download'), p2.getByRole('button', { name: '导出 M3U8 · Road trip' }).click()]);
        assert(file.suggestedFilename() === 'Road trip.m3u8' && (await readFile(await file.path(), 'utf8')).startsWith('#EXTM3U'), file.suggestedFilename());
        await p2.getByRole('button', { name: '删除 Recently added' }).click();
        const words = await p2.locator('.cm-admin-playlists .cm-admin-drawer').textContent();
        assert(words.includes('删除歌单“Recently added”？只删除歌单，曲库里的歌曲不受影响。') && words.includes('这个歌单来自文件 /music/playlists/recent.nsp：文件还在的话，下次全量扫描会把它重新导入。'), words);
        await p2.locator('.cm-admin-playlists .cm-admin-drawer').getByRole('button', { name: '删除', exact: true }).click();
        await until(async () => !st.playlists.some(x => x.id === 'pl3'), 'deleted');
        await phoneFits('admin playlists');
        // carol, who now has five playlists: four to give away, and a smart one whose rules cannot be read
        const day = new Date().toISOString(), mine = (id, name, extra = {}) => ({ id, name, comment: '', ownerId: 'u9', ownerName: 'carol', public: false, songCount: 3, duration: 600, size: 1, path: '', sync: false, isSmart: false, createdAt: day, updatedAt: day, ...extra });
        st.playlists.push(mine('pl4', 'Carol mix 1'), mine('pl6', 'Carol mix 2'), mine('pl7', 'Carol mix 3'), mine('pl5', 'Carol smart', { isSmart: true, unreadable: true }));
        const owned = () => st.playlists.filter(x => x.ownerId === 'u9').length;
        const carolThere = () => st.users.some(u => u.id === 'u9');
        const userDrawer = p2.locator('.cm-admin-users .cm-admin-drawer');
        const toastSays = text => until(async () => (await p2.locator('.ui-toast').filter({ hasText: text }).count()) > 0, `a toast says ${text}`, 8000);
        const openCarol = async n => {
          await p2.getByRole('button', { name: '删除 carol' }).click();
          await until(async () => (await userDrawer.textContent()).includes(`carol 有 ${n} 个歌单，删除用户时会一起删除。可以先转给：`), `her ${n} playlists counted`);
          await userDrawer.getByRole('combobox', { name: '接收歌单的用户' }).click();
          await p2.getByRole('option', { name: account.user, exact: true }).click();
          if (st.enabled) await userDrawer.getByLabel('验证码').fill(CODE);
        };
        let release = null;
        const hold = () => { st.patchGate = new Promise(resolve => { release = resolve; }); };
        const letGo = () => { st.patchGate = null; release?.(); };
        // an admin without two-step verification, where it is required: nothing is given away for a delete that will be refused
        st.enabled = false;
        await tab('概览'); await p2.locator('.cm-admin-overview').waitFor();
        await tab('用户'); await p2.locator('.cm-admin-users').waitFor();
        await openCarol(5);
        await userDrawer.getByRole('button', { name: '删除', exact: true }).click();
        await until(async () => (await userDrawer.locator('.cm-login-error').textContent()).includes('这个服务器要求两步验证，你的账号还没有设置'), 'the delete is refused before anything is given away');
        assert(owned() === 5 && carolThere(), 'nothing given away');
        st.enabled = true;
        await tab('概览'); await p2.locator('.cm-admin-overview').waitFor();
        await tab('用户'); await p2.locator('.cm-admin-users').waitFor();
        // 取消 part-way: the one on its way goes, the rest stay, carol stays, and the toast says how many went
        hold();
        await openCarol(5);
        await userDrawer.getByRole('button', { name: '删除', exact: true }).click();
        await until(async () => (await userDrawer.textContent()).includes('正在转歌单：1 / 5'), 'the transfer under way');
        await userDrawer.getByRole('button', { name: '取消' }).click();
        letGo();
        await toastSays(`已把 1 个歌单转给“${account.user}”，用户没有删除。`);
        await sleep(1500);
        assert(owned() === 4 && carolThere(), `cancelled: one went (${5 - owned()}), carol stays`);
        // the toast is the only record of it with the panel gone: a warning, which stays until it is dismissed (#80);
        // dismissed here, so the next one is told apart
        const stayed = p2.locator('.ui-toast').filter({ hasText: '用户没有删除' });
        await sleep(6000);
        assert((await stayed.count()) === 1, 'the cancel\'s warning stays');
        await stayed.locator('button[data-icon-only]').click();
        await until(async () => !(await stayed.count()), 'the warning dismissed');
        // the updates bar during a transfer: the refreshed list's panel is a new one, and the old one stops
        hold();
        await openCarol(4);
        await userDrawer.getByRole('button', { name: '删除', exact: true }).click();
        await until(async () => (await userDrawer.textContent()).includes('正在转歌单：1 / 4'), 'the transfer under way again');
        st.events.push({ event: 'resourceChanged', data: { resource: 'users', action: 'updated', id: 'u1' } });
        const bar = p2.getByRole('button', { name: '有更新，点此刷新' });
        await until(async () => bar.isVisible(), 'the bar shows during the transfer', 8000);
        await bar.click();
        letGo();
        await until(async () => (await p2.locator('.ui-toast').filter({ hasText: `已把 1 个歌单转给“${account.user}”，用户没有删除。` }).count()) >= 1, 'the second stop is said too', 8000);
        await sleep(1500);
        assert(owned() === 3 && carolThere(), `refreshed: one went (${4 - owned()}), carol stays`);
        await userDrawer.getByRole('button', { name: '取消' }).click();
        // the write limit stops it after one: said, lastingly, with what is left (measured at phone width, picker and all)
        await openCarol(3);
        await phoneFits('the users page with a delete panel and its picker');
        const note = userDrawer.locator('.cm-admin-transfer-note');
        st.patchBudget = 1;
        await userDrawer.getByRole('button', { name: '删除', exact: true }).click();
        await until(async () => (await note.isVisible()) && (await note.textContent()) === `已把 1 个歌单转给“${account.user}”，用户还没删除。`, 'a stop part-way says how many went');
        assert((await userDrawer.locator('.cm-login-error').textContent()).includes('请求太频繁'), 'and why it stopped');
        assert(carolThere(), 'carol is not deleted');
        await until(async () => (await userDrawer.textContent()).includes('carol 有 2 个歌单'), 'what is left is counted again');
        delete st.patchBudget;
        // the smart one whose rules cannot be read: the last one that can goes, it stays, and that is said once
        await userDrawer.getByLabel('验证码').fill(CODE);
        await userDrawer.getByRole('button', { name: '删除', exact: true }).click();
        await until(async () => (await note.textContent()) === `已把 2 个歌单转给“${account.user}”，用户还没删除。有 1 个智能歌单的规则读不出来，转不过去，删除用户时会一起删除。再点一次“删除”就删除。`, 'an unreadable smart playlist is said, and nothing deleted yet');
        assert(carolThere() && owned() === 1, 'carol and her unreadable playlist stay');
        // a wrong code: the user stays, and the line says what went
        await userDrawer.getByLabel('验证码').fill('000000');
        await userDrawer.getByRole('button', { name: '删除', exact: true }).click();
        await until(async () => (await note.textContent()) === `已把 2 个歌单转给“${account.user}”，用户还没删除。` && (await userDrawer.locator('.cm-login-error').textContent()).includes('验证码不正确'), 'a wrong code after the transfer is said, with the count');
        assert(carolThere(), 'carol is not deleted with a wrong code');
        await userDrawer.getByLabel('验证码').fill(CODE);
        await userDrawer.getByRole('button', { name: '删除', exact: true }).click();
        await until(async () => !carolThere(), 'carol deleted');
        assert(['pl2', 'pl4', 'pl6', 'pl7'].every(id => st.playlists.find(x => x.id === id)?.ownerId === 'u1'), 'her playlists were given away first, and stayed');
        assert(!st.playlists.some(x => x.id === 'pl5'), 'the unreadable one went with her');
      });
      await check('admin settings: everything, or the changed only; each with its variable; secrets only set or not (desktop & phone, 0 axe violations)', async () => {
        await tab('设置');
        await until(async () => (await p2.locator('.cm-admin-setting').count()) === 5, 'five settings');
        const text = await p2.locator('.cm-admin').textContent();
        for (const part of ['这里只能查看。要修改，请在 Unraid 的容器设置（环境变量）或 navidrome.toml 里改，然后重启容器。', '定时扫描', 'ND_SCANNER_SCHEDULE', '@every 24h', '环境变量', '密码加密密钥', 'ND_PASSWORDENCRYPTIONKEY', '已配置', '配置文件', 'SONUS_R2_BUCKET', '未配置', '默认']) assert(text.includes(part), `the settings show ${part}`);
        await sleep(300); await settle(p2);
        const v = await axe(p2); assert(!v.length, v.join(' | '));
        await snap(p2, 'admin-settings');
        await p2.getByRole('switch', { name: '只看改过的' }).click();
        await until(async () => (await p2.locator('.cm-admin-setting').count()) === 2, 'the changed only: the schedule and the key');
        await phoneFits('admin settings');
      });
      await check('admin pages: another admin\'s change shows a bar to refresh with, not a refresh', async () => {
        await tab('用户');
        await until(async () => (await p2.locator('.cm-admin-users .cm-admin-row').count()) === 1, 'one user');
        st.users.push({ id: 'u10', userName: 'dave', name: 'Dave', email: '', isAdmin: false, lastLoginAt: null, lastAccessAt: null, createdAt: new Date().toISOString(), updatedAt: new Date().toISOString(), twoFactorEnabled: false, hasPendingEnrolment: false, appPasswordCount: 0, playerCount: 0 });
        st.events.push({ event: 'resourceChanged', data: { resource: 'users', action: 'created', id: 'u10' } });
        const bar = p2.getByRole('button', { name: '有更新，点此刷新' });
        await until(async () => bar.isVisible(), 'the bar shows', 8000);
        assert((await p2.locator('.cm-admin-users .cm-admin-row').count()) === 1, 'not refreshed by itself');
        await bar.click();
        await until(async () => (await p2.locator('.cm-admin-users .cm-admin-row').count()) === 2, 'refreshed when asked');
        assert(!(await bar.isVisible()), 'the bar goes');
      });
      await cx2.close();
      await check('a server without accounts: the sign-in page makes its first admin, and signs in (0 axe violations)', async () => {
        const { cx, p } = await fresh();
        const st4 = { firstTime: true, enabled: false, mode: 'optional' };
        await standIn(p, st4);
        const first = p.getByRole('heading', { name: '初始化服务器' });
        const reachFirst = async () => {
          await p.locator('.cm-login').waitFor();
          // a page that knows its server asks it at once; otherwise once the address is typed
          if (!(await first.waitFor({ timeout: 3000 }).then(() => true, () => false))) {
            await p.getByLabel('服务器地址').fill(server);
            await p.getByLabel('服务器地址').press('Tab');
            await first.waitFor({ timeout: 10000 });
          }
        };
        await p.goto(`${site}/?theme=dark#/`);
        await reachFirst();
        // back is back: the sign-in form, not the first admin's again
        await p.getByRole('button', { name: '返回' }).click();
        await p.getByRole('heading', { name: '连接你的音乐服务器' }).waitFor();
        await sleep(1500);
        assert(!(await first.count()), 'back to the sign-in form, it stays there');
        await p.reload();
        await reachFirst();
        assert((await p.locator('.cm-login').textContent()).includes('这台服务器还没有账号。先创建一个管理员账号。'), 'the drafted words');
        const v = await axe(p); assert(!v.length, v.join(' | '));
        await snap(p, 'first-admin');
        await p.getByLabel('用户名').fill(account.user);
        await p.getByLabel('密码', { exact: true }).fill('first-secret');
        await p.getByLabel('再输一次密码').fill('another');
        await p.getByRole('button', { name: '创建管理员' }).click();
        await until(async () => (await p.locator('.cm-login-error:not([hidden])').textContent()) === '两次输入的密码不一样。', 'the two passwords must match');
        assert(!st4.createdAdmin, 'nothing made');
        await p.getByLabel('再输一次密码').fill('first-secret');
        await p.getByRole('button', { name: '创建管理员' }).click();
        await p.waitForFunction(() => window.__ready === true, null, { timeout: 60000 });
        assert(st4.createdAdmin === account.user && st4.firstTime === false, 'the first admin was made');
        await cx.close();
      });
      await check('a server of phase 6 step 1 only (no sonusAdmin): the admin area is its users page, as before, and asks for no event stream', async () => {
        const { cx, p } = await fresh();
        const st5 = { noAdminExtension: true, isAdmin: true, enabled: false, mode: 'optional' };
        await standIn(p, st5);
        await p.goto(`${site}/?theme=dark#/`);
        await p.locator('.cm-login').waitFor();
        await signIn(p, ACCOUNT_PW);
        await p.waitForFunction(() => window.__ready === true, null, { timeout: 60000 });
        await app(() => { location.hash = '#/admin'; }, undefined, p);
        await p.getByRole('heading', { name: '确认是你' }).waitFor();
        await p.getByLabel('密码', { exact: true }).fill(ACCOUNT_PW);
        await p.getByRole('button', { name: '继续', exact: true }).click();
        await p.locator('.cm-admin-users').waitFor({ timeout: 10000 });
        await until(async () => (await p.locator('.cm-admin-users .cm-admin-row').count()) === 1, 'the users listed');
        const tabs = await p.locator('.cm-admin-tab').allTextContents();
        assert(tabs.join() === '用户', `tabs: ${tabs.join()}`);
        await sleep(1500);
        assert(!st5.eventsAsked, 'no event stream asked for');
        assert(!(await p.locator('.cm-admin-scanbar:not([hidden])').count()), 'no scan bar');
        await cx.close();
      });
    }
  }

  // ---------------------------------------------------------------- every view in seven layouts
  const lp = await context.newPage();
  watch(lp);
  for (const L of layouts ? LAYOUTS : []) {
    let bad = 0;
    await lp.setViewportSize({ width: L.w, height: L.h });
    await lp.goto(`${site}/?${L.q}#/`);
    await lp.waitForFunction(() => window.__ready === true, null, { timeout: 30000 });
    await sleep(400);
    if (!real) { await app(al => __app.playContext('album', al, { trackId: __app.lib.albums.get(al).trackIds[2] }), cat.playable.id, lp); await sleep(500); await app(() => __app.adapter.pause(), undefined, lp); }
    for (const hash of ROUTES.filter(h => !real || !/al0|pl1|ar5|Jazz/.test(h))) {
      await lp.evaluate(h => { location.hash = h; }, hash);
      await sleep(450); await settle(lp);
      const overflow = await lp.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      if (overflow > 0) { bad++; failed++; console.log(`  ✗ ${L.id} ${hash}: page overflows by ${overflow}px`); }
      for (const v of await axe(lp)) { bad++; failed++; console.log(`  ✗ ${L.id} ${hash}: axe ${v}`); }
      if (shots) await lp.screenshot({ path: join(out, `${engine}-${L.id}-${hash.replace(/[#/%]+/g, '_') || 'home'}.png`) });
    }
    console.log(`  ${bad ? '✗' : '✓'} ${L.id}: ${ROUTES.length} views${bad ? `, ${bad} failures` : ''}`);
  }
  // 50 route changes leave no growing nodes or layers
  const count = () => lp.evaluate(() => ({ nodes: document.getElementsByTagName('*').length, layers: document.querySelectorAll('.ui-portal > *, [data-layer]').length }));
  const tour = async n => { for (let i = 0; i < n; i++) for (const h of ROUTES) { await lp.evaluate(x => { location.hash = x; }, h); await sleep(110); } await lp.evaluate(() => { location.hash = '#/'; }); await sleep(500); };
  await lp.setViewportSize({ width: 1280, height: 800 });
  if (layouts) { await tour(2); } const a = await count(); if (layouts) await tour(3); const b = await count();
  if (!layouts) { /* not run */ } else if (b.nodes > a.nodes * 1.05 || b.layers > a.layers) { failed++; console.log(`  ✗ teardown: nodes ${a.nodes} → ${b.nodes}, layers ${a.layers} → ${b.layers}`); }
  else console.log(`  ✓ teardown: nodes ${a.nodes} → ${b.nodes}, layers ${a.layers} → ${b.layers}`);
  await lp.close();

  await check('signing out forgets the sign-in and shows the sign-in page', async () => {
    await page.bringToFront();
    await app(() => { location.hash = '#/settings'; }); await sleep(700);
    await page.getByRole('button', { name: '退出登录' }).click();
    await page.locator('[role="alertdialog"], [role="dialog"]').getByRole('button', { name: '退出登录' }).click(); // asked first (W6)
    await page.locator('.cm-login').waitFor({ timeout: 10000 });
    assert(!(await app(() => localStorage.getItem('sonus.login'))), 'sign-in still kept');
  });
  for (const e of errors) { failed++; console.log(`  ✗ console: ${e}`); }
  await browser.close();
}
await target?.stop();
pages?.stop();
console.log(`${failed ? `\n${failed} failures` : '\nall passed'}${skipped ? ` (${skipped} skipped: this server's library has nothing for them)` : ''}`);
process.exit(failed ? 1 : 0);
