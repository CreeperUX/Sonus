// Unit tests for web/src/api/sonus.js (/sonus/v1 admin API client + admin /auth 2FA helpers).
import { test, beforeEach, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { createAdminApi, createAuthApi, ServerError } from '../src/api/sonus.js';

const SERVER = 'https://music.example.test/sub';
let realFetch;
let calls;
let nextResponder;

function mockResponse(status, body, headers = {}) {
  const map = new Map(Object.entries(headers).map(([k, v]) => [k.toLowerCase(), v]));
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: { get: k => map.get(String(k).toLowerCase()) ?? null },
    async json() {
      if (body === undefined) throw new SyntaxError('no body');
      return body;
    },
  };
}

beforeEach(() => {
  realFetch = globalThis.fetch;
  calls = [];
  nextResponder = () => mockResponse(200, {});
  globalThis.fetch = async (url, init) => {
    calls.push({ url, init });
    return nextResponder(url, init);
  };
});

afterEach(() => {
  globalThis.fetch = realFetch;
  createAuthApi(SERVER).forget();
});

test('createAdminApi shares the in-memory session, sends header-only Bearer JWT, and applies sliding renewal', async () => {
  const auth = createAuthApi(SERVER);
  const admin = createAdminApi(SERVER);

  // Login via /auth/login populates shared in-memory session
  nextResponder = () => mockResponse(200, { id: 'u-root', username: 'root', isAdmin: true, token: 'jwt-v1' });
  await auth.login({ username: 'root', password: 'pw' });
  assert.deepEqual(admin.session, { token: 'jwt-v1', id: 'u-root', username: 'root', isAdmin: true });

  // GET /sonus/v1/users passes query params, header-only Bearer token (never ?jwt= or cookies), and updates token on renewal
  nextResponder = () => mockResponse(200, { items: [], total: 0, limit: 25, offset: 0 }, { 'X-ND-Authorization': 'jwt-v2' });
  const list = await admin.users({ limit: 25, offset: 0, sort: 'userName', order: 'asc', q: '林' });
  assert.equal(list.total, 0);
  const req = calls.at(-1);
  assert.equal(req.url, `${SERVER}/sonus/v1/users?limit=25&offset=0&sort=userName&order=asc&q=%E6%9E%97`);
  assert.equal(req.init.method, 'GET');
  assert.equal(req.init.headers['X-ND-Authorization'], 'Bearer jwt-v1');
  assert.equal(req.init.credentials, undefined, 'never sends ambient cookies');
  assert.ok(!req.url.includes('jwt='), 'never puts JWT in URL');
  assert.equal(admin.session.token, 'jwt-v2', 'sliding renewal updated in-memory token');

  // Next request uses renewed jwt-v2
  nextResponder = () => mockResponse(200, { id: 'u-root', userName: 'root', isAdmin: false });
  await admin.me();
  assert.equal(calls.at(-1).init.headers['X-ND-Authorization'], 'Bearer jwt-v2');
  assert.equal(admin.session.isAdmin, false, 'me() syncs live isAdmin');
});

test('bootstrap sends no Authorization header; 401 clears session while 403 preserves it with mapped error code', async () => {
  const auth = createAuthApi(SERVER);
  const admin = createAdminApi(SERVER);

  nextResponder = () => mockResponse(200, { id: 'u1', username: 'alice', isAdmin: false, token: 'jwt-alice' });
  await auth.login({ username: 'alice', password: 'pw' });

  nextResponder = () => mockResponse(200, { firstTime: false, twoFactorMode: 'required' });
  const boot = await admin.bootstrap();
  assert.equal(boot.firstTime, false);
  assert.equal(calls.at(-1).init.headers['X-ND-Authorization'], undefined, 'bootstrap is public');

  // 403 forbidden keeps the session open and exposes structured error code
  nextResponder = () => mockResponse(403, { error: 'Admin privileges required', code: 'forbidden' });
  await assert.rejects(() => admin.users(), err => {
    assert.ok(err instanceof ServerError);
    assert.equal(err.status, 403);
    assert.equal(err.code, 'forbidden');
    assert.match(err.message, /管理员/);
    return true;
  });
  assert.equal(admin.session?.token, 'jwt-alice', '403 keeps session');

  // 403 invalid_password keeps the session open and surfaces field
  nextResponder = () => mockResponse(403, { error: 'Current password is incorrect', code: 'invalid_password', field: 'currentPassword' });
  await assert.rejects(() => admin.changePassword({ currentPassword: 'bad', newPassword: 'new' }), err => {
    assert.equal(err.code, 'invalid_password');
    assert.equal(err.field, 'currentPassword');
    return true;
  });
  assert.equal(admin.session?.token, 'jwt-alice');

  // 401 session_revoked clears the in-memory session
  nextResponder = () => mockResponse(401, { error: 'Session is no longer valid', code: 'session_revoked' });
  await assert.rejects(() => admin.me(), err => err.status === 401 && err.code === 'session_revoked');
  assert.equal(admin.session, null, '401 clears session');
});

