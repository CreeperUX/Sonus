// Reader edge cases after the 7b run on the real library (docs/scanner.md §2.1 item 9, §2.4.1, §4.9): DFF chunk and
// tag rules, ID3v2.3 dates in every format that carries ID3v2, TCON numbers, ID3v1 and MP4 genre names. Made from
// bytes (and an ffmpeg AAC file for the M4As), never from a real library's files.
// Usage: node tools/scanner/craft-reader-edges.mjs <new music dir>, with ffmpeg from SONUS_TEST_FFMPEG (or on PATH).
// Then, from a copy of the golden database pointed at the new folder, with Go reading DFF:
//   node tools/scanner/verify-7b.mjs --source tools/fixtures/.work/golden/navidrome.db --music <dir> --out <dir>
//        --key <the golden manifest's ND_PASSWORDENCRYPTIONKEY> --prep tools/scanner/point-library.mjs --go-reads-dff
// "DFF Invalid" holds a file TagLib finds invalid: Go skips it, Rust refuses it (scan exit code 1).
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const OUT = process.argv[2];
if (!OUT) throw new Error('usage: craft-reader-edges.mjs <new music dir>');
if (existsSync(OUT)) throw new Error(`${OUT} exists: name a new folder`);
const B = (...parts) => Buffer.concat(parts.map(p => (Buffer.isBuffer(p) ? p : Buffer.from(p))));
const u16be = n => { const b = Buffer.alloc(2); b.writeUInt16BE(n); return b; };
const u32be = n => { const b = Buffer.alloc(4); b.writeUInt32BE(n); return b; };
const u64be = n => { const b = Buffer.alloc(8); b.writeBigUInt64BE(BigInt(n)); return b; };
const u16le = n => { const b = Buffer.alloc(2); b.writeUInt16LE(n); return b; };
const u32le = n => { const b = Buffer.alloc(4); b.writeUInt32LE(n); return b; };
const u64le = n => { const b = Buffer.alloc(8); b.writeBigUInt64LE(BigInt(n)); return b; };
const syncsafe = n => Buffer.from([(n >> 21) & 0x7f, (n >> 14) & 0x7f, (n >> 7) & 0x7f, n & 0x7f]);

// ID3v2.4 (syncsafe frame sizes) and ID3v2.3 (plain sizes).
const f24 = (id, body) => B(id, syncsafe(body.length), [0, 0], body);
const t24 = (id, ...values) => f24(id, B([3], Buffer.from(values.join('\0'), 'utf8')));
const comm24 = (desc, val) => f24('COMM', B([3], 'eng', Buffer.from(desc, 'utf8'), [0], Buffer.from(val, 'utf8')));
const apic24 = size => f24('APIC', B([0], 'image/jpeg\0', [3, 0], [0xff, 0xd8, 0xff, 0xe0], Buffer.alloc(size, 0x5a)));
const id3v24 = frames => { const body = B(...frames); return B('ID3', [4, 0, 0], syncsafe(body.length), body); };
const f23 = (id, body) => B(id, u32be(body.length), [0, 0], body);
const t23 = (id, value) => f23(id, B([0], Buffer.from(value, 'latin1')));
const id3v23 = frames => { const body = B(...frames); return B('ID3', [3, 0, 0], syncsafe(body.length), body); };

const mpeg = n => B(...Array.from({ length: n }, () => B([0xff, 0xfb, 0x90, 0x00], Buffer.alloc(413))));
const mp3 = tag => B(tag, mpeg(40));

const dsf = tag => {
  const data = Buffer.alloc(4096 * 2, 0x69);
  const dataChunk = 12 + data.length;
  const meta = tag ? 28 + 52 + dataChunk : 0;
  const total = 28 + 52 + dataChunk + (tag ? tag.length : 0);
  return B('DSD ', u64le(28), u64le(total), u64le(meta), 'fmt ', u64le(52), u32le(1), u32le(0), u32le(2), u32le(2), u32le(2822400), u32le(1),
    u64le(4096 * 8), u32le(4096), u32le(0), 'data', u64le(dataChunk), data, tag ?? Buffer.alloc(0));
};

const ck = (id, payload) => B(id, u64be(payload.length), payload, payload.length % 2 ? [0] : []);
const prop = (extra = [], type = 'SND ', fs = true) =>
  ck('PROP', B(type, fs ? ck('FS  ', u32be(2822400)) : [], ck('CHNL', B(u16be(2), 'SLFTSRGT')), ck('CMPR', B('DSD ', [14], 'not compressed')), ...extra));
