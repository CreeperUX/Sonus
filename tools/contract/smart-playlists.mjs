// Smart playlists against the real Navidrome (docs/navidrome-retirement.md, 3.7): puts a wide set of rules into a copy of
// a database, as playlists of one user, and writes the corpus that reads each of them:
//
//   node tools/contract/smart-playlists.mjs <a COPY of a navidrome.db> <corpus.json> [--user 1] [--random 400] [--seed 1]
//   node tools/contract/diff.mjs --db <that copy> --corpus <corpus.json> [--state]
//
// Every field with every operator and as a sort key, values taken from the database; groups in groups at random (the seed
// decides); many rules on one tag or role; limits, percentages, offsets, orders; playlists that name others, themselves or
// each other; rules nobody can follow. With --state two kinds of rows differ, and may: a playlist sorted at random, and a
// total length in its seventh digit (the songs are added up in another order).
import { existsSync, writeFileSync } from 'node:fs';
import { DatabaseSync } from 'node:sqlite';
import { parseArgs } from 'node:util';

const { values, positionals: [db, out] } = parseArgs({ allowPositionals: true, options: { user: { type: 'string', default: '1' }, random: { type: 'string', default: '400' }, seed: { type: 'string', default: '1' } } });
if (!db || !out || !existsSync(db)) throw new Error('a copy of a database and the corpus to write are needed');
const who = values.user, many = values.random;
if (/[\\/](golden|prod)[\\/]navidrome\.db$/.test(db)) throw new Error('that is the original itself: make a copy');
const d = new DatabaseSync(db);
let seed = Number(values.seed);
const rnd = () => { seed = (seed * 1103515245 + 12345) % 2147483648; return seed / 2147483648; }, pick = l => l[Math.floor(rnd() * l.length)];
const users = d.prepare('select id, is_admin from user order by created_at, id').all(), owner = users[Number(who) - 1];
const col = { title: 'title', album: 'album', hascoverart: 'has_cover_art', tracknumber: 'track_number', discnumber: 'disc_number', year: 'year', date: 'date', originalyear: 'original_year', originaldate: 'original_date', releaseyear: 'release_year', releasedate: 'release_date', size: 'size', compilation: 'compilation', missing: 'missing', explicitstatus: 'explicit_status', dateadded: 'created_at', datemodified: 'updated_at', discsubtitle: 'disc_subtitle', comment: 'comment', lyrics: 'lyrics', sorttitle: 'sort_title', sortalbum: 'sort_album_name', sortartist: 'sort_artist_name', sortalbumartist: 'sort_album_artist_name', albumcomment: 'mbz_album_comment', catalognumber: 'catalog_num', filepath: 'path', filetype: 'suffix', codec: 'codec', duration: 'duration', bitrate: 'bit_rate', bitdepth: 'bit_depth', samplerate: 'sample_rate', bpm: 'bpm', channels: 'channels', averagerating: 'average_rating', mbz_album_id: 'mbz_album_id', mbz_album_artist_id: 'mbz_album_artist_id', mbz_artist_id: 'mbz_artist_id', mbz_recording_id: 'mbz_recording_id', mbz_release_track_id: 'mbz_release_track_id', mbz_release_group_id: 'mbz_release_group_id', rgalbumgain: 'rg_album_gain', rgalbumpeak: 'rg_album_peak', rgtrackgain: 'rg_track_gain', rgtrackpeak: 'rg_track_peak', library_id: 'library_id' };
const samples = {};
for (const [f, c] of Object.entries(col)) samples[f] = d.prepare(`select ${c} v from media_file where ${c} is not null group by ${c} order by count(*) desc, ${c} limit 12`).all().map(r => r.v);
const ann = (k, c) => d.prepare(`select ${c} v from annotation where item_type = ? and user_id = ? and ${c} is not null group by 1 limit 8`).all(k, owner.id).map(r => r.v);
for (const [p, k] of [['', 'media_file'], ['album', 'album'], ['artist', 'artist']]) { samples[p + 'loved'] = [true, false, 'true', 1, 0, '0']; samples[p + 'dateloved'] = ann(k, 'starred_at'); samples[p + 'lastplayed'] = ann(k, 'play_date'); samples[p + 'daterated'] = ann(k, 'rated_at'); samples[p + 'playcount'] = [0, 1, 2, '3', 10, ...ann(k, 'play_count')]; samples[p + 'rating'] = [0, 1, 3, '4', 5]; }
for (const [f, c] of [['albumdateadded', 'created_at'], ['albumdatemodified', 'updated_at'], ['albumduration', 'duration'], ['albumsongcount', 'song_count'], ['albumsize', 'size']]) samples[f] = d.prepare(`select distinct ${c} v from album limit 10`).all().map(r => r.v);
for (const f of ['hascoverart', 'compilation', 'missing']) samples[f] = [true, false, 'false', 1, 0];
const tags = d.prepare('select tag_name n, group_concat(tag_value, char(1)) v from (select * from tag order by id) group by 1').all();
for (const t of tags) samples[t.n] ??= t.v.split('\u0001').slice(0, 12);
for (const f of ['mood', 'isrc', 'releasetype', 'albumtype', 'recordingdate', 'replaygain_track_gain', 'media', 'totaltracks', 'r128_track_gain']) samples[f] ??= ['x', 1, '2'];
for (const role of ['artist', 'albumartist', 'composer', 'performer', 'lyricist', 'conductor', 'maincredit']) samples[role] = d.prepare('select a.name v from media_file_artists m join artist a on a.id = m.artist_id where m.role = ? group by 1 limit 10').all(role).map(r => r.v).concat('nobody');
const fields = Object.keys(samples);
const some = f => { const l = samples[f]; return l.length ? pick(l) : pick(['x', 0, 1]); };
const text = f => { const v = String(some(f)); const i = Math.floor(rnd() * Math.max(1, v.length - 2)); return [...v].slice(i, i + 1 + Math.floor(rnd() * 4)).join('') || v; };
const ids = [];
const ops = {
  is: f => rnd() < 0.12 ? pick([null, [some(f), some(f)], []]) : some(f), isNot: f => rnd() < 0.12 ? pick([null, [some(f), some(f)], []]) : some(f),
  gt: some, lt: some, before: some, after: some, contains: text, notContains: text, startsWith: f => [...String(some(f))].slice(0, 2).join(''), endsWith: f => [...String(some(f))].slice(-2).join(''),
  inTheRange: f => { const a = [some(f), some(f)]; return a.every(x => typeof x === 'number') ? a.sort((x, y) => x - y) : a.sort(); },
  inTheLast: () => pick([1, 30, '90', 365, 3000, 30000]), notInTheLast: () => pick([1, 30, '90', 365, 3000]), isMissing: () => pick([true, false, 'true', 0]), isPresent: () => pick([true, false, 1]) };
