#!/bin/bash
# Step 7d (docs/scanner.md 4.11, decision 3): does the Rust folder watcher see every change on the Unraid NAS?
# Measures, on the host, as root, with the owner's OK:
#   - the inotify limits and how many watches are in use; the library's folder count; the Sonus container's mounts;
#   - two watchers (`sonus-server watch`, log only: nothing scanned, nothing written) on one scratch folder, one seeing
#     it through the user share (/mnt/user/<share>/..., shfs) and one through the pool (/mnt/<pool>/<share>/..., the
#     way production mounts its music), while the folder is changed both ways: create, append, touch, rename, delete,
#     a new folder and a file in it, a tree copied in, a tree moved in and a file added in it, a tree removed;
#   - a third watcher on the real music folder, read-only, for a few seconds: does a watch of the whole library start
#     (inotify limits), and how long does it take.
# Production is not touched: its container, data and database are left alone; the scratch folder is a sibling of the
# music folder (never inside it, so production's own watcher does not see it) and is removed at the end.
#
# Usage (on the NAS):  IMAGE=ghcr.io/creeperux/sonus-server:sha-<commit with `watch`> bash nas-watch-measure.sh
# Optional: SMB_WAIT=<seconds> pauses that long for a file copied over SMB into the scratch folder (named op11-smb.mp3);
#           CONTAINER=<name> (default Sonus) is the container whose /music mount names the library;
#           TEST_UID=<uid> (default 65534) the user the watchers run as. inotify counts watches and instances per user,
#           so the watchers use a user no process on the host runs as: production's own watcher keeps its budget.
# Output: /tmp/sonus-watch-<time>/report.txt and the raw logs next to it. Keep this file ASCII: scripts piped through
# PowerShell to ssh lose other characters (the music path is read from docker inspect instead).
set -euo pipefail

IMAGE="${IMAGE:?set IMAGE to a sonus-server image that has the watch command}"
CONTAINER="${CONTAINER:-Sonus}"
SMB_WAIT="${SMB_WAIT:-0}"
TEST_UID="${TEST_UID:-65534}"
WAIT=2s
TS="$(date -u +%Y%m%d-%H%M%S)"
OUT="/tmp/sonus-watch-$TS"
NAME="sonus-watch-test-$TS"
STAGE_NAME="sonus-watch-stage-$TS"
mkdir -p "$OUT"
REPORT="$OUT/report.txt"
say() { echo "$*" | tee -a "$REPORT"; }

MUSIC="$(docker inspect "$CONTAINER" --format '{{range .Mounts}}{{if eq .Destination "/music"}}{{.Source}}{{end}}{{end}}')"
[ -n "$MUSIC" ] && [ -d "$MUSIC" ] || { echo "no /music mount on container $CONTAINER" >&2; exit 2; }
# /mnt/<pool>/<share>/<folder>...: the scratch folder goes into the share, beside the music folder
case "$MUSIC" in
  /mnt/user/*) echo "the music is mounted through /mnt/user: set up this script for that case first" >&2; exit 2 ;;
  /mnt/*/*/*) ;;
  *) echo "unexpected music path layout (want /mnt/<pool>/<share>/<folder>)" >&2; exit 2 ;;
esac
POOL="$(echo "$MUSIC" | cut -d/ -f3)"
SHARE="$(echo "$MUSIC" | cut -d/ -f4)"
POOL_PARENT="/mnt/$POOL/$SHARE"
USER_PARENT="/mnt/user/$SHARE"
POOL_DIR="$POOL_PARENT/$NAME"
USER_DIR="$USER_PARENT/$NAME"
[ -d "$USER_PARENT" ] || { echo "$USER_PARENT does not exist" >&2; exit 2; }
case "$POOL_DIR/" in "$MUSIC"/*) echo "the scratch folder would be inside the music folder" >&2; exit 2 ;; esac

# the watchers' user must be one no process runs as (inotify's limits are per user)
if ps -eo uid= | awk -v u="$TEST_UID" '$1 == u { found = 1 } END { exit !found }'; then
  echo "a process runs as uid $TEST_UID: pick another TEST_UID" >&2; exit 2
fi
# refuse an image without the command (output captured first: under pipefail, grep -q could cut docker off)
help="$(docker run --rm --network none --user "$TEST_UID:$TEST_UID" --entrypoint /app/sonus-server "$IMAGE" watch --help 2>&1 || true)"
grep -q 'Usage: sonus-server watch' <<<"$help" || { echo "$IMAGE has no watch command" >&2; exit 2; }

WATCHERS=()
cleanup() {
  for w in ${WATCHERS[@]+"${WATCHERS[@]}"}; do docker rm -f "$w" >/dev/null 2>&1 || true; done
  # only what this run made, through the user share
  for d in "$USER_DIR" "$USER_PARENT/$STAGE_NAME"; do
    case "$d" in "$USER_PARENT"/sonus-watch-*-"$TS") rm -rf -- "$d" ;; esac
  done
}
trap cleanup EXIT

watches_in_use() { find /proc/[0-9]*/fdinfo -type f 2>/dev/null | xargs -r grep -h '^inotify' 2>/dev/null | wc -l; }

