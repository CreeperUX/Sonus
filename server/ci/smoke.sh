#!/usr/bin/env bash
# The image's smoke test (.github/workflows/server.yml): the built image, started for real, makes the playback library
# for two generated FLACs, one stereo and one 5.1: all eight renditions ready, none failed, the 5.1 song's Opus tiers
# stereo (true peak held by the downmix's limiter) and its lossless tier six channels, loudness measured. It runs on
# pull requests and again
# before every publish (the weekly rebuild takes a new Navidrome/Alpine base: an Alpine tool that changed would show
# here before `latest` is pushed). All of it twice, each on a data folder of its own: as the image runs by default, with
# Navidrome behind the server, and without it (SONUS_NAVIDROME=off), where the server makes the database, scans and finds
# the covers itself. The containers listen on 127.0.0.1 only; the admin password is a throwaway. A request that fails
# inside a wait loop is simply tried again on the next round.
# usage: server/ci/smoke.sh <image>
set -euo pipefail
IMAGE="${1:?usage: smoke.sh <image>}"
C="curl --max-time 10"
WORK="${RUNNER_TEMP:-/tmp}/sonus-smoke"
rm -rf "$WORK"
ALBUM="CI/Smoke" # its folder in the library
mkdir -p "$WORK/music/$ALBUM"
chmod 777 "$WORK/music/$ALBUM"

# A real 2-second 44.1 kHz / 16-bit FLAC, made with the image's own ffmpeg
docker run --rm --entrypoint ffmpeg \
  -v "$WORK/music:/music" \
  "$IMAGE" \
  -y -f lavfi -i sine=frequency=440:sample_rate=44100:duration=2 \
  -metadata title="CI Smoke" -metadata artist="CI" -metadata album="Smoke" \
  -c:a flac -sample_fmt s16 "/music/$ALBUM/01-smoke.flac"

# A 2-second 48 kHz / 16-bit six-channel FLAC, a different tone in every channel. ffmpeg reads a six-channel FLAC as
# 5.1(side), which libopus's default mapping rejects: the Opus tiers must downmix it (the NAS trial had 22 such songs).
docker run --rm --entrypoint ffmpeg \
  -v "$WORK/music:/music" \
  "$IMAGE" \
  -y -f lavfi -i 'aevalsrc=0.45*sin(2*PI*440*t)|0.45*sin(2*PI*550*t)|0.45*sin(2*PI*660*t)|0.2*sin(2*PI*60*t)|0.45*sin(2*PI*770*t)|0.45*sin(2*PI*880*t):s=48000:d=2:c=5.1(side)' \
  -metadata title="CI Surround" -metadata artist="CI" -metadata album="Smoke" \
  -c:a flac -sample_fmt s16 "/music/$ALBUM/02-surround.flac"

# Their album's cover
docker run --rm --entrypoint ffmpeg -v "$WORK/music:/music" "$IMAGE" -y -f lavfi -i color=c=teal:s=64x64 -frames:v 1 "/music/$ALBUM/cover.png"

CONTAINERS=()
cleanup() {
  for ID in "${CONTAINERS[@]}"; do
    echo "=== Container logs ($ID) ==="
    docker logs "$ID" || true
    docker rm -f "$ID" >/dev/null 2>&1 || true
  done
}
trap cleanup EXIT

