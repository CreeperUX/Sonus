// The "stock" reference library of step 1 (phase 7, docs/scanner.md §4.9): hard cases for the frozen Navidrome
// (go-taglib) against the Rust scanner, made from ffmpeg's sine waves and hand-written bytes, never from a real
// library's files. Its Go databases are go-stock and go-dff (the same folder, Go reading DFF). Rounds 6 to 12 are in
// rounds.mjs; reference-libraries.mjs makes them all and their Go databases.
// Usage: node tools/scanner/reference/stock.mjs <new music dir>, with ffmpeg from SONUS_TEST_FFMPEG (or on PATH).
// Everything is deterministic except what ffmpeg's encoders produce (stable for one ffmpeg build).
import { execFileSync } from 'node:child_process';
import { mkdirSync, writeFileSync, readFileSync, rmSync, existsSync } from 'node:fs';
import { dirname, join } from 'node:path';

const FF = process.env.SONUS_TEST_FFMPEG || 'ffmpeg';
const out = process.argv[2];
if (!out) throw new Error('usage: stock.mjs <new music dir>');
if (existsSync(out)) rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
const tmp = join(dirname(out), 'craft-tmp');
rmSync(tmp, { recursive: true, force: true });
mkdirSync(tmp, { recursive: true });

const ff = (...args) => execFileSync(FF, ['-hide_banner', '-loglevel', 'error', '-y', ...args], { windowsHide: true, stdio: ['ignore', 'ignore', 'inherit'] });
const put = (rel, bytes) => { const p = join(out, rel); mkdirSync(dirname(p), { recursive: true }); writeFileSync(p, bytes); return p; };
const sine = (sec, rate = 44100, ch = 2) => ['-f', 'lavfi', '-i', `sine=frequency=440:sample_rate=${rate}:duration=${sec}`, '-ac', String(ch)];
const meta = o => Object.entries(o).flatMap(([k, v]) => ['-metadata', `${k}=${v}`]);
const enc = (rel, sec, codecArgs, tags = {}, extra = []) => { const p = join(out, rel); mkdirSync(dirname(p), { recursive: true }); ff(...sine(sec), ...extra, ...codecArgs, ...meta(tags), p); return p; };
const raw = (name, sec, codecArgs, fmtArgs = []) => { const p = join(tmp, name); ff(...sine(sec), ...codecArgs, ...fmtArgs, p); return readFileSync(p); };

// ---------------------------------------------------------------- byte helpers
const u8 = n => Buffer.from([n & 0xff]);
const u16le = n => { const b = Buffer.alloc(2); b.writeUInt16LE(n); return b; };
const u32le = n => { const b = Buffer.alloc(4); b.writeUInt32LE(n >>> 0); return b; };
const u64le = n => { const b = Buffer.alloc(8); b.writeBigUInt64LE(BigInt(n)); return b; };
const u16be = n => { const b = Buffer.alloc(2); b.writeUInt16BE(n); return b; };
const u32be = n => { const b = Buffer.alloc(4); b.writeUInt32BE(n >>> 0); return b; };
const u64be = n => { const b = Buffer.alloc(8); b.writeBigUInt64BE(BigInt(n)); return b; };
const utf8 = s => Buffer.from(s, 'utf8'), latin1 = s => Buffer.from(s, 'latin1');
const syncsafe = n => Buffer.from([(n >> 21) & 0x7f, (n >> 14) & 0x7f, (n >> 7) & 0x7f, n & 0x7f]);
const frame = (id, body) => Buffer.concat([latin1(id), syncsafe(body.length), Buffer.from([0, 0]), body]);
const text = (id, ...vals) => frame(id, Buffer.concat([u8(3), utf8(vals.join('\0'))]));
const txxx = (desc, val) => frame('TXXX', Buffer.concat([u8(3), utf8(desc), u8(0), utf8(val)]));
const comm = (lang, desc, val) => frame('COMM', Buffer.concat([u8(3), latin1(lang), utf8(desc), u8(0), utf8(val)]));
const uslt = (lang, desc, val) => frame('USLT', Buffer.concat([u8(3), latin1(lang), utf8(desc), u8(0), utf8(val)]));
const apic = data => frame('APIC', Buffer.concat([u8(0), latin1('image/jpeg'), u8(0), u8(3), u8(0), data]));
const id3 = (...frames) => { const body = Buffer.concat(frames); return Buffer.concat([latin1('ID3'), Buffer.from([4, 0, 0]), syncsafe(body.length), body]); };
const fixed = (s, n) => { const b = Buffer.alloc(n); latin1(s).copy(b, 0, 0, n); return b; };
const id3v1 = ({ title = '', artist = '', album = '', year = '', comment = '', track = 0, genre = 255 }) =>
  Buffer.concat([latin1('TAG'), fixed(title, 30), fixed(artist, 30), fixed(album, 30), fixed(year, 4), fixed(comment, 28), u8(0), u8(track), u8(genre)]);
