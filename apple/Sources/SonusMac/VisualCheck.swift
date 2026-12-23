#if os(macOS)
import SwiftUI
#endif
#if DEBUG && os(macOS)
import AppKit
import SonusCore

/// 仅导出本进程的原生视图，不截屏、不需要屏幕录制权限。构建正式包时整个入口均不编译。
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
        guard let window = NSApplication.shared.windows.first(where: { $0.title == "Sonus" }), let view = window.contentView else { throw Failure.noWindow }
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
        guard let png = picture(of: view) else { throw Failure.noBitmap }
        try png.write(to: URL(fileURLWithPath: path), options: .withoutOverwriting)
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

/// What only a window shows (tools/check-window.sh): a click gives a row the focus and the keys then reach it, also without the
/// system's keyboard navigation; a song is moved step after step; a closed window ends nothing and comes back. The events go
/// into this process only, so no permission is needed.
extension VisualCheck {
    fileprivate final class Place: NSView { var name = "", focused = false }
    fileprivate static let places = NSHashTable<Place>.weakObjects()
    private static var results: [String] = []
    private static var window: NSWindow? { NSApp.windows.first { $0.title == "Sonus" && $0.isVisible } }
    private static func file(_ ending: String = "") -> URL? {
        ProcessInfo.processInfo.environment["SONUS_CHECK_RESULT"].map { URL(fileURLWithPath: $0 + ending) }
    }

