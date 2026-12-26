#if os(macOS)
import Combine
import SwiftUI
import SonusCore

/// What the menus say. The store changes twice a second with the position, and a menu that is open must not be made anew each
/// time.
@MainActor final class MenuState: ObservableObject {
    struct Shown: Equatable {
        var signedIn = false, playing = false, waiting = false, canPlay = false, canGoOn = false
        var song: Song?
        var order = PlaybackOrder.default
        var stopAfterCurrent = false, muted = false
    }
    @Published private(set) var shown = Shown()
    /// The window's own, while it is in front and asks nothing. (Not SwiftUI's focused object: with that nobody here would know
    /// when the menus have to look again.)
    struct Pages { let shell: DesktopShell, actions: DesktopActions, extras: LibraryExtras }
    private(set) var pages: Pages?
    /// The same, in front or not.
    private var opened: Pages?
    /// The last ones: what a menu shows in grey while there are none in front.
    private(set) var drawn: Pages?
    private var changes: AnyCancellable?, windows: AnyCancellable?, page: AnyCancellable?, menus: AnyCancellable?

    init(_ store: MusicStore) {
        changes = store.objectWillChange.receive(on: DispatchQueue.main).sink { [weak self, weak store] in
            if let self, let store { self.read(store) }
        }
        read(store)
        windows = Publishers.MergeMany([NSWindow.didBecomeMainNotification, NSWindow.didResignMainNotification,
                                        NSWindow.willBeginSheetNotification, NSWindow.didEndSheetNotification].map { NotificationCenter.default.publisher(for: $0) })
            .receive(on: DispatchQueue.main).sink { [weak self] _ in self?.look() }
        menus = objectWillChange.debounce(for: .milliseconds(50), scheduler: DispatchQueue.main).sink { [weak self] _ in self?.refresh() }
    }
    /// SwiftUI reads a menu anew when it is opened, and not for its keys: what was grey at the start stayed so, and ⌘→ did nothing
    /// in the settings' window.
    private func refresh() {
        // (In this mode: not while a menu is open or something is dragged, but after that.)
        RunLoop.main.perform(inModes: [.default]) {
            MainActor.assumeIsolated {
                for menu in NSApp.mainMenu?.items.compactMap(\.submenu) ?? [] { menu.delegate?.menuNeedsUpdate?(menu) }
            }
        }
    }
    func open(_ pages: Pages) { opened = pages; drawn = pages; look() }
    func close(_ shell: DesktopShell) {
        if opened?.shell === shell { opened = nil; look() }
    }
    private func look() {
        let front = NSApp.mainWindow.map { SonusDelegate.isPlayer($0) && $0.attachedSheet == nil } == true ? opened : nil
        guard front?.shell !== pages?.shell else { return }
        pages = front
        page = front.map { Publishers.Merge3($0.shell.objectWillChange, $0.actions.objectWillChange, $0.extras.objectWillChange) }?
            .receive(on: DispatchQueue.main).sink { [weak self] in self?.objectWillChange.send() }
        objectWillChange.send()
    }
    private func read(_ store: MusicStore) {
        let next = Shown(signedIn: store.signedIn, playing: store.playing, waiting: store.trouble != nil,
                         canPlay: store.current != nil || !store.queueEntries.isEmpty || !store.songs.isEmpty,
                         canGoOn: store.current != nil || !store.queueEntries.isEmpty,
                         song: store.current, order: store.playbackOrder, stopAfterCurrent: store.stopAfterCurrent, muted: store.outputDevice.muted)
        if !next.signedIn { drawn = nil }
        if next != shown { shown = next }
    }
}

/// The menu bar. What plays can be ruled without a window; what opens a page needs the one with the pages in front.
/// (The keys of 播放控制 and of 喜欢, and those of the pages, are heard by DesktopKeys first: here they are for the eye, and those
/// of 播放控制 for the settings' window.)
struct SonusCommands: Commands {
    let store: MusicStore
    @ObservedObject var state: MenuState
    private var shell: DesktopShell? { state.pages?.shell }
    private var actions: DesktopActions? { state.pages?.actions }
    private var extras: LibraryExtras? { state.pages?.extras }

