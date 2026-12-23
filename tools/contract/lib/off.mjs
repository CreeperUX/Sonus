// The Rust server without Navidrome (SONUS_NAVIDROME=off, docs/navidrome-retirement.md 3.5 and 3.6) in the contract
// tools: the one switch, what the server is started with, and every way in which it is meant to answer otherwise than
// the frozen Navidrome.
//
//   SONUS_TEST_NAVIDROME_OFF=1   every tool that starts the Rust server starts it without Navidrome, on the same copy of
//                                the same data; the other side of a comparison stays the frozen Navidrome.
//                                `run.mjs --off` and `diff.mjs --off` set it, and nothing else.
//
// What differs is written down here (KNOWN_DIFFERENCES) for the answers `diff.mjs` compares, one entry a difference, and in
// manifests/off.json for the suite's tests. A request that meets one says so in its corpus (`"off": "<entry>"`), so an
// entry hides nothing about any other request. An entry either says which other question Navidrome's answer is the right
// one to (`instead`), changes Navidrome's answer into the one to give (`apply`), or, where the words are this server's own,
// says what is wrong with them (`check`: the request, this server's answer, Navidrome's). A difference that is named and does not come up is reported too.
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createHash } from 'node:crypto';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');
export const SWITCH = 'SONUS_TEST_NAVIDROME_OFF';

/** Whether the tools start the Rust server without Navidrome. */
export const withoutNavidrome = (env = process.env) => {
  const said = (env[SWITCH] ?? '').trim();
  if (['', '0', 'false'].includes(said)) return false;
  if (['1', 'true'].includes(said)) return true;
  throw new Error(`${SWITCH}=${said}: 1 or 0`);
};

/** What the server is started with then: the web client is served, as in the image (Navidrome's interface goes with it). */
export const OFF_SETTINGS = { SONUS_NAVIDROME: 'off', SONUS_WEB_DIR: join(root, 'web') };

/** For a test about the Navidrome behind the Rust server: `{ skip: besideNavidrome('what it needs it for') }`. */
export const besideNavidrome = why => (withoutNavidrome() ? `without Navidrome there is nothing to look at: ${why}` : false);

// ---------------------------------------------------------------- answers, taken apart

