#!/bin/bash
# Step 8d's rehearsal (docs/navidrome-retirement.md, sections 5 and 6): what would taking Navidrome away
# (SONUS_NAVIDROME=off) do to this server's own library, and does the way back work? Run on the server's host, as root,
# with the owner's OK. Everything happens on copies:
#
#   1. A snapshot of the database, and copies of it, each with a copy of the pictures. The music is mounted read-only.
#   2. The server as it is today (on) and without Navidrome (off), each on its own copy, on a network without a way out:
#      the same few hundred questions to both (albums, artists, playlists, searches, covers, songs), and their answers
#      against each other. They are asked as the admin and as the account that listens most: an admin's lists of plays and
#      stars are often empty, and two empty lists prove nothing.
#   3. Without Navidrome: no Navidrome process, no full scan, no cover looked for anew, the owner's data and the secrets as
#      they were; then it is used (star, play, a playlist), killed and started again, and started with the music away.
#   4. The way back: the same data with the new image and Navidrome again, with the image that runs today, and without
#      Navidrome once more. Password and session go on; nothing is scanned in full; no cover changes.
#   5. What is to be refused is: our traces without a database, another PasswordEncryptionKey.
#
# What it does not show is said at its end.
#
# The running server is not stopped, changed or signalled: its database is read once, by SQLite's online backup. The work
# folder (0700: it holds copies of the database) is made beside the data folder and removed at the end, whatever happens;
# so are the containers and the network, which carry the label sonus-8d. The two accounts get a random password of the
# rehearsal's own, on the copies only.
#
# Usage:  IMAGE=<sonus-server image with SONUS_NAVIDROME> bash nas-8d-rehearsal.sh
# Optional: CONTAINER=<name> (default Sonus); OUT=<new file>: where the whole report goes as a .tgz, the servers' logs in it
#           (they name files: keep it to yourself). Without it the report is only what is printed: counts, ids, what passed.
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
  # (twice: a container that was just being started)
  for _ in 1 2; do docker ps -aq --filter "label=$LABEL" | xargs -r docker rm -f >/dev/null 2>&1; sleep 1; done
  docker network rm "$NAME" >/dev/null 2>&1
  # only the folder this run made: its name is this run's
  # (again a few times: on Unraid's /mnt/user a file still open somewhere keeps its folder for a moment)
  case "$WORK" in */"$NAME") for _ in 1 2 3 4 5; do rm -rf -- "$WORK" 2>/dev/null && break; sleep 1; done ;; esac
  if [ -n "$WORK" ] && [ -e "$WORK" ]; then echo "!! the work folder $WORK is still there, with copies of the database and the key: remove it"; code=2; fi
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
# (on Unraid /mnt/user is a view of several disks: the space that counts is on the pool the data lies on, where the copies go)
places=("$(dirname "$DATA")")
case "$DATA" in /mnt/user/*) for p in /mnt/*/"${DATA#/mnt/user/}"; do case "$p" in /mnt/user/* | /mnt/user0/*) ;; *) [ -f "$p/navidrome.db" ] && places+=("$(dirname "$p")") ;; esac; done ;; esac
for p in "${places[@]}"; do
  FREE_KB="$(df -Pk "$p" | awk 'NR == 2 { print $4 }')"
  [ "${FREE_KB:-0}" -gt $((DB_KB * 12 + ART_KB * 3 + 2097152)) ] || stop "not enough free space at $p"
done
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
# what the rehearsal leaves out, and the real server would not start with
backs_up() { [ -n "$(env_of ND_BACKUP_SCHEDULE)" ] && [ "$(env_of ND_BACKUP_SCHEDULE)" != 0 ] && [ -n "$(env_of ND_BACKUP_PATH)" ] && [ -n "$(env_of ND_BACKUP_COUNT)" ] && [ "$(env_of ND_BACKUP_COUNT)" != 0 ]; }
backs_up && bad "Navidrome makes scheduled backups in $CONTAINER (ND_BACKUP_*): without it nobody does, and the server will not start until they are unset. Arrange other backups first"
PROXY="$(env_of ND_EXTAUTH_USERHEADER)$(env_of ND_REVERSEPROXYUSERHEADER)"
[ -n "$PROXY" ] && [ "${PROXY,,}" != none ] && bad "$CONTAINER lets a proxy sign users in (ExtAuth.UserHeader): without Navidrome it will not start until that is unset"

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
in_sql() { printf '%s' "$1" | sed "s/'/''/g"; }
# the account with the most plays, stars and ratings (the admin, where nobody has any)
LISTENER="$(sql "$SNAP" 'SELECT u.user_name FROM annotation a JOIN user u ON u.id = a.user_id GROUP BY u.id ORDER BY count(*) DESC, u.created_at LIMIT 1')"
LISTENER="${LISTENER:-$ADMIN}"
marks_of() { sql "$SNAP" "SELECT count(*) || ' (' || coalesce(sum(a.play_count > 0), 0) || ' played, ' || coalesce(sum(a.starred), 0) || ' starred, ' || coalesce(sum(a.rating > 0), 0) || ' rated)' FROM annotation a JOIN user u ON u.id = a.user_id WHERE u.user_name = '$(in_sql "$1")'"; }
if [ "$LISTENER" = "$ADMIN" ]; then say "asked as the admin, whose marks are the most: $(marks_of "$ADMIN")"
else say "asked as two accounts; marks of the one that listens most: $(marks_of "$LISTENER"), of the admin: $(marks_of "$ADMIN")"; fi
case "$(marks_of "$LISTENER")" in *'(0 played'*) say "  look    nobody has played anything: the lists of plays are compared empty" ;; esac
PASS="$(head -c 24 /dev/urandom | base64 | tr -dc 'A-Za-z0-9' | cut -c1-24)"

start_server() { # <image> <on|off> <folder> <container> [<docker option>...]: its address in BASE
  local image="$1" mode="$2" folder="$3" name="$4"; shift 4
  docker run -d --name "$name" --label "$LABEL" --cpu-shares 128 --memory 4g --network "$NAME" --env-file "$WORK/nd.env" -v "$WORK/$folder:/data" -v "${MUSIC_NOW:-$MUSIC}:/music:ro" \
    -e ND_DATAFOLDER=/data -e ND_MUSICFOLDER=/music -e SONUS_SCANNER=rust -e "SONUS_NAVIDROME=$mode" -e SONUS_RETIRE_LEGACY_UI=true \
    -e ND_SONUS_TWOFACTOR=off -e ND_ENABLEINSIGHTSCOLLECTOR=false "$@" "$image" >/dev/null || return 1
  set -- "$image" "$mode" "$folder" "$name"
  BASE="http://$(docker inspect "$4" --format "{{(index .NetworkSettings.Networks \"$NAME\").IPAddress}}"):4533"
  for _ in $(seq 1 120); do
    [ "$(curl -s -o /dev/null -m 5 -w '%{http_code}' "$BASE/rest/getOpenSubsonicExtensions")" = 200 ] && return 0
    [ "$(docker inspect -f '{{.State.Running}}' "$4" 2>/dev/null)" = true ] || return 1
    sleep 1
  done
  return 1
}
set_password() { # <folder> <user>: the user gets the rehearsal's password on that copy, by the program's own command
  printf '%s\n' "$PASS" | docker run --rm -i --label "$LABEL" --network none --env-file "$WORK/nd.env" -v "$WORK/$1:/data" -e ND_DATAFOLDER=/data -e ND_MUSICFOLDER=/music \
    --entrypoint /app/sonus-server "$IMAGE" reset-password -- "$2" > "$WORK/reset-password.txt" 2>&1
}
# a name as it stands inside double quotes, in curl's file and in JSON alike
quoted() { printf '%s' "$1" | sed 's/[\\"]/\\&/g'; }
# the credentials go in from a file curl reads (-K), so that they are in no process list
credentials() { printf 'user-agent = "sonus-rehearsal"\ndata-urlencode = "u=%s"\ndata-urlencode = "p=%s"\ndata = "v=1.16.1"\ndata = "c=sonus-rehearsal"\n' "$(quoted "$1")" "$PASS"; }
credentials "$ADMIN" > "$WORK/curl-admin.conf"
credentials "$LISTENER" > "$WORK/curl-listener.conf"
WHO=admin # (who asks: admin or listener)
call() { curl -s -m 60 -G -K "$WORK/curl-$WHO.conf" "$BASE/rest/$1" -d f=json "${@:2}"; }
fine() { grep -c '"status":"ok"' >/dev/null; }
log_of() { docker logs "$1" 2>&1; }
# (grep -c reads to the end: with -q, docker could die of the closed pipe, and pipefail would call that no match)
logged() { log_of "$1" | grep -cE "$2" >/dev/null; }
wait_log() { for _ in $(seq 1 "$3"); do logged "$1" "$2" && return 0; sleep 1; done; return 1; }
end_server() { docker stop -t 60 "$1" >/dev/null 2>&1; log_of "$1" > "$WORK/report/$2.log"; docker rm "$1" >/dev/null 2>&1; }
errors_of() { log_of "$1" | grep -E 'ERROR|level=(error|fatal)|panicked' | grep -viE 'deezer|last\.?fm|listenbrainz|dns error|lookup .* no such host|failed to lookup' | cut -c1-240; }
no_errors() { # <container> <what>: (the network has no way out: what asks outside fails, and may say so)
  local e; e="$(errors_of "$1")"
  if [ -z "$e" ]; then ok "$2: no error in its log"; else bad "$2: $(echo "$e" | grep -c .) errors in its log, the first: $(echo "$e" | head -1)"; fi
}
settled() { # <container>: the start-up scan is over
  wait_log "$1" 'scan finished scan_type=|start-up scan done' 180 || return 1
  for _ in $(seq 1 60); do call getScanStatus | grep -c '"scanning":false' >/dev/null && return 0; sleep 1; done
  return 1
}
# what a database holds that must not change by itself: into a folder of small files, one per kind. A question the database
# does not answer leaves a mark that equals nothing.
sums() { local out; if out="$(sql "$1" "$2" 2>/dev/null)"; then printf '%s\n' "$out" | LC_ALL=C sort | sha256sum; else echo "not read $RANDOM$RANDOM$RANDOM"; fi; }
state() { # <db> <name>
  local dir="$WORK/states/$2" t c
  mkdir -p "$dir"
  for t in $(sql "$1" "SELECT name FROM sqlite_master WHERE type = 'table' AND (name IN ('user', 'user_props', 'user_library', 'playlist', 'playlist_tracks', 'bookmark', 'playqueue', 'share', 'radio', 'scrobbles', 'scrobble_buffer', 'transcoding', 'annotation') OR name LIKE 'sonus\_%' ESCAPE '\') AND name NOT IN ('sonus_scan_copy', 'sonus_scan_state', 'sonus_connect_session', 'sonus_server_schema') ORDER BY name"); do
    c="$(sql "$1" "SELECT group_concat('\"' || name || '\"') FROM pragma_table_info('$t') WHERE name NOT IN ('last_access_at', 'last_login_at')")"
    sums "$1" "SELECT $c FROM \"$t\"" > "$dir/$t"
  done
  sums "$1" 'SELECT id, rowid, path FROM media_file' > "$dir/songs-ids"
  sums "$1" 'SELECT id, name FROM album' > "$dir/albums-ids"
  # (hashed, never printed)
  sums "$1" "SELECT id, value FROM property WHERE id IN ('JWTSecret', 'JWTPublicSecret', 'PasswordsEncryptedKey', 'InitialSetup')" > "$dir/secrets"
  # covers: a new one may come (a song's own, the first time it is asked for); none there was may change
  sql "$1" "SELECT item_kind, item_id, image_type, hash, source, source_path FROM item_artwork" | LC_ALL=C sort > "$dir/covers"
  sql "$1" "SELECT count(*) FROM artwork_queue WHERE item_kind IN ('al', 'ar', 'pl')" > "$dir/covers-waiting"
}
same_state() { # <before> <after> <what> [<kinds that may differ>]
  local f changed="" a="$WORK/states/$1" b="$WORK/states/$2"
  [ "$(ls "$a" | grep -c .)" -gt 10 ] || changed=" (nothing to compare)"
  for f in "$a"/*; do
    f="$(basename "$f")"
    case " ${4:-} " in *" $f "*) continue ;; esac
    case "$f" in
      covers) [ -z "$(LC_ALL=C comm -23 "$a/covers" "$b/covers")" ] || changed="$changed $(LC_ALL=C comm -23 "$a/covers" "$b/covers" | grep -c .)-covers" ;;
      covers-waiting) [ "$(cat "$b/$f")" -le "$(cat "$a/$f")" ] || changed="$changed covers-looked-for:$(cat "$a/$f")->$(cat "$b/$f")" ;;
      *) cmp -s "$a/$f" "$b/$f" || changed="$changed $f" ;;
    esac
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
  if set_password "$copy" "$ADMIN" && { [ "$LISTENER" = "$ADMIN" ] || set_password "$copy" "$LISTENER"; }; then ok "the password command works on the copy '$copy'"; else stop "the password command failed: $(tail -1 "$WORK/reset-password.txt" | cut -c1-200)"; fi
  state "$WORK/$copy/navidrome.db" "$copy-start"
done

if docker run --rm --label "$LABEL" --network none --env-file "$WORK/nd.env" -v "$WORK/off:/data" -e ND_DATAFOLDER=/data --entrypoint /app/sonus-server "$IMAGE" schema-check > "$WORK/report/schema-check.txt" 2>&1; then ok "the database's structure is the one Navidrome makes"; else bad "the database's structure is not the one Navidrome makes: the server will not take it over"; fi

echo "== 2. the same questions to both"
pick() { sql "$SNAP" "$1"; }
questions_of() { # <user>: what this account is to be asked. Of the playlists only those it may see: the others are refused, rightly
  local me; me="$(in_sql "$1")"
  pick "SELECT 'getAlbum id=' || id FROM album ORDER BY id LIMIT 150"
  # (artists whose page is known: for the others both ask Deezer first, which this network has no way to)
  pick "SELECT 'getArtistInfo2 id=' || id FROM artist WHERE coalesce(biography, '') <> '' ORDER BY id LIMIT 20"
  pick "SELECT 'getPlaylist id=' || p.id FROM playlist p, user u WHERE u.user_name = '$me' AND (u.is_admin = 1 OR p.public = 1 OR p.owner_id = u.id) AND coalesce(p.rules, '') IN ('', 'null') ORDER BY p.id LIMIT 60"
  pick "SELECT 'getAlbum id=' || album_id FROM media_file WHERE missing = 0 GROUP BY album_id ORDER BY album_id DESC LIMIT 60"
  pick "SELECT 'getLyricsBySongId id=' || id FROM media_file WHERE missing = 0 AND coalesce(lyrics, '') NOT IN ('', '[]') ORDER BY id LIMIT 20"
  for t in newest alphabeticalByName alphabeticalByArtist frequent recent starred highest; do echo "getAlbumList2 type=$t size=100"; done
  printf '%s\n' getPlaylists getStarred2 getUser getPlayQueue "search3 query= songCount=200 albumCount=100 artistCount=100"
}
questions_of "$LISTENER" > "$WORK/questions-listener.txt"
if [ "$LISTENER" = "$ADMIN" ]; then : > "$WORK/questions-admin.txt"; else questions_of "$ADMIN" > "$WORK/questions-admin.txt"; fi
{
  pick "SELECT 'getCoverArt id=al-' || id FROM album ORDER BY id LIMIT 120"
  pick "SELECT 'getCoverArt size=300 id=al-' || id FROM album ORDER BY id LIMIT 40"
  pick "SELECT 'getCoverArt id=ar-' || id FROM artist WHERE id IN (SELECT DISTINCT artist_id FROM album_artists) ORDER BY id LIMIT 60"
  pick "SELECT 'getCoverArt id=mf-' || id FROM media_file WHERE missing = 0 ORDER BY id LIMIT 40"
  pick "SELECT 'stream format=raw id=' || id FROM media_file WHERE missing = 0 ORDER BY id LIMIT 5"
} > "$WORK/pictures.txt"
ask_as() { # <user>: every question's answer as this user (WHO's credentials), hashed; what is meant to differ is taken out: the
  # envelope's name and version, and the links to artists' pictures on Navidrome's share pages, which no Sonus client opens
  local line method args a
  while read -r line; do
    method="${line%% *}"; args=(); [ "$method" = getUser ] && args=(--data-urlencode "username=$1")
    for a in ${line#"$method"}; do args+=(--data-urlencode "$a"); done
    a="$(call "$method" "${args[@]}" | sed -E 's/"type":"(navidrome|sonus)",?//; s/"serverVersion":"[^"]*",?//; s/"lastAccessAt":"[^"]*",?//g; s/"artistImageUrl":"[^"]*",//g; s/,"artistImageUrl":"[^"]*"//g')"
    printf '%s (%s)\t%s\t%s\n' "$line" "$WHO" "$(printf '%s' "$a" | fine && echo ok || echo no)" "$(printf '%s' "$a" | sha256sum | cut -c1-20)"
  done < "$WORK/questions-$WHO.txt"
}
ask_all() { # <name>: the questions as each account, the pictures and songs once
  local line method args a
  WHO=listener; ask_as "$LISTENER" > "$WORK/report/answers-$1.tsv"
  while read -r line; do
    method="${line%% *}"; args=()
    for a in ${line#"$method"}; do args+=(--data-urlencode "$a"); done
    printf '%s\t%s\t%s\n' "$line" "$(call "$method" "${args[@]}" -o "$WORK/answer" -w '%{http_code}')" "$(sha256sum < "$WORK/answer" | cut -c1-20)"
  done < "$WORK/pictures.txt" >> "$WORK/report/answers-$1.tsv"
  WHO=admin
  ask_as "$ADMIN" >> "$WORK/report/answers-$1.tsv" # (nothing, where the admin is the one that listens)
}
session() { # a web sign-in with the copy's password; prints the session
  printf '{"username":"%s","password":"%s"}' "$(quoted "$ADMIN")" "$PASS" | curl -s -m 30 -X POST -H 'Content-Type: application/json' --data-binary @- "$BASE/auth/login" | sed -n 's/.*"token":"\([^"]*\)".*/\1/p'
}
session_works() { # <session>
  printf 'header = "X-ND-Authorization: Bearer %s"\n' "$1" > "$WORK/session.conf"
  [ "$(curl -s -m 30 -o /dev/null -w '%{http_code}' -K "$WORK/session.conf" "$BASE/auth/2fa")" = 200 ]
}
memory() { docker stats --no-stream --format '{{.MemUsage}}' "$1" | cut -d/ -f1; }

