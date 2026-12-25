// What the sample can show: pages, panels, menus, dialogs and states. The page around the frame (sample.js) reads the names,
// the forms that have it, and which rules of ../README.md it is an example of; the frame (frame.js) does it.
//
//   id, title     its name in the address (#id) and in the list
//   forms         the forms that have it (default: all three)
//   rules         ids in README.md; a rule that no scene names is listed under "其余规则" by itself
//   sizes         ids of SIZES below, measured in the frame
//   see           what is on the screen once it is there: a selector, and words in it (or other words: any of them)
//   boot          what the frame starts with: 'signed-out', or prepare(world) before the client starts. Such a scene, and
//                 the one after it, start the frame again; every other scene goes on in the one that is there
//   run(k)        what is done in the frame, with the kit of frame.js
export const FORMS = { desktop: '电脑', tablet: '平板', phone: '手机' };

const PLAYER = '.ui-ws-end, .cm-now';
const LIST = '.cm-view .ui-tracklist .ui-tr:not(.ui-tr-head, .ui-tr-group)';
/** The value of values.json, what to look for in the frame, and which side of it. */
export const SIZES = {
  topBar: { value: 'size.topBar', find: '.ui-ws-top', side: 'height' },
  playbackBar: { value: 'size.playbackBar', find: '.cm-bar', side: 'height' },
  pageEdge: { value: 'space.pageEdge', find: '.cm-view .cm-pad, .cm-view .cm-body', side: 'paddingLeft' },
  panelCorner: { value: 'corner.panel', find: '.ui-ws-main', side: 'borderTopLeftRadius', forms: ['desktop', 'tablet'] },
  pageCover: { value: 'size.pageCover', find: '.cm-hero .cm-hero-art, .cm-hero-art', side: 'width' },
  artistCover: { value: 'size.artistCover', find: '.cm-view .cm-hero-art', side: 'width', not: 'web' }, // (the browser has the artist's picture across the page)
  songRow: { value: 'size.songRow', find: LIST, side: 'height' },
  songCover: { value: 'size.songCover', find: `${LIST} .ui-track-art`, side: 'width' },
  queueRow: { value: 'size.queueRow', find: '.ui-queue .ui-tr:not(.ui-tr-head, .ui-tr-group)', side: 'height' },
  libraryRow: { value: 'size.libraryRow', find: '.cm-lib .ui-mcard', side: 'height' },
};

/** What the values of values.json are called here (their `use` there is for who reads the code). */
export const NAMES = {
  color: { panel: '面板', line: '分隔线', text: '正文和标题', muted: '次要文字', quiet: '更淡的文字', accent: '强调色', accentHi: '强调色，指针在上面', accentText: '强调色的文字', accentMark: '强调色的小标记', onAccent: '强调色上面的字和图标',
    good: '正常', warn: '提醒', bad: '出错', info: '说明', toast: '提示条', window: '面板后面的底色', raised: '卡片和标签', raisedHi: '卡片和标签，指针在上面', hover: '列表行，指针在上面', onPlay: '播放键上的图标', tile: '首页的快捷块', tileHover: '快捷块，指针在上面',
    accentTextOnWindow: '底色上的强调色文字', mutedOnWindow: '底色上的次要文字', quietOnWindow: '底色上更淡的文字' },
  corner: { panel: '面板和卡片', row: '列表行和快捷块', smallCover: '小封面' },
  size: { minTarget: '最小的可点范围', songRow: '歌曲行的高', songCover: '歌曲行里的封面', queueRow: '队列行的高', libraryRow: '音乐库行的高', card: '卡片的宽', pageCover: '页面大封面', artistCover: '艺人页的圆图', topBar: '顶栏的高', playbackBar: '播放栏的高' },
  space: { panelGap: '面板之间', pageEdge: '页边', cardGap: '卡片之间' },
  fontSize: { hero: '专辑、歌单的大标题', pageTitle: '普通页面的标题', section: '小节标题', songTitle: '歌名', secondary: '次要文字', figures: '时间和数字', lyrics: '歌词页' },
  motion: { press: '按下', release: '松开', enter: '出现', exit: '消失', control: '开关变化', view: '页面或面板换内容', push: '手机换页', sheet: '抽屉和播放器', tint: '页面换成封面色', rowDelay: '每一行比上一行晚' },
};