# The image started on an empty data folder, with Navidrome (on) or without it (off), until everything works.
smoke() { # <on|off> <port>
  local MODE="$1" URL="http://127.0.0.1:$2" DATA="$WORK/data-$1" CID
  echo "=== SONUS_NAVIDROME=$MODE ==="
  mkdir -p "$DATA"
  chmod 777 "$DATA"
  CID=$(docker run -d \
    -p "127.0.0.1:$2:4533" \
    -v "$WORK/music:/music:ro" \
    -v "$DATA:/data" \
    -e "SONUS_NAVIDROME=$MODE" \
    -e SONUS_RENDITIONS_ENABLED=true \
    -e SONUS_RENDITIONS_CONCURRENCY=4 \
    -e SONUS_RENDITIONS_MIN_FREE=100MB \
    -e SONUS_LOG=info,sonus_server::renditions=debug \
    -e ND_DATAFOLDER=/data \
    -e ND_MUSICFOLDER=/music \
    -e ND_SONUS_TWOFACTOR=off \
    -e ND_ENABLEINSIGHTSCOLLECTOR=false \
    -e ND_SCANNER_WATCHERWAIT=0 \
    -e ND_LASTFM_ENABLED=false \
    -e ND_LISTENBRAINZ_ENABLED=false \
    -e ND_DEEZER_ENABLED=false \
    "$IMAGE")
  CONTAINERS+=("$CID")

  local PASS="ciSmokePass12345" CREATED=0 CODE
  for i in $(seq 1 60); do
    if [ "$($C -s -o /dev/null -w '%{http_code}' "$URL/ping" || true)" = "200" ]; then
      CODE=$($C -s -o /dev/null -w '%{http_code}' -X POST "$URL/auth/createAdmin" \
        -H 'Content-Type: application/json' \
        -d "{\"username\":\"ciadmin\",\"password\":\"$PASS\"}" || true)
      if [ "$CODE" = "200" ] || [ "$CODE" = "201" ]; then
        CREATED=1
        break
      fi
      echo "Waiting for createAdmin readiness (http=$CODE)..."
    fi
    sleep 1
  done
  test "$CREATED" -eq 1

  # The web client inside the image (docs/sonus-admin.md 7): the page at /, a config.js made for this server, the security
  # headers, its modules and icons, the approval page's link pointing at it; Navidrome's own interface still at /app/, while
  # there is one
  $C -sf -D "$WORK/web-headers" -o "$WORK/index.html" "$URL/"
  grep -q '<script type="module" src="./src/app.js">' "$WORK/index.html"
  grep -qi '^content-security-policy:.*frame-ancestors' "$WORK/web-headers"
  grep -qi '^x-content-type-options: nosniff' "$WORK/web-headers"
  grep -qi '^cache-control: no-cache' "$WORK/web-headers"
  $C -sf "$URL/config.js" | grep -q "server: 'same-origin'"
  test "$($C -s -o /dev/null -w '%{http_code}' "$URL/src/app.js")" = "200"
  test "$($C -s -o /dev/null -w '%{http_code}' "$URL/vendor/creeperux-gui/ui/index.js")" = "200"
  test "$($C -s -o /dev/null -w '%{http_code}' "$URL/assets/icon-32.png")" = "200"
  test "$($C --path-as-is -s -o /dev/null -w '%{http_code}' "$URL/src/../../../etc/passwd")" = "404"
  if [ "$MODE" = on ]; then
    test "$($C -s -o /dev/null -w '%{http_code}' "$URL/app/")" = "200"
  else
    test "$($C -s -o /dev/null -w '%{http_code} %{redirect_url}' "$URL/app/")" = "302 $URL/"
  fi
  $C -sf -X POST "$URL/auth/device/start" -H 'Content-Type: application/json' -d '{"client":"ci","device":"smoke"}' \
    | jq -e '.verificationPath | startswith("/#/device?code=")' >/dev/null
  echo "The web client is served"

  # Who runs in the container: Navidrome beside the server, or the server alone
  docker top "$CID" -eo pid,args > "$WORK/processes.txt"
  cat "$WORK/processes.txt"
  grep -q '/app/sonus-server' "$WORK/processes.txt"
  if [ "$MODE" = on ]; then
    grep -q '/app/navidrome' "$WORK/processes.txt"
  elif grep -qi navidrome "$WORK/processes.txt"; then
    echo "ERROR: Navidrome runs with SONUS_NAVIDROME=off" >&2
    return 1
  fi

  local SALT="smoke123" TOK AUTH
  TOK=$(printf '%s%s' "$PASS" "$SALT" | md5sum | awk '{print $1}')
  AUTH="u=ciadmin&t=$TOK&s=$SALT&v=1.16.1&c=ci&f=json"

  # Wait until the gateway has opened the database and turned sonusRenditions on
  local EXT_READY=0
  for i in $(seq 1 60); do
    if $C -sf "$URL/rest/getOpenSubsonicExtensions.view?$AUTH" | jq -e '.["subsonic-response"].openSubsonicExtensions[] | select(.name == "sonusRenditions")' >/dev/null 2>&1; then
      EXT_READY=1
      break
    fi
    sleep 1
  done
  test "$EXT_READY" -eq 1

  # The scan. (Without Navidrome the first one comes by itself, as Navidrome's does; asking for another meanwhile does no harm)
  $C -sf "$URL/rest/startScan.view?$AUTH" >/dev/null
  local CNT=0
  for i in $(seq 1 60); do
    CNT=$($C -sf "$URL/rest/getScanStatus.view?$AUTH" | jq -r '.["subsonic-response"].scanStatus.count // 0' || echo 0)
    if [ "$CNT" -ge 2 ]; then
      echo "Scanned count=$CNT"
      break
    fi
    sleep 1
  done
  test "$CNT" -ge 2

  local READY=0 FAILED=0 PENDING HEALTH
  for i in $(seq 1 90); do
    HEALTH=$($C -sf "$URL/rest/getSonusLibraryHealth.view?$AUTH" || echo '{}')
    READY=$(echo "$HEALTH" | jq -r '.["subsonic-response"].sonusLibraryHealth.counts.ready // 0')
    FAILED=$(echo "$HEALTH" | jq -r '.["subsonic-response"].sonusLibraryHealth.counts.failed // 0')
    PENDING=$(echo "$HEALTH" | jq -r '.["subsonic-response"].sonusLibraryHealth.counts.pending // 0')
    if [ "$FAILED" -gt 0 ]; then
      echo "ERROR: rendition failed inside the image: $HEALTH" >&2
      return 1
    fi
    if [ "$READY" -ge 8 ] && [ "$PENDING" -eq 0 ]; then
      echo "Renditions ready inside the image: $HEALTH"
      break
    fi
    sleep 1
  done

  test "$READY" -eq 8
  test "$FAILED" -eq 0
  local SONGS SONG_ID SURROUND_ID SURROUND CHANNELS OPUS PEAK HAS_LOUD INFO
  SONGS=$($C -sf "$URL/rest/search3.view?$AUTH&query=&songCount=10&albumCount=0&artistCount=0")
  SONG_ID=$(echo "$SONGS" | jq -r '.["subsonic-response"].searchResult3.song[] | select(.title == "CI Smoke") | .id')
  SURROUND_ID=$(echo "$SONGS" | jq -r '.["subsonic-response"].searchResult3.song[] | select(.title == "CI Surround") | .id')
  test -n "$SONG_ID"
  test -n "$SURROUND_ID"
  # The 5.1 song: lossless keeps its six channels, the three Opus tiers are stereo
  SURROUND=$($C -sf "$URL/rest/getSonusRenditions.view?$AUTH&id=$SURROUND_ID")
  echo "5.1 song's renditions: $SURROUND"
  CHANNELS=$(echo "$SURROUND" | jq -r '[.["subsonic-response"].sonusRenditions.songs[0].renditions[] | "\(.tier)=\(.channels)"] | sort | join(" ")')
  test "$CHANNELS" = "high=2 lossless=6 normal=2 veryHigh=2"
  # ... and held under about -1 dBTP by the downmix's limiter: its unity-gain downmix peaks near +0.3 dBTP
  OPUS=$(docker run --rm --entrypoint sh -v "$DATA:/data:ro" "$IMAGE" -c "ls /data/sonus-renditions/*/${SURROUND_ID}_*_high.*" | head -1 || true)
  PEAK=$(docker run --rm --entrypoint ffmpeg -v "$DATA:/data:ro" "$IMAGE" -nostdin -nostats -i "$OPUS" -af ebur128=peak=true -f null - 2>&1 \
    | grep -A2 "True peak" | awk '/Peak:/ {print $2}' || true)
  echo "5.1 song's high Opus ($OPUS): true peak $PEAK dBFS"
  awk -v p="$PEAK" 'BEGIN { exit !(p != "" && p + 0 <= -0.8) }'
  HAS_LOUD=""
  for i in $(seq 1 30); do
    INFO=$($C -sf "$URL/rest/getSonusRenditions.view?$AUTH&id=$SONG_ID" || echo '{}')
    HAS_LOUD=$(echo "$INFO" | jq -r '.["subsonic-response"].sonusRenditions.songs[0].loudness.trackLufs // empty')
    if [ -n "$HAS_LOUD" ]; then
      echo "Loudness measured inside the image: $INFO"
      break
    fi
    sleep 1
  done
  test -n "$HAS_LOUD"

  # A song's own file, whole, and the album's cover: noted under its hash, and the picture itself
  $C -sf -o "$WORK/stream.flac" "$URL/rest/stream.view?$AUTH&id=$SONG_ID"
  cmp "$WORK/stream.flac" "$WORK/music/$ALBUM/01-smoke.flac"
  local ALBUM_ID COVER=""
  ALBUM_ID=$(echo "$SONGS" | jq -r '.["subsonic-response"].searchResult3.song[] | select(.title == "CI Smoke") | .albumId')
  for i in $(seq 1 60); do
    COVER=$($C -sf "$URL/rest/getAlbum.view?$AUTH&id=$ALBUM_ID" | jq -r '.["subsonic-response"].album.coverArt // empty' || true)
    case "$COVER" in "al-${ALBUM_ID}_"*) break ;; esac
    sleep 1
  done
  case "$COVER" in "al-${ALBUM_ID}_"*) ;; *) echo "ERROR: the album's cover was not found: '$COVER'" >&2; return 1 ;; esac
  $C -sf -o "$WORK/cover.png" "$URL/rest/getCoverArt.view?$AUTH&id=$COVER"
  cmp "$WORK/cover.png" "$WORK/music/$ALBUM/cover.png"
  echo "A song and its cover are served"

  # The database, made by this image's Navidrome or by the server itself, is the baseline this server knows (src/schema,
  # docs/scanner.md 5.4), read beside the running server
  for i in 1 2 3 4 5; do
    # (its snapshot of a database in use gives up when the server writes just then)
    if docker exec "$CID" /app/sonus-server schema-check > "$WORK/schema.txt" 2>&1; then break; fi
    sleep 2
  done
  cat "$WORK/schema.txt"
  grep -q "the same as the frozen Navidrome makes it" "$WORK/schema.txt"
  if [ "$MODE" = on ]; then
    grep -q "Navidrome's (not taken over)" "$WORK/schema.txt"
  else
    grep -q "the Sonus server's, version 1" "$WORK/schema.txt"
  fi
  echo "=== SONUS_NAVIDROME=$MODE: all well ==="
}

