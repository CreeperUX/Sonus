// A --prep module for verify-7b.mjs, the no-admin case of phase 4 (craft-playlist-edges.mjs): with PREP_ADMIN=none
// the source copy (the golden database) is pointed at the music folder and has no admin user, so Go defers the
// playlist import (PlaylistsImportPending = 1) and imports nothing; with PREP_ADMIN=back (the source being Go's
// database of that run) the admin is back, and the pending import takes every folder with playlists, changed or not.
import { DatabaseSync } from 'node:sqlite';
import { prepare as pointLibrary } from './point-library.mjs';

export function prepare(sourceCopy, music) {
  const mode = process.env.PREP_ADMIN;
  if (mode !== 'none' && mode !== 'back') throw new Error('set PREP_ADMIN to none or back');
  if (mode === 'none') pointLibrary(sourceCopy, music);
  const db = new DatabaseSync(sourceCopy);
  try {
    if (mode === 'none') db.prepare('UPDATE user SET is_admin = 0').run();
    else db.prepare("UPDATE user SET is_admin = 1 WHERE user_name = 'admin'").run();
  } finally {
    db.close();
  }
}
