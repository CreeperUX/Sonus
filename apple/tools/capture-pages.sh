#!/bin/sh
# 用演示数据把 Mac 应用的几个页面各存一张图，给没有 Mac 的人看。不出声，不读写钥匙串，不联网。
# 用法：sh apple/tools/capture-pages.sh 新输出目录（先用 build-app.sh debug 构建；--visual-check 只在 debug 版里有）
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
out=$1
port=${SONUS_DEMO_PORT:-4561}
app="$root/.build/debug-app/Sonus.app/Contents/MacOS/SonusMac"
mkdir -p "$out"
SONUS_DEMO_CONNECT=2 node "$root/../tools/demo-server/demo-server.mjs" "$port" > /dev/null &
server=$!
trap 'kill "$server" 2>/dev/null || true' EXIT
sleep 2
# 名字 页面 主题 宽 其他参数
while read -r name page theme width more; do
    [ -n "$name" ] || continue
    # shellcheck disable=SC2086
    SONUS_DEMO_PORT=$port SONUS_CAPTURE_WIDTH=$width SONUS_CAPTURE_HEIGHT=900 SONUS_CAPTURE_PNG="$out/$name.png" \
        "$app" --visual-check --sonus-page "$page" -SonusTheme "$theme" $more < /dev/null || printf '没有拍到 %s\n' "$name"
done <<'PAGES'
home-dark home dark 1440 --play
home-light home light 1440 --play
album-dark album:al0 dark 1440 --play
artist-light artist:ar0 light 1440
playlist-dark playlist:pl1 dark 1000
search-dark search:月 dark 1440
lyrics-dark lyrics dark 1440 --play
settings-light settings light 1100
narrow-dark home dark 700 --play
queue-dark album:al0 dark 1440 --play --panel queue
devices-light home light 1440 --play --panel devices
PAGES
