#!/bin/sh
# 在真的窗口里试点按、键盘、关窗和最小化，用演示数据；事件只发给应用自己，不需要任何权限，不出声。
# 用法：sh apple/tools/check-window.sh 输出目录（先用 build-app.sh debug 构建）。
# 有一项不对就以 1 结束；试不成而不是应用的毛病（别的程序占着键盘、演示服务没起来）以 2 结束。
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
mkdir -p "$1"
out=$(CDPATH= cd -- "$1" && pwd)
port=${SONUS_DEMO_PORT:-4591}
. "$root/tools/demo.sh"
trap 'stop_demo; pkill -f -- "--visual-check --check" 2>/dev/null || true' EXIT
wrong=0 blocked=0

# 试一遍：做什么（也是结果文件的名字） 系统的「键盘导航」（0 关，2 开）
# 「键盘导航」是整台电脑的设置，只在 CI 用完就扔的机器上替它改；在自己的 Mac 上不动它：没有开着，第二遍就试不成。
try() {
    result="$out/$1.txt"
    rm -f "$result" "$result.away" "$result.done" "$result.err"
    echo "== $1"
    start_demo "$port" || { blocked=1; return 0; }
    [ -z "${CI:-}" ] || defaults write -g AppleKeyboardUIMode -int "$2"
    # shellcheck disable=SC2086
    open -n "$app" --env "SONUS_DEMO_PORT=$port" --env "SONUS_CHECK_RESULT=$result" --stderr "$result.err" \
        --args -NSTreatUnknownArgumentsAsOpen NO $settings --visual-check --check "$1" --panel queue
    left=400
    while [ "$left" -gt 0 ] && [ ! -e "$result.done" ]; do
        # 窗口关上了，或者在程序坞里：像点程序坞的图标那样再打开一次。
        if [ -e "$result.away" ]; then rm -f "$result.away"; sleep 1; open "$app"; fi
        # 有一项不对：在 CI 里留下当时的屏幕。
        if [ -e "$result.picture" ]; then rm -f "$result.picture"; [ -z "${CI:-}" ] || screencapture -x "$out/$1-$left.png" || true; fi
        # 已经开始写结果，应用却不在了。
        if [ -s "$result" ] && ! pgrep -f -- "--visual-check --check $1" > /dev/null; then sleep 1; break; fi
        sleep 0.5; left=$((left - 1))
    done
    [ ! -s "$result" ] || cat "$result"
    if [ ! -e "$result.done" ]; then
        wrong=1
        echo '没有做完：应用没有打开、停住了，或者中途退出了。上面是到那时为止的结果。'
        cat "$result.err" 2>/dev/null || true
        [ -z "${CI:-}" ] || screencapture -x "$out/$1-screen.png" || true
    elif grep -q '^FAILED' "$result"; then wrong=1
    elif grep -q '^BLOCKED' "$result"; then blocked=1
    fi
    pkill -f -- "--visual-check --check" 2>/dev/null || true
    stop_demo
    rm -f "$result.away" "$result.done" "$result.picture"
    [ -s "$result.err" ] || rm -f "$result.err"
    port=$((port + 1))
}
try window 0
try keys 2

if [ "$wrong" = 1 ]; then echo '有不对的地方，见上面的 FAILED。'; exit 1; fi
if [ "$blocked" = 1 ]; then echo '没有试成，但不是应用的毛病，原因见上。请再跑一次。'; exit 2; fi