say "== facts ($(date -u +%FT%TZ))"
say "unraid: $(cat /etc/unraid-version 2>/dev/null | tr -d '\n'); kernel $(uname -r)"
for k in max_user_watches max_user_instances max_queued_events; do say "fs.inotify.$k = $(cat /proc/sys/fs/inotify/$k)"; done
say "inotify watches in use (all processes): $(watches_in_use)"
FOLDERS="$(find "$MUSIC" -type d | wc -l)"
MAX_WATCHES="$(cat /proc/sys/fs/inotify/max_user_watches)"
say "music folders (find -type d): $FOLDERS"
say "container $CONTAINER mounts:"
docker inspect "$CONTAINER" --format '{{range .Mounts}}  {{.Source}} -> {{.Destination}} (rw={{.RW}}){{"\n"}}{{end}}' | tee -a "$REPORT"
say "user share: $(findmnt -no FSTYPE -T "$USER_PARENT" 2>/dev/null || stat -f -c %T "$USER_PARENT"); pool: $(findmnt -no FSTYPE -T "$POOL_PARENT" 2>/dev/null || stat -f -c %T "$POOL_PARENT")"
say "image: $IMAGE"

# the scratch folder (made through the user share, seen through the pool too), and what the operations need
mkdir "$USER_DIR" "$USER_PARENT/$STAGE_NAME"
[ -d "$POOL_DIR" ] || { echo "$USER_DIR is not on $POOL_PARENT (the share is not on pool $POOL?)" >&2; exit 2; }
for v in user pool; do
  for f in op02-$v-append op03-$v-touch op04-$v-rename-from op05-$v-delete; do head -c 2000 /dev/urandom > "$USER_DIR/$f.mp3"; done
  mkdir -p "$USER_DIR/op09-$v-rmdir/sub"; head -c 2000 /dev/urandom > "$USER_DIR/op09-$v-rmdir/sub/01.mp3"
  for t in op07-$v-copytree op08-$v-movein; do
    mkdir -p "$USER_PARENT/$STAGE_NAME/$t/CD1"
    for n in 01 02; do head -c 2000 /dev/urandom > "$USER_PARENT/$STAGE_NAME/$t/CD1/$n.mp3"; done
  done
done
sync; sleep 2

start_watcher() { # name, host folder
  local name="$1" dir="$2" extra="${3:-}"
  docker run -d --name "$name" --init --network none --read-only --user "$TEST_UID:$TEST_UID" -v "$dir":/w:ro \
    --entrypoint /app/sonus-server "$IMAGE" watch --music /w --wait "$WAIT" --json $extra >/dev/null
  WATCHERS+=("$name")
}
# a watcher's log captured first (under pipefail, grep -q could cut docker logs off and read as "not started")
started() { local logs; logs="$(docker logs "$1" 2>&1 || true)"; grep -q '"type":"started"' <<<"$logs"; }
running() { [ -n "$(docker ps -q -f name="^$1\$")" ]; }
start_watcher "sonus-watch-user-$TS" "$USER_DIR"
start_watcher "sonus-watch-pool-$TS" "$POOL_DIR"
for i in $(seq 1 30); do
  n=0; for w in "${WATCHERS[@]}"; do if started "$w"; then n=$((n+1)); fi; done
  [ "$n" -eq 2 ] && break; sleep 1
done
say "watchers started: $n of 2; inotify watches in use now: $(watches_in_use)"
if [ "$n" -ne 2 ]; then
  for w in "${WATCHERS[@]}"; do say "$w:"; docker logs "$w" 2>&1 | tail -5 | tee -a "$REPORT"; done
  say "stopping: the changes would be made before every watch is in place"; exit 2
fi

