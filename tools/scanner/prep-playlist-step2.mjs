// A --prep module for verify-7b.mjs, step 2 of craft-playlist-edges.mjs: in the source copy (Go's database after step 1)
// the playlist of case.m3u gets its sync turned off (Go leaves it as it is), and the one of road.m3u a name, comment
// and visibility of the user's own (Go keeps them and replaces only the tracks).
import { DatabaseSync } from 'node:sqlite';

export function prepare(sourceCopy) {
  const db = new DatabaseSync(sourceCopy);
  try {
    db.prepare("UPDATE playlist SET sync = 0 WHERE path LIKE '%case.m3u'").run();
    db.prepare("UPDATE playlist SET name = 'Mine', comment = 'my words', public = 1 WHERE path LIKE '%road.m3u'").run();
  } finally {
    db.close();
  }
}
