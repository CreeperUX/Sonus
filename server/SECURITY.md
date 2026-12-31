# Sonus server: security decisions and trust boundaries

For whoever reviews this server's security: what it decides, what Navidrome still decides, whom each believes, and
what could go wrong. It describes the code as it is after phases 1 and 2 (`docs/server-roadmap.md`): the gateway
(phase 0), Subsonic sign-ins checked here, the `/auth` routes answered here (web sign-in, two-step verification, app
passwords, the browser sign-in for apps), with session tokens Navidrome accepts, and Sonus Connect version 2 answered
here (one playback session per user, on a WebSocket).

Code: `src/gateway.rs`, `src/trust.rs`, `src/routes.rs`, `src/subsonic/`, `src/auth/`, `src/connect/`, `src/jwt.rs`, `src/id.rs`,
`src/secrets.rs`, `src/db.rs`, `src/startup.rs`, `src/config.rs`. What the behaviour is checked with: `README.md`, "Tests" and "Checked against the
real Navidrome".

All of it is about a server with Navidrome behind it, which is how it runs unless told otherwise. What is different with
`SONUS_NAVIDROME=off` is in one section: [Without Navidrome](#without-navidrome).

## The pieces

```
client ──► [ trusted proxy ] ──► Sonus server (gateway) ──► Navidrome (the CreeperUX fork, 0.64.2)
                                   0.0.0.0:4533              127.0.0.1:4534, started by the gateway
                                        │                         │
                                        └──── navidrome.db ───────┘   (one SQLite file, opened by both)
```

- One container. The gateway is its entrypoint and the only thing that listens on the published port.
- Navidrome is a child process on 127.0.0.1, told by the gateway (through its environment, which outranks its config
  file) to listen there, to believe forwarding and user headers from 127.0.0.1 only, and under which name to read the
  user header.
- Both open the same database file. The gateway reads users, their encrypted passwords, the two-step verification
  state, app passwords and the session secret from it, and writes what the sign-in routes write (below).
- Both sign and verify session tokens with the same secret. In the gateway's memory only: the sign-ins of apps
  waiting for approval, the two limiters' counts, and Sonus Connect's devices (its sessions are in the database).

## What the gateway decides

1. **Who the client is** (`trust.rs`, phase 0). The peer address, unless the peer is in `ExtAuth.TrustedSources`;
   then `True-Client-IP`, `X-Real-IP`, the rightmost untrusted `X-Forwarded-For` hop, as Navidrome reads them. Clients'
   own forwarding headers never reach Navidrome; it gets one `X-Real-IP` from the gateway.
2. **Whether a Subsonic request is signed in** (`subsonic/`). For every method behind Navidrome's sign-in, by any
   HTTP method: the parameters' presence (error 10), the credentials (40, 43, 44), the failed-attempt limit.
   `README.md`, "Sign-ins", has the table.
3. **Which user Navidrome is told**. A signed-in request goes on with the user's name in one header, and without `p`,
   `t`, `s`, `apiKey`. Navidrome looks that name up and treats the request as that user's.
4. **`tokenInfo`**: answered here.
5. **Everything under `/auth`** (`auth/`): whether a password and a second step sign a user in on the web; who the
   first admin is; a user's authenticator secret, recovery codes and app passwords; which app gets an API key through
   the browser sign-in; and for its signed-in routes, whether a session token is good.
6. **Session tokens**: it issues them (at sign-in and after the setup), with the secret Navidrome verifies them with.
7. **How much a request to Navidrome's own API may send** (4 MiB, uploads apart).
8. **Whether to run at all**: only on the database schema it knows (goose version 20260922230428, the fork's
   `sonus_*` tables, one library; its own tables at the version it writes) and with the session secret readable.
   Otherwise it stops, and stops Navidrome.
9. **Sonus Connect version 2** (`connect/`): who a WebSocket at `rest/connect?protocol=2` belongs to, each user's
   playback session and what its devices are sent, and what of it is kept in the database.
10. **What `getOpenSubsonicExtensions` lists**: Navidrome's answer, with `sonusConnect` version 2 added.
11. **Everything under `/sonus/v1`** (`admin/`), when the gateway runs Navidrome itself (with `SONUS_NAVIDROME_URL` everything passes through, this too): Sonus's own management API (`bootstrap`, self profile/password under `/me`, admin user management under `/users`; the library, scan control, missing files, players, the admin's playlist view, now playing, the overview, the settings and the admin event stream), CORS preflights and unknown paths included; nothing under `/sonus/v1` ever reaches Navidrome. Scan control itself asks Navidrome, on the loopback, through its Subsonic methods (below).

## What Navidrome still decides

- `/api` (the web UI's API, user management and password changes included), the Jellyfin API (with its own sign-in
  by password, and its own tokens), shares and public links (signed with a second secret this server never reads).
- On `/api`: whether a session token is good (the same checks: signature, expiry, user, epoch, audience), and its
  renewal: every answer carries a new token good for another `SessionTimeout`. A password change there bumps the
  user's epoch, which revokes the tokens made here too (checked: `auth-routes.test.mjs`).
- The session secret itself: Navidrome makes it at its first start and would make a new one if it could not open it.
  The gateway reads it once, at start, after Navidrome is up.
- A Subsonic request signed with `jwt=` (the web UI's own calls): the gateway passes it on untouched and Navidrome
  verifies the token.
- A user named by a trusted proxy (`ExtAuth`): the gateway passes the proxy's header on, and Navidrome looks the user
  up. On the web UI's page Navidrome creates a user a trusted proxy names when there is none (its
  `handleLoginFromHeaders`); the gateway never sends its own header there. Under `/auth` the gateway itself honours a
  trusted proxy's user on the signed-in routes, as Navidrome's `Authenticator` does, and creates nobody.
- What a signed-in user may do (admin-only methods, playlist ownership, …): every authorization check.
- For Subsonic requests the gateway does not check: a CORS preflight, `getOpenSubsonicExtensions`, a path that is no
  method (404), a query or form Go's parser refuses (error 0). Navidrome compares no credential for any of these.

## The one new power: the user header

Before phase 2 the gateway only relayed a trusted proxy's user header. Now it also writes that header itself, after
checking credentials. Navidrome believes it without any further check, so everything rests on these:

- **Only the gateway can set it.** Navidrome listens on 127.0.0.1 and believes the header from 127.0.0.1/32 only
  (`ND_EXTAUTH_TRUSTEDSOURCES`, set by the gateway, outranking the config file; a config file that would outrank it
  back stops the gateway). The gateway removes the header (and the configured `ExtAuth.UserHeader`) from every
  incoming request before anything else, and adds it only (a) from a trusted proxy's `ExtAuth.UserHeader`, or (b) for
  a Subsonic request whose credentials it has checked. With no trusted proxy the header's name is 128 random bits,
  new at every start.
- **Only for a user in the database, whose credentials were checked.** The name sent on is the one the request
  signed in with: `u` as the client typed it for a password (Navidrome names the player cookie after it, and finds
  the user case-insensitively as the gateway did), the database's `user_name` for an API key. There is no code path
  that names a user without a successful check, and none that takes the name from anything but the request's own
  checked `u` or the matched row. On `/rest`, Navidrome answers 40 for a header naming nobody and creates no user.
- **Only on `/rest/<protected method>`.** On every other path the header is stripped and never added (unless a
  trusted proxy sent it), so it cannot reach Navidrome's web sign-in, where a header creates users.
- **A name the header cannot carry is not sent.** Control characters would be refused by the HTTP library; a name
  with spaces at its ends would be trimmed by Navidrome into another name. For such a user (only if the database has
  one) the request goes to Navidrome untouched, credentials included, and Navidrome checks them itself.

What could go wrong here:

- **Another process on 127.0.0.1** (in the container, or on the host with host networking) can reach Navidrome's
  port without the gateway. With no trusted proxy it would need the random header name, which is in Navidrome's
  environment (`/proc/<pid>/environ`, readable by the same user and root) and in Navidrome's own start-up log if it
  dumps its configuration at debug level. With a trusted proxy configured the name is the configured one, known. Not
  new in phase 2 (phase 0 documented it; a unix socket between the two is the noted follow-up), but the header now
  matters for every Subsonic request.
- **The gateway and Navidrome disagreeing about a request.** If the gateway checked one thing and Navidrome acted on
  another, a request could be signed in as the wrong user. After a check Navidrome takes the user from the header
  alone and ignores `u`; the path the gateway matched is forwarded byte for byte; the query and form are forwarded
  byte for byte minus whole credential pairs. The parameters are read as Go reads them (`subsonic/params.rs`: first
  value, the form before the query, `+` and `%XX`), and where Go's parser would refuse the query or the form the
  gateway does not interpret it at all.
- **A path Navidrome's router matches and `routes.rs` does not.** Such a request would reach Navidrome with its
  credentials and be checked there: no bypass, but a second limiter (below). The gateway matches the literal path as
  chi does (`/rest/ping`, `/rest/ping.view`; no decoding, no trailing slash, no case folding), under `BaseURL`'s path.

## One place decides every credential check

Navidrome's limiter and the gateway's are separate, so each request path on which Navidrome itself would still
compare a password, token or key is a second door with its own budget of guesses. The gateway therefore checks every
HTTP method (Navidrome's router answers them all), forms in POST, PUT and PATCH, and all three answer formats. What
still reaches Navidrome with credentials in it:

- requests Navidrome answers without comparing anything (listed above);
- `jwt=`: a signature, not a guessable secret; Navidrome's limiter still applies to it;
- a correct sign-in for a user whose name no header can carry: only after the gateway's own check succeeded;
- a trusted proxy's requests: Navidrome ignores their credentials.

**What an account password is worth on the API** follows the policy, not only the account
(`subsonic/credentials.rs`, `password_alone`): with `required`, nothing, for every user; with `optional`, the API
until its user sets two-step verification up; with `off`, the API. Under `required` the fork still took the password
of a user who had not set two-step verification up, which left the enrolment code guarding only the web: the password
alone could not enrol an authenticator, yet it signed every API call. Now a password alone reaches the set-up token
and, with the enrolment code, the set-up; the refusal is the wrong-password answer and a counted failure, so it does
not tell whether the password was right or whether the user has set anything up. What still signs for a user who
has not set it up: an app password or API key the account was given earlier (by a trusted proxy's user, or while the
policy was `optional`), as for anyone. A session token from such an earlier time is Navidrome's to check (`jwt=`),
as before.

The web sign-in is the other place that compares passwords, and it is here too: everything under `/auth` is answered
by the gateway, unknown paths and methods included (404, 405), so no spelling of a path reaches Navidrome's own
`/auth` handlers; only CORS preflights go there, which its CORS middleware answers before any route. What remains
Navidrome's own and unchanged: the Jellyfin API's sign-in by password (`/jellyfin`, when enabled), with Navidrome's
own limiter.

The two limits here are separate, as they are in Navidrome: failed Subsonic sign-ins per address and user
(`subsonic/limiter.rs`), and requests to the sign-in routes under `/auth` per address (`auth/ratelimit.rs`).

## The limiter

Navidrome's `authLimiter`, ported with its counting (`subsonic/limiter.rs`; `tools/contract/gateway.test.mjs` compares
the two step by step):

- keyed by the client address the gateway decided (an IPv6 address by its /64) and the lowercased user name, or by the
  address alone for API keys; a failure for one key does not limit another;
- `AuthRequestLimit` failures in `AuthWindowLength` (5 in 20 s by default) refuse the key until the window is over,
  right credentials included, with the answer of a wrong password (40, or 44 for keys);
- at most `limit` checks per key run at once and failures are recorded when a check ends, so a window admits at most
  2 × limit − 1 guesses;
- only wrong credentials count: missing parameters, mixed credentials (43) and database errors do not;
- keys are stored as 64-bit hashes seeded per process, and idle keys are dropped once per window: memory is bounded by
  the attempts of the last window, not by the length of names.

Known limits, as in Navidrome: an attacker with many addresses is limited per address only; a user's name is not
locked out, so guesses against one user from many addresses are not limited; `AuthRequestLimit=0` turns it off (the
test settings do). Behind a proxy that is not in `ExtAuth.TrustedSources`, every client shares the proxy's address and
so one budget per user name.

## The web sign-in and two-step verification

Ported from Navidrome and the fork; the design is theirs, restated here because this server now carries it out.

- **The password** is compared in constant time with the stored one, opened from the database. A wrong password and
  an unknown user get the same answer (401, `Invalid username or password`); which of the two it was is still
  observable by timing (an unknown user answers before any decryption), as in Navidrome.
- **The second step** per `Sonus.TwoFactor`: `required` (default), a user who has not set it up gets no session, only
  a setup token; `optional`, only users who set it up are asked; `off`, nobody is asked and the routes to set it up
  are refused (what was set up stays in the database).
- **The setup token** is a session-shaped JWT with `aud: sonus-2fa-setup`, good for 15 minutes. The signed-in routes
  here, Navidrome's `/api` and the Subsonic API all refuse it by its audience (checked). Its holder has proven the
  password and nothing else, so by itself it sets nothing up (next point). The setup routes also take a session
  token (a signed-in user replacing their authenticator), and then ask for a code from the one in use.