export const ALBUM = 'al3'; // what plays in most scenes, from its third song
/** The panel on the right of a wide window; on a phone the player, with that part of it open. */
const playing = async (k, part) => {
  await k.playing();
  if (k.form !== 'phone') { if (part === 'lyrics') await k.go('/lyrics'); else { await k.home(); k.ctx.panel.show(part === 'queue' ? 'queue' : 'now'); } return; }
  await k.go('/now');
  if (part) await k.press(k.named(part === 'queue' ? '播放队列' : '歌词', '.cm-now, .cm-sheet'));
};
const queued = async k => {
  await k.playing();
  if (!k.ctx.queue.some(e => e.section === 'queue')) await k.ctx.adapter.queueAdd(k.ctx.lib.albums.get('al8').trackIds.slice(0, 2), { next: false });
};

export const GROUPS = [
  { title: '页面', scenes: [
    { id: 'home', title: '首页', see: ['.cm-view', '最近播放'], rules: ['N6', 'N7', 'N8', 'N4', 'W7'], sizes: ['topBar', 'playbackBar', 'pageEdge', 'panelCorner'], run: async k => { await k.playing(); await k.home(); } },
    { id: 'album', title: '专辑', see: ['.cm-view', '霓虹航线'], rules: ['P1', 'P2', 'P4', 'P5', 'P7', 'V2', 'V4', 'W8', 'A2'], sizes: ['pageCover', 'songRow', 'pageEdge'], run: async k => { await k.playing(); await k.go(`/album/${ALBUM}`); k.top(); } },
    { id: 'album-playing', title: '打开正在播放的专辑', see: ['.cm-view .ui-tr[aria-current]', '纸飞机'], rules: ['N5'], sizes: ['songRow'], run: async k => { await k.playing(); await k.home(); await k.go(`/album/${ALBUM}`); } },
    { id: 'playlist', title: '歌单', see: ['.cm-view', '深夜写代码'], rules: ['P3', 'L5', 'P4'], sizes: ['pageCover', 'songRow', 'songCover'], run: async k => { await k.playing(); await k.go('/playlist/pl1'); } },
    { id: 'liked', title: '我喜欢的音乐', see: ['.cm-view', '我喜欢的音乐'], rules: ['L6', 'P6'], sizes: ['songRow'], run: async k => { await k.playing(); await k.go('/playlist/liked'); } },
    { id: 'artist', title: '艺人', see: ['.cm-view', '夏夜电台'], rules: ['P4', 'P5'], sizes: ['artistCover', 'songRow'], run: async k => { await k.playing(); await k.go('/artist/ar1'); } },
    { id: 'library', title: '音乐库', see: ['.cm-lib, .cm-libpage', '全部歌曲'], rules: ['L2', 'W1'], sizes: ['libraryRow'], run: async k => { await k.playing(); if (k.form === 'phone') await k.go('/library'); else { await k.home(); k.outline('.ui-ws-start'); } } },
    { id: 'genres', title: '搜索 · 流派', see: ['.cm-view', 'City Pop'], rules: ['L3'], run: async k => { await k.playing(); await k.go('/search/'); } },
    { id: 'results', title: '搜索结果', see: ['.cm-view', '最佳结果'], rules: ['L3', 'P2'], run: async k => { await k.playing(); await k.go(`/search/${encodeURIComponent('夜')}`); } },
    { id: 'genre', title: '流派', see: ['.cm-view', 'Jazz'], rules: ['P5'], run: async k => { await k.playing(); await k.go('/genre/Jazz'); } },
    { id: 'shelf', title: '显示全部', see: ['.cm-view h1', '最近播放'], rules: ['N7'], run: async k => { await k.playing(); await k.go('/shelf/recent'); } },
    { id: 'preferences', title: '设置', see: ['.cm-view', '播放顺序'], rules: ['E1', 'E2', 'E3', 'T3', 'T5', 'S1', 'S3', 'V3'], run: async k => { await k.playing(); await k.go('/settings'); } },
  ] },
  { title: '播放', scenes: [
    { id: 'now', title: '正在播放', see: [PLAYER, '纸飞机'], rules: ['N1', 'N2', 'N3', 'T1', 'T2', 'T3', 'T4', 'T6', 'V1', 'V2', 'S5', 'I3', 'A1', 'A4'], sizes: ['playbackBar'], run: k => playing(k) },
    { id: 'queue', title: '播放队列', see: ['.ui-queue', '接下来播放'], rules: ['Q1', 'Q2', 'Q3', 'Q4', 'P7', 'W6'], sizes: ['queueRow'], run: async k => { await queued(k); await playing(k, 'queue'); } },
    { id: 'lyrics', title: '歌词', see: ['.cm-lyrics-page, .cm-now', '晴天以后会是什么'], rules: ['L8'], run: k => playing(k, 'lyrics') },
    { id: 'devices', title: '连接到设备', see: ['.cm-dev', '书房电脑'], rules: ['C1', 'C3', 'C5', 'T7'], run: async k => { await k.playing(); k.others(); await playing(k); await k.press(k.named('连接到设备', '.cm-now, .cm-sheet, .cm-bar')); } },
  ] },
  { title: '菜单', scenes: [
    { id: 'menu-song', title: '歌曲的菜单', see: ['.ui-menu', '下一首播放'], rules: ['M1', 'P1', 'L7'], run: async k => { await k.playing(); await k.go(`/album/${ALBUM}`); await k.menu(k.all(LIST)[3]); } },
    { id: 'menu-album', title: '专辑的菜单', see: ['.ui-menu', '随机播放'], rules: ['M1', 'M2'], run: async k => { await k.playing(); await k.go('/shelf/recent'); await k.menu(k.all('.cm-view .ui-mcard')[1]); } },
    { id: 'menu-artist', title: '艺人的菜单', see: ['.ui-menu', '加入播放队列'], rules: ['M1'], run: async k => { await k.playing(); await k.go('/artist/ar1'); await k.press(k.more()); } },
    { id: 'menu-playlist', title: '歌单的菜单', see: ['.ui-menu', '删除歌单'], rules: ['M1', 'L9'], run: async k => { await k.playing(); await k.go('/playlist/pl1'); await k.press(k.more()); } },
    { id: 'menu-queue', title: '队列里的歌', see: ['.ui-menu', '立即播放'], rules: ['M1', 'Q2'], run: async k => { await queued(k); await playing(k, 'queue'); await k.menu(k.all('.ui-queue .ui-tr:not(.ui-tr-head, .ui-tr-group)')[2]); } },
  ] },
  { title: '对话框和提示', scenes: [
    { id: 'rename', title: '重命名歌单', see: ['[role="dialog"]', '重命名'], rules: ['L5'], run: async k => { await k.playing(); await k.go('/playlist/pl1'); k.ctx.onRefMenu({ type: 'playlist', id: 'pl1' }, { id: 'rename' }); } },
    { id: 'delete', title: '删除歌单', see: ['[role="alertdialog"], [role="dialog"]', '删除'], rules: ['W6'], run: async k => { await k.playing(); await k.go('/playlist/pl1'); k.ctx.onRefMenu({ type: 'playlist', id: 'pl1' }, { id: 'delete' }); } },
    { id: 'sign-out', title: '退出登录', see: ['[role="alertdialog"], [role="dialog"]', '退出登录'], rules: ['W6'], run: async k => { await k.playing(); await k.go('/settings'); k.ctx.askSignOut(); } },
    { id: 'properties', title: '歌曲属性', see: ['[role="dialog"]', '纸飞机'], rules: ['W8', 'N7'], run: async k => { await k.playing(); await k.go(`/album/${ALBUM}`); k.ctx.onTrackMenu({ id: 'props' }, [k.ctx.player.trackId]); } },
    { id: 'added', title: '已加入播放队列', see: ['.ui-toast', '已加入播放队列'], rules: ['M3', 'W5', 'A3'], run: async k => { await k.playing(); await k.go(`/album/${ALBUM}`); k.ctx.onTrackMenu({ id: 'queue' }, [k.ctx.lib.albums.get(ALBUM).trackIds[4]]); } },
    { id: 'removed', title: '移除后撤销', see: ['.ui-toast', '撤销'], rules: ['L5', 'W5'], run: async k => { await k.playing(); await k.go('/playlist/pl2'); k.ctx.onTrackMenu({ id: 'remove' }, [k.ctx.playlist('pl2').trackIds[1]], { playlistId: 'pl2', at: [1] }); } },
    { id: 'twice', title: '已经在歌单里', see: ['.ui-toast', '仍要添加'], rules: ['L5', 'W5'], run: async k => { await k.playing(); await k.go('/playlist/pl1'); k.ctx.onTrackMenu({ id: 'pl:pl1' }, [k.ctx.playlist('pl1').trackIds[0]]); } },
  ] },
  { title: '载入、空和出错', scenes: [
    { id: 'sign-in', title: '登录', see: ['.cm-login', '连接你的音乐服务器'], boot: 'signed-out', rules: ['W4'], run: k => k.fill(['https://music.example.com', '', '']) },
    { id: 'sign-in-wrong', title: '密码不对', see: ['.cm-login', '不正确'], boot: 'signed-out', rules: ['W4', 'A3'], run: async k => { await k.fill(['https://music.example.com', 'demo', 'nope']); await k.press(k.named('登录')); } },
    { id: 'sign-in-browser', title: '在浏览器中登录', see: ['.cm-login', '在浏览器中登录'], boot: 'signed-out', rules: ['W4'], run: async k => { await k.fill(['https://music.example.com', '', '']); await k.press(k.named('在浏览器中登录')); } },
    { id: 'loading', title: '正在载入', see: ['.cm-loading', '正在载入'], boot: true, prepare: w => { w.slow.add('search3'); w.slow.add('getAlbumList2'); }, rules: ['W2'] },
    { id: 'unreachable', title: '无法连接', see: ['.ui-empty', '重试'], boot: true, prepare: w => w.setOffline(true), rules: ['W2'] },
    { id: 'offline', title: '用着用着断网', see: ['.ui-toast', '重新连接'], boot: true, rules: ['C4', 'T9', 'W2'], run: async k => { await k.playing(); await k.home(); await k.offline(); } },
    { id: 'elsewhere', title: '在别处播放', see: ['.cm-where', '书房电脑'], boot: true, rules: ['C2', 'C5', 'I2'], run: async k => { await k.playing(); await k.home(); k.others().desk.command('transfer', { to: 'sample-desk', play: true }); await k.until(() => k.ctx.player.where?.playing, 'the other device to play'); } },
    { id: 'skipped', title: '放不出来，跳过', see: ['.ui-toast', '已跳到下一首'], rules: ['T8'], run: async k => { await k.playing(); await k.go(`/album/${ALBUM}`); const ids = k.ctx.lib.albums.get(ALBUM).trackIds; k.spoil(ids[5]); await k.play('album', ALBUM, 5); } },
    { id: 'nothing-playing', title: '还没有播放', see: [PLAYER, '未在播放', '还没有播放任何歌曲'], boot: true, rules: ['P6', 'W3', 'N1'], run: async k => { if (k.form === 'phone') await k.go('/now'); else await k.home(); } },
    { id: 'empty-queue', title: '队列是空的', see: ['.ui-empty', '队列'], boot: true, rules: ['W3'], run: async k => { const last = k.ctx.lib.albums.get(ALBUM).trackIds.at(-1); await k.ctx.playContext('album', ALBUM, { trackId: last }); await k.settled(); await playing(k, 'queue'); } },
    { id: 'empty-playlist', title: '空歌单', see: ['.cm-view', '我的歌单 #5'], boot: true, prepare: w => w.demo.api('createPlaylist', w.signed({ name: '我的歌单 #5' })), rules: ['W3', 'L5'], run: async k => { await k.playing(); await k.go(`/playlist/${k.ctx.playlists.find(p => p.name === '我的歌单 #5').id}`); } },
    { id: 'no-lyrics', title: '没有歌词', see: ['.cm-lyrics-page, .cm-now', '没有歌词'], rules: ['L8', 'W3'], run: async k => { const t = k.ctx.lib.trackList.find(x => x.genre === 'Ambient' && !k.world.broken.has(x.id)); await k.ctx.playContext('album', t.albumId, { trackId: t.id }); await k.settled(); if (k.form === 'phone') { await k.go('/now'); await k.press(k.named('歌词', '.cm-now, .cm-sheet')); } else await k.go('/lyrics'); } },
    { id: 'not-found', title: '没有找到', see: ['.cm-view .ui-empty', '不存在的歌'], rules: ['W3'], run: async k => { await k.playing(); await k.go(`/search/${encodeURIComponent('不存在的歌')}`); } },
    { id: 'search-failed', title: '搜索失败', see: ['.cm-view .ui-empty', '重试'], boot: true, rules: ['L4'], run: async k => { await k.playing(); await k.offline(); await k.go(`/search/${encodeURIComponent('夜')}`); } },
  ] },
];
export const SCENES = new Map(GROUPS.flatMap(g => g.scenes.map(s => [s.id, { ...s, group: g.title, forms: s.forms ?? Object.keys(FORMS), rules: s.rules ?? [], sizes: s.sizes ?? [] }])));
