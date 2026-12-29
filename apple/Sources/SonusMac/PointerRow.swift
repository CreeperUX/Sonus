#if os(macOS)
import AppKit
import SwiftUI

/// One row of a list, and what the pointer does to it. The lists do not know where the pointer is: while they did, all of a list was
/// made anew for each row it passed, and under a list that is scrolled it passes row after row.
///
/// Buttons and menus are the dearest part of a row. One that only goes by under the pointer does without them: they are made when
/// the pointer rests there (`ready`), and then stay with the row, since a menu may be open when the pointer leaves for it.
struct PointerRow<Content: View>: View {
    /// The row has the focus.
    let chosen: Bool
    @ViewBuilder let content: (RowPointer) -> Content
    @ViewState private var pointer = RowPointer()
    @ViewState private var arriving: Task<Void, Never>?

    var body: some View {
        content(pointer).modifier(RowShade(chosen: chosen)).onHover { inside in
            arriving?.cancel()
            guard inside else { if pointer.rests { pointer.rests = false }; return }
            arriving = Task {
                try? await Task.sleep(for: .milliseconds(50))
                if !Task.isCancelled { pointer = RowPointer(rests: true, ready: true) }
            }
        }
    }
}

struct RowPointer: Equatable { var rests = false, ready = false }

/// The colour under the row the pointer is on: at once, and without making the row anew.
private struct RowShade: ViewModifier {
    let chosen: Bool
    @ViewState private var hovered = false
    func body(content: Content) -> some View {
        content.background(chosen ? Brand.raised : hovered ? Brand.hover : Color.clear, in: RoundedRectangle(cornerRadius: Corner.row))
            .onHover { hovered = $0 }
    }
}

private struct EveryControlKey: EnvironmentKey { static let defaultValue = false }
extension EnvironmentValues {
    /// The controls of all rows and cards are there from the start: for the system's keyboard navigation, VoiceOver and Switch
    /// Control, which come to them without the pointer.
    var everyControl: Bool {
        get { self[EveryControlKey.self] }
        set { self[EveryControlKey.self] = newValue }
    }
}

struct EveryControl: ViewModifier {
    @Environment(\.accessibilityVoiceOverEnabled) private var speaks
    @Environment(\.accessibilitySwitchControlEnabled) private var switches
    @ViewState private var keyboard = false
    func body(content: Content) -> some View {
        content.environment(\.everyControl, speaks || switches || keyboard)
            .onAppear { look() }
            // (Nobody is told when it is switched; that is done in another app.)
            .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in look() }
    }
    private func look() {
        let on = NSApp.isFullKeyboardAccessEnabled
        if on != keyboard { keyboard = on }
    }
}
#endif
