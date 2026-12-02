// Playlist edge cases for step 7d (phase 4, docs/scanner.md §4.11): .m3u/.m3u8 and .nsp files Go and Rust must import
// alike. Usage: node tools/scanner/craft-playlist-edges.mjs <new music dir>            (step 1)
//              node tools/scanner/craft-playlist-edges.mjs <same music dir> --step2    (changes for a second scan)
// Step 1, from the golden database pointed at the new folder (every playlist new):
//   node tools/scanner/verify-7b.mjs --source tools/fixtures/.work/golden/navidrome.db --music <dir> --out <dir1>
//        --key <the golden manifest's ND_PASSWORDENCRYPTIONKEY> --prep tools/scanner/point-library.mjs
// Step 2, from Go's database of step 1 (<dir1>/go-data/navidrome.db): run --step2, then verify-7b with that source
// and --prep tools/scanner/prep-playlist-step2.mjs (a playlist with sync off, a renamed one), full and --quick.
// Made from bytes only (MP3 frames with ID3v2.4 tags), no real library's files.
import { existsSync, mkdirSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const out = process.argv[2];
const step2 = process.argv.includes('--step2');
if (!out) throw new Error('usage: craft-playlist-edges.mjs <music dir> [--step2]');
if (!step2 && existsSync(out)) throw new Error(`${out} exists: name a new folder`);
const abs = resolve(out);
const sep = process.platform === 'win32' ? '\\' : '/';

const B = (...parts) => Buffer.concat(parts.map(p => (Buffer.isBuffer(p) ? p : Buffer.from(p))));
const syncsafe = n => Buffer.from([(n >> 21) & 0x7f, (n >> 14) & 0x7f, (n >> 7) & 0x7f, n & 0x7f]);
const f24 = (id, body) => B(id, syncsafe(body.length), [0, 0], body);
const t24 = (id, v) => f24(id, B([3], Buffer.from(v, 'utf8')));
const id3 = frames => { const body = B(...frames); return B('ID3', [4, 0, 0], syncsafe(body.length), body); };
const mpeg = n => B(...Array.from({ length: n }, () => B([0xff, 0xfb, 0x90, 0x00], Buffer.alloc(413))));
const mp3 = (title, artist, album, track) =>
  B(id3([t24('TIT2', title), t24('TPE1', artist), t24('TALB', album), t24('TRCK', track)]), mpeg(40));

const put = (rel, bytes) => {
  const p = join(out, rel);
  mkdirSync(join(p, '..'), { recursive: true });
  writeFileSync(p, bytes);
};
const text = (rel, s, crlf = false) => put(rel, Buffer.from(crlf ? s.replace(/\n/g, '\r\n') : s, 'utf8'));

if (!step2) {
  put('Artists/A1/01 - One.mp3', mp3('One', 'A1', 'Al1', '1'));
  put('Artists/A1/02 - Two Words.mp3', mp3('Two Words', 'A1', 'Al1', '2'));
  put('Artists/B2/01 - Café.mp3', mp3('Cafe', 'B2', 'Bl2', '1'));
  put('Artists/B2/02 - UPPER.mp3', mp3('Upper', 'B2', 'Bl2', '2'));
  put('Mixes/cover.jpg', Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0, 0x10, 0x4a, 0x46, 0x49, 0x46]));

  // relative and absolute entries, a name, extended info, a missing file, a line that is no audio file, a duplicate,
  // spaces around a line, CRLF line ends
  text('Mixes/road.m3u', [
    '#EXTM3U',
    '#PLAYLIST:Road Mix',
    '#EXTINF:123,A1 - One',
    '../Artists/A1/01 - One.mp3',
    `${abs}${sep}Artists${sep}B2${sep}02 - UPPER.mp3`,
    '../Artists/A1/03 - Three.mp3',
    'notes.txt',
    '   ../Artists/A1/02 - Two Words.mp3   ',
    '../Artists/A1/01 - One.mp3',
    '',
  ].join('\n'), true);
  // a UTF-8 byte-order mark, the accented name decomposed (NFD) where the file name is composed (NFC)
  put('Mixes/bom.m3u8', B([0xef, 0xbb, 0xbf], Buffer.from('../Artists/B2/01 - Café.mp3\n', 'utf8')));
  // UTF-16LE with its mark
  put('Mixes/utf16.m3u', B([0xff, 0xfe], Buffer.from('../Artists/A1/02 - Two Words.mp3\r\n', 'utf16le')));
  // another case than the file's (matched without case for ASCII)
  text('Mixes/case.m3u', '../artists/a1/01 - ONE.MP3\n');
  // file:// with escapes (relative), a local cover in the library and an http one (ignored by default)
  text('Mixes/url.m3u', '#EXTALBUMARTURL:cover.jpg\n#EXTALBUMARTURL:https://example.invalid/x.jpg\nfile://../Artists/A1/02%20-%20Two%20Words.mp3\n');
  text('Mixes/UPPER.M3U', '../Artists/B2/02 - UPPER.mp3\n');
  // Windows-1252 bytes, no mark: Go's decoder puts one U+FFFD per maximal ill-formed subsequence (E9 85 before a CR is
  // one, a lone E9 or 85 one each), which is in the name and in the fingerprint
  put('Mixes/latin1.m3u', B('#PLAYLIST:Caf', [0xe9, 0x20, 0x85], ' mix\r\n#EXTINF:1,', [0xe9, 0x85], '\r\n../Artists/A1/01 - One.mp3\r\n#x', [0xe2, 0x82], '\n'));
  text('Mixes/.hidden.m3u', '../Artists/A1/01 - One.mp3\n');
  mkdirSync(join(out, 'Mixes', 'dir.m3u'), { recursive: true });
  // smart playlists: one with comments and settings, one Go cannot parse, one whose rule Go cannot write
  text('Mixes/smart.nsp', `{
  // recently added, loved
  "name": "Smart One", "comment": "from a file", "public": true,
  "all": [{"inTheLast": {"dateAdded": 30}}, {"is": {"loved": "true"}}, {"contains": {"title": "<a&b>"}}],
  /* sorted */ "sort": "dateAdded", "order": "desc", "limit": 50, "refreshDelay": "36h"
}
`);
  text('Mixes/bad.nsp', '{"all": [ {"is": {"title": "x"}} ');
  text('Mixes/twofield.nsp', '{"all": [{"is": {"title": "a", "album": "b"}}]}');
  // from a nested folder, up two levels
  text('Nested/Deeper/up.m3u', '../../Artists/B2/02 - UPPER.mp3\n../../Artists/A1/01 - One.mp3\n');
} else {
  // the missing track arrives; road.m3u gets one more line; smart.nsp is left unchanged (skipped by its hash);
  // a new smart playlist; case.m3u changes but its playlist's sync is off (prep-playlist-step2.mjs)
  put('Artists/A1/03 - Three.mp3', mp3('Three', 'A1', 'Al1', '3'));
  text('Mixes/road.m3u', [
    '#EXTM3U',
    '#PLAYLIST:Road Mix Renamed In File',
    '../Artists/A1/01 - One.mp3',
    '../Artists/A1/03 - Three.mp3',
    '../Artists/B2/01 - Café.mp3',
    '',
  ].join('\n'), true);
  text('Mixes/case.m3u', '../Artists/A1/02 - Two Words.mp3\n');
  text('Mixes/more.nsp', '{"any": [{"is": {"compilation": 1}}, {"startsWith": {"album": "Al"}}], "limitPercent": 150}\n');
  // the folders' times change, so a quick scan reads them again
  const now = new Date();
  for (const d of ['Mixes', 'Artists/A1']) utimesSync(join(out, d), now, now);
}
rmSync(join(out, 'tmp'), { recursive: true, force: true });
console.log(`${step2 ? 'step 2' : 'step 1'} in ${abs}`);
