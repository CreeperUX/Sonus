// The test vectors of Sonus Connect version 2 (docs/protocol/connect-vectors.json): sequences of messages, with the
// session, the queue, the devices and the direct replies expected after each step, made by running them through the
// reference session logic (connect-session.mjs). Any server implementing the protocol (the Rust server) replays the
// same file; the Windows app's tests replay its queue steps on src/Sonus.Core/PlayQueue.cs.
// Usage: node tools/demo-server/connect-vectors.mjs           writes the file
//        node tools/demo-server/connect-vectors.mjs --check   fails when the file is not what the module gives now
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { ConnectSession, sequenceRandom } from './connect-session.mjs';

export const VECTORS = resolve(dirname(fileURLToPath(import.meta.url)), '../../docs/protocol/connect-vectors.json');

const ABOUT = {
  what: 'Test vectors of Sonus Connect version 2 (connect.md): each case is a sequence of steps; after each step the server\'s session, queue, device list and direct replies must be exactly `expect`.',
  steps: {
    send: '{ at, from, send }: the message `send` arrives from device `from`\'s connection at server time `at` (ms). A `hello` opens that device\'s connection.',
    drop: '{ at, drop }: that device\'s connection goes away without a goodbye (a network loss: the grace period).',
    leave: '{ at, leave }: that device\'s connection is closed by the device with a goodbye (WebSocket close code 1000 or 1001): no grace period.',
    tick: '{ at, tick: true }: only time passes (the grace period may run out). Servers check the grace period at least this often.',
  },
  expect: {
    session: 'the session object (connect.md, Session), exactly',
    queue: 'the queue object (connect.md, Queue), exactly',
    devices: 'the ids of the devices listed in `devices` messages, in order (the connected ones, and the active one during its grace period)',
    replies: 'every message sent that is not a broadcast of `welcome`, `session`, `queue` or `devices`, in order: { to, msg } (ack, error, deviceCommand), { close, code } (a connection closed by the server), { play } (a play to write: the song, and when it began), { reply } (the answer to a refused hello)',
  },
  random: 'Where the server draws a random number (shuffling, the random order, a random first song) it takes the next number of the case\'s `random` list modulo n (0 once the list is used up). Shuffling is Fisher–Yates from the end: for i from n−1 down to 1, j = draw(i + 1), swap i and j.',
  library: 'The songs the server knows (has), with what it shows of them before the active device reports `loaded`, and the folder of their files. Ids not listed are not in the library.',
  server: 'A case with `server: true` needs what only the server does (telling the copies of a song apart, arranging albums and folders): the clients\' own queues, for servers without Connect, leave it out.',
  graceMs: 10000,
};

const LIBRARY = Object.fromEntries(Array.from({ length: 10 }, (_, i) => {
  const album = i < 4 ? 0 : i < 8 ? 1 : 2;
  return [`t${i}`, { title: `Song ${i}`, artist: ['Orbit', 'Nightline', 'Cedar'][album], album: ['Orbit', 'Night Train', 'Cedar'][album], albumId: `al${album}`, coverArt: `al${album}`, durationMs: 180_000 + i * 1_000, folder: i % 2 ? 'Odd' : 'Even' }];
}));
// a song whose duration the library does not know (0): the active device's `loaded` gives it
LIBRARY.u0 = { title: 'Untimed', artist: 'Cedar', album: 'Cedar', albumId: 'al2', coverArt: 'al2', durationMs: 0, folder: 'Even' };

const PC = 'pc-study-01', PHONE = 'phone-0001', REMOTE = 'remote-only-1';
const hello = (deviceId, name, extra = {}) => ({ type: 'hello', deviceId, name, kind: deviceId.startsWith('phone') ? 'phone' : 'desktop', canPlay: deviceId !== REMOTE, client: 'vectors', ...extra });
const cmd = (action, fields = {}, ref = action) => ({ type: 'command', ref, action, ...fields });
// a report about the current song, with the rev the device has seen (the current one)
const report = (event, fields = {}) => s => ({ type: 'report', ref: event, event, key: s.current?.key ?? null, positionMs: 0, rev: s.rev, ...fields });
// a report that says, too, how long the device has made sound in the current play, all in all
const heard = (event, ms, fields = {}) => s => ({ ...report(event, fields)(s), heard: { play: s.play.n, trackId: s.play.trackId, ms, run: 'a' } });
const all = Object.keys(LIBRARY).filter(id => id.startsWith('t'));
const album = { kind: 'album', id: 'al0', label: 'Orbit' };

