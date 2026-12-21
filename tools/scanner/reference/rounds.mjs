// Reference libraries 6 to 12 of step 1 (phase 7, docs/scanner.md §4.9): each round's hard cases for the frozen
// Navidrome (go-taglib) against the Rust scanner, found after the stock library (stock.mjs) was measured. Made from
// ffmpeg's sine waves and hand-written bytes, never from a real library's files.
// Usage: node tools/scanner/reference/rounds.mjs <6..12> <new music dir>, with ffmpeg from SONUS_TEST_FFMPEG (or on
// PATH). Round 6 makes a symbolic link where the system lets it (not on Windows without the right).
// Everything is deterministic except what ffmpeg's encoders produce (stable for one ffmpeg build).
import { execFileSync } from 'node:child_process';
import { mkdirSync, writeFileSync, readFileSync, rmSync, existsSync, symlinkSync } from 'node:fs';
import { dirname, join } from 'node:path';

const FF = process.env.SONUS_TEST_FFMPEG || 'ffmpeg';
const round = Number(process.argv[2]);
const out = process.argv[3];
if (!(round >= 6 && round <= 12) || !out) throw new Error('usage: rounds.mjs <6..12> <new music dir>');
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
const mp3cbr = raw('cbr.mp3', 4, ['-c:a', 'libmp3lame', '-b:a', '128k'], ['-id3v2_version', '0', '-write_id3v1', '0', '-write_xing', '0']);
const mp3vbr = raw('vbr.mp3', 4, ['-c:a', 'libmp3lame', '-q:a', '2'], ['-id3v2_version', '0', '-write_id3v1', '0']);
const mp3cbrX = raw('cbrx.mp3', 4, ['-c:a', 'libmp3lame', '-b:a', '192k'], ['-id3v2_version', '0', '-write_id3v1', '0']);
const T = (t) => [text('TIT2', t), text('TPE1', 'Meas Artist'), text('TALB', `Meas ${t}`)];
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