test('user CRUD and admin 2FA methods hit expected endpoints and payloads', async () => {
  const auth = createAuthApi(SERVER);
  const admin = createAdminApi(SERVER);

  nextResponder = () => mockResponse(200, { id: 'u-root', username: 'root', isAdmin: true, token: 'jwt-root' });
  await auth.login({ username: 'root', password: 'pw' });

  nextResponder = () => mockResponse(201, { user: { id: 'u2', userName: 'bob' }, enrolmentCode: 'abcd-efgh-jkmn' });
  const created = await admin.createUser({ userName: 'bob', password: 'pw1', isAdmin: false, issueEnrolmentCode: true });
  assert.equal(created.enrolmentCode, 'abcd-efgh-jkmn');
  assert.equal(calls.at(-1).url, `${SERVER}/sonus/v1/users`);
  assert.equal(calls.at(-1).init.method, 'POST');
  assert.deepEqual(JSON.parse(calls.at(-1).init.body), { userName: 'bob', password: 'pw1', isAdmin: false, issueEnrolmentCode: true });

  nextResponder = () => mockResponse(200, { id: 'u2', userName: 'bobby', isAdmin: true });
  await admin.updateUser('u2', { userName: 'bobby', isAdmin: true });
  assert.equal(calls.at(-1).url, `${SERVER}/sonus/v1/users/u2`);
  assert.equal(calls.at(-1).init.method, 'PATCH');

  nextResponder = () => mockResponse(204, undefined);
  await admin.resetPassword('u2', 'pw2', '111111');
  assert.equal(calls.at(-1).url, `${SERVER}/sonus/v1/users/u2/password`);
  assert.equal(calls.at(-1).init.method, 'PUT');
  assert.deepEqual(JSON.parse(calls.at(-1).init.body), { newPassword: 'pw2', code: '111111' });

  nextResponder = () => mockResponse(201, { user: { id: 'u3', userName: 'boss' } });
  await admin.createUser({ userName: 'boss', password: 'pw', isAdmin: true, code: '222222' });
  assert.deepEqual(JSON.parse(calls.at(-1).init.body), { userName: 'boss', password: 'pw', isAdmin: true, issueEnrolmentCode: false, code: '222222' });

  nextResponder = () => mockResponse(200, { enabled: false, mode: 'required', recoveryCodesLeft: 0 });
  await auth.userTwoFactor('u2');
  assert.equal(calls.at(-1).url, `${SERVER}/auth/2fa/users/u2`);

  nextResponder = () => mockResponse(200, { enrolmentCode: 'aaaa-bbbb-cccc' });
  await auth.issueEnrolmentCode('u2', '654321');
  assert.equal(calls.at(-1).url, `${SERVER}/auth/2fa/users/u2/enrolment-code`);
  assert.deepEqual(JSON.parse(calls.at(-1).init.body), { code: '654321' }, 'the admin\'s own code goes along');

  nextResponder = () => mockResponse(200, { enrolmentCode: 'dddd-eeee-ffff' });
  await auth.resetUserTwoFactor('u2', '123456');
  assert.equal(calls.at(-1).url, `${SERVER}/auth/2fa/users/u2/reset`);
  assert.deepEqual(JSON.parse(calls.at(-1).init.body), { code: '123456' });

  nextResponder = () => mockResponse(204, undefined);
  await admin.deleteUser('u2', '333333');
  assert.equal(calls.at(-1).url, `${SERVER}/sonus/v1/users/u2`);
  assert.equal(calls.at(-1).init.method, 'DELETE');
  assert.equal(calls.at(-1).init.headers['X-Sonus-OTP'], '333333', 'a DELETE carries the code in a header');
  assert.equal(calls.at(-1).init.body, undefined);
});