/** The cases: steps as data, or functions of the live session (resolved when the file is made). */
const CASES = [
  { name: 'play an album on one device; a second device skips, goes back, seeks and pauses', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [10, PHONE, hello(PHONE, '手机')],
    [1000, PC, cmd('playContext', { context: album, ids: all.slice(0, 8), startId: 't2' })],
    [1200, PC, report('loaded', { durationMs: 182_500, now: { title: 'Song 2 (from the file)', artist: 'Orbit', album: 'Orbit', albumId: 'al0', coverArt: 'al0' } })],
    [1250, PC, report('playing', { positionMs: 0 })],
    [31_250, PC, report('position', { positionMs: 30_010 })],
    [32_000, PHONE, cmd('next')],
    [33_000, PHONE, cmd('previous')],
    [40_000, PHONE, cmd('previous')],
    [41_000, PHONE, cmd('seek', { positionMs: 90_000 })],
    [42_000, PHONE, cmd('pause')],
    [50_000, PHONE, cmd('toggle')],
  ] },
  { name: 'songs queued by hand play first, then the context goes on where it was', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [1000, PC, cmd('playContext', { context: album, ids: all, startId: 't0' })],
    [2000, PC, cmd('add', { ids: ['t5', 't6'], next: false })],
    [3000, PC, cmd('add', { ids: ['t9', 'not-in-library'], next: true })],
    [4000, PC, cmd('next')],
    [5000, PC, cmd('next')],
    [6000, PC, cmd('previous')],
    [7000, PC, cmd('next')],
    [8000, PC, cmd('next')],
  ] },
  { name: 'queue edits by entry key: move, remove (one key stale), jump, clear, and stale keys', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [1000, PC, cmd('playContext', { context: album, ids: all.slice(0, 8), startId: 't0' })],
    [2000, PC, cmd('add', { ids: ['t9'] })],
    // t1 dragged above the hand-queued t9, into the hand-queued part
    [3000, PC, s => { const k = s.queue.entries.map(e => e.key); return cmd('move', { order: [k[1], k[0], ...k.slice(2)], keys: [k[1]], manual: true }); }],
    [4000, PC, s => cmd('remove', { entries: [s.queue.entries.find(e => e.trackId === 't3').key, 'c1:t1'] })],
    [5000, PC, s => cmd('jump', { entry: s.queue.entries.find(e => e.trackId === 't5').key })],
    [6000, PC, cmd('jump', { entry: 'c2:t2' })],
    [7000, PC, s => { const k = s.queue.entries.map(e => e.key); return cmd('move', { order: k.slice(1), keys: [k[1]], manual: false }); }],
    [8000, PC, s => cmd('jump', { entry: s.queue.entries.find(e => e.manual).key })],
    [9000, PC, cmd('add', { ids: ['t8', 't9'] })],
    [10_000, PC, cmd('clear', { manual: false })],
    [11_000, PC, cmd('clear', { manual: true })],
    [12_000, PC, cmd('next')],
  ] },
  { name: 'playback orders: shuffle and back, repeat all wraps, repeat one, random', random: [7, 3, 1, 4, 1, 5, 9, 2, 6, 5, 3, 5, 8, 9, 7], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [1000, PC, cmd('playContext', { context: album, ids: all, startId: 't3' })],
    [2000, PC, cmd('mode', { mode: 'shuffleTracks' })],
    [3000, PC, cmd('next')],
    [4000, PC, cmd('mode', { mode: 'default' })],
    [5000, PC, cmd('mode', { mode: 'repeatAll' })],
    [6000, PC, s => (s.queue.entries.length ? cmd('jump', { entry: s.queue.entries.at(-1).key }) : cmd('seek', { positionMs: 0 }))], // to the last song
    [7000, PC, cmd('next')],
    [8000, PC, cmd('mode', { mode: 'repeatOne' })],
    [190_000, PC, report('ended')],
    [191_000, PC, cmd('next')],
    [192_000, PC, cmd('mode', { mode: 'random' })],
    [193_000, PC, cmd('next')],
    [380_000, PC, report('ended')],
    [381_000, PC, cmd('playContext', { context: { kind: 'playlist', id: 'pl1', label: 'Mix' }, ids: ['t9', 't1', 't5'], shuffle: true })],
    [382_000, PC, cmd('mode', { mode: 'sideways' })],
  ] },
  { name: 'a new order while a hand-queued song plays: the context goes on from where it was', random: [4, 2, 5, 1, 3, 1, 1, 6, 2, 0, 3, 2, 1], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [1000, PC, cmd('playContext', { context: album, ids: all.slice(0, 8), startId: 't3' })],
    [2000, PC, cmd('add', { ids: ['t9'] })],
    [3000, PC, cmd('next')],
    [4000, PC, cmd('mode', { mode: 'shuffleTracks' })],
    [5000, PC, cmd('mode', { mode: 'default' })],
    [6000, PC, cmd('next')],
    // a hand-queued song that the context holds, too: its place there is not where the context is
    [7000, PC, cmd('add', { ids: ['t6'] })],
    [8000, PC, cmd('next')],
    [9000, PC, cmd('mode', { mode: 'shuffleTracks' })],
    [10_000, PC, cmd('mode', { mode: 'repeatAll' })],
    [11_000, PC, cmd('previous')],
    [12_000, PC, cmd('mode', { mode: 'shuffleTracks' })],
    [13_000, PC, cmd('next')],
  ] },
  { name: 'songs dragged into a shuffled context are still there when the shuffling ends', random: [3, 1, 2, 1, 0, 2, 4, 1, 3, 0, 1, 2, 6, 3, 5, 0, 2, 1], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [1000, PC, cmd('playContext', { context: album, ids: all.slice(0, 6), startId: 't2', shuffle: true })],
    [2000, PC, cmd('add', { ids: ['t8', 't9', 't7'] })],
    // t8 and t9 dragged behind the first song to come
    [3000, PC, s => { const k = s.queue.entries.map(e => e.key); return cmd('move', { order: [k[2], k[3], k[0], k[1], ...k.slice(4)], keys: [k[0], k[1]], manual: false }); }],
    [4000, PC, cmd('mode', { mode: 'default' })],
    // t7 dragged before the last song, in the context's own order: there it is again after shuffling and back
    [5000, PC, s => { const k = s.queue.entries.map(e => e.key); return cmd('move', { order: [...k.slice(1, -1), k[0], k.at(-1)], keys: [k[0]], manual: false }); }],
    [6000, PC, cmd('mode', { mode: 'shuffleTracks' })],
    [7000, PC, cmd('mode', { mode: 'repeatAll' })],
    // t6 dragged to the front of the shuffled context, and played there: it stays behind the song it followed
    [8000, PC, cmd('mode', { mode: 'shuffleTracks' })],
    [9000, PC, cmd('add', { ids: ['t6'] })],
    [10_000, PC, cmd('next')],
    [11_000, PC, cmd('previous')],
    [12_000, PC, cmd('add', { ids: ['t6'] })],
    [13_000, PC, s => { const k = s.queue.entries.map(e => e.key); return cmd('move', { order: k, keys: [k[0]], manual: false }); }],
    [14_000, PC, cmd('next')],
    [15_000, PC, cmd('mode', { mode: 'default' })],
    [16_000, PC, cmd('next')],
    // a song of the list dragged elsewhere in it is part of its own order there, too
    [17_000, PC, s => { const k = s.queue.entries.map(e => e.key); return cmd('move', { order: [k.at(-1), ...k.slice(0, -1)], keys: [k.at(-1)], manual: false }); }],
    [18_000, PC, cmd('next')],
    [19_000, PC, cmd('mode', { mode: 'shuffleTracks' })],
    [20_000, PC, cmd('mode', { mode: 'default' })],
  ] },
  { name: 'stop after current: the song plays to its end, the session stops at its start', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [1000, PC, cmd('playContext', { context: album, ids: all.slice(0, 4), startId: 't1' })],
    [2000, PC, cmd('stopAfterCurrent', { on: true })],
    [183_000, PC, report('ended')],
    [190_000, PC, cmd('play')],
    [372_000, PC, report('ended')],
    [400_000, PC, cmd('jump', { entry: 'c3:t3' })],
    [584_000, PC, report('ended')],
  ] },
  { name: 'shuffling by album or folder: the sender arranges the context', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [1000, PC, cmd('mode', { mode: 'shuffleAlbums' })],
    [3000, PC, cmd('playContext', { context: album, ids: all, startId: 't5', order: ['t4', 't5', 't6', 't7', 't8', 't9', 't0', 't1', 't2', 't3'] })],
    [4000, PC, cmd('mode', { mode: 'default' })],
    [6000, PC, cmd('mode', { mode: 'shuffleFolders', order: ['t8', 't9', 't5', 't6', 't7', 't4', 't0', 't1', 't2', 't3'] })],
    [7000, PC, cmd('next')],
    [8000, PC, cmd('playContext', { context: album, ids: all, shuffle: true, order: ['t0', 't1', 't2', 't3', 't8', 't9', 't4', 't5', 't6', 't7'] })],
    // while a hand-queued song plays, the context is where it was in the new order, too
    [9000, PC, cmd('next')],
    [10_000, PC, cmd('add', { ids: ['t9'] })],
    [11_000, PC, cmd('next')],
    [12_000, PC, cmd('mode', { mode: 'shuffleAlbums', order: ['t0', 't1', 't2', 't3', 't4', 't5', 't6', 't7', 't8', 't9'] })],
    [13_000, PC, cmd('next')],
    // an order without the context's song: nothing of it has played
    [14_000, PC, cmd('mode', { mode: 'shuffleFolders', order: ['t8', 't9', 't4'] })],
    [15_000, PC, cmd('next')],
  ] },
  { name: 'the server arranges albums and folders, their songs as the list has them', server: true, random: [1, 0, 1, 3, 2, 5, 1, 4, 2, 6, 3, 1, 1, 0, 1, 1, 0, 1, 1], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [1000, PC, cmd('mode', { mode: 'shuffleAlbums' })],
    [2000, PC, cmd('playContext', { context: album, ids: all, startId: 't5' })],
    // no song to start with: a random album, from its first song
    [3000, PC, cmd('playContext', { context: album, ids: all })],
    [4000, PC, cmd('mode', { mode: 'shuffleTracks' })],
    [5000, PC, cmd('next')],
    // from songs shuffled to albums shuffled: within each album the list's order
    [6000, PC, cmd('mode', { mode: 'shuffleAlbums' })],
    [7000, PC, cmd('mode', { mode: 'shuffleFolders' })],
    // a song dragged in becomes part of the list, and of its album
    [8000, PC, cmd('add', { ids: ['u0'] })],
    [9000, PC, s => { const k = s.queue.entries.map(e => e.key); return cmd('move', { order: k, keys: [k[0]], manual: false }); }],
    [10_000, PC, cmd('mode', { mode: 'shuffleAlbums' })],
    [11_000, PC, cmd('mode', { mode: 'default' })],
  ] },
  { name: 'a song that the list holds twice is two songs', server: true, random: [2, 1, 3, 0, 1, 2, 0, 1, 1, 2, 0, 3, 1, 2], steps: [
    [0, PC, hello(PC, '书房电脑')],
    // the second t0; an index that is not the song's says nothing
    [1000, PC, cmd('playContext', { context: album, ids: ['t0', 't1', 't0', 't2', 't1', 't3'], startId: 't0', startIndex: 2 })],
    [2000, PC, cmd('playContext', { context: album, ids: ['t0', 't1', 't0', 't2', 't1', 't3'], startId: 't1', startIndex: 3 })],
    [3000, PC, cmd('playContext', { context: album, ids: ['not-in-library', 't0', 't1', 't0', 't2', 't1', 't3'], startId: 't0', startIndex: 3 })],
    [4000, PC, cmd('mode', { mode: 'shuffleTracks' })],
    [5000, PC, cmd('mode', { mode: 'default' })],
    // the context's t0, and another by hand: back is the context's
    [6000, PC, cmd('add', { ids: ['t0'] })],
    [7000, PC, cmd('next')],
    [8000, PC, cmd('previous')],
    [9000, PC, cmd('mode', { mode: 'shuffleTracks' })],
    // one copy dragged to the hand-queued songs and back again goes home
    [10_000, PC, s => { const e = s.queue.entries, k = e.map(x => x.key), one = e.find(x => x.trackId === 't1').key; return cmd('move', { order: [one, ...k.filter(x => x !== one)], keys: [one], manual: true }); }],
    [11_000, PC, s => { const k = s.queue.entries.map(x => x.key); return cmd('move', { order: [...k.slice(1), k[0]], keys: [k[0]], manual: false }); }],
    [12_000, PC, s => cmd('remove', { entries: [s.queue.entries.filter(x => x.trackId === 't1').at(-1).key] })],
    [13_000, PC, cmd('mode', { mode: 'default' })],
    // a place forgotten is nothing to tell the devices
    [13_100, PC, cmd('playContext', { context: album, ids: ['t4', 't5', 't6'], startId: 't4' })],
    [13_200, PC, cmd('mode', { mode: 'shuffleAlbums' })],
    [13_300, PC, s => { const k = s.queue.entries.map(x => x.key); return cmd('move', { order: k, keys: [k[0]], manual: true }); }],
    [13_400, PC, cmd('mode', { mode: 'default' })],
    [13_500, PC, cmd('mode', { mode: 'default' })],
    [13_600, PC, cmd('playContext', { context: album, ids: ['t0', 't1', 't0', 't2', 't3'], startId: 't0', startIndex: 2 })],
    // arranged by the sender, copies and all
    [14_000, PC, cmd('mode', { mode: 'shuffleAlbums', order: ['t3', 't0', 't2', 't1', 't0'] })],
    [15_000, PC, cmd('mode', { mode: 'default' })],
  ] },
  { name: 'songs dragged into an empty context that is to be shuffled', server: true, random: [1, 0, 2, 1], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [1000, PC, cmd('mode', { mode: 'shuffleTracks' })],
    [2000, PC, cmd('add', { ids: ['t1', 't2', 't3'] })],
    [3000, PC, s => { const k = s.queue.entries.map(e => e.key); return cmd('move', { order: k, keys: k, manual: false }); }],
    [4000, PC, cmd('next')],
    [5000, PC, cmd('mode', { mode: 'shuffleAlbums' })],
    [6000, PC, cmd('mode', { mode: 'default' })],
    [7000, PC, cmd('next')],
  ] },
  { name: 'a transfer moves playback; the device it leaves is a remote; play here', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [10, PHONE, hello(PHONE, '手机')],
    [20, REMOTE, hello(REMOTE, '遥控器')],
    [1000, PC, cmd('playContext', { context: album, ids: all.slice(0, 4), startId: 't0' })],
    [5000, PHONE, cmd('transfer', { to: PHONE })],
    [5100, PC, report('paused', { positionMs: 4000 })],
    [5300, PHONE, report('loaded', { durationMs: 180_000 })],
    [5400, PHONE, report('playing', { positionMs: 4000 })],
    [6000, REMOTE, cmd('transfer', { to: REMOTE })],
    [6100, REMOTE, cmd('transfer', { to: 'nobody-here' })],
    [9000, PHONE, cmd('transfer', { to: PC, play: false })],
    [9500, REMOTE, cmd('play')],
  ] },
  { name: 'plays: a song counts once when half of it was really heard, by whichever device', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [10, PHONE, hello(PHONE, '手机')],
    [1000, PC, cmd('playContext', { context: album, ids: ['t0', 't1', 'u0'], startId: 't0' })],
    [1200, PC, report('playing', { positionMs: 0 })],
    [31_200, PC, heard('position', 30_000, { positionMs: 30_000 })],
    [31_250, PC, heard('position', 30_000, { positionMs: 30_050 })], // said again: heard once
    // jumped over: not heard
    [31_300, PHONE, cmd('seek', { positionMs: 150_000 })],
    [31_400, PC, heard('position', 30_200, { positionMs: 30_200, rev: 0 })], // late: refused, but heard
    [32_000, PC, report('position', { positionMs: 150_500 })],
    [40_000, PHONE, cmd('seek', { positionMs: 0 })],
    // handed on: each device says what it heard, the one it left, too
    [70_000, PHONE, cmd('transfer', { to: PHONE })],
    [70_100, PC, s => ({ type: 'report', ref: 'heard', event: 'heard', heard: { play: s.play.n, trackId: 't0', ms: 68_200, run: 'a' } })],
    [90_000, PHONE, heard('position', 20_000, { positionMs: 50_000 })],
    [92_000, PHONE, heard('position', 21_800, { positionMs: 51_800 })], // 90 s: half of t0
    [180_000, PHONE, heard('position', 110_000, { positionMs: 140_000 })],
    // left before half was said, by a remote; the rest is said about a play that is over
    [200_000, PHONE, cmd('next')],
    [280_000, PHONE, heard('position', 80_000, { positionMs: 80_000 })],
    [291_000, PC, cmd('next')],
    [291_100, PHONE, s => ({ type: 'report', ref: 'heard', event: 'heard', heard: { play: s.play.n - 1, trackId: 't1', ms: 91_000, run: 'a' } })],
    // nobody knows how long it is, until it ends; the client started anew meanwhile: its time counts from there
    [292_000, PHONE, report('playing', { positionMs: 0 })],
    [312_000, PHONE, heard('position', 20_000, { positionMs: 20_000 })],
    [332_000, PHONE, s => ({ ...heard('position', 15_000, { positionMs: 40_000 })(s), heard: { play: s.play.n, trackId: 'u0', ms: 15_000, run: 'b' } })],
    [352_000, PHONE, heard('ended', 20_000, { positionMs: 60_000 })],
    // the end of the list; played again it is another play; its length comes after enough of it
    [360_000, PHONE, cmd('play')],
    [400_000, PHONE, heard('position', 40_000, { positionMs: 40_000 })],
    [401_000, PHONE, report('loaded', { durationMs: 60_000 })],
    [420_000, PHONE, heard('ended', 60_000, { positionMs: 60_000 })],
    [430_000, PHONE, cmd('mode', { mode: 'repeatOne' })],
    // the same entry again is another play
    [432_000, PC, cmd('playContext', { context: album, ids: ['t0'] })],
    [540_000, PHONE, heard('ended', 95_000, { positionMs: 180_000 })],
    [640_000, PHONE, heard('position', 95_000, { positionMs: 95_000 })],
    // a play nobody remembers, one of another song, and nonsense
    [641_000, PHONE, { type: 'report', ref: 'heard', event: 'heard', heard: { play: 1, trackId: 't0', ms: 200_000 } }],
    [641_500, PHONE, s => ({ type: 'report', ref: 'heard', event: 'heard', heard: { play: s.play.n, trackId: 't1', ms: 200_000 } })],
    [642_000, PHONE, { type: 'report', ref: 'heard', event: 'heard', heard: { play: 'x', ms: -5 } }],
  ] },
  { name: 'reports: only the active device, only about the current song, not from before a command; failed songs are skipped', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [10, PHONE, hello(PHONE, '手机')],
    [1000, PC, cmd('playContext', { context: album, ids: all.slice(0, 8), startId: 't0' })],
    [1500, PHONE, report('position', { positionMs: 500 })],
    [2000, PC, report('playing', { positionMs: 0 })],
    [3000, PHONE, cmd('seek', { positionMs: 120_000 })],
    [3010, PC, s => ({ type: 'report', ref: 'late', event: 'position', key: s.current.key, positionMs: 2010, rev: s.rev - 1 })],
    [3300, PC, report('position', { positionMs: 120_250 })],
    [3400, PC, { type: 'report', ref: 'old-song', event: 'ended', key: 'c7:t7', positionMs: 0, rev: 0 }],
    [62_000, PC, report('ended')],
    [63_000, PC, report('failed')],
    [64_000, PC, report('failed')],
    [65_000, PC, report('failed')],
    [66_000, PC, report('failed')],
    [67_000, PC, report('playing', { positionMs: 0 })],
    [68_000, PC, report('failed')],
    [69_000, PC, report('sideways')],
  ] },
  { name: 'the library\'s duration stands: a loaded with another (out of date) changes nothing; reported positions are not held to it; a song without one takes the device\'s', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [10, PHONE, hello(PHONE, '手机')],
    [1000, PC, cmd('playContext', { context: album, ids: all.slice(0, 4), startId: 't0' })],
    // the previous song's length, from an engine that has not caught up after a gapless change: ignored
    [1200, PC, report('loaded', { durationMs: 120_000 })],
    [1250, PC, report('playing', { positionMs: 0 })],
    [151_250, PC, report('position', { positionMs: 150_000 })],
    // a remote's seek stays within the song as the library has it
    [152_000, PHONE, cmd('seek', { positionMs: 200_000 })],
    [152_100, PC, report('position', { positionMs: 180_000 })],
    // the file is longer than the library says (a VBR MP3): the device's position is taken as it is
    [153_600, PC, report('position', { positionMs: 181_500 })],
    // lost: the session stops where it was, held at the furthest the device said, not at the library's end
    [160_000, PC, { drop: PC }],
    [170_000, PHONE, { tick: true }],
    [171_000, PHONE, cmd('playContext', { context: { kind: 'album', id: 'al2', label: 'Cedar' }, ids: ['u0'] })],
    [171_200, PHONE, report('loaded', { durationMs: 95_000 })],
    [171_300, PHONE, report('loaded', { durationMs: 1_000 })],
    [171_400, PHONE, report('playing', { positionMs: 0 })],
  ] },
  { name: 'five failed songs in a row stop the session', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [1000, PC, cmd('playContext', { context: album, ids: all, startId: 't0' })],
    [2000, PC, report('failed')],
    [3000, PC, report('failed')],
    [4000, PC, report('failed')],
    [5000, PC, report('failed')],
    [6000, PC, report('failed')],
  ] },
  { name: 'the grace period: back in time; run out; resume after a short network loss; resume refused after a change', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [10, PHONE, hello(PHONE, '手机')],
    [1000, PC, cmd('playContext', { context: album, ids: all.slice(0, 8), startId: 't0' })],
    [4000, PC, { drop: PC }],
    [9000, PHONE, { tick: true }],
    [10_000, PC, hello(PC, '书房电脑')],
    [12_000, PC, report('position', { positionMs: 11_000 })],
    [20_000, PC, { drop: PC }],
    [30_000, PHONE, { tick: true }],
    // it kept playing through the network loss: the rev it last saw is the one before the grace period stopped the session
    [31_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 1, playing: true, positionMs: 30_000 } })],
    [32_000, PC, report('position', { positionMs: 31_000 })],
    [40_000, PC, { drop: PC }],
    [50_000, PHONE, { tick: true }],
    [50_500, PHONE, cmd('seek', { positionMs: 100 })],
    // the session changed meanwhile: it stops, and shows the session as it now is
    [52_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 2, playing: true, positionMs: 41_000 } })],
    [53_000, PC, report('position', { positionMs: 42_000 })],
  ] },
  { name: 'music goes on: a device that still plays the session\'s song is the active one again, whatever was queued meanwhile', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [10, PHONE, hello(PHONE, '手机')],
    [1000, PC, cmd('playContext', { context: album, ids: all.slice(0, 8), startId: 't2' })],
    [4000, PC, { drop: PC }],
    [14_000, PHONE, { tick: true }],
    [15_000, PHONE, cmd('add', { ids: ['t5'], next: false })],
    [16_000, PHONE, cmd('mode', { mode: 'repeatAll' })],
    [20_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 3, playing: true, positionMs: 19_000, key: s.current.key } })],
    [21_000, PC, report('position', { positionMs: 20_000 })],
    // paused on the device while it was away: its place is kept
    [22_000, PC, { drop: PC }],
    [32_000, PHONE, { tick: true }],
    [33_000, PHONE, cmd('add', { ids: ['t6'], next: false })],
    [90_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 2, playing: false, positionMs: 70_000, key: s.current.key } })],
    [91_000, PC, cmd('play')],
    // a place the phone chose meanwhile stands
    [92_000, PC, { drop: PC }],
    [102_000, PHONE, { tick: true }],
    [103_000, PHONE, cmd('seek', { positionMs: 150_000 })],
    [104_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 2, playing: true, positionMs: 83_000, key: s.current.key } })],
    // another song by now
    [105_000, PC, { drop: PC }],
    [115_000, PHONE, { tick: true }],
    [116_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 1, playing: true, positionMs: 1000, key: 'c9:t9' } })],
    [117_000, PC, cmd('play')],
    // the phone played it meanwhile, and left
    [120_000, PC, { drop: PC }],
    [130_000, PHONE, { tick: true }],
    [131_000, PHONE, cmd('play')],
    [140_000, PHONE, { leave: PHONE }],
    [141_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 3, playing: true, positionMs: 60_000, key: s.current.key } })],
    // a place it chose itself, and it was gone before the answer came: it has played on from there since
    [142_000, PC, cmd('play')],
    [143_000, PC, cmd('seek', { positionMs: 30_000 })],
    [143_010, PC, { drop: PC }],
    [153_010, PHONE, { tick: true }],
    [160_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 2, playing: true, positionMs: 47_000, key: s.current.key } })],
  ] },
  { name: 'music that somebody stopped does not go on: paused before the loss was noticed, in the grace period or after it, unless the device knew; and the end of the songs', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [10, PHONE, hello(PHONE, '手机')],
    [1000, PC, cmd('playContext', { context: album, ids: all.slice(0, 2), startId: 't0' })],
    // paused while the connection was dead and nobody had noticed
    [4000, PHONE, cmd('pause')],
    [9000, PC, { drop: PC }],
    [19_000, PHONE, { tick: true }],
    [20_000, PHONE, cmd('add', { ids: ['t5'], next: false })],
    [21_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 3, playing: true, positionMs: 20_000, key: s.current.key } })],
    [22_000, PC, cmd('play')],
    // in the grace period; back in time, but gone again before it heard so
    [23_000, PC, { drop: PC }],
    [24_000, PHONE, cmd('pause')],
    [25_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 1, playing: true, positionMs: 5000, key: s.current.key } })],
    [25_010, PC, { drop: PC }],
    [35_010, PHONE, { tick: true }],
    [36_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 2, playing: true, positionMs: 16_000, key: s.current.key } })],
    [37_000, PC, cmd('play')],
    // just after it
    [38_000, PC, { drop: PC }],
    [48_000, PHONE, { tick: true }],
    [48_100, PHONE, cmd('pause')],
    [49_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 2, playing: true, positionMs: 15_000, key: s.current.key } })],
    // the device knew of the pause, and play was pressed on it since
    [50_000, PC, cmd('play')],
    [51_000, PHONE, cmd('pause')],
    [52_000, PC, { drop: PC }],
    [62_000, PHONE, { tick: true }],
    [63_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 1, playing: true, positionMs: 14_000, key: s.current.key } })],
    // the last song, ended by the phone; the device still plays it
    [64_000, PC, cmd('clear', { manual: true })],
    [65_000, PC, cmd('next')],
    [66_000, PC, { drop: PC }],
    [67_000, PHONE, cmd('next')],
    [76_000, PHONE, { tick: true }],
    [77_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 2, playing: true, positionMs: 11_000, key: s.current.key } })],
    // ended by itself, which the device heard; it still stands at the song's end: it is the active one, paused at the start
    [78_000, PC, cmd('play')],
    [79_000, PC, report('ended', { positionMs: 181_000 })],
    [80_000, PC, { drop: PC }],
    [90_000, PHONE, { tick: true }],
    [91_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 1, playing: false, positionMs: 181_000, key: s.current.key } })],
    [92_000, PC, { drop: PC }],
    [102_000, PHONE, { tick: true }],
    [103_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 1, playing: true, positionMs: 180_500, key: s.current.key } })],
    // played again there while it was away
    [104_000, PC, { drop: PC }],
    [114_000, PHONE, { tick: true }],
    [130_000, PC, s => hello(PC, '书房电脑', { resume: { rev: s.rev - 1, playing: true, positionMs: 20_000, key: s.current.key } })],
  ] },
  { name: 'a device that leaves with a goodbye has no grace period: the session stops at once, and another can play it', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [10, PHONE, hello(PHONE, '手机')],
    [1000, PC, cmd('playContext', { context: album, ids: all.slice(0, 4), startId: 't1' })],
    [6000, PHONE, { leave: PHONE }],
    [9000, PC, { leave: PC }],
    [9500, PHONE, hello(PHONE, '手机')],
    [10_000, PHONE, cmd('playContext', { context: album, ids: all.slice(0, 4), startId: 't2' })],
    [12_000, PHONE, { tick: true }],
  ] },
  { name: 'with no active device: a remote moves the session paused; one that cannot play cannot start it; the next to press play plays', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [10, PHONE, hello(PHONE, '手机')],
    [20, REMOTE, hello(REMOTE, '遥控器')],
    [1000, PC, cmd('playContext', { context: album, ids: all.slice(0, 4), startId: 't0' })],
    [61_000, PC, cmd('pause')],
    [62_000, PC, { drop: PC }],
    [72_000, PHONE, { tick: true }],
    [73_000, REMOTE, cmd('next')],
    [74_000, REMOTE, cmd('play')],
    [75_000, REMOTE, cmd('playContext', { context: album, ids: ['t2'] })],
    [76_000, PHONE, cmd('previous')],
    [77_000, PHONE, cmd('play')],
  ] },
  { name: 'volume: any device sets any device\'s volume, as a deviceCommand to it', random: [], steps: [
    [0, PC, hello(PC, '书房电脑')],
    [10, PHONE, hello(PHONE, '手机', { volume: 0.5, muted: false })],
    [1000, PHONE, cmd('volume', { device: PC, volume: 0.3 })],
    [1100, PC, { type: 'device', ref: 'v', volume: 0.3, muted: false }],
    [2000, PC, cmd('volume', { device: PHONE, muted: true })],
    [3000, PHONE, cmd('volume', { device: 'nobody-here', volume: 1 })],
    [4000, PHONE, cmd('volume', { device: PC })],
  ] },
  { name: 'an empty session, and requests that are refused', random: [], steps: [
    [0, PC, { type: 'hello', deviceId: 'bad id' }],
    [10, PC, hello(PC, '书房电脑')],
    [1000, PC, cmd('play')],
    [1100, PC, cmd('next')],
    [1200, PC, cmd('playContext', { ids: ['not-in-library'] })],
    [1300, PC, cmd('add', { ids: ['t4', 't5'] })],
    [1400, PC, cmd('play')],
    [1500, PC, cmd('pause', { rev: 0 })],
    [1600, PC, cmd('dance')],
    [1700, PC, { type: 'shout', ref: 'x' }],
    [1800, PC, cmd('playContext', { context: album, ids: all, startId: 't6', positionMs: 30_000 })],
  ] },
];