const apeItem = (k, v) => { const val = utf8(v); return Buffer.concat([u32le(val.length), u32le(0), latin1(k), u8(0), val]); };
const apeTag = items => {
  const body = Buffer.concat(items.map(([k, v]) => apeItem(k, v)));
  const hdr = (isHeader) => Buffer.concat([latin1('APETAGEX'), u32le(2000), u32le(body.length + 32), u32le(items.length), u32le((1 << 31) | (isHeader ? 1 << 29 : 0)), Buffer.alloc(8)]);
  return Buffer.concat([hdr(true), body, hdr(false)]);
};
// deterministic pseudo-random bytes
const prng = (n, seed = 12345) => { const b = Buffer.alloc(n); let x = seed; for (let i = 0; i < n; i++) { x = (x * 1103515245 + 12345) >>> 0; b[i] = x >>> 24; } return b; };

// ---------------------------------------------------------------- Ogg, Opus, AAC, ALAC, WMA via ffmpeg
const basic = (t, extra = {}) => ({ title: t, artist: 'Meas Artist', album: `Meas ${t}`, ...extra });
enc('lossy/vorbis/01 vorbis q4.ogg', 5, ['-c:a', 'libvorbis', '-q:a', '4'], basic('Vorbis Q4'));
enc('lossy/vorbis_q0/01 vorbis q0.ogg', 5, ['-c:a', 'libvorbis', '-q:a', '0'], basic('Vorbis Q0'));
enc('lossy/opus/01 opus.opus', 5, ['-c:a', 'libopus', '-b:a', '96k'], basic('Opus 96'));
enc('lossy/opus_mono/01 opus mono.opus', 4, ['-c:a', 'libopus', '-b:a', '48k'], basic('Opus Mono'), ['-ac', '1']);
enc('lossy/aac/01 aac.m4a', 5, ['-c:a', 'aac', '-b:a', '128k'], basic('AAC 128'));
enc('lossy/aac_mono/01 aac mono.m4a', 4, ['-c:a', 'aac', '-b:a', '64k'], basic('AAC Mono'), ['-ac', '1']);
enc('lossless/alac16/01 alac16.m4a', 5, ['-c:a', 'alac', '-sample_fmt', 's16p'], basic('ALAC 16'));
enc('lossless/alac24/01 alac24.m4a', 5, ['-c:a', 'alac', '-sample_fmt', 's32p', '-bits_per_raw_sample', '24'], basic('ALAC 24'), ['-ar', '48000']);
enc('lossless/alac_mono/01 alac mono.m4a', 4, ['-c:a', 'alac', '-sample_fmt', 's16p'], basic('ALAC Mono'), ['-ac', '1']);
enc('wma/wma2/01 wma2.wma', 5, ['-c:a', 'wmav2', '-b:a', '128k'], basic('WMA2', { genre: 'Ambient', album_artist: 'Meas AA' }));
enc('wma/wma1/01 wma1.wma', 4, ['-c:a', 'wmav1', '-b:a', '96k'], basic('WMA1'));
enc('lossless/flac24/01 flac24.flac', 3, ['-c:a', 'flac', '-sample_fmt', 's32', '-bits_per_raw_sample', '24'], basic('FLAC 24'), ['-ar', '96000']);
enc('lossless/aiff/01 aiff.aiff', 3, ['-c:a', 'pcm_s16be', '-write_id3v2', '1'], basic('AIFF ID3'));
enc('lossless/wav24/01 wav24.wav', 3, ['-c:a', 'pcm_s24le'], basic('WAV 24'), ['-ar', '48000']);
enc('tta/01 tta.tta', 3, ['-c:a', 'tta'], basic('TTA'));