const rule = f => { const op = pick(Object.keys(ops)); return { [op]: { [f ?? pick(fields)]: ops[op](f ?? pick(fields)) } }; };
const group = depth => ({ [pick(['all', 'any'])]: Array.from({ length: 1 + Math.floor(rnd() * 4) }, () => depth > 0 && rnd() < 0.25 ? group(depth - 1) : rule()) });
const all = []; const add = (name, rules, extra = {}) => { const id = `smart-${all.length}`; all.push({ id, name, rules, ...extra }); return id; };
// every field with every operator
for (const f of fields) for (const op of Object.keys(ops)) add(`${f} ${op}`, { all: [{ [op]: { [f]: ops[op](f) } }], sort: 'filepath' });
// every field to sort by, both ways
for (const f of fields) { add(`sort ${f}`, { all: [{ isNot: { title: '' } }], sort: `${f},filepath` }); add(`sort -${f} desc`, { all: [{ isNot: { title: '' } }], sort: `-${f}, +filepath`, order: 'desc' }); }
// put together
for (let i = 0; i < Number(many); i++) { const g = group(2); const x = { ...g, sort: 'filepath' }; if (rnd() < 0.2) x.limit = 1 + Math.floor(rnd() * 20); if (rnd() < 0.15) x.offset = Math.floor(rnd() * 5); if (rnd() < 0.15) x.limitPercent = Math.floor(rnd() * 100); if (rnd() < 0.3) x.order = pick(['desc', 'asc', 'DESC', 'up']); add(`random ${i}`, x); }
// many on one tag or role
const artists = d.prepare('select name v from artist order by id limit 800').all().map(r => r.v);
add('any of many artists', { any: artists.map(a => ({ is: { artist: a } })), sort: 'filepath' }); add('none of many artists', { all: artists.slice(0, 400).map(a => ({ isNot: { artist: a } })), sort: 'filepath' });
add('genres', { any: (samples.genre ?? []).flatMap(g => [{ is: { genre: g } }, { contains: { genre: g.slice(0, 3) } }]), sort: 'filepath' }); add('no genres', { all: (samples.genre ?? []).slice(0, 4).map(g => ({ notContains: { genre: g } })), sort: 'filepath' });
// limits and orders
for (const x of [{ limit: 5 }, { limit: 5, offset: 3 }, { offset: 3 }, { limitPercent: 10 }, { limitPercent: 1 }, { limitPercent: 100 }, { limitPercent: 50, offset: 2 }, { limit: 3, limitPercent: 50 }]) add(`limit ${JSON.stringify(x)}`, { all: [{ gt: { duration: 0 } }], sort: 'filepath', ...x });
for (const s of ['', 'nonsense', 'nonsense,filepath', ' - filepath ', '+year,-filepath', ',,filepath', 'artist,filepath', 'genre,filepath']) add(`sort "${s}"`, { all: [{ gt: { duration: 0 } }], sort: s }, { ties: s === '' || s === 'nonsense' });
add('sort random', { all: [{ gt: { duration: 0 } }], sort: 'random' }, { ties: true });
// other playlists
const lists = d.prepare('select id, path, public, owner_id from playlist order by id limit 12').all();
for (const l of lists) { add(`in ${l.id}`, { all: [{ inPlaylist: { id: l.id } }], sort: 'filepath' }); add(`not in ${l.id}`, { all: [{ notInPlaylist: { id: l.id } }], sort: 'filepath' }); if (l.path) add(`in by path ${l.id}`, { all: [{ inPlaylist: { path: l.path } }], sort: 'filepath' }); }
const child = add('a child', { all: [{ gt: { duration: 100 } }], sort: 'filepath', limit: 7 }, { path: '/music/lists/child.nsp' });
add('of a smart child', { any: [{ inPlaylist: { id: child } }], sort: 'filepath' }); add('not of a smart child', { all: [{ notInPlaylist: { id: child } }], sort: 'filepath' });
add('by a relative path', { any: [{ inPlaylist: { path: '../lists/./child.nsp' } }], sort: 'filepath' }, { path: '/music/other/me.nsp' }); add('by a relative path, from nowhere', { any: [{ inPlaylist: { path: 'child.nsp' } }], sort: 'filepath' });
const n = all.length; add('one', { any: [{ inPlaylist: { id: `smart-${n + 1}` } }, { gt: { duration: 200 } }], sort: 'filepath' }); add('two', { any: [{ notInPlaylist: { id: `smart-${n}` } }], sort: 'filepath' });
add('itself', { any: [{ notInPlaylist: { id: `smart-${n + 2}` } }], sort: 'filepath' });
// what cannot be followed
for (const r of [{ is: { nonsense: 1 } }, { gt: { title: null } }, { gt: { year: [1, 2] } }, { inTheRange: { year: [1] } }, { inTheRange: { genre: ['a', 'b'] } }, { inTheLast: { lastplayed: 'x' } }, { inTheLast: { lastplayed: 1000000 } }, { inTheLast: { genre: 5 } }, { isMissing: { title: true } }, { isMissing: { genre: 'maybe' } }, { inPlaylist: { id: '' } }, { is: { random: 1 } }, { contains: { year: 1000000 } }, { contains: { year: 19.5 } }, { startsWith: { year: 20 } }]) add(`odd ${JSON.stringify(r)}`, { all: [r], sort: 'filepath' });
add('own delay', { all: [{ gt: { duration: 0 } }], sort: 'filepath', refreshDelay: '2h' }); add('names in capitals', { all: [{ IS: { FileType: 'mp3' } }], sort: 'FilePath' });
const ins = d.prepare("insert into playlist (id, name, comment, duration, song_count, public, created_at, updated_at, owner_id, rules, path) values (?, ?, '', 0, 0, ?, '2026-01-01 10:00:00+00:00', '2026-01-01 10:00:00+00:00', ?, ?, ?)");
d.exec('begin'); for (const p of all) ins.run(p.id, p.name, rnd() < 0.5 ? 1 : 0, owner.id, JSON.stringify(p.rules), p.path ?? ''); d.exec('commit');
const times = ['subsonic-response.playlist.changed', 'subsonic-response.playlist.validUntil', 'subsonic-response.playlist.coverArt'];
const auth = Number(who) === 1 ? {} : { auth: { user: `u${who}`, as: 'token' } };
writeFileSync(out, JSON.stringify({ volatile: ['subsonic-response.serverVersion', ...times, 'subsonic-response.playlist.entry.*.coverArt'], unordered: ['subsonic-response.**.contributors'], requests: all.map(p => ({ name: `${p.id} ${p.name}`, method: 'getPlaylist', ...auth, params: { id: p.id }, ...(p.ties ? { unordered: ['subsonic-response.playlist.entry'] } : {}) })) }));
console.log(all.length, 'playlists of', owner.is_admin ? 'an admin' : 'a user');
