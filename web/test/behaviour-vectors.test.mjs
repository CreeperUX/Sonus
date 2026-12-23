// The shared behaviour data (docs/experience/behaviour-vectors.json; how it works: behaviour-vectors.md beside it) run
// against the web client's own code: its pure helpers where there are some, and for the rules that live inside the player
// (when a play counts, the automatic quality, replay gain) the real player with the browser's media elements, network and
// clock under test control.
// Run: node --test web/test/behaviour-vectors.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createSubsonicClient } from '../src/api/subsonic.js';
import { computeLoudnessGain, formatQualityBadge } from '../src/api/quality.js';
import { parseLyrics } from '../src/api/lyrics.js';
import { greeting, isHiRes, longDuration } from '../src/dom.js';
import { homeCollections } from '../src/views/home.js';
import { STRINGS } from '../src/strings.js';
import { createFormatter } from '../vendor/creeperux-gui/format.js';

const { sections } = JSON.parse(readFileSync(new URL('../../docs/experience/behaviour-vectors.json', import.meta.url), 'utf8'));
const zh = STRINGS['zh-CN'];

/** What this client is known to do otherwise: "section/case" → why. A case that starts to pass must be taken off. */
const BY_POSITION = 'T10: the position counts, not what was heard';
const RESET_BY_SOUND = 'S2: "this song waited" is forgotten as soon as it sounds again, so it can go down twice and counts as smooth when it ends';
const KNOWN = {
  'played/length not known: four minutes': 'T10: a song without a length is never counted',
  'played/jumped past half': BY_POSITION,
  'played/jumped past four minutes of a long song': BY_POSITION,
  'played/went back: what is heard again is heard': BY_POSITION,
  'autoQuality/one step for one song, however often it waits': RESET_BY_SOUND,
  'autoQuality/two smooth songs, a step up; the song that waited is none': RESET_BY_SOUND,
  'autoQuality/the two must follow each other, and each step takes two': RESET_BY_SOUND,
  'autoQuality/a song that waits is not smooth at the lowest step either': 'S2: a wait that cannot lower the quality any more is not noted, so the song counts as smooth',
  'longLength/never 0 minutes': 'W8: says "约 0 分钟"',
  'hiRes/20 bits, 44.1 kHz': 'N7: asks for 24 bits and 48 kHz, or more than 48 kHz',
  'hiRes/24 bits, 44.1 kHz': 'N7: asks for 24 bits and 48 kHz, or more than 48 kHz',
  'hiRes/lossy, 96 kHz': 'N7: a lossy file never is',
  'longUnheard/less than thirty days ago': 'N7: every album, the longest ago first',
  'longUnheard/the song played last says when': 'N7: every album, the longest ago first',
  'longUnheard/never played is not long ago': 'N7: every album, those never played first',
  'lyrics/a positive offset: sooner': 'an [offset:] in LRC text is dropped as a header',
  'lyrics/a negative offset: later': 'an [offset:] in LRC text is dropped as a header',
  'lyrics/an offset moves nothing before the beginning': 'an [offset:] in LRC text is dropped as a header',
  'lyrics/no times: empty lines stay between verses, not before and after': 'empty lines at the end stay',
};

/** Sections whose code a test cannot get at: section → where it is. */
const NOT_REACHED = {
  currentLine: 'inside the kit\'s lyrics view (createLyricsView in web/vendor/creeperux-gui/media/panels.js), which needs a document',
};

// ---------------------------------------------------------------- the real player, with the browser under control
const flush = () => new Promise(resolve => setImmediate(resolve));

class Media extends EventTarget {
  volume = 1;
  getAttribute() { return this.url; }
  removeAttribute() { this.url = null; }
  set src(url) { this.url = url; this.load(); }
  load() { this.currentTime = 0; this.readyState = 0; this.paused = true; this.error = null; }
  canPlayType() { return 'probably'; }
  play() { this.paused = false; return Promise.resolve(); }
  pause() { this.paused = true; }
  says(event) { this.dispatchEvent(new Event(event)); }
}