if (round === 6) {

  // ---------------------------------------------------------------- round 6 (the static review's items)
  const flacFor = (title, extra = []) => {
    const { blocks, audio } = flacBlocks(flacRaw);
    const si = blocks.find(b => b.type === 0);
    return flacJoin([si, { type: 4, body: vorbisBlock([['TITLE', title], ['ARTIST', 'Meas Artist'], ['ALBUM', `Meas ${title}`], ...extra]) }], audio);
  };
  const flacNoComments = () => {
    const { blocks, audio } = flacBlocks(flacRaw);
    return flacJoin([blocks.find(b => b.type === 0)], audio);
  };
  const odd = () => [text('TIPL', 'producer', 'Prod P', 'engineer'), text('TMCL', 'guitar', 'Gui G', 'bass')];
  const even = () => [text('TIPL', 'producer', 'Prod Q'), text('TMCL', 'drums', 'Dru D')];

  // 13: empty fields shift the pairs; odd counts drop the frame (MP3)
  put('r6/tmcl_emptyperson/01 tmcl emptyperson.mp3', Buffer.concat([id3(...T('TMCL Empty Person'), text('TMCL', 'guitar', '', 'bass', 'Ba B')), mp3cbr]));
  put('r6/tmcl_shift/01 tmcl shift.mp3', Buffer.concat([id3(...T('TMCL Shift'), text('TMCL', 'guitar', '', 'bass', '')), mp3cbr]));
  put('r6/tipl_shift/01 tipl shift.mp3', Buffer.concat([id3(...T('TIPL Shift'), text('TIPL', 'producer', '', 'engineer', '')), mp3cbr]));
  put('r6/tipl_space/01 tipl space.mp3', Buffer.concat([id3(...T('TIPL Space'), text('TIPL', 'engineer', 'Eng B, Eng C'), text('TMCL', 'piano', 'Pia A, Pia B')), mp3cbr]));
  put('r6/tipl_case/01 tipl case.mp3', Buffer.concat([id3(...T('TIPL Case'), text('TIPL', 'Producer', 'Prod Case')), mp3cbr]));

  // 13: the same odd frames in a FLAC's, an ADTS file's, a WAV's and an AIFF's ID3v2 (plus even ones beside them)
  put('r6/flac_id3_odd/01 flac id3 odd.flac', Buffer.concat([id3(...T('FLAC ID3 Odd'), ...odd()), flacNoComments()]));
  put('r6/flac_id3_even/01 flac id3 even.flac', Buffer.concat([id3(...T('FLAC ID3 Even'), ...even()), flacNoComments()]));
  const adts = raw('p6.aac', 2, ['-c:a', 'aac', '-b:a', '128k'], ['-f', 'adts', '-map_metadata', '-1']);
  put('r6/adts_id3_odd/01 adts id3 odd.aac', Buffer.concat([id3(...T('ADTS ID3 Odd'), ...odd()), adts]));
  put('r6/adts_id3_even/01 adts id3 even.aac', Buffer.concat([id3(...T('ADTS ID3 Even'), ...even()), adts]));
  {
    const wavRaw = raw('p6.wav', 1, ['-c:a', 'pcm_s16le'], ['-map_metadata', '-1', '-fflags', '+bitexact']);
    const chunkLE = (id, body) => Buffer.concat([latin1(id), u32le(body.length), body, body.length % 2 ? Buffer.alloc(1) : Buffer.alloc(0)]);
    for (const [name, frames] of [['odd', odd()], ['even', even()]]) {
      const body = Buffer.concat([wavRaw.subarray(12), chunkLE('id3 ', id3(...T(`WAV ID3 ${name}`), ...frames))]);
      put(`r6/wav_id3_${name}/01 wav id3 ${name}.wav`, Buffer.concat([latin1('RIFF'), u32le(body.length + 4), latin1('WAVE'), body]));
    }
    const aiffRaw = raw('p6.aiff', 1, ['-c:a', 'pcm_s16be'], ['-map_metadata', '-1', '-fflags', '+bitexact']);
    const chunkBE = (id, body) => Buffer.concat([latin1(id), u32be(body.length), body, body.length % 2 ? Buffer.alloc(1) : Buffer.alloc(0)]);
    for (const [name, frames] of [['odd', odd()], ['even', even()]]) {
      const body = Buffer.concat([aiffRaw.subarray(12), chunkBE('ID3 ', id3(...T(`AIFF ID3 ${name}`), ...frames))]);
      put(`r6/aiff_id3_${name}/01 aiff id3 ${name}.aiff`, Buffer.concat([latin1('FORM'), u32be(body.length + 4), aiffRaw.subarray(8, 12), body]));
    }
  }

  // 3: a date cut inside a character; lyrics whose only time tag follows a vertical tab or an ideographic space
  put('r6/dates/01 emoji cut.flac', flacFor('Date Emoji Cut', [['DATE', '2020-01\u{1F600}']]));
  put('r6/dates/02 emoji after.flac', flacFor('Date Emoji After', [['DATE', '2020-01-02\u{1F600}']]));
  put('r6/lyrics/01 vt.flac', flacFor('Lyrics VT', [['LYRICS', '\u000b[00:01.00]vertical tab line']]));
  put('r6/lyrics/02 ideographic.flac', flacFor('Lyrics Ideographic', [['LYRICS', '\u3000[00:01.00]ideographic line']]));
  put('r6/lyrics/03 space.flac', flacFor('Lyrics Space', [['LYRICS', ' \t[00:01.00]space line']]));

  // 11: WMA duration rounding (play duration patched by +0.7 ms and +0.4 ms)
  {
    const wma = raw('p6.wma', 3, ['-c:a', 'wmav2', '-b:a', '128k'], ['-map_metadata', '-1']);
    const guid = Buffer.from([0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65]);
    const at = wma.indexOf(guid);
    if (at < 0) throw new Error('no ASF file properties object');
    for (const [name, add] of [['plus07', 7000n], ['plus04', 4000n]]) {
      const b = Buffer.from(wma);
      b.writeBigUInt64LE(b.readBigUInt64LE(at + 64) + add, at + 64);
      put(`r6/wma_${name}/01 wma ${name}.wma`, b);
    }
    console.log('wma play_duration', wma.readBigUInt64LE(at + 64), 'preroll', wma.readBigUInt64LE(at + 80));
  }

  // 12: the MP4 bit rate from mdat when esds has no average bit rate; and with an invalid trailing atom
  {
    const m4a = raw('p6.m4a', 3, ['-c:a', 'aac', '-b:a', '128k'], ['-map_metadata', '-1']);
    const at = m4a.indexOf(latin1('esds'));
    let p = at + 8; // version/flags
    const skipLen = () => { while (m4a[p] & 0x80) p++; p++; };
    if (m4a[p] !== 0x03) throw new Error('esds: no ES descriptor');
    p++; skipLen(); p += 3; // ES_ID, flags
    if (m4a[p] !== 0x04) throw new Error('esds: no decoder config');
    p++; skipLen(); p += 5; // oti, stream type, buffer size
    const avgAt = p + 4;
    const z = Buffer.from(m4a);
    console.log('m4a esds max/avg', z.readUInt32BE(p), z.readUInt32BE(avgAt));
    z.writeUInt32BE(0, avgAt);
    put('r6/m4a_avg0/01 m4a avg0.m4a', z);
    put('r6/m4a_avg0_badtail/01 m4a avg0 badtail.m4a', Buffer.concat([z, Buffer.from([0, 0, 0, 3]), latin1('free')]));
    put('r6/m4a_badtail/01 m4a badtail.m4a', Buffer.concat([m4a, Buffer.from([0, 0, 0, 3]), latin1('free')]));
  }

  // 16: a symbolic link to a file (needs the right to create one; skipped otherwise)
  {
    const target = put('r6/linked/target/01 target.flac', flacFor('Link Target'));
    mkdirSync(join(out, 'r6/linked/links'), { recursive: true });
    try {
      symlinkSync(target, join(out, 'r6/linked/links/01 link.flac'), 'file');
      console.log('symlink made');
    } catch (e) {
      console.log('symlink not made:', e.code);
    }
  }
}

