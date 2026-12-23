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
 * `field` (optional offending field name), `twoFactor` ('code' | 'setup' | 'enrolment' | 'password'), and when sign-in asks for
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
  internal_error: '服务器出错了，请稍后再试。',
  conflict: '这项内容刚被改过，刷新后再试。',
  code_required: '请输入验证码。',
  invalid_code: '验证码不正确，或已经用过。',
  too_many_codes: '错误的验证码太多了：这个账号在最多一小时内不再接受验证码。',
  scan_in_progress: '正在扫描，请等扫描结束后再试。',
  scan_refused: '服务器现在不扫描，免得把所有歌都当成丢失：音乐文件夹不在、是空的，或者里面找不到曲库的歌；也可能是服务器的时区改过。具体原因见服务器日志。',
  upstream_unavailable: '扫描控制暂时不可用（音乐服务器可能正在启动），请稍后再试。',
  unreadable_rules: '这个智能歌单的规则读不出来，不能修改。',
  too_many_streams: '打开的管理页面太多了，关掉几个再试。',
  two_factor_setup_required: '这个服务器要求两步验证，你的账号还没有设置，设置好之前不能做这项操作。管理员：在用户列表里自己那一行的「两步验证」中给自己签一个绑定码（要输入账号密码），再到「账号」页用它设置，拿到绑定码之前不要退出登录。其他用户：请管理员给你一个绑定码，重新登录时用它设置。',
  from_another_site: '为了安全，服务器只接受它自己网页发来的这项请求（「在浏览器中登录」、创建第一个管理员，以及由代理或自动登录认出的账号所做的操作）。请直接打开服务器的地址，或者改用密码登录。',
};

function normalizeBase(server) {
  return String(server ?? '').replace(/\/+$/, '');
}

/** What an error code says, in words (for a refusal the page sees coming, before asking). */
export const errorText = code => CODE_MESSAGES[code] ?? code;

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
  /** `held`: the session a request was sent with; its answer's session is kept only while that is still the one held. */
  const keepFor = held => payload => (held && sessions.get(base) !== held ? payload : keep(payload));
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
    setupBegin: ({ token, code, enrolmentCode, password } = {}) =>
      call('POST', '/2fa/setup', { ...(token ? { token } : {}), ...(code ? { code } : {}), ...(enrolmentCode ? { enrolmentCode } : {}), ...(password ? { password } : {}) }, token ? { token } : {}),
    setupConfirm: ({ token, code, enrolmentCode, appPassword }) => {
      // with a setup token it is a sign-in; without, it is the session in hand's
      const held = token ? undefined : sessions.get(base);
      return call('POST', '/2fa/confirm', { ...(token ? { token } : {}), code, ...(enrolmentCode ? { enrolmentCode } : {}), ...(appPassword ? { appPassword } : {}) }, token ? { token } : {}).then(keepFor(held));
    },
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

    /** The first account of a server that has none (`GET /sonus/v1/bootstrap` says `firstTime`): an admin, signed in. */
    createAdmin: ({ username, password }) => call('POST', '/createAdmin', { username, password }, { token: '' }).then(keep),

    deviceStart: ({ client, device }) => call('POST', '/device/start', { client, device }, { token: '' }),
    devicePoll: deviceCode => call('POST', '/device/poll', { deviceCode }, { token: '' }),
    deviceRevoke: apiKey => call('POST', '/device/revoke', { apiKey }, { token: '' }),
    deviceInfo: code => call('GET', `/device/${encodeURIComponent(code)}`),
    deviceDecide: (code, allow, otp) => call('POST', `/device/${encodeURIComponent(code)}/${allow ? 'approve' : 'deny'}`, allow && otp ? { code: otp } : undefined),
  };
}

/**
 * The approval page's address for a browser sign-in: the server's `verificationPath` carries the server's base path
 * already (`/music/#/device?code=…`), so it replaces the address's path instead of being added to it. Kept only when
 * it is http(s) on the server's own origin: anything else a server might answer (another site, `javascript:`, a
 * `//host` path) gives way to the web client's approval page there, `{server}/#/device?code=…`.
 */
