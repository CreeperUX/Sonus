import Testing
@testable import SonusCore

@Test func manualTracksPrecedeContext() {
    var q = LocalQueue(); q.start(["A", "B", "C"], at: "B"); q.add("X")
    #expect(q.upcoming == ["X", "C"]); #expect(q.next() == "X")
    #expect(q.snapshot == ["A", "B", "X", "C"]); #expect(q.previous() == "B")
    #expect(q.next() == "C"); #expect(q.next() == nil)
}

@Test func changingAlbumKeepsManualQueue() {
    var q = LocalQueue(); q.start(["A"], at: "A"); q.add("X"); q.start(["B", "C"], at: "B")
    #expect(q.upcoming == ["X", "C"])
}

@Test func queueActionsAddressOccurrencesAndIgnoreStaleRows() throws {
    var q = LocalQueue(); q.start(["A", "B", "A", "C"], at: "A"); q.add("A"); q.add("A", next: true)
    let rows = q.entries
    #expect(rows.map(\.id) == ["q2", "q1", "c1:B", "c2:A", "c3:C"])
    q.remove(rows[1]); #expect(q.jump(rows[0]) == "A")
    #expect(q.snapshot == ["A", "A", "B", "A", "C"])
    #expect(q.jump(rows[2]) == "B"); q.remove(rows[3]); q.remove(rows[4])
    #expect(q.jump(rows[4]) == nil); #expect(q.entries.map(\.id) == ["c2:C"])
    #expect(q.previous() == "A")
}

@Test func naturalEndAndExplicitSkipHaveDifferentRepeatRules() {
    var q = LocalQueue(); q.start(["A", "B"], at: "A"); q.add("X")
    q.setMode(.repeatOne)
    #expect(q.following == nil); #expect(q.next(ended: true) == "A"); #expect(q.next() == "X")
    q.stopAfterCurrent = true
    #expect(q.next(ended: true) == nil); #expect(!q.stopAfterCurrent)
    q.setMode(.repeatAll)
    #expect(q.following == "B"); #expect(q.next() == "B"); #expect(q.following == "A")
    #expect(q.next() == "A"); #expect(q.previous() == "B")
}

@Test func shuffleKeepsCurrentAndRestoresSurvivingSourceOccurrences() throws {
    var q = LocalQueue(); q.start(["A", "B", "C", "C", "D"], at: "B"); q.add("X")
    q.setMode(.shuffleTracks)
    #expect(q.current == "B"); #expect(q.following == "X")
    let oneC = try #require(q.entries.first { $0.trackID == "C" }); q.remove(oneC)
    q.setMode(.default)
    #expect(q.upcoming == ["X", "C", "D"])
    q.setMode(.shuffleAlbums, group: { ["A", "D"].contains($0) ? "1" : "2" })
    #expect(q.upcoming == ["X", "C", "A", "D"])
    q.setMode(.random); #expect(q.next() == "X"); #expect(q.following == nil)
}

@Test func largeContextsIncludeSelectedTrack() {
    let ids = (0..<21_000).map(String.init)
    #expect(LocalQueue.window(ids, startingAt: "9000").first == "8900")
    #expect(LocalQueue.window(ids, startingAt: "12000").first == "11000")
    #expect(LocalQueue.window(ids, startingAt: "12000").count == 10_000)
    var q = LocalQueue(); q.start(ids, at: "12000")
    #expect(q.snapshot.count == 500); #expect(q.snapshot[99] == "12000")
}