// ---------------------------------------------------------------- MP3 with hand-made tags
const mp3cbr = raw('cbr.mp3', 4, ['-c:a', 'libmp3lame', '-b:a', '128k'], ['-id3v2_version', '0', '-write_id3v1', '0', '-write_xing', '0']);
const mp3vbr = raw('vbr.mp3', 4, ['-c:a', 'libmp3lame', '-q:a', '2'], ['-id3v2_version', '0', '-write_id3v1', '0']);
const mp3cbrX = raw('cbrx.mp3', 4, ['-c:a', 'libmp3lame', '-b:a', '192k'], ['-id3v2_version', '0', '-write_id3v1', '0']);
const T = (t) => [text('TIT2', t), text('TPE1', 'Meas Artist'), text('TALB', `Meas ${t}`)];
put('mp3/cbr/01 cbr.mp3', Buffer.concat([id3(...T('MP3 CBR')), mp3cbr]));
put('mp3/vbr/01 vbr.mp3', Buffer.concat([id3(...T('MP3 VBR')), mp3vbr]));
put('mp3/cbr_info/01 cbr info.mp3', Buffer.concat([id3(...T('MP3 CBR Info')), mp3cbrX]));
// ID3v2 without genre + an ID3v1 with genre byte 0 (Blues) and a comment
put('mp3/merge_v1/01 merge v1.mp3', Buffer.concat([id3(...T('Merge V1')), mp3cbr, id3v1({ title: 'V1 Title', comment: 'v1 comment', genre: 0, track: 7, year: '1999' })]));
// ID3v2 title only + APEv2 with album and genre
put('mp3/merge_ape/01 merge ape.mp3', Buffer.concat([id3(text('TIT2', 'Merge APE')), mp3cbr, apeTag([['Album', 'APE Album'], ['Genre', 'Jazz'], ['Artist', 'APE Artist']])]));
// ID3v1 only
put('mp3/v1only/01 v1only.mp3', Buffer.concat([mp3cbr, id3v1({ title: 'Only V1', artist: 'V1 Artist', album: 'V1 Album', year: '2001', genre: 17, track: 3 })]));
// ID3v2 with only a TXXX frame + ID3v1 with a title: which one does TagLib use?
put('mp3/txxxonly/01 txxxonly.mp3', Buffer.concat([id3(txxx('MOOD', 'Calm')), mp3cbr, id3v1({ title: 'TXXX V1 Title', genre: 255 })]));
// COMM with and without description
put('mp3/comm/01 comm.mp3', Buffer.concat([id3(...T('Comments'), comm('eng', '', 'plain comment'), comm('eng', 'foo', 'bar value'), comm('eng', 'iTunNORM', ' 0000')), mp3cbr]));
// TIPL / TMCL
put('mp3/tipl/01 tipl.mp3', Buffer.concat([id3(...T('Involved'),
  text('TIPL', 'producer', 'Prod Name', 'mastering', 'Master Guy', 'engineer', 'Eng One Producer', 'mix', 'Mix Er'),
  text('TMCL', 'guitar', 'Gui Tar', 'piano', 'Pia No')), mp3cbr]));
// USLT with a language + an unsynced generic lyrics TXXX
put('mp3/lyrics/01 lyrics.mp3', Buffer.concat([id3(...T('Lyrics MP3'), uslt('eng', '', 'english words'), uslt('XXX', '', 'unknown lang words')), mp3cbr]));
// Multi-valued artists via TXXX:ARTISTS and TPE1 with a separator
put('mp3/multi/01 multi.mp3', Buffer.concat([id3(text('TIT2', 'Multi'), text('TPE1', 'Alpha feat. Beta'), txxx('ARTISTS', 'Alpha'), text('TALB', 'Meas Multi'), text('TCON', 'Rock', 'Pop')), mp3cbr]));

// round 2: TIPL spellings, a COMM with only a description, empty ID3v2, APE only, ID3v1 genre 0 only
put('mp3/tipl_upper/01 tipl upper.mp3', Buffer.concat([id3(...T('TIPL Upper'), text('TIPL', 'PRODUCER', 'Prod A', 'ENGINEER', 'Eng B, Eng C', 'MIX', 'Mix D', 'DJ-MIX', 'Dj E', 'ARRANGER', 'Arr F')), mp3cbr]));
put('mp3/tipl_lower/01 tipl lower.mp3', Buffer.concat([id3(...T('TIPL Lower'), text('TIPL', 'producer', 'Prod A', 'engineer', 'Eng B')), mp3cbr]));
put('mp3/tipl_odd/01 tipl odd.mp3', Buffer.concat([id3(...T('TIPL Odd'), text('TIPL', 'PRODUCER', 'Prod A', 'ENGINEER')), mp3cbr]));
put('mp3/comm_desc/01 comm desc.mp3', Buffer.concat([id3(...T('Comm Desc'), comm('eng', 'foo', 'only desc')), mp3cbr]));
{ const pad = Buffer.concat([latin1('ID3'), Buffer.from([4, 0, 0]), syncsafe(64), Buffer.alloc(64)]);
  put('mp3/empty_id3/01 empty id3.mp3', Buffer.concat([pad, mp3cbr, id3v1({ title: 'V1 After Empty', artist: 'V1 Artist', genre: 255 })])); }