smoke on 14533
smoke off 14535

# The switch that retires Navidrome's own interface (docs/sonus-admin.md 8), in a second container on an empty data
# folder, with Navidrome still behind the server: /api and /share answer 404 from the gateway, /app/ goes to the new page,
# Subsonic and the page are as before
mkdir -p "$WORK/retired"
chmod 777 "$WORK/retired"
RID=$(docker run -d -p 127.0.0.1:14534:4533 -v "$WORK/retired:/data" \
  -e ND_DATAFOLDER=/data -e ND_SONUS_TWOFACTOR=off -e ND_ENABLEINSIGHTSCOLLECTOR=false -e SONUS_RETIRE_LEGACY_UI=true \
  "$IMAGE")
CONTAINERS+=("$RID")
# up once the gateway's start-up is done: /sonus/v1 answers 503 "starting" until then, while Navidrome's /ping and the
# web client's own paths answer at once
UP=0
for i in $(seq 1 90); do
  CODE=$($C -s -o /dev/null -w '%{http_code}' 'http://127.0.0.1:14534/sonus/v1/bootstrap' || true)
  if [ "$CODE" = "200" ]; then UP=1; break; fi
  echo "Waiting for the retired container's start-up (http=$CODE)..."
  sleep 1
done
test "$UP" -eq 1
$C -s "http://127.0.0.1:14534/api/user" | jq -e '.code == "not_found" and .error == "Legacy API retired"' >/dev/null
test "$($C -s -o /dev/null -w '%{http_code} %{redirect_url}' 'http://127.0.0.1:14534/app/')" = "302 http://127.0.0.1:14534/"
test "$($C -s -o /dev/null -w '%{http_code}' 'http://127.0.0.1:14534/')" = "200"
# the share pages go with it, the public pictures under /share/img/ too (the owner's decision, 2026-12-02), however
# the path is written
for P in /share /share/abc /share/s/abc /share/img/x /%73hare/abc /share/img/../abc; do
  test "$($C -s --path-as-is -o /dev/null -w '%{http_code}' "http://127.0.0.1:14534$P")" = "404"
  $C -s --path-as-is "http://127.0.0.1:14534$P" | jq -e '.code == "not_found" and .error == "Sharing retired"' >/dev/null
done
$C -sf "http://127.0.0.1:14534/sonus/v1/bootstrap" | jq -e '.legacyRetired == true' >/dev/null
echo "The old interface is retired with the switch on"
