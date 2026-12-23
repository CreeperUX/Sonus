// Making, listing and removing users as an admin does it on the web, on either kind of server: Navidrome's own API
// (`/api/user`), which the Rust server passes on while Navidrome runs behind it, or, without Navidrome (`off`), the Rust
// server's management API (`/sonus/v1/users`). Both are signed with the session from /auth/login.
import { webJson, withCode } from './web.mjs';

/** A route that takes a session (an admin's) and says who is there: for tests of the session itself. */
export const usersPath = off => (off ? '/sonus/v1/users?limit=200' : '/api/user?_start=0&_end=200');

/** Every user, as { id, userName, … }. */
export async function listUsers(base, token, off) {
  const r = await webJson(base, usersPath(off), { token });
  if (r.status !== 200) throw new Error(`listing the users: HTTP ${r.status} ${JSON.stringify(r.json)}`);
  return off ? r.json.items : r.json;
}

/** Makes a user who is no admin; answers their id. */
export async function makeUser(base, token, { username, name = username, password }, off) {
  const body = { userName: username, name, password, isAdmin: false };
  const r = await webJson(base, off ? '/sonus/v1/users' : '/api/user', { method: 'POST', token, body });
  const id = off ? r.json?.user?.id : r.json?.id;
  if (r.status !== (off ? 201 : 200) || !id) throw new Error(`making the user ${username}: HTTP ${r.status} ${JSON.stringify(r.json)}`);
  return id;
}

/** Removes a user. The Rust server's API takes a verification code of the admin's (`admin`, the manifest's) for it. */
export async function removeUser(base, token, id, admin, off) {
  const remove = async code => {
    const r = await webJson(base, off ? `/sonus/v1/users/${id}` : `/api/user/${id}`, { method: 'DELETE', token, ...(code ? { body: { code } } : {}) });
    // (that API refuses a code with 403, where /auth says 401, which is what `withCode` tries again on)
    return r.status === 403 && r.json?.twoFactor === 'code' ? { ...r, status: 401 } : r;
  };
  const r = off ? await withCode(admin, remove) : await remove();
  if (r.status !== (off ? 204 : 200)) throw new Error(`removing a user: HTTP ${r.status} ${JSON.stringify(r.json)}`);
}