report() { # the end, also of a run that cannot go on
  say "$([ "$FAILS" = 0 ] && echo "REHEARSAL PASSED" || echo "REHEARSAL: $FAILS checks FAILED") ($(date -u +'%F %T') UTC)"
  if [ -n "$OUT" ]; then
    if tar -C "$WORK" -czf "$OUT" report; then echo "report: $OUT"; else echo "!! the report could not be written to $OUT"; FAILS=$((FAILS + 1)); fi
  fi
  [ "$FAILS" = 0 ]
  exit $?
}
did_not_start() { # <container> <what>
  bad "$2: $(log_of "$1" | grep -E 'ERROR|level=(error|fatal)' | tail -2 | cut -c1-300 | tr '\n' ';')"
  end_server "$1" "${1#"$NAME"-}-failed"
}
if start_server "$IMAGE" on on "$NAME-on"; then ok "with Navidrome it starts, as today"; else did_not_start "$NAME-on" "it did not start with Navidrome"; report; fi
check "its start-up scan is over" settled "$NAME-on"
SESSION_ON="$(session)"
check "the copy's admin signs in" test -n "$SESSION_ON"
ask_all on
say "          memory with Navidrome: $(memory "$NAME-on")"
end_server "$NAME-on" server-on

if start_server "$IMAGE" off off "$NAME-off"; then ok "without Navidrome it starts"; else did_not_start "$NAME-off" "it did not start without Navidrome"; report; fi
say "          settings of $CONTAINER that do nothing any more: $(log_of "$NAME-off" | grep -m1 'do nothing any more' | sed 's/.*removed: //' || true)"
check "a session made with Navidrome goes on" session_works "$SESSION_ON"
check "its start-up scan is over" settled "$NAME-off"
check "that scan was a quick one" bash -c '! docker logs "$1" 2>&1 | grep -qE "scan started .*full=true"' _ "$NAME-off"
check "it watches the music folder" wait_log "$NAME-off" 'the folder watcher started' 30
check "no Navidrome runs in it" bash -c '! docker top "$1" | grep -qE "/navidrome( |$)"' _ "$NAME-off"
check "it calls itself Sonus" bash -c 'grep -c "\"type\":\"sonus\"" >/dev/null' < <(call ping)
ask_all off
say "          memory without Navidrome: $(memory "$NAME-off")"
n="$(grep -c . "$WORK/report/answers-on.tsv")"; no="$(awk -F'\t' '$2 != "ok" && $2 != "200"' "$WORK/report/answers-off.tsv" | grep -c .)"
diff "$WORK/report/answers-on.tsv" "$WORK/report/answers-off.tsv" > "$WORK/report/answers.diff"; d="$(grep -c '^>' "$WORK/report/answers.diff")"
if [ "$n" = "$(cat "$WORK"/questions-*.txt "$WORK/pictures.txt" | grep -c .)" ] && [ "$d" = 0 ] && [ "$no" = 0 ]; then ok "$n questions, every answer the same as with Navidrome"; else bad "of $n questions $d are answered differently ($no refused without Navidrome): $(grep '^>' "$WORK/report/answers.diff" | cut -f1 | cut -c3- | cut -d' ' -f1 | sort | uniq -c | tr -s ' \n' ' ;' | cut -c1-300)"; fi

