import Foundation
import Testing
@testable import SonusCore

/// How long songs were really heard (docs/protocol/connect.md, Plays).
struct HeardPlaysTests {
    /// A player whose clock the test turns, looked at twice a second.
    private struct Player {
        var heard = HeardPlays(run: "r")
        var time = 0.0, position = 0.0, source = 1
        mutating func look(paused: Bool = false) {
            heard.look(source: source, position: position, paused: paused, uptime: time, date: Date(timeIntervalSince1970: 1_000 + time))
        }
        mutating func play(_ seconds: Double) { for _ in 0..<Int(seconds * 2) { time += 0.5; position += 0.5; look() } }
        mutating func wait(_ seconds: Double, paused: Bool = false) { for _ in 0..<Int(seconds * 2) { time += 0.5; look(paused: paused) } }
        mutating func load(_ next: Int, at: Double = 0) { source = next; position = at; look() }
        var milliseconds: Double { heard.current?.milliseconds ?? -1 }
    }
    private func about(_ a: Double, _ b: Double, by: Double = 700) -> Bool { abs(a - b) <= by }

    @Test func halfTheSongOrFourMinutes() {
        #expect(!HeardPlays.enough(milliseconds: 99_999, duration: 200) && HeardPlays.enough(milliseconds: 100_000, duration: 200))
        #expect(!HeardPlays.enough(milliseconds: 239_999, duration: 3600) && HeardPlays.enough(milliseconds: 240_000, duration: 3600))
        // a length nobody knows
        #expect(!HeardPlays.enough(milliseconds: 239_999, duration: 0) && HeardPlays.enough(milliseconds: 240_000, duration: 0))
    }

    @Test func jumpsPausesAndWaitingAreNoSound() {
        var p = Player(); p.look(); p.heard.begin("song")
        p.play(10); #expect(about(p.milliseconds, 10_000, by: 1))
        p.position = 150; p.play(5); #expect(about(p.milliseconds, 15_000))
        p.wait(60); #expect(about(p.milliseconds, 15_000))
        p.position = 0; p.play(5); #expect(about(p.milliseconds, 20_000)) // heard again is heard
        p.wait(1, paused: true); let before = p.milliseconds
        p.position = 90; p.wait(3, paused: true); #expect(p.milliseconds == before) // a jump while paused
    }

    @Test func itBeganWhenItWasFirstHeard() {
        var p = Player(); p.look(); p.heard.begin("song")
        #expect(p.heard.current?.began == nil)
        p.wait(30); p.play(10)
        #expect(abs((p.heard.current?.began?.timeIntervalSince1970 ?? 0) - 1_030) < 0.6)
    }

    @Test func aNumberedPlayGoesOnWhereItWas() {
        var p = Player(); p.look(); p.heard.begin("song", number: 7); p.play(10)
        p.heard.begin("song", number: 7); p.play(5); #expect(about(p.milliseconds, 15_000, by: 1))
        p.heard.leave(); p.play(20) // (another device plays it)
        p.load(2, at: 40); p.heard.begin("song", number: 7); p.play(5); #expect(about(p.milliseconds, 20_000))
        p.heard.begin("song", number: 8); #expect(p.milliseconds == 0) // the same song, once more
        p.heard.begin("song"); let first = p.heard.current; p.heard.begin("song"); #expect(p.heard.current != first)
    }

    @Test func theServerIsToldTotalsUntilItHasThem() throws {
        var p = Player(); p.look(); p.heard.begin("one", number: 1); p.play(10)
        p.load(2); p.heard.begin("two", number: 2); p.play(4)
        #expect(p.heard.untold.map(\.trackID) == ["one", "two"])
        let one = try #require(p.heard.untold.first), saying = try #require(p.heard.saying(one))
        #expect(saying["play"] as? Int == 1 && saying["trackId"] as? String == "one" && saying["ms"] as? Int == 10_000 && saying["run"] as? String == "r")
        p.heard.told(one); #expect(p.heard.untold.map(\.trackID) == ["two"])
        for n in 3...9 { p.load(n); p.heard.begin("t\(n)", number: n); p.play(2) }
        #expect(p.heard.untold.compactMap(\.number) == [5, 6, 7, 8, 9]) // no more than the server takes
    }

    @Test func aSongThatBeganByItselfGetsItsNumberLater() {
        var p = Player(); p.look(); p.heard.begin("one", number: 4); p.play(10)
        p.load(2); p.heard.begin("two"); p.play(3)
        #expect(p.heard.untold.map(\.trackID) == ["one"] && p.heard.current?.number == nil)
        p.heard.begin("two", number: 5); p.play(3)
        #expect(p.heard.current?.number == 5); #expect(about(p.milliseconds, 6_000, by: 1))
        // The connection was down for all of "three", and "four" plays: the number comes for a song that is over.
        p.load(3); p.heard.begin("three"); p.play(8); p.load(4); p.heard.begin("four"); p.play(2)
        p.heard.number("three", 6); #expect(p.heard.current?.trackID == "four")
        #expect(p.heard.untold.compactMap(\.number).contains(6)); #expect(p.heard.takeUnnumbered().isEmpty)
        // One that never gets a number is this app's to count.
        p.load(5); p.heard.begin("five", number: 9)
        #expect(p.heard.takeUnnumbered().map(\.trackID) == ["four"]); #expect(p.heard.takeUnnumbered().isEmpty)
    }
}