/** A client signed in to a server with these songs, all in one list. `clock` moves only when told to. */
async function client(t, songs, { mobile = false, lyrics = [] } = {}) {
  const calls = [], audio = [], connection = Object.assign(new EventTarget(), { type: mobile ? 'cellular' : 'wifi', saveData: false });
  let look, clock = 0;
  t.mock.timers.enable({ apis: ['Date'], now: 1_800_000_000_000 });
  const pass = ms => { clock += ms; t.mock.timers.setTime(1_800_000_000_000 + clock); look(); };
  const answers = {
    getOpenSubsonicExtensions: { openSubsonicExtensions: [{ name: 'sonusRenditions', versions: [1] }, { name: 'songLyrics', versions: [1] }] },
    search3: { searchResult3: { song: songs.map(s => ({ albumId: 'al', suffix: 'mp3', ...s })) } },
    getLyricsBySongId: { lyricsList: { structuredLyrics: lyrics } },
  };
  const globals = {
    location: new URL('https://music.invalid/'), window: new EventTarget(), document: { baseURI: 'https://music.invalid/' }, addEventListener() {},
    navigator: { connection, userAgent: 'test', language: 'zh-CN' }, performance: { now: () => clock },
    Audio: class extends Media { constructor() { super(); audio.push(this); } },
    setInterval(fn, ms) { if (ms === 250) look = fn; }, // the player looks at its element
    setTimeout() {}, // the queue is not saved
    async fetch(input) {
      const url = new URL(input), name = url.pathname.split('/').pop().split('.')[0];
      calls.push({ name, params: url.searchParams });
      return { ok: true, json: async () => ({ 'subsonic-response': { status: 'ok', ...answers[name] } }) };
    },
  };
  for (const [key, value] of Object.entries(globals)) {
    const old = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { value, configurable: true, writable: true });
    t.after(() => (old ? Object.defineProperty(globalThis, key, old) : delete globalThis[key]));
  }
  const api = createSubsonicClient({ login: { server: 'https://music.invalid', user: 'user', apiKey: 'key' } });
  await api.connect(); await api.library();
  return {
    api, calls, connection, pass,
    on: () => api.mediaElement(),
    waiting: () => audio.find(a => a !== api.mediaElement()),
    async play() { await api.play({ context: { trackIds: songs.map(s => s.id) } }); await flush(); look(); },
  };
}

// ---------------------------------------------------------------- one runner for each section
const lines = list => (list ?? []).map(l => ({ time: l.time == null ? null : Math.round(l.time * 1e6) / 1e6, text: l.text }));
const near = (a, b) => assert.ok(Math.abs(a - b) <= 0.001, `${a}, not ${b}`);