/** Replays a case's steps (concrete ones, as in the file); returns what each step gives. */
export function replay(c, library = LIBRARY, resolveStep = null) {
  let t = 0;
  const s = new ConnectSession({ now: () => t, random: sequenceRandom(c.random ?? []), has: id => id in library, lookup: id => library[id] ?? null, graceMs: ABOUT.graceMs });
  return c.steps.map((raw, i) => {
    const step = resolveStep ? resolveStep(raw, s, i) : raw;
    t = step.at;
    let out;
    if (step.drop) out = s.drop(step.drop);
    else if (step.leave) out = s.leave(step.leave);
    else if (step.tick) out = s.tick();
    else if (step.send?.type === 'hello') out = s.hello(step.send).out;
    else out = s.message(step.from, step.send);
    const replies = out.filter(o => o.close || o.reply || o.play || !['welcome', 'session', 'queue', 'devices'].includes(o.msg?.type))
      .map(o => (o.close ? { close: o.close, code: o.code } : o.play ? { play: o.play } : o.reply ? { reply: o.reply } : { to: o.to, msg: o.msg }));
    return { session: s.session(), queue: s.queueView(), devices: s.deviceList().map(d => d.id), replies };
  });
}

/** Makes the file's cases: each step resolved against the live session, with what it gives. */
function make() {
  return CASES.map(c => {
    const steps = [];
    const results = replay({ ...c, steps: c.steps }, LIBRARY, ([at, from, x], s) => {
      const v = typeof x === 'function' ? x(s) : x;
      const step = v.drop ? { at, drop: v.drop } : v.leave ? { at, leave: v.leave } : v.tick ? { at, tick: true } : { at, from, send: v };
      steps.push(step);
      return step;
    });
    return { name: c.name, ...(c.server ? { server: true } : {}), random: c.random, steps: steps.map((s, i) => ({ ...s, expect: results[i] })) };
  });
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const file = { about: ABOUT, library: LIBRARY, cases: make() };
  const text = JSON.stringify(file, null, 1) + '\n';
  if (process.argv.includes('--check')) {
    const now = readFileSync(VECTORS, 'utf8');
    if (now !== text) { console.error('docs/protocol/connect-vectors.json is not what connect-session.mjs gives: run node tools/demo-server/connect-vectors.mjs'); process.exit(1); }
    console.log(`connect-vectors.json: ${file.cases.length} cases, ${file.cases.reduce((n, c) => n + c.steps.length, 0)} steps, as the module gives`);
  } else {
    writeFileSync(VECTORS, text);
    console.log(`wrote ${VECTORS}: ${file.cases.length} cases, ${file.cases.reduce((n, c) => n + c.steps.length, 0)} steps`);
  }
}
