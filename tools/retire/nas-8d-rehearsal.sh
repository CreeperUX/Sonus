#!/bin/bash
# Step 8d's rehearsal (docs/navidrome-retirement.md, sections 5 and 6): what would taking Navidrome away
# (SONUS_NAVIDROME=off) do to this server's own library, and does the way back work? Run on the server's host, as root,
# with the owner's OK. Everything happens on copies:
#
#   1. A snapshot of the database, and copies of it, each with a copy of the pictures. The music is mounted read-only.
#   2. The server as it is today (on) and without Navidrome (off), each on its own copy, on a network without a way out:
#      the same few hundred questions to both (albums, artists, playlists, searches, covers, songs), and their answers
#      against each other.
#   3. Without Navidrome: no Navidrome process, no full scan, no cover looked for anew, the owner's data and the secrets as
#      they were; then it is used (star, play, a playlist) and started again.
#   4. The way back: the same data with the new image and Navidrome again, then with the image that runs today. The
#      password and the session made without Navidrome still sign in; nothing is scanned in full; no cover changes.
#   5. A wrong folder is refused: our traces without a database must not become an empty server.
#
# The running server is not stopped, changed or signalled: its database is read once, by SQLite's online backup. The work
# folder (0700: it holds copies of the database) is made beside the data folder and removed at the end, whatever happens;
# so are the containers and the network, which carry the label sonus-8d. The copies' admin gets a random password of the
# rehearsal's own, on the copies only.
#
# Usage:  IMAGE=<sonus-server image with SONUS_NAVIDROME> bash nas-8d-rehearsal.sh
# Optional: CONTAINER=<name> (default Sonus); OUT=<new file>: where the report goes as a .tgz (default: printed as base64
#           between BEGIN-REPORT and END-REPORT). It names albums: keep it to yourself.
# Exit code: 0 every check passed; 1 one did not (each is printed as ok or FAILED); 2 the rehearsal could not run.
# Keep this file ASCII: scripts piped through PowerShell to ssh lose other characters.
set -uo pipefail
umask 077

IMAGE="${IMAGE:?set IMAGE to a sonus-server image}"
CONTAINER="${CONTAINER:-Sonus}"
OUT="${OUT:-}"
TS="$(date -u +%Y%m%d-%H%M%S)"
NAME="sonus-8d-$TS"
LABEL="sonus-8d=$TS"
WORK=""
FAILS=0

stop() { echo "CANNOT RUN: $*" >&2; exit 2; }
say() { echo "$*"; [ -n "$WORK" ] && echo "$*" >> "$WORK/report/summary.txt"; return 0; }
ok() { say "  ok      $*"; }
bad() { say "  FAILED  $*"; FAILS=$((FAILS + 1)); }
check() { local what="$1"; shift; if "$@"; then ok "$what"; else bad "$what"; fi; }

finish() {
  local code=$?
  # nothing may cut the cleanup short: the work folder holds a key and copies of the database
  trap '' INT TERM HUP PIPE
  trap - EXIT
  docker ps -aq --filter "label=$LABEL" | xargs -r docker rm -f >/dev/null 2>&1
  docker network rm "$NAME" >/dev/null 2>&1
  # only the folder this run made: its name is this run's
  # (again a few times: on Unraid's /mnt/user a file still open somewhere keeps its folder for a moment)
  case "$WORK" in */"$NAME") for _ in 1 2 3 4 5; do rm -rf -- "$WORK" 2>/dev/null && break; sleep 1; done ;; esac
  [ -n "$WORK" ] && [ -e "$WORK" ] && echo "!! the work folder $WORK is still there"
  exit "$code"
}
trap finish EXIT
trap 'exit 2' INT TERM HUP

