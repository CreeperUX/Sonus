import Foundation
import Testing
@testable import SonusCore

/// Likes and plays from the user's other devices: when to ask, and what of an answer to leave alone (docs/protocol/connect.md, Marks).
@MainActor struct MarksFollowerTests {
    private struct Refused: Error {}
    /// Holds a change of the user's own until the test lets it go.
    @MainActor private final class Gate {
        private var waiting: CheckedContinuation<Void, Never>?
        func wait() async { await withCheckedContinuation { waiting = $0 } }
        func open() { waiting?.resume(); waiting = nil }
    }
    /// A server that answers when the test says so, and a clock the test turns.
    @MainActor private final class World {
        var time = 100.0, asked: [String?] = [], used: [[String]] = []
        private var answers: [CheckedContinuation<SonusMarks, Error>] = []
        private var sleeping: [(until: Double, go: CheckedContinuation<Void, Never>)] = []
        private(set) var marks: MarksFollower!
        init() {
            marks = MarksFollower(clock: { [unowned self] in time }, sleep: { @MainActor [unowned self] seconds in
                await withCheckedContinuation { sleeping.append((until: time + seconds, go: $0)) }
            }, ask: { [unowned self] since in
                asked.append(since)
                return try await withCheckedThrowingContinuation { answers.append($0) }
            }, use: { [unowned self] answer, skip in used.append((answer.song ?? []).map(\.id).filter { !skip($0) }) })
        }
        /// A while in which whatever was started gets its turns, also on a busy machine: for what is not to happen.
        func settle() async { for _ in 0..<20 { try? await Task.sleep(for: .milliseconds(2)) } }
        /// For what is to happen: as soon as it did, or never.
        func comes(_ condition: () -> Bool) async -> Bool {
            let deadline = ContinuousClock.now.advanced(by: .seconds(5))
            while !condition(), ContinuousClock.now < deadline { try? await Task.sleep(for: .milliseconds(2)) }
            return condition()
        }
        func want() async { marks.want(); await settle() }
        func answer(_ songs: [String] = [], next: String = "n") async {
            guard await comes({ !answers.isEmpty }) else { Issue.record("nothing was asked"); return }
            answers.removeFirst().resume(returning: SonusMarks(next: next, song: songs.map { SonusMarks.Item(id: $0, starred: nil, played: nil, playCount: nil) }))
            await settle()
        }
        func fail() async { if !answers.isEmpty { answers.removeFirst().resume(throwing: Refused()) }; await settle() }
        func pass(_ seconds: Double) async {
            time += seconds
            let due = sleeping.filter { $0.until <= time }
            sleeping.removeAll { $0.until <= time }
            due.forEach { $0.go.resume() }
            await settle()
        }
        func end() async { while !answers.isEmpty { await fail() }; await pass(1_000); while !answers.isEmpty { await fail() } }
    }

    @Test func asksFromTheTimeTheLibraryWasReadThenFromEachAnswer() async {
        let w = World()
        w.marks.from(1_800_000_000_000.7); await w.want()
        #expect(await w.comes { w.asked == ["1800000000000"] })
        await w.answer(["a"], next: "5.1")
        w.marks.from(9) // (a later welcome changes nothing)
        await w.pass(2); await w.want()
        #expect(await w.comes { w.asked == ["1800000000000", "5.1"] }); #expect(w.used == [["a"]])
        await w.end()
    }

    @Test func oneQuestionAtATimeNotMoreThanOneInTwoSeconds() async {
        let w = World()
        await w.want(); await w.want(); await w.want()
        #expect(w.asked.count == 1)
        await w.answer(); #expect(w.asked.count == 1) // not yet
        await w.pass(1.9); #expect(w.asked.count == 1)
        await w.pass(0.2); #expect(await w.comes { w.asked.count == 2 })
        await w.answer(); await w.pass(10); #expect(w.asked.count == 2) // and that was all
        await w.end()
    }

    @Test func anAnswerThatDidNotComeChangesNothing() async {
        let w = World()
        w.marks.from(7); await w.want(); await w.fail()
        await w.pass(2); await w.want()
        #expect(await w.comes { w.asked == ["7", "7"] })
        await w.end()
    }

    @Test func whatTheUserChangesMeanwhileIsNewer() async {
        let w = World(), gate = Gate()
        await w.want()
        let own = Task { await w.marks.own("mine") { await gate.wait() } }
        await w.settle()
        await w.answer(["mine", "other"]); #expect(w.used == [["other"]])
        await w.pass(5); #expect(w.asked.count == 1) // still under way
        gate.open(); await own.value
        #expect(await w.comes { w.asked.count == 2 })
        await w.answer(["mine"]); #expect(w.used.last == ["mine"])
        await w.end()
    }

    @Test func oneThatEndedOrFailedBeforeTheAnswerIsNewerToo() async {
        let w = World()
        await w.want()
        await #expect(throws: Refused.self) { try await w.marks.own("mine") { throw Refused() } }
        await w.answer(["mine"]); #expect(w.used == [[]])
        await w.pass(2); #expect(await w.comes { w.asked.count == 2 })
        await w.answer(["mine"]); #expect(w.used.last == ["mine"])
        await w.marks.own("mine") {} // nothing was left out for it: asks nothing
        await w.pass(5); #expect(w.asked.count == 2)
        await w.end()
    }
}