const dffOf = ({ propExtra = [], after = [], frm8Short = false, propType = 'SND ', fs = true, audio } = {}) => {
  const head = B(ck('FVER', Buffer.from([1, 5, 0, 0])), prop(propExtra, propType, fs), audio ?? ck('DSD ', Buffer.alloc(352800, 0x69)));
  const kids = B(head, ...after);
  return B('FRM8', u64be(4 + (frm8Short ? head.length : kids.length)), 'DSD ', kids);
};
const diin = (artist, title, titleLen) =>
  ck('DIIN', B(ck('DIAR', B(u32be(artist.length), artist)), ck('DITI', B(u32be(titleLen ?? title.length), title))));
const id3ck = (tag, id = 'ID3 ') => ck(id, tag);

const pcmWav = tag => {
  const fmt = B(u16le(1), u16le(2), u32le(44100), u32le(176400), u16le(4), u16le(16));
  const chunk = (id, body) => B(id, u32le(body.length), body, body.length % 2 ? [0] : []);
  const body = B('WAVE', chunk('fmt ', fmt), chunk('data', Buffer.alloc(176400)), chunk('id3 ', tag));
  return B('RIFF', u32le(body.length), body);
};
const pcmAiff = tag => {
  const chunk = (id, body) => B(id, u32be(body.length), body, body.length % 2 ? [0] : []);
  const comm = B(u16be(2), u32be(44100), u16be(16), [0x40, 0x0e, 0xac, 0x44, 0, 0, 0, 0, 0, 0]);
  const body = B('AIFF', chunk('COMM', comm), chunk('SSND', Buffer.alloc(8 + 176400)), chunk('ID3 ', tag));
  return B('FORM', u32be(body.length), body);
};
const flacNoComment = () => {
  // STREAMINFO only (last block), 44.1 kHz stereo 16-bit, 3 s.
  const si = Buffer.alloc(34);
  si.writeUInt16BE(4096, 0); si.writeUInt16BE(4096, 2);
  const total = 44100 * 3;
  // sample rate (20) | channels-1 (3) | bps-1 (5) | total samples (36)
  const v = (BigInt(44100) << 44n) | (1n << 41n) | (15n << 36n) | BigInt(total);
  si.writeBigUInt64BE(v, 10);
  return B('fLaC', [0x80, 0, 0, 34], si, Buffer.alloc(300));
};

// MP4 (AAC sample entry, as the Rust tests build it) with an ilst.
const atom = (name, body) => B(u32be(8 + body.length), Buffer.from(name, 'latin1'), body);
const m4a = items => {
  const e = Buffer.alloc(28); e.writeUInt16BE(2, 16); e.writeUInt16BE(16, 18); e.writeUInt16BE(44100, 24);
  const hdlr = Buffer.alloc(24); hdlr.write('soun', 8);
  const mdhd = Buffer.alloc(24); mdhd.writeUInt32BE(44100, 12); mdhd.writeUInt32BE(220500, 16);
  const esds = B(Buffer.alloc(4), [0x03, 0x19, 0, 1, 0, 0x04, 0x11, 0x40, 0x15, 0, 0, 0], u32be(127941), u32be(127941));
  const stsd = atom('stsd', B(Buffer.alloc(4), u32be(1), atom('mp4a', B(e, atom('esds', esds)))));
  const mdia = atom('mdia', B(atom('hdlr', hdlr), atom('mdhd', mdhd), atom('minf', atom('stbl', stsd))));
  const mhdlr = Buffer.alloc(25); mhdlr.write('mdir', 8); mhdlr.write('appl', 12);
  const meta = atom('meta', B(Buffer.alloc(4), atom('hdlr', mhdlr), atom('ilst', B(...items))));
  return B(atom('ftyp', B('M4A ', Buffer.alloc(4))), atom('moov', B(atom('trak', mdia), atom('udta', meta))), atom('mdat', Buffer.alloc(1000)));
};
const item = (name, flags, payload) => atom(name, atom('data', B(u32be(flags), Buffer.alloc(4), payload)));
const ttl = s => item('\xa9nam', 1, Buffer.from(s, 'utf8'));
const gnre = n => item('gnre', 0, u16be(n));
const gen = s => item('\xa9gen', 1, Buffer.from(s, 'utf8'));

const files = {};
const put = (rel, bytes) => { files[rel] = bytes; };

