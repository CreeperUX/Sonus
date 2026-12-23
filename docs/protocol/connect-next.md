# Sonus Connect version 2: the next additions

Status: design, 2026-12-23, reviewed once by a reader who had not written it (his points are taken in). What `docs/experience/README.md` (section 14, K3 to K5, and fault B19) needs from the server.
Each part is folded into `connect.md` when it is, and this file goes.

**Rules for all of it**

- Version 2 stays version 2. Everything is an optional field or a message that a client asks for. An old client on a new
  server and a new client on an old server work as today.
- `welcome` says what the server does, in `can`. Part 4 adds `marks` there, and a client that wants it says so in `hello`: `"can": ["marks"]`.
- The stored session keeps every field the server before this writes, so that going back to the image before still finds it.
- The reference (`tools/demo-server/connect-session.mjs`) and the shared vectors come first, then the Rust server.

Parts 1 (songs told apart by their place, K3) and 2 (the server arranges albums and folders, B19) are built and in `connect.md`.

Part 3 (the server counts a play, K4) is built and in `connect.md`, Plays. It is simpler than it was designed: every play has a number,
and a device says how long it sounded in which play.

## 4. Likes and plays from elsewhere (K5)

Today a client reads the library again only when the number of songs changed, so a like given on the phone shows on the computer
after a restart.

- **`getSonusMarks`** (a Subsonic method, extension `sonusMarks` version 1): everything the user liked, rated or played.

  ```json
  { "sonusMarks": { "tag": "9f2c…",
      "song":   [ { "id": "…", "starred": "2026-12-23T10:00:00Z", "userRating": 4, "playCount": 7, "played": "…" } ],
      "album":  [ … ], "artist": [ … ] } }
  ```

  Fields as in `getSong` and left out when empty; only songs (not radio stations), albums and artists the user may see. `tag` stands
  for the content and is worked out from the rows each time: Navidrome and the scanner write marks, too. With the parameter `tag`
  equal to it the answer is `{ "tag": "…", "same": true }`. What a client knows and the answer does not list has no mark any more.
- **`marks`** (server → client), to every connected device of the user that asked for it: `{ "type": "marks", "song": [ … ], … }` with
  the items that changed, in the same shape (only `id`: it has no mark left). Changes within a second are one message; the last
  change is always announced. Without lists it means "ask `getSonusMarks`": after a scan that changed something, to everyone.
- A client asks `getSonusMarks` with its tag on every `welcome`, on coming to the front after a minute (rule L1), and when `marks` says
  so. It leaves an item alone while its own request about it is under way, and drops an answer (and asks again) when a `marks` came or
  an own change was made after it had asked.
- Playlists are left as they are: read again on coming to the front.

## 5. Order of work

1. ~~Reference, vectors, server: parts 1 and 2.~~
2. ~~Reference, vectors, server: part 3.~~
3. Server: part 4.
4. The clients take up each part in the releases that bring them in line with the specification.
