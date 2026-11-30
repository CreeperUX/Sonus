// The Sonus server's own routes, beside the Subsonic API (api/subsonic.js):
//
// - /auth (the Rust server's, server/src/auth; before it the fork's server/auth.go, sonus_twofactor.go and
//   sonus_device.go): the web sign-in with two-step verification, app passwords, admin 2FA controls, and the browser
//   sign-in for apps.
// - /sonus/v1 (server/src/admin, docs/sonus-admin.md, phase 6): bootstrap, self profile/password, and admin user
//   management (plus further management sections in subsequent steps). Tokens travel strictly in the
//   `X-ND-Authorization: Bearer <token>` header (never cookies or query parameters), and renewed tokens returned in the
//   `X-ND-Authorization` response header replace the in-memory session token automatically.
//
// The web session (a JWT from /auth/login) is kept in memory only: it opens the account and admin pages, never
// playback, and a reload asks for the password again. Playback and the library use the Subsonic sign-in kept by
// api/subsonic.js.

const sessions = new Map(); // server → { token, id, username, isAdmin }

/**
 * An error from `/auth` or `/sonus/v1`: `status` (HTTP), `code` (machine-readable error code on `/sonus/v1`),
 * `field` (optional offending field name), `twoFactor` ('code' | 'setup' | 'enrolment'), and when sign-in asks for
 * two-step verification set up first, `setupToken` and `enrolmentCodeRequired`.
 */
export class ServerError extends Error {
  constructor(message, { status = 0, code = null, field = null, twoFactor = null, setupToken = null, enrolmentCodeRequired = false } = {}) {
    super(message);
    this.status = status;
    this.code = code;
    this.field = field;
    this.twoFactor = twoFactor;
    this.setupToken = setupToken;
    this.enrolmentCodeRequired = enrolmentCodeRequired;
  }
}

const MESSAGES = {
  'Invalid username or password': '用户名或密码不正确。',
  'Verification code required': '请输入验证码。',
  'Invalid verification code': '验证码不正确，或已经用过。',
  'Too many wrong verification codes; try again later': '错误的验证码太多了：这个账号在最多一小时内不再接受验证码。',
  'Enrolment code required': '请输入绑定码。',
  'Invalid enrolment code': '绑定码不正确，或者已经过期、已经用过。请向管理员要一个新的。',
  'Too many wrong enrolment codes; try again later': '错误的绑定码太多了：请一小时后再试。',
  'Two-step verification must be set up': '这个服务器要求先设置两步验证。',
  'Two-step verification is required on this server': '这个服务器要求两步验证，不能关闭。',
  'Two-step verification is turned off on this server': '这个服务器没有开启两步验证。',
  'No sign-in waiting for this code: it may have expired': '没有等待这个代码的登录请求：可能已经过期。',
  'Not authenticated': '登录已过期，请重新输入密码。',
  'No such app password': '找不到这个应用专用密码。',
  'Your password is required for your own two-step verification': '给自己签绑定码或重置自己的两步验证，要输入你的账号密码。',
  'Wrong password': '密码不正确。',
  'Too many wrong passwords or codes; try again later': '错误的密码或验证码太多了：请最多一小时后再试。',
};

const CODE_MESSAGES = {
  unauthenticated: '登录已过期，请重新输入密码。',
  session_revoked: '登录会话已失效，请重新输入密码。',
  forbidden: '需要管理员权限才能执行这项操作。',
  user_editing_disabled: '服务器未允许普通用户自行修改资料或密码。',
  invalid_password: '当前密码不正确。',
  username_taken: '这个用户名已经被占用了。',
  cannot_delete_self: '不能删除当前正在使用的账号。',
  cannot_demote_self: '不能取消自己的管理员权限。',
  last_admin: '至少要保留一位管理员，不能删除或降权最后一位管理员。',
  not_found: '找不到这项内容。',
  payload_too_large: '请求内容过大。',
  rate_limited: '请求太频繁，请稍后再试。',
  validation_failed: '输入的内容不符合要求，请检查后再试。',
  invalid_request: '请求参数无效。',
  two_factor_setup_required: '这个服务器要求两步验证，你的账号还没有设置。请先设置再做这项操作：在用户列表里自己那一行的「两步验证」中给自己签一个绑定码（要输入账号密码），再到「账号」页用它设置。拿到绑定码之前不要退出登录：重新登录也要用到它。',
};

