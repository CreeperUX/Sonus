// Pictures of every page, panel, menu and dialog in both themes, and the contrast of every text and icon on them, measured
// on what the window drew (the E2E channel's "contrast"): 4.5 for text, 3 for large text and icons (docs/experience/
// README.md, D3); and what is smaller to click than 28 px. Silent and isolated like acceptance.mjs: a hidden, muted instance with its own data, the demo server.
// Pictures: .work/shots/<theme>-<name>.png. Exits with 1 when something has too little contrast.
// Usage: node tools/e2e/pages.mjs [--arch=x64|ARM64] [--no-build] [--theme=dark|light] [--only=home,settings,…]
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { build, TestApp, startDemoServer, sleep, exeFor, forgetCredential } from './e2e.mjs';

const arg = name => process.argv.find(a => a.startsWith(`--${name}=`))?.slice(name.length + 3);
const arch = arg('arch') ?? (process.arch === 'arm64' ? 'ARM64' : 'x64');
const themes = arg('theme') ? [arg('theme')] : ['dark', 'light'];
const only = arg('only')?.split(',');
if (!process.argv.includes('--no-build')) { const b = build(arch); console.log(b.line, b.problems.join('\n')); if (!b.ok) process.exit(1); }

const THEME = { dark: 1, light: 2 }; // ThemeChoice, as settings.json keeps it
const low = [];