echo "== 0. guards ($(date -u +'%F %T') UTC)"
for tool in docker sqlite3 curl sha256sum base64 tar awk; do command -v "$tool" >/dev/null || stop "no $tool on this host"; done
[ -z "$OUT" ] || { [ ! -e "$OUT" ] && [ -w "$(dirname "$OUT")" ]; } || stop "$OUT exists, or its folder cannot be written: name a new file"
insp() { docker inspect "$CONTAINER" --format "$1"; }
[ "$(insp '{{.State.Running}}' 2>/dev/null)" = true ] || stop "the container $CONTAINER is not running"
mount_of() { insp "{{range .Mounts}}{{if eq .Destination \"$1\"}}{{.Source}}{{end}}{{end}}"; }
env_of() { insp '{{range .Config.Env}}{{println .}}{{end}}' | sed -n "s/^$1=//p" | tail -1; }
MUSIC="$(mount_of /music)"
DATA="$(mount_of /data)"
[ -d "$MUSIC" ] || stop "no /music mount on $CONTAINER"
[ -f "$DATA/navidrome.db" ] || stop "no navidrome.db in $CONTAINER's /data mount"
[ "$(env_of ND_MUSICFOLDER)" = /music ] && [ "$(env_of ND_DATAFOLDER)" = /data ] || stop "$CONTAINER uses other folders than /music and /data: set this script up for that first"
[ -z "$(env_of ND_DBPATH)$(env_of ND_BASEURL)$(env_of ND_CACHEFOLDER)" ] || stop "$CONTAINER sets ND_DBPATH, ND_BASEURL or ND_CACHEFOLDER: set this script up for that first"
case "$(env_of ND_CONFIGFILE)" in '' | /data/navidrome.toml) ;; *) stop "$CONTAINER sets ND_CONFIGFILE: set this script up for that first" ;; esac
case "$(insp '{{json .Config.Entrypoint}} {{json .Config.Cmd}}')" in '["/app/sonus-server"] null' | '["/app/sonus-server"] []') ;; *) stop "$CONTAINER starts with a command or arguments of its own: set this script up for that first" ;; esac
for ext in toml yaml yml ini json; do [ -e "$DATA/navidrome.$ext" ] && stop "$CONTAINER has a config file (navidrome.$ext): set this script up for that first"; done
[ "$(env_of SONUS_SCANNER)" = rust ] || stop "$CONTAINER does not use the Rust scanner: that switch comes first"
[ "$(env_of SONUS_NAVIDROME)" != off ] || stop "$CONTAINER already runs without Navidrome"
live_sql() { sqlite3 -readonly -cmd '.timeout 15000' "$DATA/navidrome.db" "$1"; }
[ "$(live_sql 'SELECT count(*) FROM library')" = 1 ] || stop "the database has not exactly one library"
[ "$(live_sql "SELECT count(*) FROM library WHERE last_scan_started_at NOT LIKE '0001-01-01%'")" = 0 ] || stop "a scan is running (or was interrupted) on $CONTAINER: try again later"
DB_KB=$(($(stat -c %s "$DATA/navidrome.db") / 1024))
ART_KB=0; [ -d "$DATA/artwork" ] && ART_KB="$(du -sk "$DATA/artwork" | cut -f1)"
FREE_KB="$(df -Pk "$(dirname "$DATA")" | awk 'NR == 2 { print $4 }')"
[ "$FREE_KB" -gt $((DB_KB * 12 + ART_KB * 3 + 2097152)) ] || stop "not enough free space beside $DATA"
docker image inspect "$IMAGE" >/dev/null 2>&1 || docker pull -q "$IMAGE" >/dev/null || stop "cannot pull $IMAGE"
IMAGE_NOW="$(insp '{{.Image}}')"
STATE_BEFORE="$(insp '{{.Image}} {{.State.StartedAt}} {{.RestartCount}}')"

WORK="$(dirname "$DATA")/$NAME"
mkdir "$WORK" || { WORK=""; stop "cannot make the work folder"; }
mkdir -p "$WORK"/{snap,on,off,report,states} || stop "cannot fill the work folder"
say "rehearsal $TS: image $(docker image inspect -f '{{index .Config.Labels "org.opencontainers.image.revision"}}' "$IMAGE" | cut -c1-12)"

# The container's own settings of the library (and its time zone), but its folders and what reaches outside. External
# services stay as they are set, because the covers' notes depend on it; the network has no way out all the same. The file
# holds the password encryption key: it stays in the work folder and is never printed.
insp '{{range .Config.Env}}{{println .}}{{end}}' | grep -E '^(ND_[A-Za-z0-9_]+|TZ)=' \
  | grep -vE '^ND_(DATAFOLDER|MUSICFOLDER|CACHEFOLDER|CONFIGFILE|DBPATH|PORT|ADDRESS|LOGLEVEL|LOGFILE|BACKUP_[A-Z]+|EXTAUTH_[A-Z]+|REVERSEPROXY[A-Z]+|SONUS_TWOFACTOR|ENABLEINSIGHTSCOLLECTOR)=' > "$WORK/nd.env"