function normalizeBase(server) {
  return String(server ?? '').replace(/\/+$/, '');
}

function errorMessage(res, data) {
  const code = typeof data?.code === 'string' ? data.code : null;
  const text = data?.error ?? '';
  if (code && CODE_MESSAGES[code]) return CODE_MESSAGES[code];
  if (MESSAGES[text]) return MESSAGES[text];
  if (text) return text;
  if (res.status === 404) return '这个服务器没有这项功能。';
  if (res.status === 429) return '尝试次数太多，请稍后再试。';
  return `服务器返回了 ${res.status}。`;
}

/**
 * The `/auth` routes of one server.
 * @param {string} server  The server's address (with its base path), no trailing slash.
 */
export function createAuthApi(server) {
  const base = normalizeBase(server);
  async function call(method, path, body, { token } = {}) {
    const bearer = token ?? sessions.get(base)?.token;
    let res;
    try {
      res = await fetch(`${base}/auth${path}`, {
        method,
        headers: {
          'Content-Type': 'application/json',
          ...(bearer ? { 'X-ND-Authorization': `Bearer ${bearer}` } : {}),
        },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
    } catch {
      throw new ServerError(`连不上 ${base}。检查地址和网络。`);
    }
    let data = null;
    try { data = await res.json(); } catch { /* 204, or not JSON */ }
    if (!res.ok) {
      // only the session this request was sent with: a newer one (a renewal, a password change) stays
      if (res.status === 401 && !data?.twoFactor && bearer && token === undefined && sessions.get(base)?.token === bearer) sessions.delete(base);
      throw new ServerError(errorMessage(res, data), {
        status: res.status,
        code: data?.code ?? null,
        field: data?.field ?? null,
        twoFactor: data?.twoFactor ?? null,
        setupToken: data?.setupToken ?? null,
        enrolmentCodeRequired: data?.enrolmentCodeRequired === true,
      });
    }
    return data;
  }
  const keep = payload => {
    if (payload?.token) {
      // a payload without an id (none does now) keeps the id of the session it replaces, never another account's
      const held = sessions.get(base);
      const sameAccount = held && String(held.username ?? '').toLowerCase() === String(payload.username ?? '').toLowerCase();
      sessions.set(base, {
        token: payload.token,
        id: payload.id ?? (sameAccount ? held.id : ''),
        username: payload.username,
        isAdmin: !!payload.isAdmin,
      });
    }
    return payload;
  };
  return {
    server: base,
    /** The web session, or null: { token, id, username, isAdmin }. */
    get session() { return sessions.get(base) ?? null; },
    forget() { sessions.delete(base); },

    login: ({ username, password, otp, appPassword }) =>
      call('POST', '/login', { username, password, ...(otp ? { otp } : {}), ...(appPassword ? { appPassword } : {}) }, { token: '' }).then(keep),
    setupBegin: ({ token, code, enrolmentCode } = {}) =>
      call('POST', '/2fa/setup', { ...(token ? { token } : {}), ...(code ? { code } : {}), ...(enrolmentCode ? { enrolmentCode } : {}) }, token ? { token } : {}),
    setupConfirm: ({ token, code, enrolmentCode, appPassword }) =>
      call('POST', '/2fa/confirm', { ...(token ? { token } : {}), code, ...(enrolmentCode ? { enrolmentCode } : {}), ...(appPassword ? { appPassword } : {}) }, token ? { token } : {}).then(keep),
    status: () => call('GET', '/2fa'),
    newRecoveryCodes: code => call('POST', '/2fa/recovery-codes', { code }),
    disable: code => call('POST', '/2fa/disable', { code }),

    // admin-only two-step verification controls for another user (already served by Rust /auth)
    userTwoFactor: id => call('GET', `/2fa/users/${encodeURIComponent(id)}`),
    /** `password`: one's own enrolment code takes the account password as well. */
    issueEnrolmentCode: (id, code, password) =>
      call('POST', `/2fa/users/${encodeURIComponent(id)}/enrolment-code`, { ...(code ? { code } : {}), ...(password ? { password } : {}) }),
    /** `password`: resetting one's own takes the account password as well. */
    resetUserTwoFactor: (id, code, password) =>
      call('POST', `/2fa/users/${encodeURIComponent(id)}/reset`, { ...(code ? { code } : {}), ...(password ? { password } : {}) }),

    appPasswords: () => call('GET', '/app-passwords').then(list => list ?? []),
    createAppPassword: (name, code) => call('POST', '/app-passwords', { name, ...(code ? { code } : {}) }),
    deleteAppPassword: id => call('DELETE', `/app-passwords/${encodeURIComponent(id)}`),

    deviceStart: ({ client, device }) => call('POST', '/device/start', { client, device }, { token: '' }),
    devicePoll: deviceCode => call('POST', '/device/poll', { deviceCode }, { token: '' }),
    deviceRevoke: apiKey => call('POST', '/device/revoke', { apiKey }, { token: '' }),
    deviceInfo: code => call('GET', `/device/${encodeURIComponent(code)}`),
    deviceDecide: (code, allow, otp) => call('POST', `/device/${encodeURIComponent(code)}/${allow ? 'approve' : 'deny'}`, allow && otp ? { code: otp } : undefined),
  };
}

function queryString(params) {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(params ?? {})) {
    if (v !== undefined && v !== null && v !== '') q.set(k, String(v));
  }
  const text = q.toString();
  return text ? `?${text}` : '';
}

/**
 * Wraps calls that need the web session (the views' guard). A 401 that is not a two-step answer means the session ran
 * out: `start` asks for the password again. Unless it answered a token that a newer one of the same account has since
 * replaced (a renewal, a password change): the server answers 401 before it does anything, so the call is sent once
 * more with the session in hand.
 * @param api    Anything with the shared `session` (`createAuthApi` or `createAdminApi` of the server).
 * @param alive  Whether the view is still shown.
 */
export function sessionGuard(api, { alive, start }) {
  return fn => async (...args) => {
    const sentAs = api.session?.id, sentWith = api.session?.token;
    try {
      return await fn(...args);
    } catch (err) {
      if (err.status !== 401 || err.twoFactor || !alive()) throw err;
      const held = api.session;
      if (held && sentAs && held.id === sentAs && held.token !== sentWith) {
        try {
          return await fn(...args);
        } catch (again) {
          if (again.status !== 401 || again.twoFactor || !alive()) throw again;
        }
      }
      start();
      return undefined;
    }
  };
}

/** A session token's epoch (`ep`, 0 when absent) and issue time (`iat`, seconds); null when unreadable. */
function tokenClaims(token) {
  try {
    const part = String(token).split('.')[1].replace(/-/g, '+').replace(/_/g, '/');
    const c = JSON.parse(atob(part + '='.repeat((4 - (part.length % 4)) % 4)));
    const iat = Number(c.iat) || 0;
    return iat ? { ep: Number(c.ep) || 0, iat } : null;
  } catch {
    return null;
  }
}

/**
 * Whether a renewed session token replaces the one in hand. A slow answer to an earlier request can bring back an
 * older renewal: one from before a password change (an older epoch, which the server no longer takes), or one issued
 * earlier. The name in it does not matter: the server finds a session's user by its id (an admin who renamed themself
 * is still found by a token made before, and the next renewal carries the new name). A token that cannot be read is
 * taken.
 */
function replacesHeld(renewed, held) {
  const r = tokenClaims(renewed), h = tokenClaims(held);
  if (!r || !h) return true;
  if (r.ep !== h.ep) return r.ep > h.ep;
  return r.iat > h.iat;
}

/**
 * The `/sonus/v1` management routes of one server, sharing the in-memory web session with `createAuthApi`.
 * @param {string} server  The server's address (with its base path), no trailing slash.
 */
export function createAdminApi(server) {
  const base = normalizeBase(server);
  async function call(method, path, body, { auth = true, headers: extra = {} } = {}) {
    const bearer = auth ? sessions.get(base)?.token : '';
    const headers = { ...extra };
    if (body !== undefined) headers['Content-Type'] = 'application/json';
    if (bearer) headers['X-ND-Authorization'] = `Bearer ${bearer}`;
    let res;
    try {
      res = await fetch(`${base}/sonus/v1${path}`, {
        method,
        headers,
        body: body === undefined ? undefined : JSON.stringify(body),
      });
    } catch {
      throw new ServerError(`连不上 ${base}。检查地址和网络。`);
    }
    const renewed = res.headers?.get?.('X-ND-Authorization');
    if (renewed && sessions.has(base)) {
      const s = sessions.get(base);
      if (replacesHeld(renewed, s.token)) s.token = renewed;
    }
    let data = null;
    try { data = await res.json(); } catch { /* 204, or not JSON */ }
    if (!res.ok) {
      // only the session this request was sent with: a newer one (a renewal, a password change) stays
      if (res.status === 401 && auth && bearer && sessions.get(base)?.token === bearer) sessions.delete(base);
      throw new ServerError(errorMessage(res, data), {
        status: res.status,
        code: data?.code ?? null,
        field: data?.field ?? null,
        twoFactor: data?.twoFactor ?? null,
      });
    }
    return data;
  }

  return {
    server: base,
    get session() { return sessions.get(base) ?? null; },
    forget() { sessions.delete(base); },

    bootstrap: () => call('GET', '/bootstrap', undefined, { auth: false }),
    me: () => call('GET', '/me').then(me => {
      if (me && sessions.has(base)) {
        const s = sessions.get(base);
        s.id = me.id ?? s.id;
        s.username = me.userName ?? s.username;
        s.isAdmin = !!me.isAdmin;
      }
      return me;
    }),
    updateMe: ({ name, email }) => call('PATCH', '/me', {
      ...(name !== undefined ? { name } : {}),
      ...(email !== undefined ? { email } : {}),
    }),
    changePassword: ({ currentPassword, newPassword }) =>
      call('PUT', '/me/password', { currentPassword, newPassword }).then(res => {
        if (res?.token && sessions.has(base)) sessions.get(base).token = res.token;
        return res;
      }),

    users: ({ limit, offset, sort, order, q } = {}) => call('GET', `/users${queryString({ limit, offset, sort, order, q })}`),
    user: id => call('GET', `/users/${encodeURIComponent(id)}`),
    // `code`: the acting admin's own two-step verification code, which making an admin, issuing an enrolment code,
    // promoting, resetting someone's password and deleting take (docs/sonus-admin.md 3.2, decision 5)
    createUser: ({ userName, name, email, password, isAdmin = false, issueEnrolmentCode = false, code }) =>
      call('POST', '/users', {
        userName,
        ...(name !== undefined ? { name } : {}),
        ...(email !== undefined ? { email } : {}),
        password,
        isAdmin: !!isAdmin,
        issueEnrolmentCode: !!issueEnrolmentCode,
        ...(code ? { code } : {}),
      }),
    updateUser: (id, patch) => call('PATCH', `/users/${encodeURIComponent(id)}`, patch),
    resetPassword: (id, newPassword, code) => call('PUT', `/users/${encodeURIComponent(id)}/password`, { newPassword, ...(code ? { code } : {}) }),
    // the code goes in a header: a proxy may drop the body of a DELETE
    deleteUser: (id, code) => call('DELETE', `/users/${encodeURIComponent(id)}`, undefined, code ? { headers: { 'X-Sonus-OTP': code } } : {}),
  };
}
