// Reads the values the clients have written in their own code and lists every one that is not docs/experience/values.json's:
// the client, the value's name, theirs, ours and where theirs stands. Then the colours in their code that the file does not
// have at all. It says what is written, not what is on screen: a size a layout stretches is given as it is written.
// Usage: node tools/values/compare.mjs [--all] [--client=windows|android|web|mac]
// --all lists the values that agree too. Exits with 1 when it no longer finds a value in the code: a client changed, and
// this file must look elsewhere (or no longer: the client uses the generated one).
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { root, load, kitColor, alphaByte } from './values.mjs';
import { FILES } from './generate.mjs';

const v = load();
const all = process.argv.includes('--all'), only = process.argv.find(a => a.startsWith('--client='))?.slice(9);
const texts = new Map();
const text = f => texts.get(f) ?? texts.set(f, readFileSync(join(root, f), 'utf8')).get(f);
const rows = [], lost = [];

/** A colour as it is listed: #RRGGBB, and the opacity as a whole per cent. */
const say = c => (c.opacity === 1 ? c.color : `${c.color} ${Math.round(c.opacity * 100)}%`);
const sameColor = (a, b) => a.color === b.color && alphaByte(a.opacity) === alphaByte(b.opacity);
const argb = s => ({ color: `#${s.slice(2).toUpperCase()}`, opacity: parseInt(s.slice(0, 2), 16) / 255 });
const rgb = s => ({ color: `#${s.toUpperCase()}`, opacity: 1 });

/** The checks of one client; `dir` is where its files are. */
function client(id, dir) {
  if (only && only !== id) return null;
  const add = (name, theirs, ours, where, note = '') => {
    const color = theirs?.color && ours?.color;
    const equal = theirs === null ? false : color ? sameColor(theirs, ours) : theirs === ours;
    const show = x => (x === null ? '–' : x?.color ? say(x) : String(x));
    rows.push({ client: id, name, theirs: show(theirs), ours: show(ours), where, note, equal });
  };
  /** What `re` finds in a file: its first group (or what `read` makes of the match), and the place. */
  const find = (file, re, read = m => +m[1]) => {
    const t = text(dir + file), m = re.exec(t);
    return m ? { value: read(m), where: `${file.split('/').pop()}:${t.slice(0, m.index + m[0].search(/\S/)).split('\n').length}` } : null;
  };
  return {
    find,
    /** Theirs, read from the code, beside ours. */
    is(name, ours, file, re, read, note) {
      const f = find(file, re, read);
      if (f) add(name, f.value, ours, f.where, note); else lost.push(`${id}: ${name} (${file}, ${re})`);
    },
    /** Something they do not have (or have in words): `theirs` null or a description. `proof` must still be in the code. */
    has(name, theirs, ours, file, proof, note) {
      const f = find(file, proof, () => theirs);
      if (f) add(name, theirs, ours, theirs === null ? '' : f.where, note); else lost.push(`${id}: ${name} (${file}, ${proof})`);
    },
    add,
  };
}

const themes = ['dark', 'light'];
const TINT = v.tint, SIZE = v.size, SPACE = v.space, CORNER = v.corner, FONT = v.fontSize, MOTION = v.motion;
const bezier = m => m.slice(1, 5).map(Number).join(', ');
const curve = n => v.curve[n].bezier.join(', ');