if (round === 7) {

  // ---------------------------------------------------------------- round 7: ADTS channels; which esds field TagLib reads
  for (const [name, ch] of [['mono', 1], ['stereo', 2], ['six', 6]]) {
    const a = raw(`p7${name}.aac`, 2, ['-c:a', 'aac', '-b:a', '128k', '-ac', String(ch)], ['-f', 'adts', '-map_metadata', '-1']);
    put(`r7/adts_${name}/01 adts ${name}.aac`, a);
  }
  {
    const m4a = raw('p7.m4a', 3, ['-c:a', 'aac', '-b:a', '128k'], ['-map_metadata', '-1']);
    const at = m4a.indexOf(latin1('esds'));
    let p = at + 8;
    const skipLen = () => { while (m4a[p] & 0x80) p++; p++; };
    p++; skipLen(); p += 3;
    p++; skipLen(); p += 5;
    const maxAt = p, avgAt = p + 4;
    const variant = (max, avg) => { const z = Buffer.from(m4a); z.writeUInt32BE(max, maxAt); z.writeUInt32BE(avg, avgAt); return z; };
    const bad = Buffer.concat([Buffer.from([0, 0, 0, 3]), latin1('free')]);
    put('r7/m4a_max0_avg0/01 m4a max0 avg0.m4a', variant(0, 0));
    put('r7/m4a_max0_avg0_badtail/01 m4a max0 avg0 badtail.m4a', Buffer.concat([variant(0, 0), bad]));
    put('r7/m4a_max64_avg0/01 m4a max64 avg0.m4a', variant(64000, 0));
    put('r7/m4a_max64_avg96/01 m4a max64 avg96.m4a', variant(64000, 96000));
  }
}