/** The Subsonic answer in any of the three formats: { format, status, type, version, serverVersion, openSubsonic, error }, or null. */
export function envelopeOf(answer) {
  const of = (format, r) => (r ? { format, status: r.status, type: r.type, version: r.version, serverVersion: r.serverVersion, openSubsonic: r.openSubsonic === true, error: r.error ?? null } : null);
  if (answer.json) return of('json', answer.json['subsonic-response']);
  const text = answer.body?.toString('utf8') ?? '';
  const jsonp = /^[\w$.]+\((.*)\)$/s.exec(text);
  if (jsonp) { try { return of('jsonp', JSON.parse(jsonp[1])['subsonic-response']); } catch { return null; } }
  const xml = /^<subsonic-response ([^>]*)>(.*)<\/subsonic-response>$/s.exec(text);
  if (!xml) return null;
  const plain = v => v.replace(/&#34;/g, '"').replace(/&#39;/g, "'").replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&');
  const attributes = s => Object.fromEntries([...s.matchAll(/([\w:]+)="([^"]*)"/g)].map(([, k, v]) => [k, plain(v)]));
  const e = attributes(xml[1]), error = /^<error ([^>]*)>/.exec(xml[2]);
  return { ...of('xml', { ...e, openSubsonic: e.openSubsonic === 'true' }), error: error ? { code: Number(attributes(error[1]).code), message: attributes(error[1]).message } : null };
}

/** The format a request asks for, as Navidrome decides it (`f`; anything but json and jsonp is XML). */
export const formatOf = r => { const f = r.params && 'f' in r.params ? r.params.f : 'json'; return ['json', 'jsonp'].includes(f) ? f : 'xml'; };
const TYPE = { json: 'application/json', jsonp: 'application/javascript', xml: 'application/xml' };

/** What is wrong with an answer that is to be a Subsonic error in the format asked for, with this code and words like these. */
export function refusal(r, answer, { code, says, status = 200 }) {
  const wrong = [], format = formatOf(r), e = envelopeOf(answer);
  const type = answer.contentType ?? answer.headers?.['content-type'];
  if (answer.status !== status) wrong.push(`HTTP ${answer.status}, not ${status}${status === 200 ? ', as every Subsonic error' : ''}`);
  if (type !== TYPE[format]) wrong.push(`the content type is ${type}, not ${TYPE[format]}`);
  if (!e || e.format !== format) return [...wrong, `no Subsonic answer in ${format}`];
  if (e.status !== 'failed' || !e.error) return [...wrong, `answered ${e.status}, not an error`];
  if (e.error.code !== code) wrong.push(`error ${e.error.code}, not ${code}`);
  if (!says.test(e.error.message ?? '')) wrong.push(`its words are not of the kind ${says}: ${JSON.stringify(e.error.message)}`);
  return wrong;
}

/** An answer that is no JSON with other bytes: everything about it that follows from them, too. */
export function withBody(answer, body) {
  const bytes = Buffer.from(body);
  Object.defineProperty(answer, 'body', { value: bytes, enumerable: false, configurable: true });
  answer.length = bytes.length;
  answer.sha256 = createHash('sha256').update(bytes).digest('hex');
  if (answer.text !== undefined) answer.text = bytes.toString('utf8').slice(0, 500);
  if (answer.headers?.['content-length'] !== undefined) answer.headers['content-length'] = String(bytes.length);
  return answer;
}

// ---------------------------------------------------------------- what differs in every answer

/** The two servers' names for themselves, as `getOpenSubsonicExtensions` starts: { a, b }, each { type, serverVersion }. */
export function checkIdentities({ a, b }) {
  if (a.type !== 'navidrome') throw new Error(`the server compared with is no Navidrome: ${a.type}`);
  if (b.type !== 'sonus') throw new Error(`without Navidrome the server says its type is ${JSON.stringify(b.type)}, not "sonus"`);
  if (!/^\d+\.\d+\.\d+/.test(b.serverVersion ?? '') || b.serverVersion === a.serverVersion) throw new Error(`without Navidrome the server's version is its own, not ${JSON.stringify(b.serverVersion)}`);
}

/** Applied to every answer of Navidrome's (with the two names, the request and this server's answer); true where it changed something. */
export const EVERYWHERE = {
  envelope: {
    why: 'the server says what it is: type "sonus" and its own version (3.5). No client goes by the name',
    apply(answer, { a, b }) {
      const r = answer.json?.['subsonic-response'];
      if (r?.type === a.type) { r.type = b.type; r.serverVersion = b.serverVersion; return true; }
      if (!answer.body || !/^application\/(xml|javascript)/.test(answer.headers?.['content-type'] ?? '')) return false;
      const text = answer.body.toString('utf8');
      const at = ({ type, serverVersion }) => [`type="${type}" serverVersion="${serverVersion}"`, `"type":${JSON.stringify(type)},"serverVersion":${JSON.stringify(serverVersion)}`];
      const now = at(a).reduce((t, theirs, i) => t.replace(theirs, () => at(b)[i]), text);
      if (now === text) return false;
      withBody(answer, now);
      return true;
    },
  },
  artistImageUrl: {
    why: "an artist has no link to a picture under /share/img, which went with the share pages (4); no Sonus client opens it",
    apply(answer) {
      let found = false;
      const walk = v => {
        if (!v || typeof v !== 'object') return;
        if (typeof v.artistImageUrl === 'string') { delete v.artistImageUrl; found = true; }
        Object.values(v).forEach(walk);
      };
      walk(answer.json);
      return found;
    },
  },
  'a failed transcode': {
    why: "where ffmpeg gives neither server anything (there is none, or it refuses), Navidrome's error names the file and this server's does not",
    apply(answer, names, r, b) {
      const [theirs, ours] = [answer, b].map(x => x?.json?.['subsonic-response']?.error);
      if (r?.method !== 'stream' || theirs?.code !== 0 || ours?.code !== 0 || !/^the song could not be transcoded/.test(ours.message)) return false;
      theirs.message = ours.message;
      return true;
    },
  },
};

// ---------------------------------------------------------------- what differs in the answers to some requests

const without = (...names) => r => ({ ...r, params: Object.fromEntries(Object.entries(r.params ?? {}).filter(([k]) => !names.includes(k))) });
/** A path that has gone: 404, whatever Navidrome says there. */
const gone = json => (r, b) => [
  ...(b.status === 404 ? [] : [`HTTP ${b.status}, not 404`]),
  ...(!json || JSON.stringify(b.json) === JSON.stringify(json) ? [] : [`the answer is ${JSON.stringify(b.json ?? b.text)}, not ${JSON.stringify(json)}`]),
];

/** The extensions and their versions without Navidrome (3.5; `sonusRenditions` too while the playback library is on). */
export const EXTENSIONS = {
  formPost: [1], songLyrics: [1], transcodeOffset: [1], playbackReport: [1], apiKeyAuthentication: [1], sonusDeviceLogin: [1], sonusConnect: [2],
  sonusAdmin: [1], sonusSmartPlaylists: [1],
};

export const KNOWN_DIFFERENCES = {
  extensions: {
    why: 'the list is this server\'s own (3.5): without what only Navidrome did (indexBasedQueue, transcoding, topSongsByArtistId, songLyrics 2, sonusConnect 1)',
    unordered: ['subsonic-response.openSubsonicExtensions'],
    apply(a) {
      a.json['subsonic-response'].openSubsonicExtensions = Object.entries(EXTENSIONS).map(([name, versions]) => ({ name, versions }));
    },
  },
  'method not supported': {
    why: 'only third-party apps ask for it (3.5, 4): a Subsonic error that says so, in the format asked for',
    check: (r, b) => refusal(r, b, { code: 0, says: /is not supported by this server/ }),
  },
  'Sonus Connect version 1': {
    why: "every client speaks version 2 with a server that has it (4); refused before a WebSocket opens, and for good (410): an old client then tries again seldom",
    check: (r, b) => refusal(r, b, { code: 0, says: /version 1 is not supported by this server/, status: 410 }),
  },
  'JSON only': {
    why: 'answers are JSON only (4); the error that says so comes in the format asked for, so that an app can show it',
    check: (r, b) => refusal(r, b, { code: 0, says: /JSON only/ }),
  },
  'several ranges': {
    why: 'several ranges in one request get the whole file (3.5): no client asks for them, and HTTP lets a server ignore them',
    instead: r => ({ ...r, headers: Object.fromEntries(Object.entries(r.headers).filter(([k]) => k.toLowerCase() !== 'range')) }),
  },
  'one music folder': {
    why: 'there is one library (roadmap, decision 4), so `musicFolderId` is not read; Navidrome refuses one that is not there',
    instead: without('musicFolderId'),
  },
  'words for a bad escape': {
    why: "Navidrome's error for a query with a broken % escape prints the escape wrongly (%!z(MISSING)z for %zz); here it is as it was sent",
    apply(a) {
      const error = a.json?.['subsonic-response']?.error;
      if (error) error.message = error.message.replace(/%!(.)\(MISSING\)/g, '%$1');
    },
  },
  'enhanced lyrics': {
    why: 'songLyrics 2 (word by word) is not spoken (3.5): asked for, the lines come as without it',
    instead: without('enhanced'),
  },
  'the old interface': {
    why: "Navidrome's interface and its API went with it (3.6: SONUS_RETIRE_LEGACY_UI is implied)",
    check: gone({ error: 'Legacy API retired', code: 'not_found' }),
  },
  'the share pages': {
    why: 'sharing went with Navidrome (4)',
    check: gone({ error: 'Sharing retired', code: 'not_found' }),
  },
  'ping by HEAD': {
    why: 'what watches whether a server is up often asks by HEAD; Navidrome answers only GET there (405)',
    check: (r, b) => (b.status === 200 && b.headers['content-type'] === 'text/plain' && b.headers['content-length'] === '1' ? [] : [`HTTP ${b.status}, ${JSON.stringify(b.headers)}`]),
  },
  'line ends': {
    why: "the Navidrome these tests run was built on Windows, and holds the file with that system's line ends; the image's does not",
    apply(a) { withBody(a, a.body.toString('utf8').replaceAll('\r\n', '\n')); },
  },
  'no such path': {
    why: 'an unknown path is 404 (3.5); Navidrome sent every one to its interface',
    check: gone(),
  },
};

/** The entry a request names (`"off"`), when the server runs without Navidrome. */
export function knownDifference(r) {
  if (r.off === undefined) return null;
  const entry = KNOWN_DIFFERENCES[r.off];
  if (!entry) throw new Error(`${r.name}: no known difference called ${JSON.stringify(r.off)} (tools/contract/lib/off.mjs)`);
  return { name: r.off, ...entry };
}
