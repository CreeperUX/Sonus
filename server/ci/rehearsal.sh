#!/usr/bin/env bash
# The switch's rehearsal (tools/scanner/nas-7g-rehearsal.sh), rehearsed: the script that is to run beside a real
# server runs here beside one made for it, with the built image, before anybody runs it on a NAS. The server has a few
# generated songs, an admin with stars, ratings, plays and playlists, and two albums under ids today's tags no longer
# make, as a library scanned by older versions has: a full scan moves their songs, and with them one album's star, while
# the other's meets a rating already there and is lost (Go's rule, `ReassignAnnotation`). The report must say both.
# usage: server/ci/rehearsal.sh <image>      (needs root through sudo: the containers write as root)
set -euo pipefail
IMAGE="${1:?usage: rehearsal.sh <image>}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WORK="${RUNNER_TEMP:-/tmp}/sonus-rehearsal"
PROD="sonus-ci-production"
C="curl --max-time 10"
sudo rm -rf "$WORK"
mkdir -p "$WORK/music" "$WORK/appdata/navidrome"
cleanup() {
  echo "=== the server's log ==="; docker logs "$PROD" 2>&1 | tail -40 || true
  docker rm -f "$PROD" >/dev/null 2>&1 || true
}
trap cleanup EXIT

song() { # <file> <title> <artist> <album> <frequency>
  mkdir -p "$WORK/music/$(dirname "$1")"
  docker run --rm --user "$(id -u)" --entrypoint ffmpeg -v "$WORK/music:/music" "$IMAGE" -nostdin -loglevel error -y -f lavfi -i "sine=frequency=$5:duration=1" \
    -metadata title="$2" -metadata artist="$3" -metadata album="$4" -c:a flac "/music/$1"
}
song "Ann/First/01.flac" "One" "Ann" "First" 440
song "Ann/First/02.flac" "Two" "Ann" "First" 450
song "Bob/Second/01.flac" "Three" "Bob" "Second" 460
song "Bob/Second/02.flac" "Four" "Bob" "Second" 470
song "Cee/Third Album/01.flac" "Five" "Cee" "Third Album" 480
printf '#EXTM3U\nAnn/First/01.flac\nBob/Second/02.flac\n' > "$WORK/music/mixed.m3u"

production() { # [<docker option>...]
  docker run -d --name "$PROD" -p 127.0.0.1:14535:4533 -v "$WORK/music:/music:ro" -v "$WORK/appdata/navidrome:/data" \
    -e ND_ENABLEINSIGHTSCOLLECTOR=false -e ND_ENABLEEXTERNALSERVICES=false -e ND_PASSWORDENCRYPTIONKEY=ci-key-ci-key-ci-key-ci-key-ci-k "$@" "$IMAGE" >/dev/null
}
production -e ND_SONUS_TWOFACTOR=off
URL="http://127.0.0.1:14535"
PASS="ciRehearsalPass12345"
MADE=0
for _ in $(seq 1 90); do
  CODE=$($C -s -o /dev/null -w '%{http_code}' -X POST "$URL/auth/createAdmin" -H 'Content-Type: application/json' -d "{\"username\":\"ciadmin\",\"password\":\"$PASS\"}" || true)
  if [ "$CODE" = 200 ] || [ "$CODE" = 201 ]; then MADE=1; break; fi
  sleep 1
done
test "$MADE" -eq 1
TOKEN=$(printf '%ssalt99' "$PASS" | md5sum | cut -d' ' -f1)
rest() { $C -sf -G "$URL/rest/$1" -d u=ciadmin -d "t=$TOKEN" -d s=salt99 -d v=1.16.1 -d c=ci -d f=json "${@:2}"; }
said_ok() { jq -e '.["subsonic-response"].status == "ok"' >/dev/null; }
for _ in $(seq 1 60); do rest getOpenSubsonicExtensions 2>/dev/null | said_ok && break; sleep 1; done
# Navidrome's own first scan, two seconds after it starts: were it stopped before, the next start would scan in full
scanned() { docker logs "$PROD" 2>&1 | grep -c 'msg="Scan completed"' >/dev/null; }
for _ in $(seq 1 60); do scanned && break; sleep 1; done
scanned
rest startScan -d fullScan=true | said_ok
for _ in $(seq 1 60); do
  SONGS=$(rest search3 -d query= -d songCount=20 -d albumCount=0 -d artistCount=0 || echo '{}')
  [ "$(echo "$SONGS" | jq '.["subsonic-response"].searchResult3.song | length')" = 5 ] && ! rest getScanStatus | jq -e '.["subsonic-response"].scanStatus.scanning' >/dev/null && break
  sleep 1
done
field() { echo "$SONGS" | jq -r --arg t "$1" ".[\"subsonic-response\"].searchResult3.song[] | select(.title == \$t) | .$2"; }
FIRST=$(field One albumId); SECOND=$(field Three albumId)
test -n "$FIRST"; test -n "$SECOND"
rest star -d "id=$(field Two id)" | said_ok
rest scrobble -d "id=$(field One id)" -d submission=true | said_ok
rest setRating -d "id=$(field Five id)" -d rating=4 | said_ok
rest setRating -d "id=$SECOND" -d rating=3 | said_ok
rest createPlaylist -d name=Empty | said_ok
rest createPlaylist -d name=CI -d "songId=$(field Five id)" -d "songId=$(field One id)" | said_ok