say "settings taken over (names): $(cut -d= -f1 "$WORK/nd.env" | tr '\n' ' ')"
[ -n "$(env_of ND_EXTAUTH_USERHEADER)$(env_of ND_REVERSEPROXYUSERHEADER)" ] && bad "$CONTAINER lets a proxy sign users in (ExtAuth.UserHeader): without Navidrome it will not start until that is unset"

echo "== 1. a snapshot of the database (SQLite's online backup), and the copies"
sqlite3 -readonly -cmd '.timeout 15000' "$DATA/navidrome.db" ".backup '$WORK/snap/navidrome.db'" || stop "the backup failed"
sql() { sqlite3 -cmd '.timeout 15000' "$@"; }
SNAP="$WORK/snap/navidrome.db"
[ "$(sql "$SNAP" 'PRAGMA quick_check')" = ok ] || stop "the snapshot is damaged"
sql "$SNAP" 'PRAGMA journal_mode = DELETE' >/dev/null
[ "$(sql "$SNAP" "SELECT count(*) FROM library WHERE last_scan_started_at NOT LIKE '0001-01-01%'")" = 0 ] || stop "a scan began on $CONTAINER just now: try again later"
for copy in on off; do
  cp "$SNAP" "$WORK/$copy/navidrome.db" || stop "cannot copy the database"
  [ -d "$DATA/artwork" ] && { cp -a --reflink=auto "$DATA/artwork" "$WORK/$copy/artwork" || stop "cannot copy the pictures"; }
  [ -f "$DATA/resources/mime_types.yaml" ] && { mkdir -p "$WORK/$copy/resources" && cp "$DATA/resources/mime_types.yaml" "$WORK/$copy/resources/"; }
done
SNAP_SHA="$(sha256sum < "$SNAP")"
say "snapshot: $(sql -separator ' ' "$SNAP" "SELECT (SELECT count(*) FROM media_file) || ' songs,', (SELECT count(*) FROM album) || ' albums,', (SELECT count(*) FROM playlist) || ' playlists,', (SELECT count(*) FROM annotation) || ' annotations,', (SELECT count(*) FROM item_artwork) || ' covers noted'")"

docker network create --internal --label "$LABEL" "$NAME" >/dev/null || stop "cannot make the network"
ADMIN="$(sql "$SNAP" 'SELECT user_name FROM user WHERE is_admin = 1 ORDER BY created_at LIMIT 1')"
[ -n "$ADMIN" ] || stop "no admin in the database"
PASS="$(head -c 24 /dev/urandom | base64 | tr -dc 'A-Za-z0-9' | cut -c1-24)"

