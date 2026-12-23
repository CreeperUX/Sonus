// Real Go parity and security tests for `/sonus/v1` user management (phase 6 step 1):
// every write performed through the Rust server's `/sonus/v1` is immediately read back through the frozen Go
// Navidrome's own `/api/user` and `/auth/login` to prove schema, password encryption, library grants, timestamps,
// and token_epoch revocation match Go identically; every admin route refuses non-admins and never reaches Go.
//
// Run after `node tools/fixtures/build.mjs`:
//   node --test tools/contract/admin-users.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { startGatewayOnGolden } from './diff.mjs';
import { besideNavidrome } from './lib/off.mjs';

async function login(base, username, password) {
  const res = await fetch(`${base}/auth/login`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ username, password }),
  });
  const body = await res.json().catch(() => null);
  return { status: res.status, body };
}

async function sonus(base, method, path, { token, body, headers = {} } = {}) {
  const h = { ...headers };
  if (token) h['X-ND-Authorization'] = `Bearer ${token}`;
  if (body !== undefined) h['Content-Type'] = 'application/json';
  const res = await fetch(`${base}/sonus/v1${path}`, {
    method,
    headers: h,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await res.text();
  let json = null;
  try { json = text ? JSON.parse(text) : null; } catch { /* non-JSON */ }
  return { status: res.status, headers: res.headers, json, text };
}

async function goApi(goBase, method, path, token) {
  const res = await fetch(`${goBase}/api${path}`, {
    method,
    headers: { 'X-ND-Authorization': `Bearer ${token}` },
  });
  const text = await res.text();
  let json = null;
  try { json = text ? JSON.parse(text) : null; } catch { /* non-JSON */ }
  return { status: res.status, json, text };
}

test('Rust /sonus/v1 user writes read back identically through Go /api and /auth/login, and non-admins are refused', { timeout: 600_000, skip: besideNavidrome('it reads every write back') }, async t => {
  const rust = await startGatewayOnGolden({ env: { ND_SONUS_TWOFACTOR: 'off', ND_LOGLEVEL: 'debug' } });
  t.after(() => rust.stop());
  const { admin, listener } = rust.manifest.users;

  const adminLogin = await login(rust.url, admin.username, admin.password);
  assert.equal(adminLogin.status, 200);
  const adminToken = adminLogin.body.token;

  const listenerLogin = await login(rust.url, listener.username, listener.password);
  assert.equal(listenerLogin.status, 200);
  const listenerToken = listenerLogin.body.token;

  // Go admin session (for reading back via Go's /api directly on the internal Navidrome)
  const goAdminLogin = await login(rust.navidrome, admin.username, admin.password);
  assert.equal(goAdminLogin.status, 200);
  const goAdminToken = goAdminLogin.body.token;

  // 1. Non-admin refused on every admin endpoint; Cookie / ?jwt= refused
  for (const [method, path, body] of [
    ['GET', '/users'],
    ['POST', '/users', { userName: 'nope', password: 'pw' }],
    ['GET', `/users/${listener.id}`],
    ['PATCH', `/users/${listener.id}`, { name: 'Nope' }],
    ['PUT', `/users/${listener.id}/password`, { newPassword: 'pw' }],
    ['DELETE', `/users/${listener.id}`],
  ]) {
    const r = await sonus(rust.url, method, path, { token: listenerToken, body });
    assert.equal(r.status, 403, `listener ${method} ${path} must be 403, got ${r.status}`);
    assert.equal(r.json?.code, 'forbidden');
  }
  assert.equal((await sonus(rust.url, 'GET', '/users', { headers: { Cookie: `jwt=${adminToken}` } })).status, 401, 'Cookie jwt ignored');
  assert.equal((await sonus(rust.url, 'GET', `/users?jwt=${encodeURIComponent(adminToken)}`)).status, 401, 'query jwt ignored');

  // 2. Create regular user via Rust /sonus/v1/users → verify Go /api/user/{id} & Go /auth/login
  const made = await sonus(rust.url, 'POST', '/users', {
    token: adminToken,
    body: { userName: 'phase6_user', name: 'Phase Six', email: 'p6@example.com', password: 'initial-password-1', isAdmin: false },
  });
  assert.equal(made.status, 201, JSON.stringify(made.json));
  assert.ok(made.headers.get('x-nd-authorization'), 'sliding session token returned');
  const userId = made.json.user.id;
  assert.equal(made.json.user.password, undefined, 'password never leaked');

  const goUser = await goApi(rust.navidrome, 'GET', `/user/${userId}`, goAdminToken);
  assert.equal(goUser.status, 200, goUser.text);
  assert.equal(goUser.json.id, userId);
  assert.equal(goUser.json.userName, 'phase6_user');
  assert.equal(goUser.json.name, 'Phase Six');
  assert.equal(goUser.json.email, 'p6@example.com');
  assert.equal(goUser.json.isAdmin, false);
  assert.equal(goUser.json.scrobbleFilter, '');
  assert.ok(Array.isArray(goUser.json.libraries) && goUser.json.libraries.length === 1, `libraries: ${JSON.stringify(goUser.json.libraries)}`);
  const originalCreatedAt = goUser.json.createdAt;
  assert.ok(originalCreatedAt, 'Go reads createdAt written by Rust');

  // Reversible password written by Rust opens Go's own /auth/login AND Rust's /auth/login
  const goDirectLogin = await login(rust.navidrome, 'phase6_user', 'initial-password-1');
  assert.equal(goDirectLogin.status, 200, `Go decrypts Rust-sealed password: ${JSON.stringify(goDirectLogin.body)}`);
  const rustUserLogin = await login(rust.url, 'phase6_user', 'initial-password-1');
  assert.equal(rustUserLogin.status, 200);
  const userToken1 = rustUserLogin.body.token;

  // 3. Patch user (rename, email, promote to admin) → verify Go /api/user/{id} matches and preserves createdAt
  const patched = await sonus(rust.url, 'PATCH', `/users/${userId}`, {
    token: adminToken,
    body: { userName: 'phase6_renamed', name: 'Phase Six Admin', email: 'p6a@example.com', isAdmin: true },
  });
  assert.equal(patched.status, 200, JSON.stringify(patched.json));
  const goAfterPatch = await goApi(rust.navidrome, 'GET', `/user/${userId}`, goAdminToken);
  assert.equal(goAfterPatch.status, 200);
  assert.equal(goAfterPatch.json.userName, 'phase6_renamed');
  assert.equal(goAfterPatch.json.name, 'Phase Six Admin');
  assert.equal(goAfterPatch.json.email, 'p6a@example.com');
  assert.equal(goAfterPatch.json.isAdmin, true);
  assert.equal(goAfterPatch.json.createdAt, originalCreatedAt, 'createdAt unchanged');

  // 4. Self password change (/sonus/v1/me/password) → old session revoked on BOTH Rust and Go, new token works on Go /api
  const userLogin2 = await login(rust.url, 'phase6_renamed', 'initial-password-1');
  assert.equal(userLogin2.status, 200);
  const userToken2 = userLogin2.body.token;
  const selfChange = await sonus(rust.url, 'PUT', '/me/password', {
    token: userToken2,
    body: { currentPassword: 'initial-password-1', newPassword: 'self-changed-pw-2' },
  });
  assert.equal(selfChange.status, 200, JSON.stringify(selfChange.json));
  const userToken3 = selfChange.json.token;
  assert.equal((await goApi(rust.navidrome, 'GET', `/user/${userId}`, userToken2)).status, 401, 'Go rejects revoked pre-change JWT');
  assert.equal((await goApi(rust.navidrome, 'GET', `/user/${userId}`, userToken3)).status, 200, 'Go accepts post-change renewed JWT');
  assert.equal((await login(rust.navidrome, 'phase6_renamed', 'self-changed-pw-2')).status, 200, 'Go decrypts self-changed password');

  // 5. Admin password reset (/sonus/v1/users/{id}/password) → revokes target session on BOTH Rust and Go
  const reset = await sonus(rust.url, 'PUT', `/users/${userId}/password`, {
    token: adminToken,
    body: { newPassword: 'admin-reset-pw-3' },
  });
  assert.equal(reset.status, 204);
  assert.equal((await sonus(rust.url, 'GET', '/me', { token: userToken3 })).status, 401);
  assert.equal((await goApi(rust.navidrome, 'GET', `/user/${userId}`, userToken3)).status, 401, 'Go rejects target JWT after Rust admin reset');
  assert.equal((await login(rust.navidrome, 'phase6_renamed', 'admin-reset-pw-3')).status, 200, 'Go decrypts admin-reset password');
  assert.equal((await sonus(rust.url, 'GET', '/users', { token: adminToken })).status, 200, 'admin own token still works');

  // 6. Delete user → Go /api/user/{id} returns 404
  const del = await sonus(rust.url, 'DELETE', `/users/${userId}`, { token: adminToken });
  assert.equal(del.status, 204);
  assert.equal((await goApi(rust.navidrome, 'GET', `/user/${userId}`, goAdminToken)).status, 404);
  assert.equal((await sonus(rust.url, 'GET', '/me', { token: userToken1 })).status, 401);

  // 7. Navidrome never received a single /sonus/v1 request (Navidrome log lines carry `level=`)
  const navidromeSonusLines = rust.log().split(/\r?\n/).filter(l => /\blevel=/.test(l) && l.includes('/sonus/v1'));
  assert.deepEqual(navidromeSonusLines, [], 'Navidrome debug log must contain zero /sonus/v1 requests');
});
