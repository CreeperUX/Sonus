#!/bin/bash
# Step 7g's rehearsal (docs/scanner.md 4.13): what would the switch to the Rust scanner (SONUS_SCANNER=rust) do to this
# server's own library? Run on the server's host, as root, with the owner's OK. Everything happens on copies:
#
#   A. Copies of a snapshot of the database, each scanned once with the real music (mounted read-only): a quick and a
#      full scan by the frozen Navidrome and by the Rust scanner. Go against Rust; each before against after; the
#      owner's own data (stars, ratings, plays, playlists, users) and the song ids before and after; the search index.
#      The albums whose id changes in a full scan, and every album star or rating that would not come along, by name.
#   B. The whole server on another copy, reachable from this host only (a network of its own, without a way out):
#      started with the switch on; its start-up quick scan; a full scan while songs are starred and played over HTTP
#      (as a trusted proxy's user: Navidrome itself does those writes) and another connection takes the write lock over
#      and over; then started again with the switch off, which is the way back.
#
# The running server is not stopped, changed or signalled: its database is read once, by SQLite's online backup. The
# work folder (0700: it holds a copy of the database) is made beside the data folder and removed at the end, whatever
# happens; so are the containers and the network, which carry the label sonus-7g.
#
# Usage:  IMAGE=<sonus-server image with the scanner> bash nas-7g-rehearsal.sh
# Optional: CONTAINER=<name> (default Sonus); OUT=<new file>: where the report goes as a .tgz (default: printed as
#           base64 between BEGIN-REPORT and END-REPORT). It names albums: keep it to yourself.
# Exit code: 0 every check passed; 1 one did not (each is printed as ok or FAILED); 2 the rehearsal could not run.
# Keep this file ASCII: scripts piped through PowerShell to ssh lose other characters.
set -uo pipefail
umask 077

IMAGE="${IMAGE:?set IMAGE to a sonus-server image}"
CONTAINER="${CONTAINER:-Sonus}"
OUT="${OUT:-}"
TS="$(date -u +%Y%m%d-%H%M%S)"
NAME="sonus-7g-$TS"
LABEL="sonus-7g=$TS"
WORK=""
FAILS=0

stop() { echo "CANNOT RUN: $*" >&2; exit 2; }
say() { echo "$*"; [ -n "$WORK" ] && echo "$*" >> "$WORK/report/summary.txt"; return 0; }
ok() { say "  ok      $*"; }
bad() { say "  FAILED  $*"; FAILS=$((FAILS + 1)); }
check() { local what="$1"; shift; if "$@"; then ok "$what"; else bad "$what"; fi; }
now_ms() { echo $(($(date +%s%N) / 1000000)); }