put('mp3/ape_only/01 ape only.mp3', Buffer.concat([mp3cbr, apeTag([['Title', 'APE Only'], ['Artist', 'APE Artist'], ['Album', 'APE Only Album'], ['Genre', 'Jazz'], ['Track', '4/9'], ['Year', '2003']])]));
put('mp3/v1_genre0/01 v1 genre0.mp3', Buffer.concat([mp3cbr, id3v1({ title: 'V1 Genre Zero', genre: 0 })]));
put('mp3/id3v23/01 id3v23.mp3', Buffer.concat([(() => { const f = (id, body) => Buffer.concat([latin1(id), u32be(body.length), Buffer.from([0, 0]), body]); const t = (id, v) => f(id, Buffer.concat([u8(0), latin1(v)]));
  const body = Buffer.concat([t('TIT2', 'ID3v23'), t('TPE1', 'Meas Artist'), t('TALB', 'Meas ID3v23'), t('TYER', '1998'), t('TDAT', '0512'), t('TCON', '(17)Rock'), t('TRCK', '2/10'), t('TPOS', '1/2')]);
  return Buffer.concat([latin1('ID3'), Buffer.from([3, 0, 0]), syncsafe(body.length), body]); })(), mp3cbr]));

// ---------------------------------------------------------------- FLAC: ID3v2 in front, lyrics keys, a huge picture
const flacRaw = raw('plain.flac', 3, ['-c:a', 'flac'], ['-map_metadata', '-1']);
// split FLAC metadata blocks
function flacBlocks(buf) {
  let p = 4; const blocks = [];
  for (;;) { const h = buf[p]; const last = (h & 0x80) !== 0; const type = h & 0x7f; const len = buf.readUIntBE(p + 1, 3); blocks.push({ type, body: buf.subarray(p + 4, p + 4 + len) }); p += 4 + len; if (last) break; }
  return { blocks, audio: buf.subarray(p) };
}
function flacJoin(blocks, audio) {
  const parts = [latin1('fLaC')];
  blocks.forEach((b, i) => { const h = Buffer.alloc(4); h[0] = (i === blocks.length - 1 ? 0x80 : 0) | b.type; h.writeUIntBE(b.body.length, 1, 3); parts.push(h, b.body); });
  return Buffer.concat([...parts, audio]);
}
const vorbisBlock = pairs => { const vendor = latin1('meas'); const items = pairs.map(([k, v]) => utf8(`${k}=${v}`)); return Buffer.concat([u32le(vendor.length), vendor, u32le(items.length), ...items.flatMap(i => [u32le(i.length), i])]); };
const pictureBlock = (data) => { const mime = latin1('image/jpeg'); return Buffer.concat([u32be(3), u32be(mime.length), mime, u32be(0), u32be(1), u32be(1), u32be(24), u32be(0), u32be(data.length), data]); };
{
  const { blocks, audio } = flacBlocks(flacRaw);
  const si = blocks.find(b => b.type === 0);
  const vc = (pairs) => ({ type: 4, body: vorbisBlock(pairs) });
  put('flac/xiph_id3/01 xiph id3.flac', Buffer.concat([id3(text('TCON', 'Rock'), text('TPE2', 'ID3 Album Artist'), text('TIT2', 'ID3 Title')), flacJoin([si, vc([['TITLE', 'Xiph Title'], ['ARTIST', 'Meas Artist'], ['ALBUM', 'Meas Xiph']])], audio)]));
  put('flac/id3only/01 id3only.flac', Buffer.concat([id3(text('TIT2', 'FLAC ID3 Only'), text('TPE1', 'Meas Artist'), text('TALB', 'Meas FLAC ID3')), flacJoin([si], audio)]));
  put('flac/lyrics/01 lyrics.flac', flacJoin([si, vc([['TITLE', 'Lyrics FLAC'], ['ARTIST', 'Meas Artist'], ['ALBUM', 'Meas Lyrics'], ['LYRICS', 'plain words'], ['LYRICS:ENG', 'english words']])], audio));
  put('flac/comment/01 comment.flac', flacJoin([si, vc([['TITLE', 'Comment FLAC'], ['ARTIST', 'Meas Artist'], ['ALBUM', 'Meas Comment'], ['COMMENT', 'c1'], ['DESCRIPTION', 'd1']])], audio));
  // A FLAC metadata block holds at most 16 MiB, so the huge picture goes into an MP3's ID3v2 instead.
  const big = Buffer.concat([Buffer.from([0xff, 0xd8, 0xff, 0xe0]), prng(21 * 1024 * 1024, 7), Buffer.from([0xff, 0xd9])]);
  put('mp3/bigpic/01 bigpic.mp3', Buffer.concat([id3(...T('Big Picture MP3'), apic(big)), mp3cbr]));
  put('flac/smallpic/01 smallpic.flac', flacJoin([si, vc([['TITLE', 'Small Picture'], ['ARTIST', 'Meas Artist'], ['ALBUM', 'Meas Small']]), { type: 6, body: pictureBlock(Buffer.concat([Buffer.from([0xff, 0xd8]), prng(4000, 9), Buffer.from([0xff, 0xd9])])) }], audio));
  put('flac/xiph_empty/01 xiph empty.flac', Buffer.concat([id3(text('TIT2', 'ID3 Behind Empty Xiph'), text('TPE1', 'Meas Artist')), flacJoin([si, vc([])], audio)]));
  put('flac/id3_v1/01 id3 v1.flac', Buffer.concat([flacJoin([si], audio), id3v1({ title: 'FLAC V1', artist: 'V1 Artist', genre: 17 })]));
  // ---------------------------------------------------------------- broken files
  put('bad/empty.mp3', Buffer.alloc(0));
  put('bad/garbage.mp3', prng(4096, 99));
  put('bad/text.flac', latin1('hello world\n'));
  put('bad/trunc.flac', flacJoin([si], audio).subarray(0, 300));
  put('bad/tagonly.mp3', id3(text('TIT2', 'Tag Only'), text('TPE1', 'Meas Artist')));
  // ---------------------------------------------------------------- .ndignore
  put('ign/.ndignore', latin1('/sub\n*.ogg\n'));
  put('ign/keep.flac', flacJoin([si, vc([['TITLE', 'Ign Keep'], ['ALBUM', 'Meas Ign']])], audio));
  put('ign/sub/sub.flac', flacJoin([si, vc([['TITLE', 'Ign Sub'], ['ALBUM', 'Meas Ign']])], audio));
  put('ign/sub2/deep/sub.flac', flacJoin([si, vc([['TITLE', 'Ign Deep'], ['ALBUM', 'Meas Ign']])], audio));
  writeFileSync(join(out, 'ign/x.ogg'), readFileSync(join(out, 'lossy/vorbis/01 vorbis q4.ogg')));
  put('ign/sub2/.ndignore', latin1('deep/\n'));
  put('ign2/.ndignore', Buffer.alloc(0));
  put('ign2/z.flac', flacJoin([si, vc([['TITLE', 'Ign2'], ['ALBUM', 'Meas Ign2']])], audio));
}