op() { echo "$(date -u +%T.%N | cut -c1-12) $*" >> "$OUT/ops.txt"; }
run_ops() { # via (user|pool), base folder, staging folder
  local v="$1" b="$2" s="$3"
  op "op01-$v create";        head -c 2000 /dev/urandom > "$b/op01-$v-create.mp3"; sleep 2
  op "op02-$v append";        printf x >> "$b/op02-$v-append.mp3"; sleep 2
  op "op03-$v touch";         touch -m -d '2001-01-01 00:00:00' "$b/op03-$v-touch.mp3"; sleep 2
  op "op04-$v rename";        mv "$b/op04-$v-rename-from.mp3" "$b/op04-$v-rename-to.mp3"; sleep 2
  op "op05-$v delete";        rm "$b/op05-$v-delete.mp3"; sleep 2
  op "op06-$v mkdir";         mkdir "$b/op06-$v-newdir"; sleep 1
  op "op06b-$v file in it";   head -c 2000 /dev/urandom > "$b/op06-$v-newdir/op06b-$v-inside.mp3"; sleep 2
  op "op07-$v copy tree";     cp -r "$s/op07-$v-copytree" "$b/"; sleep 2
  op "op08-$v move tree in";  mv "$s/op08-$v-movein" "$b/"; sleep 1
  op "op08b-$v file in it";   head -c 2000 /dev/urandom > "$b/op08-$v-movein/CD1/op08b-$v-after-move.mp3"; sleep 2
  op "op09-$v remove tree";   rm -r "$b/op09-$v-rmdir"; sleep 2
}
run_ops user "$USER_DIR" "$USER_PARENT/$STAGE_NAME"
run_ops pool "$POOL_DIR" "$POOL_PARENT/$STAGE_NAME"
if [ "$SMB_WAIT" -gt 0 ]; then
  op "op11 smb (copy a file named op11-smb.mp3 into \\\\<nas>\\$SHARE\\$NAME now)"
  say "waiting $SMB_WAIT s: copy a file named op11-smb.mp3 into the share folder $SHARE/$NAME over SMB"
  sleep "$SMB_WAIT"
fi
sleep 8
for w in "${WATCHERS[@]}"; do docker logs "$w" > "$OUT/$w.jsonl" 2>&1 || true; done

say ""
say "== which changes each watcher saw (watcher through /mnt/user | watcher through /mnt/$POOL)"
# each operation by the exact path its event names (library-relative to the scratch folder)
checks=""
for v in user pool; do
  checks="$checks op01-$v:op01-$v-create.mp3 op02-$v:op02-$v-append.mp3 op03-$v:op03-$v-touch.mp3"
  checks="$checks op04-$v:op04-$v-rename-to.mp3 op05-$v:op05-$v-delete.mp3 op06-$v:op06-$v-newdir"
  checks="$checks op06b-$v:op06-$v-newdir/op06b-$v-inside.mp3 op07-$v:op07-$v-copytree op08-$v:op08-$v-movein"
  checks="$checks op08b-$v:op08-$v-movein/CD1/op08b-$v-after-move.mp3 op09-$v:op09-$v-rmdir"
done
[ "$SMB_WAIT" -gt 0 ] && checks="$checks op11-smb:op11-smb.mp3"
for c in $checks; do
  label="${c%%:*}"; path="${c#*:}"
  u=$(grep -cF -- "\"path\":\"$path\"" "$OUT/sonus-watch-user-$TS.jsonl" || true)
  p=$(grep -cF -- "\"path\":\"$path\"" "$OUT/sonus-watch-pool-$TS.jsonl" || true)
  printf '%-12s %-14s %-14s %s\n' "$label" "$([ "$u" -gt 0 ] && echo "seen ($u)" || echo MISSED)" "$([ "$p" -gt 0 ] && echo "seen ($p)" || echo MISSED)" "$path" | tee -a "$REPORT"
done
for w in user pool; do
  f="$OUT/sonus-watch-$w-$TS.jsonl"
  say "$w watcher: $(grep -c '"type":"batch"' "$f" || true) batches, $(grep -c '"kind":"Rescan"' "$f" || true) rescans, $(grep -c '"type":"error"' "$f" || true) errors"
  grep '"type":"batch"' "$f" | sed 's/^/  /' | tee -a "$REPORT" >/dev/null || true
done

# the whole library, read-only, a few seconds: does the watch start, and how long does it take. Its watches come out
# of TEST_UID's budget, which nothing else uses; still, it runs only with room to spare.
for w in "${WATCHERS[@]}"; do docker rm -f "$w" >/dev/null 2>&1 || true; done
WATCHERS=()
say ""
say "== a watch of the whole music folder"
if [ $((FOLDERS * 2 + 1024)) -ge "$MAX_WATCHES" ]; then
  say "skipped: $FOLDERS folders against fs.inotify.max_user_watches = $MAX_WATCHES leave too little room"
  say ""
  say "raw logs and ops.txt in $OUT"
  exit 0
fi
T0=$(date +%s.%N)
start_watcher "sonus-watch-music-$TS" "$MUSIC" "--for 20s"
for i in $(seq 1 60); do
  if started "sonus-watch-music-$TS" || ! running "sonus-watch-music-$TS"; then break; fi
  sleep 0.5
done
T1=$(date +%s.%N)
say "started: $(docker logs "sonus-watch-music-$TS" 2>&1 | grep -c '"type":"started"' || true) (after about $(awk "BEGIN { printf \"%.1f\", $T1 - $T0 }") s, container start included); inotify watches in use with it: $(watches_in_use)"
docker logs "sonus-watch-music-$TS" > "$OUT/sonus-watch-music-$TS.jsonl" 2>&1 || true
grep -E '"type":"(error)"|Error|error' "$OUT/sonus-watch-music-$TS.jsonl" | head -5 | tee -a "$REPORT" || true
say ""
say "raw logs and ops.txt in $OUT"
