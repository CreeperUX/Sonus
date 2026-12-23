# Sonus Connect version 2: the next additions

Status: design, 2026-12-23, reviewed once by a reader who had not written it (his points are taken in). What `docs/experience/README.md` (section 14, K3 to K5, and fault B19) needs from the server.
Each part is folded into `connect.md` when it is, and this file goes.

**Rules for all of it**

- Version 2 stays version 2. Everything is an optional field or a message that a client asks for. An old client on a new
  server and a new client on an old server work as today.
- A client says in `hello` what it wants: `"can": ["marks", "counts"]`. The server answers in `welcome` with the ones it does:
  `"can": ["arrange", "startIndex", "marks", "counts"]` (the first two are there already and need no asking). A server without the field does none.
- The stored session keeps every field the server before this writes, so that going back to the image before still finds it.
- The reference (`tools/demo-server/connect-session.mjs`) and the shared vectors come first, then the Rust server.

Parts 1 (songs told apart by their place, K3) and 2 (the server arranges albums and folders, B19) are built and in `connect.md`.

## 3. The server counts a play (K4, decision D2)

A song counts as played once **half of it, or 4 minutes if that is less, was really heard**. Today each client decides by the
position, so dragging past the half counts, and a song handed from one device to another can count twice or not at all.

**What was heard, the device says.** A device with `counts` puts `heardMs` into every report and into `resume` (there with the `key` it is
about): how long that entry made sound here since the last report that said so. Seeks, stalls and pauses are thereby out of it, and a
gap in the connection is in it: reports kept while the connection was down keep theirs, and one that replaces another takes over its
`heardMs`. The server adds it to the current entry's `heardMs` when the key is the current entry's, also for a report it
otherwise refuses as late.

**When it counts.** At the threshold the server writes the play (the song, its album, its artists, the history, as `scrobble` does)
with the time the song first made sound, and sets `counted`. Only a play that was written sets it. The length is the library's;
where the library has none, the position at `ended`, or else 4 minutes decide.

**When it starts anew.** Whenever the queue moves to a song: `next`, `previous` to a song, `jump`, `playContext`, `ended`, `failed`,
whatever the entry's key (a new list may begin with the same key). Not at a seek, a pause, a transfer, a `resume`, or going back to
the start with `previous`: a counted song that is heard again after that is still one play.

**Old clients beside new ones.** While a device without `counts` is active, or was during this entry, a `scrobble` with
`submission=true` for the current song from a Sonus client of this user *is* the entry's play: written if `counted` is not set, and
then sets it; otherwise answered ok and not written. Other apps' `scrobble`s are written as today.

**Written together.** The room keeps the play to be written until it is, in one transaction with the session's row. `heardMs`,
`counted` and the time of the first sound are part of the stored session, and a change of them alone is a reason to store it.

**The client.** Unless the latest `welcome` had `counts` in its `can`, a client counts for itself as today, by what was heard. With it, it
no longer sends `submission=true`, with one exception: it returns after the session has moved on (its reports are then dropped), and
a song had passed the threshold during the gap. It still says "now playing" (`submission=false`).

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
2. Reference, vectors, server: part 3. The write itself is outside the pure session: the session says "count this song", the room
   does it.
3. Server: part 4.
4. The clients take up each part in the releases that bring them in line with the specification.
