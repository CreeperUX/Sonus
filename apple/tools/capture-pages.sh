#!/bin/sh
# 用演示数据把 Mac 应用的几个页面各存一张图，给没有 Mac 的人看。不出声，不读写钥匙串，不联网。
# CI 里拍的是整个窗口，工具栏和玻璃都在；自己的 Mac 上默认只存窗口里的内容，这两样看不全，要拍全就加 SONUS_WINDOWS=1
# （系统会要「屏幕录制」的权限）。
# 用法：sh apple/tools/capture-pages.sh 新输出目录（先用 build-app.sh debug 构建；--visual-check 只在 debug 版里有）
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
mkdir -p "$1"
out=$(CDPATH= cd -- "$1" && pwd)
port=${SONUS_DEMO_PORT:-4561}
. "$root/tools/demo.sh"
trap stop_demo EXIT
# 名字 页面 主题 宽 其他参数
while read -r name page theme width more; do
    [ -n "$name" ] || continue
    # 每张图一个新的服务：上一张放的歌和加的队列不会留下来。
    port=$((port + 1))
    start_demo "$port" || { stop_demo; continue; }
    # 用 open 启动，和平常一样。没有 NSTreatUnknownArgumentsAsOpen，AppKit 会把页面的名字当成要打开的文件，就不开窗口了。
    # 每张最多等 30 秒。
    window=
    if [ -n "${CI:-}${SONUS_WINDOWS:-}" ]; then window="$out/$name.window"; fi
    # shellcheck disable=SC2086
    open -n "$app" ${window:+--env "SONUS_CAPTURE_WINDOW=$window"} --env "SONUS_DEMO_PORT=$port" --env "SONUS_CAPTURE_WIDTH=$width" --env SONUS_CAPTURE_HEIGHT=900 \
        --env "SONUS_CAPTURE_PNG=$out/$name.png" --stderr "$out/$name.txt" \
        --args -NSTreatUnknownArgumentsAsOpen NO $settings --visual-check --sonus-page "$page" -SonusTheme "$theme" $more < /dev/null || true
    left=60
    while [ "$left" -gt 0 ] && [ ! -s "$out/$name.png" ]; do
        if [ -n "$window" ] && [ -s "$window" ]; then
            screencapture -x -o -l "$(cat "$window")" "$out/$name.png" || printf '拍不了窗口：%s\n' "$name"
            rm -f "$window"
        fi
        sleep 0.5; left=$((left - 1))
    done
    if [ -s "$out/$name.png" ]; then rm -f "$out/$name.txt"
    else
        printf '没有拍到 %s\n' "$name"
        # 在 CI 里留下整个屏幕，好知道它停在哪里。
        [ -z "${CI:-}" ] || screencapture -x "$out/$name-screen.png" || true
    fi
    pkill -f -- "--visual-check --sonus-page" 2>/dev/null || true
    stop_demo
done <<'PAGES'
home-dark home dark 1440 --play al0
home-light home light 1440 --play al0
album-dark album:al0 dark 1440 --play al0
album-playing-dark home dark 1440 --play al4 --song 9 --then album:al4
artist-light artist:ar0 light 1440
playlist-dark playlist:pl1 dark 1000
search-dark search:月 dark 1440
lyrics-dark lyrics dark 1440 --play al3
settings-light settings light 1100
settings-dark settings dark 1100
narrow-dark home dark 700 --play al0
narrow-panel-light home light 700 --play al0 --then panel
medium-light album:al0 light 1000 --play al0
library-dark albums dark 1000 --play al0
queue-dark album:al0 dark 1440 --play al0 --panel queue
devices-light home light 1440 --play al0 --panel devices
PAGES