// ---------------------------------------------------------------- WAV: ID3 chunk and LIST/INFO
{
  const wav = raw('plain.wav', 2, ['-c:a', 'pcm_s16le'], ['-map_metadata', '-1', '-fflags', '+bitexact']);
  const chunk = (id, body) => Buffer.concat([latin1(id), u32le(body.length), body, body.length % 2 ? Buffer.alloc(1) : Buffer.alloc(0)]);
  const zs = s => Buffer.concat([utf8(s), u8(0)]);
  const info = (pairs) => chunk('LIST', Buffer.concat([latin1('INFO'), ...pairs.map(([k, v]) => chunk(k, zs(v)))]));
  const withChunks = (extra) => { const body = Buffer.concat([wav.subarray(12), ...extra]); return Buffer.concat([latin1('RIFF'), u32le(body.length + 4), latin1('WAVE'), body]); };
  put('wav/both/01 both.wav', withChunks([info([['INAM', 'Info Title'], ['IGNR', 'Jazz'], ['IART', 'Info Artist']]), chunk('id3 ', id3(text('TIT2', 'WAV ID3 Title'), text('TPE1', 'Meas Artist'), text('TALB', 'Meas WAV')))]));
  put('wav/info2/01 info2.wav', withChunks([info([['INAM', 'Info Two'], ['IART', 'Info Artist'], ['IPRT', '4'], ['ICRD', '2005-06-07'], ['ICMT', 'info comment'], ['ISFT', 'meas']])]));
  put('wav/infoonly/01 info.wav', withChunks([info([['INAM', 'Info Only'], ['IART', 'Info Artist'], ['IPRD', 'Info Album'], ['IGNR', 'Jazz'], ['ICRD', '2001'], ['ITRK', '5']])]));
}

