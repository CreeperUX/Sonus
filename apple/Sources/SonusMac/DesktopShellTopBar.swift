#if os(macOS)
import SwiftUI
import SonusCore

struct DesktopShellTopBar<Panel: View>: View {
    let store: MusicStore
    let route: DesktopRoute
    @Binding var query: String
    let searching: FocusState<Bool>.Binding
    let compact: Bool
    let width: CGFloat
    let panelOpen: Bool
    @Binding var presentingPanel: Bool
    let navigate: (DesktopRoute) -> Void
    let focusSearch: () -> Void
    let togglePanel: () -> Void
    @ViewBuilder let panel: () -> Panel

    var body: some View {
        let wing = compact ? CGFloat(124) : min(255, max(180, width * 0.21))
        HStack(spacing: 8) {
            Button { navigate(.home) } label: {
                HStack(spacing: 9) {
                    SonusMark().frame(width: 28, height: 28)
                    Text(verbatim: "Sonus").font(.system(size: 23, weight: .bold, design: .rounded))
                }
            }
            .accessibilityLabel("Sonus 首页").frame(width: wing, alignment: .leading)
            HStack(spacing: 8) {
                Button { navigate(.home) } label: {
                    Image(systemName: route == .home ? "house.fill" : "house")
                        .font(.system(size: 18, weight: .medium)).frame(width: 44, height: 44)
                        .foregroundStyle(route == .home ? Brand.text : Brand.muted)
                        .background(Brand.raised, in: Circle())
                }
                .help("首页").accessibilityLabel("首页").keyboardShortcut("1", modifiers: .command)
                HStack(spacing: 9) {
                    Button(action: focusSearch) { Image(systemName: "magnifyingglass").font(.system(size: 17)) }
                        .accessibilityLabel("全局搜索").help("搜索（⌘F）").keyboardShortcut("f", modifiers: .command)
                    TextField("搜索歌曲、艺人或专辑", text: $query)
                        .textFieldStyle(.plain).focused(searching).font(.system(size: 14))
                        .accessibilityLabel("搜索歌曲、艺人或专辑")
                        .simultaneousGesture(TapGesture().onEnded { focusSearch() })
                    if !query.isEmpty {
                        Button { query = ""; focusSearch() } label: { Image(systemName: "xmark.circle.fill") }
                            .accessibilityLabel("清除搜索").help("清除搜索")
                    }
                }
                .padding(.horizontal, 14).frame(height: 44).background(Brand.raised, in: Capsule())
                .overlay { Capsule().strokeBorder(searching.wrappedValue ? Brand.accentText : .clear, lineWidth: 2).allowsHitTesting(false) }
            }
            .frame(maxWidth: 540).frame(maxWidth: .infinity)
            HStack(spacing: 4) {
                UpdateIndicator(compact: compact) { navigate(.settings) }
                DesktopShellConnection(store: store, compact: compact)
                Button { navigate(.settings) } label: {
                    icon("gearshape", selected: route == .settings)
                }.help("设置").accessibilityLabel("设置").keyboardShortcut(",", modifiers: .command)
                Button(action: togglePanel) { icon("sidebar.right", selected: panelOpen) }
                    .accessibilityLabel(panelOpen ? "关闭播放面板" : "打开播放面板")
                    .help(panelOpen ? "关闭播放面板" : "打开播放面板")
                    .popover(isPresented: $presentingPanel, arrowEdge: .bottom, content: panel)
            }
            .frame(width: wing, alignment: .trailing)
        }
        .buttonStyle(.plain).padding(.horizontal, compact ? 12 : 20).frame(height: 64)
    }

    private func icon(_ symbol: String, selected: Bool) -> some View {
        Image(systemName: symbol).font(.system(size: 16, weight: .medium))
            .foregroundStyle(selected ? Brand.accentText : Brand.muted)
            .frame(width: 34, height: 34).background(selected ? Brand.raised : .clear, in: Circle())
            .contentShape(Circle())
    }
}

private struct UpdateIndicator: View {
    @ObservedObject private var updater = MacUpdater.shared
    let compact: Bool
    let open: () -> Void
    var body: some View {
        if updater.release != nil {
            Button(action: open) {
                if compact { Image(systemName: "arrow.down.circle.fill") } else { Text("新版本").font(.caption.bold()) }
            }.foregroundStyle(Brand.accentText).accessibilityLabel("查看新版本").help("查看版本说明")
        }
    }
}

private struct DesktopShellConnection: View {
    @ObservedObject var store: MusicStore
    let compact: Bool

    var body: some View {
        let online = store.supportsConnect ? store.connected : store.signedIn
        let status = store.supportsConnect ? (online ? "Connect 已连接" : "Connect 未连接") : (online ? "已登录" : "未登录")
        HStack(spacing: 6) {
            Circle().fill(online ? Brand.accentText : Brand.muted).frame(width: 8, height: 8)
            if !compact { Text(verbatim: status).font(.caption).lineLimit(1) }
        }
        .foregroundStyle(Brand.muted).padding(.trailing, 6)
        .accessibilityElement(children: .ignore).accessibilityLabel(status).help(status)
    }
}
#endif