finish() {
  local code=$?
  # nothing may cut the cleanup short: the work folder holds a key and copies of the database
  trap '' INT TERM HUP PIPE
  trap - EXIT
  [ -n "${LOCKER:-}" ] && kill "$LOCKER" 2>/dev/null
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
for tool in docker sqlite3 curl sha256sum base64 tar; do command -v "$tool" >/dev/null || stop "no $tool on this host"; done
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
[ -z "$(env_of ND_DBPATH)$(env_of ND_BASEURL)" ] || stop "$CONTAINER sets ND_DBPATH or ND_BASEURL: set this script up for that first"
case "$(env_of ND_CONFIGFILE)" in '' | /data/navidrome.toml) ;; *) stop "$CONTAINER sets ND_CONFIGFILE: set this script up for that first" ;; esac
case "$(insp '{{json .Config.Entrypoint}} {{json .Config.Cmd}}')" in '["/app/sonus-server"] null' | '["/app/sonus-server"] []') ;; *) stop "$CONTAINER starts with a command or arguments of its own: set this script up for that first" ;; esac
for ext in toml yaml yml ini json; do [ -e "$DATA/navidrome.$ext" ] && stop "$CONTAINER has a config file (navidrome.$ext): set this script up for that first"; done
case "$(env_of SONUS_SCANNER)" in '' | go) ;; *) stop "$CONTAINER already uses the Rust scanner" ;; esac
# the playback library's folder on the host, through the mount it is in: never inside the music
RENDITIONS="$(env_of SONUS_RENDITIONS_DIR)"
folder="${RENDITIONS:-/data/sonus-renditions}"; best=""; host=""
while IFS='|' read -r to from; do
  case "$folder/" in "$to"/*) [ ${#to} -gt ${#best} ] && { best="$to"; host="$from${folder#"$to"}"; } ;; esac
done <<<"$(insp '{{range .Mounts}}{{.Destination}}|{{.Source}}{{println}}{{end}}')"
# (Unraid shows one folder as /mnt/user/<share>/... and as /mnt/<pool>/<share>/...: compared from the share on)
shared() { local p; p="$(realpath -m "$1")"; case "$p" in /mnt/*/*) p="${p#/mnt/*/}"; echo "/mnt/*/$p" ;; *) echo "$p" ;; esac; }
[ -n "$host" ] && case "$(shared "$host")/" in "$(shared "$MUSIC")"/*) stop "the playback library's folder ($folder) is inside the music: the Rust scanner would not scan; move it first (SONUS_RENDITIONS_DIR)" ;; esac
live_sql() { sqlite3 -readonly -cmd '.timeout 15000' "$DATA/navidrome.db" "$1"; }
[ "$(live_sql 'SELECT count(*) FROM library')" = 1 ] || stop "the database has not exactly one library"
[ "$(live_sql "SELECT count(*) FROM library WHERE last_scan_started_at NOT LIKE '0001-01-01%'")" = 0 ] || stop "a scan is running (or was interrupted) on $CONTAINER: try again later"
DB_KB=$(($(stat -c %s "$DATA/navidrome.db") / 1024))
FREE_KB="$(df -Pk "$(dirname "$DATA")" | awk 'NR == 2 { print $4 }')"
[ "$FREE_KB" -gt $((DB_KB * 30 + 1048576)) ] || stop "not enough free space beside $DATA"
docker image inspect "$IMAGE" >/dev/null 2>&1 || docker pull -q "$IMAGE" >/dev/null || stop "cannot pull $IMAGE"
version() { "$@" --version 2>&1 | head -1; }
GO_LIVE="$(version docker exec "$CONTAINER" /app/navidrome)"
GO_IMAGE="$(version docker run --rm --label "$LABEL" --network none --entrypoint /app/navidrome "$IMAGE")"
[ -n "$GO_LIVE" ] && [ "$GO_LIVE" = "$GO_IMAGE" ] || stop "the image's Navidrome ($GO_IMAGE) is not the running one ($GO_LIVE)"
STATE_BEFORE="$(insp '{{.Image}} {{.State.StartedAt}} {{.RestartCount}}')"

WORK="$(dirname "$DATA")/$NAME"
mkdir "$WORK" || { WORK=""; stop "cannot make the work folder"; }
mkdir -p "$WORK"/{snap,copies/src,report} || stop "cannot fill the work folder"
say "rehearsal $TS: image $(docker image inspect -f '{{index .Config.Labels "org.opencontainers.image.revision"}}' "$IMAGE" | cut -c1-12), Navidrome $GO_IMAGE"

# The container's own Navidrome settings (its scanner's, its time zone), but its folders and what reaches outside. The
# file holds the password encryption key: it stays in the work folder and is never printed.
insp '{{range .Config.Env}}{{println .}}{{end}}' | grep -E '^(ND_[A-Za-z0-9_]+|TZ)=' \
  | grep -vE '^ND_(DATAFOLDER|MUSICFOLDER|CACHEFOLDER|CONFIGFILE|DBPATH|PORT|ADDRESS|LOGLEVEL|LOGFILE|BACKUP_[A-Z]+|EXTAUTH_[A-Z]+|REVERSEPROXY[A-Z]+|ENABLEEXTERNALSERVICES|ENABLEINSIGHTSCOLLECTOR)=' > "$WORK/nd.env"
say "scanner settings of $CONTAINER: $(grep -E '^(ND_(SCAN|PID|TAGS|PLAYLIST|IGNORE|FOLLOW)|TZ=)' "$WORK/nd.env" | tr '\n' ' ')"
DFF=""
OVERLAY="$DATA/resources/mime_types.yaml"
[ -f "$OVERLAY" ] && grep -qE '^[[:space:]]*["'\'']?\.dff' "$OVERLAY" && DFF="--go-reads-dff"

echo "== 1. a snapshot of the database (SQLite's online backup)"
sqlite3 -readonly -cmd '.timeout 15000' "$DATA/navidrome.db" ".backup '$WORK/snap/navidrome.db'" || stop "the backup failed"
sql() { sqlite3 -cmd '.timeout 15000' "$@"; }
[ "$(sql "$WORK/snap/navidrome.db" 'PRAGMA quick_check')" = ok ] || stop "the snapshot is damaged"
sql "$WORK/snap/navidrome.db" 'PRAGMA journal_mode = DELETE' >/dev/null
[ "$(sql "$WORK/snap/navidrome.db" "SELECT count(*) FROM library WHERE last_scan_started_at NOT LIKE '0001-01-01%'")" = 0 ] || stop "a scan began on $CONTAINER just now: try again later"
SNAP_SHA="$(sha256sum < "$WORK/snap/navidrome.db")"
say "snapshot: $(sql -separator ' ' "$WORK/snap/navidrome.db" "SELECT (SELECT count(*) FROM media_file) || ' songs,', (SELECT count(*) FROM album) || ' albums,', (SELECT count(*) FROM playlist) || ' playlists,', (SELECT count(*) FROM annotation) || ' annotations'"); the last scan was $(sql "$WORK/snap/navidrome.db" "SELECT coalesce((SELECT value FROM property WHERE id = 'LastScanType'), '?')")"

# (few CPU shares: the running server comes first)
common=(--rm --label "$LABEL" --cpu-shares 128 --network none --env-file "$WORK/nd.env" -v "$MUSIC:/music:ro" -v "$WORK/copies:/work")
# (/snap as the data folder: the scan's guards then know the snapshot as the live database)
tool() { docker run "${common[@]}" -e ND_DATAFOLDER=/snap -e ND_MUSICFOLDER=/music -v "$WORK/snap:/snap:ro" --entrypoint /app/sonus-server "$IMAGE" "$@"; }
go_scan() {
  local dir="$1"; shift
  docker run "${common[@]}" -e "ND_DATAFOLDER=/work/$dir" -e "ND_CACHEFOLDER=/work/$dir/cache" -e ND_MUSICFOLDER=/music -e ND_LOGLEVEL=info \
    -e ND_ENABLEEXTERNALSERVICES=false -e ND_ENABLEINSIGHTSCOLLECTOR=false --entrypoint /app/navidrome "$IMAGE" scan "$@"
}

echo "== 2. copies, and four scans of them"
tool scan-copy --from /snap/navidrome.db --to /work/src/source.db >/dev/null || stop "scan-copy failed"
for kind in quick full; do
  full=""; [ "$kind" = full ] && full="--full"
  mkdir -p "$WORK/copies/go-$kind/resources" "$WORK/copies/new-$kind" "$WORK/copies/rust-$kind"
  [ -f "$OVERLAY" ] && cp "$OVERLAY" "$WORK/copies/go-$kind/resources/mime_types.yaml"
  tool scan-copy --from /work/src/source.db --to "/work/new-$kind/go.db" >/dev/null && mv "$WORK/copies/new-$kind/go.db" "$WORK/copies/go-$kind/navidrome.db" || stop "copy for Go"
  tool scan-copy --from /work/src/source.db --to "/work/rust-$kind/rust.db" >/dev/null || stop "copy for Rust"
  t=$(now_ms)
  go_scan "go-$kind" $full > "$WORK/report/go-$kind.log" 2>&1; code=$?
  # (Navidrome's command exits 0 when its scan failed, too: its log says so)
  if [ $code -eq 0 ] && ! grep -qE 'level=(error|fatal)' "$WORK/report/go-$kind.log"; then ok "Go's $kind scan, $(($(now_ms) - t)) ms"; else bad "Go's $kind scan (exit $code): $(grep -m1 -E 'level=(error|fatal)' "$WORK/report/go-$kind.log" | cut -c1-200)"; fi
  t=$(now_ms)
  # shellcheck disable=SC2086
  tool scan --db "/work/rust-$kind/rust.db" --music /music $full $DFF > "$WORK/report/rust-$kind.txt" 2>&1; code=$?
  if [ $code -eq 0 ]; then ok "Rust's $kind scan, $(($(now_ms) - t)) ms"; else bad "Rust's $kind scan (exit $code): $(grep -m1 -vE '^(Navidrome config|settings)' "$WORK/report/rust-$kind.txt" | cut -c1-200)"; fi
  say "          $(grep -E '^(garbage collection|final steps|phase 1)' "$WORK/report/rust-$kind.txt" | tr '\n' ';')"
done
# (folders without music come in and are collected again on every quick scan, Go's too: what counts is what is left)
mkdir -p "$WORK/copies/rust-once" && cp "$WORK/copies/rust-quick/rust.db" "$WORK/copies/rust-once/rust.db" || stop "copy for the second scan"
tool scan --db /work/rust-quick/rust.db --music /music $DFF > "$WORK/report/rust-quick-again.txt" 2>&1; again=$?

echo "== 3. Go against Rust, and each scan's before against after"
differences() { sed -n 's/^differences: \([0-9][0-9]*\).*/\1/p' "$WORK/report/$1.txt" | head -1; }
compare() { # (cells of the tables that hold secrets are never kept; no scan writes them)
  local name="$1"; shift
  tool scan-compare-copies "$@" --max-diffs 100000 2>&1 | grep -avE '^  (user|user_props|player|transcoding|share|plugin|sonus_[a-z_]+) |^  property .*([Ss]ecret|[Kk]ey|JWT)' > "$WORK/report/$name.txt"
}
for kind in quick full; do
  compare "go-vs-rust-$kind" --source /work/src/source.db --go "/work/go-$kind/navidrome.db" --rust "/work/rust-$kind/rust.db"
  compare "before-after-rust-$kind" --before /work/src/source.db --after "/work/rust-$kind/rust.db"
  compare "before-after-go-$kind" --before /work/src/source.db --after "/work/go-$kind/navidrome.db"
  say "  $kind scan: Go against Rust $(differences "go-vs-rust-$kind") differences; before against after: Rust $(differences "before-after-rust-$kind"), Go $(differences "before-after-go-$kind")"
  d="$(differences "go-vs-rust-$kind")"
  # Go writes a few rows by chance (docs/scanner.md 4.8): a handful is looked at by hand, more is a failure
  if [ -z "$d" ]; then bad "the $kind scans could not be compared"; elif [ "$d" -eq 0 ]; then ok "the $kind scans wrote the same"; elif [ "$d" -le 10 ]; then say "  look    the $kind scans differ in $d places: $(sed -n '/^differences/,$p' "$WORK/report/go-vs-rust-$kind.txt" | sed -n 2,4p | cut -c1-160 | tr '\n' ';')"; else bad "the $kind scans differ in $d places"; fi