// ---------------------------------------------------------------- DSF and DFF
function dsf(sec, ch, id3buf) {
  const rate = 2822400, samples = rate * sec, perCh = Math.ceil(samples / 8 / 4096) * 4096;
  const data = Buffer.alloc(perCh * ch, 0x69);
  const dataChunk = Buffer.concat([latin1('data'), u64le(12 + data.length), data]);
  const meta = id3buf ? 28 + 52 + dataChunk.length : 0;
  const total = 28 + 52 + dataChunk.length + (id3buf ? id3buf.length : 0);
  return Buffer.concat([latin1('DSD '), u64le(28), u64le(total), u64le(meta),
    latin1('fmt '), u64le(52), u32le(1), u32le(0), u32le(ch === 2 ? 2 : 1), u32le(ch), u32le(rate), u32le(1), u64le(samples), u32le(4096), u32le(0),
    dataChunk, id3buf ?? Buffer.alloc(0)]);
}
put('dsd/dsf/01 dsf.dsf', dsf(2, 2, id3(...T('DSF Two'))));
put('dsd/dsf_bigpic/01 dsf bigpic.dsf', dsf(1, 2, id3(...T('DSF Big Picture'), apic(Buffer.concat([Buffer.from([0xff, 0xd8, 0xff, 0xe0]), prng(21 * 1024 * 1024, 3)])))));
const dffChunk = (id, body) => Buffer.concat([latin1(id), u64be(body.length), body, body.length % 2 ? Buffer.alloc(1) : Buffer.alloc(0)]);
function dff(sec, ch, { id3buf, diin } = {}) {
  const rate = 2822400, bytes = rate * sec / 8 * ch;
  const prop = dffChunk('PROP', Buffer.concat([latin1('SND '), dffChunk('FS  ', u32be(rate)), dffChunk('CHNL', Buffer.concat([u16be(ch), ...Array.from({ length: ch }, (_, i) => latin1(i ? 'SRGT' : 'SLFT'))])), dffChunk('CMPR', Buffer.concat([latin1('DSD '), u8(14), latin1('not compressed'), Buffer.alloc(1)]))]));
  const parts = [dffChunk('FVER', u32be(0x01050000)), prop, dffChunk('DSD ', Buffer.alloc(bytes, 0x69))];
  if (diin) parts.push(dffChunk('DIIN', Buffer.concat([dffChunk('DIAR', Buffer.concat([u32be(diin.artist.length), latin1(diin.artist)])), dffChunk('DITI', Buffer.concat([u32be(diin.title.length), latin1(diin.title)]))])));
  if (id3buf) parts.push(dffChunk('ID3 ', id3buf));
  const body = Buffer.concat(parts);
  return Buffer.concat([latin1('FRM8'), u64be(4 + body.length), latin1('DSD '), body]);
}
put('dsd/dff/01 dff.dff', dff(2, 2, { id3buf: id3(...T('DFF Two')) }));
put('dsd/dff_diin/01 dff diin.dff', dff(1, 2, { diin: { artist: 'DIIN Artist', title: 'DIIN Title' } }));
put('dsd/dff_both/01 dff both.dff', dff(1, 2, { id3buf: id3(text('TIT2', 'DFF ID3 Title')), diin: { artist: 'DIIN Both Artist', title: 'DIIN Both Title' } }));
put('dsd/dff_mixed/01 dsf in mixed.dsf', dsf(1, 2, id3(text('TIT2', 'Mixed DSF'), text('TPE1', 'Meas Artist'), text('TALB', 'Meas Mixed DSD'))));
put('dsd/dff_mixed/02 dff in mixed.dff', dff(1, 2, { id3buf: id3(text('TIT2', 'Mixed DFF'), text('TPE1', 'Meas Artist'), text('TALB', 'Meas Mixed DSD')) }));

// ---------------------------------------------------------------- TAK (TagLib cannot read it)
{
  const bits = Buffer.alloc(10); let pos = 0;
  const w = (val, n) => { for (let i = 0; i < n; i++) { if ((BigInt(val) >> BigInt(i)) & 1n) bits[pos >> 3] |= 1 << (pos & 7); pos++; } };
  w(2, 6); w(2, 4); w(1, 4); w(44100 * 3, 35); w(0, 3); w(44100 - 6000, 18); w(16 - 8, 5); w(2 - 1, 4);
  put('tak/01 tak.tak', Buffer.concat([latin1('tBaK'), Buffer.from([0x01, 13, 0, 0]), bits, Buffer.alloc(3), Buffer.from([0, 0, 0, 0]), Buffer.alloc(10000), apeTag([['Title', 'TAK Title'], ['Artist', 'Meas Artist'], ['Album', 'Meas TAK']])]));
}

// round 3: zero-byte and garbage files of every format Go walks
for (const ext of ['mp3', 'flac', 'ogg', 'oga', 'opus', 'm4a', 'm4b', 'alac', 'aac', 'wav', 'aif', 'aiff', 'wma', 'ape', 'mpc', 'wv', 'dsf', 'shn', 'mka']) {
  put(`bad0/zero.${ext}`, Buffer.alloc(0));
  put(`badg/garbage.${ext}`, prng(2048, ext.length * 31 + ext.charCodeAt(0)));
}
// an MP3 whose only frame-like bytes are a junk prefix longer than lofty's default window
put('mp3/junk/01 junk.mp3', Buffer.concat([id3(...T('Junk Prefix')), prng(3000, 5).map(b => b & 0x7f), mp3cbr]));