echo "== 3. without Navidrome: nothing changed by itself, and it can be used"
sleep 20 # (the covers' worker has looked at its queue by now)
snapshot_of off off-ran
same_state off-start off-ran "a first run without Navidrome changes nothing of the owner's: users, playlists, plays, stars, ratings, covers, ids, secrets"
# (used as the admin: a song the admin has not starred, whoever else has)
SONG="$(pick "SELECT id FROM media_file WHERE missing = 0 AND id NOT IN (SELECT a.item_id FROM annotation a JOIN user u ON u.id = a.user_id WHERE u.user_name = '$(in_sql "$ADMIN")' AND a.item_type = 'media_file' AND a.starred = 1) ORDER BY id LIMIT 1")"
[ -n "$SONG" ] || bad "the admin has starred every song: there is none to try a star with"
plays() { call getSong --data-urlencode "id=$SONG" | sed -n 's/.*"playCount":\([0-9]*\).*/\1/p'; }
P="$(plays)"; P="${P:-0}"
call scrobble --data-urlencode "id=$SONG" -d submission=true | fine && [ "$(plays)" = $((P + 1)) ] && ok "a play counts" || bad "a play does not count"
call star --data-urlencode "id=$SONG" | fine && call getSong --data-urlencode "id=$SONG" | grep -c '"starred":' >/dev/null && ok "a star is kept" || bad "a star is not kept"
call createPlaylist -d name=sonus-rehearsal --data-urlencode "songId=$SONG" | fine && call getPlaylists | grep -c 'sonus-rehearsal' >/dev/null && ok "a playlist is made" || bad "a playlist is not made"
call getShares | grep -c '"status":"failed"' >/dev/null && ok "a method that is not supported says so" || bad "getShares was not refused"
[ "$(curl -s -m 30 -o /dev/null -w '%{http_code}' "$BASE/api/song")" = 404 ] && ok "the old interface's API is gone" || say "  look    /api answers $(curl -s -m 30 -o /dev/null -w '%{http_code}' "$BASE/api/song")"
SESSION_OFF="$(session)"
check "it signs in with a password" test -n "$SESSION_OFF"
no_errors "$NAME-off" "without Navidrome"
# as when the power goes
log_of "$NAME-off" > "$WORK/report/server-off.log"; docker kill "$NAME-off" >/dev/null 2>&1; docker rm "$NAME-off" >/dev/null 2>&1
if start_server "$IMAGE" off off "$NAME-again"; then ok "killed, it starts again"; else did_not_start "$NAME-again" "killed, it did not start again"; report; fi
check "the session is still one" session_works "$SESSION_OFF"
check "its start-up scan is over" settled "$NAME-again"
check "the star is there" bash -c 'grep -c "\"starred\":" >/dev/null' < <(call getSong --data-urlencode "id=$SONG")
sleep 20
end_server "$NAME-again" server-off-again
healthy off "after it was killed"
state "$WORK/off/navidrome.db" off-used

