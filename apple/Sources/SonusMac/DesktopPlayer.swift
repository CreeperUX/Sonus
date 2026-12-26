#if os(macOS)
import SwiftUI
import SonusCore

enum DesktopRoute: Hashable {
    case home, search(String), songs, albums, artists, playlists, liked
    case album(AlbumGroup.ID), artist(String), playlist(String), genre(String), lyrics

    var searchTerm: String? {
        if case let .search(term) = self { return term }
        return nil
    }
}

#if DEBUG
extension DesktopRoute {
    /// For the pictures of tools/capture-pages.sh: `albums`, `album:<id>`, `search:<words>`…
    init?(named name: String) {
        let parts = name.split(separator: ":", maxSplits: 1).map(String.init)
        switch (parts.first ?? "", parts.count > 1 ? parts[1] : nil) {
        case ("albums", nil): self = .albums
        case ("songs", nil): self = .songs
        case ("liked", nil): self = .liked
        case ("lyrics", nil): self = .lyrics
        case ("search", let words?): self = .search(words)
        case ("album", let id?): self = .album(.server(id))
        case ("artist", let id?): self = .artist(id)
        case ("playlist", let id?): self = .playlist(id)
        case ("genre", let id?): self = .genre(id)
        default: return nil
        }
    }
}
#endif

/// The window: the library at the side, the page with the playback bar over it, and the panel. The frame is the system's own
/// (section 11), Liquid Glass where there is such a thing; what is in it is Sonus's.
struct DesktopPlayer: View {
    let store: MusicStore
    let menus: MenuState
    @StateObject private var shell = DesktopShell()
    @StateObject private var covers = CoverCache()
    @StateObject private var extras = LibraryExtras()
    @StateObject private var now = DesktopNowPlaying()
    @StateObject private var actions = DesktopActions()
    @StateObject private var keys = DesktopKeys()
    @ObservedObject private var updater = MacUpdater.shared
    // Subscribe only to shell inputs. What plays, the queue and the devices must not
    // invalidate the content tree, especially while showing search results.
    @ViewState private var songs: [Song] = []
    @ViewState private var catalog = DesktopShellCatalog.empty
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.openSettings) private var openSettings
    /// Nil until the window is there. (A `Date()` here is another one each time the view around makes this one anew: SwiftUI takes
    /// that for a change, and lays the whole window out again.)
    @ViewState private var lastActive: Date?

    var body: some View {
        NavigationSplitView(columnVisibility: Binding(get: { shell.sides.library ? .all : .detailOnly }, set: { shell.said(library: $0 != .detailOnly) })) {
            DesktopShellLibrary(store: store, catalog: catalog, route: shell.route)
                .navigationSplitViewColumnWidth(min: 250, ideal: 300, max: 400)
        } detail: {
            page
                .frame(minWidth: 340)
                .navigationTitle(SonusDelegate.title)
                .toolbar { toolbar }.modifier(TitleGivesWay(narrow: shell.sides.room == .narrow))
                .searchable(text: Binding(get: { shell.query }, set: { shell.type($0) }),
                            isPresented: Binding(get: { shell.searching }, set: { shell.searching = $0; if $0 { shell.openSearch() } }),
                            placement: .toolbar, prompt: "想听什么？")
                .inspector(isPresented: Binding(get: { shell.sides.panel }, set: { shell.said(panel: $0) })) {
                    PlaybackInspector(store: store, page: $shell.panel, index: catalog.index)
                        .inspectorColumnWidth(min: 290, ideal: 340, max: 460)
                }
        }
        // (The window's width, not the content's own, which can stand over its edges while a side still has to give way.)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { _ in shell.measure() }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didResizeNotification)) { note in
            if let window = note.object as? NSWindow, SonusDelegate.isPlayer(window) { shell.measure() }
        }
        .tint(Brand.accentText).modifier(EveryControl())
        .modifier(DesktopDialogs(actions: actions, route: shell.route))
        .environmentObject(covers).environmentObject(extras).environmentObject(now).environmentObject(actions)
        .onAppear {
            lastActive = lastActive ?? Date()
            now.watch(store)
            actions.attach(store, extras) { [shell] in shell.navigate($0) }
            keys.start(store, actions, shell, extras)
            menus.open(MenuState.Pages(shell: shell, actions: actions, extras: extras))
        }
        .onDisappear { keys.stop(); menus.close(shell) }
        .onChange(of: scenePhase) { old, new in
            if old == .active { lastActive = Date() }
            // Back in front after a minute (rule L1): what changed elsewhere, without reading the whole library for it.
            guard new == .active, let lastActive, Date().timeIntervalSince(lastActive) >= 60 else { return }
            Task { await store.refreshIfChanged(); await extras.refresh(store: store, quietly: true) }
        }
        .task { await extras.refresh(store: store) }
        .onReceive(store.$songs) { songs = $0 }
        #if DEBUG
        .onReceive(NotificationCenter.default.publisher(for: VisualCheck.visit)) { note in
            switch note.object as? String {
            case "panel": shell.showPanel(true)
            case "updates": updater.wanted = true; openSettings()
            case let page?: if let route = DesktopRoute(named: page) { shell.navigate(route) }
            case nil: break
            }
        }
        .task { if VisualCheck.argument("--sonus-page") == "settings" { openSettings() } }
        #endif
        .task(id: songs) { [songs] in
            let next = await DesktopShellWorker.shared.catalog(songs: songs)
            if !Task.isCancelled { catalog = next }
        }
        .task(id: shell.query) { [query = shell.query] in
            do { try await Task.sleep(for: .milliseconds(250)) } catch { return }
            shell.settle(query.trimmingCharacters(in: .whitespacesAndNewlines))
        }
    }

    private var page: some View {
        Group {
            if shell.route == .lyrics { LyricsPage(store: store) }
            else { DesktopContent(store: store, index: catalog.index, route: shell.route) { shell.navigate($0) } }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .modifier(SoftEdge())
        .overlay(alignment: .bottom) { NoticesView(notices: store.notices) }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            TransportBar(store: store, lyricsShown: shell.route == .lyrics, toggleLyrics: { shell.toggleLyrics() }) { shell.show($0) }
        }
        .foregroundStyle(Brand.text).background(Brand.panel)
        .probe("page", focused: false).probe(shell.route.searchTerm == nil ? "no search" : "search", focused: false)
    }

    @ToolbarContentBuilder private var toolbar: some ToolbarContent {
        ToolbarItemGroup(placement: .navigation) {
            Button { shell.back() } label: { Label("后退", systemImage: "chevron.backward") }.help("后退（⌘[）").disabled(!shell.history.canGoBack)
            Button { shell.forward() } label: { Label("前进", systemImage: "chevron.forward") }.help("前进（⌘]）").disabled(!shell.history.canGoForward)
        }
        if #available(macOS 26, *) { ToolbarSpacer(.fixed, placement: .navigation) }
        ToolbarItemGroup(placement: .navigation) {
            Button { shell.navigate(.home) } label: { Label("首页", systemImage: shell.route == .home ? "house.fill" : "house") }.help("首页（⌘1）")
            Button { shell.navigate(.search("")) } label: { Label("浏览全部", systemImage: "square.grid.2x2") }.help("浏览全部")
        }
        if updater.release != nil {
            ToolbarItem(placement: .primaryAction) {
                Button { updater.wanted = true; openSettings() } label: { Label("新版本", systemImage: "arrow.down.circle.fill") }
                    .tint(Brand.accentText).accessibilityLabel("查看新版本").help("查看版本说明")
            }
        }
        if #available(macOS 26, *) {
            ToolbarItem(placement: .primaryAction) { DesktopShellConnection(store: store) }.sharedBackgroundVisibility(.hidden)
        } else { ToolbarItem(placement: .primaryAction) { DesktopShellConnection(store: store) } }
        ToolbarItem(placement: .primaryAction) {
            Button { shell.showPanel(!shell.sides.panel) } label: { Label("右侧面板", systemImage: "sidebar.trailing") }
                .accessibilityLabel("显示或隐藏正在播放").accessibilityValue(shell.sides.panel ? "开" : "关").help("显示或隐藏正在播放")
        }
    }
}

