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
        view.layoutSubtreeIfNeeded(); window.displayIfNeeded()
        guard let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { throw Failure.noBitmap }
        view.cacheDisplay(in: view.bounds, to: bitmap)
        guard let png = bitmap.representation(using: .png, properties: [:]) else { throw Failure.noBitmap }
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
#endif
