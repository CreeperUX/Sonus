#if os(macOS)
import AppKit
import SonusCore

/// The player's keys (docs/experience/README.md, section 11).
enum DesktopKey: Equatable {
    case toggle, previous, next, louder, quieter, like

    /// Nil: none of the player's. While text is typed they are the text's, and Space presses a button that was reached with
    /// the keyboard (rule I1).
    static func action(code: UInt16, characters: String, modifiers: NSEvent.ModifierFlags, typing: Bool, onControl: Bool) -> Self? {
        guard !typing else { return nil }
        let held = modifiers.intersection([.command, .option, .control, .shift])
        switch (code, held) {
        case (49, []): return onControl ? nil : .toggle
        case (123, .command): return .previous
        case (124, .command): return .next
        case (126, .command): return .louder
        case (125, .command): return .quieter
        default: return characters.lowercased() == "b" && held == [.option, .shift] ? .like : nil
        }
    }

    /// For the list on the settings page.
    static let list: [(name: String, value: String)] = [
        ("播放或暂停", "空格"), ("上一首、下一首", "⌘←、⌘→"), ("音量", "⌘↑、⌘↓"), ("喜欢当前歌曲", "⌥⇧B"), ("搜索", "⌘K"),
        ("后退、前进", "⌘[、⌘]"), ("首页", "⌘1"), ("重新读取音乐库", "⌘R"), ("设置", "⌘,"),
        ("播放选中的歌曲", "回车"), ("在歌单和播放队列里移动歌曲", "⌥↑、⌥↓"), ("进度条上前后 5 秒", "←、→")
    ]
}

/// Hears the keys before the views do: a shortcut of a menu or a button would take ⌘← from the text that is typed.
@MainActor final class DesktopKeys: ObservableObject {
    private var monitor: Any?
    /// The focus was moved with Tab, not with a click.
    private var byKeyboard = false
    /// The keys go into a text now.
    static var typing: Bool { NSApp.keyWindow?.firstResponder is NSText }

    func start(_ store: MusicStore, _ actions: DesktopActions) {
        guard monitor == nil else { return }
        monitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .leftMouseDown]) { [weak self, weak store, weak actions] event in
            let taken = MainActor.assumeIsolated { () -> Bool in
                guard let self, let store, let actions else { return false }
                return self.take(event, store, actions)
            }
            return taken ? nil : event
        }
    }
    func stop() { if let monitor { NSEvent.removeMonitor(monitor) }; monitor = nil }

    /// True: it was the player's.
    private func take(_ event: NSEvent, _ store: MusicStore, _ actions: DesktopActions) -> Bool {
        guard event.type == .keyDown else { byKeyboard = false; return false }
        if event.keyCode == 48 { byKeyboard = true; return false }
        guard let window = event.window, window.sheetParent == nil, window.attachedSheet == nil, NSApp.modalWindow == nil,
              let key = DesktopKey.action(code: event.keyCode, characters: event.charactersIgnoringModifiers ?? "", modifiers: event.modifierFlags,
                                          typing: window.firstResponder is NSText, onControl: byKeyboard && NSApp.isFullKeyboardAccessEnabled) else { return false }
        switch key {
        case .louder: store.changeVolume(by: 1)
        case .quieter: store.changeVolume(by: -1)
        case _ where event.isARepeat: break
        case .toggle: store.toggle()
        case .previous: store.previous()
        case .next: store.next()
        case .like: if let song = store.current { actions.toggleLike(song) }
        }
        return true
    }
}
#endif