if (round === 8) {

  // ---------------------------------------------------------------- round 8: does the mdat fallback count the atom header?
  {
    const m4a = raw('p8.m4a', 3, ['-c:a', 'aac', '-b:a', '128k'], ['-map_metadata', '-1']);
    const at = m4a.indexOf(latin1('esds'));
    let p = at + 8;
    const skipLen = () => { while (m4a[p] & 0x80) p++; p++; };
    p++; skipLen(); p += 3;
    p++; skipLen(); p += 5;
    const z = Buffer.from(m4a); z.writeUInt32BE(0, p); z.writeUInt32BE(0, p + 4);
    const md = z.indexOf(latin1('mdhd'));
    if (z[md + 4] !== 0) throw new Error('mdhd v1');
    console.log('timescale', z.readUInt32BE(md + 16), 'duration', z.readUInt32BE(md + 20), 'mdat', z.readUInt32BE(z.indexOf(latin1('mdat')) - 4));
    z.writeUInt32BE(441, md + 20); // 10 ms
    put('r8/m4a_10ms/01 m4a 10ms.m4a', z);
    const y = Buffer.from(z); y.writeUInt32BE(4410, md + 20); // 100 ms
    put('r8/m4a_100ms/01 m4a 100ms.m4a', y);
  }
}

if (round === 9) {

  // ---------------------------------------------------------------- round 9: UTF-16 involved-people frames
  const le = s => { const b = Buffer.alloc(s.length * 2); for (let i = 0; i < s.length; i++) b.writeUInt16LE(s.charCodeAt(i), i * 2); return b; };
  const be = s => { const b = Buffer.alloc(s.length * 2); for (let i = 0; i < s.length; i++) b.writeUInt16BE(s.charCodeAt(i), i * 2); return b; };
  const Z = Buffer.from([0, 0]);
  const BOMLE = Buffer.from([0xff, 0xfe]), BOMBE = Buffer.from([0xfe, 0xff]);
  const w = (id, enc, ...fields) => frame(id, Buffer.concat([u8(enc), ...fields.flatMap((f, i) => (i ? [Z, f] : [f])), Z]));
  const cases = {
    tipl_bom_each: w('TIPL', 1, Buffer.concat([BOMLE, le('producer')]), Buffer.concat([BOMLE, le('Prod Each')])),
    tipl_bom_first: w('TIPL', 1, Buffer.concat([BOMLE, le('producer')]), le('Prod First')),
    tipl_bom_first_be: w('TIPL', 1, Buffer.concat([BOMBE, be('producer')]), be('Prod First BE')),
    tipl_utf16be: w('TIPL', 2, be('producer'), be('Prod BE')),
    tmcl_bom_first: w('TMCL', 1, Buffer.concat([BOMLE, le('guitar')]), le('Gui First')),
    tmcl_bom_none: w('TMCL', 1, le('guitar'), le('Gui None')),
  };
  for (const [name, f] of Object.entries(cases)) {
    put(`r9/${name}/01 ${name}.mp3`, Buffer.concat([id3(...T(`U16 ${name}`), f), mp3cbr]));
  }
}

