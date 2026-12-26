#if os(macOS)
import SwiftUI
#endif
#if DEBUG && os(macOS)
import AppKit
import SonusCore

/// 导出本进程的原生视图，不截屏、不需要屏幕录制权限。工具栏和玻璃是系统在窗口上画的，视图里没有：能截屏的地方（CI）由脚本照窗口的编号拍
/// （`SONUS_CAPTURE_WINDOW`）。构建正式包时整个入口均不编译。
@MainActor enum VisualCheck {
    static let enabled = CommandLine.arguments.contains("--visual-check")
    static var port: UInt16 { UInt16(ProcessInfo.processInfo.environment["SONUS_DEMO_PORT"] ?? "") ?? 4533 }
    /// Asks the window for a page, by the name DesktopRoute(named:) knows.
    nonisolated static let visit = Notification.Name("SonusVisualCheckVisit")
    nonisolated static func argument(_ name: String) -> String? {
        let args = CommandLine.arguments
        return args.firstIndex(of: name).flatMap { args.dropFirst($0 + 1).first }
    }
    enum Failure: Error { case noWindow, invalidOutput, noBitmap, transferTimeout }
    private static func wait(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now.advanced(by: .seconds(12))
        while !condition() {
            guard ContinuousClock.now < deadline else { throw Failure.transferTimeout }
            try await Task.sleep(for: .milliseconds(50))
        }
    }
    fileprivate static func picture(of view: NSView) -> Data? {
        view.layoutSubtreeIfNeeded(); view.window?.displayIfNeeded()
        guard let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return nil }
        view.cacheDisplay(in: view.bounds, to: bitmap)
        return bitmap.representation(using: .png, properties: [:])
    }
    static func capture(store: MusicStore) async throws {
        let env = ProcessInfo.processInfo.environment
        guard let path = env["SONUS_CAPTURE_PNG"], path.hasSuffix(".png") else { throw Failure.invalidOutput }
        guard let window = SonusDelegate.player, let view = window.contentView else { throw Failure.noWindow }
        let w = min(2200, max(640, Int(env["SONUS_CAPTURE_WIDTH"] ?? "") ?? 1440))
        let h = min(1400, max(500, Int(env["SONUS_CAPTURE_HEIGHT"] ?? "") ?? 860))
        window.setContentSize(NSSize(width: w, height: h)); window.orderFront(nil)
        // 静音播放这张专辑的第二首（或 --song 说的那首），跳到 40 秒，再手动加入两首，让播放栏、歌词、列表标记和队列都有内容。
        if let id = argument("--play") {
            let album = store.songs.filter { $0.albumId == id }
            store.play(album, from: PlaybackContext(kind: "album", id: id, label: album.first?.album ?? ""), at: argument("--song").flatMap { Int($0) } ?? 1)
            try await wait { store.playing && store.position > 0.5 }
            store.seek(40); try await wait { store.position > 40 }
            store.enqueue(Array(store.songs.suffix(2))); try await wait { store.queueEntries.contains(where: \.manual) }
            // 放起来以后再打开一页：正在放的歌应该在中间（N5）。
            if let page = argument("--then") { NotificationCenter.default.post(name: visit, object: page) }
        }
        let handoff = CommandLine.arguments.contains("--check-web-handoff")
        if handoff { try await wait { store.connected && store.playing && store.activeDeviceName != nil } }
        // 留出网络封面载入和 SwiftUI 两轮布局的时间。
        try await Task.sleep(for: .seconds(2))
        // 设置是另一个窗口。
        let settings = argument("--sonus-page") == "settings" ? NSApp.windows.first { $0.isVisible && $0.canBecomeKey && $0 !== window && $0.contentView != nil } : nil
        if argument("--sonus-page") == "settings" && settings == nil { throw Failure.noWindow }
        if let number = env["SONUS_CAPTURE_WINDOW"] {
            NSApp.activate(ignoringOtherApps: true); (settings ?? window).makeKeyAndOrderFront(nil)
            try await Task.sleep(for: .seconds(1))
            try "\((settings ?? window).windowNumber)".write(toFile: number, atomically: true, encoding: .utf8)
            // 脚本拍好就拿走这个文件。
            for _ in 0..<100 where FileManager.default.fileExists(atPath: number) { try await Task.sleep(for: .milliseconds(100)) }
        }
        if !FileManager.default.fileExists(atPath: path) {
            guard let png = picture(of: settings?.contentView ?? view) else { throw Failure.noBitmap }
            try png.write(to: URL(fileURLWithPath: path), options: .withoutOverwriting)
        }
        if handoff {
            let track = store.current?.id
            store.seek(16); try await wait { store.position >= 15 && store.position < 22 }
            store.transfer(to: store.deviceID)
            try await wait { store.activeDeviceID == store.deviceID && store.playing && store.position > 17.5 && store.current?.id == track }
            // 留出一个窗口供 Web 端检查两个实际 HTMLAudioElement 均已暂停。
            try await Task.sleep(for: .seconds(2))
        }
    }
}

