#if os(macOS)
import Foundation
import Testing
@testable import SonusMac

/// What gives way in a narrower window comes back with the room, and only what is chosen in a wide one is remembered
/// (rules N1 and N4).
@Test func theSidesGiveWayAndComeBack() {
    var sides = ShellSides()
    func shown() -> [Bool] { [sides.library, sides.panel] }
    #expect(shown() == [true, true])
    sides.resize(to: 1000); #expect(shown() == [true, false])
    sides.showPanel(true); #expect(shown() == [false, true])
    sides.showLibrary(true); #expect(shown() == [true, false])
    sides.showPanel(true); sides.resize(to: 700); #expect(shown() == [false, false])
    sides.showLibrary(true); #expect(shown() == [true, false])
    sides.showPanel(true); #expect(shown() == [false, true])
    sides.showLibrary(true); sides.leaveLibrary(); #expect(shown() == [false, false])
    sides.resize(to: 1100); #expect(shown() == [true, true])
}

@Test func whatIsClosedStaysClosed() {
    var sides = ShellSides()
    sides.showPanel(false); sides.showLibrary(false); sides.resize(to: 900); #expect(!sides.library && !sides.panel)
    // The split view says once more what it was told: that is no choice of the user's.
    sides = ShellSides(room: .medium); sides.showPanel(true); sides.showLibrary(false); sides.showPanel(false); #expect(sides.library)
    sides.resize(to: 1200); #expect(sides.library && sides.panel)
}

@MainActor @Test func theShellRemembersAndTheSearchFollowsThePage() throws {
    let name = "sonus-shell-\(UUID().uuidString)", kept = try #require(UserDefaults(suiteName: name))
    defer { kept.removePersistentDomain(forName: name) }
    var shell = DesktopShell(kept: kept)
    shell.showPanel(false); shell.resize(to: 1000); shell.show(.queue)
    #expect(shell.panel == .queue && shell.sides.panel)
    shell = DesktopShell(kept: kept); #expect(shell.sides.library && !shell.sides.panel)

    shell.type("Mi"); #expect(shell.route == .search("")); shell.settle("Mi"); #expect(shell.route == .search("Mi"))
    shell.navigate(.artist("m")); #expect(shell.query.isEmpty)
    shell.type(""); shell.settle(""); #expect(shell.route == .artist("m"))
    shell.back(); #expect(shell.query == "Mi" && shell.route == .search("Mi"))
    shell.type(""); shell.settle(""); #expect(shell.route == .search(""))
    shell.navigate(.home); shell.toggleLyrics(); #expect(shell.route == .lyrics); shell.toggleLyrics(); #expect(shell.route == .home)
}
#endif