done

compare before-after-again --before /work/rust-once/rust.db --after /work/rust-quick/rust.db
if [ "$again" = 0 ] && [ "$(differences before-after-again)" = 0 ]; then ok "a second quick scan leaves the database as it was"; else bad "a second quick scan (exit $again) changed the database: $(differences before-after-again) differences"; fi

echo "== 4. the owner's data before and after the Rust scans"
SRC="$WORK/copies/src/source.db"
rows_changed() { # <before> <after> <table> [<where>]: rows of the table only one of them has (but for when a user was last here, and
  # the totals and times a scan counts for a playlist)
  local c
  c="$(sql "$1" "SELECT group_concat('\"' || name || '\"') FROM pragma_table_info('$3') WHERE name NOT IN ('last_access_at', 'last_login_at') AND ('$3' <> 'playlist' OR name IN ('id', 'name', 'comment', 'public', 'path', 'sync', 'rules', 'owner_id', 'created_at', 'uploaded_image', 'external_image_url'))")"
  sql "$1" "ATTACH '$2' AS a; SELECT (SELECT count(*) FROM (SELECT $c FROM main.$3 ${4:-} EXCEPT SELECT $c FROM a.$3 ${4:-})) + (SELECT count(*) FROM (SELECT $c FROM a.$3 ${4:-} EXCEPT SELECT $c FROM main.$3 ${4:-}))"
}
own_tables="$(sql "$SRC" "SELECT name FROM sqlite_master WHERE type = 'table' AND (name IN ('user', 'user_props', 'user_library', 'player', 'playlist', 'playlist_tracks', 'bookmark', 'playqueue', 'share', 'radio', 'scrobbles', 'scrobble_buffer', 'transcoding') OR name LIKE 'sonus\_%' ESCAPE '\') AND name NOT IN ('sonus_scan_copy', 'sonus_scan_state') ORDER BY name")"
for t in user playlist playlist_tracks playqueue; do echo "$own_tables" | grep -cx "$t" >/dev/null || stop "the snapshot has no table $t"; done
same_owner_data() { # <before> <after> <what> [marks]: with marks, the stars and ratings of albums and artists too
  local changed="" t n
  for t in $own_tables; do
    n="$(rows_changed "$1" "$2" "$t")"
    [ "$n" = 0 ] || changed="$changed $t=${n:-error}"
  done
  n="$(rows_changed "$1" "$2" annotation "WHERE item_type = 'media_file'")"
  [ "$n" = 0 ] || changed="$changed song-annotations=${n:-error}"
  if [ "${4:-}" = marks ]; then
    n="$(sql "$1" "ATTACH '$2' AS a; CREATE TEMP VIEW b4 AS SELECT user_id, item_type, item_id, coalesce(starred, 0), coalesce(rating, 0) FROM main.annotation WHERE coalesce(starred, 0) <> 0 OR coalesce(rating, 0) > 0; CREATE TEMP VIEW af AS SELECT user_id, item_type, item_id, coalesce(starred, 0), coalesce(rating, 0) FROM a.annotation WHERE coalesce(starred, 0) <> 0 OR coalesce(rating, 0) > 0; SELECT (SELECT count(*) FROM (SELECT * FROM b4 EXCEPT SELECT * FROM af)) + (SELECT count(*) FROM (SELECT * FROM af EXCEPT SELECT * FROM b4))")"
    [ "$n" = 0 ] || changed="$changed album-and-artist-marks=${n:-error}"
  fi
  if [ -z "$changed" ]; then ok "$3: users, playlists, plays, and every song's stars, ratings and counts are the same${4:+, and the stars and ratings of albums and artists}"; else bad "$3: rows changed:$changed"; fi
  n="$(sql "$1" "ATTACH '$2' AS a; SELECT (SELECT count(*) FROM (SELECT id, rowid, path FROM main.media_file EXCEPT SELECT id, rowid, path FROM a.media_file)) + (SELECT count(*) FROM (SELECT id, rowid, path FROM a.media_file EXCEPT SELECT id, rowid, path FROM main.media_file))")"
  if [ "$n" = 0 ]; then ok "$3: every song keeps its id and row"; else bad "$3: ${n:-error} songs changed id, row or path"; fi
}
FTS="media_file_fts album_fts artist_fts"
sqlite3 :memory: 'CREATE VIRTUAL TABLE t USING fts5(c)' 2>/dev/null || { FTS=""; say "  look    this host's sqlite3 has no FTS5: the search index is not checked"; }
orphans() { sql "$1" 'PRAGMA foreign_key_check' | grep -c .; }
ORPHANS="$(orphans "$SRC")" # (what the database had already is not a scan's)
healthy() { # <db> <what>
  local t r=""
  [ "$(sql "$1" 'PRAGMA integrity_check')" = ok ] || r="integrity_check"
  [ "$(orphans "$1")" -le "$ORPHANS" ] || r="$r foreign_key_check"
  for t in $FTS; do sql "$1" "INSERT INTO $t($t, rank) VALUES ('integrity-check', 1)" >/dev/null 2>&1 || r="$r $t"; done
  if [ -z "$r" ]; then ok "$2: the database${FTS:+ and the structure of its search index} still sound"; else bad "$2: not sound: $r"; fi
}
for kind in quick full; do
  AFTER="$WORK/copies/rust-$kind/rust.db"
  if [ "$kind" = quick ]; then same_owner_data "$SRC" "$AFTER" "after the quick scan" marks; else same_owner_data "$SRC" "$AFTER" "after the full scan"; fi
  healthy "$AFTER" "after the $kind scan"
  # An album's id is made from its tags: songs scanned long ago can sit under ids today's rules no longer make. Where
  # do an old album's songs go, and do its star and rating go with them?
  sql "$SRC" > "$WORK/report/numbers-$kind.txt" <<SQL
ATTACH '$AFTER' AS a;
CREATE TEMP TABLE went AS SELECT DISTINCT o.album_id AS old, n.album_id AS new FROM main.media_file o JOIN a.media_file n ON n.id = o.id;
CREATE TEMP TABLE marks AS
  SELECT m.user_id, m.item_id AS old, coalesce(m.starred, 0) <> 0 AS starred, coalesce(m.rating, 0) AS rating,
    EXISTS (SELECT 1 FROM a.album x WHERE x.id = m.item_id) AS stays,
    (SELECT count(*) FROM went w WHERE w.old = m.item_id) AS parts,
    coalesce((SELECT max(coalesce(n.starred, 0) <> 0) FROM a.annotation n WHERE n.item_type = 'album' AND n.user_id = m.user_id AND (n.item_id = m.item_id OR n.item_id IN (SELECT new FROM went w WHERE w.old = m.item_id))), 0) AS star_after,
    coalesce((SELECT max(coalesce(n.rating, 0)) FROM a.annotation n WHERE n.item_type = 'album' AND n.user_id = m.user_id AND (n.item_id = m.item_id OR n.item_id IN (SELECT new FROM went w WHERE w.old = m.item_id))), 0) AS rating_after
  FROM main.annotation m WHERE m.item_type = 'album' AND (coalesce(m.starred, 0) <> 0 OR coalesce(m.rating, 0) > 0);
CREATE TEMP VIEW judged AS SELECT *, star_after < starred OR (rating > 0 AND rating_after <> rating) AS lost FROM marks;
.headers on
.mode tabs
.output '$WORK/report/album-ids-$kind.tsv'
SELECT o.id AS old_id, o.name AS album, o.album_artist AS artist, o.song_count AS songs, n.id AS new_id, n.name AS new_album, n.album_artist AS new_artist, n.song_count AS new_songs
  FROM main.album o LEFT JOIN went w ON w.old = o.id LEFT JOIN a.album n ON n.id = w.new WHERE o.id NOT IN (SELECT id FROM a.album) ORDER BY 3, 2, 1, 5;
.output '$WORK/report/album-marks-$kind.tsv'
SELECT CASE WHEN m.lost THEN 'LOST' ELSE 'comes along' END AS verdict, u.user_name AS user, o.name AS album, o.album_artist AS artist,
    m.starred, m.rating, m.star_after, m.rating_after, m.stays, m.parts, m.old AS old_id
  FROM judged m JOIN main.user u ON u.id = m.user_id LEFT JOIN main.album o ON o.id = m.old WHERE NOT (m.stays AND star_after = starred AND rating_after = rating) ORDER BY 1 DESC, 2, 4, 3;
.output stdout
.headers off
.mode list
.separator ' '
SELECT 'albums-gone', count(*) FROM main.album WHERE id NOT IN (SELECT id FROM a.album);
SELECT 'albums-new', count(*) FROM a.album WHERE id NOT IN (SELECT id FROM main.album);
SELECT 'songs-in-another-album', count(*) FROM main.media_file o JOIN a.media_file n ON n.id = o.id WHERE n.album_id <> o.album_id;
SELECT 'album-marks', count(*) FROM marks;
SELECT 'album-marks-lost', count(*) FROM judged WHERE lost;
SELECT 'artist-marks-lost', count(*) FROM (SELECT user_id, item_id, coalesce(starred, 0), coalesce(rating, 0) FROM main.annotation WHERE item_type = 'artist' AND (coalesce(starred, 0) <> 0 OR coalesce(rating, 0) > 0)
  EXCEPT SELECT user_id, item_id, coalesce(starred, 0), coalesce(rating, 0) FROM a.annotation WHERE item_type = 'artist');
SQL
  value() { awk -v k="$1" '$1 == k { print $2 }' "$WORK/report/numbers-$kind.txt"; }
  say "          after the $kind scan: $(value albums-gone) albums gone, $(value albums-new) new, $(value songs-in-another-album) songs in another album; of $(value album-marks) starred or rated albums $(value album-marks-lost) lose the star or rating; artists: $(value artist-marks-lost)"
  if [ "$(grep -cE '^[a-z-]+ [0-9]+$' "$WORK/report/numbers-$kind.txt")" != 6 ]; then
    bad "the $kind scan's effect on albums could not be counted"
  elif [ "$kind" = quick ]; then
    if [ "$(value albums-gone)$(value albums-new)$(value album-marks-lost)$(value artist-marks-lost)" = 0000 ]; then ok "the quick scan (what the switch itself runs) changes no album and loses no mark"; else bad "the quick scan changes albums or loses marks"; fi
  elif [ "$(value album-marks-lost)$(value artist-marks-lost)" != 00 ]; then
    say "  look    a full scan would lose marks: album-marks-full.tsv names them"
  fi
done

echo "== 5. the server with the switch on, on a copy"
docker network create --internal --label "$LABEL" "$NAME" >/dev/null || stop "cannot make the network"
SUBNET="$(docker network inspect "$NAME" --format '{{(index .IPAM.Config 0).Subnet}}')"
ADMIN="$(sql "$SRC" 'SELECT user_name FROM user WHERE is_admin = 1 ORDER BY created_at LIMIT 1')"
[ -n "$SUBNET" ] && [ -n "$ADMIN" ] || stop "no network address, or no admin in the database"
mkdir -p "$WORK/live/resources"
cp "$WORK/snap/navidrome.db" "$WORK/live/navidrome.db"
[ -f "$OVERLAY" ] && cp "$OVERLAY" "$WORK/live/resources/mime_types.yaml"
LIVE="$WORK/live/navidrome.db"
start_server() { # <go|rust> <container>: the server on $WORK/live; its address in BASE
  docker run -d --name "$2" --label "$LABEL" --cpu-shares 128 --network "$NAME" --env-file "$WORK/nd.env" -v "$WORK/live:/data" -v "$MUSIC:/music:ro" \
    -e "SONUS_SCANNER=$1" -e ND_LOGLEVEL=info -e ND_ENABLEEXTERNALSERVICES=false -e ND_ENABLEINSIGHTSCOLLECTOR=false \
    -e ND_EXTAUTH_USERHEADER=X-Sonus-Rehearsal -e "ND_EXTAUTH_TRUSTEDSOURCES=$SUBNET" -e "SONUS_RENDITIONS_DIR=$RENDITIONS" "$IMAGE" >/dev/null || return 1
  BASE="http://$(docker inspect "$2" --format "{{(index .NetworkSettings.Networks \"$NAME\").IPAddress}}"):4533"
  for _ in $(seq 1 90); do
    [ "$(curl -s -o /dev/null -m 5 -w '%{http_code}' "$BASE/rest/getOpenSubsonicExtensions")" = 200 ] && [ "$(call getScanStatus | grep -c '"status":"ok"')" = 1 ] && return 0
    sleep 1
  done
  return 1
}
call() { curl -s -m 60 -G -H "X-Sonus-Rehearsal: $ADMIN" "$BASE/rest/$1" --data-urlencode v=1.16.1 --data-urlencode c=sonus-rehearsal --data-urlencode f=json "${@:2}"; }
log_of() { docker logs "$1" 2>&1; }
# (grep -c reads to the end: with -q, docker could die of the closed pipe, and pipefail would call that no match)
logged() { log_of "$1" | grep -cE "$2" >/dev/null; }
wait_log() { for _ in $(seq 1 "$3"); do logged "$1" "$2" && return 0; sleep 1; done; return 1; }
end_server() { docker stop -t 60 "$1" >/dev/null 2>&1; log_of "$1" > "$WORK/report/$2.log"; docker rm "$1" >/dev/null 2>&1; }

if start_server rust "$NAME-on"; then ok "it starts with the switch on"; else bad "it did not start with the switch on: $(log_of "$NAME-on" | grep -iE 'error' | tail -2 | cut -c1-300 | tr '\n' ';')"; fi
check "its start-up quick scan ran" wait_log "$NAME-on" 'scan finished scan_type=quick ' 120
say "          $(log_of "$NAME-on" | grep -m1 'scan finished' | sed 's/^[^ ]* *//')"
check "it watches the music folder" wait_log "$NAME-on" 'the folder watcher started' 30
check "its Navidrome does not scan" bash -c '! docker logs "$1" 2>&1 | grep -qE "Scanner: Starting|Executing initial scan|Resuming interrupted scan|Full scan required"' _ "$NAME-on"
end_server "$NAME-on" server-on
healthy "$LIVE" "after its first run"
cp "$LIVE" "$WORK/copies/live-quick.db"; rm -f "$WORK/copies/live-quick.db-wal" "$WORK/copies/live-quick.db-shm"
own_all="$own_tables"; own_tables="$(echo "$own_tables" | grep -vxE 'player|sonus_connect_session|sonus_server_schema')"
same_owner_data "$SRC" "$WORK/copies/live-quick.db" "after its first run" marks

echo "== 6. a full scan while the library is used"
if start_server rust "$NAME-load"; then
  wait_log "$NAME-load" 'scan finished scan_type=quick ' 120
  for _ in $(seq 1 60); do call getScanStatus | grep -c '"scanning":false' >/dev/null && break; sleep 1; done
  SONG="$(sql "$SRC" 'SELECT id FROM media_file WHERE missing = 0 ORDER BY id LIMIT 1')"
  # another connection that asks for the write lock again and again, waiting up to 15 s as Navidrome's do
  : > "$WORK/report/lock-waits.txt"
  ( while :; do t=$(now_ms); sqlite3 -cmd '.timeout 15000' "$LIVE" "BEGIN IMMEDIATE; UPDATE property SET value = value WHERE id = 'sonus-rehearsal'; COMMIT;" >/dev/null 2>&1 && r=ok || r=busy; echo "$(($(now_ms) - t)) $r"; done >> "$WORK/report/lock-waits.txt" ) &
  LOCKER=$!
  call startScan --data-urlencode fullScan=true >/dev/null
  check "a full scan starts when asked" wait_log "$NAME-load" 'scan started .*full=true' 10
  : > "$WORK/report/requests.txt"
  for i in $(seq 1 2000); do
    for r in star unstar; do printf '%s %s\n' "$r" "$(call "$r" --data-urlencode "id=$SONG" -o "$WORK/answer" -w '%{http_code} %{time_total}')" >> "$WORK/report/requests.txt"; grep -q '"status":"ok"' "$WORK/answer" || echo "$r refused" >> "$WORK/report/requests.txt"; done
    printf 'scrobble %s\n' "$(call scrobble --data-urlencode "id=$SONG" --data-urlencode submission=true -o "$WORK/answer" -w '%{http_code} %{time_total}')" >> "$WORK/report/requests.txt"
    grep -q '"status":"ok"' "$WORK/answer" || echo "scrobble refused" >> "$WORK/report/requests.txt"
    logged "$NAME-load" 'scan finished scan_type=full |scan failed' && break
  done
  kill "$LOCKER" 2>/dev/null; wait "$LOCKER" 2>/dev/null; LOCKER=""
  say "          $(log_of "$NAME-load" | grep 'scan finished' | tail -1 | sed 's/^[^ ]* *//')"
  check "the full scan ended" logged "$NAME-load" 'scan finished scan_type=full '
  n="$(grep -cE '^(star|unstar|scrobble) [0-9]' "$WORK/report/requests.txt")"; wrong="$(grep -cvE '^(star|unstar|scrobble) 200 ' "$WORK/report/requests.txt")"
  slow="$(awk '$3 + 0 > m { m = $3 + 0 } END { printf "%d", m * 1000 }' "$WORK/report/requests.txt")"
  if [ "$n" -gt 0 ] && [ "$wrong" = 0 ]; then ok "$n stars and plays during it, none failed, the slowest $slow ms"; else bad "$wrong of $n stars and plays failed during it"; fi
  locks="$(grep -c . "$WORK/report/lock-waits.txt")"; busy="$(grep -c busy "$WORK/report/lock-waits.txt")"; longest="$(sort -n "$WORK/report/lock-waits.txt" | tail -1 | cut -d' ' -f1)"
  if [ "$locks" -gt 0 ] && [ "$busy" = 0 ] && [ "${longest:-99999}" -lt 5000 ]; then ok "another writer got the lock $locks times, the longest wait $longest ms (Navidrome gives up after 15000)"; else bad "another writer: $busy of $locks refused, the longest wait ${longest:-?} ms"; fi
  check "nothing in the server's log was locked out" bash -c '! docker logs "$1" 2>&1 | grep -qi "database is locked"' _ "$NAME-load"
else
  bad "it did not start a second time"
fi
end_server "$NAME-load" server-load
healthy "$LIVE" "after the full scan under load"

echo "== 7. the way back: the same data with the switch off"
cp "$LIVE" "$WORK/copies/live-full.db"
if start_server go "$NAME-off"; then ok "it starts with the switch off"; else bad "it did not start with the switch off"; fi
check "Navidrome scans again" wait_log "$NAME-off" 'msg="Scan completed"' 180
end_server "$NAME-off" server-off
same_owner_data "$WORK/copies/live-full.db" "$LIVE" "after going back" marks
healthy "$LIVE" "after going back"
own_tables="$own_all"

echo "== 8. nothing else was touched"
check "the snapshot is as it was" test "$SNAP_SHA" = "$(sha256sum < "$WORK/snap/navidrome.db")"
check "$CONTAINER ran on, not restarted" test "$STATE_BEFORE" = "$(insp '{{.Image}} {{.State.StartedAt}} {{.RestartCount}}')"
say "$([ "$FAILS" = 0 ] && echo "REHEARSAL PASSED" || echo "REHEARSAL: $FAILS checks FAILED") ($(date -u +'%F %T') UTC)"

if [ -n "$OUT" ]; then
  if tar -C "$WORK" -czf "$OUT" report; then echo "report: $OUT"; else echo "!! the report could not be written to $OUT"; FAILS=$((FAILS + 1)); fi
else
  echo "BEGIN-REPORT"; tar -C "$WORK" -czf - report | base64; echo "END-REPORT"
fi
[ "$FAILS" = 0 ]