// round 4: RIFF INFO ids, a hand-made APE, DST DFF, misnamed FLAC, lyrics descriptions, empty TIPL field
{
  const wavRaw = raw('plain4.wav', 1, ['-c:a', 'pcm_s16le'], ['-map_metadata', '-1', '-fflags', '+bitexact']);
  const chunk = (id, body) => Buffer.concat([latin1(id), u32le(body.length), body, body.length % 2 ? Buffer.alloc(1) : Buffer.alloc(0)]);
  const zs = v => Buffer.concat([utf8(v), u8(0)]);
  const ids = [['INAM', 'Info Ids'], ['IART', 'Info Artist'], ['IPRD', 'Info Ids Album'], ['ITRK', '7'], ['IENG', 'I Engineer'], ['IPRO', 'I Producer'],
    ['IMUS', 'I Composer'], ['IWRI', 'I Lyricist'], ['ICOP', 'I Copyright'], ['ILNG', 'eng'], ['ISRC', 'ISRCX'], ['IKEY', 'kw'], ['ISBJ', 'subj'],
    ['ITCH', 'tech'], ['IENC', 'enc'], ['ISFT', 'soft'], ['IALB', 'I Alb2'], ['IBPM', '120'], ['IGNR', 'Rock'], ['IDIT', '2004'], ['YEAR', '2005'], ['TRCK', '9'], ['TORG', 'label']];
  const info = chunk('LIST', Buffer.concat([latin1('INFO'), ...ids.map(([k, v]) => chunk(k, zs(v)))]));
  const body = Buffer.concat([wavRaw.subarray(12), info]);
  put('wav/infoids/01 infoids.wav', Buffer.concat([latin1('RIFF'), u32le(body.length + 4), latin1('WAVE'), body]));
}
{
  const frames = 2, bpf = 73728, fin = 58848, seek = Buffer.concat([u32le(52 + 24 + 8), u32le(52 + 24 + 8 + 50000)]);
  const data = prng(100000, 11);
  const desc = Buffer.concat([latin1('MAC '), u16le(3990), u16le(0), u32le(52), u32le(24), u32le(seek.length), u32le(0), u32le(data.length), u32le(0), u32le(0), Buffer.alloc(16)]);
  const hdr = Buffer.concat([u16le(2000), u16le(0), u32le(bpf), u32le(fin), u32le(frames), u16le(16), u16le(2), u32le(44100)]);
  put('ape/handmade/01 handmade.ape', Buffer.concat([desc, hdr, seek, data, apeTag([['Title', 'Hand APE'], ['Artist', 'Meas Artist'], ['Album', 'Meas APE']])]));
  const desc2 = Buffer.concat([latin1('MAC '), u16le(3990), u16le(0), u32le(52), u32le(24), u32le(seek.length), u32le(0), u32le(data.length), u32le(0), u32le(0), Buffer.alloc(16)]);
  const hdr2 = Buffer.concat([u16le(2000), u16le(0), u32le(bpf), u32le(fin), u32le(frames), u16le(24), u16le(2), u32le(96000)]);
  put('ape/handmade24/01 handmade24.ape', Buffer.concat([desc2, hdr2, seek, data, apeTag([['Title', 'Hand APE 24'], ['Artist', 'Meas Artist'], ['Album', 'Meas APE 24']])]));
}
{
  const rate = 2822400, ch = 2, nframes = 150, fps = 75;
  const prop = dffChunk('PROP', Buffer.concat([latin1('SND '), dffChunk('FS  ', u32be(rate)), dffChunk('CHNL', Buffer.concat([u16be(ch), latin1('SLFT'), latin1('SRGT')])), dffChunk('CMPR', Buffer.concat([latin1('DST '), u8(11), latin1('DST Encoded')]))]));
  const dstf = Array.from({ length: nframes }, (_, i) => dffChunk('DSTF', prng(1000 + (i % 7) * 10, i + 1)));
  const dst = dffChunk('DST ', Buffer.concat([dffChunk('FRTE', Buffer.concat([u32be(nframes), u16be(fps)])), ...dstf]));
  const body = Buffer.concat([dffChunk('FVER', u32be(0x01050000)), prop, dst, dffChunk('ID3 ', id3(...T('DFF DST')))]);
  put('dsd/dff_dst/01 dff dst.dff', Buffer.concat([latin1('FRM8'), u64be(4 + body.length), latin1('DSD '), body]));
}
put('dsd/dsf_lyrics/01 dsf lyrics.dsf', dsf(1, 2, id3(...T('DSF Lyrics'), uslt('eng', '', 'dsf words'))));
put('mp3/uslt_desc/01 uslt desc.mp3', Buffer.concat([id3(...T('USLT Desc'), uslt('eng', 'Desc1', 'desc words')), mp3cbr]));
put('mp3/tipl_emptyfield/01 tipl emptyfield.mp3', Buffer.concat([id3(...T('TIPL Empty Field'), text('TIPL', 'producer', '', 'engineer', 'Eng Z')), mp3cbr]));
put('mp3/flac_named/01 flac named.mp3', readFileSync(join(out, 'flac/comment/01 comment.flac')));

