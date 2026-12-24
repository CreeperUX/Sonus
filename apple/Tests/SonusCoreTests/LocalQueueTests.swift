import Testing
@testable import SonusCore

@Test func manualTracksPrecedeContext() {
    var q = LocalQueue(); q.start(["A", "B", "C"], at: "B"); q.add(["X"])
    #expect(q.upcoming == ["X", "C"]); #expect(q.next() == "X")
    #expect(q.snapshot == ["A", "B", "X", "C"]); #expect(q.previous() == "B")
    #expect(q.next() == "C"); #expect(q.next() == nil)
}

@Test func changingAlbumKeepsManualQueue() {
    var q = LocalQueue(); q.start(["A"], at: "A"); q.add(["X"]); q.start(["B", "C"], at: "B")
    #expect(q.upcoming == ["X", "C"])
}

@Test func queueActionsAddressOccurrencesAndIgnoreStaleRows() throws {
    var q = LocalQueue(); q.start(["A", "B", "A", "C"], at: "A"); q.add(["A"]); q.add(["A"], next: true)
    let rows = q.entries
    #expect(rows.map(\.id) == ["q2", "q1", "c1:B", "c2:A", "c3:C"])
    q.remove([rows[1].id]); #expect(q.jump(rows[0].id) == "A")
    #expect(q.snapshot == ["A", "A", "B", "A", "C"])
    #expect(q.jump(rows[2].id) == "B"); q.remove([rows[3].id]); q.remove([rows[4].id])
    #expect(q.jump(rows[4].id) == nil); #expect(q.entries.map(\.id) == ["c2:C"])
    #expect(q.previous() == "A")
}

@Test func naturalEndAndExplicitSkipHaveDifferentRepeatRules() {
    var q = LocalQueue(); q.start(["A", "B"], at: "A"); q.add(["X"])
    q.setMode(.repeatOne)
    #expect(q.following == nil); #expect(q.next(ended: true) == "A"); #expect(q.next() == "X")
    q.stopAfterCurrent = true
    #expect(q.next(ended: true) == nil); #expect(!q.stopAfterCurrent)
    q.setMode(.repeatAll)
    #expect(q.following == "B"); #expect(q.next() == "B"); #expect(q.following == "A")
    #expect(q.next() == "A"); #expect(q.previous() == "B")
}

@Test func shuffleKeepsCurrentAndRestoresSurvivingSourceOccurrences() throws {
    var q = LocalQueue(); q.start(["A", "B", "C", "C", "D"], at: "B"); q.add(["X"])
    q.setMode(.shuffleTracks)
    #expect(q.current == "B"); #expect(q.following == "X")
    let oneC = try #require(q.entries.first { $0.trackID == "C" }); q.remove([oneC.id])
    q.setMode(.default)
    #expect(q.upcoming == ["X", "C", "D"])
    q.setMode(.shuffleAlbums, group: { ["A", "D"].contains($0) ? "1" : "2" })
    #expect(q.upcoming == ["X", "C", "A", "D"])
    q.setMode(.random); #expect(q.next() == "X"); #expect(q.following == nil)
}

@Test func aNewOrderDuringAHandQueuedSongKeepsThePlace() {
    var q = LocalQueue(); q.start(["A", "B", "C", "D"], at: "B"); q.add(["X"])
    #expect(q.next() == "X")
    q.setMode(.shuffleTracks); #expect(q.entries.count == 3); #expect(!q.upcoming.contains("B"))
    q.setMode(.default); #expect(q.upcoming == ["C", "D"])
    #expect(q.previous() == "B"); #expect(q.next() == "C")
}