/// What is scrolled fades away under the toolbar.
private struct SoftEdge: ViewModifier {
    func body(content: Content) -> some View {
        if #available(macOS 26, *) { content.scrollEdgeEffectStyle(.soft, for: .top) } else { content }
    }
}

/// Without the word Sonus a narrow toolbar has room for its buttons.
private struct TitleGivesWay: ViewModifier {
    let narrow: Bool
    func body(content: Content) -> some View {
        if #available(macOS 15, *) { content.toolbar(removing: narrow ? .title : nil) } else { content }
    }
}

/// Whether the server is there. Lost, it says so and is a button that tries again now (rule W2).
private struct DesktopShellConnection: View {
    @ObservedObject var store: MusicStore
    var body: some View {
        let lost = store.supportsConnect && !store.connected, status = lost ? "未连接到服务器" : "已连接"
        if lost {
            Button { store.reconnect() } label: {
                HStack(spacing: 6) { Circle().fill(Brand.bad).frame(width: 8, height: 8); Text(verbatim: status) }.padding(.horizontal, 6)
            }.buttonStyle(.bordered).accessibilityLabel(status).help("未连接到服务器。点一下重新连接")
        } else {
            Circle().fill(Brand.good).frame(width: 8, height: 8).padding(.horizontal, 8)
                .accessibilityElement().accessibilityLabel(status).help(status)
        }
    }
}
#endif