start_server() { # <image> <on|off> <folder> <container>: its address in BASE
  docker run -d --name "$4" --label "$LABEL" --cpu-shares 128 --network "$NAME" --env-file "$WORK/nd.env" -v "$WORK/$3:/data" -v "$MUSIC:/music:ro" \
    -e ND_DATAFOLDER=/data -e ND_MUSICFOLDER=/music -e SONUS_SCANNER=rust -e "SONUS_NAVIDROME=$2" -e SONUS_RETIRE_LEGACY_UI=true \
    -e ND_SONUS_TWOFACTOR=off -e ND_ENABLEINSIGHTSCOLLECTOR=false "$1" >/dev/null || return 1
  BASE="http://$(docker inspect "$4" --format "{{(index .NetworkSettings.Networks \"$NAME\").IPAddress}}"):4533"
  for _ in $(seq 1 120); do
    [ "$(curl -s -o /dev/null -m 5 -w '%{http_code}' "$BASE/rest/getOpenSubsonicExtensions")" = 200 ] && return 0
    [ "$(docker inspect -f '{{.State.Running}}' "$4" 2>/dev/null)" = true ] || return 1
    sleep 1
  done
  return 1
}
set_password() { # <folder>: the copy's admin gets the rehearsal's password, by the program's own command
  printf '%s\n' "$PASS" | docker run --rm -i --label "$LABEL" --network none --env-file "$WORK/nd.env" -v "$WORK/$1:/data" -e ND_DATAFOLDER=/data -e ND_MUSICFOLDER=/music \
    --entrypoint /app/sonus-server "$IMAGE" reset-password -- "$ADMIN" > "$WORK/report/reset-password-$1.txt" 2>&1
}
# the credentials go in from a file curl reads (-K), so that they are in no process list
printf 'user-agent = "sonus-rehearsal"\ndata-urlencode = "u=%s"\ndata-urlencode = "p=%s"\ndata = "v=1.16.1"\ndata = "c=sonus-rehearsal"\n' "$ADMIN" "$PASS" > "$WORK/curl.conf"
call() { curl -s -m 60 -G -K "$WORK/curl.conf" "$BASE/rest/$1" -d f=json "${@:2}"; }
fine() { grep -c '"status":"ok"' >/dev/null; }
log_of() { docker logs "$1" 2>&1; }
# (grep -c reads to the end: with -q, docker could die of the closed pipe, and pipefail would call that no match)
logged() { log_of "$1" | grep -cE "$2" >/dev/null; }
wait_log() { for _ in $(seq 1 "$3"); do logged "$1" "$2" && return 0; sleep 1; done; return 1; }
end_server() { docker stop -t 60 "$1" >/dev/null 2>&1; log_of "$1" > "$WORK/report/$2.log"; docker rm "$1" >/dev/null 2>&1; }
errors_of() { log_of "$1" | grep -E 'ERROR|level=(error|fatal)|panicked' | grep -viE 'deezer|last\.?fm|listenbrainz|dns|lookup|connect' | cut -c1-240; }
settled() { # <container>: the start-up scan is over
  wait_log "$1" 'scan finished scan_type=' 180 || return 1
  for _ in $(seq 1 60); do call getScanStatus | grep -c '"scanning":false' >/dev/null && return 0; sleep 1; done
  return 1
}
# what a database holds that must not change by itself: into a folder of small files, one per kind
state() { # <db> <name>
  local dir="$WORK/states/$2" t c
  mkdir -p "$dir"
  for t in $(sql "$1" "SELECT name FROM sqlite_master WHERE type = 'table' AND (name IN ('user', 'user_props', 'user_library', 'playlist', 'playlist_tracks', 'bookmark', 'playqueue', 'share', 'radio', 'scrobbles', 'scrobble_buffer', 'transcoding', 'annotation', 'item_artwork') OR name LIKE 'sonus\_%' ESCAPE '\') AND name NOT IN ('sonus_scan_copy', 'sonus_scan_state', 'sonus_connect_session', 'sonus_server_schema') ORDER BY name"); do
    c="$(sql "$1" "SELECT group_concat('\"' || name || '\"') FROM pragma_table_info('$t') WHERE name NOT IN ('last_access_at', 'last_login_at')")"
    sql "$1" "SELECT $c FROM \"$t\"" | sort | sha256sum > "$dir/$t"
  done
  sql "$1" 'SELECT id, rowid, path FROM media_file' | sort | sha256sum > "$dir/songs-ids"
  sql "$1" "SELECT id, name FROM album" | sort | sha256sum > "$dir/albums-ids"
  # (hashed, never printed)
  sql "$1" "SELECT id, value FROM property WHERE id IN ('JWTSecret', 'JWTPublicSecret', 'PasswordsEncryptedKey', 'InitialSetup')" | sort | sha256sum > "$dir/secrets"
}
same_state() { # <before> <after> <what> [<kinds that may differ>]
  local f changed=""
  for f in "$WORK/states/$1"/*; do
    f="$(basename "$f")"
    case " ${4:-} " in *" $f "*) continue ;; esac
    cmp -s "$WORK/states/$1/$f" "$WORK/states/$2/$f" || changed="$changed $f"
  done
  if [ -z "$changed" ]; then ok "$3"; else bad "$3: changed:$changed"; fi
}
snapshot_of() { sql "$WORK/$1/navidrome.db" ".backup '$WORK/states/$2.db'" && state "$WORK/states/$2.db" "$2"; rm -f "$WORK/states/$2.db"; }
healthy() { # <folder> <what>
  local db="$WORK/$1/navidrome.db" r=""
  [ "$(sql "$db" 'PRAGMA integrity_check')" = ok ] || r="integrity_check"
  [ "$(sql "$db" 'PRAGMA foreign_key_check' | grep -c .)" -le "$ORPHANS" ] || r="$r foreign_key_check"
  if [ -z "$r" ]; then ok "$2: the database is sound"; else bad "$2: not sound: $r"; fi
}
ORPHANS="$(sql "$SNAP" 'PRAGMA foreign_key_check' | grep -c .)" # (what the database had already)

for copy in on off; do
  if set_password "$copy"; then ok "the password command works on the copy '$copy'"; else stop "the password command failed: $(tail -1 "$WORK/report/reset-password-$copy.txt" | cut -c1-200)"; fi
  state "$WORK/$copy/navidrome.db" "$copy-start"
done

echo "== 2. the same questions to both"
pick() { sql "$SNAP" "$1"; }
{
  pick "SELECT 'getAlbum id=' || id FROM album ORDER BY id LIMIT 150"
  # (artists whose page is known: for the others both ask Deezer first, which this network has no way to)
  pick "SELECT 'getArtistInfo2 id=' || id FROM artist WHERE coalesce(biography, '') <> '' ORDER BY id LIMIT 20"
  pick "SELECT 'getPlaylist id=' || id FROM playlist WHERE coalesce(rules, '') IN ('', 'null') ORDER BY id LIMIT 60"
  pick "SELECT 'getAlbum id=' || album_id FROM media_file WHERE missing = 0 GROUP BY album_id ORDER BY album_id DESC LIMIT 60"
  pick "SELECT 'getLyricsBySongId id=' || id FROM media_file WHERE missing = 0 AND coalesce(lyrics, '') NOT IN ('', '[]') ORDER BY id LIMIT 20"
  for t in newest alphabeticalByName alphabeticalByArtist frequent recent starred highest; do echo "getAlbumList2 type=$t size=100"; done
  printf '%s\n' getPlaylists getStarred2 getUser getPlayQueue "search3 query= songCount=200 albumCount=100 artistCount=100"
} > "$WORK/questions.txt"
{
  pick "SELECT 'getCoverArt id=al-' || id FROM album ORDER BY id LIMIT 120"
  pick "SELECT 'getCoverArt size=300 id=al-' || id FROM album ORDER BY id LIMIT 40"
  pick "SELECT 'getCoverArt id=ar-' || id FROM artist WHERE id IN (SELECT DISTINCT artist_id FROM album_artists) ORDER BY id LIMIT 60"
  pick "SELECT 'getCoverArt id=mf-' || id FROM media_file WHERE missing = 0 ORDER BY id LIMIT 40"
  pick "SELECT 'stream format=raw id=' || id FROM media_file WHERE missing = 0 ORDER BY id LIMIT 5"
} > "$WORK/pictures.txt"
ask_all() { # <name>: every question's answer, hashed; the envelope's name and version, which are meant to differ, taken out
  local line method args a
  while read -r line; do
    method="${line%% *}"; args=(); [ "$method" = getUser ] && args=(--data-urlencode "username=$ADMIN")
    for a in ${line#"$method"}; do args+=(--data-urlencode "$a"); done
    a="$(call "$method" "${args[@]}" | sed -E 's/"type":"(navidrome|sonus)",?//; s/"serverVersion":"[^"]*",?//; s/"lastAccessAt":"[^"]*",?//g')"
    printf '%s\t%s\t%s\n' "$line" "$(printf '%s' "$a" | fine && echo ok || echo no)" "$(printf '%s' "$a" | sha256sum | cut -c1-20)"
  done < "$WORK/questions.txt" > "$WORK/report/answers-$1.tsv"
  while read -r line; do
    method="${line%% *}"; args=()
    for a in ${line#"$method"}; do args+=(--data-urlencode "$a"); done
    printf '%s\t%s\t%s\n' "$line" "$(call "$method" "${args[@]}" -o "$WORK/answer" -w '%{http_code}')" "$(sha256sum < "$WORK/answer" | cut -c1-20)"
  done < "$WORK/pictures.txt" >> "$WORK/report/answers-$1.tsv"
}
session() { # a web sign-in with the copy's password; prints the session
  printf '{"username":"%s","password":"%s"}' "$ADMIN" "$PASS" | curl -s -m 30 -X POST -H 'Content-Type: application/json' --data-binary @- "$BASE/auth/login" | sed -n 's/.*"token":"\([^"]*\)".*/\1/p'
}
session_works() { # <session>
  printf 'header = "X-ND-Authorization: Bearer %s"\n' "$1" > "$WORK/session.conf"
  [ "$(curl -s -m 30 -o /dev/null -w '%{http_code}' -K "$WORK/session.conf" "$BASE/auth/2fa")" = 200 ]
}
memory() { docker stats --no-stream --format '{{.MemUsage}}' "$1" | cut -d/ -f1; }

if start_server "$IMAGE" on on "$NAME-on"; then ok "with Navidrome it starts, as today"; else stop "it did not start with Navidrome: $(log_of "$NAME-on" | tail -3 | cut -c1-200 | tr '\n' ';')"; fi
check "its start-up scan is over" settled "$NAME-on"
SESSION_ON="$(session)"
check "the copy's admin signs in" test -n "$SESSION_ON"
ask_all on
say "          memory with Navidrome: $(memory "$NAME-on")"
end_server "$NAME-on" server-on

if start_server "$IMAGE" off off "$NAME-off"; then ok "without Navidrome it starts"; else bad "it did not start without Navidrome: $(log_of "$NAME-off" | tail -3 | cut -c1-300 | tr '\n' ';')"; end_server "$NAME-off" server-off; exit 1; fi
check "its start-up scan is over" settled "$NAME-off"
check "that scan was a quick one" bash -c '! docker logs "$1" 2>&1 | grep -qE "scan started .*full=true"' _ "$NAME-off"
check "it watches the music folder" wait_log "$NAME-off" 'the folder watcher started' 30
check "no Navidrome runs in it" bash -c '! docker top "$1" | grep -qE "/navidrome( |$)"' _ "$NAME-off"
check "it calls itself Sonus" bash -c 'grep -c "\"type\":\"sonus\"" >/dev/null' < <(call ping)
ask_all off
say "          memory without Navidrome: $(memory "$NAME-off")"
n="$(grep -c . "$WORK/report/answers-on.tsv")"; no="$(awk -F'\t' '$2 != "ok" && $2 != "200"' "$WORK/report/answers-off.tsv" | grep -c .)"
diff "$WORK/report/answers-on.tsv" "$WORK/report/answers-off.tsv" > "$WORK/report/answers.diff"; d="$(grep -c '^>' "$WORK/report/answers.diff")"
if [ "$n" = "$(cat "$WORK/questions.txt" "$WORK/pictures.txt" | grep -c .)" ] && [ "$d" = 0 ] && [ "$no" = 0 ]; then ok "$n questions, every answer the same as with Navidrome"; else bad "of $n questions $d are answered differently ($no refused without Navidrome): $(grep '^>' "$WORK/report/answers.diff" | cut -f1 | cut -c3- | cut -d' ' -f1 | sort | uniq -c | tr -s ' \n' ' ;' | cut -c1-300)"; fi

echo "== 3. without Navidrome: nothing changed by itself, and it can be used"
sleep 20 # (the covers' worker has looked at its queue by now)
snapshot_of off off-ran
same_state off-start off-ran "a first run without Navidrome changes nothing of the owner's: users, playlists, plays, stars, ratings, covers, ids, secrets" "sonus_device_login sonus_auth"
SONG="$(pick 'SELECT id FROM media_file WHERE missing = 0 ORDER BY id LIMIT 1')"
plays() { call getSong --data-urlencode "id=$SONG" | sed -n 's/.*"playCount":\([0-9]*\).*/\1/p'; }
P="$(plays)"; P="${P:-0}"
call scrobble --data-urlencode "id=$SONG" -d submission=true | fine && [ "$(plays)" = $((P + 1)) ] && ok "a play counts" || bad "a play does not count"
call star --data-urlencode "id=$SONG" | fine && call getSong --data-urlencode "id=$SONG" | grep -c '"starred":' >/dev/null && ok "a star is kept" || bad "a star is not kept"
call createPlaylist -d name=sonus-rehearsal --data-urlencode "songId=$SONG" | fine && call getPlaylists | grep -c 'sonus-rehearsal' >/dev/null && ok "a playlist is made" || bad "a playlist is not made"
call getShares | grep -c '"status":"failed"' >/dev/null && ok "a method that is not supported says so" || bad "getShares was not refused"
[ "$(curl -s -m 30 -o /dev/null -w '%{http_code}' "$BASE/api/song")" = 404 ] && ok "the old interface's API is gone" || say "  look    /api answers $(curl -s -m 30 -o /dev/null -w '%{http_code}' "$BASE/api/song")"
SESSION_OFF="$(session)"
check "a session made with Navidrome's secret is a session here" session_works "$SESSION_OFF"
e="$(errors_of "$NAME-off")"; [ -z "$e" ] && ok "no error in its log" || say "  look    its log: $(echo "$e" | head -3 | tr '\n' ';')"
end_server "$NAME-off" server-off
healthy off "after the first run"
if start_server "$IMAGE" off off "$NAME-again"; then ok "it starts a second time"; else bad "it did not start a second time"; fi
check "the session is still one" session_works "$SESSION_OFF"
settled "$NAME-again"
end_server "$NAME-again" server-off-again
state "$WORK/off/navidrome.db" off-used

echo "== 4. the way back"
back() { # <image> <name> <what>
  if start_server "$1" on off "$NAME-$2"; then ok "$3: it starts"; else bad "$3: it did not start: $(log_of "$NAME-$2" | tail -3 | cut -c1-300 | tr '\n' ';')"; end_server "$NAME-$2" "server-$2"; return; fi
  check "$3: its start-up scan is over" settled "$NAME-$2"
  check "$3: nothing was scanned in full" bash -c '! docker logs "$1" 2>&1 | grep -qE "scan started .*full=true|Full scan required|Executing initial scan"' _ "$NAME-$2"
  check "$3: the session made without Navidrome still signs in" session_works "$SESSION_OFF"
  check "$3: the password still signs in" test -n "$(session)"
  check "$3: the star is there" bash -c 'grep -c "\"starred\":" >/dev/null' < <(call getSong --data-urlencode "id=$SONG")
  sleep 20
  e="$(errors_of "$NAME-$2")"; [ -z "$e" ] && ok "$3: no error in its log" || say "  look    $3, its log: $(echo "$e" | head -3 | tr '\n' ';')"
  end_server "$NAME-$2" "server-$2"
  state "$WORK/off/navidrome.db" "$2"
  same_state off-used "$2" "$3: everything as it was left, covers and secrets too"
  healthy off "$3"
}
back "$IMAGE" back-new "the new image with Navidrome"
back "$IMAGE_NOW" back-now "the image that runs today"

echo "== 5. a wrong folder is refused"
mkdir -p "$WORK/wrong/artwork"
if start_server "$IMAGE" off wrong "$NAME-wrong"; then bad "with our traces and no database it started as an empty server"; else ok "our traces without a database: it does not start"; fi
say "          it says: $(log_of "$NAME-wrong" | grep -iE 'error|refus|cannot' | tail -1 | cut -c1-300)"
[ -e "$WORK/wrong/navidrome.db" ] && bad "it made a database there all the same"
docker rm -f "$NAME-wrong" >/dev/null 2>&1

echo "== 6. nothing else was touched"
check "the snapshot is as it was" test "$SNAP_SHA" = "$(sha256sum < "$SNAP")"
check "$CONTAINER ran on, not restarted" test "$STATE_BEFORE" = "$(insp '{{.Image}} {{.State.StartedAt}} {{.RestartCount}}')"
say "$([ "$FAILS" = 0 ] && echo "REHEARSAL PASSED" || echo "REHEARSAL: $FAILS checks FAILED") ($(date -u +'%F %T') UTC)"

if [ -n "$OUT" ]; then
  if tar -C "$WORK" -czf "$OUT" report; then echo "report: $OUT"; else echo "!! the report could not be written to $OUT"; FAILS=$((FAILS + 1)); fi
else
  echo "BEGIN-REPORT"; tar -C "$WORK" -czf - report | base64; echo "END-REPORT"
fi
[ "$FAILS" = 0 ]