if (round === 10) {

  // ---------------------------------------------------------------- round 10: WMA rounding across a 10 ms step; ADTS edges; a picture-only huge ID3v2
  {
    const wma = raw('p10.wma', 3, ['-c:a', 'wmav2', '-b:a', '128k'], ['-map_metadata', '-1']);
    const guid = Buffer.from([0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65]);
    const at = wma.indexOf(guid);
    for (const [name, add] of [['plus47', 47000n], ['plus45', 45000n], ['plus44', 44000n]]) {
      const b = Buffer.from(wma);
      b.writeBigUInt64LE(b.readBigUInt64LE(at + 64) + add, at + 64);
      put(`r10/wma_${name}/01 wma ${name}.wma`, b);
    }
  }
  {
    const a = raw('p10.aac', 2, ['-c:a', 'aac', '-b:a', '128k'], ['-f', 'adts', '-map_metadata', '-1']);
    const len = ((a[3] & 3) << 11) | (a[4] << 3) | (a[5] >> 5);
    put('r10/adts_oneframe/01 adts oneframe.aac', Buffer.concat([id3(...T('ADTS One Frame')), a.subarray(0, len)]));
    put('r10/adts_ape/01 adts ape.aac', Buffer.concat([a, apeTag([['Title', 'ADTS APE'], ['Artist', 'Meas Artist'], ['Album', 'Meas ADTS APE']])]));
    put('r10/adts_v1/01 adts v1.aac', Buffer.concat([a, id3v1({ title: 'ADTS V1', artist: 'Meas Artist', album: 'Meas ADTS V1' })]));
  }
  {
    const big = Buffer.concat([Buffer.from([0xff, 0xd8, 0xff, 0xe0]), prng(21 * 1024 * 1024, 41)]);
    put('r10/bigpic_only/01 bigpic only.mp3', Buffer.concat([id3(apic(big)), mp3cbr, apeTag([['Title', 'APE Behind Big'], ['Artist', 'Meas Artist']])]));
  }
}