// MARK: Clicks and keys

/// What only a window shows (tools/check-window.sh): a click gives a row the focus and the keys then reach it, with the system's
/// keyboard navigation and without; a song is moved step after step; a closed window ends nothing and comes back. The events go
/// into this process only, so no permission is needed. Each result is written as it comes.
extension VisualCheck {
    fileprivate final class Place: NSView { var name = "", focused = false }
    fileprivate static let places = NSHashTable<Place>.weakObjects()
    /// The check cannot go on; why is written already.
    private struct Stopped: Error {}
    /// A row is not there, and what was to be done with it would only mislead.
    private struct Missing: Error {}
    private static func part(_ steps: () async throws -> Void) async throws {
        do { try await steps() } catch is Missing { write("        (what comes after it is left out)") }
    }
    private static var window: NSWindow? { SonusDelegate.player.flatMap { $0.isVisible ? $0 : nil } }

    private static func file(_ ending: String = "") -> URL? {
        ProcessInfo.processInfo.environment["SONUS_CHECK_RESULT"].map { URL(fileURLWithPath: $0 + ending) }
    }
    private static func mark(_ ending: String) { if let file = file(ending) { try? Data().write(to: file) } }
    private static func write(_ line: String) {
        guard let file = file() else { return }
        if !FileManager.default.fileExists(atPath: file.path) { mark("") }
        guard let out = try? FileHandle(forWritingTo: file) else { return }
        defer { try? out.close() }
        _ = try? out.seekToEnd(); try? out.write(contentsOf: Data((line + "\n").utf8))
    }