export function approvalUrl(server, verificationPath, userCode) {
  const base = `${normalizeBase(server)}/`;
  const fallback = `${base}#/device?code=${encodeURIComponent(userCode ?? '')}`;
  if (typeof verificationPath !== 'string' || !verificationPath) return fallback;
  try {
    const url = new URL(verificationPath, base);
    return (url.protocol === 'http:' || url.protocol === 'https:') && url.origin === new URL(base).origin ? url.href : fallback;
  } catch {
    return fallback;
  }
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
    return iat ? { ep: Number(c.ep) || 0, iat, uid: typeof c.uid === 'string' ? c.uid : '' } : null;
  } catch {
    return null;
  }
}

/**
 * Whether a renewed session token replaces the one in hand. A slow answer to an earlier request can bring back an
 * older renewal: one from before a password change (an older epoch, which the server no longer takes), or one issued
 * earlier; or another account's, when the page was locked and someone else unlocked it meanwhile (`uid`: never taken).
 * The name in it does not matter: the server finds a session's user by its id (an admin who renamed themself is still
 * found by a token made before, and the next renewal carries the new name). A token that cannot be read is taken.
 */
function replacesHeld(renewed, held) {
  const r = tokenClaims(renewed), h = tokenClaims(held);
  if (!r || !h) return true;
  if (r.uid && h.uid && r.uid !== h.uid) return false;
  if (r.ep !== h.ep) return r.ep > h.ep;
  return r.iat > h.iat;
}

/**
 * Server-sent events (`text/event-stream`) read so far: the whole events in `text`, and what is left of an event not
 * yet ended. Comments (`: keepalive`) are skipped; `data` lines are joined with newlines, as the standard says, and a
 * `data` that is not JSON is passed on as text.
 * @returns {{ events: { event: string, data: any }[], rest: string }}
 */
export function parseEvents(text) {
  const events = [];
  const blocks = String(text).replace(/\r\n?/g, '\n').split('\n\n');
  const rest = blocks.pop();
  for (const block of blocks) {
    let event = 'message';
    const data = [];
    for (const line of block.split('\n')) {
      if (!line || line.startsWith(':')) continue;
      const at = line.indexOf(':');
      const field = at < 0 ? line : line.slice(0, at);
      const value = at < 0 ? '' : line.slice(at + 1).replace(/^ /, '');
      if (field === 'event') event = value;
      else if (field === 'data') data.push(value);
    }
    if (!data.length) continue;
    const joined = data.join('\n');
    let parsed = joined;
    try { parsed = JSON.parse(joined); } catch { /* text */ }
    events.push({ event, data: parsed });
  }
  return { events, rest };
}

/** The wait before connecting the event stream again: 1 s, 2 s, 4 s … at most 30 s (docs/sonus-admin.md 5.2). */
export const eventsBackoff = tries => Math.min(30_000, 1000 * 2 ** Math.max(0, tries));

/**
 * The `/sonus/v1` management routes of one server, sharing the in-memory web session with `createAuthApi`.
 * @param {string} server  The server's address (with its base path), no trailing slash.
 */