if (round === 11) {

  // ---------------------------------------------------------------- round 11 (third review): tags lofty refuses in WAV/AIFF/FLAC/MP3,
  // the lenient fallback, MPEG first frames TagLib never finds, other codecs in MP4
  const le16 = s => { const b = Buffer.alloc(s.length * 2); for (let i = 0; i < s.length; i++) b.writeUInt16LE(s.charCodeAt(i), i * 2); return b; };
  const Z2 = Buffer.from([0, 0]);
  const badBom = () => frame('TMCL', Buffer.concat([u8(1), le16('guitar'), Z2, le16('Gui None'), Z2]));
  const big = Buffer.concat([Buffer.from([0xff, 0xd8, 0xff, 0xe0]), prng(21 * 1024 * 1024, 77)]);
  const junk = n => prng(n, 99).map(b => b & 0x7f);
  const chunkLE = (id, body) => Buffer.concat([latin1(id), u32le(body.length), body, body.length % 2 ? Buffer.alloc(1) : Buffer.alloc(0)]);
  const chunkBE = (id, body) => Buffer.concat([latin1(id), u32be(body.length), body, body.length % 2 ? Buffer.alloc(1) : Buffer.alloc(0)]);
  const wavRaw = raw('p11.wav', 1, ['-c:a', 'pcm_s16le'], ['-map_metadata', '-1', '-fflags', '+bitexact']);
  const aiffRaw = raw('p11.aiff', 1, ['-c:a', 'pcm_s16be'], ['-map_metadata', '-1', '-fflags', '+bitexact']);
  const wavWith = (...chunks) => { const body = Buffer.concat([wavRaw.subarray(12), ...chunks]); return Buffer.concat([latin1('RIFF'), u32le(body.length + 4), latin1('WAVE'), body]); };
  const aiffWith = (...chunks) => { const body = Buffer.concat([aiffRaw.subarray(12), ...chunks]); return Buffer.concat([latin1('FORM'), u32be(body.length + 4), aiffRaw.subarray(8, 12), body]); };
  const info = chunkLE('LIST', Buffer.concat([latin1('INFO'), chunkLE('INAM', Buffer.concat([utf8('Info Title'), u8(0)]))]));
  const flacNoVc = () => { const { blocks, audio } = flacBlocks(flacRaw); return flacJoin([blocks.find(b => b.type === 0)], audio); };
  const flacVc = (title) => { const { blocks, audio } = flacBlocks(flacRaw); return flacJoin([blocks.find(b => b.type === 0), { type: 4, body: vorbisBlock([['TITLE', title], ['ARTIST', 'Meas Artist'], ['ALBUM', `Meas ${title}`]]) }], audio); };

  // 3: an ID3 chunk lofty refuses (a frame it cannot decode, a picture over 20 MiB)
  put('r11/wav_bad_bom/01 wav bad bom.wav', wavWith(chunkLE('id3 ', id3(...T('WAV Bad BOM'), badBom())), info));
  put('r11/aiff_bad_bom/01 aiff bad bom.aiff', aiffWith(chunkBE('ID3 ', id3(...T('AIFF Bad BOM'), badBom()))));
  put('r11/wav_bigpic/01 wav bigpic.wav', wavWith(chunkLE('id3 ', id3(...T('WAV Big Picture'), apic(big))), info));
  put('r11/aiff_bigpic/01 aiff bigpic.aiff', aiffWith(chunkBE('ID3 ', id3(...T('AIFF Big Picture'), apic(big)))));
  put('r11/flac_bad_bom/01 flac bad bom.flac', Buffer.concat([id3(...T('FLAC Bad BOM'), badBom()), flacNoVc()]));
  put('r11/flac_bigid3/01 flac bigid3.flac', Buffer.concat([id3(...T('FLAC Big ID3'), apic(big)), flacNoVc()]));
  put('r11/flac_bigid3_vc/01 flac bigid3 vc.flac', Buffer.concat([id3(...T('FLAC Big ID3 Under VC'), apic(big)), flacVc('VC Wins')]));
  put('r11/mp3_bigtag_noaudio/01 mp3 bigtag noaudio.mp3', id3(...T('MP3 Big Tag No Audio'), apic(big)));
  put('r11/mp3_badbom_noaudio/01 mp3 badbom noaudio.mp3', Buffer.concat([id3(...T('MP3 Bad BOM No Audio'), badBom()), junk(3000)]));
  // the lenient fallback: no audio a reader accepts, tags at the end
  const tail = () => Buffer.concat([apeTag([['Title', 'Tail APE']]), id3v1({ title: 'Tail V1', artist: 'V1 Artist', album: 'V1 Album' })]);
  put('r11/mp3_garbage_tail/01 mp3 garbage tail.mp3', Buffer.concat([junk(3000), tail()]));
  put('r11/wav_garbage_tail/01 wav garbage tail.wav', Buffer.concat([junk(3000), tail()]));
  put('r11/ape_garbage_tail/01 ape garbage tail.ape', Buffer.concat([junk(3000), tail()]));
  put('r11/wv_garbage_tail/01 wv garbage tail.wv', Buffer.concat([junk(3000), tail()]));
  // RIFF/FORM with an ID3 chunk but no format chunk
  {
    const body = Buffer.concat([chunkLE('id3 ', id3(...T('WAV No Fmt'))), chunkLE('data', Buffer.alloc(4000))]);
    put('r11/wav_nofmt/01 wav nofmt.wav', Buffer.concat([latin1('RIFF'), u32le(body.length + 4), latin1('WAVE'), body]));
    const fbody = Buffer.concat([chunkBE('ID3 ', id3(...T('AIFF No Comm'))), chunkBE('SSND', Buffer.alloc(4008))]);
    put('r11/aiff_nocomm/01 aiff nocomm.aiff', Buffer.concat([latin1('FORM'), u32be(fbody.length + 4), latin1('AIFF'), fbody]));
  }

  // 6: MPEG frames whose successor never matches (44.1 kHz and 48 kHz alternating)
  {
    const frames = [];
    for (let i = 0; i < 40; i++) {
      const f = Buffer.alloc(i % 2 ? 384 : 417);
      Buffer.from(i % 2 ? [0xff, 0xfb, 0x94, 0x00] : [0xff, 0xfb, 0x90, 0x00]).copy(f);
      frames.push(f);
    }
    put('r11/mp3_alternating/01 mp3 alternating.mp3', Buffer.concat([id3(...T('MP3 Alternating')), ...frames]));
  }

  // 7: other codecs in MP4: Opus, and an alac entry whose stsd is not 88 bytes
  enc('r11/m4a_opus/01 m4a opus.m4a', 3, ['-c:a', 'libopus', '-b:a', '96k', '-f', 'mp4'], { title: 'M4A Opus', artist: 'Meas Artist', album: 'Meas M4A Opus' });
  {
    const alac = raw('p11alac.m4a', 3, ['-c:a', 'alac'], ['-map_metadata', '-1', '-f', 'mp4']);
    // moov must follow mdat so growing it moves no chunk offset
    const top = []; let p = 0;
    while (p + 8 <= alac.length) { const len = alac.readUInt32BE(p); top.push([alac.toString('latin1', p + 4, p + 8), p, len]); p += len; }
    const moov = top.find(a => a[0] === 'moov'), mdat = top.find(a => a[0] === 'mdat');
    if (!moov || !mdat || moov[1] < mdat[1]) throw new Error('moov before mdat: ' + JSON.stringify(top));
    const path = ['moov', 'trak', 'mdia', 'minf', 'stbl', 'stsd'];
    const b = Buffer.from(alac);
    const grow = 8;
    let start = moov[1], end = moov[1] + moov[2];
    const sizes = [moov[1]];
    for (const name of path.slice(1)) {
      let q = start + 8;
      let found = -1;
      while (q + 8 <= end) { const l = b.readUInt32BE(q); if (b.toString('latin1', q + 4, q + 8) === name) { found = q; break; } q += l; }
      if (found < 0) throw new Error('no ' + name);
      sizes.push(found);
      start = found; end = found + b.readUInt32BE(found);
    }
    const stsd = sizes[sizes.length - 1];
    const entry = stsd + 16;
    if (b.toString('latin1', entry + 4, entry + 8) !== 'alac') throw new Error('not alac');
    const entryEnd = entry + b.readUInt32BE(entry);
    const out = Buffer.concat([b.subarray(0, entryEnd), Buffer.concat([u32be(8), latin1('free')]), b.subarray(entryEnd)]);
    for (const at of [...sizes, entry]) out.writeUInt32BE(out.readUInt32BE(at) + grow, at);
    console.log('alac stsd', b.readUInt32BE(stsd), '->', out.readUInt32BE(stsd));
    put('r11/m4a_alac_long/01 m4a alac long.m4a', out);
    put('r11/m4a_alac_plain/01 m4a alac plain.m4a', alac);
  }
}