    @discardableResult private static func expect(_ what: String, _ condition: () async -> Bool) async -> Bool {
        let began = ContinuousClock.now, deadline = began.advanced(by: .seconds(8))
        while ContinuousClock.now < deadline {
            if await condition() {
                let waited = (ContinuousClock.now - began) / .seconds(1)
                write("ok      \(what)" + (waited < 0.05 ? "" : String(format: " (%.1f s)", waited))); return true
            }
            try? await Task.sleep(for: .milliseconds(100))
        }
        let there = places.allObjects.filter { $0.window != nil }
        write("FAILED  \(what)")
        mark(".picture"); try? await Task.sleep(for: .seconds(1)) // (the script takes one, where it may)
        write("        there: \(there.map(\.name).sorted().joined(separator: " ")); focus: \(there.filter(\.focused).map(\.name)), \(window?.firstResponder.map { "\(type(of: $0))" } ?? "none")")
        return false
    }
    /// The keys go to one window of the whole computer, and another program may take them at any time: taken back, or said in
    /// words of its own, for that is no fault of this app.
    private static func takeKeys() async throws {
        let deadline = ContinuousClock.now.advanced(by: .seconds(8))
        while window?.isKeyWindow != true {
            guard let window else { write("FAILED  there is no window to click in"); throw Stopped() }
            guard ContinuousClock.now < deadline else {
                write("BLOCKED another window has the keys: \(NSWorkspace.shared.frontmostApplication?.localizedName ?? "of no known program")"); throw Stopped()
            }
            NSApp.activate(ignoringOtherApps: true); window.makeKeyAndOrderFront(nil)
            try? await Task.sleep(for: .milliseconds(200))
        }
    }
    private static func shown(_ name: String) -> NSView? { places.allObjects.first { $0.name == name && $0.window != nil && $0.window === window } }
    private static func focus(_ name: String) -> Bool { places.allObjects.contains { $0.name == name && $0.focused && $0.window != nil } }
    private static func click(_ name: String, at part: CGFloat = 0.3) async throws {
        guard await expect("\(name) is there", { shown(name) != nil }) else { throw Missing() }
        try? await Task.sleep(for: .milliseconds(400)) // (the page has come in)
        try await takeKeys()
        guard let view = shown(name), let window = view.window else { return }
        let at = view.convert(NSPoint(x: view.bounds.width * part, y: view.bounds.midY), to: nil)
        for kind in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
            if let event = NSEvent.mouseEvent(with: kind, location: at, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
                                              context: nil, eventNumber: 0, clickCount: 1, pressure: kind == .leftMouseDown ? 1 : 0) { NSApp.postEvent(event, atStart: false) }
        }
        try? await Task.sleep(for: .milliseconds(400))
    }
    private static func press(_ code: UInt16, _ characters: String, _ held: NSEvent.ModifierFlags = []) async throws {
        try await takeKeys()
        for kind in [NSEvent.EventType.keyDown, .keyUp] {
            if let event = NSEvent.keyEvent(with: kind, location: .zero, modifierFlags: held, timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window?.windowNumber ?? 0,
                                            context: nil, characters: characters, charactersIgnoringModifiers: characters, isARepeat: false, keyCode: code) { NSApp.postEvent(event, atStart: false) }
        }
        try? await Task.sleep(for: .milliseconds(300))
    }
    private static let alt: NSEvent.ModifierFlags = [.option, .numericPad, .function]
    private static func down(_ held: NSEvent.ModifierFlags = [.numericPad, .function]) async throws { try await press(125, "\u{F701}", held) }
    private static func up(_ held: NSEvent.ModifierFlags = [.numericPad, .function]) async throws { try await press(126, "\u{F700}", held) }
    private static func enter() async throws { try await press(36, "\r") }
    private static func space() async throws { try await press(49, " ") }

    /// `--check window`: everything, whatever the keyboard navigation is. `--check keys`: what that changes, with it.
    static func behave(store: MusicStore) async {
        let withNavigation = argument("--check") == "keys"
        do {
            guard await expect("a window", { self.window != nil }) else { throw Stopped() }
            window?.setContentSize(NSSize(width: 1440, height: 900))
            // (The library is read; its page is drawn after that, and only then it hears anything.)
            guard await expect("its page", { shown("page") != nil }) else { throw Stopped() }
            try await takeKeys()
            // It is a setting of the whole computer, and an argument does not change it.
            write("        the system's keyboard navigation is \(NSApp.isFullKeyboardAccessEnabled ? "on" : "off")")
            if withNavigation {
                guard NSApp.isFullKeyboardAccessEnabled else { write("BLOCKED switch the keyboard navigation on for this (System Settings, Keyboard)"); throw Stopped() }
                try await navigation(store)
            } else {
                await sides(store); try await part { try await search(store) }; try await part { try await playlist(store) }; try await part { try await queue(store) }
                await closing(store); await dock(store); await settings(store)
            }
        } catch {}
        mark(".done")
    }

    /// With the navigation on, Space belongs to what has the focus.
    private static func navigation(_ store: MusicStore) async throws {
        let all = Array(store.songs.prefix(6))
        NotificationCenter.default.post(name: visit, object: "songs")
        store.play(all, from: .library, at: 0); await expect("a song plays", { store.playing && store.queueEntries.count == 5 })
        for row in ["track-1", "queue-0"] {
            try await part {
                try await click(row); await expect("the click gives it the focus", { focus(row) })
                try await press(48, "\t"); await expect("⇥ goes away from \(row)", { !focus(row) })
                write("        to \(places.allObjects.filter(\.focused).map(\.name)), \(window?.firstResponder.map { "\(type(of: $0))" } ?? "none")")
                try await press(48, "\u{19}", .shift)
                guard await expect("⇧⇥ comes back to \(row)", { focus(row) }) else { throw Missing() }
                guard await expect("the song still plays", { store.playing }) else { throw Missing() }
                try await space(); await expect("Space pauses there", { !store.playing })
                try await space(); await expect("and goes on", { store.playing })
                if row == "queue-0" { try await enter(); await expect("Return plays it", { store.current?.id == all[1].id && store.playing }) }
            }
        }
    }

    /// The menu bar has Sonus's own menus, and the page has the room the two sides leave it.
    private static func sides(_ store: MusicStore) async {
        let titles = NSApp.mainMenu?.items.map(\.title) ?? []
        await expect("the menus \(titles.joined(separator: " "))", { ["播放控制", "歌曲", "前往"].allSatisfy(titles.contains) })
        /// The library is beside the page, and the panel, and all of it fits into the window.
        func beside(_ library: Bool, _ panel: Bool) -> Bool {
            guard let view = shown("page"), let width = window?.contentView?.bounds.width else { return false }
            let page = view.convert(view.bounds, to: nil), left = page.minX, right = width - page.maxX
            return (library ? 240...410 : -2...2).contains(left) && (panel ? 280...470 : -2...2).contains(right) && page.width > 330
        }
        func size(_ width: CGFloat) { window?.setContentSize(NSSize(width: width, height: 900)) }
        await expect("the library and the panel stand beside the page", { beside(true, true) })
        size(1000); await expect("in 1000 the panel gives way", { beside(true, false) })
        size(700); await expect("in 700 the library too", { beside(false, false) })
        NotificationCenter.default.post(name: visit, object: "panel"); await expect("the panel can be opened there", { beside(false, true) })
        size(1440); await expect("and both come back", { beside(true, true) })
        size(700); await expect("from 1440 to 700 both give way", { beside(false, false) })
        size(1440); await expect("and are not forgotten", { beside(true, true) })
        // (As with the mouse: a little at a time.)
        for width in stride(from: 1420, through: 700, by: -20) { size(CGFloat(width)); try? await Task.sleep(for: .milliseconds(15)) }
        await expect("and drawn narrower slowly", { beside(false, false) })
        size(1440); await expect("and wide again", { beside(true, true) })
    }

    /// From the search field to a row: Return plays it, and Space pauses instead of typing.
    private static func search(_ store: MusicStore) async throws {
        try await press(40, "k", .command)
        guard await expect("⌘K opens the page of the search", { shown("search") != nil }) else {
            write("        the menu's own is \(NSApp.mainMenu?.item(withTitle: "前往")?.submenu?.item(withTitle: "搜索")?.isEnabled == true ? "there" : "grey"), main window \(NSApp.mainWindow?.title ?? "none")"); return
        }
        guard await expect("and goes into the field", { DesktopKeys.typing }) else { return }
        func field() -> NSTextView? { window?.firstResponder as? NSTextView }
        func put(_ text: String) { field()?.insertText(text, replacementRange: NSRange(location: NSNotFound, length: 0)) }
        put("月"); await expect("what is typed is there", { field()?.string == "月" })
        // The menu bar has ⌘← too.
        try await press(123, "\u{F702}", [.command, .numericPad, .function]); put("夜")
        await expect("⌘← goes to the beginning of what is typed", { field()?.string == "夜月" })
        try await press(124, "\u{F703}", [.command, .numericPad, .function])
        try await press(51, "\u{7F}"); await expect("and ⌘→ to its end", { field()?.string == "夜" })
        try await click("track-0")
        await expect("a click on a row takes the focus from the search field", { !DesktopKeys.typing })
        try await enter(); await expect("Return plays the row", { store.playing })
        try await space(); await expect("Space pauses", { !store.playing })
        try await press(40, "k", .command); guard await expect("back in the field", { DesktopKeys.typing }) else { return }
        try await click("track-0", at: 0.06) // (its cover)
        await expect("a click on the cover plays the row, which has the focus then", { store.playing && focus("track-0") && !DesktopKeys.typing })
        try await space(); await expect("and Space pauses", { !store.playing && field() == nil })
    }

    /// ⌥ with the arrow keys, more than once.
    private static func playlist(_ store: MusicStore) async throws {
        let extras = LibraryExtras(); await extras.refresh(store: store)
        guard let list = extras.playlists.first(where: { extras.canEdit($0) && $0.songCount > 4 }), let songs = try? await extras.playlistSongs(list.id, store: store) else {
            write("FAILED  a playlist of one's own"); return
        }
        let ids = songs.map(\.id)
        func order(_ places: [Int]) async -> Bool { (try? await extras.playlistSongs(list.id, store: store))?.prefix(places.count).map(\.id) == places.map { ids[$0] } }
        NotificationCenter.default.post(name: visit, object: "playlist:\(list.id)")
        try? await Task.sleep(for: .seconds(1))
        try await click("track-1"); try await enter()
        await expect("Return plays the playlist from there", { store.playing && store.current?.id == ids[1] && store.context?.id == list.id })
        try await down(alt); await expect("⌥↓ moves the song", { await order([0, 2, 1, 3]) })
        try? await Task.sleep(for: .milliseconds(300))
        try await down(alt); await expect("⌥↓ again moves it on", { await order([0, 2, 3, 1]) })
        try? await Task.sleep(for: .milliseconds(300))
        await expect("the focus went with it, out of sight or not", { focus("track-3") })
        try await up(alt); await expect("⌥↑ moves it back", { await order([0, 2, 1, 3]) })
        try? await Task.sleep(for: .milliseconds(300))
        try await down(); try await enter()
        await expect("↓ and Return play the next row", { store.playing && store.current?.id == ids[3] })
    }

    private static func queue(_ store: MusicStore) async throws {
        let all = Array(store.songs.prefix(6))
        store.play(all, from: .library, at: 0)
        func order(_ places: [Int]) -> Bool { store.queueEntries.map(\.trackID) == places.map { all[$0].id } }
        await expect("a queue", { order([1, 2, 3, 4, 5]) })
        try? await Task.sleep(for: .milliseconds(300))
        try await click("queue-0")
        await expect("the click gives it the focus", { focus("queue-0") })
        try await down(alt); await expect("⌥↓ moves a song of the queue", { order([2, 1, 3, 4, 5]) })
        await expect("and the focus with it", { focus("queue-1") })
        try await down(alt); await expect("⌥↓ again moves it on", { order([2, 3, 1, 4, 5]) })
        await expect("and the focus once more", { focus("queue-2") })
        try await enter(); await expect("Return plays it", { store.current?.id == all[1].id && store.playing })
    }

    /// The window is closed, and opened again from outside: the script opens the app once more when it sees the mark.
    private static func closing(_ store: MusicStore) async {
        window?.performClose(nil)
        await expect("the window closes", { self.window == nil })
        let at = store.position
        await expect("the music plays on", { store.playing && store.position > at + 1 })
        mark(".away")
        await expect("opening the app again brings the window back", { self.window != nil })
        await expect("with the page it showed", { shown("track-0") != nil && store.playing })
        // (The system makes it as wide as the screen at the most, and a runner's has no room for the panel at the side.)
        window?.setContentSize(NSSize(width: 1440, height: 900))
        await expect("and the queue", { shown("queue-0") != nil })
    }
    private static func dock(_ store: MusicStore) async {
        guard let window = self.window else { return }
        window.miniaturize(nil)
        guard await expect("the window goes into the Dock", { window.isMiniaturized }) else { return }
        try? await Task.sleep(for: .seconds(1))
        mark(".away")
        await expect("opening the app again brings it back from there", { !window.isMiniaturized && window.isVisible && store.playing })
    }
    /// They are a window of their own, and do not stand for the player.
    private static func settings(_ store: MusicStore) async {
        NotificationCenter.default.post(name: visit, object: "updates")
        guard await expect("the settings open where the updates are", { places.allObjects.contains { $0.name == "updates" && $0.window?.isVisible == true && !$0.visibleRect.isEmpty } }) else { return }
        window?.performClose(nil)
        await expect("the player closes, the settings stay", { self.window == nil && NSApp.windows.contains { $0.isVisible && $0.canBecomeKey } })
        mark(".away")
        await expect("opening the app again brings the player back, the settings or not", { self.window != nil })
    }
}

private struct ProbeView: NSViewRepresentable {
    let name: String
    let focused: Bool
    func makeNSView(context: Context) -> VisualCheck.Place { let view = VisualCheck.Place(); VisualCheck.places.add(view); return view }
    func updateNSView(_ view: VisualCheck.Place, context: Context) { view.name = name; view.focused = focused }
}
#endif

#if os(macOS)
extension View {
    /// Where this is in the window, for VisualCheck. Nothing in the app people get.
    @ViewBuilder func probe(_ name: @autoclosure () -> String, focused: Bool) -> some View {
        #if DEBUG
        if VisualCheck.argument("--check") != nil { background(ProbeView(name: name(), focused: focused)) } else { self }
        #else
        self
        #endif
    }
}
#endif