# the two albums under old ids: "First" (starred there, nothing on the new id) and "Second" (starred there, rated on
# the new one)
docker stop -t 30 "$PROD" >/dev/null
sudo sqlite3 "$WORK/appdata/navidrome/navidrome.db" <<SQL
DELETE FROM annotation WHERE item_type = 'album' AND item_id = '$FIRST';
CREATE TEMP TABLE old AS SELECT * FROM album WHERE id IN ('$FIRST', '$SECOND');
UPDATE old SET id = 'old' || substr(id, 4);
INSERT INTO album SELECT * FROM old;
UPDATE media_file SET album_id = 'old' || substr(album_id, 4) WHERE album_id = '$FIRST' OR title = 'Three';
DELETE FROM album WHERE id = '$FIRST';
INSERT INTO annotation (user_id, item_id, item_type, starred, starred_at)
  SELECT u.id, o.id, 'album', 1, '2026-01-01 00:00:00+00:00' FROM user u, old o;
SQL
# from here on two-step verification is required, as it is by default
docker rm "$PROD" >/dev/null
production
for _ in $(seq 1 90); do scanned && break; sleep 1; done
scanned
if docker logs "$PROD" 2>&1 | grep -c 'Full scan required' >/dev/null; then echo "the server scanned in full: the old ids are gone"; exit 1; fi
sleep 2
data_state() { sudo sqlite3 -readonly "$WORK/appdata/navidrome/navidrome.db" "SELECT count(*), sum(starred), sum(rating), sum(play_count) FROM annotation; SELECT count(*) FROM album; SELECT count(*) FROM playlist_tracks;"; ls -A "$WORK/appdata"; }
BEFORE=$(data_state)

CODE=0
sudo env IMAGE="$IMAGE" CONTAINER="$PROD" OUT="$WORK/report.tgz" bash "$ROOT/tools/scanner/nas-7g-rehearsal.sh" || CODE=$?
mkdir -p "$WORK/out"
sudo tar -C "$WORK/out" -xzf "$WORK/report.tgz"
sudo chown -R "$(id -u)" "$WORK/out"
for f in "$WORK"/out/report/album-*.tsv; do echo "--- $(basename "$f")"; cat "$f"; done
if [ "$CODE" != 0 ]; then for f in "$WORK"/out/report/*.log "$WORK"/out/report/*.txt; do echo "--- $(basename "$f")"; tail -25 "$f"; done; fi
test "$CODE" = 0
grep -q 'REHEARSAL PASSED' "$WORK/out/report/summary.txt"
# the full scan's two albums: one star comes along, the other is lost, and the report names them
grep -qP '^"?comes along"?\tciadmin\tFirst\t' "$WORK/out/report/album-marks-full.tsv"
grep -qP '^LOST\tciadmin\tSecond\t' "$WORK/out/report/album-marks-full.tsv"
grep -q 'of 3 starred or rated albums 1 lose' "$WORK/out/report/summary.txt"
# the quick scan, which the switch runs, loses none
test "$(wc -l < "$WORK/out/report/album-marks-quick.tsv")" -le 1

# nothing is left of it, and the server beside it is as it was
test "$BEFORE" = "$(data_state)"
test -z "$(docker ps -aq --filter label=sonus-7g)"
test -z "$(docker network ls -q --filter label=sonus-7g)"
test "$(docker inspect -f '{{.State.Running}}' "$PROD")" = true

# it refuses what it was not made for, and says why
refused() { # <what it says> <docker option>...
  local said="$1" code=0; shift
  docker rm -f "$PROD" >/dev/null
  production "$@"
  sudo env IMAGE="$IMAGE" CONTAINER="$PROD" bash "$ROOT/tools/scanner/nas-7g-rehearsal.sh" > "$WORK/refused.txt" 2>&1 || code=$?
  if [ "$code" != 2 ] || ! grep -q "$said" "$WORK/refused.txt"; then echo "not refused ($said):"; cat "$WORK/refused.txt"; return 1; fi
}
refused 'already uses the Rust scanner' -e SONUS_SCANNER=rust
refused 'is inside the music' -e SONUS_RENDITIONS_DIR=/music/copies
mkdir -p "$WORK/music/mounted" "$WORK/music/no music here"
refused 'is inside the music' -e SONUS_RENDITIONS_DIR=/copies/deep -v "$WORK/music/mounted:/copies"
refused 'sets ND_CONFIGFILE' -e ND_CONFIGFILE=/etc/nd.toml

# interrupted twice while it runs, it still removes its folder, containers and network
docker rm -f "$PROD" >/dev/null
production
for _ in $(seq 1 90); do scanned && break; sleep 1; done
sudo env IMAGE="$IMAGE" CONTAINER="$PROD" bash "$ROOT/tools/scanner/nas-7g-rehearsal.sh" > "$WORK/interrupted.txt" 2>&1 &
for _ in $(seq 1 120); do docker ps -q --filter label=sonus-7g --filter name=-on | grep -c . >/dev/null && break; sleep 0.5; done
PID=$(pgrep -f 'bash .*nas-7g-rehearsal.sh' | while read -r p; do [ "$(ps -o comm= -p "$p")" = bash ] && echo "$p"; done | head -1)
sudo kill -TERM "$PID"; sleep 0.3; sudo kill -TERM "$PID" 2>/dev/null || true; sudo kill -HUP "$PID" 2>/dev/null || true
wait || true
test "$(ls -A "$WORK/appdata")" = navidrome
test -z "$(docker ps -aq --filter label=sonus-7g)"
test -z "$(docker network ls -q --filter label=sonus-7g)"
echo "The rehearsal works"