// DFF.
const propId3 = id3ck(id3v24([t24('TIT2', 'Prop Title'), t24('TPE1', 'Prop Artist'), t24('TALB', 'Prop Album'), t24('TCON', '(140)'), t24('TDRC', '2002')]));
const names = diin(Buffer.from('DIIN Artist'), Buffer.from('DIIN Title'));
const comt = ck('COMT', Buffer.from([0, 0]));
put('DFF/01 nas-like.dff', dffOf({ propExtra: [propId3], after: [names, comt, id3ck(id3v24([comm24('', ''), t24('TCON', ''), apic24(64)]))] }));
put('DFF/02 empty-root.dff', dffOf({ propExtra: [propId3], after: [names, id3ck(id3v24([]))] }));
put('DFF/03 prop-only.dff', dffOf({ propExtra: [propId3], after: [names, comt] }));
put('DFF/04 two-prop.dff', dffOf({ propExtra: [propId3, id3ck(id3v24([t24('TIT2', 'Second Prop')]))] }));
put('DFF/05 two-root.dff', dffOf({ after: [id3ck(id3v24([t24('TIT2', 'First Root')]), 'id3 '), id3ck(id3v24([t24('TIT2', 'Second Root')]))] }));
put('DFF/06 outside-frm8.dff', dffOf({ propExtra: [propId3], after: [id3ck(id3v24([t24('TIT2', 'Outside FRM8')]))], frm8Short: true }));
put('DFF/07 diin-latin1.dff', dffOf({ after: [diin(Buffer.from([0x43, 0x61, 0x66, 0xe9, 0, 0x6a]), Buffer.from(' Spaced '))] }));
put('DFF/08 diti-too-long.dff', dffOf({ after: [diin(Buffer.from('Only Artist'), Buffer.from('Title'), 100)] }));
put('DFF/10 no-fs.dff', dffOf({ fs: false, after: [id3ck(id3v24([t24('TIT2', 'No FS')]))] }));
put('DFF/11 unpadded.dff', dffOf({ after: [ck('COMT', Buffer.from([0, 0, 0])).subarray(0, 15), id3ck(id3v24([t24('TIT2', 'Unpadded')]))] }));
put('DFF/12 dst.dff', dffOf({ audio: ck('DST ', B(ck('FRTE', B(u32be(300), u16be(75))), ck('DSTF', Buffer.alloc(64)))), after: [id3ck(id3v24([t24('TIT2', 'DST')]))] }));
put('DFF/13 root-empty-frames.dff', dffOf({ propExtra: [propId3], after: [names, id3ck(id3v24([comm24('', ''), t24('TCON', '')]))] }));
put('DFF/14 prop-type-other.dff', dffOf({ propType: 'XXXX', after: [id3ck(id3v24([t24('TIT2', 'Other PROP type')]))] }));
put('DFF Invalid/09 trailing-zeros.dff', B(dffOf({ after: [id3ck(id3v24([t24('TIT2', 'Trailing Zeros')]))] }), Buffer.alloc(16)));

// ID3v2.3 dates in every format.
const v23 = (title, ...frames) => id3v23([t23('TIT2', title), t23('TPE1', 'Date Artist'), t23('TALB', 'Dates'), ...frames]);
const tdrc = t => v23(t, t23('TDRC', '2002-12-16'));
const agg = t => v23(t, t23('TYER', '2003'), t23('TDAT', '1612'), t23('TIME', '1030'));
put('Dates/tdrc.mp3', mp3(tdrc('TDRC mp3')));
put('Dates/agg.mp3', mp3(agg('Aggregated mp3')));
put('Dates/two.mp3', mp3(v23('Two TDRC mp3', t23('TYER', '2004'), t23('TDRC', '2005-01-02'), t23('TDAT', '1612'))));
put('Dates/short-tdat.mp3', mp3(v23('Short TDAT mp3', t23('TYER', '2006'), t23('TDAT', '16'))));
put('Dates/tdrc.dsf', dsf(tdrc('TDRC dsf')));
put('Dates/agg.dsf', dsf(agg('Aggregated dsf')));
put('Dates/tdrc.wav', pcmWav(tdrc('TDRC wav')));
put('Dates/tdrc.aiff', pcmAiff(tdrc('TDRC aiff')));
put('Dates/tdrc.flac', B(tdrc('TDRC flac'), flacNoComment()));
put('Dates/tdrc.dff', dffOf({ after: [id3ck(tdrc('TDRC dff'))] }));