    @discardableResult private static func expect(_ what: String, _ condition: () async -> Bool) async -> Bool {
        let deadline = ContinuousClock.now.advanced(by: .seconds(8))
        while ContinuousClock.now < deadline {
            if await condition() { results.append("ok      \(what)"); return true }
            try? await Task.sleep(for: .milliseconds(100))
        }
        let there = places.allObjects.filter { $0.window != nil }
        results.append("FAILED  \(what)")
        results.append("        rows: \(there.map(\.name).sorted().joined(separator: " ")); focus: \(there.filter(\.focused).map(\.name)), \(window?.firstResponder.map { "\(type(of: $0))" } ?? "none")")
        return false
    }
    private static func shown(_ name: String) -> NSView? { places.allObjects.first { $0.name == name && $0.window != nil && $0.window === window } }
    private static func focus(_ name: String) -> Bool { places.allObjects.contains { $0.name == name && $0.focused && $0.window != nil } }
    private static func click(_ name: String) async {
        guard await expect("\(name) is there", { shown(name) != nil }), let view = shown(name), let window = view.window else { return }
        try? await Task.sleep(for: .milliseconds(400)) // (the page has come in)
        let at = view.convert(NSPoint(x: view.bounds.width * 0.3, y: view.bounds.midY), to: nil)
        for kind in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
            if let event = NSEvent.mouseEvent(with: kind, location: at, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
                                              context: nil, eventNumber: 0, clickCount: 1, pressure: kind == .leftMouseDown ? 1 : 0) { NSApp.postEvent(event, atStart: false) }
        }
        try? await Task.sleep(for: .milliseconds(400))
    }
    private static func press(_ code: UInt16, _ characters: String, _ held: NSEvent.ModifierFlags = []) async {
        for kind in [NSEvent.EventType.keyDown, .keyUp] {
            if let event = NSEvent.keyEvent(with: kind, location: .zero, modifierFlags: held, timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window?.windowNumber ?? 0,
                                            context: nil, characters: characters, charactersIgnoringModifiers: characters, isARepeat: false, keyCode: code) { NSApp.postEvent(event, atStart: false) }
        }
        try? await Task.sleep(for: .milliseconds(300))
    }
    private static let alt: NSEvent.ModifierFlags = [.option, .numericPad, .function]
    private static func down(_ held: NSEvent.ModifierFlags = [.numericPad, .function]) async { await press(125, "\u{F701}", held) }
    private static func up(_ held: NSEvent.ModifierFlags = [.numericPad, .function]) async { await press(126, "\u{F700}", held) }
    private static func enter() async { await press(36, "\r") }

    static func behave(store: MusicStore) async {
        await steps(store)
        if let file = file() { try? Data((results.joined(separator: "\n") + "\n").utf8).write(to: file, options: .atomic) }
    }
    private static func steps(_ store: MusicStore) async {
        await expect("a window", { self.window != nil })
        guard let window = self.window else { return }
        window.setContentSize(NSSize(width: 1440, height: 900)); window.makeKeyAndOrderFront(nil); NSApp.activate(ignoringOtherApps: true)
        await expect("the window has the keys", { window.isKeyWindow })
        results.append("        keyboard navigation in the system's settings: \(NSApp.isFullKeyboardAccessEnabled ? "on" : "off")")

        // From the search field to a row: Return plays it, and Space pauses instead of typing.
        await press(40, "k", .command)
        guard await expect("⌘K goes into the search field", { DesktopKeys.typing }) else { return }
        (window.firstResponder as? NSTextView)?.insertText("月", replacementRange: NSRange(location: NSNotFound, length: 0))
        await click("track-0")
        await expect("a click on a row takes the focus from the search field", { !DesktopKeys.typing })
        await enter(); await expect("Return plays the row", { store.playing })
        await press(49, " "); await expect("Space pauses", { !store.playing })

        // A playlist: ⌥ with the arrow keys, more than once.
        let extras = LibraryExtras(); await extras.refresh(store: store)
        guard let list = extras.playlists.first(where: { extras.canEdit($0) && $0.songCount > 4 }), let songs = try? await extras.playlistSongs(list.id, store: store) else {
            results.append("FAILED  a playlist of one's own"); return
        }
        let ids = songs.map(\.id)
        func order(_ places: [Int]) async -> Bool { (try? await extras.playlistSongs(list.id, store: store))?.prefix(places.count).map(\.id) == places.map { ids[$0] } }
        NotificationCenter.default.post(name: visit, object: "playlist:\(list.id)")
        try? await Task.sleep(for: .seconds(1))
        await click("track-1"); await enter()
        await expect("Return plays the playlist from there", { store.playing && store.current?.id == ids[1] && store.context?.id == list.id })
        await down(alt); await expect("⌥↓ moves the song", { await order([0, 2, 1, 3]) })
        try? await Task.sleep(for: .milliseconds(300))
        await down(alt); await expect("⌥↓ again moves it on", { await order([0, 2, 3, 1]) })
        try? await Task.sleep(for: .milliseconds(300))
        await expect("the focus went with it, out of sight or not", { focus("track-3") })
        await up(alt); await expect("⌥↑ moves it back", { await order([0, 2, 1, 3]) })
        try? await Task.sleep(for: .milliseconds(300))
        await down(); await enter()
        await expect("↓ and Return play the next row", { store.playing && store.current?.id == ids[3] })

        // The queue.
        let all = Array(store.songs.prefix(6))
        store.play(all, from: .library, at: 0)
        func queue(_ places: [Int]) -> Bool { store.queueEntries.map(\.trackID) == places.map { all[$0].id } }
        await expect("a queue", { queue([1, 2, 3, 4, 5]) })
        try? await Task.sleep(for: .milliseconds(300))
        await click("queue-0")
        await down(alt); await expect("⌥↓ moves a song of the queue", { queue([2, 1, 3, 4, 5]) })
        try? await Task.sleep(for: .milliseconds(300))
        await down(alt); await expect("⌥↓ again moves it on", { queue([2, 3, 1, 4, 5]) })
        try? await Task.sleep(for: .milliseconds(300))
        await enter(); await expect("Return plays it", { store.current?.id == all[1].id && store.playing })

        // The window: closed, and opened again from outside (the script opens the app once more).
        window.performClose(nil)
        await expect("the window closes", { self.window == nil })
        let at = store.position
        await expect("the music plays on", { store.playing && store.position > at + 1 })
        if let file = file(".closed") { try? Data().write(to: file) }
        await expect("opening the app again brings the window back", { self.window != nil })
        if let window = self.window { results.append("        it is \(window.contentView?.bounds.size ?? .zero)") }
        await expect("with the page it showed", { shown("track-0") != nil && store.playing })
        await expect("and the queue", { shown("queue-0") != nil })
        if let file = file(".back.png"), let view = self.window?.contentView { try? picture(of: view)?.write(to: file) }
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