    var body: some Commands {
        CommandGroup(after: .appInfo) { CheckForUpdates() }
        CommandGroup(replacing: .newItem) {
            Button("新建歌单") { actions?.createPlaylist() }.keyboardShortcut("n").disabled(actions == nil)
            if let page = state.drawn?.actions.rulesPage(nil) { Link("在网页中新建智能歌单", destination: page).disabled(actions == nil) }
        }
        CommandGroup(after: .textEditing) {
            Button("查找") { shell?.focusSearch() }.keyboardShortcut("f").disabled(shell == nil)
        }
        SidebarCommands()
        CommandGroup(after: .sidebar) { view }
        CommandMenu("播放控制") { playback }
        CommandMenu("歌曲") { song }
        CommandMenu("前往") { places }
    }

    @ViewBuilder private var view: some View {
        Group {
            Button(shell?.sides.panel == true ? "隐藏右侧面板" : "显示右侧面板") { if let shell { shell.showPanel(!shell.sides.panel) } }
                .keyboardShortcut("i", modifiers: [.command, .control])
            ForEach(InspectorPage.allCases, id: \.self) { page in Button(page.rawValue) { shell?.show(page) } }
            Button(shell?.route == .lyrics ? "关闭歌词" : "歌词") { shell?.toggleLyrics() }
            Divider()
            Button("重新读取音乐库") {
                guard let extras else { return }
                Task { await store.refreshLibrary(); await extras.refresh(store: store) }
            }.keyboardShortcut("r")
            Divider()
        }.disabled(shell == nil)
    }

    @ViewBuilder private var playback: some View {
        let shown = state.shown
        Group {
            Button(shown.waiting ? "重试" : shown.playing ? "暂停" : "播放") { store.toggle() }.disabled(!shown.canPlay)
            Button("上一首") { store.previous() }.keyboardShortcut(.leftArrow).disabled(shown.song == nil)
            Button("下一首") { store.next() }.keyboardShortcut(.rightArrow).disabled(!shown.canGoOn)
            Divider()
            Picker("播放顺序", selection: Binding(get: { shown.order }, set: { store.setPlaybackOrder($0) })) {
                ForEach(PlaybackOrder.allCases, id: \.self) { Text(verbatim: $0.name).tag($0) }
            }
            Toggle("播完当前歌曲后停止", isOn: Binding(get: { shown.stopAfterCurrent }, set: { store.setStopAfterCurrent($0) }))
            Divider()
            Button("增大音量") { store.changeVolume(by: 1) }.keyboardShortcut(.upArrow)
            Button("减小音量") { store.changeVolume(by: -1) }.keyboardShortcut(.downArrow)
            Toggle("静音", isOn: Binding(get: { shown.muted }, set: { store.setDeviceVolume(store.outputDevice.id, muted: $0) }))
        }.disabled(!shown.signedIn)
    }

    /// The menu the song has everywhere (rule M1).
    @ViewBuilder private var song: some View {
        if let song = state.shown.song {
            if let pages = state.drawn {
                DesktopSongMenu(song: song, likeKey: KeyboardShortcut("b", modifiers: [.option, .shift]))
                    .environmentObject(pages.actions).environmentObject(pages.extras).disabled(shell == nil)
            } else { Button(song.title) {}.disabled(true) }
        } else { Button("还没有播放任何歌曲") {}.disabled(true) }
    }

    @ViewBuilder private var places: some View {
        Group {
            Button("后退") { shell?.back() }.keyboardShortcut("[").disabled(shell?.history.canGoBack != true)
            Button("前进") { shell?.forward() }.keyboardShortcut("]").disabled(shell?.history.canGoForward != true)
            Divider()
            Button("首页") { shell?.navigate(.home) }.keyboardShortcut("1")
            Button("搜索") { shell?.focusSearch() }.keyboardShortcut("k")
            Divider()
            Button("我喜欢的音乐") { shell?.navigate(.liked) }
            Button("全部歌曲") { shell?.navigate(.songs) }
            Button("全部专辑") { shell?.navigate(.albums) }
            Button("全部艺人") { shell?.navigate(.artists) }
            Button("全部歌单") { shell?.navigate(.playlists) }
        }.disabled(shell == nil)
    }
}

/// Says what it found where the updates are, in the settings.
private struct CheckForUpdates: View {
    @Environment(\.openSettings) private var openSettings
    var body: some View {
        Button("检查更新…") { MacUpdater.shared.wanted = true; openSettings(); Task { await MacUpdater.shared.checkManually() } }
    }
}
#endif