export function createAdminApi(server) {
  const base = normalizeBase(server);
  /**
   * A renewal goes to the session the request was sent with, and only while it is still the one held: one locked and
   * replaced by another account's meanwhile never gets it (the late answer would make every later call that account's).
   */
  const renew = (res, held) => {
    const renewed = res.headers?.get?.('X-ND-Authorization');
    if (renewed && held && sessions.get(base) === held && replacesHeld(renewed, held.token)) held.token = renewed;
  };
  async function send(method, path, body, { auth = true, headers: extra = {}, signal } = {}) {
    const held = auth ? sessions.get(base) : undefined;
    const bearer = held?.token ?? '';
    const headers = { ...extra };
    if (body !== undefined) headers['Content-Type'] = 'application/json';
    if (bearer) headers['X-ND-Authorization'] = `Bearer ${bearer}`;
    let res;
    try {
      res = await fetch(`${base}/sonus/v1${path}`, {
        method,
        headers,
        body: body === undefined ? undefined : JSON.stringify(body),
        ...(signal ? { signal } : {}),
      });
    } catch (err) {
      if (err?.name === 'AbortError') throw err;
      throw new ServerError(`连不上 ${base}。检查地址和网络。`);
    }
    renew(res, held);
    return { res, bearer, held };
  }
  async function failure(res, bearer, auth) {
    let data = null;
    try { data = await res.json(); } catch { /* not JSON */ }
    // only the session this request was sent with: a newer one (a renewal, a password change) stays
    if (res.status === 401 && auth && bearer && sessions.get(base)?.token === bearer) sessions.delete(base);
    return new ServerError(errorMessage(res, data), {
      status: res.status,
      code: data?.code ?? null,
      field: data?.field ?? null,
      twoFactor: data?.twoFactor ?? null,
    });
  }
  /** A route that answers text (a playlist's M3U8). */
  async function callText(method, path) {
    const { res, bearer } = await send(method, path);
    if (!res.ok) throw await failure(res, bearer, true);
    return res.text();
  }
  /** The answer, and the session it was asked with (`held`, to change only that one). */
  async function exchange(method, path, body, { auth = true, headers: extra = {} } = {}) {
    const { res, bearer, held } = await send(method, path, body, { auth, headers: extra });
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
    return { data, held };
  }
  const call = (method, path, body, options) => exchange(method, path, body, options).then(r => r.data);

  return {
    server: base,
    get session() { return sessions.get(base) ?? null; },
    forget() { sessions.delete(base); },

    bootstrap: () => call('GET', '/bootstrap', undefined, { auth: false }),
    me: () => exchange('GET', '/me').then(({ data: me, held }) => {
      // what /me says goes to the session it was asked with, if that is still the one held
      if (me && held && sessions.get(base) === held) {
        held.id = me.id ?? held.id;
        held.username = me.userName ?? held.username;
        held.isAdmin = !!me.isAdmin;
      }
      return me;
    }),
    updateMe: ({ name, email }) => call('PATCH', '/me', {
      ...(name !== undefined ? { name } : {}),
      ...(email !== undefined ? { email } : {}),
    }),
    changePassword: ({ currentPassword, newPassword }) =>
      exchange('PUT', '/me/password', { currentPassword, newPassword }).then(({ data: res, held }) => {
        if (res?.token && held && sessions.get(base) === held) held.token = res.token;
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

    // the library and its scans
    library: () => call('GET', '/library'),
    renameLibrary: name => call('PATCH', '/library', { name }),
    scanStatus: () => call('GET', '/scan'),
    startScan: ({ full = false } = {}) => call('POST', '/scan', { full: !!full }),

    // missing files: every delete takes the acting admin's own code (decision 5, 2026-12-01)
    missing: ({ limit, offset, sort, order, q } = {}) => call('GET', `/missing${queryString({ limit, offset, sort, order, q })}`),
    deleteMissing: (id, code) => call('DELETE', `/missing/${encodeURIComponent(id)}`, undefined, code ? { headers: { 'X-Sonus-OTP': code } } : {}),
    /** `ids`, or every missing file with `all`. */
    deleteMissingMany: ({ ids, all = false, code }) =>
      call('POST', '/missing/delete', { ...(all ? { all: true } : { ids: ids ?? [] }), ...(code ? { code } : {}) }),

    // players: an admin's are everyone's, anyone else's their own (`userId` narrows an admin's to one user)
    players: ({ limit, offset, sort, order, q, userId } = {}) => call('GET', `/players${queryString({ limit, offset, sort, order, q, userId })}`),
    /** `{ reportRealPath?, clearTranscoding? }`: a player's name is the device's, not changed here (decision 1). */
    updatePlayer: (id, patch) => call('PATCH', `/players/${encodeURIComponent(id)}`, patch),
    deletePlayer: id => call('DELETE', `/players/${encodeURIComponent(id)}`),

    playlists: ({ limit, offset, sort, order, q, ownerId, synced } = {}) =>
      call('GET', `/playlists${queryString({ limit, offset, sort, order, q, ownerId, synced })}`),
    updatePlaylist: (id, patch) => call('PATCH', `/playlists/${encodeURIComponent(id)}`, patch),
    deletePlaylist: id => call('DELETE', `/playlists/${encodeURIComponent(id)}`),
    /** The playlist as an Extended M3U8 (text). */
    exportPlaylist: id => callText('GET', `/playlists/${encodeURIComponent(id)}/export`),

    nowPlaying: () => call('GET', '/now-playing'),
    system: () => call('GET', '/system'),
    config: () => call('GET', '/config'),

    /**
     * The admin event stream (`GET /sonus/v1/events`, docs/sonus-admin.md 5): read with `fetch`, the session token
     * in the header (never in the address, which `EventSource` would need). Connects again after a break, waiting
     * longer each time (1 s … 30 s); a 401 or 403 ends it (`onAuthError`), as the session is gone or no admin's.
     * The server says something at least every 20 s (a keepalive); a stream silent for `idleMs` (a computer that slept,
     * a connection a router forgot) is given up and opened again, rather than left to wait for ever.
     * @param {{ onEvent: (name: string, data: any) => void, onAuthError?: (err: ServerError) => void, onOpen?: () => void, idleMs?: number }} handlers
     * @returns {{ close: () => void }}
     */
    events({ onEvent, onAuthError, onOpen, idleMs = 45_000 } = {}) {
      let closed = false, tries = 0, timer = 0, idle = 0, controller = null;
      const again = () => {
        clearTimeout(idle);
        if (closed) return;
        timer = setTimeout(run, eventsBackoff(tries++));
      };
      /** (Again) the time the stream has to say something before it is given up. */
      const watch = () => {
        clearTimeout(idle);
        const mine = controller;
        idle = setTimeout(() => { try { mine?.abort(); } catch { /* over */ } }, idleMs);
      };
      async function run() {
        if (closed) return;
        controller = new AbortController();
        let res, bearer;
        watch();
        try {
          ({ res, bearer } = await send('GET', '/events', undefined, { headers: { Accept: 'text/event-stream' }, signal: controller.signal }));
        } catch {
          again();
          return;
        }
        if (!res.ok) {
          clearTimeout(idle);
          const err = await failure(res, bearer, true);
          if (res.status === 401 || res.status === 403) { closed = true; onAuthError?.(err); return; }
          again();
          return;
        }
        onOpen?.();
        const reader = res.body?.getReader?.();
        if (!reader) { again(); return; }
        const decoder = new TextDecoder();
        let held = '';
        try {
          for (;;) {
            const { done, value } = await reader.read();
            if (done || closed) break;
            watch(); // anything, a keepalive comment too, is a sign of life
            const { events, rest } = parseEvents(held + decoder.decode(value, { stream: true }));
            held = rest;
            for (const { event, data } of events) {
              if (closed) break;
              tries = 0; // a stream that said something: the next break waits the shortest time again
              onEvent?.(event, data);
              // the stream's user was deleted, demoted or signed out elsewhere: the server ends it, and it is not opened
              // again. One that ran out (`expired`) lived as long as the token it opened with; the session may have been
              // renewed since by other requests, so it is opened again with that (a 401 then if it really ran out)
              if (event === 'sessionRevoked' && data?.reason !== 'expired') closed = true;
            }
          }
        } catch { /* aborted, or the connection broke */ }
        again();
      }
      run();
      return {
        close() {
          closed = true;
          clearTimeout(timer);
          clearTimeout(idle);
          try { controller?.abort(); } catch { /* already over */ }
        },
      };
    },
  };
}
