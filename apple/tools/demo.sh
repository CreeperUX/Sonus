# 给 capture-pages.sh 和 check-window.sh 用（要先有 root）：. "$root/tools/demo.sh"
app="$root/.build/debug-app/Sonus.app"
server=

# 这台电脑上的人自己的设置不能算进来（装好的 Sonus 用的是同一份），所以每次都明说：右侧面板开着，音乐库展开，不筛选。
settings='-desktop.inspectorOpen <true/> -desktop.libraryCollapsed <false/> -desktop.libraryKind <string></string> -desktop.librarySort 最近播放'
# CI 的机器用完就扔：在那里先把设置改成相反的，好知道上面这行管用。
if [ -n "${CI:-}" ]; then
    defaults write com.creeperux.sonus.mac desktop.inspectorOpen -bool false
    defaults write com.creeperux.sonus.mac desktop.libraryCollapsed -bool true
    defaults write com.creeperux.sonus.mac desktop.libraryKind 艺人
    swift "$root/tools/screen.swift" || true
fi

# 起一个演示服务（端口），等它答应了再回来；编号在 $server 里。
start_demo() {
    SONUS_DEMO_CONNECT=2 node "$root/../tools/demo-server/demo-server.mjs" "$1" > /dev/null < /dev/null &
    server=$!
    tries=75
    until curl -s -o /dev/null --max-time 2 "http://127.0.0.1:$1/" < /dev/null; do
        tries=$((tries - 1))
        if [ "$tries" -le 0 ] || ! kill -0 "$server" 2>/dev/null; then echo "演示服务没有起来（端口 $1）。"; return 1; fi
        sleep 0.2
    done
    # 答应的可能是别的程序：这时我们的服务占不到端口，已经退出了。
    sleep 0.3
    kill -0 "$server" 2>/dev/null || { echo "端口 $1 上是别的程序，换一个：SONUS_DEMO_PORT=…"; server=; return 1; }
}
stop_demo() { [ -z "$server" ] || kill "$server" 2>/dev/null || true; server=; }
