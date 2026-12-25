// Sonus Connect version 2, the demo server's rooms (docs/protocol/connect.md): one playback session per user, the devices
// connected to it, the grace period's timer. The session's logic is connect-session.mjs; how the messages travel is the
// caller's: WebSockets (connect2.mjs), or straight to a player in the same page (docs/experience/sample/server.js).
// So nothing here is Node's.
import { ConnectSession } from './connect-session.mjs';

/**
 * has(id): the library has that song; lookup(id) → what a device shows of it; played({ trackId, at }): a play the server
 * counted; graceMs: how long a device that was lost may come back; saved: what save() gave, by user; onChange(): something
 * is worth saving. Returns { join(user, ws), marked(user): a like or a play of theirs was written, test(url), save() }.
 * ws: a connection, { send(message), close(code, reason), destroy() }, which join gives its onMessage(message) and
 * onClose(); closeCode is the code the other end closed it with, if it did.
 */
export function createRooms({ has = () => true, lookup = () => null, played = () => {}, graceMs = 10_000, saved = {}, onChange = () => {} } = {}) {
  const users = new Map(); // user → { session, sockets: Map(deviceId → ws), timer, held: Map(deviceId → until), slow: Map(deviceId → ms) }

  function room(user) {
    let r = users.get(user);
    if (!r) {
      r = { session: new ConnectSession({ has, lookup, graceMs, saved: saved[user] ?? null }), sockets: new Map(), timer: null, held: new Map(), slow: new Map() };
      users.set(user, r);
    }
    return r;
  }

  /** Sends what the session said, and sets the grace period's timer. */
  function deliver(r, out, ws = null) {
    for (const o of out) {
      if (o.reply) ws?.send(o.reply);
      else if (o.play) { played(o.play); marked(r); }
      else if (o.close) { const s = r.sockets.get(o.close); if (s) { r.sockets.delete(o.close); s.dropped = true; s.close(o.code, o.reason); } }
      else r.sockets.get(o.to)?.send(o.msg);
    }
    clearTimeout(r.timer);
    const at = r.session.nextTimer();
    if (at != null) r.timer = setTimeout(() => deliver(r, r.session.tick()), Math.max(0, at - Date.now()) + 5);
    onChange();
  }

  /** Tells the devices that asked for it that a like, a rating or a play was written: once, half a second after the first. */
  function marked(who) {
    const r = typeof who === 'string' ? room(who) : who;
    r.marking ??= setTimeout(() => { r.marking = null; for (const s of r.sockets.values()) if (s.marks) s.send({ type: 'marks' }); }, 500);
  }

  /** A connection of that user's, signed in and open: its first message is the device's hello. */
  function join(user, ws) {
    const r = room(user);
    let id = null;
    ws.onMessage = msg => {
      if (id === null) { // the first message: hello
        if (msg?.type === 'hello' && (r.held.get(msg.deviceId) ?? 0) > Date.now()) { ws.destroy(); return; } // a test's network loss
        const { id: got, out } = r.session.hello(msg);
        if (!got) { deliver(r, out, ws); ws.close(1008, 'hello expected'); return; }
        id = got;
        const old = r.sockets.get(id);
        if (old) { old.dropped = true; old.close(4000, 'replaced by a newer connection'); }
        r.sockets.set(id, ws);
        ws.marks = Array.isArray(msg.can) && msg.can.includes('marks');
        for (const o of out) if (o.to === id && o.msg?.type === 'welcome') o.msg.can = [...o.msg.can, 'marks'];
        if (msg.explicitGoodbye === true) {
          for (const o of out) if (o.to === id && o.msg?.type === 'welcome') o.msg.explicitGoodbye = true;
        }
        deliver(r, out, ws);
        return;
      }
      if (msg?.type === 'goodbye') { ws.explicitGoodbye = true; ws.close(1000, 'goodbye'); return; }
      const take = () => deliver(r, r.session.message(id, msg), ws), slow = r.slow.get(id);
      if (slow) setTimeout(take, slow); else take();
    };
    ws.onClose = () => {
      if (id === null || ws.dropped || r.sockets.get(id) !== ws) return;
      r.sockets.delete(id);
      // 只供回环测试读取最后一条关闭帧，不保存到播放会话中。
      r.lastClose = { deviceId: id, code: ws.closeCode ?? null, explicit: ws.explicitGoodbye === true };
      // a goodbye (1000, 1001) is a device leaving; anything else is a network loss, with its grace period
      deliver(r, ws.explicitGoodbye || ws.closeCode === 1000 || ws.closeCode === 1001 ? r.session.leave(id) : r.session.drop(id));
    };
  }

  function test(url) {
    const r = room(url.searchParams.get('u') ?? 'demo');
    if (url.pathname === '/__test/connect2/last-close') return r.lastClose ?? {};
    if (url.pathname === '/__test/connect2/slow') {
      const ms = Number(url.searchParams.get('ms') ?? 0);
      r.slow.set(url.searchParams.get('device') ?? '', ms);
      return { slow: ms };
    }
    if (url.pathname === '/__test/connect2/drop') {
      const device = url.searchParams.get('device') ?? '';
      const hold = Number(url.searchParams.get('hold') ?? 0);
      if (hold > 0) r.held.set(device, Date.now() + hold);
      const s = r.sockets.get(device);
      s?.destroy();
      return { dropped: Boolean(s) };
    }
    return { session: r.session.session(), queue: r.session.queueView(), devices: r.session.deviceList(), serverTime: Date.now() };
  }

  return { join, marked, test, save: () => Object.fromEntries([...users].map(([user, r]) => [user, r.session.save()])) };
}
