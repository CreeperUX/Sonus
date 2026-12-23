#!/usr/bin/env bash
# The rehearsal of taking Navidrome away (tools/retire/nas-8d-rehearsal.sh), rehearsed: the script that is to run beside a
# real server runs here beside one made for it, with the built image, before anybody runs it on a NAS. The server runs as the
# real one does: Navidrome behind it, the Rust scanner, the old interface retired.
# usage: server/ci/retire.sh <image>      (needs root through sudo: the containers write as root)
set -euo pipefail
IMAGE="${1:?usage: retire.sh <image>}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SCRIPT="$ROOT/tools/retire/nas-8d-rehearsal.sh"
WORK="${RUNNER_TEMP:-/tmp}/sonus-retire"
PROD="sonus-ci-retire"
C="curl --max-time 10"
sudo rm -rf "$WORK"
mkdir -p "$WORK/music" "$WORK/appdata/navidrome"
cleanup() {
  echo "=== the server's log ==="; docker logs "$PROD" 2>&1 | tail -40 || true
  docker rm -f "$PROD" >/dev/null 2>&1 || true
}
trap cleanup EXIT

ffmpeg() { docker run --rm --user "$(id -u)" --entrypoint ffmpeg -v "$WORK/music:/music" "$IMAGE" -nostdin -loglevel error -y "$@"; }
song() { # <file> <title> <artist> <album> <frequency>
  mkdir -p "$WORK/music/$(dirname "$1")"
  ffmpeg -f lavfi -i "sine=frequency=$5:duration=1" -metadata title="$2" -metadata artist="$3" -metadata album="$4" -c:a flac "/music/$1"
}
song "Ann/First/01.flac" "One" "Ann" "First" 440
song "Ann/First/02.flac" "Two" "Ann" "First" 450
song "Bob/Second/01.flac" "Three" "Bob" "Second" 460
song "Cee/Third Album/01.flac" "Four" "Cee" "Third Album" 480
ffmpeg -f lavfi -i color=c=red:s=400x400 -frames:v 1 "/music/Ann/First/cover.jpg"
ffmpeg -f lavfi -i color=c=blue:s=400x400 -frames:v 1 "/music/Bob/Second/cover.jpg"
ffmpeg -f lavfi -i color=c=green:s=400x400 -frames:v 1 "/music/Ann/artist.jpg"
# one with its picture inside, which nobody has asked for before the rehearsal does
ffmpeg -f lavfi -i "sine=frequency=490:duration=1" -i /music/Bob/Second/cover.jpg -map 0:a -map 1:v -c:v copy -disposition:v attached_pic \
  -metadata title="Five" -metadata artist="Dee" -metadata album="Fourth" -c:a flac "/music/Cee/Third Album/05.flac"

production() { # [<docker option>...]
  docker run -d --name "$PROD" -p 127.0.0.1:14536:4533 -v "$WORK/music:/music:ro" -v "$WORK/appdata/navidrome:/data" \
    -e SONUS_SCANNER=rust -e SONUS_RETIRE_LEGACY_UI=true -e ND_ENABLEINSIGHTSCOLLECTOR=false -e ND_ENABLEEXTERNALSERVICES=false \
    -e ND_PASSWORDENCRYPTIONKEY=ci-key-ci-key-ci-key-ci-key-ci-k "$@" "$IMAGE" >/dev/null
}
# (a new database is Navidrome's to make, and its own scanner's to fill: the Rust scanner comes second, as it did for real)
production -e ND_SONUS_TWOFACTOR=off -e SONUS_SCANNER=go
URL="http://127.0.0.1:14536"
PASS="ciRetirePass12345"
MADE=0
for _ in $(seq 1 90); do
  CODE=$($C -s -o /dev/null -w '%{http_code}' -X POST "$URL/auth/createAdmin" -H 'Content-Type: application/json' -d "{\"username\":\"ciadmin\",\"password\":\"$PASS\"}" || true)
  if [ "$CODE" = 200 ] || [ "$CODE" = 201 ]; then MADE=1; break; fi
  sleep 1
