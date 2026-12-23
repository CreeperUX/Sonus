// Loaded into the demo server before it starts (node --import), for the player tests (PlayerDesk.kt).
// SONUS_TEST_SPEED: the server's clock runs so many times as fast, as the tests' own does: a song of four minutes is over
// in a few seconds. SONUS_TEST_OLD: the server says nothing of what it can do beyond the first version 2 of Connect.
// GET /__test/break: from now on every stream's connection is cut before it answers, until the server is asked for a ping
// (a network that was away for a moment). GET /__test/hang: no request to the API gets an answer any more.
import { Server } from 'node:http';

const real = Date.now, start = real(), speed = Number(process.env.SONUS_TEST_SPEED) || 1;
Date.now = () => Math.round(start + (real() - start) * speed);
if (process.env.SONUS_TEST_OLD) (await import(new URL('../../../../../tools/demo-server/connect-session.mjs', import.meta.url))).CAN.length = 0;

let broken = false, hanging = false;
const emit = Server.prototype.emit;
Server.prototype.emit = function (type, req, res) {
  if (type === 'request') {
    if (req.url === '/__test/break') { broken = true; res.end('{}'); return true; }
    if (req.url === '/__test/hang') { hanging = true; res.end('{}'); return true; }
    if (hanging && req.url.startsWith('/rest/')) return true;
    if (req.url.startsWith('/rest/ping')) broken = false;
    if (broken && req.url.startsWith('/rest/stream')) { req.socket.destroy(); return true; }
  }
  return emit.apply(this, arguments);
};