// TCON numbers and ID3v1 genres.
const tcons = ['(255)', '(17)(255)Rock', '(RX)Synthwave', '((Foo)', '255', '-1', ' 17', '17 ', '(29)', '(133)', '(Foo)Bar', '(17)Rock', '(CR)'];
tcons.forEach((g, i) => put(`Genres/${String(i + 1).padStart(2, '0')}.mp3`, mp3(id3v23([t23('TIT2', `Genre ${i + 1}`), t23('TPE1', 'Genre Artist'), t23('TALB', 'Genres'), t23('TCON', g)]))));
const v1 = (title, genre) => { const t = Buffer.alloc(128); t.write('TAG'); t.write(title, 3, 'latin1'); t.write('V1 Artist', 33); t.write('V1 Album', 63); t[127] = genre; return t; };
[29, 81, 90, 125, 132, 133].forEach(g => put(`Genres V1/${g}.mp3`, B(mpeg(40), v1(`V1 genre ${g}`, g))));

// ID3v1 as TagLib reads it: the year as toInt(), Latin-1 to the first NUL, a v1.0 comment not stripped.
const id3v1Raw = (title, year, comment, track, genre) => {
  const pad = (b, n) => B(b, Buffer.alloc(n - b.length));
  const c = track ? B(pad(comment, 28), [0, track]) : pad(comment, 30);
  return B('TAG', pad(title, 30), pad(Buffer.from('V1 Artist'), 30), pad(Buffer.from('V1 Album'), 30), year, c, [genre]);
};
const L1 = s => Buffer.from(s, 'latin1');
put('ID3v1/year-0099.mp3', B(mpeg(40), id3v1Raw(L1('Year 0099'), L1('0099'), L1(''), 0, 255)));
put('ID3v1/year-0000.mp3', B(mpeg(40), id3v1Raw(L1('Year 0000'), L1('0000'), L1(''), 0, 255)));
put('ID3v1/year-199x.mp3', B(mpeg(40), id3v1Raw(L1('Year 199x'), L1('199x'), L1(''), 0, 255)));
put('ID3v1/title-nul.mp3', B(mpeg(40), id3v1Raw(L1('Ab\0cd'), L1('2001'), L1('  spaced  '), 0, 17)));
put('ID3v1/comment-v11.mp3', B(mpeg(40), id3v1Raw(L1('\x0bTitle\xa0'), L1('2001'), L1('  spaced  '), 7, 255)));
put('ID3v1/flac-0099.flac', B(flacNoComment(), id3v1Raw(L1('FLAC 0099'), L1('0099'), L1(''), 0, 255)));

// APE tags as TagLib keeps them: the last item of a key, text items only, the two named picture items even empty.
const apeTag = items => {
  const body = B(...items.map(([k, kind, v]) => B(u32le(v.length), u32le(kind << 1), k, [0], v)));
  const footer = header => B('APETAGEX', u32le(2000), u32le(body.length + 32), u32le(items.length), u32le(((1 << 31) | (header ? 1 << 29 : 0)) >>> 0), Buffer.alloc(8));
  return B(footer(true), body, footer(false));
};
put('APE/dup-keys.mp3', B(mpeg(40), apeTag([['Title', 0, L1('First')], ['TITLE', 0, L1('Second')], ['Artist', 0, L1('Ape Artist')], ['Album', 0, L1('Ape Album')]])));
put('APE/empty-front.mp3', B(mpeg(40), apeTag([['Title', 0, L1('Empty Front')], ['Album', 0, L1('Ape Album')], ['Cover Art (Front)', 1, Buffer.alloc(0)]])));
put('APE/other-cover.mp3', B(mpeg(40), apeTag([['Title', 0, L1('Other Cover')], ['Album', 0, L1('Ape Album')], ['Cover Art (Other)', 1, L1('jpeg')]])));
put('APE/locator.mp3', B(mpeg(40), apeTag([['Title', 0, L1('Locator')], ['Album', 0, L1('Ape Album')], ['Website', 2, L1('http://example.invalid')], ['Comment', 2, L1('a locator')]])));
put('APE/empty-item-hides-id3v1.mp3', B(mpeg(40), apeTag([['Title', 0, Buffer.alloc(0)]]), id3v1Raw(L1('From ID3v1'), L1('2001'), L1(''), 0, 255)));