# the disk with the music is not there: an empty folder in its place, and somebody even asks for a scan
mkdir -p "$WORK/no-music"
MUSIC_NOW="$WORK/no-music"
if start_server "$IMAGE" off off "$NAME-away"; then
  call startScan -d fullScan=true >/dev/null
  sleep 15
  ok "with the music away it starts"
else did_not_start "$NAME-away" "with the music away it did not start"; fi
end_server "$NAME-away" server-music-away
MUSIC_NOW=""
state "$WORK/off/navidrome.db" music-away
same_state off-used music-away "with the music away nothing changes"
[ "$(sql "$WORK/off/navidrome.db" 'SELECT count(*) FROM media_file WHERE missing = 0')" = "$(pick 'SELECT count(*) FROM media_file WHERE missing = 0')" ] && ok "and no song is taken for gone" || bad "with the music away songs were taken for gone"

echo "== 4. the way back, and there again"
LAST=off-used
again() { # <image> <on|off> <name> <what>
  if start_server "$1" "$2" off "$NAME-$3"; then ok "$4: it starts"; else did_not_start "$NAME-$3" "$4: it did not start"; return; fi
  check "$4: its start-up scan is over" settled "$NAME-$3"
  check "$4: nothing was scanned in full" bash -c '! docker logs "$1" 2>&1 | grep -qE "scan started .*full=true|scan_type=full|Full scan required|Executing initial scan"' _ "$NAME-$3"
  check "$4: the session made without Navidrome goes on" session_works "$SESSION_OFF"
  check "$4: the password signs in" test -n "$(session)"
  check "$4: the star is there" bash -c 'grep -c "\"starred\":" >/dev/null' < <(call getSong --data-urlencode "id=$SONG")
  sleep 20
  no_errors "$NAME-$3" "$4"
  end_server "$NAME-$3" "server-$3"
  state "$WORK/off/navidrome.db" "$3"
  same_state "$LAST" "$3" "$4: everything as it was left, covers and secrets too"
  LAST="$3"
  healthy off "$4"
}
again "$IMAGE" on back-new "the new image with Navidrome"
again "$IMAGE_NOW" on back-now "the image that runs today"
again "$IMAGE" off once-more "without Navidrome once more"