if (round === 12) {

  // ---------------------------------------------------------------- round 12: whose picture counts as the cover
  const small = Buffer.concat([Buffer.from([0xff, 0xd8, 0xff, 0xe0]), prng(2000, 5)]);
  const flacNoVc = () => { const { blocks, audio } = flacBlocks(flacRaw); return flacJoin([blocks.find(b => b.type === 0)], audio); };
  put('r12/flac_id3_pic/01 flac id3 pic.flac', Buffer.concat([id3(...T('FLAC ID3 Pic'), apic(small)), flacNoVc()]));
  {
    const wavRaw = raw('p12.wav', 1, ['-c:a', 'pcm_s16le'], ['-map_metadata', '-1', '-fflags', '+bitexact']);
    const chunkLE = (id, body) => Buffer.concat([latin1(id), u32le(body.length), body, body.length % 2 ? Buffer.alloc(1) : Buffer.alloc(0)]);
    const body = Buffer.concat([wavRaw.subarray(12), chunkLE('id3 ', id3(...T('WAV ID3 Pic'), apic(small)))]);
    put('r12/wav_id3_pic/01 wav id3 pic.wav', Buffer.concat([latin1('RIFF'), u32le(body.length + 4), latin1('WAVE'), body]));
  }
}

rmSync(tmp, { recursive: true, force: true });
console.log('crafted', out);