done
test "$MADE" -eq 1
TOKEN=$(printf '%ssalt99' "$PASS" | md5sum | cut -d' ' -f1)
AS=ciadmin
rest() { $C -sf -G "$URL/rest/$1" -d "u=$AS" -d "t=$TOKEN" -d s=salt99 -d v=1.16.1 -d c=ci -d f=json "${@:2}"; }
said_ok() { jq -e '.["subsonic-response"].status == "ok"' >/dev/null; }
SONGS='{}'
for _ in $(seq 1 90); do
  SONGS=$(rest search3 -d query= -d songCount=20 -d albumCount=0 -d artistCount=0 || echo '{}')
  [ "$(echo "$SONGS" | jq '.["subsonic-response"].searchResult3.song | length')" = 5 ] && ! rest getScanStatus | jq -e '.["subsonic-response"].scanStatus.scanning' >/dev/null && break
  sleep 1
done
field() { echo "$SONGS" | jq -r --arg t "$1" ".[\"subsonic-response\"].searchResult3.song[] | select(.title == \$t) | .$2"; }
test -n "$(field One id)"
rest star -d "id=$(field Two id)" | said_ok
rest star -d "albumId=$(field One albumId)" | said_ok
rest setRating -d "id=$(field Four id)" -d rating=4 | said_ok
rest scrobble -d "id=$(field Three id)" -d submission=true | said_ok
rest createPlaylist -d name=CI -d "songId=$(field Four id)" -d "songId=$(field One id)" | said_ok
# another account, which listens more than the admin: the rehearsal is to ask as this one, too
SESSION=$($C -sf -X POST "$URL/auth/login" -H 'Content-Type: application/json' -d "{\"username\":\"ciadmin\",\"password\":\"$PASS\"}" | jq -r .token)
$C -sf -X POST "$URL/sonus/v1/users" -H "X-ND-Authorization: Bearer $SESSION" -H 'Content-Type: application/json' \
  -d "{\"userName\":\"cilistener\",\"name\":\"cilistener\",\"password\":\"$PASS\",\"isAdmin\":false}" >/dev/null
for title in One Two Three Four Five; do
  AS=cilistener rest scrobble -d "id=$(field "$title" id)" -d submission=true | said_ok
  AS=cilistener rest star -d "id=$(field "$title" id)" | said_ok
done
AS=cilistener rest createPlaylist -d name=Mine -d "songId=$(field Two id)" | said_ok
db() { sudo sqlite3 -readonly -cmd '.timeout 15000' "$WORK/appdata/navidrome/navidrome.db" "$1"; }
# Navidrome's worker has settled the covers: the rehearsal then says whether any is looked for anew
for _ in $(seq 1 90); do [ "$(db "SELECT count(*) FROM item_artwork WHERE item_kind = 'al' AND hash <> ''")" -ge 2 ] && [ "$(db 'SELECT count(*) FROM artwork_queue WHERE attempts = 0')" = 0 ] && break; sleep 1; done
test "$(db "SELECT count(*) FROM item_artwork WHERE item_kind = 'al' AND hash <> ''")" -ge 2

scanned() { docker logs "$PROD" 2>&1 | grep -c 'msg="Scan completed"' >/dev/null; }
for _ in $(seq 1 60); do scanned && break; sleep 1; done
scanned
sleep 2

# from here on the Rust scanner scans and two-step verification is required, as it is by default
docker stop -t 30 "$PROD" >/dev/null; docker rm "$PROD" >/dev/null
production
for _ in $(seq 1 90); do docker logs "$PROD" 2>&1 | grep -c 'scan finished scan_type=' >/dev/null && break; sleep 1; done
docker logs "$PROD" 2>&1 | grep -c 'scan finished scan_type=' >/dev/null
sleep 5
data_state() { db "SELECT count(*), sum(starred), sum(rating), sum(play_count) FROM annotation; SELECT count(*) FROM album; SELECT count(*) FROM playlist_tracks; SELECT count(*) FROM item_artwork; SELECT password FROM user;" | sha256sum; ls -A "$WORK/appdata"; }
BEFORE=$(data_state)

