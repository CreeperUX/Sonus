#if os(macOS)
import AppKit
import SwiftUI
import SonusCore

/// What stands beside the page. In a wide window the library and the panel are both there as the user likes, and that is
/// remembered. A narrower one has room for one of the two: the one opened last. What gave way for that comes back with the
/// room, and none of it is remembered (rules N1 and N4).
struct ShellSides: Equatable {
    enum Room: Equatable {
        case narrow, medium, wide
        init(_ width: CGFloat) { self = width >= 1100 ? .wide : width >= 860 ? .medium : .narrow }
    }
    private(set) var room: Room
    private(set) var libraryOpen: Bool
    private(set) var panelOpen: Bool
    /// Opened where there is no room to have it open always.
    private var libraryAsked = false, panelAsked = false

    init(room: Room = .wide, libraryOpen: Bool = true, panelOpen: Bool = true) {
        self.room = room; self.libraryOpen = libraryOpen; self.panelOpen = panelOpen
    }

    var library: Bool {
        switch room {
        case .wide: return libraryOpen
        case .medium: return libraryOpen && !panelAsked
        case .narrow: return libraryAsked
        }
    }
    var panel: Bool { room == .wide ? panelOpen : panelAsked }

    mutating func resize(to width: CGFloat) {
        guard Room(width) != room else { return }
        room = Room(width); libraryAsked = false; panelAsked = false
    }
    mutating func showLibrary(_ on: Bool) {
        guard on != library else { return }
        if room == .narrow { libraryAsked = on } else { libraryOpen = on }
        if on && room != .wide { panelAsked = false }
    }
    mutating func showPanel(_ on: Bool) {
        guard on != panel else { return }
        if room == .wide { panelOpen = on } else { panelAsked = on; if on { libraryAsked = false } }
    }
    /// A page was chosen in the library, which stands over most of a narrow window.
    mutating func leaveLibrary() { libraryAsked = false }
}

/// The window's page and what is beside it: for the window itself and for the menu bar.
@MainActor final class DesktopShell: ObservableObject {
    @Published private(set) var history = DesktopShellHistory()
    @Published private(set) var query = ""
    @Published private(set) var sides: ShellSides
    @Published var panel = InspectorPage.first
    /// The search field has the keys.
    @Published var searching = false
    var route: DesktopRoute { history.route }

    private static let library = "desktop.libraryCollapsed", inspector = "desktop.inspectorOpen"
    private let kept: UserDefaults
    init(kept: UserDefaults = .standard) {
        self.kept = kept
        sides = ShellSides(room: Self.width.map(ShellSides.Room.init) ?? .wide,
                           libraryOpen: !kept.bool(forKey: Self.library), panelOpen: kept.object(forKey: Self.inspector) as? Bool ?? true)
        query = history.route.searchTerm ?? ""
    }

    // MARK: Pages

    func navigate(_ destination: DesktopRoute) {
        history.visit(destination); arrived()
    }
    func back() { history.back(); arrived() }
    func forward() { history.forward(); arrived() }
    /// The button opens the page and goes back from it.
    func toggleLyrics() {
        if route == .lyrics && history.canGoBack { back() } else { navigate(.lyrics) }
    }
    private func arrived() {
        if searching { SearchField.leave() }
        if query != route.searchTerm ?? "" { query = route.searchTerm ?? "" }
        // (The arrow keys go from one to the next in the library: it stays for them.)
        if NSApp?.currentEvent?.type != .keyDown { change { $0.leaveLibrary() } }
    }

    // MARK: The search

    /// The page without a word on it: the genres.
    func openSearch() { if route.searchTerm == nil { history.visit(.search("")) } }
    func focusSearch() {
        openSearch(); SearchField.enter()
        // (The toolbar may be laid out anew just then, by the page or by the window's width, and the field misses it.)
        Task {
            for _ in 0..<5 {
                try? await Task.sleep(for: .milliseconds(100))
                if SearchField.hasKeys || route.searchTerm == nil { return }
                SearchField.enter()
            }
        }
    }
    func type(_ words: String) {
        guard words != query else { return }
        query = words
        // (A field that is emptied because another page was opened asks for nothing.)
        if !words.isEmpty { openSearch() }
    }
    /// A moment after the last letter.
    func settle(_ words: String) {
        if let shown = route.searchTerm, shown != words { history.visit(.search(words)) }
    }

    // MARK: Beside the page

    private static var width: CGFloat? { SonusDelegate.player?.contentView?.bounds.width }
    func measure() { if let width = Self.width { resize(to: width) } }
    func resize(to width: CGFloat) { change { $0.resize(to: width) } }
    /// What the split view says of itself: the user's choice, except when the window has just become wider or narrower. Then it
    /// says of a side that gave way that it is closed, and may say so when there is room for it again. (That one was opened is
    /// always the user's word.)
    func said(library on: Bool) { hear(on, sides.library) { showLibrary(on) } }
    func said(panel on: Bool) { hear(on, sides.panel) { showPanel(on) } }
    private var moved: ContinuousClock.Instant?
    private func hear(_ on: Bool, _ open: @autoclosure () -> Bool, _ choose: () -> Void) {
        measure()
        guard !on, let moved, ContinuousClock.now - moved < .seconds(1) else { return choose() }
        if open() { Task { objectWillChange.send() } } // (it is told once more how it should be)
    }
    func showLibrary(_ on: Bool) { change { $0.showLibrary(on) } }
    func showPanel(_ on: Bool) { change { $0.showPanel(on) } }
    func show(_ page: InspectorPage) { panel = page; showPanel(true) }

    private func change(_ change: (inout ShellSides) -> Void) {
        var next = sides
        change(&next)
        guard next != sides else { return }
        if next.room != sides.room { moved = .now }
        if next.libraryOpen != sides.libraryOpen { kept.set(!next.libraryOpen, forKey: Self.library) }
        if next.panelOpen != sides.panelOpen { kept.set(next.panelOpen, forKey: Self.inspector) }
        sides = next
    }
}

/// The system's search field in the toolbar.
@MainActor private enum SearchField {
    private static var item: NSSearchToolbarItem? {
        SonusDelegate.player?.toolbar?.items.lazy.compactMap { $0 as? NSSearchToolbarItem }.first
    }
    static var hasKeys: Bool { item?.searchField.currentEditor() != nil }
    static func enter() { item?.beginSearchInteraction() }
    static func leave() { item?.endSearchInteraction() }
}

struct DesktopShellHistory {
    private var pages: [DesktopRoute] = [.home]
    private var position = 0
    var route: DesktopRoute { pages[position] }
    var canGoBack: Bool { position > 0 }
    var canGoForward: Bool { position + 1 < pages.count }

    init() {
        #if DEBUG
        if let page = VisualCheck.argument("--sonus-page"), let route = DesktopRoute(named: page) { visit(route) }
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
