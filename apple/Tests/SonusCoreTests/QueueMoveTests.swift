import Testing
@testable import SonusCore

@Suite struct QueueMoveTests {
    @Test func crossingSectionsMovesOccurrencesWithoutTouchingThePlayingManualDuplicate() throws {
        var q = LocalQueue(); q.start(["past", "now", "dup", "other", "dup"], at: "now")
        q.add(["now"]); #expect(q.next() == "now")
        q.add(["dup"]); q.add(["dup"])
        let original = q.entries
        let promote = try #require(QueueMove(snapshot: original, keys: ["c4:dup"], before: "q2", manual: true))
        #expect(promote.arguments["order"] as? [String] == ["c4:dup", "q2", "q3", "c2:dup", "c3:other"])
        #expect(promote.arguments["keys"] as? [String] == ["c4:dup"])
        #expect(promote.arguments["manual"] as? Bool == true)
        let promoted = q.move(promote)
        #expect(promoted); #expect(q.entries.map(\.id) == ["q4", "q2", "q3", "c2:dup", "c3:other"])
        q.remove([original[4].id]); #expect(q.jump(original[4].id) == nil)

        let demote = try #require(QueueMove(snapshot: q.entries, keys: ["q2"], before: nil, manual: false))
        let demoted = q.move(demote)
        #expect(demoted); #expect(q.entries.map(\.id) == ["q4", "q3", "c2:dup", "c3:other", "c4:dup"])
        q.remove([original[0].id]); #expect(q.entries.count == 5)
        #expect(q.current == "now"); #expect(q.snapshot == ["past", "now", "now", "dup", "dup", "dup", "other", "dup"])
        #expect(q.previous() == "now"); #expect(q.previous() == "past")
    }

    @Test func emptySectionsAndSelectionAtTheBoundary() throws {
        var q = LocalQueue(); q.start(["a", "b", "c", "d"], at: "a")
        let promote = try #require(QueueMove(snapshot: q.entries, keys: ["c2:c", "c1:b"], before: nil, manual: true))
        #expect(promote.ordered == q.entries) // membership changes even when order does not
        let promoted = q.move(promote)
        #expect(promoted); #expect(q.entries.map(\.id) == ["q1", "q2", "c1:d"])
        let last = try #require(QueueMove(snapshot: q.entries, keys: ["c1:d"], before: nil, manual: true))
        let movedLast = q.move(last)
        #expect(movedLast); #expect(q.entries.map(\.manual) == [true, true, true])
        let demote = try #require(QueueMove(snapshot: q.entries, keys: ["q3", "q2"], before: nil, manual: false))
        let demoted = q.move(demote)
        #expect(demoted); #expect(q.entries.map(\.id) == ["q1", "c1:c", "c2:d"])
        q.setMode(.shuffleTracks); q.setMode(.default)
        #expect(q.upcoming == ["b", "c", "d"])
    }

    @Test func stalePartialDuplicateAndNoOpMovesNeverDropRows() throws {
        var q = LocalQueue(); q.add(["X"]); q.add(["X"]); q.add(["Y"])
        let old = q.entries
        #expect(QueueMove(snapshot: old, keys: ["q1", "q1"], before: nil, manual: true) == nil)
        #expect(QueueMove(snapshot: old + [old[0]], keys: ["q1"], before: nil, manual: true) == nil)
        #expect(QueueMove(snapshot: old, keys: ["gone"], before: nil, manual: true) == nil)
        #expect(QueueMove(snapshot: old, keys: ["q2"], before: "q3", manual: true) == nil)
        #expect(QueueMove(snapshot: old, keys: ["q2"], before: "q2", manual: true) == nil)
        #expect(QueueMove(snapshot: old, keys: ["q2"], before: "q1", manual: false) == nil)
        let swap = try #require(QueueMove(snapshot: old, keys: ["q2"], before: "q1", manual: true))
        let stale = try #require(QueueMove(snapshot: old, keys: ["q1"], before: nil, manual: true))
        let swapped = q.move(swap), acceptedStale = q.move(stale)
        #expect(swapped && !acceptedStale) // same set of keys, different snapshot
        #expect(q.entries.map(\.id) == ["q2", "q1", "q3"])
        let partial = try #require(QueueMove(snapshot: q.entries, keys: ["q3"], before: "q2", manual: true))
        q.add(["new"]); let acceptedPartial = q.move(partial); #expect(!acceptedPartial); #expect(q.entries.map(\.id) == ["q2", "q1", "q3", "q4"])
    }
}
