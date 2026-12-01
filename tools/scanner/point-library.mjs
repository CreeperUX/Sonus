// A --prep module for verify-7b.mjs: points the source copy's library at the music folder being scanned (the frozen
// Go's `navidrome scan` scans the library path its database stores).
import { DatabaseSync } from 'node:sqlite';
import { resolve } from 'node:path';

export function prepare(sourceCopy, music) {
  const db = new DatabaseSync(sourceCopy);
  try { db.prepare('UPDATE library SET path = ? WHERE id = 1').run(resolve(music)); } finally { db.close(); }
}