// ---------------------------------------------------------------- Windows
const win = client('windows', 'src/Sonus/');
if (win) {
  const brush = key => win.find('App.xaml', new RegExp(`<(?:SolidColorBrush x:Key="${key}" Color="|Color x:Key="${key}">)(?:#(\\w{8})|\\{StaticResource (\\w+)\\})`), m => (m[1] ? argb(m[1]) : brush(m[2]).value));
  const names = { window: 'AppBackgroundBrush', panel: 'PanelBrush', raised: 'RaisedBrush', raisedHi: 'RaisedHiBrush', hover: 'HoverBrush', line: 'LineBrush', text: 'TextPrimaryBrush', muted: 'TextSecondaryBrush', quiet: 'TextTertiaryBrush',
    accent: 'AccentBrush', accentHi: 'AccentHiBrush', accentText: 'AccentTextBrush', onAccent: 'OnAccentBrush', tile: 'SurfaceBrush', tileHover: 'SurfaceHoverBrush', good: 'GoodBrush', warn: 'WarnBrush', bad: 'BadBrush', info: 'InfoBrush', toast: 'ToastBrush', pagePlay: 'AccentButtonBackground' };
  for (const [n, key] of Object.entries(names)) { const b = brush(key); if (b) win.add(`${n} (dark)`, b.value, v.color[n].dark, b.where); else lost.push(`windows: ${n} (App.xaml, ${key})`); }
  win.has('hover (dark), a song\'s row', brush('ListViewItemBackgroundPointerOver')?.value ?? null, v.color.hover.dark, 'App.xaml', /ListViewItemBackgroundPointerOver/);
  const BAR = 'Controls/PlaybackBar.cs', of = m => brush(m[1])?.value;
  win.is('play (dark)', v.color.play.dark, BAR, /_play = new Button .*? Background = Ui\.Brush\("(\w+)"\)/, of);
  win.is('onPlay (dark)', v.color.onPlay.dark, BAR, /_play = new Button .*? Foreground = Ui\.Brush\("(\w+)"\)/, of);
  win.is('progress (dark)', v.color.progress.dark, BAR, /"SliderTrackValueFill"\] = Ui\.Brush\("(\w+)"\)/, of);
  win.is('progressActive (dark)', v.color.progressActive.dark, BAR, /"SliderTrackValueFillPointerOver"\] = Ui\.Brush\("(\w+)"\)/, of);
  win.has('every colour (light)', null, 'a light theme', 'App.xaml', /RequestedTheme="Dark"/, 'dark only (D3)');

  const LIST = 'Controls/TrackList.cs', PARTS = 'Controls/ViewParts.cs', PANE = 'Controls/NowPlayingPane.cs', LIB = 'Controls/LibraryPane.cs', PAGES = 'Pages/LibraryPages.cs', WINDOW = 'MainWindow.xaml', UI = 'Controls/Ui.cs';
  win.is('songRow', SIZE.songRow.mouse, LIST, /<Grid Height="(\d+)"/);
  win.is('songCover', SIZE.songCover.mouse, LIST, /<Border Grid\.Column="1" Width="(\d+)"/);
  win.is('queueRow', SIZE.queueRow.mouse, PANE, /Padding = new Thickness\(8, (\d+), 4, (\d+)\)[\s\S]*?new Artwork\((\d+)/, m => +m[1] + +m[2] + +m[3]);
  win.is('libraryRow', SIZE.libraryRow.mouse, LIB, /new Artwork\((\d+), e\.Type[\s\S]*?Content = row, Padding = new Thickness\((\d+)\)/, m => +m[1] + 2 * m[2]);
  win.is('card', SIZE.card.mouse, PARTS, /CardRef r, double size = (\d+)/);
  win.is('pageCover, an album', SIZE.pageCover.mouse, PAGES, /new Artwork\((\d+), false, Glyphs\.Album, 8\)/);
  win.is('pageCover, a playlist', SIZE.pageCover.mouse, PAGES, /new Artwork\((\d+), false, Glyphs\.Playlist, 8\)/);
  win.is('artistCover', SIZE.artistCover.mouse, PAGES, /new Artwork\((\d+), true, Glyphs\.Artist\)/);
  win.is('topBar', SIZE.topBar.mouse, WINDOW, /x:Name="TopBar" Height="(\d+)"/);
  win.is('playbackBar', SIZE.playbackBar.mouse, BAR, /ColumnSpacing = 12, Height = (\d+) \}/);
  win.is('minTarget, the strip "playing elsewhere"', SIZE.minTarget.mouse, BAR, /Button _elsewhere = .*?Height = (\d+)/);
  win.is('minTarget, the position', SIZE.minTarget.mouse, BAR, /"SliderHorizontalHeight"\] = (\d+)/);
  win.is('panelGap', SPACE.panelGap.value, WINDOW, /x:Name="MainHost"[\s\S]*?x:Name="PanelHost" Grid\.Column="2" Margin="(\d+)/);
  win.is('pageEdge', SPACE.pageEdge.value, PARTS, /Scaffold\(double padding = (\d+)/);
  win.is('cardGap, between the covers', SPACE.cardGap.value, PARTS, /Padding = new Thickness\((\d+)\), Background[\s\S]*?Orientation = Orientation\.Horizontal, Spacing = (\d+), Margin = new Thickness\(-10/, m => 2 * m[1] + +m[2], 'the cards\' own boxes are 4 apart');
  win.is('corner panel', CORNER.panel.value, WINDOW, /x:Name="MainHost" Grid\.Column="1" CornerRadius="(\d+)"/);
  win.is('corner panel, a card', CORNER.panel.value, PARTS, /CornerRadius = new CornerRadius\((\d+)\), HorizontalContentAlignment/);
  win.has('corner row, a song\'s row', 4, CORNER.row.value, LIST, /_list = new ListView/, 'WinUI\'s ListViewItemCornerRadius, not set by the app');
  win.is('corner row, a row of the library', CORNER.row.value, LIB, /BorderThickness = new Thickness\(0\), CornerRadius = new CornerRadius\((\d+)\),/);
  win.is('corner row, a quick tile', CORNER.row.value, PAGES, /Ui\.Brush\("SurfaceBrush"\), CornerRadius = new CornerRadius\((\d+)\)/);
  win.is('corner smallCover', CORNER.smallCover.value, LIST, /<Border Grid\.Column="1" Width="40" Height="40" CornerRadius="(\d+)"/);
  win.is('corner smallCover, the queue', CORNER.smallCover.value, UI, /public Artwork\(.*?double radius = (\d+)\)/, undefined, 'Artwork\'s own, where none is given');
  const style = (name, ours, key) => win.is(name, ours, 'App.xaml', new RegExp(`x:Key="${key}"[\\s\\S]*?Property="FontSize" Value="([\\d.]+)"`));
  style('fontSize hero', FONT.hero.mouse, 'HeroTitleStyle');
  style('fontSize pageTitle', FONT.pageTitle.mouse, 'PageTitleStyle');
  style('fontSize section', FONT.section.mouse, 'SectionTitleStyle');
  style('fontSize secondary', FONT.secondary.mouse, 'MutedTextStyle');
  style('fontSize figures', FONT.figures.mouse, 'FigureTextStyle');
  win.is('fontSize songTitle', FONT.songTitle.mouse, LIST, /Binding Title\}".*?FontSize="([\d.]+)"/);
  win.is('fontSize secondary, a song\'s artist', FONT.secondary.mouse, LIST, /Binding Artist\}".*?FontSize="([\d.]+)"/);
  win.is('fontSize figures, a song\'s length', FONT.figures.mouse, LIST, /Binding Duration\}".*?FontSize="([\d.]+)"/);
  win.is('fontSize lyrics', FONT.lyrics.mouse, 'Pages/OtherPages.cs', /l\.Text : "♪", FontSize = (\d+)/);
  const MOVES = 'Controls/Motion.cs';
  for (const [n, key] of Object.entries({ press: 'PressTime', release: 'Release', enter: 'EnterTime', exit: 'ExitTime', control: 'Control', view: 'View', push: 'Push', sheet: 'Sheet', tint: 'Tint' })) win.is(`motion ${n}`, MOTION[n].ms, MOVES, new RegExp(`TimeSpan ${key} = TimeSpan\\.FromMilliseconds\\((\\d+)\\)`));
  win.is('motion view, a page fading in', MOTION.view.ms, MOVES, /fade\.Duration = moving > Push \? .*? : TimeSpan\.FromMilliseconds\((\d+)\)/, undefined, 'and it rises for 220');
  const vectors = /EaseOut\(Compositor c\).*?Vector2\(([\d.]+)f, ([\d.]+)f\), new Vector2\(([\d.]+)f, ([\d.]+)f\)/;
  win.is('curve enter', curve('enter'), MOVES, vectors, bezier);
  win.is('curve exit', curve('exit'), MOVES, new RegExp(vectors.source.replace('EaseOut', 'EaseIn')), bezier);
  win.is('pageRise', v.move.pageRise.value, 'MainWindow.xaml.cs', /Motion\.Enter\(view, rise: (\d+)/);
  win.is('rowRise, songs', v.move.rowRise.value, LIST, /Motion\.Stagger\(args\.ItemContainer, args\.ItemIndex, rise: (\d+)\)/);
  win.is('rowRise, cards', v.move.rowRise.value, MOVES, /void Stagger\(.*?rise = (\d+)\)/);
  win.is('rowCount', v.move.rowCount.value, MOVES, /Math\.Min\(index, (\d+)\) \* \d+/);
  win.is('motion rowDelay', MOTION.rowDelay.ms, MOVES, /Math\.Min\(index, \d+\) \* (\d+)/);
  win.is('tint neutral', TINT.neutral.color, UI, /NeutralTint = Rgb\(0x(\w\w), 0x(\w\w), 0x(\w\w)\)/, m => rgb(m[1] + m[2] + m[3]));
  win.is('tint sample', TINT.sample.value, UI, /ScaledWidth = (\d+)/);
  win.is('tint luminance', TINT.luminance.value.join(', '), UI, /double lum = ([\d.]+) \* c\.R \+ ([\d.]+) \* c\.G \+ ([\d.]+) \* c\.B/, m => m.slice(1, 4).join(', '));
  win.is('tint maxLuminance', TINT.maxLuminance.value, UI, /return lum > (\d+)/);
  win.is('tint height', TINT.height.value, PARTS, /Ui\.Tint\(Ui\.NeutralTint\), Height = (\d+)/);
  win.is('tint topMix (dark)', TINT.topMix.dark, UI, /Mix\(c, panel, ([\d.]+)\), Offset = 0 /);
  win.is('tint middleShade', TINT.middleShade.value, UI, /Mix\(Shade\(c, -([\d.]+)\), panel/);
  win.is('tint middleMix (dark)', TINT.middleMix.dark, UI, /Mix\(Shade\(c, -[\d.]+\), panel, ([\d.]+)\)/);
  win.is('tint middle', TINT.middle.value, UI, /Mix\(Shade\(c, -[\d.]+\), panel, [\d.]+\), Offset = ([\d.]+)/);
}

// ---------------------------------------------------------------- Android
const droid = client('android', 'android/app/src/main/kotlin/com/creeperux/sonus/ui/');
if (droid) {
  const THEME = 'theme/Theme.kt', COMPONENTS = 'components/Components.kt', LISTS = 'components/Lists.kt', TINTS = 'components/Tint.kt', PLAYER = 'screens/Player.kt', PAGES = 'screens/Pages.kt', HOME = 'screens/Home.kt', LIB = 'screens/Library.kt', MOVES = 'Motion.kt', HOST = 'PageHost.kt';
  const names = { raisedHi: 'raisedHover', line: 'divider', muted: 'textMuted', quiet: 'textQuiet', accentHi: 'accentPressed', play: 'playButton', onPlay: 'onPlayButton' };
  for (const t of themes) {
    for (const n of Object.keys(v.color)) {
      if (['progress', 'progressActive', 'pagePlay', 'tileHover'].includes(n)) continue; // below; and nothing hovers over a tile
      droid.is(`${n} (${t})`, v.color[n][t], THEME, new RegExp(`val ${t === 'dark' ? 'Dark' : 'Light'}Colors = [\\s\\S]*?\\b${names[n] ?? n} = Color\\(0x(\\w{8})\\)`), m => argb(m[1]));
    }
    droid.has(`progress (${t})`, v.color.text[t], v.color.progress[t], PLAYER, /activeTrackColor = if \(slider\.isDragging\) c\.accent else text\b/);
    droid.has(`progressActive (${t})`, v.color.accent[t], v.color.progressActive[t], PLAYER, /activeTrackColor = if \(slider\.isDragging\) c\.accent else/);
    droid.has(`pagePlay (${t})`, v.color.accent[t], v.color.pagePlay[t], COMPONENTS, /fun PlayButton\([\s\S]*?background\(c\.accent\)/);
  }
  droid.has('text on a toast (light)', rgb('F4F1EB'), v.color.text.light, 'Shell.kt', /contentColor = Sonus\.colors\.text\.takeIf \{ c\.isDark \} \?: .*?Color\(0xFFF4F1EB\)/, 'goes with its dark toast');
  droid.is('songRow', SIZE.songRow.phone, LISTS, /\.heightIn\(min = (\d+)\.dp\)/);
  droid.is('songCover', SIZE.songCover.phone, LISTS, /Cover\(session\.trackCoverUrl\(t, 44\.dp\.px\(\)\), (\d+)\.dp\)/);
  droid.is('queueRow', SIZE.queueRow.phone, PLAYER, /padding\(vertical = (\d+)\.dp\)\.testTag\("queue-row"\)[\s\S]*?px\(\)\), (\d+)\.dp\)/, m => 2 * m[1] + +m[2]);
  droid.is('libraryRow', SIZE.libraryRow.phone, LIB, /vertical = (\d+)\.dp\)\s*\.testTag\("library-row"\)[\s\S]*?EntryCover\(e\.type, e\.id, (\d+)\)/, m => 2 * m[1] + +m[2]);
  droid.is('card, phone', SIZE.card.phone, HOME, /Layout\.Phone\) (\d+)\.dp else \d+\.dp/);
  droid.is('card, tablet', SIZE.card.tablet, HOME, /Layout\.Phone\) \d+\.dp else (\d+)\.dp/);
  droid.is('pageCover and artistCover, phone', SIZE.pageCover.phone, PAGES, /if \(phone\) \{\s*Box[\s\S]*?art\((\d+)\.dp/);
  droid.is('pageCover and artistCover, tablet', SIZE.pageCover.tablet, PAGES, /\} else \{\s*Row\(verticalAlignment = Alignment\.Bottom\) \{\s*Box[^\n]*?art\((\d+)\.dp/);
  droid.is('topBar, tablet', SIZE.topBar.tablet, PLAYER, /fun TabletTopBar\(\)[\s\S]*?\.height\((\d+)\.dp\)/);
  droid.is('playbackBar, tablet', SIZE.playbackBar.tablet, PLAYER, /\.height\((\d+)\.dp\)[^\n]*testTag\("playback-bar"\)/);
  const small = (what, file, re) => droid.is(`minTarget, ${what}`, SIZE.minTarget.phone, file, re, undefined, 'as drawn; Compose counts a tap a little beside it too');
  small('"more" and the heart of a song\'s row', LISTS, /RoundButton\("more-vertical".*?size = (\d+)\.dp/);
  small('taking a song out of the queue', PLAYER, /RoundButton\("close", "从队列中移除", remove, size = (\d+)\.dp/);
  small('shuffle, previous, next in the tablet\'s bar', PLAYER, /RoundButton\("skip-next".*?if \(big\) \d+\.dp else (\d+)\.dp/);
  small('play in the tablet\'s bar', PLAYER, /val playSize = if \(big\) \d+\.dp else (\d+)\.dp/);
  small('a new playlist', LIB, /raised = true, size = (\d+)\.dp, iconSize = 16\.dp\)/);
  small('back', HOME, /RoundButton\("arrow-left".*?size = (\d+)\.dp/);
  small('play on a card', LISTS, /PlayButton\(playing, (\d+)\.dp/);
  small('the position', PLAYER, /\.height\((\d+)\.dp\)\.testTag\("seek"\)/);
  small('a device\'s volume button', 'screens/Devices.kt', /testTag\("device-volume-\$\{d\.id\}"\), size = (\d+)\.dp/);
  droid.is('panelGap, tablet', SPACE.panelGap.value, 'Shell.kt', /padding\(horizontal = 8\.dp\), horizontalArrangement = Arrangement\.spacedBy\((\d+)\.dp\)/);
  droid.is('pageEdge, phone', SPACE.pageEdge.phone, PAGES, /pageTint\(tint\)\.pageTop\(\)\.padding\(horizontal = (\d+)\.dp\)/);
  droid.is('pageEdge, tablet', SPACE.pageEdge.value, PAGES, /pageTint\(tint\)\.pageTop\(\)\.padding\(horizontal = (\d+)\.dp\)/, undefined, 'one number for both');
  droid.is('cardGap, phone', SPACE.cardGap.phone, HOME, /LazyRow\(.*?spacedBy\((\d+)\.dp\)/);
  droid.is('cardGap, tablet', SPACE.cardGap.value, HOME, /LazyRow\(.*?spacedBy\((\d+)\.dp\)/, undefined, 'one number for both');
  for (const n of Object.keys(CORNER)) droid.is(`corner ${n}`, CORNER[n].value, THEME, new RegExp(`object Shapes[\\s\\S]*?val ${n} = (\\d+)\\.dp`));
  for (const [n, key] of Object.entries({ hero: 'hero', pageTitle: 'pageTitle', section: 'section', songTitle: 'body', secondary: 'bodySmall', figures: 'numbers', lyrics: 'lyric' })) droid.is(`fontSize ${n}`, FONT[n].touch, THEME, new RegExp(`\\b${key} = TextStyle\\(.*?fontSize = (\\d+)\\.sp`));
  droid.is('fontSize secondary, a song\'s artist', FONT.secondary.touch, THEME, /\bcaption = TextStyle\(.*?fontSize = (\d+)\.sp/, undefined, 'caption: also what is under a card\'s title');
  for (const [n, key] of Object.entries({ press: 'PRESS', release: 'RELEASE', enter: 'ENTER', exit: 'EXIT', control: 'CONTROL', push: 'PUSH', sheet: 'SHEET', tint: 'TINT' })) droid.is(`motion ${n}`, MOTION[n].ms, MOVES, new RegExp(`const val ${key} = (\\d+)`));
  droid.has('motion view, another tab fading in', MOTION.enter.ms, MOTION.view.ms, HOST, /Move\.Tab -> fadeIn\(tween\(Motion\.ENTER/, 'ENTER: it has no view');
  droid.is('curve enter', curve('enter'), MOVES, /EaseOut = CubicBezierEasing\(([\d.]+)f, ([\d.]+)f, ([\d.]+)f, ([\d.]+)f\)/, bezier);
  droid.has('curve exit', '0.4, 0, 1, 1', curve('exit'), 'PlayerSheet.kt', /tween\(Motion\.CLOSE, easing = FastOutLinearInEasing\)/, 'Compose\'s FastOutLinearInEasing');
  droid.is('rowRise', v.move.rowRise.value, MOVES, /translationY = \(1f - p\) \* (\d+)\.dp/, undefined, 'phones too; the table has it for computers');
  droid.is('rowCount', v.move.rowCount.value, MOVES, /min\(index, (\d+)\) \* \d+L/);
  droid.is('motion rowDelay', MOTION.rowDelay.ms, MOVES, /min\(index, \d+\) \* (\d+)L/);
  droid.is('pushShare', v.move.pushShare.value, HOST, /Move\.Forward -> \(slideInHorizontally\(slide\) \{ it \/ (\d+) \}/, m => 1 / m[1]);
  droid.is('tint neutral', TINT.neutral.color, THEME, /val Neutral = Color\(0xFF(\w{6})\)/, m => rgb(m[1]));
  droid.is('tint sample', TINT.sample.value, TINTS, /createScaledBitmap\(b, (\d+)/);
  droid.is('tint luminance', TINT.luminance.value.join(', '), TINTS, /val luma = ([\d.]+) \* rr \+ ([\d.]+) \* gg \+ ([\d.]+) \* bb/, m => m.slice(1, 4).join(', '));
  droid.is('tint maxLuminance', TINT.maxLuminance.value, TINTS, /luma > (\d+)/);
  droid.is('tint height', TINT.height.value, TINTS, /pageTint\(color: Color\?, height: Dp = (\d+)\.dp/);
  droid.is('tint height, home', TINT.height.value, HOME, /pageTint\(Tints\.Neutral, (\d+)\.dp\)/);
  droid.is('tint height, search', TINT.height.value, 'screens/Search.kt', /pageTint\(Tints\.Search, (\d+)\.dp\)/);
  const strength = droid.find(TINTS, /val strength = if \(c\.isDark\) 1f else ([\d.]+)f/)?.value ?? NaN, two = n => Math.round(n * 100) / 100;
  for (const [n, re] of [['topMix', /lerp\(panel, tint, ([\d.]+)f \* strength\)/], ['middleMix', /tint\.shade\([\d.]+f\), ([\d.]+)f \* strength\)/]]) {
    droid.is(`tint ${n} (dark)`, TINT[n].dark, TINTS, re);
    droid.is(`tint ${n} (light)`, TINT[n].light, TINTS, re, m => two(m[1] * strength));
  }
  droid.is('tint middleShade', TINT.middleShade.value, TINTS, /tint\.shade\(([\d.]+)f\)/);
  droid.is('tint middle', TINT.middle.value, TINTS, /0f to top, ([\d.]+)f to middle/);
}

// ---------------------------------------------------------------- the web
const web = client('web', 'web/');
if (web) {
  const CSS = 'src/styles.css', KIT = 'vendor/creeperux-gui/', FOUNDATION = `${KIT}foundation.css`, MEDIA = `${KIT}media.bundle.css`;
  // a property of the kit: the base rule's (dark, a mouse), or that of the light theme or of touch
  const kit = (p, t) => web.find(FOUNDATION, new RegExp(`:where\\(\\.cx-ui${t === 'light' ? '\\[data-theme="light"\\]' : t === 'touch' ? '\\[data-density="touch"\\]' : ''}\\)\\{[^}]*?${p}:([^;}]+)`), m => m[1]);
  const px = s => parseFloat(s) * (s.endsWith('rem') ? 16 : 1), round = n => Math.round(n * 10) / 10;
  const kitPx = (p, t) => round(px(kit(p, t).value));
  for (const t of themes) {
    for (const [n, c] of Object.entries(v.color)) if (c.kit) { const f = kit(`--cx-${c.kit.replace('color.', '')}`, t); web.add(`${n} (${t})`, kitColor(f.value), c[t], f.where); }
    const block = t === 'dark' ? '\\.cm \\{' : '\\.cm\\[data-theme="light"\\] \\{';
    for (const [n, p] of Object.entries({ window: 'bg', raised: 'raise', raisedHi: 'raise-hi', hover: 'hover' })) web.is(`${n} (${t})`, v.color[n][t], CSS, new RegExp(`${block}[^}]*?--cm-${p}: ([^;]+);`), m => kitColor(m[1]));
    const tile = m => ({ color: v.color.text[t].color, opacity: m[1] / 100 });
    web.is(`tile (${t})`, v.color.tile[t], CSS, /\.cm-quick-item \{[^}]*?var\(--cx-text\) (\d+)%/, tile);
    web.is(`tileHover (${t})`, v.color.tileHover[t], CSS, /\.cm-quick-item:hover[^{]*\{[^}]*?var\(--cx-text\) (\d+)%/, tile);
    const cx = m => kitColor(kit(`--cx-${m[1]}`, t).value);
    web.is(`hover (${t}), a song's row and a row of the library`, v.color.hover[t], `${KIT}ui.bundle.css`, /\.ui-tbody>\.ui-tr:not\(\.ui-tr-empty\):hover\{background:var\(--cx-([\w-]+)\)/, cx, 'the kit\'s own, not --cm-hover');
    web.is(`play (${t})`, v.color.play[t], CSS, /\.ui-pb-play \{ background: var\(--cx-([\w-]+)\)/, cx);
    web.is(`onPlay (${t})`, v.color.onPlay[t], CSS, /\.ui-pb-play \{ background: [^;]+; border-color: [^;]+; color: var\(--cx-([\w-]+)\)/, cx);
    web.is(`progress (${t})`, v.color.progress[t], CSS, /\.cm-bar \.ui-seek \.ui-slider-fill \{ background: var\(--cx-([\w-]+)\)/, cx);
    web.is(`progressActive (${t})`, v.color.progressActive[t], CSS, /\.ui-seek \.ui-slider:is\(:hover, \[data-dragging\]\) \.ui-slider-fill \{ background: var\(--cx-([\w-]+)\)/, cx);
    web.is(`pagePlay (${t})`, v.color.pagePlay[t], CSS, /\.cm-play \{[^}]*?background: var\(--cx-([\w-]+)\)/, cx);
  }
  web.is('muted (light), on the bars', v.color.muted.light, CSS, /:is\(\.ui-ws-top, \.ui-ws-bottom\) \{ --cx-muted: (#\w{6})/, m => kitColor(m[1]), 'darker: the bars lie on window, not on a panel');
  web.is('quiet (light), on the bars', v.color.quiet.light, CSS, /:is\(\.ui-ws-top, \.ui-ws-bottom\) \{ --cx-muted: #\w{6}; --cx-quiet: (#\w{6})/, m => kitColor(m[1]), 'the same');
  // the light values are written twice, for the theme chosen and for the system's
  const chosen = web.find(CSS, /\.cm\[data-theme="light"\] (\{ --cm-bg[^}]*\})/, m => m[1]), system = web.find(CSS, /\.cm:not\(\[data-theme\]\) (\{ --cm-bg[^}]*\})/, m => m[1]);
  if (chosen && system) web.add('the system\'s light theme', system.value === chosen.value ? 'as the chosen one' : system.value, 'as the chosen one', system.where); else lost.push('web: the light blocks (styles.css)');

  const songRow = /\.ui-tracklist \.ui-tr:not\(\.ui-tr-group,\.ui-tr-head\)\{min-height:max\(([\d.]+)rem,var\(--cx-hit\)\)/, queueRow = /\.ui-queue \.ui-tracklist \.ui-tr:not\([^)]*\)\{min-height:max\(([\d.]+)rem,var\(--cx-hit\)\)/;
  const row = t => m => Math.max(m[1] * 16, kitPx('--cx-hit', t));
  web.is('songRow, mouse', SIZE.songRow.mouse, MEDIA, songRow, row());
  web.is('songRow, touch', SIZE.songRow.tablet, MEDIA, songRow, row('touch'));
  const art = /\.ui-track-art\{[^}]*?width:([\d.]+)rem/;
  web.is('songCover, mouse', SIZE.songCover.mouse, MEDIA, art, m => m[1] * 16);
  web.is('songCover, touch', SIZE.songCover.tablet, MEDIA, art, m => m[1] * 16);
  web.is('queueRow, mouse', SIZE.queueRow.mouse, MEDIA, queueRow, row());
  web.is('queueRow, touch', SIZE.queueRow.tablet, MEDIA, queueRow, row('touch'));
  const libraryRow = /\.cm-lib \.ui-mcard\[data-layout="row"\] \{ padding: (\d+)px[^}]*\}\s*\.cm-lib [^{]*\.ui-mcard-art \{ width: ([\d.]+)rem/;
  web.is('libraryRow, mouse', SIZE.libraryRow.mouse, CSS, libraryRow, m => 2 * m[1] + m[2] * 16);
  web.is('libraryRow, touch', SIZE.libraryRow.tablet, CSS, libraryRow, m => 2 * m[1] + m[2] * 16);
  const grid = /\.cm-grid \{[^}]*minmax\((\d+)px, 1fr\)\); gap: 0 (\d+)px/;
  web.is('card, the cover at least', SIZE.card.mouse, CSS, new RegExp(`${grid.source}[\\s\\S]*?\\.ui-mcard\\[data-layout="tile"\\] \\{ padding: (\\d+)px`), m => m[1] - 2 * m[3], 'its box is at least 168 and stretches');
  web.is('card, phone, the same', SIZE.card.phone, CSS, new RegExp(`${grid.source}[\\s\\S]*?\\.ui-mcard\\[data-layout="tile"\\] \\{ padding: (\\d+)px`), m => m[1] - 2 * m[3], 'its box is at least 168 and stretches');
  web.is('pageCover', SIZE.pageCover.mouse, CSS, /\.cm-hero-art \{ flex: none; width: ([^;]+);/, m => m[1]);
  web.is('pageCover, phone', SIZE.pageCover.phone, CSS, /\.cm-hero-art \{ width: ([^;]+);/, m => m[1]);
  web.has('artistCover', null, SIZE.artistCover.mouse, 'src/views/artist.js', /banner: true/, 'a blurred banner instead of a round picture');
  web.is('topBar', SIZE.topBar.mouse, CSS, /\.cm-top \{[^}]*min-height: (\d+)px/);
  web.is('topBar, phone', '– (N8)', CSS, /\.cm-top \{ min-height: (\d+)px; \}/);
  web.is('playbackBar', SIZE.playbackBar.mouse, CSS, /\.cm-bar\.ui-pb \{ min-height: (\d+)px/);
  web.add('minTarget, mouse', kitPx('--cx-hit'), SIZE.minTarget.mouse, kit('--cx-hit').where);
  web.add('minTarget, touch', kitPx('--cx-hit', 'touch'), SIZE.minTarget.tablet, kit('--cx-hit', 'touch').where);
  web.is('panelGap', SPACE.panelGap.value, CSS, /\.cm \.ui-ws-sep \{ width: (\d+)px/);
  web.is('pageEdge', SPACE.pageEdge.value, CSS, /\.cm-pad \{ padding: \d+px (\d+)px/);
  web.is('pageEdge, phone', SPACE.pageEdge.phone, CSS, /\.cm-body, \.cm-pad \{ padding-inline: (\d+)px/);
  web.is('cardGap, between the covers', SPACE.cardGap.value, CSS, new RegExp(`${grid.source}[\\s\\S]*?\\.ui-mcard\\[data-layout="tile"\\] \\{ padding: (\\d+)px`), m => +m[2] + 2 * m[3], 'the cards\' own boxes are 20 apart');
  web.is('cardGap, phone, between the covers', SPACE.cardGap.phone, CSS, new RegExp(`${grid.source}[\\s\\S]*?\\.ui-mcard\\[data-layout="tile"\\] \\{ padding: (\\d+)px`), m => +m[2] + 2 * m[3], 'the same');
  web.is('corner panel', CORNER.panel.value, CSS, /--cm-radius: (\d+)px/);
  web.is('corner panel, a card', CORNER.panel.value, CSS, /\.cm-view \.ui-mcard\[data-layout="tile"\] \{ padding: 10px; border-radius: (\d+)px/);
  web.is('corner panel, a card\'s cover', CORNER.panel.value, `${KIT}plus.bundle.css`, /\.ui-image\{[^}]*?border-radius:var\((--cx-[\w-]+)\)/, m => kitPx(m[1]), 'the kit\'s image');
  web.is('corner row, a song\'s row', CORNER.row.value, CSS, /\.ui-tr:not\(\.ui-tr-head, \.ui-tr-group\) \{ border-radius: (\d+)px/);
  web.is('corner row, a row of the library', CORNER.row.value, CSS, /\.cm-lib \.ui-mcard\[data-layout="row"\] \{[^}]*border-radius: (\d+)px/);
  web.is('corner row, a quick tile', CORNER.row.value, CSS, /\.cm-quick-item \{[^}]*border-radius: (\d+)px/);
  web.is('corner smallCover, in lists', CORNER.smallCover.value, MEDIA, /\.ui-track-art\{[^}]*?border-radius:var\((--cx-[\w-]+)\)/, m => kitPx(m[1]));
  web.is('corner smallCover, in the bar', CORNER.smallCover.value, CSS, /\.ui-pb-art \.ui-image \{ border-radius: (\d+)px/);
  web.is('fontSize hero', FONT.hero.mouse, CSS, /\.cm-hero-title \{[^}]*?font: 700 (clamp\([^)]*\))/, m => m[1], '36 to 88 px');
  web.is('fontSize pageTitle', FONT.pageTitle.mouse, CSS, /\.cm-greeting \{[^}]*?font: 700 (clamp\([^)]*\))/, m => m[1], '24 to 32 px');
  web.is('fontSize section, mouse', FONT.section.mouse, CSS, /\.cm-h2 \{[^}]*?font: 700 var\((--cx-[\w-]+)\)/, m => kitPx(m[1]));
  web.is('fontSize section, touch', FONT.section.touch, CSS, /\.cm-h2 \{[^}]*?font: 700 var\((--cx-[\w-]+)\)/, m => kitPx(m[1]));
  for (const [t, key] of [['mouse', undefined], ['touch', 'touch']]) {
    web.add(`fontSize songTitle, ${t}`, kitPx('--cx-fs', key), FONT.songTitle[t], kit('--cx-fs', key).where);
    web.add(`fontSize secondary, ${t}`, kitPx('--cx-fs-sm', key), FONT.secondary[t], kit('--cx-fs-sm', key).where);
    web.add(`fontSize figures, ${t}`, kitPx('--cx-fs', key), FONT.figures[t], kit('--cx-fs', key).where, 'a song\'s length has the text\'s size');
  }
  web.is('fontSize lyrics', FONT.lyrics.mouse, CSS, /\.cm-lyrics-page \.ui-lyrics-line \{ font: 700 (clamp\([^)]*\))/, m => m[1], '24 to 36 px');
  for (const [n, m] of Object.entries(v.motion)) if (m.kit) { const f = kit(`--cx-${m.kit.replace('.', '-')}`); web.add(`motion ${n}`, parseFloat(f.value), m.ms, f.where); }
  const MOVES = 'src/motion.js';
  web.is('motion view, a page opening', MOTION.view.ms, MOVES, /'cm-view': \{ t: 'tween', d: ([\d.]+)/, m => m[1] * 1000, 'and 400 for each of its parts');
  web.is('curve enter, the parts of a page', curve('enter'), MOVES, /'cm-rise': \{ t: 'tween', d: [\d.]+, e: \[([\d.]+), ([\d.]+), ([\d.]+), ([\d.]+)\]/, bezier);
  for (const n of ['enter', 'exit']) { const f = kit(n === 'enter' ? '--cx-ease-out' : '--cx-ease-exit'); web.add(`curve ${n}`, f.value.match(/[\d.]+/g).map(Number).join(', '), curve(n), f.where); }
  web.is('pageRise', v.move.pageRise.value, MOVES, /role: 'cm-view', from: \{ o: 0, y: (\d+)/);
  web.is('rowRise', v.move.rowRise.value, MOVES, /\{ o: 0, y: (\d+) \}, delay: 0\.02/);
  web.is('rowCount', v.move.rowCount.value, MOVES, /MAX_PARTS = (\d+)/);
  web.is('motion rowDelay', MOTION.rowDelay.ms, MOVES, /STAGGER = ([\d.]+)/, m => m[1] * 1000);
  web.is('motion tint', MOTION.tint.ms, CSS, /\.cm-tinted::before \{[^}]*transition: background ([\d.]+)s/, m => m[1] * 1000);
  web.is('tint neutral', TINT.neutral.color, CSS, /--cm-tint: (#\w{6})/, m => kitColor(m[1]));
  web.is('tint sample', TINT.sample.value, 'src/dom.js', /getImageData\(0, 0, (\d+)/);
  web.is('tint maxLuminance', TINT.maxLuminance.value, 'src/dom.js', /return shade\(`#\$\{hex\}`, -([\d.]+)\)/, m => `always ${m[1] * 100}% darker`, 'no limit; and saturated pixels count for more in the average');
  web.is('tint height', TINT.height.value, CSS, /\.cm-tinted::before \{[^}]*height: (\d+)px/);
  web.is('tint topMix (dark)', TINT.topMix.dark, CSS, /\.cm \{[^}]*--cm-mix: (\d+)%/, m => m[1] / 100);
  web.is('tint topMix (light)', TINT.topMix.light, CSS, /\.cm\[data-theme="light"\] \{[^}]*--cm-mix: (\d+)%/, m => m[1] / 100);
  web.is('tint middleShade', TINT.middleShade.value, 'src/views/common.js', /shade\(color \|\| '#3a4148', -([\d.]+)\)/);
  web.has('tint middle and middleMix', 'three layers', `${TINT.middle.value}, ${TINT.middleMix.dark} / ${TINT.middleMix.light}`, CSS, /\.cm-body \{[^}]*var\(--cx-panel\) 232px/, 'the header to its own end, the 232 px under it, and a layer behind both');
}

// ---------------------------------------------------------------- the Mac
const mac = client('mac', 'apple/Sources/SonusMac/');
if (mac) {
  const BRAND = 'DesktopTheme.swift', CONTENT = 'DesktopContent.swift', CARDS = 'DesktopContentCards.swift', DETAILS = 'DesktopContentDetails.swift', SHELL = 'DesktopShellLibrary.swift', FRAME = 'DesktopPlayer.swift', PLAYBACK = 'PlaybackViews.swift', LIBRARY = 'MusicLibrary.swift';
  const brand = (n, t) => mac.find(BRAND, new RegExp(`\\b${n} = adaptive\\(0x(\\w{6}), 0x(\\w{6})\\)`), m => rgb(m[t === 'dark' ? 1 : 2]));
  for (const t of themes) {
    for (const [n, key] of Object.entries({ window: 'window', panel: 'panel', raised: 'raised', text: 'text', muted: 'muted', accent: 'accent', accentText: 'accentText', onPlay: 'onPlayButton' })) { const f = brand(key, t); if (f) mac.add(`${n} (${t})`, f.value, v.color[n][t], f.where); else lost.push(`mac: ${n} (${BRAND})`); }
    mac.has(`play (${t})`, v.color.text[t], v.color.play[t], BRAND, /playButton = text\b/);
    mac.is(`onAccent (${t})`, v.color.onAccent[t], BRAND, /ink = Color\(nsColor: color\(0x(\w{6})\)\)/, m => rgb(m[1]));
    mac.is(`tile (${t})`, v.color.tile[t], CARDS, /Brand\.text\.opacity\([\d.]+\) : Brand\.text\.opacity\(([\d.]+)\)/, m => ({ color: v.color.text[t].color, opacity: +m[1] }));
    mac.is(`tileHover (${t})`, v.color.tileHover[t], CARDS, /Brand\.text\.opacity\(([\d.]+)\) : Brand\.text\.opacity\([\d.]+\)/, m => ({ color: v.color.text[t].color, opacity: +m[1] }));
    mac.has(`progress (${t})`, v.color.accentText[t], v.color.progress[t], FRAME, /\.tint\(Brand\.accentText\)/, 'the window\'s tint colours the slider');
    mac.has(`progressActive (${t})`, v.color.accentText[t], v.color.progressActive[t], FRAME, /\.tint\(Brand\.accentText\)/, 'the same');
    mac.has(`pagePlay (${t})`, v.color.text[t], v.color.pagePlay[t], CARDS, /struct DesktopPlayDisc[\s\S]*?\.background\(Brand\.playButton, in: Circle\(\)\)/);
  }
  const have = text('apple/Sources/SonusMac/DesktopTheme.swift');
  for (const n of ['raisedHi', 'hover', 'line', 'quiet', 'accentHi', 'good', 'warn', 'bad', 'info', 'toast']) if (!new RegExp(`\\b${n} =`).test(have)) mac.add(`${n} (dark / light)`, null, `${say(v.color[n].dark)} / ${say(v.color[n].light)}`, '');
  mac.is('songRow', SIZE.songRow.mouse, DETAILS, /CoverArt\(store: store, song: song\)\.frame\(width: (\d+)[\s\S]*?\.padding\(\.vertical, compact \? \d+ : (\d+)\)/, m => +m[1] + 2 * m[2]);
  mac.is('songCover', SIZE.songCover.mouse, DETAILS, /CoverArt\(store: store, song: song\)\.frame\(width: (\d+)/);
  mac.is('queueRow', SIZE.queueRow.mouse, PLAYBACK, /struct TrackLabel[\s\S]*?CoverArt\(store: store, song: song\)\.frame\(width: (\d+)/, undefined, 'the cover\'s height; the rows are 9 apart');
  mac.is('libraryRow', SIZE.libraryRow.mouse, SHELL, /maxWidth: \.infinity, minHeight: (\d+)\)/);
  mac.is('card, in a row', SIZE.card.mouse, CONTENT, /card\(\$0\)\.frame\(width: width < 480 \? \d+ : (\d+)\)/, undefined, '126 in a narrow page');
  mac.is('card, in a grid', SIZE.card.mouse, CONTENT, /\.adaptive\(minimum: min\(width, (\d+)\), maximum: (\d+)\)/, m => `${m[1]} to ${m[2]}`);
  mac.is('pageCover and artistCover', `${SIZE.pageCover.mouse} and ${SIZE.artistCover.mouse}`, DETAILS, /let side: CGFloat = small \? (\d+) : min\((\d+), max\((\d+)/, m => `${m[3]} to ${m[2]}`, '117 in a narrow page');
  mac.is('topBar', SIZE.topBar.mouse, 'DesktopShellTopBar.swift', /\.padding\(\.horizontal, compact \? 12 : 20\)\.frame\(height: (\d+)\)/);
  mac.is('playbackBar', SIZE.playbackBar.mouse, PLAYBACK, /\.frame\(height: (\d+)\)\.background\(Brand\.window\)/);
  mac.is('minTarget, "more" in a song\'s row', SIZE.minTarget.mouse, DETAILS, /Menu \{ menu\(song, position\) \} label: \{ Image\(systemName: "ellipsis"\)\.frame\(width: (\d+)/);
  mac.is('minTarget, "more" of a page', SIZE.minTarget.mouse, DETAILS, /Image\(systemName: "ellipsis"\)\.frame\(width: 24, height: (\d+)\)/);
  mac.is('minTarget, a new playlist', SIZE.minTarget.mouse, SHELL, /Image\(systemName: "plus"\)\.frame\(width: (\d+)/);
  mac.is('minTarget, the library\'s filters', SIZE.minTarget.mouse, SHELL, /\.padding\(\.horizontal, 12\)\.frame\(height: (\d+)\)/);
  mac.is('panelGap', SPACE.panelGap.value, FRAME, /HStack\(spacing: (\d+)\) \{[\s\S]*?shellPanel\(\)/);
  mac.is('pageEdge', SPACE.pageEdge.value, CONTENT, /let inset: CGFloat = proxy\.size\.width < \d+ \? \d+ : (\d+)/, undefined, '16 in a page narrower than 530');
  mac.is('cardGap', SPACE.cardGap.value, CONTENT, /LazyHStack\(alignment: \.top, spacing: (\d+)\)/);
  mac.is('corner panel', CORNER.panel.value, FRAME, /clipShape\(RoundedRectangle\(cornerRadius: (\d+), style/);
  mac.is('corner panel, a card\'s cover', CORNER.panel.value, LIBRARY, /clipShape\(RoundedRectangle\(cornerRadius: (\d+)\)\)/, undefined, 'one for every cover');
  mac.is('corner smallCover', CORNER.smallCover.value, LIBRARY, /clipShape\(RoundedRectangle\(cornerRadius: (\d+)\)\)/, undefined, 'one for every cover');
  mac.is('corner row, a song\'s row', CORNER.row.value, DETAILS, /Brand\.raised : Color\.clear, in: RoundedRectangle\(cornerRadius: (\d+)\)/);
  mac.is('corner row, a row of the library', CORNER.row.value, SHELL, /Brand\.raised : \.clear, in: RoundedRectangle\(cornerRadius: (\d+)\)/);
  mac.is('corner row, a quick tile', CORNER.row.value, CARDS, /Brand\.text\.opacity\([\d.]+\), in: RoundedRectangle\(cornerRadius: (\d+)\)/);
  mac.is('fontSize hero', FONT.hero.mouse, DETAILS, /\.system\(size: width >= 700 \? (\d+) : (\d+), weight: \.bold\)/, undefined, '34 in a page narrower than 700');
  mac.is('fontSize pageTitle', FONT.pageTitle.mouse, CONTENT, /size: page \? \(width < 420 \? \d+ : (\d+)\)/, undefined, '29 in a page narrower than 420');
  mac.is('fontSize section', FONT.section.mouse, CONTENT, /size: page \? \([^)]*\) : (\d+)/);
  // the Mac's text styles have a size of their own: body 13, callout 12, caption 10, title3 15
  mac.has('fontSize songTitle', 13, FONT.songTitle.mouse, DETAILS, /Text\(verbatim: song\.title\)\.font\(\.body/, 'the system\'s body');
  mac.has('fontSize secondary, a song\'s artist', 10, FONT.secondary.mouse, DETAILS, /Text\(verbatim: song\.artist\)\.font\(\.caption\)/, 'the system\'s caption');
  mac.has('fontSize figures', 12, FONT.figures.mouse, DETAILS, /playbackTime\(song\.duration\) : "[^"]*"\)\.font\(\.callout\)\.monospacedDigit/, 'the system\'s callout');
  mac.has('fontSize lyrics', 15, FONT.lyrics.mouse, PLAYBACK, /full \? \.title3/, 'the system\'s title3');
  mac.has('font display', 'the system\'s', v.font.display.family, CONTENT, /func heading[\s\S]*?\.font\(\.system\(size/);
  if (!/withAnimation|\.animation\(|\.transition\(/.test(['DesktopContent', 'DesktopContentCards', 'DesktopContentDetails', 'DesktopPlayer', 'PlaybackViews', 'DesktopShellLibrary'].map(f => text(`apple/Sources/SonusMac/${f}.swift`)).join())) mac.add('every motion', null, 'times, curves, page and rows', '', 'nothing moves');
  const DROP = /\(liked \? Brand\.amber : tint \?\? Brand\.graphite\)\.opacity\(scheme == \.dark \? ([\d.]+) : ([\d.]+)\)/;
  mac.is('tint neutral', TINT.neutral.color, BRAND, /graphite = Color\(nsColor: color\(0x(\w{6})\)\)/, m => rgb(m[1]));
  mac.is('tint sample', TINT.sample.value, LIBRARY, /CGContext\(data: bytes\.baseAddress, width: (\d+)/);
  mac.has('tint maxLuminance', 'no limit', TINT.maxLuminance.value, LIBRARY, /let color = NSColor\(srgbRed: CGFloat\(pixel\[0\]\)\/alpha/);
  mac.is('tint height', TINT.height.value, CONTENT, /DesktopBackdrop\([^)]*\)\s*\.frame\(height: (\d+)\)/);
  mac.is('tint topMix (dark)', TINT.topMix.dark, CONTENT, DROP);
  mac.is('tint topMix (light)', TINT.topMix.light, CONTENT, DROP, m => +m[2]);
  mac.has('tint middle, middleShade, middleMix', null, `${TINT.middle.value}, ${TINT.middleShade.value}, ${TINT.middleMix.dark} / ${TINT.middleMix.light}`, CONTENT, /\.opacity\(scheme == \.dark \? [\d.]+ : [\d.]+\), \.clear\]/, 'straight to the panel');
}

// ---------------------------------------------------------------- colours in the code that values.json does not have
const LITERALS = {
  windows: ['src/Sonus', /\.(cs|xaml)$/, [[/"#(\w{8})"|>#(\w{8})</g, m => argb(m[1] ?? m[2])], [/Rgb\(0x(\w\w), 0x(\w\w), 0x(\w\w)\)/g, m => rgb(m[1] + m[2] + m[3])], [/Rgb\((\d+), (\d+), (\d+), (\d+)\)/g, m => ({ ...kitColor(`rgb(${m[1]}, ${m[2]}, ${m[3]})`), opacity: m[4] / 255 })]]],
  android: ['android/app/src/main', /\.(kt|xml)$/, [[/Color\(0x(\w{8})\)/g, m => argb(m[1])], [/<color name="\w+">#(\w{6})</g, m => rgb(m[1])], [/Color\.White(?:\.copy\(alpha = ([\d.]+)f\))?/g, m => ({ color: '#FFFFFF', opacity: +(m[1] ?? 1) })]]],
  web: ['web/src', /\.(css|js)$/, [[/#([0-9a-f]{6})\b/gi, m => rgb(m[1])], [/#(fff)\b/g, () => rgb('FFFFFF')], [/rgba\([^)]*\)/g, m => kitColor(m[0])]]],
  mac: ['apple/Sources', /\.swift$/, [[/0x([0-9A-F]{6})\b/g, m => rgb(m[1])]]],
};
const ours = [...Object.values(v.color).flatMap(c => [c.dark, c.light]), TINT.neutral.color];
const extra = [];
for (const [id, [dir, kind, patterns]] of Object.entries(LITERALS)) {
  if (only && only !== id) continue;
  const found = new Map();
  for (const f of readdirSync(join(root, dir), { recursive: true }).map(f => `${dir}/${f.replaceAll('\\', '/')}`).filter(f => kind.test(f) && !/\/(obj|bin)\//.test(f) && !(f in FILES)).sort()) {
    for (const [re, read] of patterns) for (const m of text(f).matchAll(re)) {
      const c = read(m);
      if (ours.some(o => sameColor(o, c)) || c.opacity === 0) continue;
      const places = found.get(say(c)) ?? found.set(say(c), new Set()).get(say(c));
      places.add(`${f.split('/').pop()}:${text(f).slice(0, m.index).split('\n').length}`);
    }
  }
  for (const [c, places] of [...found].sort()) extra.push({ client: id, color: c, where: [...places] });
}

// ---------------------------------------------------------------- the list
const table = (head, lines) => {
  const widths = head.map((h, i) => Math.max(h.length, ...lines.map(l => l[i].length)));
  return [head, widths.map(w => '-'.repeat(w)), ...lines].map(l => l.map((c, i) => c.padEnd(widths[i])).join('  ').trimEnd()).join('\n');
};
const listed = rows.filter(r => all || !r.equal);
console.log(table(all ? ['client', '', 'value', 'theirs', 'ours', 'where', 'note'] : ['client', 'value', 'theirs', 'ours', 'where', 'note'], listed.map(r => [r.client, ...(all ? [r.equal ? '=' : 'x'] : []), r.name, r.theirs, r.ours, r.where, r.note])));
const count = id => `${id} ${rows.filter(r => r.client === id && !r.equal).length} of ${rows.filter(r => r.client === id).length}`;
console.log(`\nDifferent: ${[...new Set(rows.map(r => r.client))].map(count).join(', ')}.`);
if (extra.length) console.log(`\nColours in their code that values.json does not have:\n${table(['client', 'colour', 'where'], extra.map(e => [e.client, e.color, e.where.length > 4 ? `${e.where.slice(0, 4).join(', ')} and ${e.where.length - 4} more` : e.where.join(', ')]))}`);
if (lost.length) { console.error(`\nNo longer found in the code (look elsewhere in compare.mjs):\n${lost.map(l => `  ${l}`).join('\n')}`); process.exit(1); }