// round 5: Go's built-in MIME table, non-ASCII digits in dates, a 30 MiB cover, one-frame MP3s, other
// codecs in MP4, an odd TMCL
{
  const flacFor = (title, extra = []) => {
    const { blocks, audio } = flacBlocks(flacRaw);
    const si = blocks.find(b => b.type === 0);
    return flacJoin([si, { type: 4, body: vorbisBlock([['TITLE', title], ['ARTIST', 'Meas Artist'], ['ALBUM', `Meas ${title}`], ...extra]) }], audio);
  };
  put('img/svgonly/cover.svg', latin1('<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>'));
  put('img/mixed/01 mixed.flac', flacFor('Img Mixed'));
  put('img/mixed/folder.avif', prng(500, 21));
  put('img/mixed/back.tif', prng(500, 22));
  put('img/mixed/fav.ico', prng(300, 23));
  put('img/mixed/art.apng', prng(300, 24));
  put('img/mixed/scan.jfif', prng(300, 25));
  put('weba/01 garbage.weba', prng(2048, 26));
  put('dates/01 fullwidth.flac', flacFor('Date Fullwidth', [['DATE', '2\uFF10\uFF12\uFF10']]));
  put('dates/02 arabic.flac', flacFor('Date Arabic', [['DATE', '1\u0662\u0663\u0664']]));
  put('dates/03 arabicfull.flac', flacFor('Date Arabic Full', [['DATE', '\u0661\u0669\u0669\u0669-01-02'], ['ORIGINALDATE', '1998']]));
  const big30 = Buffer.concat([Buffer.from([0xff, 0xd8, 0xff, 0xe0]), prng(30 * 1024 * 1024, 31)]);
  put('mp3/bigpic30/01 bigpic30.mp3', Buffer.concat([id3(...T('Big Picture 30'), apic(big30), text('TCON', 'Rock')), mp3cbr]));
  const firstFrameLen = 417;
  put('mp3/oneframe/01 oneframe.mp3', Buffer.concat([id3(...T('One Frame')), mp3cbr.subarray(0, firstFrameLen)]));
  put('mp3/oneframe_trunc/01 oneframe trunc.mp3', Buffer.concat([id3(...T('One Frame Trunc')), mp3cbr.subarray(0, firstFrameLen + 100)]));
  put('mp3/tmcl_odd/01 tmcl odd.mp3', Buffer.concat([id3(...T('TMCL Odd'), text('TMCL', 'guitar', 'Gui Tar', 'piano')), mp3cbr]));
  put('mp3/tmcl_comma/01 tmcl comma.mp3', Buffer.concat([id3(...T('TMCL Comma'), text('TMCL', 'guitar', 'Gui One, Gui Two')), mp3cbr]));
}
enc('m4a/mp3in/01 mp3in.m4a', 3, ['-c:a', 'libmp3lame', '-b:a', '128k', '-f', 'mp4'], basic('MP3 in MP4'));
enc('m4a/flacin/01 flacin.m4a', 3, ['-c:a', 'flac', '-strict', '-2', '-f', 'mp4'], basic('FLAC in MP4'));

// ---------------------------------------------------------------- folders without audio
mkdirSync(join(out, 'empty/leaf'), { recursive: true });
mkdirSync(join(out, 'empty/chain/a/b'), { recursive: true });
put('empty/txtonly/readme.txt', latin1('not music\n'));
{
  const jpg = join(tmp, 'cover.jpg');
  ff('-f', 'lavfi', '-i', 'color=c=red:s=64x64:d=1', '-frames:v', '1', jpg);
  put('empty/imgonly/cover.jpg', readFileSync(jpg));
  put('lossy/aac/cover.jpg', readFileSync(jpg));
}
rmSync(tmp, { recursive: true, force: true });
console.log('crafted', out);