// MP4 genres: a real AAC M4A from ffmpeg (moov last), with the items added at the end of its ilst.
const FF = process.env.SONUS_TEST_FFMPEG || 'ffmpeg';
mkdirSync(OUT, { recursive: true });
const ffm4a = title => {
  const tmp = join(OUT, 'tmp.m4a');
  execFileSync(FF, ['-v', 'error', '-f', 'lavfi', '-i', 'anullsrc=r=44100:cl=stereo', '-t', '1', '-c:a', 'aac', '-b:a', '128k', '-metadata', `title=${title}`, '-y', tmp], { windowsHide: true });
  const b = readFileSync(tmp);
  rmSync(tmp);
  return b;
};
const withItems = (buf, items) => {
  const find = (start, end, name) => {
    for (let o = start; o + 8 <= end;) {
      const len = buf.readUInt32BE(o);
      if (buf.toString('latin1', o + 4, o + 8) === name) return [o, len];
      if (len < 8) break;
      o += len;
    }
    throw new Error(`no ${name}`);
  };
  const moov = find(0, buf.length, 'moov');
  if (moov[0] + moov[1] !== buf.length) throw new Error('moov is not last');
  const udta = find(moov[0] + 8, moov[0] + moov[1], 'udta');
  const meta = find(udta[0] + 8, udta[0] + udta[1], 'meta');
  const ilst = find(meta[0] + 12, meta[0] + meta[1], 'ilst');
  const add = B(...items);
  const end = ilst[0] + ilst[1];
  const out = B(buf.subarray(0, end), add, buf.subarray(end));
  for (const [o, len] of [moov, udta, meta, ilst]) out.writeUInt32BE(len + add.length, o);
  return out;
};
const m4aCase = (title, items) => withItems(ffm4a(title), items);
put('M4A/gnre30.m4a', m4aCase('gnre 30', [gnre(30)]));
put('M4A/gnre134.m4a', m4aCase('gnre 134', [gnre(134)]));
put('M4A/gnre-then-gen.m4a', m4aCase('gnre then gen', [gnre(18), gen('Synth')]));
put('M4A/gen-then-gnre.m4a', m4aCase('gen then gnre', [gen('Synth'), gnre(18)]));
put('M4A/gnre0-then-gen.m4a', m4aCase('gnre 0 then gen', [gnre(0), gen('Synth')]));
put('M4A/gnre200-then-gen.m4a', m4aCase('gnre 200 then gen', [gnre(200), gen('Synth')]));
put('M4A/gnre-typed.m4a', m4aCase('gnre typed', [item('gnre', 21, u16be(30))]));
put('M4A/two-names.m4a', m4aCase('Two Names', [item('\xa9nam', 1, Buffer.from('Second name', 'utf8')),
  atom('----', B(atom('mean', B(Buffer.alloc(4), 'com.apple.iTunes')), atom('name', B(Buffer.alloc(4), 'MOOD')), atom('data', B(u32be(1), Buffer.alloc(4), 'Calm')))),
  atom('----', B(atom('mean', B(Buffer.alloc(4), 'com.apple.iTunes')), atom('name', B(Buffer.alloc(4), 'MOOD')), atom('data', B(u32be(1), Buffer.alloc(4), 'Wild'))))]));

// TagLib's frame loop on odd tags: an ID3v2.3 extended header (TagLib skips 6 bytes, finds no frame), an ID3v2.4
// data length indicator on a frame under 4 bytes (the parse stops), ID3v2.2 dates (TYE alone), a negative ID3v1 year.
const id3v23ext = frames => { const body = B([0, 0, 0, 6, 0, 0, 0, 0, 0, 0], ...frames); return B('ID3', [3, 0, 0x40], syncsafe(body.length), body); };
put('Frames/v23-ext-header.mp3', B(id3v23ext([t23('TIT2', 'Hidden'), t23('TYER', '2002')]), mpeg(40), id3v1Raw(L1('From V1 ext'), L1('2001'), L1(''), 0, 255)));
const dli = B('TXXX', syncsafe(2), [0, 1], [0, 0]);
put('Frames/v24-dli-short.mp3', B(id3v24([dli, t24('TIT2', 'After DLI')]), mpeg(40), id3v1Raw(L1('From V1 dli'), L1('2001'), L1(''), 0, 255)));
const f22 = (id, body) => B(id, [(body.length >> 16) & 255, (body.length >> 8) & 255, body.length & 255], body);
const id3v22 = frames => { const body = B(...frames); return B('ID3', [2, 0, 0], syncsafe(body.length), body); };
put('Frames/v22-dates.mp3', B(id3v22([f22('TT2', B([0], 'V22 Dated')), f22('TYE', B([0], '2002')), f22('TDA', B([0], '1612')), f22('TIM', B([0], '1030'))]), mpeg(40)));
put('Frames/v1-negative-year.mp3', B(mpeg(40), id3v1Raw(L1('Negative Year'), L1('-5\0\0'), L1(''), 0, 255)));

for (const [rel, bytes] of Object.entries(files)) {
  const p = join(OUT, rel);
  mkdirSync(join(p, '..'), { recursive: true });
  writeFileSync(p, bytes);
}
console.log(`${Object.keys(files).length} files in ${OUT}`);