CODE=0
sudo env IMAGE="$IMAGE" CONTAINER="$PROD" OUT="$WORK/report.tgz" bash "$SCRIPT" || CODE=$?
mkdir -p "$WORK/out"
sudo tar -C "$WORK/out" -xzf "$WORK/report.tgz"
sudo chown -R "$(id -u)" "$WORK/out"
if [ "$CODE" != 0 ]; then cat "$WORK/out/report/answers.diff" || true; for f in "$WORK"/out/report/*.log "$WORK"/out/report/*.txt; do echo "--- $(basename "$f")"; tail -40 "$f"; done; fi
test "$CODE" = 0
grep -q 'REHEARSAL PASSED' "$WORK/out/report/summary.txt"
# it asked as both accounts, and the listener's lists were not the admin's
grep -q 'marks of the one that listens most: [0-9]* ([1-9][0-9]* played, 5 starred' "$WORK/out/report/summary.txt"
for question in 'getAlbumList2 type=recent size=100' 'getAlbumList2 type=frequent size=100' getStarred2; do
  test "$(grep -F "$question (" "$WORK/out/report/answers-off.tsv" | cut -f3 | sort -u | grep -c .)" = 2
done
# each about the playlists it may see: the admin both, the listener its own (the other is private)
test "$(grep -c '^getPlaylist .*(listener)' "$WORK/out/report/answers-off.tsv")" = 1
test "$(grep -c '^getPlaylist .*(admin)' "$WORK/out/report/answers-off.tsv")" = 2
# the report has neither the key nor a password of the server's
if grep -rqE "ci-key-ci-key|$PASS" "$WORK/out/report"; then echo "a secret is in the report"; exit 1; fi

# nothing is left of it, and the server beside it is as it was
left_nothing() { test -z "$(docker ps -aq --filter label=sonus-8d)" && test -z "$(docker network ls -q --filter label=sonus-8d)" && test "$(ls -A "$WORK/appdata")" = navidrome; }
test "$BEFORE" = "$(data_state)"
left_nothing
test "$(docker inspect -f '{{.State.Running}}' "$PROD")" = true

# interrupted while it runs, it still removes its folder, containers and network
sudo env IMAGE="$IMAGE" CONTAINER="$PROD" bash "$SCRIPT" > "$WORK/interrupted.txt" 2>&1 &
for _ in $(seq 1 120); do docker ps -q --filter label=sonus-8d --filter name=-on | grep -c . >/dev/null && break; sleep 0.5; done
PID=$(pgrep -f 'bash .*nas-8d-rehearsal.sh' | while read -r p; do [ "$(ps -o comm= -p "$p")" = bash ] && echo "$p"; done | head -1)
sudo kill -TERM "$PID"; sleep 0.3; sudo kill -TERM "$PID" 2>/dev/null || true; sudo kill -HUP "$PID" 2>/dev/null || true
wait || true
left_nothing

# it refuses what it was not made for, and says why
refused() { # <what it says> <docker option>...
  local said="$1" code=0; shift
  docker rm -f "$PROD" >/dev/null
  production "$@"
  sudo env IMAGE="$IMAGE" CONTAINER="$PROD" bash "$SCRIPT" > "$WORK/refused.txt" 2>&1 || code=$?
  if [ "$code" != 2 ] || ! grep -q "$said" "$WORK/refused.txt"; then echo "not refused ($said):"; cat "$WORK/refused.txt"; return 1; fi
}
refused 'does not use the Rust scanner' -e SONUS_SCANNER=go
# what the real server would not start with is a failure of the rehearsal, however well the copies do
docker rm -f "$PROD" >/dev/null
production -e ND_BACKUP_PATH=/data/backup -e ND_BACKUP_SCHEDULE='0 4 * * *' -e ND_BACKUP_COUNT=3
for _ in $(seq 1 90); do docker logs "$PROD" 2>&1 | grep -c 'scan finished scan_type=' >/dev/null && break; sleep 1; done
CODE=0; sudo env IMAGE="$IMAGE" CONTAINER="$PROD" bash "$SCRIPT" > "$WORK/backups.txt" 2>&1 || CODE=$?
if [ "$CODE" != 1 ] || ! grep -q 'FAILED  Navidrome makes scheduled backups' "$WORK/backups.txt" || ! grep -q 'REHEARSAL: 1 checks FAILED' "$WORK/backups.txt"; then cat "$WORK/backups.txt"; exit 1; fi
refused 'sets ND_CONFIGFILE' -e ND_CONFIGFILE=/etc/nd.toml
echo "The rehearsal of the way without Navidrome works"
