#!/bin/sh
# 在真的窗口里试点按、键盘和关窗，用演示数据；事件只发给应用自己，不需要任何权限，不出声。
# 用法：sh apple/tools/check-window.sh 输出目录（先用 build-app.sh debug 构建）。有一项不对就以 1 结束。
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
mkdir -p "$1"
result=$(CDPATH= cd -- "$1" && pwd)/window.txt
port=${SONUS_DEMO_PORT:-4591}
app="$root/.build/debug-app/Sonus.app"
rm -f "$result" "$result.closed"
SONUS_DEMO_CONNECT=2 node "$root/../tools/demo-server/demo-server.mjs" "$port" > /dev/null < /dev/null &
server=$!
trap 'kill "$server" 2>/dev/null || true; pkill -f -- "--visual-check --check" 2>/dev/null || true; rm -f "$result.closed"' EXIT
sleep 1
open -n "$app" --env "SONUS_DEMO_PORT=$port" --env "SONUS_CHECK_RESULT=$result" --stderr "$result.err" \
    --args -NSTreatUnknownArgumentsAsOpen NO --visual-check --check window --panel queue
left=300
while [ "$left" -gt 0 ] && [ ! -s "$result" ]; do
    # 窗口已经关上：像点程序坞的图标那样再打开一次。
    if [ -e "$result.closed" ]; then rm -f "$result.closed"; sleep 1; open "$app"; fi
    sleep 0.5; left=$((left - 1))
done
if [ ! -s "$result" ]; then
    echo '没有结果：应用没有打开、停住了，或者跟着窗口一起退出了。'
    cat "$result.err" 2>/dev/null || true
    [ -z "${CI:-}" ] || screencapture -x "$1/window-screen.png" || true
    exit 1
fi
[ -s "$result.err" ] || rm -f "$result.err"
cat "$result"
! grep -q '^FAILED' "$result"
