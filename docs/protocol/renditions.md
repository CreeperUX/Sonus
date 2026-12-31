# Sonus Playback Library (Renditions) Protocol

Status: specification, 2026-11-28 (`sonusRenditions` version 1). Design background: `docs/streaming-renditions.md`.

The server pre-generates clean, seekable playback renditions of the library into its own folder and SQLite ledger (`sonus-renditions.db`), leaving the original files and Navidrome's database untouched. Requests without `sonusQuality` are completely unchanged byte for byte.

## 1. Capability Discovery

When the playback library is enabled (`SONUS_RENDITIONS_ENABLED=true`), `getOpenSubsonicExtensions` includes:

```json
{ "name": "sonusRenditions", "versions": [1] }
```

When the playback library is disabled (default), `sonusRenditions` is not advertised and `getOpenSubsonicExtensions` is unchanged.

## 2. Streaming by Quality Tier (`stream` / `stream.view`)

### Query Parameter

| Parameter | Values | Meaning |
|---|---|---|
| `sonusQuality` | `lossless` | Lossless FLAC rendition (preserving source sample rate and 16/24-bit depth; DSD converted to 88.2 kHz / 24-bit PCM FLAC) with a 1-second `SEEKTABLE`. For lossy originals (e.g. MP3), serves the original file without re-encoding. |
| | `veryHigh` | Opus 256 kbps (Ogg container) for lossless originals; original file for lossy originals. |
| | `high` | Opus 160 kbps (Ogg container) for both lossless and lossy originals. |
| | `normal` | Opus 96 kbps (Ogg container) for both lossless and lossy originals. |
| | `original` | Always serves the original source file as-is, ignoring rendition tiers and player transcoding overrides. |