echo "== 5. what is to be refused"
refused() { # <folder> <container> <what its log is to say> <what> [<docker option>...]
  local folder="$1" name="$2" says="$3" what="$4"; shift 4
  if start_server "$IMAGE" off "$folder" "$name" "$@"; then bad "$what: it started all the same"
  elif log_of "$name" | grep -cE "$says" >/dev/null; then ok "$what: it does not start, and says why"
  else bad "$what: it did not start, but for another reason: $(log_of "$name" | tail -1 | cut -c1-300)"; fi
  docker rm -f "$name" >/dev/null 2>&1
}
mkdir -p "$WORK/wrong/artwork/hashed" && : > "$WORK/wrong/artwork/hashed/x.jpg"
refused wrong "$NAME-wrong" 'there is no database at .*artwork' "our traces without a database"
[ -e "$WORK/wrong/navidrome.db" ] && bad "it made a database there all the same"
if [ -n "$(env_of ND_PASSWORDENCRYPTIONKEY)" ]; then
  refused off "$NAME-key" 'PasswordEncryptionKey' "another PasswordEncryptionKey" -e "ND_PASSWORDENCRYPTIONKEY=another-$PASS"
  state "$WORK/off/navidrome.db" other-key
  same_state "$LAST" other-key "and leaves the database as it was"
fi

echo "== 6. nothing else was touched"
check "the snapshot is as it was" test "$SNAP_SHA" = "$(sha256sum < "$SNAP")"
check "$CONTAINER ran on, not restarted" test "$STATE_BEFORE" = "$(insp '{{.Image}} {{.State.StartedAt}} {{.RestartCount}}')"
say '  not shown by this: a new album, artist or playlist file coming in by itself; pictures and texts from outside (Deezer);'
say '                     two-step verification, app passwords and API keys (the copies run without the first); Sonus Connect;'
say '                     the playback library and the R2 mirror; how it does over days. Look at them after the switch.'
report