@Test func songsDraggedIntoTheContextSurviveShuffling() throws {
    var q = LocalQueue(); q.start(["A", "B", "C", "D"], at: "A"); q.add(["X"]); q.add(["Y"]); q.add(["Z"])
    // in the context's own order: there it is again after shuffling and back
    let drag = try #require(QueueMove(snapshot: q.entries, keys: ["q1"], before: "c2:C", manual: false))
    let moved = q.move(drag)
    #expect(moved); #expect(q.upcoming == ["Y", "Z", "B", "X", "C", "D"])
    q.setMode(.shuffleTracks); q.setMode(.default)
    #expect(q.upcoming == ["Y", "Z", "B", "X", "C", "D"])
    // while shuffled: it follows where the context is
    q.setMode(.shuffleTracks)
    let late = try #require(QueueMove(snapshot: q.entries, keys: ["q2"], before: nil, manual: false))
    let movedLate = q.move(late)
    #expect(movedLate)
    q.setMode(.repeatAll); #expect(q.upcoming == ["Z", "Y", "B", "X", "C", "D"])
    // and stays behind the song it followed once it has played
    q.setMode(.shuffleTracks)
    let first = try #require(q.entries.first { !$0.manual })
    let front = try #require(QueueMove(snapshot: q.entries, keys: ["q3"], before: first.id, manual: false))
    let movedFront = q.move(front)
    #expect(movedFront); #expect(q.next() == "Z")
    q.setMode(.default); #expect(q.upcoming == ["Y", "B", "X", "C", "D"])
    #expect(q.previous() == "A")
}

@Test func anOrderMadeByHandIsTheOneShufflingComesBackTo() throws {
    var q = LocalQueue(); q.start(["A", "B", "C", "D"], at: "A")
    let drag = try #require(QueueMove(snapshot: q.entries, keys: ["c3:D"], before: "c1:B", manual: false))
    let moved = q.move(drag)
    #expect(moved); #expect(q.next() == "D")
    q.setMode(.shuffleTracks); q.setMode(.default)
    #expect(q.current == "D"); #expect(q.upcoming == ["B", "C"])
}

@Test func largeContextsIncludeSelectedTrack() {
    let ids = (0..<21_000).map(String.init)
    #expect(LocalQueue.window(ids, startingAt: "9000").ids.first == "8900")
    #expect(LocalQueue.window(ids, startingAt: "12000").ids.first == "11000")
    #expect(LocalQueue.window(ids, startingAt: "12000").ids.count == 10_000)
    #expect(LocalQueue.window(ids, startingAt: "12000").start == 1000 && LocalQueue.window(ids, startingAt: nil).start == nil)
    // a song twice: the copy that was picked, not the first
    let twice = LocalQueue.window(ids + ["7"], startingAt: "7", index: 21_000)
    #expect(twice.ids.last == "7" && twice.start == 9_999 && twice.ids.count == 10_000)
    var q = LocalQueue(); q.start(ids, at: "12000")
    #expect(q.snapshot.count == 500); #expect(q.snapshot[99] == "12000")
}

@Test func theCopyThatWasPickedPlays() {
    var q = LocalQueue(); q.start(["A", "B", "A", "C"], at: "A", index: 2)
    #expect(q.currentKey == "c2:A"); #expect(q.upcoming == ["C"])
    // shuffled and back it is still that copy
    q.setMode(.shuffleTracks); #expect(q.upcoming.sorted() == ["A", "B", "C"])
    q.setMode(.default); #expect(q.upcoming == ["C"]); #expect(q.previous() == "B")
    // an index that is another song's says nothing
    q.start(["A", "B", "A"], at: "A", index: 1); #expect(q.currentKey == "c0:A")
}

@Test func fromSongsToAlbumsTheirSongsComeInOrder() {
    var q = LocalQueue(); q.start(["a1", "a2", "a3", "b1", "b2", "b3"], at: "a2")
    let album: (String) -> String = { String($0.prefix(1)) }
    q.setMode(.shuffleTracks); q.setMode(.shuffleAlbums, group: album)
    #expect(q.order == ["a1", "a2", "a3", "b1", "b2", "b3"]); #expect(q.pointer == 1)
}

@Test func aSavedQueueGoesOnInTheOrderItWasPlayedIn() {
    var q = LocalQueue(mode: .shuffleTracks); q.resume(["C", "A", "B"], at: "A")
    #expect(q.current == "A"); #expect(q.upcoming == ["B"]); #expect(q.snapshot == ["C", "A", "B"])
    q.clear(manual: false); #expect(q.upcoming.isEmpty)
}