- **A first set-up takes an enrolment code** while two-step verification is required (README, "Codes a session alone
  does not replace"): before it, whoever first had an unenrolled account's password could enrol their own
  authenticator, keep the recovery codes, and leave the owner asked for a code only the attacker has. The code is
  random (12 characters of 31, about 59 bits), kept as an unsalted sha256 (as recovery codes: random, not chosen)
  in `sonus_enrolment_code`, good for seven days, one per user, checked in constant time at `setup` and again at
  `confirm`, where it is deleted in the transaction that turns the authenticator on (`DELETE … WHERE code_hash = ?
  AND expires_at > ?`: two confirmations at once enrol one). Ten wrong ones per account in an hour, then none is
  looked at. What it does not close: the admin's channel to the user carries the code and the password together, so
  whoever reads that message has both; an attacker with the password can spend the ten guesses every hour and keep
  the owner's set-up refused (429), as with verification codes; and under `optional` the password alone still signs
  in and can turn two-step verification on for itself, which is what `optional` means. A first set-up started from
  a session rather than from a sign-in takes the account password there (since 2026-12-21, the owner's decision): a
  session alone, a stolen one, would otherwise bind its own authenticator and lock the owner out (`twoFactor:
  "password"`, the web client asks for it and starts again).
- **The first admin's token**: `createAdmin` answers a setup token with a second audience
  (`sonus-2fa-first-admin`) that sets up without an enrolment code, for 15 minutes, for the account that request
  made. Anyone who reaches a server with no users can make that account anyway (below). Afterwards the way in is
  the server's command line (`sonus-server enrolment-code`), which trusts whoever can run it: they can write the
  database file themselves.
- **Authenticator codes**: RFC 6238 with SHA-1, 6 digits, 30 s, one step either side accepted. Each code signs in
  once: the step is stored, and a code for that step or an earlier one is refused (one atomic `UPDATE … WHERE
  last_step < ?`). Compared in constant time.
- **Recovery codes**: ten, 10 characters of a 31-letter alphabet each (about 49 bits), stored as unsalted sha256 (the
  fork's choice: they are random, not chosen), each used up by one atomic `UPDATE … WHERE used_at IS NULL`.
- **What limits guessing codes**: the per-address rate limit of `/auth/login` (5 requests in 20 s by default), and
  per account ten wrong verification codes in an hour, from anywhere and on any route that takes one (the sign-in,
  the set-up of a replacement and its confirmation, recovery codes, turning it off, allowing an app, an app password,
  an admin's reset or enrolment code), and wrong passwords sent for an admin's own enrolment code or reset: then no code is looked at for
  the rest of the hour. Kept in memory: a restart forgets. Someone who has the password can keep the owner's codes refused
  this way; nobody is told.
- **An admin's reset** takes the admin's own verification code besides the session (an admin without two-step
  verification where it is required is refused: see "A fresh code for the dangerous operations"): it removes the
  user's authenticator and recovery codes, ends the user's sessions (it is for a lost phone, whose session would
  otherwise go on and, until the user set up again, pass for one without two-step verification), and where two-step
  verification is required answers the enrolment code the user sets it up again with. Their app passwords stay. An admin's session alone no longer takes over an
  account's second step. (An admin can still change any password through Navidrome's `/api`, which asks for no
  code: with `required` that password alone now gets a setup token and no further.) An admin's own enrolment code, and a
  reset of their own two-step verification (which answers one), take their account password as well, checked before
  any code so that a wrong one spends none: the admin who needs one has no two-step verification while it is
  `required` (signed in before it was, or theirs was reset), and their session alone, which may be a stolen one, must
  not be enough to bind an authenticator to the account. That is the one thing such an admin's session does with
  `/auth`'s codes (since the review of 2026-12-21): every other route that takes a code refuses it
  (`403 two_factor_setup_required`). Whole only once the legacy UI is retired: through the forwarded `/api` such a
  session can still make a new admin.
- **App passwords** are random (16 characters of the 31-letter alphabet, about 79 bits; 32 for keys handed to apps),
  sealed like passwords so the Subsonic token sign-in can use them, shown once. They bypass the second step by
  design: that is what they are for. So making one takes a verification code from an account that has two-step
  verification: a session (stolen, left open, opened before two-step verification was on) does not mint a
  permanent key. A sign-in may ask for one in the same request (`appPassword`): password and code were checked by
  that request, so it is the same proof in one step, not a way around it.
- **The first admin** (`createAdmin`) can be made by anyone who reaches a server that has no user yet, with any name
  and password, empty ones included (Navidrome's behaviour, kept). Here the count and the insert are one transaction.
- **`DevAutoLoginUsername`**, Navidrome's development setting, is honoured on the signed-in routes as Navidrome
  honours it: with it set, every request is that user's.

## Session tokens

- HS256 with the secret from Navidrome's `property` table (`JWTSecret`), opened with `PasswordEncryptionKey`. The
  secret is a 22-character random id (about 128 bits). Whoever reads the database and knows the key can forge
  sessions for anyone, admins included: as before.
- Only `HS256` is accepted, whatever a token's header says (`none` and other algorithms are refused before any
  signature check); the signature is compared by the MAC in constant time; then `exp`, `iat` (not in the future) and
  `nbf`, as Navidrome's JWT library validates them.
- A token must then fit the user it names: the same user id (a deleted user's name reused by a new one does not
  inherit tokens), the user's current epoch (a password change revokes), and the audience of the API it is shown to.
- Tokens made here carry the claims Navidrome's carry and nothing more. They are not renewed here: Navidrome renews
  on `/api`. A token is good for `SessionTimeout` (48 h by default) from its last renewal, and cannot be revoked
  before that except by a password change (epoch): there is no sign-out on the server, as in Navidrome.
- The gateway reads the secret once. If Navidrome ever replaced it while running (it does so only when it cannot
  open the stored one, at its own start), the two would disagree until the next restart; they start together.
- Tokens travel in `X-ND-Authorization`. Navidrome's verifier also takes a `jwt` cookie and `?jwt=` (on `/api`, and
  `jwt=` on `/rest`); the gateway's signed-in `/auth` routes do not (since the review of 2026-12-21): a browser sends
  a cookie along with a form another site posts, and nothing sets one or sends `?jwt=` there. A token in a query
  string can end up in logs and referrers; the gateway's own log has the path only.

## The browser sign-in for apps

RFC 8628's device grant, as the fork has it. An app starts a sign-in without credentials and polls with its device
code (256 random bits); a signed-in user, on the approval page, allows or refuses the sign-in that waits under the
user code the app shows (8 letters of 20, about 34 bits, valid ten minutes, read in any case and without its dash).

- The API key is made only when a signed-in user approves, belongs to that user, and is handed to the poller once.
  Two approvals at once make one key (the sign-in is held while the key is made).
- **The grant's inherent risk is here too**, with a higher bar: someone can start a sign-in and talk a user into
  approving the code they are shown. The page shows the app's own claims (`client`, `device`), which are whatever
  the starter sent, and the address the request came from, which the starter does not choose (the gateway's decided
  client address; behind a proxy the server is not told about, it is the proxy's). Allowing takes a verification
  code from an account that has two-step verification, so a click on a link is not enough; a user who is talked
  into typing a code too still hands the key over. The user code is the only tie between the app in front of the
  user and the request they approve.
- **A page on another site cannot start one** (since the review of 2026-12-21): `POST /auth/device/start` is refused
  (`403`) when the browser says another site sent it (`Sec-Fetch-Site` other than `same-origin` or `none`; browsers
  send it only to HTTPS and localhost, so for a server on a plain-HTTP network address, and for old browsers, an
  `Origin` that is not the request's `Host`: another host name, or another port where `Host` names one, so another
  web page on the same machine is refused; where `Host` names no port, as some proxies send it, host names alone). Apps send neither; this server's own web client
  is this site. Otherwise such a page could start a sign-in in its visitor's own browser, read the codes (the answer
  is readable from anywhere: `Access-Control-Allow-Origin: *`), and send the visitor to the real approval page, which
  would then show the visitor's own address, the one signal the starter does not choose. A web client served from
  another origin cannot start one either. `createAdmin` is refused the same way. Not closed: a page that rebinds its
  own host name to this server's address (DNS rebinding) is same-origin to the browser; the server answers any
  `Host`.
- Five sign-ins wait per address and 2000 in all, the oldest unapproved giving way, so a new sign-in always gets a
  place; with several hundred addresses the list can still be turned over faster than a user approves.
- `revoke` takes only the key itself: whoever has a key can delete it. That is the point (an app signing out), and
  it is rate-limited so it does not become a way to test keys quickly (the Subsonic limiter does not see it).
- Waiting sign-ins are in memory: lost at a restart, never written anywhere.

## Sonus Connect version 2

`src/connect/`; the protocol is `docs/protocol/connect.md`. A WebSocket at `rest/connect?protocol=2`, answered here
whole: Navidrome never sees it.

**Who a connection is.** The user whose Subsonic credentials are in the upgrade request's query, checked by
`Subsonic::sign_in`: the same function, limiter and answers as for every Subsonic request ("One place decides every
credential check" holds). There is no connection without a signed-in user: a refused sign-in is answered before any
upgrade, with Navidrome's error. A session token (`jwt`) is not taken (401), and neither is a trusted proxy's user
header: version 2 asks for credentials even behind a proxy that signs users in. Credentials are in the query, so the
log lines carry the path only, as everywhere; the user's name and the device's id are logged at debug level.

**What a signed-in device can do.** Everything to its own user's session: play, queue, seek, transfer, set the
volume of any of that user's devices, close that user's other connections by connecting with their device id (4000)
or as a 33rd device (4001). That is the protocol: every device of a user steers the one session.

**What it can do to another user's session: nothing.** A connection is bound to its user's room when it is accepted
(`Inner::attach`, by the user id the sign-in gave) and never to another: no message carries a user, and device ids
are looked up in that room only, so another user's device id is "offline" (`transfer`, `volume`), even when two
users' devices have the same id. Broadcasts go to the room's own connections. Song ids a user sends are checked
against the library as that user sees it (admin: all; otherwise `user_library`), so a session never holds, and `now`
never shows, a song the user could not read through the Subsonic API; an id they cannot see is the same as one that
does not exist. The stored row is keyed by the user id.

**What comes from a device and goes back out**, to that user's devices only: the device's name (80 characters),
`client` (120), `kind` (one of six), the context's `kind`/`id`/`label` and a `loaded` report's `now` (strings, as
sent, bounded by the frame size), `ref` (echoed to its sender), and song ids the library has. All inside JSON built
from values. A user can show their own other devices any text; clients render it as text.

**Limits.**

| What | Limit |
|---|---|
| a message | 1 MiB (the frame and the whole message); more closes the connection (1009) |
| JSON nesting | 128 levels (deeper is not a message: ignored) |
| devices per user | 32 (the 33rd closes the one silent longest) |
| connections per user that have not said hello | 8 (one more is closed, 1013), each for at most 10 s |
| the context, the hand-queued songs | 10,000 and 1,000 ids |
| messages waiting to be written to one device | 256; a device that does not read is dropped (as a network loss), and a write that takes over 30 s ends the connection |
| silence | a ping every 30 s; nothing heard for 75 s cuts the connection |
| a session in memory | only while the user has a connection, a grace period running or an unwritten change |
| one row per user | the session without its lists (a few hundred bytes) and the lists (up to 21,000 ids) |

Messages of one connection are applied one at a time (the next is not read before the last is applied), and all of
one user's under that user's lock: a user's devices cannot race each other into an inconsistent session, and a flood
from one device slows that user's session, not another's. What a message can cost: a `playContext` or `mode` looks
up to 10,000 ids up in the library (one indexed read each), an `add` reads until 1,000 are found or its list ends
(a 1 MiB list of ids nobody has is about 260,000 reads: the largest thing one message can ask for); every change
sends the session, and a queue change the queue (up to 10,000 ids), to up to 32 devices. All of it is a signed-in
user spending the server's time on their own session; nothing here caps messages per second.

**The connection's life.** Credentials are checked when it opens, not again: changing a password or revoking an app
password does not close the connections it opened (as with Navidrome's version 1, and any stream already running).
Once a minute each connection's user is checked to still exist; a deleted user's connections are closed (1008), and
their row goes with them (`ON DELETE CASCADE`).

**Origins.** No `Origin` check: the WebSocket is opened with credentials in its URL, not with cookies, so a page of
another origin has nothing to ride on (the same as the Subsonic API's open CORS).

## The library's reads

`src/library/`; what is answered is in `README.md`, "The library's reads". Read-only: the only write is the user's
last access, as for `tokenInfo`.

**Who reads.** Only a request the sign-in check let through gets here (`Outcome::SignedIn`), as the user it signed in
as; a refused request is answered before anything is read (`tests/library.rs`). A session token (`jwt`) and a trusted
proxy's user are still Navidrome's, as for every Subsonic method.

**What a user can read: what Navidrome would show them, and nothing else.**

- **Libraries.** The queries carry Navidrome's own two filters (`query.rs`): the libraries granted to the user
  (`user_library`), and for anyone but an admin who is not granted every library, the subquery over `user_library`.
  With one library (decision 4) that is: an admin sees it, anyone else sees it when it is granted. A user without it
  gets 70 for a song or an album and empty lists (`tests/library.rs`).
- **Other users' state.** Stars, ratings, play counts and bookmarks are joined for the signed-in user's id only, which
  comes from the sign-in check, never from the request.
- **By id.** `getSong` and `getAlbum` answer by id whatever the item is: an item marked missing is shown, as Navidrome
  shows it (lists leave missing ones out, as Navidrome's do).
- **The user's row is read again** for every request (admin or not, the libraries): a change in Navidrome counts at
  the next request. A user deleted since the sign-in check gets Navidrome's answer.

- **Playlists.** A playlist is shown to its owner, to everyone when it is public, and to an admin: Navidrome's rule,
  in the query. Someone else's private playlist answers 70, as an id that does not exist. A playlist's songs are
  filtered by the reader's libraries like any song.
- **The play queue** is read by the signed-in user's id only: nobody reads another user's.
- **Artists** are those with content in a library the user sees (the join over `library_artist` and
  `user_library`, as Navidrome joins them).

- **Lyrics** are a song's: read only for a song the user may see.
- **Covers.** A picture is served for an item that is there for this user (the same check Navidrome makes). For anything
  else the answer is Navidrome's own: a placeholder where a picture is noted of the item, error 70 where none is (which
  tells a user who guesses the id of an item they may not see that it exists, as Navidrome does).

**Files.** Lyrics and covers are the first answers that read files. No part of a request becomes a path:

- a lyrics file is only *looked for* (does it exist?), at the song's own path from the database with one of the
  suffixes of `LyricsPriority` from the settings; it is never read here, and the answer does not say what was found
  (a song with such a file is answered by Navidrome, as before);
- a picture's file is the path Navidrome's artwork state holds (`item_artwork.source_path`, written by Navidrome's
  scanner), read only when its change time is the one Navidrome noted;
- the image store's and the cache's paths are built from the picture's hash, which is taken from the database and
  must be 16 hexadecimal digits before it is used, and from a SHA-1 of the cache key.

What is read is sent under the content type its first bytes name (JPEG, PNG, GIF, WebP, BMP, ICO), anything else as
`application/octet-stream` (never as a page, whatever Go would call it), always with `nosniff`. A file is read
whole into memory before it is sent, at most 64 MiB. Covers whose picture has to be read (looked for, sent whole, made
smaller) take turns, all users together: half as many at once as there are processor cores, at least four; one that waits a
minute is answered `503`. What needs no picture read does not wait (a size made before, a placeholder, a redirect). A cover nothing is noted of is looked for in the files at the request: "Finding covers".

**What is typed into a search.** It never becomes SQL: it is bound as an argument, either inside LIKE patterns or as
one FTS5 MATCH expression. The expression is built by a port of Navidrome's `buildFTS5Query`, which keeps only
letters, numbers, quoted phrases and a trailing `*`, and turns FTS5's operators into plain words; the port passes
every case of Navidrome's own test, and the corpus sends it FTS5 syntax (`{title}: x`, `x)`, `NOT x`, `"`, `x;drop`)
with the same answers from both servers. Were an expression refused by SQLite all the same, the request would go to
Navidrome. A search costs what it costs in Navidrome: the same statements, the same limits (none on the counts:
`songCount=-1` lists everything, as in Navidrome).

**The queries.** Their text is built from constants: the list types, the sort keys and the settings choose among
fixed fragments, and no part of a request is ever pasted into SQL. Everything a request brings is bound as an
argument: ids, years, the genre. The genre is matched with LIKE, as Navidrome matches it, so `%` and `_` in it are
wildcards: over genre names only, of albums the user may see anyway.

**The player's registration** (`player.rs`, phase 5, part 4) is made here for the requests answered here, after the
sign-in check, as the user it produced: the player named by the `nd-player-…` cookie is taken only when its row is
that user's and that client's (another user's cookie names no player of theirs), else the user's own player for this
client and browser, else a new one with a random id. What is written is that user's player row only: its name
(client and browser), `user_agent` (the useragent library's name and OS of the `User-Agent`, never the raw header),
the client address the gateway decided, and the time; at most once a minute per player (an in-memory note per player
id, at most 4096 kept). Its settings (transcoding, bit rate, real paths, plays sent on) are never written here but
kept as they are. The cookie is Navidrome's (`HttpOnly`, `SameSite=Strict`, a year): it names a player, and signs
nobody in. No `ping` goes to Navidrome any more.

**What the answers reflect.** Text from the database (tags, names) and, in errors, a parameter's value (`type 'x'
not implemented`, `expected integer, got 'x'`), always inside JSON strings written with Go's escaping (`<`, `>`, `&`
as `\u003c`…), with `Content-Type: application/json` and `nosniff`. JSONP and XML are not made here.

**Who answered** is marked on the answer (`X-Sonus-Answered: rust`) in debug builds only, for the tests. A release
build, which is what the image holds, sends Navidrome's headers and nothing more.

**Cost.** A list is at most 500 albums, or all of them for a `size` of 0 or less, as in Navidrome; the random list
reads every visible album's id first. Each request is one blocking database task, as a sign-in check is; nothing caps
their number, as nothing does in Navidrome. Answers are compressed (gzip) for clients that ask, in memory, after they
are made. Remembered players: at most 4,096 entries, each a few hundred bytes, dropped when older than a minute.
Random seeds: one number per user who asked for a random list, until the server stops. Only signed-in users reach any
of it.

**When this server is not sure**, it does not answer: the request goes to Navidrome, signed in, as before this phase
(the list is in the README). That path adds nothing: it is the path every method took until now.

## The library's writes

`src/library/writes.rs`; what is answered is in `README.md`, "The library's writes". Only a request the sign-in check
let through gets here, as the user it signed in as, the same path as the reads.

**What a signed-in user can write: their own rows, nothing else.**

- `annotation`: only rows whose `user_id` is the signed-in user's. The user is never a parameter: it is who signed in.
- The item's `average_rating` (`setRating`): the one column of a shared row written, recomputed from every user's
  ratings in the database, as Navidrome does; the user only adds or changes their own rating.
- `playqueue`: only the signed-in user's row (deleted and written again, as Navidrome does).
- `playlist` and `playlist_tracks`: a new playlist is the user's own; an existing one only when the user owns it (an
  admin: any), as Navidrome's `checkWritable`; one the user does not see is "not found", someone else's they see
  (public) is refused (50). The songs added are only those the user can read (Navidrome's `keepAccessible`), so a
  playlist cannot be used to learn of songs in a library the user is not granted. `artwork_queue`: one row per
  changed playlist, for Navidrome's artwork worker, as Navidrome writes it (and one per item whose cover somebody asked for
  and nothing is noted of, or cannot be shown: only items the user can see, at most one row each). A smart playlist's songs are never changed
  this way. A playlist with an uploaded cover being deleted (a file) stays Navidrome's.
- An item is looked up as the user sees it (the library filter; a playlist their own or public, all for an admin), as
  Navidrome's `GetEntityByID` does: what a user cannot see they cannot star or rate (a rating answers 70, a star skips
  it), so a write tells them nothing they could not read.
- The queue's ids are kept as given, unchecked, as Navidrome keeps them: the column is the user's own, and what reads
  it back (`getPlayQueue`) shows only songs that are there and that the user sees.

**How.** Every value is a bound parameter; the only names put into SQL text are table names from a fixed list (the
kind of item found). One `BEGIN IMMEDIATE` transaction per request, rolled back on any error. A request's ids are as
many as its query or form holds (a form is read up to 10 MiB, as Navidrome reads it); each is one indexed lookup.

**Plays and now playing.** A play is counted only for the signed-in user (their annotation rows, their `scrobbles`
rows) and only for a song they see; the time is theirs to give, as in Navidrome (a client may count a play at any
time, past or future). What is playing now is kept in memory, one session per player (or web UI tab id, a value the
client chooses, as Navidrome takes it), replaced by the next report of that client: at most one per player and tab,
each a song row and a few numbers, dropped at its time to live. `getNowPlaying` shows a user only the sessions in the
libraries they see (every one to an admin), with the name of the user who plays, as Navidrome does.

**Not sent:** the `refreshResource` events Navidrome's web UI gets on a star, a rating or a play, the now-playing
count (decision 2), and anything to Last.fm, ListenBrainz or plugins (decision 3).

## Media: songs' files

`src/library/stream.rs` (phase 5); what is answered is in `README.md`, "Media". This is the first code here that reads
files by what a client asks for, so the whole path is written down.

**No path comes from the client.** The client sends a song's id (`id`), nothing else that names a file. The id is one
bound parameter of the same query `getSong` runs, as the signed-in user: a song in a library the user is not granted
is "not found" (70), exactly as in Navidrome, before anything is opened. The file is the song row's `path` joined to
its library's `path`, both written by Navidrome's scanner. Before opening it, the stored path must be relative and
made of plain names only (no `..`, no root, no drive or UNC prefix: `inside_library`); any other row is left to
Navidrome, which serves it as before (so this adds a check and removes none). Symbolic links inside the library are
followed, as Navidrome follows them: a library is the owner's folder, and a link in it is the owner's choice.

**What is opened.** One read-only file per request, through the operating system's normal permissions of the server
process; a path that is not a regular file is left to Navidrome. Nothing is written. The file is read as it is sent,
64 KiB at a time, so a request costs one open file and one buffer, whatever the file's size; a slow client holds them
until it reads or the connection ends (as Navidrome).

**The request's headers.** `Range` and the `If-…` conditions are parsed by code ported from Go's `net/http`, checked
against Navidrome on every edge in the corpus (empty, reversed and overflowing ranges, suffixes longer than the file,
spaces, signs, past the end, several parts; the three date layouts, bad dates, entity tags). The numbers are 64-bit
and checked, so a range can never point outside the file: a start past the end is "416", an end past it is cut to the
last byte. Several ranges in one request (a multipart answer) are left to Navidrome. A date in a zone that Go would
look up in the server's own time zone is left to Navidrome rather than guessed.

**What is answered.** The file's bytes, the headers `http.ServeContent` sets, and Navidrome's usual headers
(`X-Content-Type-Options: nosniff` among them, so a browser never sniffs a file into something else); the content type
comes from Navidrome's own table by the song's suffix, never from the file's contents. Nothing from the request is
reflected except the numbers of a range.

**Left to Navidrome, as before:** downloads (`download`, not used by Sonus clients), and every error Navidrome words
with a path in it (a file that cannot be opened).

## Media: resizing covers

`src/library/resize.rs`, the resize path of `src/library/media.rs`. The picture is the one the full
size would be (above): from where Navidrome's artwork state says, or looked for in the files ("Finding covers", and a
disc's below): no path from the client, which names an item by kind and id.

**Decompression bombs.** At most `MaxImageSize` bytes (Navidrome's setting, default 20 MB) are taken to resize; a
larger picture is not shown in other sizes (the placeholder is). Before anything is decoded the picture's declared width and height are read, and a
canvas over 64 Mi pixels (Navidrome's `maxImagePixels`) is not decoded at all: the original is served as it is, as
Navidrome does. The decoder is also told the declared size as its limit and a cap on what it may allocate, so a file
whose frames claim more than its header cannot make it allocate more. Only JPEG, PNG, GIF and WebP are decoded (the
`image` crate, pure Rust); anything else is served as it is. Of an animated GIF (which Navidrome turns into an animated
WebP with ffmpeg) the first picture is taken; animated WebP and PNG are served as they are.

**CPU and memory.** At most two resizes at once, on blocking threads; a request waits at most a minute for its turn
(as long as Navidrome lets one wait), then is answered `503` with `Retry-After`: not the placeholder, because clients keep
what comes with a `200` (Android's image cache does not look at `Cache-Control`). A fitted output is never larger than the size asked for
nor than the picture (never enlarged), so it is at most the original's pixel count. A **square** is a canvas of
size × size whatever the picture's own area, so a picture of extreme shape (65535 × 1, within the pixel cap) asked for
as a square at its own size would need gigabytes: a square canvas over 64 Mi pixels (above 8192 × 8192) is never
made here, and the original is served as it is, under the resized validator. This is a deliberate difference:
Navidrome allocates such a canvas (`image.NewNRGBA(size, size)`) and may run out of memory.

**The cache.** Resized covers are kept in a folder of this server's own (`<CacheFolder>/sonus-images`), bounded by
`ImageCacheSize` (Navidrome's; `0`: none), the same file cache as the transcoding cache (named by the SHA-256 of the
representation's key, written whole then renamed, least recently used out first). Navidrome's own cache of resized
covers is still read first and never written.

**Disc covers** (`src/library/disc.rs`) are looked for at every request, as Navidrome does: among the image files the
scanner listed in the album's folders (rows of `folder`: path, name, `image_files`), the file named by
`DiscArtPriority`'s patterns or the disc's subtitle, else the picture embedded in the disc's first song. The client
names the album and the disc number only; every path read is the library's folder joined with the scanner's relative
path, checked to stay inside it (`inside_library`), opened only when it is a regular file, and at most 64 MiB of it are
read. The picture in a song is read as in "Finding covers". Navidrome bounds neither: TagLib reads the picture whole, a
full-size answer serves it, and a resize over `MaxImageSize` fails so the disc shows its album's cover (which this server
does too: the resize path applies `MaxImageSize` to any picture). A file that is listed but cannot be read is passed over,
as Navidrome does: the next candidate is shown, else the album's cover. The patterns
are the owner's setting, matched as Go's `filepath.Match` (a malformed one matches nothing).

**Placeholders.** Navidrome's two placeholder pictures are compiled in and served as they are, with
`Cache-Control: no-store` and no validators, exactly where Navidrome serves them: no id, an item settled without a
picture, an item the user does not see or that is gone. They say nothing about the item beyond "no picture for you",
as Navidrome's do.

## Media: artist image links

`src/library/links.rs`. `search3` and `getStarred2` give an artist with a picture an `artistImageUrl`: a link to
Navidrome's public image route (`/share/img/<token>?size=600`), whose token is a JWT (HS256) naming the artwork id,
signed with **Navidrome's public secret** (`JWTPublicSecret` in `property`, sealed with `PasswordEncryptionKey` as the
session secret is). This server now reads that secret at start, as it reads the session secret; it is held in memory
only, never logged, and used only to sign `{"id": "ar-<artist>_<hash>", "iss": "ND"}`, the very tokens Navidrome
makes (no expiry, as Navidrome's). What such a token grants is Navidrome's own: anyone holding the link sees that one
artist's picture, served by Navidrome. Without the secret (not made yet, or not to be opened), those answers stay
Navidrome's. With `SONUS_RETIRE_LEGACY_UI` on, `/share/img/` is refused with the rest of `/share` (the owner's
decision, 2026-12-02), and these links answer `404`; the links are still written (until Navidrome is gone, `docs/navidrome-retirement.md`).

The link's address is Navidrome's: `ShareURL`, else `BaseURL`'s host, else the request's own address
(`X-Forwarded-Host` / `Host`, `X-Forwarded-Proto` / `X-Forwarded-Scheme`), headers the gateway passes on to Navidrome
as they came. So, as with Navidrome, a client can choose the host written into its own answer (only its own: nothing
is stored or shown to anyone else); setting `BaseURL` or `ShareURL` fixes it. A scheme other than `http`/`https`, or a
host or path with characters Go's `url.URL` would escape, leaves the answer to Navidrome.

## Asking Deezer about artists

`getArtistInfo2` may make this server ask Deezer for an artist's biography (`src/deezer.rs`), as Navidrome did; and, once
Navidrome does not run, looking for covers in the background may ask it for an artist's picture.

- **What goes out**: the artist's name, as the library has it, to `api.deezer.com`, and Deezer's own number of the artist to
  `pipe.deezer.com`, with an anonymous token from `auth.deezer.com`. No user, no address, no song. The three hosts are in the
  code: neither a request nor an answer can name another, and redirects are not followed.
- **Who can make it ask**: a signed-in user, by looking at an artist that is in the database; the name asked for is the
  database's, never the request's. One artist is asked about once a day; at most 50 wait at a time, one is asked about at a
  time with at most two requests a second, and when Deezer cannot be reached all of them stop for ten minutes. A request waits for it 8 seconds at most, and only the first time.
- **What comes back** is read up to 2 MB and 10 seconds, parsed as JSON, and stored as plain text: every tag is taken out.
  Clients show it as text.
- **A picture** is fetched from the address Deezer's answer names, which must be `https` and in `.dzcdn.net`, Deezer's picture
  servers (no port, no user in it), up to `MaxImageSize` and 10 seconds. It is kept only when its header says it is a JPEG,
  PNG, GIF or WebP of at most 64 million pixels, under a name made from its bytes. Nobody's request makes the server ask: only
  the queue does, one artist at a time; after five failures in a row it asks once a minute.
- **Off**: `EnableExternalServices = false`, `Deezer.Enabled = false`, or `Agents` without `deezer`: then nothing is asked.
- **Lyrics files** beside a song are read by the song's own path with another suffix, inside the library's folder, up to
  1 MiB; the request names a song, never a file.

## Finding covers

`src/artwork/find.rs` and `src/scanner/tags/pictures.rs` look for the pictures of albums, artists, playlists and songs: at a
`getCoverArt` request for an item nothing is noted of, and for the `artwork-check` command.

- **Which files**: the image files and songs the scanner's rows name, under their library's folder (a path that would leave it
  by `..` or by being absolute is not opened; links are followed, as Navidrome does, so whoever may write into the library
  decides what they lead to); an artist's folder and at most two above it, never above the library's; uploads in the data
  folder; `ArtistImageFolder`; an image beside a playlist's file or named in it. Only files with an image's extension are
  opened as images, and only regular files (a pipe would be waited for). No request names any of them.
- **How much**: of an image file no more than `MaxImageSize` is read, whatever size it says it has (a disc's: 64 MiB). A picture in a song over 20 MiB is not read; a FLAC, Ogg or MP4 file's pictures are all in memory at
  once, however many there are, so a file made for it can take as much memory as it is large. Of an image only the header is
  decoded, and one that claims more than 64 million pixels is refused.
- **Outside**: a request asks nobody, and an address in a playlist's file is never opened. Deezer: above.
- **Written** (`src/artwork/worker.rs`, once Navidrome does not run): `item_artwork`, `artwork`, `artwork_queue`, one row of
  `property`, and files under `<DataFolder>/artwork/hashed` and nowhere else, whose names are 16 hexadecimal digits made from
  their bytes, checked before they become a path.
- **Deleted**, once a day: files in that folder last written over an hour ago whose picture no item has. Links in it are not
  followed. When the database knows no picture at all, nothing is deleted: that is another database's folder.
- **The commands** `artwork-refresh` (writes the queue; forgets the notes of the covers it is given) and `artwork-settle` (a copy
  only; a database some server has open is refused) are for whoever can run programs beside the server, who can write its database
  anyway.

## Smart playlists

A smart playlist's rules (`playlist.rules`) come from a user or from a `.nsp` file, and become SQL (`src/library/smart.rs`).

- **Names** in a rule (field, operator, sort key) are looked up in tables of this server; what is written into the query is
  the table's own text, never the rule's. Tag names come from the scanner's configuration and are quoted.
- **Values** are parameters of the query.
- **Cost**: at most 5,000 rules, nested at most 50 deep. The songs are looked up on a connection that only reads, so nobody
  waits for it, and stopped after 10 seconds for all of a read's playlists together (at most 100); a playlist that took
  longer is left alone for 10 minutes, or until its rules change. Two reads fill playlists at once, and a client that leaves
  does not free its turn before the work is over. Writing the songs down is a short transaction per
  playlist, which waits 2 seconds for the lock at most, and not at all for rules that cannot be followed.
- **Whose eyes**: the query runs for the playlist's owner: their stars and plays, their libraries, and of other playlists
  only their own and public ones. Only the owner's read fills it; others see what that left.
- **Trying out and saving** (`src/library/smart/edit.rs`) follow the same tables, limits and time and run with the signed-in
  user's eyes. They have turns of their own (two users at once, one request of each), so that nobody's rules keep others
  from filling their playlists; a preview stops when its client leaves. Rules are 100 KiB at most. Only the owner saves, an admin does not save
  another's; this is checked again in the transaction that writes. A preview names songs by their ids only, which the
  user's own libraries hold. Whoever sees a public smart playlist sees its rules, as in Navidrome.

## Media: transcoding

`src/library/transcode.rs` (the decision, ffmpeg's arguments), `src/library/transcoder.rs` (the processes, the caps,
the cache). The first code here that starts programs.

**What runs.** Only the program found as Navidrome finds it (`FFmpegPath`, else `ffmpeg` on the `PATH`), only for
Navidrome's four built-in transcodings (mp3, opus, aac, flac) and only while the stored command for that format is
Navidrome's built-in one: a command of the owner's own is a template with `%s`, which only Navidrome fills in (it
stays Navidrome's). The program is started directly, never through a shell, with a fixed list of arguments; what
comes from the request is numbers only (the bit rate, the offset), each parsed as an integer, and the target format,
which must be one of the four. The file is the song's (the same lookup and path check as for its own bytes) and is
given to ffmpeg as `file:<absolute path>` with `-protocol_whitelist file` and `-nostdin`: a stored path cannot be read
as an option or as another protocol, and nothing in the file (a playlist, an `ffconcat`, an HLS manifest posing as
audio) can make ffmpeg open anything but local files. Standard input is closed; standard error is kept to 4 KB, for
the log only.

**Bounds.** At most 16 ffmpeg processes at once, and Navidrome's `Transcoding.MaxConcurrent` and
`MaxConcurrentPerUser` below that when they are set (over a cap: 429 with `Retry-After: 5`, as Navidrome answers). A
process that writes nothing for 60 s is killed; one that writes more than 4 GiB is killed. A process whose client has
gone is killed at once unless its output is going into the cache (as Navidrome lets it finish then, by default); with
Navidrome's caps or `Transcoding.EnableCancellation` set it is killed in any case, as Navidrome does. Processes are
killed when their task ends for any reason (`kill_on_drop`).

**The cache.** A folder of this server's own (`<CacheFolder>/sonus-transcoding`, beside Navidrome's), bounded by
`TranscodingCacheSize` (Navidrome's setting; `0` turns it off): an entry is written to a file of its own and renamed
when ffmpeg ended well, so a half-written entry is never served (and is deleted at the next start); the least recently
used entries are deleted when the total is over the size, and an entry bigger than the whole cache is not kept. Its
name is the SHA-256 of the stream's key (the song's id and time, the bit rate, sample rate, bit depth, channels, format
and offset): nothing from the client names a file there. A cached entry is served like the song's own file (ranges,
conditions). One writer per entry; a second request while it is written runs a transcode of its own, uncached.

## The R2 mirror (R2-a: uploads; R2-b: redirects, the manifest, the restore)

**Off unless configured.** Without the bucket's settings (`SONUS_R2_*`), no code of `src/mirror/` runs. When some
of them are set but not all, the server refuses to start.

**The keys:**
- They come from the environment, or the secret from its own file (with a warning on Unix when others can read it).
- They are kept in memory only. Debug output says "(set)", and the errors never contain them.
- The server's own requests are signed in the `Authorization` header, and nothing logs headers or signatures.
- The token the owner makes is scoped to the one bucket (object read and write), so a leaked token reaches that
  bucket alone.

**The connection:**
- `https://` only, through rustls with Mozilla's roots.
- Plain `http://` is refused unless the endpoint is this machine's own loopback address (local tests).
- An endpoint with a user name, a path or a query is refused.

**What goes out:**
- The music files, the cover originals and the resized covers clients asked for, under names that say nothing about
  them.
- Nothing from Navidrome's database but the daily manifest: each file's library, path and size, in the private
  bucket (it names artists and titles). No users, stars, playlists or plays.
- Files are read only through the library's own rows: paths that leave their library folder (`inside_library`) and
  song ids other than letters, digits and `-` are skipped.
- Each body is checked by S3 against its SHA-256, and each file's size and time are checked before and after its
  upload. A file that changes while it is read is not recorded as uploaded.

**Deletions:**
- Only the ledger's own songs, covers and resized covers (`m/`, `a/`, `r/`) are deleted, and only after 7 days out
  of the library. The manifests past the last 14 are deleted when a new one goes up.
- A changed file's old version is never deleted before its new one is up.
- **The brake:** when more than 10% of the songs and covers (and more than 20) are gone at once, nothing is deleted
  until the owner runs `sonus-server r2-allow-deletions`, which lets go only of what is gone by then. A disk not
  mounted for weeks does not empty the backup. Only items with no live row count (a replaced version of a song still
  in the library is not held), and the warning repeats daily while the brake holds.
- Other names in the bucket are left alone.

**Redirects (presigned links):**
- A link opens one object, for its one method (`GET` or `HEAD`), to anyone who holds it until it expires (1 hour by
  default, at most an hour more: links are signed on the hour). It carries no user name or password, and the object's
  name says nothing of the music.
- A link is made only after the request's sign-in and the user's right to the song or picture are checked, as for any
  request, only for a client that asks (`sonusMirror=1`), from where the owner allows (away from the home networks by
  default; the address is the one the gateway decides, so a client's own `X-Forwarded-For` counts only behind a
  trusted proxy), and only while the bucket answers.
- Only the file as it is, or a ready playback copy of it: a transcode is never sent there, and the ledger must have the
  file's current version.
- `SONUS_R2_HOME_NAME` makes the home's public addresses known by looking up the server's own name. Whoever could forge
  that answer could only change whether a client is sent to the bucket or served from here: sign-in and rights are
  checked the same either way. The addresses are not logged.
- The 302 says `Cache-Control: no-store` and `Referrer-Policy: no-referrer`.
- **Nothing logs a link, a signature or a key.** The request log writes the path only (never the query), errors carry
  S3's status and `<Code>` only, and every type that holds a key prints "(set)" in its Debug output (`Settings`,
  `Signer`; `S3` and `Mirror` have no Debug output at all). The tests keep every log line of their runs, at every
  level (the HTTP library's too), and search them for the keys, the signatures, `X-Amz-Credential` and the links
  (`tests/common/logs.rs`, in `tests/library.rs` and `tests/mirror.rs`). `SONUS_R2_ENDPOINT` with a user name or
  password is refused before any message repeats it.

**Restore** (`sonus-server r2-restore`): run by whoever runs the server, with its settings. It writes only inside the
folder it is given: each path from the manifest must be plain names (no `..`, root, drive or empty part), and a
folder that leads out through a link is refused. Downloads are checked against the listed size before they are put in
place.

**The cost of mistakes:** uploads are capped by the day's bytes (20 GB by default), by the rate and by the hours.
Failing files back off, and after 5 failures wait for the daily check. A refusal (401/403) stops everything until the
health check passes again.

## The playback library (renditions)

`src/renditions/`, protocol in `docs/protocol/renditions.md`. Pre-generates clean, seekable FLAC (1-second `SEEKTABLE`)
and Opus (256 / 160 / 96 kbps in Ogg) renditions plus EBU R128 loudness measurements in the server's own folder and
ledger (`sonus-renditions.db`), without touching original files or Navidrome's database.

**Off by default.** Unless `SONUS_RENDITIONS_ENABLED=true`, no background worker runs, `sonusRenditions` is not
advertised in `getOpenSubsonicExtensions`, and requests without `sonusQuality` execute the exact unchanged path.

**What runs.** Only the same ffmpeg binary resolved for on-demand transcoding (`FFmpegPath`, else `ffmpeg` on `PATH`),
started directly (never through a shell; on Unix probed at startup for `ionice -t -c 2 -n 7`, falling back to `ionice -c 2 -n 7`
for BusyBox/Alpine, then `nice -n 10`, or direct ffmpeg; on Windows created with `BELOW_NORMAL_PRIORITY_CLASS | CREATE_NO_WINDOW`). Arguments are completely fixed constants per tier; no
client input ever reaches ffmpeg. Source paths come from Navidrome's `media_file` + `library` rows, checked with
`inside_library`, and passed as `file:<absolute path>` with `-nostdin -protocol_whitelist file`.

**Expanded parser attack surface.** Unlike on-demand transcoding (which only invokes ffmpeg when a client requests a
transcoded stream), turning on `SONUS_RENDITIONS_ENABLED` causes background ffmpeg workers to automatically parse and
decode **every** file in the music library (including newly added or damaged files that no client has played). To bound
the blast radius of malformed library files: ffmpeg runs with fixed arguments, no shell, `-protocol_whitelist file` (so
no network URLs or playlist indirections can be opened), `-nostdin`, low CPU and I/O priority, bounded concurrency
(`SONUS_RENDITIONS_CONCURRENCY`, default 8, max 32), a 4 GiB per-output cap, a minimum free disk space guard
(`SONUS_RENDITIONS_MIN_FREE`, default 5 GB, pausing generation before the shared volume can fill and disrupt
`navidrome.db`), and `kill_on_drop`. While live on-demand transcodes are active, background concurrency throttles to 1;
when a client requests a pending song mid-batch, the worker stops dispatching the remainder of the current batch and puts
that song first on the next round (after already-in-flight jobs finish), with wakeups rate-limited and HEAD probes excluded.

**Stall timeout and runtime ceiling.** Each background ffmpeg invocation (encoding, EBU R128 loudness measurement, and
end-to-end decode verification) emits `-progress pipe:1`. The 120 s `STALL_TIMEOUT` resets only when parsed progress
strictly advances (`out_time_us`/`out_time_ms` or `total_size` increases, or `progress=end` arrives) or when the output
file grows on disk—stderr output and repeated unchanged heartbeats (emitted every 0.5 s by ffmpeg 7) do not refresh the
timer. Every job also has an absolute wall-clock ceiling (`max(3 × track duration + 5 min, 10 min)`, or 60 min when
duration is unknown). Legitimate long tracks run to completion while hung or runaway processes are killed. Non-deterministic
failures (process/wrapper errors, OOM kills, disk-full or I/O errors) retry with backoff up to 3 attempts instead of failing
permanently on attempt 1; permanently failed entries can be requeued with `sonus-server renditions-retry-failed`, and
are requeued once by themselves when a new server makes or checks renditions differently (the ledger's `recipe` note),
which also makes again the ready renditions the change touches (each replaced atomically when its new file is ready).

**Disk free-space FFI.** `available_disk_bytes` uses two narrow `#[allow(unsafe_code)]` platform FFI calls (`libc::statvfs`
on Unix and `GetDiskFreeSpaceExW` on Windows, with no pointer arithmetic beyond NUL-terminated paths and stack-allocated
out-parameters) so `SONUS_RENDITIONS_MIN_FREE` can pause generation before a shared volume fills.

**Files and names.** Rendition filenames are built strictly from validated `song_id` (ASCII letters, digits, `-`, `_`),
the 16-hex-digit file stamp version, and the fixed tier name (`<root>/<2-char shard>/<id>_<version>_<tier>.<ext>`): no
song title, original path, or client string ever enters a filename. Files are written to random `.part` paths,
fsynced, verified end-to-end (source decode errors flagged, full rendition decode check, duration diff <= 0.1 s, or
<= 1 s for a lossy source whose library duration is an estimate, non-zero verified length, and source stamp unchanged),
and atomically renamed into place.

**Deletions.** Same 7-day grace period and deletion brake (`SONUS_RENDITIONS_DELETE_BRAKE`, default `10%`, minimum 20
songs) as the R2 mirror: if a disk unmounts, renditions stay until the owner runs `sonus-server
renditions-allow-deletions`. Untracked orphan cleanup only touches regular (non-symlink) files at exact depth 2 whose
names strictly match `<song_id>_<16 lower hex>_<tier>.<ext>` in their expected shard directory, compared using the
platform's filesystem case rules, and obeys the same 7-day grace period and deletion brake. Startup `.part` cleanup
likewise inspects only exact depth-2 non-symlink worker `.part` filenames. Original files are never written or deleted.

**Endpoints and authorization.**
- `stream?sonusQuality=...`: runs after Subsonic authentication and `Viewer` library filtering, identical to `stream`.
  Invalid values answer Subsonic error `0`; unauthorized songs answer `70`.
- `getSonusRenditions`: behind Subsonic authentication, capped at 500 song IDs per request, filtered through
  `query::songs` so users only learn rendition/loudness metadata for songs in libraries granted to them.
- `getSonusLibraryHealth`: behind Subsonic authentication and restricted strictly to admins (`viewer.is_admin`);
  non-admins receive Subsonic error `50`. Issues are paginated (`limit` capped at 1000).

## Marks (`getSonusMarks`)

- `getSonusMarks`: behind Subsonic authentication; the signed-in user's own likes, ratings and plays only, of songs, albums and
  artists in libraries granted to them. The Connect message `marks` carries nothing and goes to that user's devices alone.

## The scanner and read-only comparison tool (phase 7, step 1)

`src/scanner/` (design: `docs/scanner.md`). Offline command-line subcommands only (`sonus-server scan-compare` and
`sonus-server inspect-tags`); not exposed over HTTP. The server's own scans of the live database are step 7e's (below).

- **Strictly read-only inputs.** `scan-compare` never writes to the music folder or to the input Navidrome database
  directory. When no `-wal` sidecar exists beside the input database, it opens the file via SQLite URI
  `mode=ro&immutable=1` with `PRAGMA query_only = ON`, so SQLite never creates `-shm`/`-wal` sidecars or touches file
  timestamps (safe on `:ro` container mounts). When a `-wal` sidecar exists, it copies the database and its `-wal`
  (never the live `-shm`) into a private temporary directory, checking both files' size and modification time, the
  database's change counter and the `-wal` header's checkpoint sequence and salts (bytes 12-24, which change when
  SQLite restarts the log even if size and time do not) before and after the copy (retried, then refused, if
  Navidrome wrote meanwhile), and opens that private copy with
  `query_only`, closing the handle before removing the directory. Either way the database must pass
  `PRAGMA quick_check` before it is compared. Safest is still to stop Navidrome or copy the database with
  `sqlite3 navidrome.db ".backup copy.db"` first. A symbolically linked or relative `--db` is resolved first, so the
  `-wal` beside the real file is the one found.
- **What is taken from the input database.** Besides the rows it compares, `scan-compare` reads, through the same
  read-only handle, the path, `birth_time` and `created_at` of every track in the library and the id and `created_at`
  of every album (Go writes these only on the first insert; the Rust result carries Go's text for each track and
  album Go has, `tempdb::go_insert_only_times`, `tempdb::go_album_created_at`). They are written only into the
  temporary database. Paths and times are read lossily (Go stores Linux names as bytes); a time that does not parse is
  not carried but reported as a warning about Go's database (its own section, raw values cut to 80 characters), and
  as a difference only where the row is compared: a track row Go marked missing (`missing = 1`) is not compared
  column by column, so its unreadable time shows only as the warning.
- **The temporary directory** must not be inside the input database's folder or the music folder (refused
  otherwise; point `TMPDIR`/`TEMP` elsewhere). The Rust scan result is written only there.
- **`--keep-temp-db`** is the only path the user names for writing: it is created with `create_new` (an existing
  file is an error, never deleted or overwritten) and refused when it is the input database or its
  `-wal`/`-shm`/`-journal`, or lies inside the input database's folder or the music folder, and on Windows when its
  name holds a `:` (`file.db:stream` would write an alternate data stream of an existing file). Its folder is
  resolved (junctions and symbolic links followed) before these checks, so they apply to where it leads.
- **A malformed file affects only itself.** Each file's tag reading runs under `catch_unwind` (the release profile
  keeps `panic = "unwind"`): a panic is recorded as that file's failure, by name, and a dead worker thread marks
  every file of its share failed instead of dropping them. A panic is counted apart from read errors and fails the
  run under both exit policies, even for a file Go has no row for; the warnings list the reading threads share is
  still read if a panic poisoned its lock. The ASF parser adds every untrusted length with `checked_add` and
  compares it with the bytes present before slicing.
- **Filesystem traversal boundary** (`src/scanner/walk.rs`). The walker canonicalizes the library root and skips any
  symbolic link whose resolved target escapes the library root, or whose canonical directory was already visited
  (preventing symlink loops). `.ndignore` markers and Navidrome's hidden/special-directory rules are honoured.
- **Pure-Rust parsing bounds** (`src/scanner/tags/`). Pure Rust with `#![deny(unsafe_code)]`; no C libraries and no
  FFmpeg invocations are used to read tags. Both `lofty` (`ParseOptions::max_allocation_bytes`) and the custom parsers
  for DFF, DSF, ASF/WMA, TAK, TTA, and trailing APEv2/ID3v1 enforce a 20 MiB per-allocation cap
  (`MAX_TAG_ALLOCATION`), a 4,096 chunk/object iteration cap (`MAX_CHUNKS`), checked offset arithmetic, and bounded
  reads, so malformed, truncated, 0-byte, or chunk-bomb files fail cleanly without panics or unbounded allocation.
  An ID3v2 tag over the cap (a DSD, MP3, FLAC, WAV or AIFF file with a huge cover), or one `lofty` refuses whole
  (a frame it cannot decode), is walked frame by frame: pictures that do not fit are skipped by seeking, never
  read, and reported; frames `lofty` cannot decode alone are left out and reported; the other frames are kept.
  For MP3, ADTS and FLAC, `lofty` then reads only the stream after the leading tag (a bounded window of the same
  file); for WAV and AIFF it reads the properties with its tag reading off.

## Scans into a copy (phase 7, steps 7b and 7c)

`sonus-server scan-copy`, `scan`, `scan-compare-copies` (`src/scanner/scancmd.rs`, `copydb.rs`, `write.rs`,
`dbcompare.rs`; `docs/scanner.md` §4.9, §4.10). Command line only; nothing in the server runs them. Full, quick and
selective scans go through the same guard; `Scanner.PurgeMissing` deletes missing tracks from the copy only.

- **Only a copy is ever written.** `scan-copy` reads its source as `scan-compare` reads its input (above) and copies
  it with SQLite's backup API into a file it creates (`create_new`: never over an existing file), outside the source's
  folder, never named `navidrome.db`, and marks it (`sonus_scan_copy`, holding the copy's own resolved path).
  `scan` refuses, before it writes anything: a file named `navidrome.db`; the database Navidrome is given
  (`ND_DBPATH`/`ND_DATAFOLDER`, the gateway's settings, Navidrome's own config file and a `--config` file, their
  `DataFolder`/`DbPath`); a database with a `-wal`, `-shm` or `-journal` beside it; one without the mark or whose mark names
  another path (a copy moved or restored elsewhere); a schema it does not know. It reads the mark through an
  immutable read-only handle, refuses a file with more than one name (Unix `nlink`), the same file as the live database
  or the copy's source (device and inode on Unix), and a copy beside a `navidrome.db`; then takes SQLite's exclusive lock
  and holds it for the scan. The lock is advisory: it refuses and keeps out WAL connections (Navidrome's pool, the
  gateway), not an idle rollback-journal connection, an `immutable=1` reader, SMB/NFS access or the same file reached by
  another path (Unraid's `/mnt/user` and `/mnt/cache-a`). The barrier is the name and the mark; path-prefix checks
  (not in the music folder, not in the source's folder) miss such aliases too. Never run `scan` in the production
  container.
- **What a scan refuses besides**: a copy inside `--music` (its sidecars would change the music folder; `scan-copy`
  never writes one there, nor its snapshot); a `--music`
  that is not the library's stored path (`--allow-other-music` to override); PID settings other than the stored ones
  (`--allow-pid-change`); a process timezone other than the one Go wrote its last scan time in (Go compares stored
  times as text). The name check applies to the path given and to where it resolves.
- **The music folder is only read** (the same walker and readers as `scan-compare`).
- **What Go's garbage collector would delete outside the database** (an artist's uploaded image file) is listed in
  the report, never deleted: those files belong to the server the copy came from.
- `scan-compare-copies` opens every database it compares through `ReadOnlyInputDb` (read-only, private snapshot when
  there is a `-wal`); its only writes are temporary `fts5vocab` tables in SQLite's temp schema.
- **Temporary files**: the private snapshot of a database with a `-wal` (`scan-copy`, `scan-compare-copies`) and SQLite's
  own temporary files during the scan go to the system temporary folder (`TMPDIR`, `TEMP` on Windows), never into an
  input's folder.


## The Rust scanner on the live database (phase 7, step 7e)

`SONUS_SCANNER=rust` (`src/scanner/control.rs`, `live.rs`, `library/scanning.rs`; `docs/scanner.md` §4.12). Off by
default (`go`: Navidrome scans, as before). Refused with `SONUS_NAVIDROME_URL`: only a Navidrome the gateway starts can
be kept from scanning.

- **Navidrome never scans beside it.** The gateway starts Navidrome with `ND_SCANNER_ENABLED=false`,
  `ND_SCANNER_SCHEDULE=0` and `ND_SCANNER_SCANONSTARTUP=false` (the environment outranks its config file): its folder
  watcher and its schedule do not start. Its start-up scans whatever `Scanner.Enabled` says when a migration asked for
  one, the PID settings changed, or a scan began and did not end: the gateway checks those before it starts Navidrome
  and has the Rust scanner do that scan first. Navidrome is never started while that is not done: when it cannot be
  (the music not mounted yet, a setting it refuses, a failed scan, a database not there yet or not at the schema this
  server knows), the reason is logged and it is tried again (after 5 s, doubling to 5 minutes), every request answered
  503 meanwhile. A resumed full scan holds start-up for the whole scan. The way out is to start once with
  `SONUS_SCANNER=go` (Navidrome then does that scan, or the migration). Navidrome is given the PIDs the Rust scanner
  resolved (`ND_PID_TRACK`, `ND_PID_ALBUM`), so the two never compute ids differently and its start-up never sees a PID
  change; an empty PID is Navidrome's default, as Navidrome reads it, and a scan is refused if one is still empty. A
  config file key spelled as Navidrome's variable (`ND_SCANNER_ENABLED = true`, `ND_PID_ALBUM = "…"`), which Navidrome
  takes over its environment, is refused at start, and so are scanner settings that cannot be read. Navidrome's start-up
  reads whether a scan is in progress while it begins to answer, so no scan starts in the first 10 s after it answers
  (one asked for is refused as unavailable; the watcher's changes wait). `SIGUSR1` to the container (the gateway) runs
  the Rust scanner's quick scan, and is dropped while the server is starting (never passed on to Navidrome with the Rust
  scanner); with Navidrome's scanner it is passed on to Navidrome, which quick-scans, as when
  Navidrome was the container (before step 7e it ended the gateway, and the container restarted); while Navidrome is
  stopping or has stopped it goes nowhere. What code cannot close: `SIGUSR1` sent to Navidrome's own process directly,
  and `navidrome scan` run in the container (don't).
- **Navidrome's own API cannot start its scanner.** Writes to `/api/library` (a library made, changed or deleted is
  scanned) and `DELETE /api/missing` are refused with 403 before they reach Navidrome, the path read as loosely as any
  router might (percent-decoded, without case, empty and `.` segments dropped, `..` taken back); Subsonic `startScan` and
  `getScanStatus` are answered here in every format (XML and JSONP too, which other methods leave to Navidrome), and
  whatever signs them in: a web session's `jwt` (which other methods leave to Navidrome) is checked here as Go checks
  it (the session secret, the user `u` names, the Subsonic audience, the token epoch), and a trusted proxy's user is
  answered as that user.
- **What a scan of the live database refuses** before it writes (`live::Live::open`): another schema, more than one
  library, the settings `scan` refuses (`PurgeMissing` Navidrome refuses, `PlaylistsPath`, another timezone), a library
  folder that is not there, SQLite's temporary folder inside the library, DFF tracks a Navidrome that does not read
  `.dff` would mark missing. A target must be a clean folder relative to the library, and is refused when Go's `LIKE`
  match (without case, `_` and `%` as wildcards) would stretch it to folders not under it: a selective scan marks every
  folder it matches and does not walk missing, and with `PurgeMissing` deletes their tracks.
- **Writes** beside Navidrome's own writers (WAL), the Rust side waiting up to 30 s for the lock: phase 1 commits one
  folder at a time, but the garbage collector's 11 steps are one transaction and so is `PurgeMissing`'s delete, as in
  Go; on a large library either can hold the write lock longer than the 15 s Navidrome's connections wait, and a
  Navidrome write (a star, a play count, the artwork worker) then fails with "database is locked" (Go's own scan does
  the same to them). To be measured at the switch-over rehearsal on the NAS. `ANALYZE` is left to Navidrome's process
  (the pending mark). One table of its own, `sonus_scan_state` (whether a Rust scan wrote folder
  hashes; Navidrome never reads it).
- **Files deleted outside the database**: the uploaded images of the artists the garbage collector purges
  (`<DataFolder>/artwork/artist/<name>`), through `maintenance::remove_artist_image`: a plain name directly in that
  folder, no link out. Nothing in the music folder is ever written.
- **The folder watcher** reads the library folder only (it follows no link; `.ndignore` files are never read through
  one); its queue is bounded (opens and closes never take a place in it), and an overflow is taken as lost changes (a
  quick scan of the library). The scan's walk reads a `.ndignore` within bounds and without blocking, and follows a link
  only to a plain file inside the library (Go follows any).
- **Playlist files** (Phase 4, step 7d): only regular files inside the library folder, opened without blocking, the file
  opened checked to be the one examined (device and inode), read within bounds.

## Secrets

- **Passwords are stored reversibly**, by Navidrome's design: Subsonic's token sign-in (`t` = md5(password ‖ salt))
  needs the password itself. AES-256-GCM with the key sha256(`PasswordEncryptionKey`); without that setting the key
  is Navidrome's public default, and the encryption only obscures. Anyone who reads the database file and the
  setting reads every password. This server changes none of that; it reads the same file with the same key.
- md5 and unsalted sha256 appear because the protocols define them (Subsonic tokens, the fork's API-key lookup hash
  of a 160-bit random key), not as password hashing.
- Comparisons of secrets are constant-time (`subtle`). Which user exists is still observable by timing (an unknown
  user answers before any decryption), as in Navidrome.
- The key, passwords, tokens and API keys are never logged: the request log has the path only; refusals log the user
  name and client address; `Shared`'s debug output masks the key. Credentials are removed before a request goes to
  Navidrome, so they are not in Navidrome's log either (checked: `gateway.test.mjs`).
- Credentials still travel in query strings from client to gateway (the Subsonic protocol); TLS is the proxy's job in
  front (the gateway refuses to start with Navidrome's TLS settings rather than serve plain HTTP unnoticed).

## The management API (`/sonus/v1`)

`src/admin/` (phase 6, step 1: skeleton, `GET /bootstrap`, `/me`, `/me/password`, and `/users*`; step 2: `/library`, `/scan`, `/missing*`, `/players*`, `/playlists*`, `/now-playing`, `/system`, `/config`, `/events`), and `src/scan.rs`; checked by `server/tests/admin.rs`, `tools/contract/admin-users.test.mjs` and `tools/contract/admin-step2.test.mjs`. Everything under `/sonus/v1` — unknown paths (404), wrong methods (405), and `OPTIONS` CORS preflights (204) — is answered locally by the Rust gateway and never forwarded to Navidrome.

- **Authentication and CSRF defence.** The caller is who the session token says and nobody else. Session tokens are the same HS256 JWTs verified by `src/jwt.rs` (`aud` must allow `native`; `sonus-2fa-setup` and `sonus-2fa-first-admin` setup tokens are rejected), read **only** from `X-ND-Authorization: Bearer <token>`: `Cookie: jwt=…` and `?jwt=…` are ignored, and so are a trusted proxy's user header (ExtAuth) and `DevAutoLoginUsername`. A proxy that signs its users in with Basic or a same-site cookie would otherwise lend its identity to a cross-site `text/plain` form whose body is valid JSON, and auto-login needs no credentials at all. Requests with a body must be `Content-Type: application/json` (no parameter, or `charset=utf-8`), else `415`; a signed-in route without a token whose signature and expiry check out is refused before its body is read. `Access-Control-Allow-Credentials: true` is never sent. Cross-site browser requests to `/sonus/v1` therefore carry no identity, and tokens never appear in URLs or access logs.
  - **The limit this sets.** A session token comes only from `/auth/login`, which always checks a user name and password: ExtAuth and auto-login identify callers on `/auth`'s signed-in routes, and no route hands out a token for them. A deployment that signs its users in at a proxy alone, whose users do not know a password (Navidrome gives them a generated one), cannot use `/sonus/v1`. Sonus's own deployment signs in with a password (and two-step verification) and is not affected; a route that trades a proxy's user for a token, with its own CSRF defence, is left for later (`docs/sonus-admin.md` 3.2).
  - **`/auth` since the review of 2026-12-21.** Its signed-in routes read the session token from `X-ND-Authorization` only (not `Cookie: jwt=…` nor `?jwt=…`). They still take a trusted proxy's user header and auto-login, as Navidrome's `Authenticator` does; a request signed in that way, not by a token, is refused (`403`, `from_another_site`) when the browser says a page on another site sent it (`Sec-Fetch-Site`, else `Origin`; see "The browser sign-in for apps"), on every signed-in route: such an identity needs no credentials from the browser at all where it is auto-login or a proxy that names users by their network, so a `fetch` with a preflight would otherwise do (the preflight's `Access-Control-Allow-Origin: *` allows it). It must also send a JSON body (`Content-Type: application/json`, no parameter but `charset=utf-8`; else `415`) to any route that changes something with a `POST`: a form, from a browser that does not say where it comes from, cannot. Before, behind a proxy that signs users in with Basic or a same-site cookie, or with auto-login, such a form could approve a device sign-in the attacker started for an account without two-step verification. `/api`, forwarded to Navidrome while the legacy UI is served, still takes them all.
- **Live privilege and revocation checks.** Every authenticated request re-reads the caller's row from SQLite (`id`, `user_name`, `is_admin`, `token_epoch`), found by the token's user id (`uid`) where it has one, by its name otherwise (so a token made before an admin renamed themself still names them, and a new user given the old name does not inherit it); `/auth` finds a token's user the same way. Authorization uses the database's live `is_admin` rather than the JWT's `adm` claim: an admin demoted in SQLite gets `403 forbidden` on their next admin call, and a deleted user or revoked `token_epoch` immediately gets `401`.
- **Sliding session renewal.** A response to a request that carried a verified token carries a refreshed HS256 JWT (good for `SessionTimeout`, with the caller's `user_name`, `is_admin` and `token_epoch` as read when the request was authenticated, and the token's own audience, as Navidrome's `JWTRefresher` keeps its claims) in the `X-ND-Authorization` response header (exposed via `Access-Control-Expose-Headers: X-ND-Authorization`). Nothing is renewed for a request without one. The web client keeps a renewal only when it is newer than the token it holds, by epoch and then by the second it was issued, which makes it unlikely that a slow answer from before a password change brings an old epoch back; a `401` forgets the session only when it answers the token in hand, and the account and admin pages send a request refused with a token of the same account since replaced once more, with the new one.
- **A fresh code for the dangerous operations.** The acting admin's own two-step verification code (or a recovery code) is required for: deleting a user, resetting someone else's password, making someone an admin (`PATCH {isAdmin:true}` on a non-admin), creating an admin, and issuing an enrolment code at creation; since 2026-12-21 (the owner's decision after the `/auth` review), taking another admin's role away and renaming an admin, oneself included (a stolen admin session could otherwise lock the real admin out, or rename them so that their sign-in and their apps' user name fail; a field sent with the value it has is no change); and, since 2026-12-01, every missing-file delete (below). It is sent in `X-Sonus-OTP` (a `DELETE` body may be dropped by a proxy) or as the body's `code`. The rules are `/auth`'s (`Auth::check_own_code`): an account with two-step verification must send a right one, an account without it (the policy `off`, or `optional` and not set up) is asked for none, and wrong codes count per account together with `/auth`'s, ten an hour. Under `required`, an admin without two-step verification is refused these operations (`403 two_factor_setup_required`): such a session comes from a sign-in before the policy became `required`, or outlived a reset of the admin's own two-step verification (a reset of one's own does not end the session that asked; another admin's reset does), and as sessions are renewed while in use it could otherwise skip codes for good. `/auth`'s own code checks (app passwords, device approval, an admin's reset and enrolment codes) refuse it too since the review of 2026-12-21 (before, a session from before the policy, or the lost phone's after a reset, made permanent app passwords and API keys, and an admin's reset someone else's second step, with no code), but for one thing: that admin can still make themself an enrolment code, or reset their own (with their account password, which a stolen session does not carry), and set up from the account page. A code is good once, so it is checked after everything else the request could be refused for (the input, that the target exists, that a name is free); only a change made between those checks and the write can spend a code on a refused request, and a target promoted, demoted or renamed in between is caught in the write's transaction, which then asks for the code. A missing or wrong code is answered `403` with `twoFactor: "code"` (`/auth` answers 401, which the web client takes for a lost session), too many `429`. An admin's own password goes through `PUT /me/password` with the current one; `PUT /users/{own id}/password` answers `403 use_me_password`, as Go's `validatePasswordChange` asks for the current password. While `/api` is still forwarded, the legacy UI changes any password without a code (above), so this protection is whole only once the legacy UI is retired.
- **Admin-only enforcement and lock-out guards.** Every `/sonus/v1/users*` route requires live `is_admin = 1` (checked by automated tests for plain users and freshly demoted admins), and each write reads the acting admin again inside its transaction, so one demoted or deleted while the request ran writes nothing. Admins cannot delete themselves (`cannot_delete_self`) or remove their own admin flag (`cannot_demote_self`); with those, there is always another admin, and `last_admin` remains as a second guard. Deleting a user runs in a single `BEGIN IMMEDIATE` transaction, cascades their rows (`user_library`, `player`, `sonus_*`, playlists, annotations), runs Navidrome's `cleanupPluginUserReferences` (the user leaves plugins' user lists, and a plugin left with none is disabled), and immediately closes any active Sonus Connect v2 WebSockets for that user (`Connect::disconnect_user`). A user created with an enrolment code gets it in the same transaction: both or neither.
- **User names.** Refused, never quietly changed, with spaces at either end, control characters, format characters (Unicode `Cf`, such as U+200B: `root` with one appended would read as `root`), other characters that show as nothing (the combining grapheme joiner, variation selectors, the Mongolian free variation selectors, the Khmer inherent vowels, Hangul fillers, the braille blank, line and paragraph separators), or spaces other than the ordinary one (U+00A0, U+3000 and the like: `john`, U+00A0, `smith` reads as `john smith`); kept as sent otherwise. Refusing the variation selectors also refuses an emoji with its presentation selector (`❤️` is U+2764 U+FE0F) and ideographic variation sequences. `/auth/createAdmin` (the first admin) and the forwarded `/api` do not check them.
- **Self profile and password edits.** Non-admin `PATCH /me` and `PUT /me/password` obey `EnableUserEditing` (`403 user_editing_disabled` when off); admins may always edit their own profile. `PUT /me/password` verifies `currentPassword` in constant time (except Navidrome's `__NAVIDROME_AUTOGEN__` external-auth placeholder), seals the new password with Navidrome's AES-256-GCM key (`Keys::seal`), and atomically runs `UPDATE user SET password = ?, updated_at = ?, token_epoch = token_epoch + 1 WHERE id = ? RETURNING token_epoch` in one statement so earlier sessions are revoked without race conditions. Admin password resets (`PUT /users/{id}/password`) bump the target's `token_epoch` without altering the admin's own epoch. Passwords are never returned in any response.
- **Step 2: who may do what.** Every step 2 route but the players' requires live `is_admin = 1`; players are anyone's own (`GET /players` lists the caller's alone, `?userId=` of someone else's is `403`; a change or delete of someone else's player is `403`, of none `404`) and an admin's every one. The ownership is part of the `UPDATE`/`DELETE` statement itself (Navidrome's `updateOwned`/`deleteOwned`), so there is no check-then-write gap. A body field a route does not write (`path`, `userId`, `transcodingId`, `rules`, ...) is refused with `400`, never ignored. A player's transcoding is only cleared (`transcoding_id = ''`, `max_bit_rate = 0`), never set (decision 4). Each write is logged (who, what, which fields; never a token, password or code) and told to the open admin event streams.
- **Scan control talks to Navidrome as an admin, on the loopback only.** `GoScanController` (`src/scan.rs`) calls `http://127.0.0.1:<port>{BaseURL}/rest/startScan` and `/rest/getScanStatus` with the gateway's own user header (the one Navidrome believes and only the gateway sets; see "The one new power"), naming the admin who asked (`startScan`) or, for its background polls, the admin with the smallest id. A name the header cannot carry (control characters, spaces at its ends) is not sent: the request fails instead. `/sonus/v1/scan` checks a target before Navidrome hears of it: a whole number above 0 for the library, which must exist; the folder relative to the library (no leading separator or drive, no `..`, no control characters, at most 4096 characters, at most 100 targets). Navidrome checks the user's access again. Navidrome registers a player for these requests (client `sonus-admin`, one per admin), which the admin's player list hides and cannot change; and, as for any Subsonic request, keeps that admin's `last_access_at` fresh, and the player's `last_seen`: each poll, and each `GET /scan`, `GET /system`, event stream opened and missing-file delete (they ask for the scan's status) is a request as the admin with the smallest id whose name a header carries, whoever made it (a scan start, as the admin who asked). It polls only while an admin page listens or a scan it started runs (1 s while scanning, 15 s otherwise, none when idle and unwatched). `/sonus/v1` exists only when the gateway runs Navidrome itself, on 127.0.0.1 (with `SONUS_NAVIDROME_URL` everything passes through and nothing here is answered). The status check and `startScan` are one step (a lock): two requests here never both start. A scan Navidrome's folder watcher begins in the moment between them makes Go drop the request, in its log only, as for its old UI; Go's answer cannot tell whose scan runs (it records the type after the scan starts, and turns a quick scan into a full one after an interrupted full scan), so that one is answered 202 like the scan it joined. Only an admin's player with client `sonus-admin` and no user agent (what these requests register) is hidden: anyone else calling their client that still shows.
- **Missing files and the clean-up after them.** Every missing-file delete (one, some by id, all) takes the acting admin's own code, as the five operations above (the owner's decision, 2026-12-01: same rules; in `X-Sonus-OTP` or the body's `code`; checked last, after the body, the scan and the target (a song that is not missing is `404`); refused under `required` to an admin without two-step verification; wrong codes counted with `/auth`'s). With the code on "all" only, a stolen session could list the missing files and delete them by id, 500 at a time, 60 times a minute. Ids that name no missing file are not refused: the code is taken and the clean-up runs (`{ deleted: 0 }`, as Navidrome's `DELETE /api/missing?id=`); a single delete whose target is not a missing file is `404`, its code not spent (unless it stopped being missing between that check and the delete, a scan bringing it back: then the code is spent, the clean-up runs, and the answer is still `404`). While `/api` is still forwarded this protection is not whole: Navidrome's own `DELETE /api/missing` (all of them without an id) takes no code and does not look at scans, so it waits for the legacy UI's retirement, as the password rule above. While a scan runs, every delete is refused (`409 scan_in_progress`), and when scan control cannot say (Navidrome not answering, during a restart; or there is none) too (`503 upstream_unavailable`): the scan marks files missing in one phase and brings moved ones back under their old ids in the next, so a delete in between loses their history (Navidrome's own `/api` does not check at all). A scan is asked of Navidrome (its memory) and of the library rows (Go's `ScanInProgress`: `last_scan_started_at` not Go's zero time, which `ScanBegin` sets and `ScanEnd` clears): an interrupted scan (a restart, a failure before its end), which Go resumes at its next start, leaves Navidrome's memory idle and shows in the rows only. The rows are looked at again inside the delete's write transaction, so a scan begun after the first check (`ScanBegin` is a write too) comes either before the delete, which then refuses (`409`, its code spent), or after it. The acting admin is read again inside the delete's transaction. Only rows with `missing = 1` are ever deleted (`DELETE ... WHERE missing = 1 AND id IN (...)`; a song that is there, named by id, stays: a single `DELETE` of it answers `404`, `{ ids }` answers with how many went), at most 500 ids a request, or all of them. Then Navidrome's `SQLStore.GC`, step by step as Go runs it (`src/admin/maintenance.rs`), and in the background its stats refresh (artists' counters, the affected albums recomputed from their remaining tracks). The GC removes uploaded artist images of purged artists only when the stored name is a plain file name and the file's real path is directly inside `{DataFolder}/artwork/artist` (no `..`, separators, drive, links out, directories); Go removes whatever path the name makes. A playlist delete removes its uploaded cover the same way, inside `{DataFolder}/artwork/playlist`, after the row is gone.
- **Playlists.** The admin's view writes Navidrome's `playlist` table as its REST adapter does: only `public`/`sync` changing writes those columns alone and leaves `updated_at`; a name, comment or owner writes the whole row back and recounts. `sync` is refused for a playlist with no file, an owner who does not exist is refused, and a smart playlist's name, comment and owner change as Go's `Put` writes them (its counters, which the evaluation owns, and its rules left as stored; a playlist whose rules Navidrome cannot read is not changed: `409 unreadable_rules`). The M3U8 export is Go's text, its `Content-Disposition` Go's (the name sanitized, control and bidirectional control characters dropped, cut to 255 bytes, an ASCII fallback and `filename*` for the rest; Go also turns accented letters into plain ones in the ASCII fallback, which this drops instead), `Cache-Control: no-store`.
- **The settings page shows no secret.** `GET /config` lists a fixed set of settings, each with its value and where it came from (default, file, command line, environment). `PasswordEncryptionKey` and the R2 mirror's account, bucket and keys are never kept by the server for it nor shown: only that they are set (`value: null`, `sensitive: true`, `configured`). The gateway's random user header is not among them.
- **The admin event stream.** `GET /sonus/v1/events` is server-sent events, read with `fetch()` and the token in `X-ND-Authorization` like any request (never `?jwt=`, which `EventSource` would need), admins only, rate-limited as a read. At most 8 streams per user and 64 in all (`429 too_many_streams`). A stream lives no longer than the session it opened with (renewed by its answer: `SessionTimeout`). Every 60 s the user is read again (there, an admin, the same `token_epoch`) and the session's time checked; a database error at that check leaves the stream open until the next one. Deleting, demoting or resetting the password of a user through `/sonus/v1`, or their own password change there, sends `sessionRevoked` to their streams at once and ends them; the same changes made through Go's `/api` or through `/auth` (two-step verification set up or reset bumps the epoch too) are seen at the 60 s check, and any epoch change is reported as `password_changed`. A stream that fell behind may miss the immediate signal (it is told to `resync`), and is then ended by the check: at most 60 s later. A client that stops reading has its stream's sends wait at most 30 s each before the stream ends; a peer that is alive but never reads holds its place until the session ends; one gone without closing the connection (a laptop shut) holds it until TCP gives up resending the heartbeat it never acknowledged (about 15 minutes with Linux's defaults, `tcp_retries2`) or the session ends. TCP keepalive (60 s idle, then probes every 15 s) frees connections that send nothing; a stream is never idle that long, and the kernel's `TCP_USER_TIMEOUT`, which would bound it, would also drop a paused player whose buffers are full, so it is not set. At shutdown every stream ends. `Cache-Control: no-store, no-transform` and `X-Accel-Buffering: no`, so proxies neither keep nor hold it.
- **Input, body, SQL, and rate limits.** JSON bodies are capped at 64 KiB (`413 payload_too_large`) with a 10 s read timeout (`408 request_timeout`). Pagination (`limit` 1..=200, `offset >= 0`), sort keys (mapped strictly through a static whitelist to constant SQL expressions), and search strings (`q`, parameterized with `%`/`_`/`\` escaped for `LIKE … ESCAPE '\'`) never interpolate user text into SQL. Per-IP limits (via `trust.rs`, IPv6 `/64`): 240 reads/min, 60 writes/min, and `AuthRequestLimit`/`AuthWindowLength` on `PUT /me/password`. Every response carries `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `X-Frame-Options`, and `Referrer-Policy: same-origin`.

## The web client served here, and retiring the legacy UI

`src/web.rs` (docs/sonus-admin.md 7 and 8, phase 6 step 4). The web client is served on the server's own origin from
`SONUS_WEB_DIR` (the image's `/app/web`); Navidrome's own interface stays at `/app/` until `SONUS_RETIRE_LEGACY_UI`.

- **A wrong `SONUS_WEB_DIR` does not stop the server** (the owner's decision, 2026-12-02). A folder that is not
  there or has no `index.html` is logged at start, and the web client's paths answer `404` ("Web client not
  available"); `/rest`, `/auth`, `/sonus/v1`, Connect, the playback library and `/app/` go on. With the switch below on,
  the server does not start without the web client.
- **Only these paths, and only files.** `{BaseURL}/`, `/index.html`, `/config.js` (made here) and the files under
  `/src/`, `/vendor/` and `/assets/`; GET and HEAD only (`405`). Every other path is untouched: it goes where it went
  before (Navidrome, `/auth`, `/sonus/v1`, Connect). A file's path is plain pieces only (letters, digits, `-`, `_`, `.`;
  none empty, none beginning with a dot: no `..`, no hidden file, no `%`, `\`, NUL or control character, so no encoded
  escape either), ends in a known type (no `.md`, `.map`, no file without one), and once resolved (links followed)
  is a plain file inside its folder; otherwise `404`. There is no directory listing and no fallback to the page. A link
  out of the folder is no file (tested on Unix). The folder is read-only to the server's code: nothing here writes.
- **What the browser is told.** Every answer here: `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`,
  `X-Frame-Options` as `HTTPHeaders.FrameOptions` (default `DENY`), and a Content-Security-Policy: scripts from the
  origin only (no inline script, no `eval`), styles from the origin plus inline ones (the kit sets style attributes),
  images from the origin, `data:` and `blob:`; audio and fetches also over `https:` (the R2 mirror's redirects),
  WebSockets (`ws:`, `wss:`: Sonus Connect); no plugins (`object-src 'none'`), `base-uri 'self'`, and
  `frame-ancestors 'self'` for `SAMEORIGIN`, `'none'` for anything else (an `ALLOW-FROM`, which browsers ignore,
  frames nowhere), and `form-action 'self'`. HSTS is not sent: HTTPS, and its `Strict-Transport-Security`, are the
  reverse proxy's in front: the gateway speaks plain HTTP only (`TLSCert`/`TLSKey` stop it at start). `config.js` is
  `no-store`, the rest `no-cache` with an ETag, so a browser never runs a mix of two versions' modules. The page keeps its web session in memory (api/sonus.js), never in a
  cookie or the address, as before; its Subsonic sign-in (`sonus.login`: a token and salt, or an API key) is in
  `localStorage`, as it always was, which the next point is about.
- **One origin with the old interface, while it is served.** `/` (this web client), `/app/` (Navidrome's interface)
  and Navidrome's `/share/…` pages are one origin. Script running on any of them can read the others' `localStorage`:
  this client's `sonus.login` (a working Subsonic token and salt, or an API key) and the old interface's admin token.
  Before phase 6 step 4 this client lived on an origin of its own. The policy above covers only what `web.rs` serves,
  not Navidrome's pages. `SONUS_RETIRE_LEGACY_UI` takes `/app/` and everything under `/share` off the origin, the
  share pages (whose bundle Navidrome serves from `/share/*` itself) and the public pictures under `/share/img/`
  alike (the owner's decision, 2026-12-02). While the switch is off, all of it is one origin, as above. This is for the
  independent security review before the switch is turned on.
- **`config.js`** carries the base path only (`BaseURL`, the owner's setting), JSON-escaped; no secret, nothing from a
  request.
- **The browser sign-in's link** (`verificationPath`) is `{BaseURL}/#/device?code=…`, the web client's approval
  page (decision 2), while the web client is served; without it, the old interface's `{BaseURL}/app/#/device?code=…`.
  The sign-in page keeps the link only when it is http(s) on the server's own origin; another site, a `javascript:` or
  a `//host` path from a hostile server gives way to `{server}/#/device?code=…` (it matters for a web client hosted
  apart, signing in to someone else's server). Nothing else changed in that flow; the page asks for the account
  password and a code as the old one did.
- **`SONUS_RETIRE_LEGACY_UI=true`** takes Navidrome's interface and its REST API off the network: `{BaseURL}/api` and
  everything under it answers `404` here, whatever the method, and never reaches Navidrome (so its `/api` sign-in, its
  JWT checks, its unchecked `DELETE /api/missing` and password changes without a code are gone with it: the
  "whole only once the legacy UI is retired" notes above become whole); `{BaseURL}/app` and `/app/` redirect to
  `{BaseURL}/`, anything else under `/app/` is `404`. The share pages go with it (the owner's decision, 2026-12-02:
  sharing was cut in decision 1, and the pages share the origin): `{BaseURL}/share` and everything under it answers
  `404` (`{"error":"Sharing retired","code":"not_found"}`): the page and its bundle, its `m3u`, its stream
  (`/share/s/`), downloads (`/share/d/`), and Navidrome's public pictures (`/share/img/`). So the `artistImageUrl`
  links in Subsonic answers (this server's, `src/library/links.rs`, and Navidrome's, with `getArtistInfo*`'s and
  `getAlbumInfo*`'s pictures) lead nowhere then: third-party clients show no artist picture from them; Sonus's own
  clients do not use them. A refusal, so the path is also read as another server might read it, decoded and with
  `//`, `.` and `..` resolved: `//api/user`, `/%61pi/user`, `/rest/../api/song` or `/%73hare/x` do not pass either
  (Navidrome's router reads a path as it came or, when it came encoded the standard way, decoded with its `.` and `..`
  left as they are; the switch reads it all three ways). The base is read the same three ways, so a `BaseURL` that
  needs encoding (`/música`, which browsers send as `/m%C3%BAsica`) or an ASCII one sent with encoded letters
  (`/m%75sic`) does not let a retired path through either. It needs the web client served (the server will not start
  without it: `/app/` would otherwise send browsers to Navidrome's `/`, which sends them back). `/rest`, Connect, the
  scanner and scan control (which use `/rest`) are untouched. It changes no data: `false` and a restart bring the old
  interface back. The old interface's service worker (scoped to `/app/`) stays in browsers that had it; it asks the
  network first and gets the redirect. `/auth`'s own exposure to other sites' forms was reviewed with the switch
  (2026-12-21; see the management API's section, "`/auth` since the review").

## The database

- Opened read-write. Written: an app password's `last_used_at`/`last_used_by` (as Navidrome notes it), a user's
  `last_access_at` for `tokenInfo` and for the library's reads answered here, and `last_login_at` at a web sign-in, at start the key hash of app passwords made
  before API keys existed, the first admin and `/sonus/v1` user management writes (`user` and `user_library` rows, matching Navidrome's columns, AES-256-GCM sealed passwords, local timestamps, and atomic `token_epoch` increments), the `/sonus/v1` step 2 writes (the library's name; players' `report_real_path` and an old transcoding cleared; playlists' flags, name, comment and owner, and their deletion; missing files deleted and Navidrome's GC and stats refresh after them, column for column as Go writes them), and the fork's own tables
  (`sonus_two_factor`, `sonus_recovery_code`, `sonus_app_password`, `sonus_enrolment_code`). Each write is one short `BEGIN IMMEDIATE`
  transaction; every statement is parameterized.
- Two tables of the server's own, made at the first start and written by nobody else: `sonus_server_schema` and
  `sonus_connect_session` (a user's Connect session, as JSON). Sonus Connect reads `media_file`, `user` and
  `user_library` and writes only its own table. What it stores came from the user's own devices and is read back as
  data: parsed as JSON, checked for shape and size, and a row that does not pass starts an empty session.
- The library's reads (above) read `album`, `media_file`, `artist`, `library_artist`, `annotation`, `bookmark`,
  `item_artwork`, `album_tags`, `tag`, `playlist`, `playlist_tracks`, `playqueue`, the three FTS5 tables, `library`,
  `user`, `user_library` and `player`, and write none of them but `player` (a request's player, as Navidrome registers it: above). The library's
  writes (above) write `annotation` (the
  user's own rows), the `average_rating` of `media_file`, `album`, `artist` and `playlist`, `playqueue` (the user's
  own row), `playlist` and `playlist_tracks` (the user's own playlists, an admin's: any), `artwork_queue` (a changed
  playlist's cover, a cover to be looked for) and `scrobbles` (the user's own plays), and read `radio` to find an id as Navidrome does and
  `player.scrobble_enabled` for a stopped playback. Covers read `item_artwork` and `artwork`, and files:
  the pictures Navidrome's state names, its image store and its cache of resized pictures. Streams read `media_file`
  and `library` as `getSong` does, `player.max_bit_rate` and `transcoding_id`, `transcoding` (a player's row, and a format's command and default bit
  rate), and a song's file (above). Nothing is written there either; the only files written are the transcoding
  cache's, in its own folder.
- No change to Navidrome's schema, ever, and no VACUUM; the schema is checked at start and the server refuses any
  other. The server's own tables are additive (`CREATE TABLE IF NOT EXISTS`); a `sonus_connect_session` row refers to
  its user (`ON DELETE CASCADE`), which adds one indexed lookup to Navidrome's deleting of a user and nothing else.
- Until that check has passed, sign-in requests and everything under `/auth` are answered 503: they are neither
  checked against an unknown schema nor handed to Navidrome with their credentials.
- **The start-up probe.** Navidrome settles its password encryption lazily, at its first use of the user store: when
  `PasswordEncryptionKey` is set and it has not noted that key yet (a new database, or a key newly set), it
  re-encrypts every password it finds, assuming the default key, and keeps using the default key if that fails. A
  first admin written here before that moment was sealed with the configured key and became unreadable to Navidrome
  (found by `auth-routes.test.mjs`). So at start, before anything is answered here, the gateway sends Navidrome one
  Subsonic sign-in as nobody (`sonus-server-start-probe`, a random password), which makes Navidrome open its user
  store. It shows in Navidrome's log as one invalid login per start, from 127.0.0.1.
- SQLite is the bundled copy (rusqlite), not the image's: its version is this crate's `Cargo.lock`.

## The answers given here

- On `/rest`: errors, `tokenInfo`, and the library's reads (their own section above), in Navidrome's bytes. Reflected input: the `callback` of a JSONP answer, accepted only
  when it matches Navidrome's own pattern (`^[a-zA-Z_$][a-zA-Z0-9_$.]*$`), else a JSON error; the missing parameter's
  name, which is one of three constants; the user name in `tokenInfo`, from the database, escaped as Go's JSON and XML
  encoders escape it.
- Under `/auth`: JSON built from values, never by pasting text; what comes from a request and goes back out is the
  user's own name, app password names and the app's `client`/`device` (cut to 40 and 64 characters), inside JSON
  strings. The web UI renders them as text. Its JSON answers carry `Cache-Control: no-store` (sessions, secrets,
  recovery codes, app passwords and API keys are in them).
- The headers Navidrome's middlewares add: `X-Content-Type-Options: nosniff`, `X-Frame-Options`, `Referrer-Policy`,
  `Permissions-Policy`, and CORS open to every origin without credentials (`Access-Control-Allow-Origin: *`), as
  Navidrome has it for the whole server.

## Denial of service

- A form is read into memory before it is checked, up to 10 MiB (Navidrome's own limit), by anyone, signed in or not.
  Many at once cost memory: as in Navidrome, and bounded per request. Under `/auth` at most 8 KB is read.
- A body to `/api` or `/jellyfin` declared over 4 MiB is refused; the gateway then reads and discards up to 32 MiB of
  it, for at most 10 s, so the client receives the 413 instead of a reset connection.
- The `/auth` rate limiter keeps one small count per address seen in the last two windows.
- Each sign-in check is a blocking database task (a few indexed reads, AES-GCM over a few short strings). A flood of
  requests queues on tokio's blocking pool; nothing here caps the total, as nothing does in Navidrome.
- A slow client is cut after 30 s without complete headers (phase 0). Request bodies and responses stream.
- Sonus Connect's limits per connection and per user are in its section above: only signed-in users reach them.
- `getOpenSubsonicExtensions` (no sign-in) is read whole from Navidrome before it is answered, up to 1 MiB (it is a
  few hundred bytes).

## Where the gateway knowingly differs from Navidrome

`README.md`, "Sign-ins" and "The `/auth` routes", list them: constant-time comparison; an undecryptable password
matches nothing; both keys tried for passwords; a user name that is not UTF-8 refused here; a malformed
`Content-Type` answered after the sign-in check instead of before; the gateway's own sign-in answers uncompressed; key hashes
filled at start; one first admin when several are asked for at once; the QR code's pixels; a simpler title-casing of
the first admin's display name; 413 for a body cut off at the limit; and, since the security review, the rules that
ask for more than Navidrome did: no header signs anyone in unless one is named, sessions end when two-step
verification is turned on, an enrolment code for a first set-up, a verification code to allow an app, make an
app password or reset a user, and no account password on the API where two-step verification is required. None widens what signs in: each either refuses more or changes nothing about who is
accepted, except the second key, which only opens what was sealed with the public default key, and the app password
a sign-in may ask for, which that sign-in's own password and code would have got in a second request.

## Without Navidrome

With `SONUS_NAVIDROME=off` (phase 8, `docs/navidrome-retirement.md`; `README.md`, "Without Navidrome") there is one process and
one opinion about every request. The gateway holds no client to ask anybody else with (`gateway/alone.rs`).

**What goes, and takes its risks with it**

- **The user header** ("The one new power", above): nobody is told who the user is, so there is no header to forge and no second
  port on 127.0.0.1 for another process in the container to knock at. A user no header can carry signs in as any other.
- **The second door**: no Navidrome compares a password, a token or a key any more, with a limiter of its own, on any path.
  What it alone decided is refused: a web session's token on `/rest` (`jwt=`: 40, and not counted as a failed sign-in, since
  nothing was guessed), a query or form Go's parser refuses (error 0), a user a proxy names (the server does not start with
  `ExtAuth.UserHeader`; the header is removed from requests as before).
- **Navidrome's interface and API** (`/app`, `/api`, `/share`): as with `SONUS_RETIRE_LEGACY_UI=true`, which cannot be turned
  off here. The web client has its origin to itself. `/jellyfin` is an unknown path: 404.
- **Two servers reading one request differently**: the parameters are still read by Go's rules, but only once.

**What is this server's alone now**

- **The session secret and the secret of public links** (`JWTSecret`, `JWTPublicSecret`): made by this server when they are missing, from the
  system's random numbers, and sealed as Navidrome seals them. The key is settled first (next point), so one that still cannot
  be opened is damaged: then another is made, as Navidrome does, which signs everybody out.
- **Which key the passwords are sealed with** (`PasswordsEncryptedKey`, a hash of the key's hash): noted or compared at every
  start, and what counts is whether the passwords open. With a key that was changed or taken away, so that they do not, the server does
  not start and changes nothing (Navidrome went on and made new secrets). A key set for the first time has the passwords and the
  secrets sealed anew with it, all in one transaction. Without the note, a later start with Navidrome would take the passwords for ones
  sealed with the built-in key and spoil them.
- **Making a database.** Whoever comes first to a server without users becomes its admin, as with Navidrome. So an empty one is
  made only in a data folder that is there and shows no trace of a server before it: a wrong path in a template, or a disk that is not
  mounted, would otherwise put a new server, open to its first visitor, in the place of the owner's. (A folder that is
  there and empty cannot be told from a new server's: the disk's mount point is one. Nothing but the empty library shows it then.)
- **Every authorization check**: what a user may see and change was Navidrome's to decide for what it answered. What
  is left of that is answered here, by the checks in the sections above, or not at all (a Subsonic error, before anything
  is read or written). A write asked for in XML or JSONP is refused before it is done.
- **The database's structure.** It is taken over (one row of this server's own) only when it is the frozen Navidrome's to the letter, and
  only a program that has the file to itself changes it (`src/schema`); in this step nothing changes it.
- **Files deleted**: pictures nobody uses, in `<DataFolder>/artwork/hashed` ("Finding covers"), and a deleted playlist's or
  artist's uploaded picture.
- **Requests to the outside**: Deezer's three hosts and its picture servers, as described above, now also for covers in the background. Nothing
  else: no usage statistics, no Last.fm or ListenBrainz, no plugins.

**Settings that promised safety.** The server does not start with one that it cannot keep (`README.md`, "What stops a start"): a proxy's
sign-in, backups nobody would make, TLS, a first admin nobody would create, not running as root. The others that do nothing any more are
named in the log by name only: a value can be a key or a password.

**The new command.** `sonus-server reset-password` sets a user's password from the server's command line, as Navidrome's `user edit`
did. Whoever can run it can read and write the database file and the key anyway, so it asks for no credentials. The password is not
an argument (process lists and the shell's history show those); it is sealed as the web's reset seals it, and ends the
user's web sessions.

**On the way back** (`SONUS_NAVIDROME=on` again) everything above this section holds again as it stands; the secrets are the same, so sessions go on.

## Running in front of a Navidrome it did not start

With `SONUS_NAVIDROME_URL` the gateway checks nothing, answers nothing under `/auth` and writes no user header of its
own: that Navidrome has its own settings and database, and the gateway cannot know it believes the header from the
gateway alone. Everything passes through, as in phase 0; only the 4 MiB limit on bodies to `/api` applies.

## Not covered by tests

- The library's reads: a cache entry Navidrome removes or rewrites while this server reads it (Navidrome marks an
  entry complete only when it is whole, and that mark is required; a removal in between fails the read, and the
  request goes to Navidrome); an artist with a picture against the real Navidrome (unit and integration tests only);
  settings other than the defaults against the real Navidrome (unit and integration tests
  only); a scan writing while lists are read; a database of production's size; `ReportRealPath` answered here against
  the real Navidrome (Linux only: the checks ran on Windows, where such requests go to Navidrome).

- The image and Linux builds are built by CI, not run by these tests; the checks ran on Windows. (The image is started
  once with Navidrome and once without: `ci/smoke.sh`.)
- `BaseURL` with a path in front of the real Navidrome (tested with the fake one).
- Concurrency under load: the limiters' and the database's behaviour with hundreds of simultaneous sign-ins.
- `EnableGravatar` and `DevAutoLoginUsername` against the real Navidrome; the QR code read by a real authenticator
  app; session tokens across a `PasswordEncryptionKey` change.
- A database written by Navidrome while the gateway writes (both use WAL and a 15 s busy timeout; not stress-tested).
- Sonus Connect: many users or devices at once, a device that stops reading (the outbox's limit is reasoned, not
  tested), a flood of messages from one device, a proxy in front of the WebSocket, the real clients against this
  server, and the 30 s ping and 75 s timeout at their real lengths.