for (const theme of themes) {
  forgetCredential();
  const server = await startDemoServer();
  const app = new TestApp(`pages-${theme}`, { demo: server.url, exe: exeFor(arch), env: { SONUS_DEVICE_NAME: '书房' } });
  mkdirSync(app.data, { recursive: true });
  writeFileSync(join(app.data, 'settings.json'), JSON.stringify({ Theme: THEME[theme] }));
  let second = null;
  /** One picture, and what is too pale in it. */
  const take = async (name, from = app) => {
    if (only && !only.includes(name)) return;
    await from.shot(`${theme}-${name}`);
    const r = await from.send('contrast', 30000);
    if (r.startsWith('error')) { console.log(`  ${name}: ${r}`); return; }
    const [measured, ...pale] = r.split('\u001e');
    const found = [...pale, ...(await from.send('audit', 30000)).split('\u001e').filter(p => p.startsWith('small'))];
    console.log(`  ${name}: ${found.length === 0 ? '✓' : `${found.length} ✗`} (${measured})`);
    for (const f of found) { console.log(`      ${f}`); low.push(`${theme} ${name}: ${f}`); }
  };
  const page = async (route, name, wait = 1100) => { await app.send(`nav ${route}`); await sleep(wait); await take(name); };
  const popup = async (open, name) => { await open(); await app.until(async () => Number(await app.send('popups')) > 0, name, 5000); await sleep(500); await take(name); };
  const close = async () => { await app.send('closepopups'); await sleep(300); };
  console.log(theme);
  try {
    await app.start();
    await app.until(async () => (await app.names()).some(n => n.startsWith('服务器地址 [')), 'login page');
    await app.send('set 服务器地址=http://music.example.com'); await sleep(600); // with the warning about plain HTTP
    await take('login');
    await app.send(`set 服务器地址=${server.url}`);
    await app.invoke('在浏览器中登录'); await sleep(1500); await take('login-browser');
    await app.invoke('取消在浏览器中登录'); await sleep(500);
    await app.invoke('使用本机的演示服务器');
    await app.until(async () => (await app.send('ready')) === 'yes', 'ready', 30000);
    await sleep(2000); await take('nothing-playing');

    await app.send('do play album al5 2'); await app.until(async () => (await app.state()).engine === 'Playing', 'playing', 15000);
    await app.send('do seek 41');
    app.printWindow(`${theme}-window`); // with the window buttons
    await page('home', 'home', 2000);
    await app.send('scroll 60'); await sleep(500); await take('home-lower');
    await page('album:al5', 'album-playing', 1800);
    await page('album:al0', 'album');
    await page('playlist:liked', 'liked');
    await page('playlist:library', 'library');
    await page('playlist:pl1', 'playlist', 1600);
    await page('playlist:pl5', 'playlist-readonly');
    await page('artist:ar5', 'artist', 1600);
    await page('search:', 'genres', 1600);
    await page('search:夜', 'search', 2200);
    // the song that plays, on a tinted page, in every state of its row
    await app.send('do playsearch 夜'); await app.until(async () => (await app.state()).context?.Kind === 'search', 'the results playing', 10000); await sleep(1200);
    for (const state of ['Normal', 'PointerOver', 'Selected', 'PointerOverSelected']) { await app.send(`row 0 ${state}`); await sleep(400); await take(`search-row-${state}`); }
    await app.send('row 0 Normal');
    await app.send('do play album al5 2'); await app.until(async () => (await app.state()).context?.Id === 'al5', 'the album again', 10000); await app.send('do seek 41');
    await page('genre:Jazz', 'genre');
    await page('shelf:added', 'shelf', 1600);
    await page('lyrics', 'lyrics', 1600);
    for (const [at, n] of [[0, 1], [34, 2], [67, 3], [100, 4]]) { await app.send('nav settings'); await sleep(700); await app.send(`scroll ${at}`); await sleep(500); await take(`settings-${n}`); }

    await app.send('nav album:al0'); await sleep(900);
    await app.invoke('播放队列'); await sleep(900); await take('queue');
    await app.invoke('在其他设备上播放'); await sleep(900); await take('devices');
    await app.invoke('在其他设备上播放'); await sleep(900);

    const song = (await app.names()).find(n => n.endsWith(' 的更多选项 [Button]') && !n.startsWith('雾中山脉'))?.replace(' [Button]', '');
    await popup(() => app.invoke(song), 'menu');
    await app.invoke('加入歌单'); await sleep(500); await take('submenu'); await close();
    await popup(() => app.invoke('排序'), 'sort'); await close();
    await popup(async () => { await app.invoke(song); await sleep(400); await app.invoke('属性'); }, 'properties'); await app.invoke('关闭'); await sleep(400);
    await app.send('nav playlist:pl1'); await sleep(900);
    await popup(async () => { await app.invoke('深夜写代码 的更多选项'); await sleep(400); await app.invoke('重命名'); await sleep(500); await app.send('set 名称=深夜写代码'); }, 'rename'); await app.invoke('取消'); await sleep(400);
    await popup(async () => { await app.invoke('深夜写代码 的更多选项'); await sleep(400); await app.invoke('删除歌单'); }, 'delete'); await app.invoke('取消'); await sleep(400);

    // a toast of each kind: a remark, one with something to do, an error (the server gone, its pill in the top bar)
    await app.invoke('深夜写代码 的更多选项'); await sleep(400); await app.invoke('加入播放队列'); await sleep(400);
    await server.offline(true); await app.send('do refresh'); await app.until(async () => (await app.state()).online === false, 'offline', 15000); await sleep(700);
    await take('offline');
    await server.offline(false); await app.invoke('未连接到服务器，点击重新连接'); await app.until(async () => (await app.state()).online === true, 'online', 15000);

    // another device plays: the amber strip, the devices with one to choose
    await app.send('do play album al5 2'); await app.until(async () => (await app.state()).engine === 'Playing', 'playing again', 15000);
    second = new TestApp(`pages-${theme}-2`, { demo: server.url, exe: exeFor(arch), env: { SONUS_DEVICE_NAME: '客厅' } });
    mkdirSync(second.data, { recursive: true });
    writeFileSync(join(second.data, 'settings.json'), JSON.stringify({ Theme: THEME[theme] }));
    await second.start();
    await second.until(async () => (await second.send('ready')) === 'yes', 'the second device', 30000);
    await second.until(async () => (await second.texts()).includes('正在「书房」上播放'), 'the strip', 10000);
    await second.invoke('正在「书房」上播放，选择设备'); await sleep(1500); await take('elsewhere', second);
    await second.send('resize 1500 1100'); await sleep(1500); await take('narrow', second);
  } catch (e) { console.log(`  ✗ ${e.message}`); low.push(`${theme}: ${e.message}`); }
  finally { await second?.stop().catch(() => {}); await app.stop().catch(() => {}); server.stop(); forgetCredential(); }
}
console.log(low.length === 0 ? '\nEvery text and icon has its contrast.' : `\n${low.length} to look at`);
process.exit(low.length === 0 ? 0 : 1);
