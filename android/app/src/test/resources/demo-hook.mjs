// Loaded into the demo server before it starts (node --import), for the player tests (PlayerDesk.kt): a server that can go
// wrong, on a clock of its own.
//
// SONUS_TEST_SPEED: the server's clock runs so many times as fast, as the tests' own does: a song of four minutes is over
// in a few seconds. SONUS_TEST_OLD: the server says nothing of what it can do beyond the first version 2 of Connect, and
// gives its plays no numbers.
//
// GET /__test/break: from now on every stream's connection is cut before it answers, until the server is asked for a ping
// (a network that was away for a moment). /__test/hang: no request to the API gets an answer any more. /__test/dead: what
// the player's connection to the session carries goes nowhere from now on, either way, and nobody is told; /__test/mute: only
// what the server says on it; /__test/mute?next=1: that of the connection it makes next, but for the welcome. /__test/bad?on=1|0: no song's file is there. /__test/slow?m=stream&ms=100: that method answers so
// many (real) ms later. /__test/far?ms=100: what the player says to the session, and what it hears, takes so long each way.
// /__test/gap?ms=100: what the player says comes in so far apart.
// /__test/late?m=seek&ms=100: the answer to that command comes so much later than its turn is (0: as ever).
// /__test/thin?bytes=5000: what it hears comes in at so many bytes a (real) second.
// /__test/drift?ms=-500: the server's clock is so far from where it was (all in its own time), and nobody is told.
// /__test/refuse?m=star&on=1|0: that method is refused. /__test/said: what the devices said to the session.
import { Server } from 'node:http';

// (not Date.now for the real time: its whole milliseconds are many of the fast ones)
const real = () => performance.timeOrigin + performance.now(), start = real(), speed = Number(process.env.SONUS_TEST_SPEED) || 1;
let drift = 0;
Date.now = () => Math.round(start + (real() - start) * speed + drift);

const { CAN, ConnectSession } = await import(new URL('../../../../../tools/demo-server/connect-session.mjs', import.meta.url));
const said = [], message = ConnectSession.prototype.message, view = ConnectSession.prototype.session;
if (process.env.SONUS_TEST_OLD) {
  CAN.length = 0;
  ConnectSession.prototype.session = function () { const { play, ...s } = view.call(this); return s; };
}
ConnectSession.prototype.message = function (id, msg) {
  // (a cover the server had written another way, as the Rust server does: `loaded` changes the session)
  if (msg?.event === 'loaded' && msg.now) msg.now.coverArt = `al-x_${msg.now.coverArt}`;
  if (late[msg?.action] && msg.ref != null) lateRefs.set(msg.ref, late[msg.action]);
  const out = message.call(this, id, msg);
  said.push({ device: id, what: msg?.event ?? msg?.action ?? msg?.type, positionMs: msg?.positionMs ?? null, playing: this.playing });
  return out;
};

// What takes a while comes in its order all the same, also when it takes less from now on.
const ways = new WeakMap();
function later(line, way, act) { // answers whether it is put off
  const l = ways.get(line) ?? ways.set(line, {}).get(line), { waits, at } = l[way] ??= { waits: [], at: 0 }, apart = way === 'hears' ? gap : 0;
  if (!waits.length && !far && !apart) return false;
  l[way].at = Math.max(real() + far, at + apart);
  if (waits.push({ at: l[way].at, act }) === 1) next(waits);
  return true;
}
const next = waits => setTimeout(() => {
  while (waits.length && waits[0].at <= real()) { waits[0].act(); waits.shift(); }
  if (waits.length) next(waits);
}, Math.max(0, waits[0].at - real()));
// The messages in what came at once (whole ones, and masked: a client's).
function* messages(data) {
  for (let i = 0; i < data.length;) {
    const n = data[i + 1] & 127, from = i;
    i += n < 126 ? 6 + n : n === 126 ? 8 + data.readUInt16BE(i + 2) : 14 + Number(data.readBigUInt64BE(i + 2));
    yield data.subarray(from, i);
  }
}

