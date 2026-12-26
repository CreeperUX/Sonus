#if os(macOS)
import AppKit
import Testing
@testable import SonusMac

/// The player's keys (docs/experience/README.md, section 11 and rule I1).
@Test func thePlayersKeysAreNotTheTexts() {
    func key(_ code: UInt16, _ held: NSEvent.ModifierFlags = [], _ characters: String = "", typing: Bool = false, onControl: Bool = false) -> DesktopKey? {
        DesktopKey.action(code: code, characters: characters, modifiers: held, typing: typing, onControl: onControl)
    }
    // (The system adds these two to the arrow keys.)
    let arrow: NSEvent.ModifierFlags = [.command, .numericPad, .function]
    #expect(key(49) == .toggle && key(123, arrow) == .previous && key(124, arrow) == .next && key(126, arrow) == .louder && key(125, arrow) == .quieter)
    #expect(key(11, [.option, .shift], "B") == .like && key(11, [], "b") == nil && key(123, [.numericPad, .function]) == nil && key(49, .command) == nil)
    #expect(key(49, typing: true) == nil && key(123, arrow, typing: true) == nil && key(11, [.option, .shift], "B", typing: true) == nil)
    #expect(key(49, onControl: true) == nil && key(124, arrow, onControl: true) == .next)
    #expect(DesktopKey.page(characters: "K", modifiers: [.command, .capsLock]) == .search && DesktopKey.page(characters: "[", modifiers: .command) == .back)
    #expect(DesktopKey.page(characters: "n", modifiers: [.command, .shift]) == nil && DesktopKey.page(characters: "k", modifiers: []) == nil)
    #expect(Set(DesktopKey.list.map(\.name)).count == DesktopKey.list.count)
}
#endif
