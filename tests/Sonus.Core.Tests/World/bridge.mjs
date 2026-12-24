// The protocol's reference server (tools/demo-server/connect-session.mjs) for World.cs: a line of JSON in, one out.
// { op, now, id, msg } → { out: what the server sends, session, queue, position, timer: when it wants its next tick }
import { createInterface } from 'node:readline';
import { ConnectSession } from '../../../tools/demo-server/connect-session.mjs';

let now = 0, session, songs, can, seed;
const random = n => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return seed % n; };
// A server from before plays had numbers: it says neither `play` nor what it can do.
const said = msg => {
  const m = msg.session && can === 'nothing' ? { ...msg, session: { ...msg.session, play: undefined } } : msg;
  return m.type !== 'welcome' || can === null ? m : { ...m, can: can === 'nothing' ? undefined : can };
};
const does = {
  new: m => { ({ songs, can } = m.msg); seed = 7; session = new ConnectSession({ now: () => now, has: id => id in songs, lookup: id => songs[id] ?? null, random }); return []; },
  hello: m => session.hello(m.msg).out,
  message: m => session.message(m.id, m.msg),
  leave: m => session.leave(m.id),
  drop: m => session.drop(m.id),
  restart: () => { session = new ConnectSession({ now: () => now, has: id => id in songs, lookup: id => songs[id] ?? null, random, saved: JSON.parse(JSON.stringify(session.save())) }); return []; },
  tick: () => session.tick(),
  look: () => [],
};
for await (const line of createInterface({ input: process.stdin })) {
  const m = JSON.parse(line);
  now = m.now;
  const out = does[m.op](m).map(o => (o.msg ? { ...o, msg: said(o.msg) } : o));
  process.stdout.write(`${JSON.stringify({ out, session: session.session(), queue: session.queueView(), position: session.positionAt(), timer: session.nextTimer() })}\n`);
}
