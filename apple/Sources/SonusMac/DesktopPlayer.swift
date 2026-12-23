#if os(macOS)
import SwiftUI
import SonusCore

enum DesktopRoute: Hashable {
    case home, search(String), songs, albums, artists, playlists, liked
    case album(AlbumGroup.ID), artist(String), playlist(String), settings

    var searchTerm: String? {
        if case let .search(term) = self { return term }
        return nil
    }
}

struct DesktopPlayer: View {
    let store: MusicStore
    @StateObject private var covers = CoverCache()
    @StateObject private var extras = LibraryExtras()
    @StateObject private var now = DesktopNowPlaying()
    // Subscribe only to shell inputs. Playback position changes twice a second and
    // must not invalidate the content tree, especially while showing search results.
    @ViewState private var songs: [Song] = []
    @ViewState private var catalog = DesktopShellCatalog.empty
    @ViewState private var history = DesktopShellHistory()
    @ViewState private var query = ""
    @FocusState private var searching: Bool
    @Environment(\.scenePhase) private var scenePhase
    @ViewState private var lastActive = Date()
    @AppStorage("desktop.libraryCollapsed") private var libraryCollapsed = false
    @AppStorage("desktop.inspectorOpen") private var inspectorOpen = true
    @ViewState private var narrowLibraryOpen = false
    @ViewState private var inspectorPopover = false
    @ViewState private var page: InspectorPage = .now

    var body: some View {
        GeometryReader { geometry in
            let narrow = geometry.size.width < 860
            let docked = geometry.size.width >= 1100
            let rail = narrow ? !narrowLibraryOpen : libraryCollapsed
            VStack(spacing: 0) {
                DesktopShellTopBar(store: store, route: history.route, query: searchBinding,
                                   searching: $searching, compact: narrow, width: geometry.size.width,
                                   panelOpen: docked ? inspectorOpen : inspectorPopover, presentingPanel: $inspectorPopover,
                                   navigate: navigate, focusSearch: focusSearch) {
                    if docked { inspectorOpen.toggle() } else { inspectorPopover.toggle() }
                } panel: {
                    PlaybackInspector(store: store, page: $page)
                        .frame(width: 340, height: min(560, max(260, geometry.size.height - 96)))
                }
                HStack(spacing: 8) {
                    DesktopShellLibrary(store: store, catalog: catalog, route: history.route, rail: rail,
                                        navigate: navigate) {
                        if narrow { narrowLibraryOpen.toggle() } else { libraryCollapsed.toggle() }
                    }
                    .frame(width: rail ? 80 : 300).shellPanel()
                    VStack(spacing: 0) {
                        if history.route == .settings {
                            DesktopSettings(store: store)
                        } else {
                            DesktopContent(store: store, index: catalog.index, route: history.route, navigate: navigate)
                        }
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading).shellPanel()
                    if docked && inspectorOpen {
                        PlaybackInspector(store: store, page: $page).frame(width: 340).shellPanel()
                    }
                }
                .padding(.horizontal, 8)
                .overlay(alignment: .bottom) { NoticesView(notices: store.notices) }
                RemotePlaybackBanner(store: store) { show(.devices, docked: docked) }
                TransportBar(store: store, showDevices: { show(.devices, docked: docked) },
                             showQueue: { show(.queue, docked: docked) }, showNow: { show(.now, docked: docked) })
            }
            .onChange(of: docked) { _, _ in inspectorPopover = false }
            .onChange(of: narrow) { _, _ in narrowLibraryOpen = false }
        }
        .frame(minWidth: 640)
        .background(Brand.window).foregroundStyle(Brand.text).tint(Brand.accentText)
        .environmentObject(covers).environmentObject(extras).environmentObject(now)
        .background { shortcuts }
        .onAppear { query = history.route.searchTerm ?? ""; now.watch(store) }
        .onChange(of: scenePhase) { old, new in
            if old == .active { lastActive = Date() }
            // Back in front after a minute (rule L1): what changed elsewhere, without reading the whole library for it.
            guard new == .active && Date().timeIntervalSince(lastActive) >= 60 else { return }
            Task { await store.refreshIfChanged(); await extras.refresh(store: store, quietly: true) }
        }
        .task { await extras.refresh(store: store) }
        .onReceive(store.$songs) { songs = $0 }
        .task(id: songs) { [songs] in
            let next = await DesktopShellWorker.shared.catalog(songs: songs)
            if !Task.isCancelled { catalog = next }
        }
        .task(id: query) { [query] in
            let term = query.trimmingCharacters(in: .whitespacesAndNewlines)
            guard history.route.searchTerm != nil, history.route.searchTerm != term else { return }
            do { try await Task.sleep(for: .milliseconds(200)) } catch { return }
            guard history.route.searchTerm != nil else { return }
            history.visit(.search(term))
        }
    }

    private var searchBinding: Binding<String> {
        Binding(get: { query }, set: { value in
            if history.route.searchTerm == nil { history.visit(.search("")) }
            query = value
        })
    }

    private func focusSearch() {
        if history.route.searchTerm == nil { history.visit(.search("")) }
        searching = true
    }

    private func navigate(_ destination: DesktopRoute) {
        history.visit(destination)
        syncNavigation()
    }

    private func syncNavigation() {
        searching = false
        query = history.route.searchTerm ?? ""
        narrowLibraryOpen = false
    }

    private func show(_ requested: InspectorPage, docked: Bool) {
        page = requested
        if docked { inspectorOpen = true } else { inspectorPopover = true }
    }

    private func refresh() {
        Task { await store.refreshLibrary(); await extras.refresh(store: store) }
    }
    private var shortcuts: some View {
        ZStack {
            Button("刷新音乐库", action: refresh).keyboardShortcut("r", modifiers: .command)
            Button("后退") { history.back(); syncNavigation() }
                .keyboardShortcut("[", modifiers: .command).disabled(!history.canGoBack)
            Button("前进") { history.forward(); syncNavigation() }
                .keyboardShortcut("]", modifiers: .command).disabled(!history.canGoForward)
            Button("搜索音乐库") { focusSearch() }.keyboardShortcut("k", modifiers: .command)
        }
        .buttonStyle(.plain).focusable(false).opacity(0).allowsHitTesting(false).accessibilityHidden(true)
    }
}

private extension View {
    func shellPanel() -> some View {
        frame(maxHeight: .infinity).background(Brand.panel)
            .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
    }
}

struct DesktopShellHistory {
    private var pages: [DesktopRoute] = [.home]
    private var position = 0
    var route: DesktopRoute { pages[position] }
    var canGoBack: Bool { position > 0 }
    var canGoForward: Bool { position + 1 < pages.count }

    init() {
        #if DEBUG
        let args = ProcessInfo.processInfo.arguments
        if let flag = args.firstIndex(of: "--sonus-page"), let page = args.dropFirst(flag + 1).first {
            if page == "albums" { visit(.albums) }
            if page == "settings" { visit(.settings) }
            if page.hasPrefix("search:") { visit(.search(String(page.dropFirst(7)))) }
            if page.hasPrefix("album:"), page.count > 6 { visit(.album(.server(String(page.dropFirst(6))))) }
        }
        #endif
    }

    mutating func visit(_ next: DesktopRoute) {
        guard next != route else { return }
        pages.removeSubrange((position + 1)..<pages.endIndex)
        if next.searchTerm != nil && route.searchTerm != nil {
            pages[position] = next
        } else {
            pages.append(next)
            position += 1
        }
    }

    mutating func back() { if canGoBack { position -= 1 } }
    mutating func forward() { if canGoForward { position += 1 } }
}
#endif
