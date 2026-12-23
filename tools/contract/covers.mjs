// Covers against the real Navidrome (docs/navidrome-retirement.md, 3.1): makes a small library of the hard cases (every
// format with its pictures, several pictures of several types in one file, folders of discs, image files that compete,
// artists' pictures at every place one is looked for, playlists with pictures of their own), lets the frozen Navidrome
// scan it and settle every cover, under several settings, and has the Rust server look for each of them anew:
//
//   node tools/contract/covers.mjs [--keep] [--only <settings>]
//
// `sonus-server artwork-check` compares (server/src/artwork/check.rs): the source, the file and its time, the picture's
// hash, kind and size, and the way there. Nobody outside is asked by either side (EnableExternalServices=false).
//
// Then `getCoverArt` for every item, asked of both servers (diff.mjs), twice: with the notes, and of a copy where nothing is
// noted, so that each looks for the picture while the client waits (server/src/library/media.rs). That copy takes no notes,
// so that it stays that way. Every answer must be the Rust server's own, and enough of them pictures.
//
// Then this server's own worker (artwork/worker.rs) settles every cover of a copy where nothing is noted, and its notes, the
// pictures' rows and files, and what it could not settle are held against Navidrome's.
//
// With SONUS_TEST_NAVIDROME_OFF=1 (lib/off.mjs) the server that is asked for the covers runs without Navidrome, its own worker
// beside the answers.
//
// The sets of settings run at the same time. Not here, because the two differ on purpose: a picture that is broken after its header (Navidrome decodes it whole and
// gives up on it), one only ffmpeg finds, and one in a WMA file.
import { execFile, execFileSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';
import { parseArgs, promisify } from 'node:util';
import { deflateSync, crc32 } from 'node:zlib';
import { WORK, checkpoint, freePort, navidromeEnv, navidromeExe, startNavidrome } from '../fixtures/lib/navidrome.mjs';
import { flac, m4a, mp3, oggVorbis, opus, wav } from '../fixtures/lib/formats.mjs';
import { u16be, u16le, u32be, u32le } from '../fixtures/lib/bits.mjs';
import { id3v2 } from '../fixtures/lib/tags.mjs';
import { cargoRunArgs } from './lib/cargo.mjs';
import { withoutNavidrome } from './lib/off.mjs';

const { values } = parseArgs({ options: { keep: { type: 'boolean' }, only: { type: 'string' } } });
const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..'), work = join(WORK, 'covers'), music = join(work, 'music'), second = join(work, 'second library');

// ---------------------------------------------------------------- pictures, no two alike
let made = 0;
const base = ['al0', 'al12'].map(name => readFileSync(join(root, 'tools/demo-server/covers', `${name}.jpg`)));
/** A JPEG: one of the demo's covers with something after its end. */
const jpg = () => Buffer.concat([base[made % 2], Buffer.from(`picture ${++made}`)]);
/** A PNG of one colour. */
function png() {
  const n = ++made, size = 8 + (n % 5);
  const chunk = (type, data) => { const body = Buffer.concat([Buffer.from(type), data]); return Buffer.concat([u32be(data.length), body, u32be(crc32(body))]); };
  const row = Buffer.concat([Buffer.from([0]), ...Array(size).fill(Buffer.from([n & 255, (n * 7) & 255, (n * 31) & 255]))]);
  return Buffer.concat([Buffer.from('89504e470d0a1a0a', 'hex'), chunk('IHDR', Buffer.concat([u32be(size), u32be(size), Buffer.from([8, 2, 0, 0, 0])])),
    chunk('IDAT', deflateSync(Buffer.concat(Array(size).fill(row)))), chunk('IEND', Buffer.alloc(0))]);
}
const gif = () => { const n = ++made; return Buffer.concat([Buffer.from('GIF89a'), u16le(1), u16le(1), Buffer.from([0x80, 0, 0, n & 255, n >> 8, 9, 255, 255, 255, 0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0, 0x3b])]); };
const webp = () => Buffer.from('UklGRhoAAABXRUJQVlA4TA0AAAAvAAAAEAcQERGIiP4HAA==', 'base64');
const bmp = () => Buffer.concat([Buffer.from('BM'), u32le(++made), Buffer.alloc(60)]);

// ---------------------------------------------------------------- songs
const synchsafe = n => Buffer.from([(n >> 21) & 0x7f, (n >> 14) & 0x7f, (n >> 7) & 0x7f, n & 0x7f]);
const latin1 = s => Buffer.from(s, 'latin1');
/** Frames added to a tag of the fixtures' (ID3v2.4), or one of another version written anew from the few tags given. */
function id3(tags, pictures = [], { version = 4, before = [], unsync = false } = {}) {
  const frame = (id, body) => version === 2 ? Buffer.concat([latin1(id), Buffer.from([body.length >> 16, (body.length >> 8) & 255, body.length & 255]), body])
    : Buffer.concat([latin1(id), version === 4 ? synchsafe(body.length) : u32be(body.length), Buffer.from([0, 0]), body]);
  const text = (id, v) => frame(id, Buffer.concat([Buffer.from([1, 0xff, 0xfe]), Buffer.from(v, 'utf16le')]));
  const apic = p => {
    const mime = p.data[0] === 0xff ? 'image/jpeg' : 'image/png', type = Buffer.from([p.type ?? 3]);
    // the description in UTF-16 when there is one
    const said = p.description ? Buffer.concat([type, Buffer.from([0xff, 0xfe]), Buffer.from(p.description, 'utf16le'), Buffer.alloc(2)]) : Buffer.concat([type, Buffer.alloc(1)]);
    const enc = Buffer.from([p.description ? 1 : 0]);
    return version === 2 ? frame('PIC', Buffer.concat([enc, latin1(mime === 'image/jpeg' ? 'JPG' : 'PNG'), said, p.data])) : frame('APIC', Buffer.concat([enc, latin1(mime), Buffer.alloc(1), said, p.data]));
  };
  let body;
  if (version === 4) body = Buffer.concat([...before, id3v2(tags).subarray(10), ...pictures.map(apic)]);
  else {
    const names = version === 2 ? { title: 'TT2', artist: 'TP1', albumArtist: 'TP2', album: 'TAL' } : { title: 'TIT2', artist: 'TPE1', albumArtist: 'TPE2', album: 'TALB' };
    body = Buffer.concat([...before, ...Object.entries(names).filter(([k]) => tags[k]).map(([k, id]) => text(id, tags[k])), ...pictures.map(apic)]);
  }
  if (unsync) body = Buffer.from([...body].flatMap((b, i) => (b === 0xff && ((body[i + 1] ?? 0) >= 0xe0 || body[i + 1] === 0) ? [b, 0] : [b])));
  return Buffer.concat([latin1('ID3'), Buffer.from([version, 0, unsync ? 0x80 : 0]), synchsafe(body.length), body]);
}
const sound = mp3({ tags: {}, seconds: 1 }).subarray(10);
/** An APEv2 tag: [key, value, binary]. */
function ape(items) {
  const body = Buffer.concat(items.map(([key, value, binary]) => { const v = Buffer.from(value); return Buffer.concat([u32le(v.length), u32le(binary ? 2 : 0), latin1(key), Buffer.alloc(1), v]); }));
  const end = flags => Buffer.concat([latin1('APETAGEX'), u32le(2000), u32le(body.length + 32), u32le(items.length), u32le(flags), Buffer.alloc(8)]);
  return Buffer.concat([end(0xa0000000), body, end(0x80000000)]);
}
const apeTags = t => [['Title', t.title], ['Artist', t.artist], ['Album Artist', t.albumArtist], ['Album', t.album]];
const chunk = (id, body, big) => Buffer.concat([latin1(id), big ? u32be(body.length) : u32le(body.length), body, Buffer.alloc(body.length % 2)]);
const u64be = n => Buffer.concat([u32be(0), u32be(n)]), u64le = n => Buffer.concat([u32le(n), u32le(0)]);
const dffChunk = (id, body) => Buffer.concat([latin1(id), u64be(body.length), body, Buffer.alloc(body.length % 2)]);
const flacPictures = (file, pictures) => Buffer.concat([file.subarray(0, 42), ...pictures.map(p => {
  const mime = latin1(p.data[0] === 0xff ? 'image/jpeg' : 'image/png');
  const body = Buffer.concat([u32be(p.type ?? 3), u32be(mime.length), mime, u32be(0), u32be(8), u32be(8), u32be(24), u32be(0), u32be(p.data.length), p.data]);
  return Buffer.concat([Buffer.from([6, body.length >> 16, (body.length >> 8) & 255, body.length & 255]), body]);
}), file.subarray(42)]);
/** The formats: tags and pictures ({ data, type, description }) → the file. */
const FORMATS = {
  mp3: (t, p, o) => Buffer.concat([id3(t, p, o), sound]),
  flac: (t, p) => flacPictures(flac({ tags: t, seconds: 0.3 }), p),
  wav: (t, p, o) => { const file = wav({ tags: {}, seconds: 0.3 }), at = file.indexOf('id3 '); return Buffer.concat([file.subarray(0, at), chunk('id3 ', id3(t, p, o))]); },
  aiff: (t, p, o) => {
    const comm = Buffer.concat([u16be(1), u32be(4410), u16be(16), Buffer.from('400eac44000000000000', 'hex')]);
    const body = Buffer.concat([latin1('AIFF'), chunk('COMM', comm, true), chunk('SSND', Buffer.alloc(8 + 8820), true), chunk('ID3 ', id3(t, p, o), true)]);
    return Buffer.concat([latin1('FORM'), u32be(body.length), body]);
  },
  dsf: (t, p, o) => {
    const data = Buffer.alloc(8192), tag = id3(t, p, o), at = 28 + 52 + 12 + data.length;
    return Buffer.concat([latin1('DSD '), u64le(28), u64le(at + tag.length), u64le(at), latin1('fmt '), u64le(52), u32le(1), u32le(0), u32le(2), u32le(2), u32le(2822400), u32le(1), u64le(32768), u32le(4096), u32le(0),
      latin1('data'), u64le(12 + data.length), data, tag]);
  },
  dff: (t, p, o) => {
    const prop = Buffer.concat([latin1('SND '), dffChunk('FS  ', u32be(2822400)), dffChunk('CHNL', Buffer.concat([u16be(2), latin1('SLFTSRGT')])), dffChunk('CMPR', latin1('DSD \0'))]);
    const body = Buffer.concat([latin1('DSD '), dffChunk('FVER', u32be(0x01050000)), dffChunk('PROP', prop), dffChunk('DSD ', Buffer.alloc(8192)), dffChunk('ID3 ', id3(t, p, o))]);
    return Buffer.concat([latin1('FRM8'), u64be(body.length), body]);
  },
  // TagLib takes the tag of a Monkey's Audio or WavPack file whatever its sound is
  ape: (t, p) => Buffer.concat([latin1('MAC '), Buffer.alloc(200), ape([...apeTags(t), ...p.map(q => [q.key ?? 'Cover Art (Front)', q.data, true])])]),
  wv: (t, p) => Buffer.concat([latin1('wvpk'), Buffer.alloc(200), ape([...apeTags(t), ...p.map(q => [q.key ?? 'Cover Art (Front)', q.data, true])])]),
  ogg: (t, p) => oggVorbis({ tags: t, cover: p[0]?.data, seconds: 0.3 }), opus: (t, p) => opus({ tags: t, cover: p[0]?.data, seconds: 0.3 }), m4a: (t, p) => m4a({ tags: t, cover: p[0]?.data, seconds: 0.3 }),
};

// ---------------------------------------------------------------- the library
const put = (path, data) => { const file = join(music, path); mkdirSync(dirname(file), { recursive: true }); writeFileSync(file, data); };
/** A song at `path` (its extension is its format), of the album and artist its folders name unless said otherwise. */
function song(path, pictures = [], { options, ...tags } = {}) {
  const parts = path.split('/'), format = path.split('.').pop();
  put(path, FORMATS[format]({ title: parts.at(-1), artist: parts[0], albumArtist: parts[0], album: parts[1], ...tags }, pictures, options));
}
function library() {
  rmSync(work, { recursive: true, force: true });
  const front = { data: null, type: 3 };
  // every format: a picture that is not a cover, a back cover, then the front one; nothing in the folder
  const several = () => [{ data: png(), type: 6 }, { data: png(), type: 4, description: 'back · 背面' }, { ...front, data: jpg(), description: 'front' }];
  for (const format of ['mp3', 'flac', 'wav', 'aiff', 'dsf', 'dff']) {
    song(`Formats/In ${format}/1.${format}`, several());
    song(`Formats/Only a back cover in ${format}/1.${format}`, [{ data: png(), type: 6 }, { data: png(), type: 4 }]);
    song(`Formats/No cover in ${format}/1.${format}`, [{ data: png(), type: 8 }, { data: png(), type: 0 }]);
    song(`Formats/None in ${format}/1.${format}`);
  }
  for (const format of ['ogg', 'opus', 'm4a']) { song(`Formats/In ${format}/1.${format}`, [{ data: jpg() }]); song(`Formats/None in ${format}/1.${format}`); }
  const named = (name, data) => Buffer.concat([latin1(name), Buffer.alloc(1), data]);
  for (const format of ['ape', 'wv']) {
    song(`Formats/In ${format}/1.${format}`, [{ data: named('back.png', png()), key: 'Cover Art (Back)' }, { data: named('front.jpg', jpg()), key: 'COVER ART (FRONT)' }]);
    song(`Formats/Only a back cover in ${format}/1.${format}`, [{ data: png(), key: 'Cover Art (Back)' }]);
    song(`Formats/None in ${format}/1.${format}`);
  }
  // ID3v2 in its other versions, unsynchronised, and with a frame nobody can read before the picture
  for (const version of [2, 3]) for (const format of ['mp3', 'wav', 'dsf']) song(`Tags/ID3v2.${version} in ${format}/1.${format}`, several(), { options: { version } });
  song('Tags/Unsynchronised/1.mp3', several(), { options: { version: 3, unsync: true } });
  song('Tags/A bad frame/1.mp3', several(), { options: { before: [Buffer.concat([latin1('RVA2'), synchsafe(1), Buffer.from([0, 0, 65])])] } });
  song('Tags/A bad frame/2.dsf', several(), { options: { before: [Buffer.concat([latin1('RVA2'), synchsafe(1), Buffer.from([0, 0, 65])])] } });
  const t = { title: 'APE behind ID3', artist: 'Tags', albumArtist: 'Tags', album: 'APE behind ID3' };
  put('Tags/APE behind ID3/1.mp3', Buffer.concat([id3(t), sound, ape([['Cover Art (Front)', jpg(), true]])]));
  put('Tags/APE and ID3/1.mp3', Buffer.concat([id3({ ...t, album: 'APE and ID3' }, [{ data: jpg() }]), sound, ape([['Cover Art (Front)', jpg(), true]])]));
  // a tag that does not start the file (Navidrome reads none, so it asks for no picture; the Rust scanner reads the first
  // two), two kinds of tags in one, and names that do not say what is inside
  const made = album => ({ ...t, album });
  put('Tags/After zeroes/1.mp3', Buffer.concat([Buffer.alloc(5000), id3(made('After zeroes'), several()), sound]));
  put('Tags/After junk/1.mp3', Buffer.concat([latin1('junk ID junk '.repeat(40)), id3(made('After junk'), several()), sound]));
  put('Tags/After the sound/1.mp3', Buffer.concat([sound, id3(made('After the sound'), several()), sound]));
  put('Tags/ID3 before FLAC/1.flac', Buffer.concat([id3(made('ID3 before FLAC'), [{ data: jpg() }]), FORMATS.flac(made('ID3 before FLAC'), [{ data: png(), type: 6 }, { data: jpg() }])]));
  put('Tags/ID3 before FLAC, the only picture/1.flac', Buffer.concat([id3(made('ID3 before FLAC, the only picture'), [{ data: jpg() }]), FORMATS.flac(made('ID3 before FLAC, the only picture'), [])]));
  put('Tags/Bad ID3 before FLAC/1.flac', Buffer.concat([id3(made('Bad ID3 before FLAC'), [], { before: [Buffer.concat([latin1('RVA2'), synchsafe(1), Buffer.from([0, 0, 65])])] }), FORMATS.flac(made('Bad ID3 before FLAC'), [{ data: jpg() }])]));
  put('Tags/oga/1.oga', FORMATS.ogg(made('oga'), [{ data: jpg() }]));
  put('Tags/Opus called ogg/1.ogg', FORMATS.opus(made('Opus called ogg'), [{ data: jpg() }]));
  put('Tags/Vorbis called opus/1.opus', FORMATS.ogg(made('Vorbis called opus'), [{ data: jpg() }]));
  put('Tags/FLAC called ogg/1.ogg', FORMATS.flac(made('FLAC called ogg'), [{ data: jpg() }]));
  // the songs of an album: the first with a picture stands for it
  song('Songs/Second has it/1.mp3'); song('Songs/Second has it/2.mp3', [{ data: jpg() }]); song('Songs/Second has it/3.flac', [{ data: jpg() }]);
  // image files that compete
  const files = (album, names, pictures = []) => { song(`Files/${album}/1.mp3`, pictures); for (const [name, data] of Object.entries(names)) put(`Files/${album}/${name}`, data); };
  files('Cover before folder', { 'folder.jpg': jpg(), 'cover.jpg': jpg(), 'front.png': png() }, [{ data: jpg() }]);
  files('Folder before front', { 'front.jpg': jpg(), 'Folder.PNG': png() }, [{ data: jpg() }]);
  files('Front', { 'FRONT.gif': gif(), 'back.jpg': jpg() });
  files('Numbers', { 'cover.10.jpg': jpg(), 'cover.2.jpg': jpg(), 'cover.jpeg': jpg() });
  files('Only numbers', { 'cover.10.jpg': jpg(), 'cover.2.jpg': jpg() });
  files('Other images', { 'scan.jpg': jpg(), 'cover.txt': 'no picture' }, [{ data: jpg() }]);
  files('Other images and nothing else', { 'scan.jpg': jpg() });
  files('WebP', { 'cover.webp': webp() });
  files('A picture nobody decodes', { 'cover.bmp': bmp() });
  files('Too large', { 'cover.jpg': Buffer.concat([jpg(), Buffer.alloc(20_000_000)]) });
  files('JFIF', { 'cover.jfif': jpg() });
  files('An icon', { 'cover.ico': Buffer.concat([Buffer.from([0, 0, 1, 0, 1, 0]), latin1("an icon"), Buffer.alloc(40)]) });
  files('A name with letters · 封面', { 'Cover.jpg': jpg() });
  files('Nothing', {});
  // folders of discs
  const discs = (album, folders, more = {}) => { for (const [i, folder] of folders.entries()) song(`Discs/${album}/${folder}/1.mp3`, [], { album, disc: [i + 1, folders.length], title: `${album} ${i}` }); for (const [n, d] of Object.entries(more)) put(`Discs/${album}/${n}`, d); };
  discs('Cover above', ['CD1', 'CD2'], { 'cover.jpg': jpg() });
  discs('Covers above and in a disc', ['CD1', 'CD2'], { 'cover.jpg': jpg(), 'CD2/cover.jpg': jpg() });
  discs('Covers in the discs', ['CD1', 'CD2'], { 'CD1/cover.jpg': jpg(), 'CD2/cover.jpg': jpg() });
  discs('Folder in a disc, cover above', ['CD1', 'CD2'], { 'CD1/folder.jpg': jpg(), 'cover.jpg': jpg() });
  discs('One disc, cover above', ['CD1'], { 'cover.jpg': jpg() });
  discs('One disc with an image, cover above', ['CD1'], { 'cover.jpg': jpg(), 'CD1/scan.jpg': jpg() });
  discs('Another album beside', ['CD1', 'CD2'], { 'cover.jpg': jpg() }); song('Discs/Another album beside/Bonus/1.mp3', [], { album: 'Bonus' });
  discs('Songs above, too', ['CD1', 'CD2'], { 'cover.jpg': jpg() }); song('Discs/Songs above, too/1.mp3', [], { album: 'Loose' });
  discs('100% _odd_ name', ['CD1', 'CD2'], { 'cover.jpg': jpg() });
  put('At the root/cover.jpg', jpg()); put('cover.jpg', jpg()); song('Root song.mp3', [], { artist: 'Nobody', albumArtist: 'Nobody', album: 'At the root of all' });
  // artists
  const albums = (artist, names, more = {}) => { for (const name of names) song(`${artist}/${name}/1.mp3`); for (const [n, d] of Object.entries(more)) put(`${artist}/${n}`, d); };
  albums('Artist file, two albums', ['One', 'Two'], { 'artist.jpg': jpg(), 'One/artist.jpg': jpg() });
  albums('Artist file, one album', ['One'], { 'artist.png': png() });
  albums('Capital A', ['One', 'Two'], { 'Artist.jpg': jpg() });
  albums('In the album', ['One', 'Two'], { 'Two/Artist.jpg': jpg(), 'One/artist.2.jpg': jpg() });
  albums('Numbers here', ['One', 'Two'], { 'artist.3.jpg': jpg(), 'artist.jpg': jpg(), 'artist.nfo': 'no picture' });
  albums('Image folder', ['One'], {});
  albums('Nothing at all', ['One', 'Two']);
  song('Genre/Deep/Down/One/1.mp3', [], { artist: 'Deep Down', albumArtist: 'Deep Down', album: 'Deep One' }); song('Genre/Deep/Down/Two/1.mp3', [], { artist: 'Deep Down', albumArtist: 'Deep Down', album: 'Deep Two' });
  put('Genre/artist.jpg', jpg()); // two folders above the artist's
  song('Genre/Deep/Deeper/Still/Down/One/1.mp3', [], { artist: 'Too Deep', albumArtist: 'Too Deep', album: 'Too Deep One' }); song('Genre/Deep/Deeper/Still/Down/Two/1.mp3', [], { artist: 'Too Deep', albumArtist: 'Too Deep', album: 'Too Deep Two' });
  song('Scattered/A/1.mp3', [], { artist: 'Scattered', albumArtist: 'Scattered', album: 'Scattered A' }); song('Elsewhere/B/1.mp3', [], { artist: 'Scattered', albumArtist: 'Scattered', album: 'Scattered B' });
  song('Guests/Only a guest/1.mp3', [], { artist: 'Only a guest' });
  song('Several/Two artists/1.flac', [], { artists: ['Duo One', 'Duo Two'], artist: 'Duo One & Duo Two', albumArtists: ['Duo One', 'Duo Two'], albumArtist: 'Duo One & Duo Two' });
  put('Several/Two artists/artist.jpg', jpg());
  // an artist in two libraries, in a folder of the same name
  song('In two libraries/One/1.mp3'); put('In two libraries/artist.jpg', jpg());
  const other = (path, data) => { const file = join(second, path); mkdirSync(dirname(file), { recursive: true }); writeFileSync(file, data); };
  for (const album of ['One', 'Two']) other(`In two libraries/${album}/1.mp3`, FORMATS.mp3({ title: '1', artist: 'In two libraries', albumArtist: 'In two libraries', album }, []));
  other('Only in the second/One/1.mp3', FORMATS.mp3({ title: '1', artist: 'Only in the second', albumArtist: 'Only in the second', album: 'One' }, [])); other('Only in the second/artist.jpg', jpg()); other('Only in the second/One/cover.jpg', jpg());
  mkdirSync(join(work, 'artists'), { recursive: true });
  writeFileSync(join(work, 'artists', 'IMAGE folder.jpg'), jpg()); writeFileSync(join(work, 'artists', 'Capital A.txt'), 'no picture'); writeFileSync(join(work, 'artists', 'In the album.png'), png());
  // playlists
  const list = (name, lines) => put(`Lists/${name}`, `#EXTM3U\n${lines.join('\n')}\n`), songs = ['../Files/Front/1.mp3', '../Files/WebP/1.mp3'];
  list('Beside.m3u', songs); put('Lists/BESIDE.jpg', jpg());
  list('Named.m3u', ['#EXTALBUMARTURL:pictures/named here.png', ...songs]); put('Lists/pictures/named here.png', png());
  list('Named and beside.m3u8', ['#EXTALBUMARTURL:pictures/named here.png', ...songs]); put('Lists/Named and beside.gif', gif());
  list('Named, not there.m3u', ['#EXTALBUMARTURL:pictures/nowhere.png', ...songs]);
  list('Put together.m3u', ['../Files/Front/1.mp3', '../Files/Numbers/1.mp3', '../Files/WebP/1.mp3', '../Formats/In mp3/1.mp3', '../Formats/In flac/1.flac']);
  list('Songs without covers.m3u', ['../Files/Nothing/1.mp3']);
  put('Lists/Smart.nsp', JSON.stringify({ all: [{ is: { filetype: 'flac' } }] })); put('Lists/Smart.png', png());
}

// ---------------------------------------------------------------- the settings it is settled under
const SETTINGS = {
  default: {},
  'embedded first': { ND_COVERARTPRIORITY: 'embedded, Cover.*, [f]*.jpg', ND_ARTISTARTPRIORITY: 'album/artist.*,artist.*', ND_ENABLEMEDIAFILECOVERART: 'false' },
  'image folder': { ND_COVERARTPRIORITY: 'front.*,,external,folder.*,cover.*', ND_ARTISTARTPRIORITY: 'image-folder, external, artist.*, Scan.*', ND_ARTISTIMAGEFOLDER: join(work, 'artists'), ND_MAXIMAGESIZE: '20MB' },
};

/** Runs a program to its end, others at the same time: what it said, and its exit code. */
const ran = async (program, args, options = {}) => {
  try { return { said: (await promisify(execFile)(program, args, { maxBuffer: 1 << 28, windowsHide: true, ...options })).stdout, code: 0 }; }
  catch (e) { return { said: `${e.stdout ?? ''}${e.stderr ?? e}`, code: typeof e.code === 'number' ? e.code : 2 }; }
};
const server = (args, env, cwd) => ran('cargo', cargoRunArgs(join(root, 'server/Cargo.toml'), { extra: ['--', ...args] }), { env, cwd });
const sleep = ms => new Promise(done => setTimeout(done, ms));
async function settle(name, settings, exe) {
  const lines = [], print = line => lines.push(line);
  const ours = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.toUpperCase().startsWith('ND_')));
  const data = join(work, `data-${name.replaceAll(' ', '-')}`), file = join(data, 'navidrome.db');
  mkdirSync(join(data, 'resources'), { recursive: true });
  cpSync(join(root, 'server/navidrome-overlay/resources/mime_types.yaml'), join(data, 'resources/mime_types.yaml')); // DSDIFF, too
  const env = { ...navidromeEnv({ data, music, port: await freePort(), encryptionKey: randomBytes(16).toString('hex'), scanOnStartup: true }), ND_SONUS_TWOFACTOR: 'off', ...settings };
  const nd = await startNavidrome(exe, env);
  const rows = (sql, ...args) => { const db = new DatabaseSync(file, { readOnly: true }); try { return db.prepare(sql).all(...args); } finally { db.close(); } };
  /** Until nothing is queued but what has failed. */
  const drained = async () => { for (let i = 0; i < 240; i++) { if (!rows('SELECT 1 FROM artwork_queue WHERE attempts = 0').length) return; await sleep(500); } throw new Error('the covers are not settled'); };
  try {
    const admin = { username: 'admin', password: randomBytes(12).toString('hex') };
    const token = (await (await fetch(`${nd.url}/auth/createAdmin`, { method: 'POST', body: JSON.stringify(admin) })).json()).token;
    for (let i = 0; i < 240 && rows('SELECT 1 FROM library WHERE last_scan_at > last_scan_started_at').length === 0; i++) await sleep(250);
    const songsIn = folder => readdirSync(folder, { recursive: true }).filter(f => /\.(mp3|flac|wav|aiff|dsf|dff|ape|wv|ogg|oga|opus|m4a)$/.test(f)).length;
    const wanted = songsIn(music) + songsIn(second);
    const added = await fetch(`${nd.url}/api/library`, { method: 'POST', headers: { 'X-ND-Authorization': `Bearer ${token}` }, body: JSON.stringify({ name: 'Second', path: second }) });
    if (!added.ok) throw new Error(`the second library: HTTP ${added.status} ${await added.text()}`);
    // (the scan a new library starts is refused while another one runs: it is asked for again)
    const scan = () => fetch(`${nd.url}/rest/startScan?u=${admin.username}&p=${admin.password}&v=1.16.1&c=covers`).then(r => r.arrayBuffer());
    for (let i = 0; i < 240 && rows('SELECT count(*) n FROM media_file')[0].n < wanted; i++) { await sleep(250); if (i % 40 === 39) await scan(); }
    const songs = rows('SELECT id FROM media_file');
    if (songs.length !== wanted) throw new Error(`${wanted} songs were made, ${songs.length} are in the library`);
    await drained();
    // uploads, and a radio that is not looked at
    const upload = async (what, where, picture, type) => {
      const id = rows(`SELECT id FROM ${what} WHERE name = ?`, where)[0]?.id; if (!id) throw new Error(`no ${what} ${where}`);
      const form = new FormData(); form.append('image', new Blob([picture], { type }), type === 'image/png' ? 'x.png' : 'x.jpg');
      const r = await fetch(`${nd.url}/api/${what}/${id}/image`, { method: 'POST', headers: { 'X-ND-Authorization': `Bearer ${token}` }, body: form });
      if (!r.ok) throw new Error(`upload for ${where}: HTTP ${r.status} ${await r.text()}`);
    };
    await upload('artist', 'Numbers here', png(), 'image/png'); await upload('playlist', 'Beside', jpg(), 'image/jpeg');
    // a song's own picture is looked for when somebody looks at it
    for (const { id } of songs) await fetch(`${nd.url}/rest/getCoverArt?id=mf-${id}&u=${admin.username}&p=${admin.password}&v=1.16.1&c=covers`).then(r => r.arrayBuffer());
    await sleep(1000); await drained();
    // the owner's command beside the running server: its worker looks for them again
    // (which notes the settings the covers were found by: the same value as Navidrome's)
    const settled = () => rows("SELECT value FROM property WHERE id = 'ArtConfFingerprint'")[0]?.value, before = settled();
    for (const which of ['--all', `al-${rows('SELECT id FROM album ORDER BY id LIMIT 1')[0].id}`]) {
      const { said, code } = await server(['artwork-refresh', which], { ...ours, ...env }, data);
      if (code || !/^[1-9]\d* covers are looked for again/m.test(said)) throw new Error(`artwork-refresh ${which}: ${said}`);
      await drained();
    }
    if (!before || settled() !== before) throw new Error(`the settings about covers: ${before} by Navidrome, ${settled()} by this server`);
  } finally { await nd.stop(); }
  await checkpoint(file);
  const failed = rows("SELECT item_kind, item_id, trace FROM artwork_queue");
  let { said, code } = await server(['artwork-check', '--db', file, '--songs', '1000', '--list', '60'], { ...ours, ...env }, data);
  print(`\n== ${name}: ${songs_(rows)}\n${said.trim()}`);
  // nothing was touched since, so nothing may be excused
  if (!/\d+ compared, 0 changed or gone since, 0 gone/.test(said)) { print('something was left out'); code ||= 1; }
  code = Math.max(code, await worked(file, data, { ...ours, ...env }, print));
  for (const noted of [true, false]) code = Math.max(code, await answers(file, data, settings, noted, print));
  if (failed.length) print(`Navidrome could not settle ${failed.length}: ${failed.map(f => `${f.item_kind} ${f.item_id} ${f.trace}`).join('\n  ')}`);
  return { code, said: lines.join('\n') };
}
/** This server's worker on a copy where nothing is noted, held against what Navidrome noted: 0, the same. */
async function worked(file, data, env, print) {
  const copy = `${file}.worked.db`, store = join(data, 'worked');
  cpSync(file, copy); rmSync(store, { recursive: true, force: true });
  const query = (path, ...sqls) => { const db = new DatabaseSync(path); try { return sqls.map(sql => (/^SELECT/.test(sql) ? db.prepare(sql, { readBigInts: true }).all().map(r => JSON.stringify(Object.values(r).map(String))) : db.exec(sql))); } finally { db.close(); } };
  query(copy, 'DELETE FROM item_artwork', 'DELETE FROM artwork', 'DELETE FROM artwork_queue');
  const { said, code } = await server(['artwork-settle', '--db', copy, '--store', store], env, data);
  print(`-- settled by this server's worker: ${said.trim().split('\n').pop()}`);
  if (code) return code;
  // a playlist's cover made of its albums' is another every time, and Navidrome notes the way to those covers with it
  const made = "SELECT hash FROM item_artwork WHERE source = 'generated'";
  const sqls = [
    `SELECT item_kind, item_id, source, iif(hash IN (${made}), 'made', hash), source_path, ref_mtime, iif(item_kind = 'pl', '', CAST(trace AS TEXT)), CAST(last_failure AS TEXT) FROM item_artwork`,
    // (Navidrome keeps a picture an upload has replaced until its daily clearing)
    `SELECT hash, mime, width, height, size_bytes FROM artwork WHERE hash IN (SELECT hash FROM item_artwork) AND hash NOT IN (${made})`,
    'SELECT item_kind, item_id, attempts > 0, CAST(trace AS TEXT) FROM artwork_queue',
    "SELECT hash FROM item_artwork WHERE source NOT IN ('generated', '')",
  ];
  const [theirs, ours] = [file, copy].map(path => query(path, ...sqls).map(rows => new Set(rows)));
  // the files of the pictures somebody has, by their bytes
  const files = (folder, noted) => new Set(readdirSync(folder, { recursive: true, withFileTypes: true }).filter(f => f.isFile() && noted.has(JSON.stringify([f.name.split('.')[0]])))
    .map(f => `${f.name} ${createHash('sha256').update(readFileSync(join(f.parentPath, f.name))).digest('hex').slice(0, 12)}`));
  theirs[4] = files(join(data, 'artwork/hashed'), theirs[3]); ours[4] = files(store, ours[3]);
  let different = 0;
  for (const [n, what] of [[0, 'notes'], [1, 'pictures'], [2, 'not settled'], [4, 'files']]) {
    const only = [[...theirs[n]].filter(row => !ours[n].has(row)), [...ours[n]].filter(row => !theirs[n].has(row))];
    different += only[0].length + only[1].length;
    print(`${what}: ${ours[n].size} (Navidrome ${theirs[n].size})`);
    only.forEach((rows, side) => rows.slice(0, 12).forEach(row => print(`  ✗ only ${['Navidrome', 'this server'][side]}: ${row}`)));
  }
  if (!theirs[0].size || !theirs[4].size) { print('✗ Navidrome noted nothing: nothing was compared'); return 1; }
  return code || (different ? 1 : 0);
}
/** Every cover asked of both servers: 0, the same. */
async function answers(file, data, settings, noted, print) {
  const copy = `${file}.${noted ? 'noted' : 'nothing-noted'}.db`, corpus = `${file}.covers.json`;
  cpSync(file, copy);
  const db = new DatabaseSync(copy);
  // (the Sonus server takes a database with one library only)
  for (const { name } of db.prepare("SELECT m.name FROM sqlite_master m JOIN pragma_table_info(m.name) c ON c.name = 'library_id' WHERE m.type = 'table'").all()) db.exec(`DELETE FROM "${name}" WHERE library_id <> 1`);
  db.exec('DELETE FROM library WHERE id <> 1; DELETE FROM artwork_queue');
  // (without Navidrome the server takes over only a database whose structure is Navidrome's: this one is its own already)
  if (!noted && withoutNavidrome()) db.exec("CREATE TABLE IF NOT EXISTS sonus_server_schema (part TEXT PRIMARY KEY, version INTEGER NOT NULL); INSERT INTO sonus_server_schema VALUES ('library', 1)");
  if (!noted) db.exec(`DELETE FROM item_artwork; DELETE FROM artwork;
    CREATE TRIGGER nothing_is_noted BEFORE INSERT ON item_artwork BEGIN SELECT RAISE(IGNORE); END;`);
  const ids = sql => db.prepare(sql).all().map(r => r.id);
  const items = { al: ids('SELECT id FROM album'), ar: ids('SELECT id FROM artist'), pl: ids('SELECT id FROM playlist'), mf: ids('SELECT id FROM media_file'),
    dc: ids("SELECT DISTINCT album_id || ':' || disc_number AS id FROM media_file WHERE disc_number > 0") };
  db.close();
  const requests = Object.entries(items).flatMap(([kind, list]) => list.map(id => ({ name: `${kind}-${id}`, method: 'getCoverArt', params: { id: `${kind}-${id}` } })));
  requests.push(...[items.al, items.ar, items.pl, items.mf].flat().map(id => ({ name: `${id}`, method: 'getCoverArt', params: { id } })));
  // sizes: the two encoders differ, all else is the same
  requests.push(...items.al.map(id => ({ name: `al-${id}, 100`, method: 'getCoverArt', params: { id: `al-${id}`, size: 100 },
    volatile: ['@sha256', '@length', '@headers.content-length', '@headers.transfer-encoding'] })));
  writeFileSync(corpus, JSON.stringify({ volatile: [], requests }));
  const env = Object.entries({ ND_MUSICFOLDER: music, ...settings }).flatMap(([k, v]) => ['--env', `${k}=${v}`]);
  let { said, code } = await ran(process.execPath, [join(root, 'tools/contract/diff.mjs'), '--db', copy, '--data', data, '--all-here', '--corpus', corpus, ...env]);
  const pictures = Number(/covers: (\d+) pictures/.exec(said)?.[1] ?? 0);
  if (pictures < 200) { said += `\n✗ only ${pictures} pictures: the two were not looking at the music`; code = 1; }
  print(`-- asked for, ${noted ? 'as noted' : 'nothing noted'}\n${said.split('\n').filter(line => /✗|requests:|covers:|^ +(json|status|headers|sha|length|\()|getCoverArt:/.test(line)).slice(0, 80).join('\n')}`);
  return code;
}
const songs_ = rows => `${rows('SELECT count(*) n FROM media_file')[0].n} songs, ${rows('SELECT count(*) n FROM album')[0].n} albums, ${rows('SELECT count(*) n FROM artist')[0].n} artists, ${rows('SELECT count(*) n FROM playlist')[0].n} playlists`;

library();
const exe = navidromeExe();
// built once, before three ask for it at the same time
execFileSync('cargo', cargoRunArgs(join(root, 'server/Cargo.toml'), { extra: ['--', 'artwork-settle', '--help'] }), { stdio: ['ignore', 'ignore', 'inherit'] });
const wanted = Object.entries(SETTINGS).filter(([name]) => !values.only || name === values.only);
const done = await Promise.all(wanted.map(([name, settings]) => settle(name, settings, exe)));
for (const { said } of done) console.log(said);
const worst = Math.max(...done.map(({ code }) => code));
if (!values.keep && existsSync(work)) rmSync(work, { recursive: true, force: true });
process.exit(worst);