- When `sonusQuality` is omitted, the request executes the existing Subsonic `stream` behavior unchanged.
- When `sonusQuality` names an invalid value, the server responds with Subsonic error `0` (`invalid parameter 'sonusQuality'`).
- When the requested rendition is not ready yet (still generating, failed health check, or feature disabled), the server transparently falls back to the existing raw/on-demand transcoding path: it honours any client-supplied `format`/`maxBitRate`, transcodes pending lossy tiers (`veryHigh`/`high`/`normal`) on the fly to that tier's bit rate, and serves/transcodes client-unplayable lossy sources (e.g. WMA/MPC) via `high` Opus or on-the-fly transcoding instead of returning an unplayable raw file.
- All `sonusQuality` responses emit a strong `ETag` distinguishing each representation:
  - ready rendition: `"<source-version>-<tier>-<rendition-version>"`
  - original file: `"<source-version>-original"`
  - live transcode: `"<source-version>-tx-<12-hex-param-hash>"` (hashes format, bit rate, sample rate, bit depth, channels, `timeOffset`, whether it is an Opus downmix of a source with more than two channels, and what it is transcoded from: the original, or the ready rendition's own version). `sonusQuality` transcodes run ffmpeg bit-exact, so the same request from the same source gives the same bytes on every run, as a strong ETag promises.
  Ready renditions, original files, and completed cached transcodes without `timeOffset` support HTTP `Range` (`Accept-Ranges: bytes`), `HEAD`, `If-Range` (strong ETag only; HTTP-date `If-Range` is treated as mismatch on `sonusQuality` URLs so representations are never spliced), `If-Match`, `If-None-Match`, and date preconditions. Uncached live transcodes, and every transcode with `timeOffset > 0` (never answered from the transcoding cache), emit `Accept-Ranges: none`, answer `HEAD` directly without spawning ffmpeg, and honor `If-Match` / `If-None-Match`.
- `timeOffset`: when `timeOffset > 0` is supplied on a `sonusQuality` request (and `ffmpeg` is available), the server live-transcodes from `-ss <timeOffset>` and responds with `X-Sonus-Quality: transcode` and `Accept-Ranges: none` (even if a pre-generated rendition is already ready), so a client that began playing a pending live transcode never restarts from `0:00` if the rendition finishes before a seek. Such a stream starts at the offset: seek it by asking again with another `timeOffset`, never with `Range`. Clients should omit `timeOffset` and seek with HTTP `Range` requests whenever a seekable rendition or original is available. Requests without `sonusQuality` keep the exact legacy behavior unchanged.
  - **Not always honored**: when ffmpeg fails before its first byte, when the server's transcoding slots are full and the request is not for JSON, or when a custom transcoding command is configured, the request is handed to Navidrome, which answers it as an old client's: without `X-Sonus-*` headers, the original from `0:00` (with ranges) when it does not transcode, or its own transcode at the offset (without ranges) when the request carries `format=` or a transcoding command applies. A client must not take a reply without `X-Sonus-Quality: transcode` for one that started at the offset unless it cannot seek: when it accepts ranges it starts at `0:00`, so seek it with `Range` to the position wanted.
- Lossless classification of `.m4a` / `.mp4` files: when Navidrome's `media_file.codec` is populated (e.g. `alac` vs `aac`) or `probe_data` contains a `"codec"` (requires `DevEnableMediaFileProbe` in Navidrome), that codec is authoritative. When both are empty, the server falls back to `bit_rate >= 400` kbps, which may classify high-bitrate multichannel AAC (`>= 400` kbps) as lossless or very quiet/mono ALAC (`< 400` kbps) as lossy.
- Opus renditions are always served with `Content-Type: audio/ogg` (not `audio/opus`) so browsers (`HTMLAudioElement`), ExoPlayer, and native clients all accept them uniformly.
- Channels: `sonusQuality` Opus, renditions and live transcodes alike, is mono or stereo. A source with more than two channels (a 5.1 FLAC) is downmixed with the ITU matrix at unity gain, in float, the same downmix a client would make of the lossless tier, so its loudness stays close to the song's stored loudness, resampled to 48 kHz and followed by a limiter (−1.5 dBFS sample peak, 5 ms attack, 50 ms release, no make-up gain, latency compensated) that only acts where the downmix would pass it. Opus encoding itself can then overshoot that by a dB or two at lower bit rates, as it does for any loud stereo master: on the owner's library the limited surround songs' Opus peaked at −0.7 / −0.3 / +0.4 dBTP at most (veryHigh / high / normal), against +1.9 / +2.7 / +4.2 for 40 random stereo songs. A downmix that never reaches the limit is unchanged. The `lossless` tier keeps every channel at its level.

- The R2 mirror (`docs/r2-mirror.md`): a request with `sonusMirror=1` from outside the home may be answered `302 Found` with a presigned link to the same bytes in the bucket: a ready rendition of any tier, or an original. The `302` itself carries the `X-Sonus-*` headers below, for the bucket's answer has none, and its ETag is the bucket's own. For `lossless`, such a client is given a FLAC source of at most 24 bits as it is (`X-Sonus-Quality: original`), from the bucket or from the server, instead of its rendition: the samples are the same. A request with an `If-Range` that names the original or the rendition goes on with that one, at home or not and whatever its `sonusMirror`; so a client that began a FLAC with its original, for its rendition was not ready, goes on with the original, too. A client that cannot send `If-Range` asks for `sonusQuality=original` itself. When a connection to the bucket is lost, ask the server again with the same URL (without the bucket's validator), check that the new answer has the same strong ETag, and go on with `Range`; `sonusMirror=0` when that does not help.

### Response Headers

When `sonusQuality` is present on a `stream` response served by this server, the following response headers describe what was actually sent (and are exposed via `Access-Control-Expose-Headers`):

| Header | Example values | Description |
|---|---|---|
| `X-Sonus-Quality` | `lossless`, `veryHigh`, `high`, `normal`, `original`, `transcode` | Actual tier delivered (`original` when a lossy source is served directly for `lossless`/`veryHigh`, or when `sonusQuality=original`, or on raw fallback). |
| `X-Sonus-Format` | `flac`, `opus`, `mp3`, `wav`, … | Actual audio format/codec delivered. |
| `X-Sonus-Sample-Rate` | `96000`, `48000`, `44100` | Sample rate in Hz (omitted if unknown). |
| `X-Sonus-Bit-Depth` | `24`, `16` | Bits per sample for lossless PCM/FLAC streams (omitted for lossy formats or if unknown). |
| `X-Sonus-Bit-Rate` | `256`, `160`, `96`, `320`, `2840` | Bit rate in kbps (nominal tier bit rate for Opus renditions; average bit rate for FLAC/original; omitted if unknown). |

## 3. Read-Only Query Endpoints

Both endpoints are Subsonic protected methods (`/rest/<name>` and `/rest/<name>.view`), authenticated through the standard Subsonic sign-in check, and respond in standard Subsonic JSON envelope format.

### `getSonusRenditions`

Returns available ready renditions and EBU R128 loudness measurements for one or more songs visible to the signed-in user.

**Parameters**
- `id` (required, repeatable; up to 500 IDs per request): song ID(s). Songs that do not exist or belong to a library not granted to the signed-in user are silently omitted.

**Response**
```json
{
  "subsonic-response": {
    "status": "ok",
    "version": "1.16.1",
    "type": "navidrome",
    "serverVersion": "...",
    "openSubsonic": true,
    "sonusRenditions": {
      "enabled": true,
      "songs": [
        {
          "id": "song-1",
          "sourceFormat": "flac",
          "sourceLossless": true,
          "sourceSampleRate": 96000,
          "sourceBitDepth": 24,
          "sourceBitRate": 2910,
          "loudness": {
            "trackLufs": -10.6,
            "trackPeak": 0.912,
            "albumLufs": -11.2,
            "albumPeak": 0.985
          },
          "renditions": [
            {
              "tier": "lossless",
              "format": "flac",
              "sampleRate": 96000,
              "bitDepth": 24,
              "channels": 2,
              "totalSamples": 17280000,
              "bitRate": 3666,
              "fileSize": 82500000
            },
            {
              "tier": "veryHigh",
              "format": "opus",
              "sampleRate": 48000,
              "channels": 2,
              "totalSamples": 8640000,
              "bitRate": 256,
              "fileSize": 6100000
            }
          ]
        }
      ]
    }
  }
}
```

- `loudness` is omitted when neither track nor album EBU R128 loudness has been measured yet. `trackPeak` and `albumPeak` are linear true-peak amplitudes (`1.0` = `0 dBFS`).
- `renditions` lists only `ready` renditions for the source file's current on-disk version.
- When the playback library is disabled, returns `"enabled": false` and `"songs": []`.

### `getSonusLibraryHealth`

Admin-only endpoint returning playback library progress counts and the health-check issue list: permanently failed items (`"state": "failed"`, e.g. songs whose source failed decoding or whose rendition duration differed from the source by more than 0.1 s, or 1 s for a lossy source, whose duration in the library is an estimate) and playable renditions generated with non-fatal source warnings (`"state": "warning"`, e.g. trailing garbage in an MP3).

**Authorization**
- Requires an admin user. Non-admin users receive Subsonic error `50` (`User is not authorized for the given operation`).

**Parameters**
- `limit` (optional, integer, default `200`, max `1000`): maximum number of issues returned.
- `offset` (optional, integer, default `0`): pagination offset.

**Response**
```json
{
  "subsonic-response": {
    "status": "ok",
    "version": "1.16.1",
    "type": "navidrome",
    "serverVersion": "...",
    "openSubsonic": true,
    "sonusLibraryHealth": {
      "enabled": true,
      "counts": {
        "ready": 4800,
        "pending": 12,
        "failed": 2,
        "deleting": 0
      },
      "totalIssues": 2,
      "issues": [
        {
          "songId": "song-bad",
          "title": "Broken Track",
          "artist": "Artist",
          "album": "Album",
          "tier": "lossless",
          "state": "failed",
          "health": "decode check failed: ...",
          "failures": 3
        }
      ]
    }
  }
}
```