test('a renewal older than the token in hand does not replace it', async () => {
  const auth = createAuthApi(SERVER);
  const admin = createAdminApi(SERVER);
  const jwt = (iat, ep = 0, sub = 'root') => `h.${Buffer.from(JSON.stringify(ep ? { sub, iat, ep } : { sub, iat })).toString('base64url')}.s`;
  const renewTo = async token => {
    nextResponder = () => mockResponse(200, { id: 'u-root' }, { 'X-ND-Authorization': token });
    await admin.me();
  };
  nextResponder = () => mockResponse(200, { id: 'u-root', username: 'root', isAdmin: true, token: jwt(100) });
  await auth.login({ username: 'root', password: 'pw' });
  await renewTo(jwt(200));
  assert.equal(admin.session.token, jwt(200), 'a newer renewal replaces it');
  await renewTo(jwt(150));
  assert.equal(admin.session.token, jwt(200), 'one issued earlier does not');
  await renewTo(jwt(300, 1));
  assert.equal(admin.session.token, jwt(300, 1), 'a password change: the next epoch');
  await renewTo(jwt(310, 0));
  assert.equal(admin.session.token, jwt(300, 1), 'a slow answer authenticated before the password change, signed after it, does not');
  await renewTo(jwt(301, 1, 'rooty'));
  assert.equal(admin.session.token, jwt(301, 1, 'rooty'), 'renaming oneself: the newer token, with the new name');
  await renewTo(jwt(301, 1, 'root'));
  assert.equal(admin.session.token, jwt(301, 1, 'rooty'), 'one from the same second does not (the server finds the user by id either way)');
});

test('a 401 to a request sent with an older token leaves the newer session alone', async () => {
  const auth = createAuthApi(SERVER);
  const admin = createAdminApi(SERVER);
  nextResponder = () => mockResponse(200, { id: 'u-root', username: 'root', isAdmin: true, token: 'jwt-old' });
  await auth.login({ username: 'root', password: 'pw' });
  // a request leaves with jwt-old; before its answer comes, a password change brings jwt-new
  let answer;
  nextResponder = () => new Promise(resolve => { answer = resolve; });
  const slow = admin.users().catch(err => err);
  await new Promise(resolve => setImmediate(resolve));
  admin.session.token = 'jwt-new';
  answer(mockResponse(401, { error: 'Session is no longer valid', code: 'session_revoked' }));
  assert.equal((await slow).status, 401);
  assert.equal(admin.session?.token, 'jwt-new', 'the session in hand stays');
  // a 401 to the token in hand ends it
  nextResponder = () => mockResponse(401, { error: 'Session is no longer valid', code: 'session_revoked' });
  await admin.users().catch(() => {});
  assert.equal(admin.session, null);
});

test('the views’ session guard sends a call refused with a replaced token once more, for the same account only', async () => {
  const { sessionGuard } = await import('../src/api/sonus.js');
  const api = { session: { id: 'u-root', token: 'old' } };
  const lost = { status: 401 };
  let starts = 0, tries = 0;
  const guard = sessionGuard(api, { alive: () => true, start: () => { starts++; } });
  // the token was replaced while the call was out: sent again, with the new one
  const replacedMeanwhile = guard(async () => { tries++; if (tries === 1) { api.session.token = 'new'; throw lost; } return 'done'; });
  assert.equal(await replacedMeanwhile(), 'done');
  assert.deepEqual([tries, starts], [2, 0]);
  // the token in hand was refused: ask for the password, nothing sent again
  tries = 0;
  assert.equal(await guard(async () => { tries++; throw lost; })(), undefined);
  assert.deepEqual([tries, starts], [1, 1]);
  // another account signed in meanwhile: not sent again as them
  tries = 0; api.session = { id: 'u-root', token: 'a' };
  assert.equal(await guard(async () => { tries++; api.session = { id: 'u-other', token: 'b' }; throw lost; })(), undefined);
  assert.deepEqual([tries, starts], [1, 2]);
  // a session without an id is never taken for the same account
  tries = 0; api.session = { id: '', token: 'c' };
  assert.equal(await guard(async () => { tries++; api.session = { id: '', token: 'd' }; throw lost; })(), undefined);
  assert.deepEqual([tries, starts], [1, 3]);
  // a two-step answer or another status is the caller's
  await assert.rejects(guard(async () => { throw { status: 401, twoFactor: 'code' }; })(), e => e.twoFactor === 'code');
  await assert.rejects(guard(async () => { throw { status: 403 }; })(), e => e.status === 403);
});