const RUN = {
  async played(c, t) {
    const p = await client(t, [{ id: 'one', duration: c.lengthMs === null ? undefined : c.lengthMs / 1000 }, { id: 'two', duration: 100 }]);
    await p.play();
    const sound = ms => { p.on().currentTime += ms / 1000; p.pass(ms); }, jump = ms => { p.on().currentTime = ms / 1000; p.pass(0); };
    if (c.positionMs < c.heardMs) { sound(c.heardMs - c.positionMs); jump(0); sound(c.positionMs); }
    else { if (c.positionMs > c.heardMs) jump(c.positionMs - c.heardMs); sound(c.heardMs); }
    assert.equal(p.on().currentTime, c.positionMs / 1000);
    assert.equal(p.calls.some(x => x.name === 'scrobble' && x.params.get('submission') === 'true'), c.counts);
  },

  async autoQuality(c, t) {
    const p = await client(t, Array.from({ length: 20 }, (_, i) => ({ id: `s${i}`, duration: 200 })), { mobile: c.network === 'mobile' });
    await p.api.setWifiQuality(c.wifi); await p.api.setCellularQuality(c.mobile); await p.api.setAlwaysOriginal(c.original);
    await p.play();
    const tierOf = a => new URL(a.url).searchParams.get('sonusQuality');
    assert.equal(tierOf(p.on()), c.start, 'the first song');
    /** What the next song is asked for in: near its end a song has the next one loaded. */
    const next = () => { p.on().currentTime = 190; p.pass(0); return tierOf(p.waiting()); };
    assert.equal(next(), c.start, 'at the start');
    for (const [i, s] of c.steps.entries()) {
      if (s.do === 'stall') {
        p.on().says('waiting');
        for (let left = s.ms; left > 0; left -= 250) p.pass(Math.min(250, left));
        p.on().says('playing');
      } else if (s.do === 'end') { p.on().says('ended'); await flush(); }
      else if (s.do === 'skip') { await p.api.next(); await flush(); }
      else if (s.do === 'network') { p.connection.type = s.to === 'mobile' ? 'cellular' : 'wifi'; p.connection.dispatchEvent(new Event('change')); }
      else if (s.do === 'setting') await (s.of === 'mobile' ? p.api.setCellularQuality(s.to) : p.api.setWifiQuality(s.to));
      else if (s.do === 'original') await p.api.setAlwaysOriginal(s.on);
      else throw new Error(`a step this test does not know: ${s.do}`);
      p.pass(250);
      assert.equal(next(), s.tier, `step ${i + 1}, ${s.do}`);
    }
  },

  gain(c) {
    near(computeLoudnessGain({ level: c.level, mode: c.by, loudness: c.measured, rgAlbum: c.tags?.albumGain ?? null, rgTrack: c.tags?.trackGain ?? null,
      rgAlbumPeak: c.tags?.albumPeak ?? null, rgTrackPeak: c.tags?.trackPeak ?? null }), c.gain);
  },

  async replayGain(c, t) {
    const p = await client(t, [{ id: 'one', duration: 200, replayGain: c.tags ?? undefined }]);
    await p.api.setVolume(1); await p.api.setReplayGain(c.by);
    await p.play();
    near(p.on().volume, c.gain);
  },

  badge(c) {
    const sent = { tier: c.quality, format: c.format, sampleRate: c.sampleRate, bitDepth: c.bitDepth, bitRate: c.bitRate };
    // the client knows what is sent from the server's list of renditions, for an original from the song itself
    const badge = formatQualityBadge(c.quality === 'original'
      ? { requestedTier: 'original', track: { suffix: c.format, sampleRate: c.sampleRate, bitDepth: c.bitDepth, bitrate: c.bitRate } }
      : { requestedTier: c.quality, renditions: { renditions: [sent] } });
    assert.deepEqual(badge, { text: c.text, isLossless: c.lossless, isHiRes: c.hiRes });
  },

  length: c => assert.equal(createFormatter('zh-CN').duration(c.seconds), c.text),
  longLength: c => assert.equal(zh.about(longDuration(c.seconds, zh)), c.text),
  songs: c => assert.equal(zh.nSongs(c.count), c.text),
  greeting: c => assert.equal(greeting(zh, new Date(2026, 0, 1, c.hour, c.minute)), c.text),
  hiRes: c => assert.equal(isHiRes({ codec: c.codec, bitDepth: c.bitDepth, sampleRate: c.sampleRate }), c.hiRes),

  longUnheard(c) {
    const tracks = c.albums.flatMap(a => a.songs.map((days, i) => ({ id: `${a.id}${i}`, albumId: a.id, artistId: 'ar', playCount: days === null ? 0 : 1, added: 0,
      lastPlayed: days === null ? null : Date.now() - days * 86_400_000 })));
    const albumList = c.albums.map(a => ({ id: a.id, trackIds: a.songs.map((_, i) => `${a.id}${i}`) }));
    const home = homeCollections({ lib: { trackList: tracks, albumList, artistList: [] }, playlists: [], track: id => tracks.find(x => x.id === id) });
    assert.deepEqual(home.forgotten.map(x => x.id), c.shown);
  },

  lyrics: c => assert.deepEqual(lines(parseLyrics(c.text)), c.lines),

  async structuredLyrics(c, t) {
    const { api } = await client(t, [{ id: 'one', duration: 200 }], { lyrics: [c.entry] });
    assert.deepEqual(lines(await api.lyrics('one')), c.lines);
  },
};

// ---------------------------------------------------------------- all of it
test('every section of the data is run here or said to be out of reach, and the known differences are cases of it', () => {
  assert.deepEqual(Object.keys(sections).filter(id => !!RUN[id] === !!NOT_REACHED[id]), []);
  const all = new Set(Object.entries(sections).flatMap(([id, s]) => s.cases.map(c => `${id}/${c.name}`)));
  assert.deepEqual(Object.keys(KNOWN).filter(k => !all.has(k)), []);
});

for (const [id, section] of Object.entries(sections)) {
  if (NOT_REACHED[id]) { test(`${section.rule} ${id}`, { skip: `out of reach: ${NOT_REACHED[id]}` }, () => {}); continue; }
  for (const c of section.cases) {
    const key = `${id}/${c.name}`;
    test(`${section.rule} ${key}`, async t => {
      let wrong = null;
      try { await RUN[id](c, t); } catch (err) { if (!(err instanceof assert.AssertionError)) throw err; wrong = err; }
      if (KNOWN[key]) assert.ok(wrong, `this passes now: take "${key}" off the known differences`);
      else if (wrong) throw wrong;
    });
  }
}
