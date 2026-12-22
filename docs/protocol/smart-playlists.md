# Sonus smart playlists: the rules

Status: 2026-12-22 (`sonusSmartPlaylists` version 1). How they are filled: `server/README.md`, "Smart playlists". Design: `docs/navidrome-retirement.md`, 3.7.

A smart playlist's songs are picked by rules. For playing it is a playlist like any other: `getPlaylists`, `getPlaylist`, `readonly: true`, with a `validUntil`. This document adds what a client needs to show, try out and save the rules. Clients that do not know it lose nothing.

## 1. Capability discovery

```json
{ "name": "sonusSmartPlaylists", "versions": [1] }
```

in `getOpenSubsonicExtensions`. The three methods below are Subsonic methods under `/rest/`: signed in as any other (an app password or an API key too), by GET or by form post (rules can be long: post them), with or without `.view`. They always answer in JSON.

## 2. The rules

The text of a JSON object, as in a `.nsp` file (without its `name`, `comment` and `public`) and in the server's database:

```json
{
  "all": [
    { "contains": { "genre": "Jazz" } },
    { "any": [{ "is": { "loved": true } }, { "gt": { "playcount": 5 } }] },
    { "inTheLast": { "dateadded": 90 } }
  ],
  "sort": "-dateadded,album,discnumber,tracknumber",
  "limit": 50
}
```

- `all` or `any` at the top, not both, with at least one rule. Each rule is one operator with one field; `all` and `any` can be nested.
- Operators: `is`, `isNot`, `gt`, `lt`, `contains`, `notContains`, `startsWith`, `endsWith`, `inTheRange` (`[least, most]`), `before`, `after` (`YYYY-MM-DD`), `inTheLast`, `notInTheLast` (days; never counts as not), `isMissing`, `isPresent` (`true`), `inPlaylist`, `notInPlaylist` (`{ "id": "…" }`).
- Fields: the song's own (`title`, `album`, `year`, `duration` in seconds, `bitrate`, `samplerate`, `filetype`, `filepath`, …), the user's (`loved`, `playcount`, `lastplayed`, `dateloved`, `rating`, …), artists by role (`artist`, `albumartist`, `composer`, …) and the tags the server reads (`genre`, `mood`, …). The tables are in `server/src/library/smart.rs`.
- `sort`: fields separated by commas, `-` before one for descending; `order: "desc"` turns them all round; `random`. Without it: the title.
- `limit`, or `limitPercent`; `offset` with a limit; `refreshDelay` (`"1h30m"`): how long the songs are good for.

A client that does not know a rule keeps it as it is.

## 3. `getSonusSmartPlaylist`

`id`: a smart playlist the user sees (their own or a public one; an admin: any).

```json
"sonusSmartPlaylist": {
  "id": "…", "name": "Late jazz", "comment": "", "public": false, "owner": "alice",
  "editable": true,
  "rules": "{\"all\":[…]}",
  "problem": "there is no field \"nonsense\""
}
```

- `rules` is text: the client parses it. It may be rules no one can read (then `problem` says so).
- `editable`: `saveSonusSmartPlaylist` takes this user's changes. If not, `readOnly` says why: `owner` (somebody else's, for an admin too) or `file` (it follows a `.nsp` file on the server, which the next scan reads again).
- `problem`, for the owner only: why the server cannot follow the rules. The playlist keeps the songs it had.

## 4. `previewSonusSmartPlaylist`

What rules would pick now, for the signed-in user. Nothing is saved (the user's own smart playlists that the rules name are filled first when that is due, as `getPlaylist` would; not those that need the songs of the one at `id`, which count with what they hold). A client that no longer wants the answer closes the request: the server stops looking. A user's requests to try out and save are answered one after the other.

| Parameter | |
|---|---|
| `rules` | the rules, as text |
| `id` | the smart playlist they are for, when there is one: it counts as empty in its own rules |

```json
"sonusSmartPreview": { "songCount": 812, "duration": 195630, "songId": ["…", "…"] }
```

`songCount` and `duration` (seconds) are of every song picked; `songId` is the first 500, in order. Songs whose file is gone are not among them. With `sort: "random"` every answer has another order.

## 5. `saveSonusSmartPlaylist`

| Parameter | |
|---|---|
| `id` | the playlist to change; without it a new one is made |
| `name` | needed for a new one |
| `comment`, `public` (`true` or `false`) | what is not given stays |
| `rules` | always needed |

Rules and songs are saved together, or not at all. The answer is that of `getSonusSmartPlaylist`; `getPlaylist` then has the songs. A new name alone goes through `updatePlaylist`; `deletePlaylist` deletes it. Changing its songs by hand (`updatePlaylist`, `createPlaylist` with `playlistId`) is refused (50).

## 6. Errors

Subsonic errors. Those with code 0 are told apart by their text, which does not change within version 1:

| Code | Message | |
|---|---|---|
| 0 | `the rules cannot be followed: …` | what is wrong, in English |
| 0 | `the rules take too long` | looking the songs up is stopped after 10 seconds (the playlists they name have 10 of their own before that) |
| 0 | `the server is busy: try again in a moment` | others are trying rules out, or the database is being written |
| 0 | `not a smart playlist` | |
| 0 | `the smart playlist could not be read or written` | the server's log says why |
| 0 | `'rules' is longer than 102400 bytes` (`name`, `comment` likewise), `'public' is true or false` | |
| 10 | `missing parameter: '…'` | |
| 50 | `this smart playlist follows a file` | |
| 50 | `User is not authorized for the given operation` | somebody else's |
| 70 | `data not found` | |