let broken = false, hanging = false, bad = false, muteNext = false, far = 0, gap = 0, thin = 0;
const slow = {}, refused = {}, late = {}, lateRefs = new Map(), lines = [];
const emit = Server.prototype.emit;
const answer = (res, body) => { res.setHeader('content-type', 'application/json'); res.end(JSON.stringify(body)); return true; };
Server.prototype.emit = function (type, req, res) {
  if (type === 'upgrade' && decodeURIComponent(req.url).includes('(Test)')) {
    const line = { dead: false, mute: false, welcomes: muteNext, last: Promise.resolve() }, { emit: hear, write } = res;
    lines.push(line);
    muteNext = false;
    res.emit = function (event, ...rest) {
      if (event !== 'data') return hear.call(this, event, ...rest);
      if (!line.dead) for (const part of gap ? messages(rest[0]) : [rest[0]]) if (!later(this, 'hears', () => hear.call(this, event, part))) hear.call(this, event, part);
      return true;
    };
    res.write = function (...rest) {
      if (line.dead || line.mute) return true;
      const text = lateRefs.size ? String(rest[0]) : '', ref = text.includes('"type":"ack"') ? /"ref":"([^"]*)"/.exec(text)?.[1] : undefined;
      if (lateRefs.has(ref)) {
        setTimeout(() => res.write(...rest), lateRefs.get(ref));
        lateRefs.delete(ref);
        return true;
      }
      if (line.welcomes && String(rest[0]).includes('"type":"welcome"')) line.mute = true;
      if (thin) line.last = line.last.then(() => new Promise(done => setTimeout(done, rest[0].length * 1000 / thin))).then(() => write.apply(this, rest));
      else if (!later(this, 'says', () => write.apply(this, rest))) return write.apply(this, rest);
      return true;
    };
  }
  if (type !== 'request') return emit.apply(this, arguments);
  const { pathname, searchParams: q } = new URL(req.url, 'http://x'), on = q.get('on') === '1';
  switch (pathname) {
    case '/__test/break': broken = true; return answer(res, {});
    case '/__test/hang': hanging = true; return answer(res, {});
    case '/__test/dead': for (const l of lines) l.dead = true; return answer(res, {});
    case '/__test/mute': if (q.get('next')) muteNext = true; else for (const l of lines) l.mute = true; return answer(res, {});
    case '/__test/bad': bad = on; return answer(res, {});
    case '/__test/far': far = Number(q.get('ms')); return answer(res, {});
    case '/__test/gap': gap = Number(q.get('ms')); return answer(res, {});
    case '/__test/drift': drift = Number(q.get('ms')); return answer(res, {});
    case '/__test/thin': thin = Number(q.get('bytes')); return answer(res, {});
    case '/__test/slow': slow[q.get('m')] = Number(q.get('ms')); return answer(res, {});
    case '/__test/late': late[q.get('m')] = Number(q.get('ms')); return answer(res, {});
    case '/__test/refuse': refused[q.get('m')] = on; return answer(res, {});
    case '/__test/said': return answer(res, { said });
  }
  const method = pathname.replace(/^\/rest\//, '').replace(/\.view$/, '');
  if (hanging && pathname.startsWith('/rest/')) return true;
  if (method === 'ping') broken = false;
  if (method === 'stream' && broken) { req.socket.destroy(); return true; }
  if (method === 'stream' && bad) { res.statusCode = 404; res.end(); return true; }
  if (refused[method]) return answer(res, { 'subsonic-response': { status: 'failed', version: '1.16.1', error: { code: 0, message: '服务器拒绝了请求。' } } });
  if (slow[method]) { setTimeout(() => emit.call(this, type, req, res), slow[method]); return true; }
  return emit.apply(this, arguments);
};
