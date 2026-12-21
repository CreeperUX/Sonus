// Edge cases for step 7b, made from a copy of the fixture library's music (tools/fixtures/.work/music; the golden
// database describes the original). Usage: node tools/scanner/craft-7b-edges.mjs <new music dir>
// with ffmpeg from SONUS_TEST_FFMPEG (or on PATH). Then, from a copy of the golden database pointed at the new folder:
//   node tools/scanner/verify-7b.mjs --source tools/fixtures/.work/golden/navidrome.db --music <dir> --out <dir>
//        --key <the golden manifest's ND_PASSWORDENCRYPTIONKEY> --prep tools/scanner/point-library.mjs
// Cases (docs/scanner.md §1.2, the brief): an album id change with an annotated album (CopyAttributes + annotations),
// an album id change onto an existing album, a moved file (exact), a moved and edited file (single pair), a deleted
// folder, empty folders for the collector, a new artist image, a new album by a new artist.
import { execFileSync } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, realpathSync, renameSync, rmSync, unlinkSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const FF = process.env.SONUS_TEST_FFMPEG || 'ffmpeg';
const SRC = fileURLToPath(new URL('../fixtures/.work/music', import.meta.url));
const out = process.argv[2];
if (!out) throw new Error('usage: craft-7b-edges.mjs <new music dir>');
if (existsSync(out)) throw new Error(`${out} exists: name a new folder`);
// (the real folder: were SRC a link, the copy would be a link to it, and the edits below would change the original)
cpSync(realpathSync(SRC), out, { recursive: true, preserveTimestamps: true });

const p = rel => join(out, rel);
// Re-tag in place with ffmpeg (stream copy): the original replaced by the re-tagged file.
function retag(rel, tags, dest = rel) {
  const tmp = p(dest) + '.tmp' + rel.slice(rel.lastIndexOf('.'));
  mkdirSync(dirname(p(dest)), { recursive: true });
  // Ogg keeps its comments on the stream: set them there too.
  const ogg = /\.(ogg|opus|oga)$/i.test(rel);
  const meta = Object.entries(tags).flatMap(([k, v]) => ['-metadata', `${k}=${v}`, ...(ogg ? ['-metadata:s:a:0', `${k}=${v}`] : [])]);
  execFileSync(FF, ['-hide_banner', '-loglevel', 'error', '-y', '-i', p(rel), '-map', '0', '-c', 'copy', '-map_metadata', '0', ...meta, tmp], { windowsHide: true });
  if (dest === rel) unlinkSync(p(rel));
  renameSync(tmp, p(dest));
}
const move = (from, to) => { mkdirSync(dirname(p(to)), { recursive: true }); renameSync(p(from), p(to)); };

// 1. Twin Discs (rated 5) renamed: a new album id; the old album's rating and created_at follow.
for (const f of ['CD1/01 - Side A Opening.m4a', 'CD1/02 - Blue Hour.m4a', 'CD2/01 - Side B Opening.m4a', 'CD2/02 - Last Call.m4a']) {
  retag(`Kenji Mori/Twin Discs/${f}`, { album: 'Twin Discs Deluxe' });
}
// 2. One Kenji Mori "Greatest Hits" track becomes Aurora Lane's: its album id becomes an existing album's.
retag('Kenji Mori/Greatest Hits/02 - Forest Walk.opus', { artist: 'Aurora Lane', album_artist: 'Aurora Lane' });
// 3. Moved, same bytes (an exact match).
move('Unsorted/Lonely Track.mp3', 'Moved/Lonely Track.mp3');
// 4. Moved, renamed and edited (the only missing and the only new track under its PID).
retag('Zoë Ångström/Café Mélodie/03 - Ñandú Señorial.mp3', { comment: 'edited after the move' }, 'Moved/Nandu.mp3');
unlinkSync(p('Zoë Ångström/Café Mélodie/03 - Ñandú Señorial.mp3'));
// 5. A folder deleted (its parent stays, empty).
rmSync(p('İlkay Işık/İstanbul Işıkları'), { recursive: true, force: true });
// 6. Empty folders: the collector deletes the last link of the chain only.
mkdirSync(p('Empty/Nested/Deeper'), { recursive: true });
// 7. An artist image appears in an existing folder.
cpSync(p('Aurora Lane/Northern Lights/cover.jpg'), p('Kenji Mori/artist.jpg'), { preserveTimestamps: true });
// 8. A new album by a new artist.
retag('Aurora Lane/Northern Lights/02 - Polar Night.flac', { artist: 'New Artist', album_artist: 'New Artist', album: 'New Album' }, 'New Artist/New Album/01 - Polar Night.flac');
console.log('crafted', out);
