#if os(macOS)
import Foundation
import Testing
@testable import SonusCore

/// What is pressed on this device while the server cannot be told, or is slow to answer (docs/protocol/connect.md, What each
/// device does with a `session`), against the reference server: see World. The web client's scenes (web/test/with-server.test.mjs)
/// and what is this app's own: it goes on to the next song by itself.
/// (Among the tests that play, though it is silent: it keeps the main actor busy, and they are in a hurry.)
extension SoundTests {
@MainActor struct PressesTests {
    /// That song, playing or paused, sounds or is silent here, and the server knows; with what happened when it is not so.
    private func check(_ w: World, _ song: String, plays: Bool, _ when: String = "", apart: Double = 1, sourceLocation: SourceLocation = #_sourceLocation) {
        let wanted = World.summary(song, plays), found = w.summary, places = "here \(w.store.place), there \(w.server.position)"
        guard found != wanted || w.apart > apart else { return }
        Issue.record("\(when): \(found), and not \(wanted); \(places)\n\(w.log)", sourceLocation: sourceLocation)
    }
    private func expect(_ w: World, _ holds: Bool, _ what: String, sourceLocation: SourceLocation = #_sourceLocation) {
        if !holds { Issue.record("\(what)\n\(w.log)", sourceLocation: sourceLocation) }
    }
    /// What asks for a song, or for the sound.
    private func pick(_ what: String, _ w: World) {
        switch what {
        case "previous": w.store.previous()
        case "album": w.album(["three", "two"])
        case "the same album": w.album(World.songs)
        case "play": w.store.resume()
        default: w.store.next()
        }
    }
    /// How often the person was told that the server cannot be reached, or did not answer.
    private func unanswered(_ w: World) -> Int { w.complaints.filter { [ConnectFailure.offline.message, ConnectFailure.unknown.message].contains($0) }.count }

    // MARK: 1. Pressed here, done here

    @Test func onAConnectionThatIsDeadWithoutAWordEverythingWorksAfterThreeSeconds() async throws {
        let w = try World(), mac = try await w.playing()
        w.isDead = true
        mac.pause(); await w.run(2.9)
        #expect(w.sound.isAudible) // (the server may still answer)
        await w.run(0.2)
        #expect(!w.sound.isAudible && !mac.playing && w.server.playing)
        mac.resume(); #expect(w.sound.isAudible && mac.playing) // from now on at once: what was pressed last stands
        mac.seek(50); #expect(abs(mac.place - 50) < 0.1)
        await w.run(1); mac.pause(); #expect(!w.sound.isAudible)
        await w.comeBack(40)
        check(w, "one", plays: false, "paused last")
        #expect(abs(w.server.position - 51) < 0.5 && w.complaints.isEmpty)
    }

    @Test(arguments: [0.25, 1, 2.9, 3.5, 9]) func theLastOfSeveralPressesCounts(gap: Double) async throws {
        typealias Act = @MainActor (MusicStore) -> Void
        let cases: [(String, Act, Act, Bool)] = [
            ("pause, play", { $0.pause() }, { $0.resume() }, true), ("play, pause", { $0.resume() }, { $0.pause() }, false),
            ("two seeks", { $0.seek(10) }, { $0.seek(40) }, true)]
        for (what, first, second, plays) in cases {
            let w = try World(), mac = try await w.playing()
            if what == "play, pause" { mac.pause(); await w.run(1) }
            w.isDead = true
            first(mac); await w.run(gap); second(mac); await w.run(4)
            #expect(w.sound.isAudible == plays && mac.playing == plays, "\(what), \(gap)")
            await w.comeBack(40)
            check(w, "one", plays: plays, "\(what), \(gap)")
            if what == "two seeks" { #expect(mac.place > 80, "\(gap)") }
            #expect(w.complaints.isEmpty)
        }
    }

    @Test(arguments: [1, 15.0]) func whileTheConnectionIsAwayPressesAreDoneAtOnce(away: Double) async throws {
        let w = try World(), mac = try await w.playing()
        w.breakDown()
        mac.pause(); #expect(!w.sound.isAudible && !mac.playing)
        mac.seek(50); #expect(abs(mac.place - 50) < 0.1)
        mac.resume(); #expect(w.sound.isAudible && mac.playing)
        mac.pause()
        await w.run(away); await w.comeBack(5)
        check(w, "one", plays: false); #expect(abs(w.server.position - 50) < 0.5 && w.complaints.isEmpty)
    }

    /// Who watches the store for the song, the queue or the devices hears nothing while it only plays on: the window was made anew
    /// twice a second when the position was one of the store's own changes.
    @Test func whileASongPlaysOnOnlyTheClockChanges() async throws {
        let w = try World(), mac = try await w.playing()
        await w.run(1)
        var changes = 0, ticks = 0
        let store = mac.objectWillChange.sink { changes += 1 }, clock = mac.clock.objectWillChange.sink { ticks += 1 }
        defer { store.cancel(); clock.cancel() }
        let from = mac.position
        await w.run(10)
        expect(w, changes == 0 && (18...22).contains(ticks), "\(changes) changes of the store, \(ticks) of the clock")
        #expect(abs(mac.position - from - 10) < 0.6 && mac.clock.position == mac.position)
        mac.pause(); await w.run(1); #expect(changes > 0)
    }

    // MARK: 2. What is heard here goes on

    /// The phone paused a session this device had lost, and play was pressed here since: back while the server waits, and later.
    @Test(arguments: [3, 15.0], [0.001, 0.2]) func playPressedHereStandsOverAPauseItNeverHeardOf(away: Double, lag: Double) async throws {
        let w = try World(), mac = try await w.playing()
        w.lag = lag
        w.breakDown(); w.phone("pause"); await w.run(away)
        mac.pause(); await w.run(1); mac.resume()
        let place = mac.place, stops = w.sound.stops, at = w.now
        await w.comeBack(33)
        check(w, "one", plays: true, "\(away), \(lag)")
        expect(w, w.sound.stops == stops && w.sound.moves.count == 1 && abs(mac.place - place - (w.now - at)) < 0.1, "without a gap: \(w.sound.stops - stops) stops, \(w.sound.moves)")
        #expect(w.complaints.isEmpty)
    }

    @Test func playPressedHereWithTheSongThePhoneChose() async throws {
        let w = try World(), mac = try await w.playing()
        mac.pause(); await w.run(1)
        w.breakDown(); await w.run(11); w.phone("next")
        mac.resume(); await w.run(1); #expect(w.sound.isAudible && mac.current?.id == "one")
        await w.comeBack(20)
        check(w, "two", plays: true)
    }

    /// Another device has the session paused, or had it last: what is heard here goes on, and is the session's.
    @Test(arguments: [false, true]) func playPressedHereWhileThePhoneHasItPaused(phoneLeft: Bool) async throws {
        let w = try World(), mac = try await w.playing()
        mac.pause(); await w.run(1)
        w.breakDown(); await w.run(11); w.phone("play"); await w.run(5); w.phone("pause")
        if phoneLeft { w.phoneLeaves(); #expect(w.server.activeDevice == nil) }
        mac.resume(); await w.run(1)
        let stops = w.sound.stops, place = mac.place, at = w.now
        await w.comeBack(33)
        check(w, "one", plays: true); #expect(w.server.activeDevice == World.mac && w.complaints.isEmpty)
        expect(w, w.sound.stops == stops && abs(mac.place - place - (w.now - at)) < 0.1, "a gap")
    }

    @Test func thePhonePlaysByThen() async throws {
        let w = try World(), mac = try await w.playing()
        mac.pause(); await w.run(1)
        w.breakDown(); await w.run(11); w.phone("play")
        mac.resume(); await w.run(1); #expect(w.sound.isAudible)
        await w.comeBack(5)
        #expect(!w.sound.isAudible && w.server.playing && w.server.activeDevice == World.phone)
        w.phone("pause"); await w.run(1)
        #expect(!w.sound.isAudible && !mac.playing && !w.server.playing)
    }

    @Test(arguments: [2, 15.0]) func afterASeekAloneOnlyThePlaceIsTold(away: Double) async throws {
        let w = try World(), mac = try await w.playing()
        w.breakDown(); await w.run(0.5); mac.seek(50); w.phone("pause")
        await w.run(away); await w.comeBack(10)
        expect(w, !w.sound.isAudible && !mac.playing && !w.server.playing && w.server.position > 49, "\(w.summary), \(w.server.position)")
        // Nobody paused it: it goes on.
        mac.resume(); await w.run(2); w.breakDown(); mac.seek(20)
        let at = w.now
        await w.run(away); await w.comeBack(5)
        check(w, "one", plays: true); #expect(abs(mac.place - 20 - (w.now - at)) < 0.5)
    }

    /// The phone changes the session in the very moment this device is back.
    @Test(arguments: [2, 15.0], [0, 0.1, 0.25, 0.5]) func aChangeInTheMomentOfTheReturn(away: Double, wait: Double) async throws {
        for plays in [true, false] {
            let w = try World(), mac = try await w.playing()
            if plays { mac.pause(); await w.run(1) }
            w.lag = 0.2; w.breakDown(); await w.run(0.5)
            if plays { mac.resume() } else { mac.pause() }
            await w.run(away)
            let hellos = w.sent.count
            w.hasNetwork = true; await w.run(until: { w.sent.count > hellos })
            await w.run(wait); w.phone("add", ["ids": ["three"]]); await w.run(20)
            check(w, "one", plays: plays, "\(plays), \(away), \(wait)")
            #expect(w.complaints.isEmpty)
        }
    }

    @Test func aPhoneThatKeepsSending() async throws {
        let w = try World(), mac = try await w.playing()
        mac.pause(); await w.run(1); w.breakDown(); await w.run(11); w.phone("play"); w.phone("pause")
        mac.resume()
        let stops = w.sound.stops
        w.lag = 0.2; w.hasNetwork = true
        for i in 0..<60 { await w.run(0.25); w.phone("stopAfterCurrent", ["on": i % 2 == 0]) }
        await w.run(5)
        check(w, "one", plays: true); #expect(w.sound.stops == stops)
    }

    // MARK: Pressed while the server is only just hearing of it

    /// It sounds here, the phone has the session paused, and the server has just welcomed this device.
    private func telling(lag: Double) async throws -> (World, MusicStore) {
        let w = try World(), mac = try await w.playing()
        mac.pause(); await w.run(1)
        w.breakDown(); await w.run(11); w.phone("play"); w.phone("pause")
        mac.resume(); await w.run(1)
        w.lag = lag
        let sent = w.sent.count
        w.hasNetwork = true
        let tells = await w.run(until: { w.sent.dropFirst(sent).contains { $0.message["action"] as? String == "seek" } })
        try #require(tells)
        return (w, mac)
    }

    @Test(arguments: [0, 0.5, 1, 1.5, 2, 2.5, 4]) func whatIsPressedMeanwhileComesFirst(later: Double) async throws {
        var (w, mac) = try await telling(lag: 0.8)
        await w.run(later); mac.pause(); expect(w, later > 3.2 || !w.sound.isAudible, "at once"); await w.run(12)
        check(w, "one", plays: false, "pause, \(later)")
        (w, mac) = try await telling(lag: 0.8)
        await w.run(later); mac.seek(50); await w.run(12)
        check(w, "one", plays: true, "seek, \(later)"); #expect(mac.place > 58 && mac.place < 63)
        (w, mac) = try await telling(lag: 0.8)
        await w.run(later); mac.next(); await w.run(12)
        check(w, "two", plays: true, "next, \(later)", apart: 1.7); #expect(mac.place < 13 && w.complaints.isEmpty)
    }

    @Test(arguments: [0, 0.25, 0.5, 0.75, 1], [0, 0.25]) func twoPressesMeanwhileAreDoneInTheirOrder(at: Double, gap: Double) async throws {
        var (w, mac) = try await telling(lag: 0.2)
        await w.run(at); mac.next(); await w.run(gap); mac.pause(); await w.run(6)
        check(w, "two", plays: false, "next, pause: \(at), \(gap)")
        (w, mac) = try await telling(lag: 0.2)
        await w.run(at); mac.pause(); await w.run(gap); mac.resume(); await w.run(6)
        check(w, "one", plays: true, "pause, play: \(at), \(gap)"); #expect(w.server.activeDevice == World.mac && w.complaints.isEmpty)
    }

    // MARK: 3. Dead, or only slow

    @Test func aConnectionThatNothingAnswersOnIsGivenUpAfterTenSeconds() async throws {
        let w = try World(), mac = try await w.playing()
        #expect(w.openings.count == 1)
        w.isDead = true; let at = w.now; mac.enqueue(mac.songs[2])
        await w.run(9.9); #expect(w.openings.count == 1 && mac.connected)
        await w.run(0.2); #expect(w.openings.count == 2 && !mac.connected && abs(w.openings[1] - at - 10) < 0.05)
        await w.comeBack(1); #expect(w.server.manual == 1 && w.complaints.isEmpty) // sent once more
    }

    /// Twice as long as the latest answer took.
    @Test(arguments: zip([1.75, 4, 9], [10, 16, 30.0])) func aSlowOneIsGivenMoreTime(lag: Double, patience: Double) async throws {
        let w = try World(), mac = try await w.playing()
        w.lag = lag
        for _ in 0..<4 { mac.enqueue(mac.songs[2]); await w.run(3 * 2 * lag + 5) }
        await w.comeBack(1); await w.run(until: { mac.link?.latestOpen == nil }) // (what the player said wants an answer, too)
        let opened = w.openings.count, at = w.now
        w.isDead = true; mac.enqueue(mac.songs[2])
        await w.run(until: { w.openings.count > opened }, within: 100)
        let took = (w.openings.last ?? 0) - at // (something may have been on its way still)
        expect(w, took > patience - 0.1 && took < patience + lag + 0.1, "\(lag): given up after \(took) s")
    }

    /// Other things come, and the answer does not: three times that, and no longer.
    @Test func anAnswerThatNeverComes() async throws {
        let w = try World(), mac = try await w.playing()
        w.hidden = ["ack"]; let at = w.now; mac.enqueue(mac.songs[2])
        for i in 0..<14 where w.openings.count == 1 { await w.run(2.5); w.phone("stopAfterCurrent", ["on": i % 2 == 0]) }
        #expect(w.openings.count == 2 && abs(w.openings[1] - at - 30) < 0.1)
    }

    @Test func aConnectionThatDoesNotOpenIsGivenUpAfterThirtySeconds() async throws {
        let w = try World(), mac = try await w.playing()
        w.breakDown(); w.isDead = true; w.hasNetwork = true
        await w.run(1.1); #expect(w.openings.count == 2)
        await w.run(29); #expect(w.openings.count == 2)
        await w.run(4); #expect(w.openings.count == 3 && !mac.connected)
    }

    @Test(arguments: [1.75, 2.5, 4, 6, 9]) func aSlowConnectionIsKeptAndWhatIsPressedIsDone(lag: Double) async throws {
        let w = try World(), mac = try await w.playing()
        w.lag = lag
        mac.pause(); await w.run(3.1); #expect(!w.sound.isAudible, "paused after 3 s, \(lag)")
        await w.run(60); check(w, "one", plays: false, "pause, \(lag)")
        mac.resume(); await w.run(3.1); #expect(w.sound.isAudible)
        await w.run(20); #expect(w.sound.isAudible)
        mac.seek(20); await w.run(25)
        expect(w, w.sound.isAudible && mac.place > 38 && mac.place < 48, "sought, \(lag): \(mac.place)")
        #expect(w.openings.count <= (lag < 5 ? 1 : 3) && w.complaints.isEmpty, "\(lag): \(w.openings.count) connections, \(w.complaints)")
    }

    // MARK: 4. A command without an answer

    /// However quick the connection is: what this device says over the new one does not count.
    @Test(arguments: [0.001, 0.005, 0.015, 0.04, 0.15], [0, 0.017, 0.035]) func itIsDoneOnTheNewConnection(lag: Double, phase: Double) async throws {
        typealias Act = @MainActor (World) -> Void
        let album = ["three", "one"]
        let cases: [(String, Act, Act, String, Bool)] = [
            ("next", { $0.store.next() }, { _ in }, "two", true), ("album", { $0.album(album) }, { _ in }, "three", true),
            ("next, pause", { $0.store.next() }, { $0.store.pause() }, "two", false), ("pause, album", { $0.store.pause() }, { $0.album(album) }, "three", true),
            ("album, seek", { $0.album(album) }, { $0.store.seek(70) }, "three", true),
            ("next, paused by the system", { $0.store.next() }, { $0.store.systemWillSleep() }, "two", false)]
        for (what, first, second, song, plays) in cases {
            let w = try World(); try await w.playing()
            w.lag = lag; await w.run(1); w.isDead = true; await w.run(phase)
            first(w); await w.run(0.3); second(w); await w.run(2)
            w.isDead = false; await w.run(15)
            check(w, song, plays: plays, "\(what), \(lag), \(phase)")
            #expect(w.store.place < 20 && w.complaints.isEmpty, "\(what), \(lag), \(phase): \(w.complaints)")
        }
        let w = try World(), mac = try await w.playing()
        w.lag = lag; w.isDead = true; mac.enqueue(mac.songs[2]); await w.run(2); w.isDead = false; await w.run(15)
        #expect(w.server.manual == 1 && w.complaints.isEmpty)
    }

    /// The phone plays, or nobody does; here a command gets no answer.
    private func elsewhere(plays: Bool) async throws -> (World, MusicStore) {
        let w = try World(), mac = try await w.playing()
        w.phone("transfer", ["to": World.phone, "play": plays]); await w.run(1)
        #expect(!w.sound.isAudible)
        return (w, mac)
    }

    @Test func nothingIsDoneTwiceAndNoLaterPressUndone() async throws {
        // The server did it, and only the answer is lost.
        var (w, mac) = try await elsewhere(plays: true)
        w.isDeaf = true; mac.pause(); await w.run(4); #expect(!w.server.playing); w.phone("play"); await w.run(1)
        await w.comeBack(20); #expect(w.server.playing, "the phone played again")
        #expect(w.complaints == [ConnectFailure.unknown.message])

        (w, mac) = try await elsewhere(plays: true)
        w.isDeaf = true; mac.next(); await w.run(5); await w.comeBack(20)
        expect(w, w.server.track == "two", "next, twice: \(w.server.track ?? "none")")

        // The two clocks have drifted apart since the server last said its own.
        for off in [-5.0, -1, 5] {
            (w, mac) = try await elsewhere(plays: true)
            w.serverClock = off; w.isDeaf = true; mac.next(); await w.run(5); await w.comeBack(20)
            expect(w, w.server.track == "two", "next, twice, the clock off by \(off): \(w.server.track ?? "none")")
        }

        (w, mac) = try await elsewhere(plays: true)
        let play = w.server.play
        w.isDeaf = true; w.album(["three"]); await w.run(5); await w.comeBack(20)
        #expect(w.server.track == "three" && w.server.play == play + 1 && w.complaints.isEmpty) // (that it was done can be seen)

        // The phone starts something else meanwhile.
        (w, mac) = try await elsewhere(plays: true)
        w.isDead = true; w.album(["three"]); await w.run(5)
        w.phone("playContext", ["context": ["kind": "album", "id": "p", "label": "p"], "ids": ["two"]]); await w.comeBack(20)
        #expect(w.server.track == "two")

        // Two albums: the last one.
        for gap in [0.25, 1, 5, 9] {
            (w, mac) = try await elsewhere(plays: false)
            w.phoneLeaves(); w.isDead = true; w.album(["one"]); await w.run(gap); w.album(["two", "three"]); await w.run(0.5); await w.comeBack(20)
            check(w, "two", plays: true, "two albums, \(gap)")
        }
        // Twice `next` is two songs further.
        (w, mac) = try await elsewhere(plays: true)
        w.isDead = true; mac.next(); mac.next(); await w.run(5); await w.comeBack(20)
        #expect(w.server.track == "three" && w.complaints.isEmpty)
    }

    /// Done to the queue or the devices, and only the answer is lost: the session shows it. It is not done twice, and nobody is told
    /// that the server did not answer.
    @Test(arguments: ["add", "remove", "clear", "stop after this song", "transfer"]) func whatWasDoneIsSeen(what: String) async throws {
        let w = try World(), mac = try await w.playing()
        w.phone("add", ["ids": ["one", "three"]]); await w.run(1)
        let first = try #require(mac.queueEntries.first { $0.manual })
        w.isDeaf = true
        switch what {
        case "add": mac.enqueue(mac.songs[1])
        case "remove": mac.remove(first)
        case "clear": mac.clearQueue(manual: true)
        case "transfer": mac.transfer(to: World.phone)
        default: mac.setStopAfterCurrent(true)
        }
        await w.run(5); await w.comeBack(20)
        let queued = ["add": 3, "remove": 1, "clear": 0][what] ?? 2
        expect(w, w.server.manual == queued && w.complaints.isEmpty, "\(what): \(w.server.manual) queued, \(w.complaints)")
        #expect(mac.stopAfterCurrent == (what == "stop after this song") && w.server.activeDevice == (what == "transfer" ? World.phone : World.mac))
    }

    @Test func pausedWithoutAnAnswerThenASong() async throws {
        for what in ["album", "next"] {
            let w = try World(), mac = try await w.playing()
            w.isDeaf = true; mac.pause(); await w.run(4); #expect(!w.sound.isAudible)
            if what == "album" { w.album(["three"]) } else { mac.next() }
            await w.run(1); w.breakDown(); await w.comeBack(20)
            check(w, what == "album" ? "three" : "two", plays: true, what)
        }
    }

    /// For longer than 3 s: not done later, and said.
    @Test func forLongerItIsSaidAndNotDoneLater() async throws {
        func start(_ songs: [String] = World.songs, deaf: Bool = false) async throws -> (World, MusicStore) {
            let w = try World(), mac = try await w.playing(songs)
            if deaf { w.isDeaf = true } else { w.isDead = true }
            mac.next(); await w.run(30)
            #expect(w.complaints == [ConnectFailure.offline.message])
            return (w, mac)
        }
        var (w, _) = try await start()
        await w.comeBack(5); check(w, "one", plays: true, "nobody did anything")
        (w, _) = try await start()
        w.phone("pause"); await w.comeBack(5); check(w, "one", plays: false, "paused on the phone")
        (w, _) = try await start()
        w.phone("playContext", ["context": ["kind": "album", "id": "p", "label": "p"], "ids": ["three"]]); w.phone("pause")
        await w.comeBack(5); expect(w, w.server.track == "three" && !w.server.playing && !w.sound.isAudible, "the phone's own album, paused: \(w.summary)")
        (w, _) = try await start(deaf: true)
        await w.comeBack(5); check(w, "two", plays: true, "done, and unheard")
        (w, _) = try await start(["three"], deaf: true)
        await w.comeBack(5); #expect(!w.server.playing && !w.sound.isAudible, "the end of the list, unheard")
    }

    @Test(arguments: [0.1, 0.2, 0.3, 0.5, 0.7], [0.001, 0.04]) func nextAndThenPauseDuringAShortLoss(gap: Double, lag: Double) async throws {
        for away in [0.02, 0.33, 1.01] {
            let w = try World(), mac = try await w.playing()
            w.lag = lag; w.breakDown(); await w.run(0.1)
            mac.next(); await w.run(gap); mac.pause(); await w.run(away)
            await w.comeBack(5)
            if !w.complaints.isEmpty { continue } // (away for more than 3 s)
            check(w, "two", plays: false, "\(gap), \(away), \(lag)")
        }
    }

    // MARK: 5. The end of a song

    /// It ends about when this device is back, with something pressed that the server does not know yet.
    @Test(arguments: ["stop", "last", "one", "next"], [0.04, 0.1, 0.3]) func aSongThatEndsAsTheConnectionReturnsIsToldOnce(what: String, lag: Double) async throws {
        for step in 0...20 {
            let rest = Double(step) * 0.15, when = "\(what), \(lag), \(rest)"
            let w = try World(), mac = try await w.playing(what == "last" ? ["three"] : World.songs)
            if what == "stop" { mac.setStopAfterCurrent(true) }
            if what == "one" { mac.setPlaybackOrder(.repeatOne) }
            await w.run(0.5); mac.pause(); await w.run(0.5)
            w.lag = lag; w.breakDown(); await w.run(1); mac.resume(); mac.seek(World.length - 1 - rest); await w.run(1)
            let play = w.server.play
            w.hasNetwork = true; await w.run(lag * 8 + rest + 5)
            switch what {
            case "one": expect(w, w.server.play - play == 1 && w.server.playing && w.sound.isAudible, "\(when): \(w.server.play - play) plays further, \(w.summary)")
            case "next": check(w, "two", plays: true, when); #expect(w.server.play - play == 1, "\(when)")
            default:
                expect(w, !w.server.playing && !mac.playing && !w.sound.isAudible, "\(when): \(w.summary)")
                mac.resume(); await w.run(3)
                expect(w, w.server.playing && w.sound.isAudible, "\(when), play again: \(w.summary)")
            }
        }
    }

    @Test(arguments: [0.5, 1.5, 2.5, 3.5]) func itEndsWhileTheServerIsToldThatItPlaysHere(before: Double) async throws {
        let w = try World(), mac = try await w.playing(at: 98 - before)
        mac.pause(); await w.run(1)
        w.breakDown(); await w.run(11); w.phone("play"); w.phone("pause")
        w.lag = 1; mac.resume(); w.hasNetwork = true; await w.run(30)
        check(w, "two", plays: true, "\(before)", apart: 2.5)
    }

    /// Paused after the song ended during the loss: the next one, which this device went on to, waits; so does the one the
    /// session goes on to when nothing was loaded ahead.
    @Test(arguments: [1, 20.0], [true, false]) func aPauseAfterTheEndHoldsTheNextSong(away: Double, isAhead: Bool) async throws {
        let w = try World(), mac = try await w.playing(at: 90)
        if !isAhead { mac.streams.preload(nil) }
        w.breakDown(); await w.run(12)
        #expect(mac.current?.id == (isAhead ? "two" : "one") && w.sound.isAudible == isAhead)
        mac.pause(); #expect(!w.sound.isAudible)
        await w.run(away); await w.comeBack(10)
        check(w, "two", plays: false, "\(away), \(isAhead)")
        mac.resume(); await w.run(2); check(w, "two", plays: true); #expect(w.complaints.isEmpty)
    }
    /// The same, pressed between the end and the answer of the server to it.
    @Test(arguments: [0.05, 0.3, 1]) func aPauseBeforeTheSessionHasTheNextSong(lag: Double) async throws {
        let w = try World(), mac = try await w.playing(at: 90)
        w.lag = lag; await w.run(until: { mac.ended != nil }); mac.pause(); await w.run(10)
        check(w, "two", plays: false, "\(lag)")
    }
    /// What this device went on to by itself is paused, sought and gone on with like any other, and the session hears of it.
    @Test(arguments: [2, 20.0]) func whatIsPressedInTheSongItWentOnToByItself(away: Double) async throws {
        let w = try World(), mac = try await w.playing(at: 90)
        w.breakDown(); await w.run(12); #expect(mac.current?.id == "two")
        mac.seek(50); mac.pause(); await w.run(1); mac.resume(); await w.run(away)
        let stops = w.sound.stops, moves = w.sound.moves.count
        await w.comeBack(10)
        check(w, "two", plays: true, "\(away)"); #expect(abs(mac.place - 50) > away)
        expect(w, w.sound.stops == stops && w.sound.moves.count == moves, "a gap, or a jump: \(w.sound.moves)")
        // The rest of the songs: each is told, and then they are over there, too.
        w.breakDown(); mac.seek(99); await w.run(3); #expect(mac.current?.id == "three" && w.sound.isAudible)
        mac.seek(99); await w.run(3); #expect(mac.unsaid.count == 2 && !w.sound.isAudible)
        await w.comeBack(5); expect(w, w.server.track == "three" && !w.server.playing && !w.sound.isAudible && mac.unsaid.isEmpty, w.summary)
    }

    @Test(arguments: [false, true]) func theSongsAreOverAndPlayBeginsTheLastOneAgain(restarts: Bool) async throws {
        let w = try World(), mac = try await w.playing(["three"], at: 95)
        await w.run(8); #expect(!w.server.playing && !mac.playing && !w.sound.isAudible)
        if restarts { w.restart() } else { w.breakDown() }
        await w.run(2); await w.comeBack(5)
        #expect(!w.server.playing && !w.sound.isAudible)
        mac.resume(); await w.run(3); check(w, "three", plays: true); #expect(mac.place < 5)
        // Over while the connection is away, and played again there.
        if restarts { w.restart() } else { w.breakDown() }
        mac.seek(99); await w.run(3); #expect(!w.sound.isAudible && !mac.playing)
        mac.resume(); await w.run(2); #expect(w.sound.isAudible && mac.place < 3)
        await w.comeBack(5); check(w, "three", plays: true); #expect(w.complaints.isEmpty)
    }

    // MARK: 6. A place in a song that still loads

    @Test(arguments: [0.001, 0.2, 1], [0, 0.1, 0.25, 0.5]) func aPlaceSoughtWhileTheSongLoadsIsGoneTo(lag: Double, gap: Double) async throws {
        let w = try World(), mac = try await w.playing()
        w.sound.loading = 2; w.lag = lag
        w.album(["two"]); await w.run(2 * lag + 0.001 + gap); mac.seek(60); await w.run(8 + 4 * lag) // (the answer is there: before it, the place is one in the old song)
        check(w, "two", plays: true, "\(lag), \(gap)", apart: 1.5 + lag); #expect(mac.place > 60 && mac.place < 72, "\(lag), \(gap)")
        // Its clock goes on while it loads: that is no jump.
        let moves = w.sound.moves.count
        w.album(["three"]); await w.run(0.5); w.phone("add", ["ids": ["one"]]); await w.run(8 + 4 * lag)
        expect(w, w.sound.moves.count == moves && mac.place < 9, "\(lag): \(w.sound.moves)")
    }

    /// Paused when it was about to end, here or on the phone, and over before the answer: the server hears of the pause, then of the
    /// end, and goes on to the next song. That one waits, at its beginning, whatever it is.
    @Test(arguments: [0.005, 0.015, 0.2, 0.7, 1.4], [true, false]) func aPauseJustBeforeTheEndHoldsTheNextSong(lag: Double, here: Bool) async throws {
        for order in [PlaybackOrder.default, .repeatAll, .repeatOne, .random, .shuffleTracks] {
            let w = try World(), mac = try await w.playing(), when = "\(order), \(lag), \(here)"
            mac.setPlaybackOrder(order); await w.run(1)
            let play = w.server.play
            w.lag = lag; mac.seek(99) // (it is over 1 s after the answer)
            if here { await w.run(1 + lag); mac.pause() } else { await w.run(1 + 1.5 * lag); w.phone("pause") }
            await w.run(10)
            let known: [PlaybackOrder: String] = [.default: "two", .repeatAll: "two", .repeatOne: "one"], song = known[order] ?? w.server.track ?? "none"
            check(w, song, plays: false, when)
            expect(w, w.server.play == play + 1 && w.server.position <= 2 * lag + 0.1 && w.complaints.isEmpty, "\(when): \(w.server.play - play) plays further, \(w.complaints)")
            mac.resume(); await w.run(5); check(w, song, plays: true, when, apart: 1 + 2 * lag)
        }
    }

    /// The phone paused it just before the end, and then presses something when the next song has begun all the same. That song is
    /// held here, but what the phone did since stands.
    @Test(arguments: ["next", "play"], [0.4, 0.8, 1.2, 1.6, 2, 3]) func whatThePhonePressesAfterThatStands(second: String, later: Double) async throws {
        let w = try World(), mac = try await w.playing()
        mac.setPlaybackOrder(.repeatAll); await w.run(1)
        w.lag = 0.7; mac.seek(98); await w.run(1.5)
        await w.run(until: { w.sound.position >= 99.4 || mac.ended != nil }); w.phone("pause")
        await w.run(until: { w.server.track == "two" }, within: 10); await w.run(later); w.phone(second)
        let song = w.server.track ?? "none"
        await w.run(12); check(w, song, plays: true, "\(second), \(later)", apart: 2.5)
    }

    /// The next song was asked for after that pause: it plays.
    @Test(arguments: [0.005, 0.015, 0.2, 0.7, 1.4], [0.25, 0.75, 1.25, 2.5]) func anotherSongAfterAPauseJustBeforeTheEnd(lag: Double, later: Double) async throws {
        let w = try World(), mac = try await w.playing()
        w.lag = lag; mac.seek(99); await w.run(1 + lag); mac.pause(); await w.run(later * lag); mac.next(); await w.run(15)
        check(w, w.server.track ?? "none", plays: true, "\(lag), \(later)", apart: 1 + 2 * lag); #expect(w.server.track != "one" && w.complaints.isEmpty)
    }

    /// Nothing was pressed, and the connection is dead without a word: that is seen when the session does not go on after the end.
    @Test(arguments: [true, false]) func aSongThatEndsOnADeadConnection(hears: Bool) async throws {
        let w = try World(), mac = try await w.playing(at: 95), opened = w.openings.count
        if hears { w.isDeaf = true } else { w.isDead = true }
        await w.run(10); expect(w, w.sound.isAudible && w.openings.count == opened, "the next one sounds")
        await w.run(10); expect(w, w.openings.count == opened + 1 && w.sound.isAudible && mac.current?.id == "two", "another connection")
        await w.comeBack(5); check(w, "two", plays: true, "\(hears)"); #expect(w.sound.stops == 0 && w.complaints.isEmpty)
    }

    /// Paused elsewhere when it was about to end, and over here before that arrived; then the connection is gone, with what was
    /// said of the end (`arrives`: the server had heard it). Play goes on with the next song.
    @Test(arguments: [true, false], [3, 15.0]) func playAfterASongThatWasPausedAtItsEnd(arrives: Bool, away: Double) async throws {
        let w = try World(), mac = try await w.playing()
        w.lag = 0.5; mac.seek(99); await w.run(1.7); w.phone("pause"); await w.run(arrives ? 1 : 0.7)
        expect(w, mac.ended != nil && mac.state?.playing == false && !w.sound.isAudible, "it is over, and paused")
        w.breakDown(); await w.run(0.2); #expect(!w.sound.isAudible)
        mac.resume(); await w.run(0.1); expect(w, w.sound.isAudible && mac.current?.id == "two", "play")
        await w.run(away); await w.comeBack(5); check(w, "two", plays: true, "\(arrives), \(away)")
    }

    /// Signed out, or another window is this device now, while the server is told what was pressed: whoever waits gets an answer.
    @Test(arguments: ["signed out", "replaced", "waiting for a connection"]) func nobodyIsLeftWaiting(why: String) async throws {
        let w = try World(), mac = try await w.playing()
        var answers = 0
        w.lag = 0.7; w.breakDown(); mac.pause(); mac.seek(50)
        if why != "waiting for a connection" { await w.comeBack(); #expect(mac.presses.isTelling) }
        w.album(["three"]) { _ in answers += 1 }
        mac.command("add", with: { ["ids": ["one"]] }) { _ in answers += 1 }
        await w.run(0.1); #expect(answers == 0)
        if why == "replaced" { w.replace() } else { mac.close() }
        await w.run(5)
        expect(w, answers == 2 && mac.line.isEmpty && mac.untilTold.isEmpty && !mac.presses.isTelling && !w.sound.isAudible, "\(why): \(answers) answers")
    }

    // MARK: 7. The system's keys

    /// Play and pause of the keyboard, a headset or the Now Playing controls, one soon after the other: the last one counts,
    /// though the answer to the first has not changed what is shown yet. (SystemMediaControls calls these.)
    @Test(arguments: [0.05, 0.6]) func theSystemsKeysCountLikeTheWindow(lag: Double) async throws {
        let w = try World(), mac = try await w.playing()
        w.lag = lag
        mac.pause(); await w.run(0.01); #expect(mac.playing); mac.resume(); await w.run(5); check(w, "one", plays: true, apart: 1.5)
        mac.pause(); await w.run(5); mac.resume(); await w.run(0.01); mac.pause(); await w.run(5); check(w, "one", plays: false)
    }
    /// Paused by the system, not in this app: done already, and it counts like a pause pressed here.
    @Test(arguments: ["there", "dead", "away"]) func pausedByTheSystem(connection: String) async throws {
        let w = try World(), mac = try await w.playing()
        if connection == "dead" { w.isDead = true }
        if connection == "away" { w.breakDown() }
        mac.systemWillSleep(); #expect(!w.sound.isAudible && !mac.playing)
        w.phone("add", ["ids": ["three"]]) // (what was reported is refused, then)
        await w.run(3); await w.comeBack(20); check(w, "one", plays: false, connection)
        mac.systemDidWake(); await w.run(5); check(w, "one", plays: false, connection); #expect(w.complaints.isEmpty)
    }

    /// Another window is this device now: the pause key does not take that back, when nothing plays here. Play does.
    @Test func thePauseKeyInAnAppThatWasReplaced() async throws {
        let w = try World(), mac = try await w.playing()
        w.replace(); await w.run(2)
        let opened = w.openings.count
        mac.pause(); await w.run(5)
        expect(w, w.openings.count == opened && !mac.connected, "it takes it back")
        mac.resume(); await w.run(5); check(w, "one", plays: true)
    }

    /// The phone takes the music as this computer falls asleep: it keeps it.
    @Test(arguments: [0.2, 0.7], [0, 0.5, 1, 1.5]) func asleepJustAsThePhoneTakesTheMusic(lag: Double, after: Double) async throws {
        let w = try World(), mac = try await w.playing()
        w.lag = lag; w.phone("transfer", ["to": World.phone]); await w.run(after * lag)
        mac.systemWillSleep(); await w.run(5)
        expect(w, w.server.playing && w.server.activeDevice == World.phone && !w.sound.isAudible, "\(lag), \(after): \(w.summary)")
    }

    /// Something was pressed just before, and the server hears of it or not: after the sleep nothing sounds by itself.
    @Test(arguments: [0.001, 0.2, 0.7], [0, 0.05, 0.5]) func nothingSoundsAfterASleep(lag: Double, gap: Double) async throws {
        for what in ["next", "play", "album"] {
            for asleep in [1, 30, 3600.0] {
                let w = try World(), mac = try await w.playing()
                if what == "play" { mac.pause(); await w.run(1) }
                w.lag = lag
                switch what {
                case "next": mac.next()
                case "play": mac.resume()
                default: w.album(["three"])
                }
                await w.run(gap); await w.sleep(asleep); mac.systemDidWake(); await w.run(20)
                expect(w, !w.server.playing && !w.sound.isAudible && !mac.playing, "\(what), \(lag), \(gap), \(asleep): \(w.summary)")
            }
        }
    }

    // MARK: 8. No jump

    @Test(arguments: [0.001, 0.2, 0.9, 1.9], [2, 15.0]) func itDoesNotJumpWhenItIsBack(lag: Double, away: Double) async throws {
        for restarts in [false, true] {
            let w = try World(), mac = try await w.playing()
            w.lag = lag; await w.run(1)
            let place = mac.place, at = w.now, moves = w.sound.moves.count
            if restarts { w.restart() } else { w.breakDown() }
            await w.run(away); await w.comeBack(20)
            check(w, "one", plays: true, "\(lag), \(away), \(restarts)", apart: 1 + 2 * lag)
            expect(w, w.sound.stops == 0 && w.sound.moves.count == moves && abs(mac.place - place - (w.now - at)) < 0.1, "\(lag), \(away), \(restarts): \(w.sound.stops) stops, \(w.sound.moves)")
        }
    }

    // MARK: 9. It stops here by itself (rule T9)

    /// Play was pressed here, there was no data, and after a while it says that it stopped here: with that the play is over. When the
    /// server is back, long after, nothing sounds, and where the phone left it stays. Pressed again it plays.
    @Test(arguments: [true, false], ["", "there", "gone"]) func aPlayEndsWithStoppedHere(isNoticed: Bool, phone: String) async throws {
        let w = try World(), mac = try await w.playing(), when = "\(isNoticed), \(phone)"
        w.buffer = 0; w.feed(); mac.pause(); await w.run(1)
        if isNoticed { w.breakDown() } else { w.isDead = true }
        await w.run(0.5); mac.resume(); await w.run(25)
        expect(w, mac.trouble?.gone == true && !mac.playing && !w.complaints.isEmpty, "\(when): it says so")
        await w.run(600)
        if !phone.isEmpty {
            w.phone("transfer", ["to": World.phone, "play": true]); await w.run(20); w.phone("pause")
            if phone == "gone" { w.phoneLeaves() }
        }
        let before = w.server
        await w.comeBack(600)
        let after = w.server
        expect(w, !after.playing && !w.sound.isAudible && !mac.playing && after.place == before.place && (phone.isEmpty || after.activeDevice == before.activeDevice),
               "\(when): \(w.summary), \(before) and \(after)")
        mac.resume(); await w.run(3)
        if phone == "there" { expect(w, w.server.playing && w.server.activeDevice == World.phone && !w.sound.isAudible, "\(when): \(w.summary)") }
        else { check(w, "one", plays: true, when) }
    }
    /// A place that was sought stands all the same.
    @Test func aSeekStandsWhenItStopsHere() async throws {
        let w = try World(), mac = try await w.playing()
        w.buffer = 0; w.feed(); mac.pause(); await w.run(1)
        w.breakDown(); mac.resume(); mac.seek(50); await w.run(90); #expect(mac.trouble?.gone == true)
        await w.comeBack(10); check(w, "one", plays: false); #expect(abs(w.server.position - 50) < 0.5)
    }

    /// The next song was asked for, and the server did it, unheard; it has stopped there since, because this device was away. It
    /// plays when the old one still sounds here. When that has stopped, or was over, nothing begins by itself.
    @Test(arguments: ["sounds", "has stopped", "is over"]) func theNextSongUnheardAndTheOldOne(old: String) async throws {
        let w = try World(), mac = try await w.playing()
        if old == "has stopped" { w.buffer = 0; w.feed() }
        w.isDeaf = true; mac.next(); await w.run(1)
        if old == "is over" { mac.streams.preload(nil) }
        w.breakDown(); await w.run(old == "sounds" ? 30 : 300)
        expect(w, w.sound.isAudible == (old == "sounds") && mac.current?.id == "one", "the old one \(old): \(w.summary)")
        await w.comeBack(30)
        if old == "sounds" { check(w, "two", plays: true, old); return }
        expect(w, w.server.track == "two" && !w.server.playing && !w.sound.isAudible && !mac.playing, "the old one \(old): \(w.summary)")
        mac.resume(); await w.run(3); check(w, "two", plays: true, old)
    }
    /// And a place that was sought in the old one is none in the new one.
    @Test(arguments: [true, false]) func aSeekInTheOldSongIsNotForTheNewOne(paused: Bool) async throws {
        let w = try World(), mac = try await w.playing()
        w.isDeaf = true; mac.next(); await w.run(0.5); w.breakDown()
        if paused { mac.pause() }
        mac.seek(50); await w.run(0.5); await w.comeBack(5)
        check(w, "two", plays: !paused, "\(paused)"); expect(w, w.server.position < 10, "at \(w.server.position)")
    }

    /// The output goes when the server is only just hearing of the play that was pressed before.
    @Test func itStopsWhileTheServerIsTold() async throws {
        for step in 0...20 {
            let wait = Double(step) * 0.25
            let w = try World(), mac = try await w.playing()
            mac.pause(); await w.run(1); w.lag = 0.5
            w.breakDown(); mac.resume(); await w.run(1); w.hasNetwork = true; await w.run(wait)
            mac.outputLost("耳机"); await w.run(20)
            check(w, "one", plays: false, "\(wait)"); #expect(mac.trouble != nil, "\(wait)")
            mac.resume(); await w.run(5); check(w, "one", plays: true, "\(wait), again", apart: 2)
        }
    }
    /// The output goes when another song was just asked for: that one waits, whoever does something to the queue, or seeks, meanwhile.
    @Test(arguments: [0.2, 0.7], ["next", "album", "next, seek", "next, add"]) func theOutputGoesWhenASongWasAskedFor(lag: Double, what: String) async throws {
        for gap in [0, 0.1] {
            let w = try World(), mac = try await w.playing()
            w.lag = lag
            if what == "album" { w.album(["three"]) } else { mac.next() }
            await w.run(gap); mac.outputLost("耳机")
            if what == "next, seek" { mac.seek(30) }
            if what == "next, add" { await w.run(2 * lag + 0.05 - gap); w.phone("add", ["ids": ["one"]]) }
            await w.run(10)
            check(w, what == "album" ? "three" : "two", plays: false, "\(what), \(lag), \(gap)")
            expect(w, w.sound.stops == 1, "\(what), \(lag), \(gap): it sounded")
        }
    }
    /// It stopped here, and somebody presses play on the phone: tried again, and what the phone does later is followed.
    @Test(arguments: ["the output", "the server"]) func playOnThePhoneAfterItStoppedHere(gone: String) async throws {
        let w = try World(), mac = try await w.playing()
        if gone == "the output" { mac.outputLost("耳机"); await w.run(5) }
        else { w.buffer = 0; w.feed(); w.isDead = true; await w.run(35); #expect(mac.trouble?.gone == true); await w.comeBack(5) }
        check(w, "one", plays: false, gone)
        w.phone("play"); await w.run(5); check(w, "one", plays: true, gone)
        w.buffer = .infinity; w.breakDown(); await w.run(2); w.phone("next"); await w.comeBack(5); check(w, "two", plays: true, gone)
    }

    /// The next song was asked for, the output went, and the song is being held. A pause that is pressed now is the person's own: it
    /// stands although the connection breaks before the answer. So does a play; and when nothing is pressed, nothing sounds.
    @Test(arguments: ["nothing", "pause", "play"], [0.2, 0.7]) func aPressWhileTheNextSongIsHeld(what: String, lag: Double) async throws {
        for gap in [0, 0.5, 1.5] {
            for away in [0.2, 5, 30] {
                let w = try World(), mac = try await w.playing(), when = "\(what), \(lag), \(gap), \(away)"
                w.lag = lag; mac.next(); await w.run(0.1); mac.outputLost("耳机")
                let isHeld = await w.run(until: { mac.presses.isTelling }, within: 10)
                expect(w, isHeld, "\(when): it is held")
                await w.run(gap * lag)
                if what == "pause" { mac.pause() }
                if what == "play" { mac.resume() }
                await w.run(0.05); w.breakDown(); await w.run(away); await w.comeBack(12)
                if what == "play" { check(w, "two", plays: true, when, apart: 1 + 2 * lag) }
                else { expect(w, w.server.track == "two" && !w.server.playing && !w.sound.isAudible && !mac.playing, "\(when): \(w.summary)") }
            }
        }
    }

    /// It stopped here long ago, and nothing was pressed here since. What the phone presses while the connection is gone for a
    /// moment is followed.
    @Test(arguments: ["the output", "a sleep", "a sleep while it played"], ["next", "album", "play", "next, after it was there"])
    func whatThePhonePressesLongAfterItStoppedHere(why: String, what: String) async throws {
        let w = try World(), mac = try await w.playing()
        if why == "the output" { mac.outputLost("耳机") }
        else {
            if why == "a sleep" { mac.pause(); await w.run(1) }
            await w.sleep(5); mac.systemDidWake()
        }
        await w.run(600)
        if what == "next, after it was there" {
            w.phone("transfer", ["to": World.phone, "play": true]); await w.run(5); w.phone("transfer", ["to": World.mac, "play": false]); await w.run(5)
        }
        w.breakDown(); await w.run(1)
        if what == "album" { w.phone("playContext", ["context": ["kind": "album", "id": "p", "label": "p"], "ids": ["two", "three"]]) }
        else { w.phone(what == "play" ? "play" : "next") }
        await w.comeBack(8); check(w, what == "play" ? "one" : "two", plays: true, "\(why), \(what)", apart: 2)
    }

    /// A place that was sought while the connection was away stands when the output goes after it, also when the connection breaks
    /// once more while the server is told (`twice`).
    @Test(arguments: ["pause, play, seek", "seek", "play, seek"], [0.5, 2, 5, 8, 12, 30]) func aSeekStandsWhenTheOutputGoesAfterIt(what: String, away: Double) async throws {
        for (lag, twice) in [(0.001, false), (0.2, false), (0.2, true)] {
            let w = try World(), mac = try await w.playing(), when = "\(what), \(away), \(lag), \(twice)"
            w.lag = lag
            if what == "play, seek" { mac.pause(); await w.run(2) }
            w.breakDown(); await w.run(0.2)
            if what == "pause, play, seek" { mac.pause() }
            if what != "seek" { mac.resume() }
            mac.seek(50); await w.run(0.1); mac.outputLost("耳机"); await w.run(away)
            if twice { await w.comeBack(1.5 * lag); w.breakDown(); await w.run(1) }
            await w.comeBack(8); check(w, "one", plays: false, when)
            expect(w, abs(w.server.position - 50) < 0.2 + 2 * lag, "\(when): at \(w.server.position)")
        }
    }

    /// Paused just before the end, here or on the phone, or the output goes just after it; play is pressed then, and a stall of the
    /// network brings the server the end and the play at once. The play changes nothing there, and stands here.
    @Test(arguments: ["here", "on the phone", "the output"]) func playArrivesWithTheEnd(why: String) async throws {
        for (stall, gap) in [(0.2, 0.05), (0.5, 0.1), (0.5, 0.45), (1.0, 0.8)] {
            for order in [PlaybackOrder.default, .repeatAll, .repeatOne, .random] {
                let w = try World(), mac = try await w.playing(), when = "\(why), \(stall), \(gap), \(order)"
                mac.setPlaybackOrder(order); await w.run(1); mac.seek(97); await w.run(1); w.lag = 0.015
                await w.run(World.length - w.sound.position - 0.02); w.lag = stall
                if why == "here" { mac.pause() }
                if why == "on the phone" { w.phone("pause") }
                await w.run(0.03); expect(w, mac.ended != nil, "\(when): it is over")
                if why == "the output" { mac.outputLost("耳机") }
                await w.run(gap); w.lag = 0.015; mac.resume(); await w.run(20)
                check(w, w.server.track ?? "none", plays: true, when, apart: 2)
            }
        }
    }

    /// The next song was done unheard, and the session stopped at it before this device noticed the loss: it plays when the old one
    /// still sounded here. When that was paused nothing begins by itself, and it is said.
    @Test(arguments: [true, false], ["next", "album"]) func theNextSongUnheardWithinThreeSeconds(sounds: Bool, what: String) async throws {
        let w = try World(), mac = try await w.playing()
        if !sounds { mac.pause(); await w.run(1) }
        w.lag = 3.6; mac.setPlaybackOrder(.repeatAll); await w.run(12) // (so slow a connection is given more than 10 s)
        w.isDeaf = true
        if what == "next" { mac.next() } else { w.album(["two"]) }
        await w.run(3.7); w.lag = 0.001; w.vanish(); w.isDeaf = false; await w.run(25)
        if sounds { check(w, "two", plays: true, what); return }
        expect(w, w.server.track == "two" && !w.server.playing && !w.sound.isAudible && !mac.playing && !w.complaints.isEmpty, "\(what): \(w.summary), \(w.complaints)")
        mac.resume(); await w.run(3); check(w, "two", plays: true, what)
    }

    /// Somebody keeps changing the queue while the next song is held: that is not tried for ever.
    @Test(arguments: [0.2, 0.7]) func theQueueKeepsChangingWhileTheNextSongIsHeld(lag: Double) async throws {
        let w = try World(), mac = try await w.playing()
        w.lag = lag; mac.next(); await w.run(0.1); mac.outputLost("耳机")
        for _ in 0..<40 { await w.run(1.4 * lag); w.phone("add", ["ids": ["three"]]) }
        let pauses = w.sent.filter { $0.message["action"] as? String == "pause" }.count
        check(w, "two", plays: false); expect(w, pauses == 6 && w.sound.stops == 1, "\(pauses) pauses")
    }

    /// The output goes while the server is only just hearing of a play, and the phone presses something in the same moment: with the
    /// play over, the session is followed all the same.
    @Test(arguments: ["next", "album", "pause"], [0.5, 1]) func theSessionIsFollowedAfterAPlayThatEnded(what: String, gap: Double) async throws {
        for step in stride(from: 8, through: 20, by: 2) {
            let w = try World(), mac = try await w.playing(), when = "\(what), \(gap), \(step)"
            mac.pause(); await w.run(1); w.lag = 0.5
            w.breakDown(); mac.resume(); await w.run(1); w.hasNetwork = true; await w.run(Double(step) * 0.25)
            if what == "album" { w.phone("playContext", ["context": ["kind": "album", "id": "p", "label": "p"], "ids": ["three"]]) } else { w.phone(what) }
            await w.run(gap * w.lag); mac.outputLost("耳机"); await w.run(30)
            let there = w.server
            expect(w, mac.current?.id == there.track && mac.playing == there.playing && w.sound.isAudible == there.playing, "\(when): \(w.summary)")
        }
    }

    // MARK: 10. The system stops the player

    /// Its output went, say, and tick has not looked three times yet. A session arrives: the phone queues a song, goes to another one,
    /// or moves this one. Nothing of that begins to sound, at another output perhaps.
    @Test(arguments: ["add", "next", "album", "seek"], [0, 0.3, 0.6, 0.9]) func aSessionDoesNotStartWhatTheSystemStopped(what: String, later: Double) async throws {
        let w = try World(), mac = try await w.playing(), starts = w.sound.starts, when = "\(what), \(later)"
        w.stopThePlayer(); #expect(!w.sound.isAudible && mac.playing)
        await w.run(later)
        switch what {
        case "add": w.phone("add", ["ids": ["three"]])
        case "next": w.phone("next")
        case "album": w.phone("playContext", ["context": ["kind": "album", "id": "p", "label": "p"], "ids": ["three"]])
        default: w.phone("seek", ["positionMs": 40_000])
        }
        await w.run(5)
        check(w, ["next": "two", "album": "three"][what] ?? "one", plays: false, when)
        expect(w, w.sound.starts == starts, "\(when): it sounded")
        mac.resume(); await w.run(3); check(w, w.server.track ?? "none", plays: true, "\(when), again")
    }
    /// The next song was asked for just before.
    @Test(arguments: [0.2, 0.7], [0, 0.5, 1, 1.5]) func theSystemStopsItWhenASongWasAskedFor(lag: Double, gap: Double) async throws {
        let w = try World(), mac = try await w.playing()
        w.lag = lag; await w.run(1)
        let starts = w.sound.starts
        mac.next(); await w.run(gap * lag); w.stopThePlayer(); await w.run(10)
        check(w, "two", plays: false, "\(lag), \(gap)"); expect(w, w.sound.starts == starts, "\(lag), \(gap): it sounded")
    }
    /// What is pressed after it, however soon, is not undone by it: play and another song sound, a pause and a seek do not.
    @Test(arguments: ["play", "next", "album", "pause", "seek"], ["there", "dead", "away"]) func whatIsPressedAfterTheSystemStoppedIt(what: String, connection: String) async throws {
        for lag in [0.02, 0.3] {
            for later in [0, 0.3, 0.8, 1.3] {
                let w = try World(), mac = try await w.playing(), when = "\(what), \(connection), \(lag), \(later)"
                w.lag = lag; await w.run(1.13)
                if connection == "dead" { w.isDead = true }
                if connection == "away" { w.breakDown() }
                w.stopThePlayer(); await w.run(later)
                switch what {
                case "pause": mac.pause()
                case "seek": mac.seek(50)
                default: pick(what, w)
                }
                await w.run(1); await w.comeBack(45)
                check(w, ["next": "two", "album": "three"][what] ?? "one", plays: what != "pause" && what != "seek", when)
                #expect(w.complaints.isEmpty, "\(when): \(w.complaints)")
            }
        }
    }
    /// Before tick has looked at the song even once.
    @Test(arguments: [0.02, 0.3], [0.02, 0.1, 0.2, 0.3, 0.4]) func aStopInTheFirstMomentOfASongIsSeen(lag: Double, after: Double) async throws {
        let w = try World(), mac = try await w.playing()
        w.lag = lag; await w.run(1.13); mac.next()
        let sounds = await w.run(until: { mac.streams.song?.id == "two" && w.sound.isAudible })
        expect(w, sounds, "it sounds")
        await w.run(after); w.stopThePlayer(); await w.run(5)
        check(w, "two", plays: false, "\(lag), \(after)")
    }
    /// It may just be over, so a session changes nothing; tick sees that it is not.
    @Test(arguments: [0, 0.2, 0.5]) func aStopInTheLastSecondOfASong(later: Double) async throws {
        let w = try World(), mac = try await w.playing()
        mac.seek(99); await w.run(0.3)
        let starts = w.sound.starts
        w.stopThePlayer(); await w.run(later); w.phone("add", ["ids": ["three"]]); await w.run(5)
        check(w, "one", plays: false, "\(later)"); expect(w, w.sound.starts == starts, "\(later): it sounded")
    }
    @Test(arguments: [0, 0.4, 0.9]) func aSeekDoesNotStartWhatTheSystemStopped(later: Double) async throws {
        let w = try World(), mac = try await w.playing()
        w.breakDown(); await w.run(0.1)
        let starts = w.sound.starts
        w.stopThePlayer(); await w.run(later); mac.seek(50); await w.run(3)
        expect(w, w.sound.starts == starts && !mac.playing, "\(later): it sounded")
        await w.comeBack(5); check(w, "one", plays: false, "\(later)"); #expect(abs(w.server.position - 50) < 0.5)
    }

    /// Play is pressed while it plays, the system stops it, and then the connection breaks: that play is not done now.
    @Test(arguments: [0.02, 0.1, 0.3, 0.7], [0, 0.3, 0.7]) func aStopAfterAPlayWithoutAnAnswer(lag: Double, later: Double) async throws {
        let w = try World(), mac = try await w.playing(), when = "\(lag), \(later)"
        w.lag = lag; await w.run(1.13)
        mac.resume(); await w.run(later * lag); #expect(w.sound.isAudible, "\(when)")
        let starts = w.sound.starts
        w.stopThePlayer(); w.breakDown(); await w.run(0.5); await w.comeBack(20)
        check(w, "one", plays: false, when); expect(w, w.sound.starts == starts, "\(when): it sounded")
        mac.resume(); await w.run(3); check(w, "one", plays: true, "\(when), again")
    }
    /// A pause that is taken back, and then the system stops it, all before an answer: neither the one nor the other starts it.
    @Test(arguments: [0.02, 0.1, 0.3, 0.7], [0, 0.3, 0.7]) func aStopAfterAPauseThatWasTakenBack(lag: Double, gap: Double) async throws {
        for later in [0, 0.3, 0.7] {
            let w = try World(), mac = try await w.playing(), when = "\(lag), \(gap), \(later)"
            w.lag = lag; await w.run(1.13)
            mac.pause(); await w.run(gap * lag); mac.resume(); await w.run(later * lag); #expect(w.sound.isAudible, "\(when)")
            let starts = w.sound.starts
            w.stopThePlayer(); await w.run(10)
            check(w, "one", plays: false, when); expect(w, w.sound.starts == starts, "\(when): it sounded")
            mac.resume(); await w.run(4); check(w, "one", plays: true, "\(when), again")
        }
    }

    // MARK: 11. The output goes before anything sounds

    /// Paused, then something is asked for, and the chosen output goes before the answer, or before the song sounds. Pressed again it
    /// plays.
    @Test(arguments: ["play", "next", "album"], [0.2, 0.7]) func theOutputGoesBeforeAnythingSounds(what: String, lag: Double) async throws {
        for gap in [0, 0.5, 1, 1.5] {
            let w = try World(), mac = try await w.playing(), when = "\(what), \(lag), \(gap)"
            mac.pause(); await w.run(1); w.lag = lag; await w.run(1)
            let starts = w.sound.starts, song = ["next": "two", "album": "three"][what] ?? "one"
            pick(what, w); await w.run(gap * lag); mac.outputLost("耳机"); await w.run(10)
            check(w, song, plays: false, when); expect(w, w.sound.starts == starts, "\(when): it sounded")
            mac.resume(); await w.run(5); check(w, song, plays: true, "\(when), again", apart: 2.5)
        }
    }
    /// Or while it waits for the connection: nothing begins with that, and the person is told once.
    @Test(arguments: ["next", "album"], [0.2, 2]) func theOutputGoesWhileASongWaitsForTheConnection(what: String, away: Double) async throws {
        let w = try World(), mac = try await w.playing()
        mac.pause(); await w.run(1); w.breakDown(); await w.run(0.1)
        let starts = w.sound.starts
        pick(what, w); await w.run(0.2); mac.outputLost("耳机"); await w.run(away); await w.comeBack(20)
        check(w, "one", plays: false, "\(what), \(away)")
        expect(w, w.sound.starts == starts && unanswered(w) == 1, "\(what), \(away): \(w.complaints)")
    }
    /// Nothing was asked for, or another device plays: it is no reason to stop anything.
    @Test func anOutputThatGoesWhenNothingWasAskedFor() async throws {
        var w = try World(), mac = try await w.playing()
        mac.pause(); await w.run(1); mac.outputLost("耳机"); await w.run(1)
        w.breakDown(); await w.run(1); w.phone("next"); await w.comeBack(5)
        check(w, "two", plays: true, "the phone presses later")
        w = try World(); mac = try await w.playing()
        w.phone("transfer", ["to": World.phone, "play": true]); await w.run(2)
        w.lag = 0.3; mac.next(); await w.run(0.1); mac.outputLost("耳机"); await w.run(5)
        expect(w, w.server.playing && w.server.activeDevice == World.phone && w.server.track == "two" && !w.sound.isAudible, "the phone plays on: \(w.summary)")
    }

    /// A song was queued here just before, which is no reason either: the phone presses play in that moment, and it plays.
    @Test(arguments: [0.02, 0.1, 0.3, 0.7, 1.4], [0, 0.5, 1, 1.5, 2]) func anOutputThatGoesWhileASongIsQueued(lag: Double, gap: Double) async throws {
        let w = try World(), mac = try await w.playing()
        mac.pause(); await w.run(1); w.lag = lag; await w.run(1)
        mac.command("add", with: { ["ids": ["three"]] }) { _ in }
        await w.run(lag / 4); mac.outputLost("耳机"); await w.run(gap * lag); w.phone("play"); await w.run(10)
        check(w, "one", plays: true, "\(lag), \(gap)", apart: 2.5)
    }

    // MARK: 12. A seek right behind a song that was asked for

    /// The place was sought in the song that was there. When the answer brings another one, it is no place in that; when it is still the
    /// same one, it is gone to.
    @Test(arguments: ["next", "album", "previous", "next at the end"], [0.1, 0.3, 0.7, 1.4, 1.9]) func aSeekRightBehindASongStaysInItsSong(what: String, lag: Double) async throws {
        let w = try World(), mac = try await w.playing()
        for _ in 0..<(["previous": 1, "next at the end": 2][what] ?? 0) { mac.next(); await w.run(2) }
        mac.seek(what == "previous" ? 0 : 5); await w.run(0.2); w.lag = lag; await w.run(0.5)
        let was = mac.streams.song?.id
        pick(what, w); await w.run(0.1); mac.seek(50); await w.run(15)
        let there = w.server
        check(w, there.track ?? "none", plays: there.playing, "\(what), \(lag)", apart: 2.5)
        expect(w, there.track == was ? there.position >= 49 : there.position < 20, "\(what), \(lag): at \(there.position)")
        #expect((what == "next at the end") == (there.track == was), "\(what), \(lag)")
    }
    /// What is pressed after the seek does not wait for that answer: the other song first, that seek, and then this.
    @Test(arguments: ["play", "pause", "next", "album"], [0.1, 0.7, 1.4]) func whatWaitsForAnAnswerHoldsUpNothing(what: String, lag: Double) async throws {
        for paused in [false, true] {
            let w = try World(), mac = try await w.playing(), when = "\(what), \(lag), \(paused)"
            if paused { mac.pause(); await w.run(1) }
            w.lag = lag; await w.run(1)
            mac.next(); await w.run(0.05); mac.seek(50); await w.run(0.05)
            let sent = w.sent.count
            if what == "pause" { mac.pause() } else { pick(what, w) }
            expect(w, w.sent.dropFirst(sent).contains { $0.message["type"] as? String == "command" }, "\(when): sent at once")
            await w.run(20); check(w, w.server.track ?? "none", plays: what != "pause", when, apart: 2.5)
            expect(w, w.server.position < 30, "\(when): at \(w.server.position)")
        }
    }
    /// On a connection that is dead, and nobody has noticed: the next song that is asked for later plays, whenever that is.
    @Test(arguments: [1, 4, 7, 9.0]) func nextOnADeadConnectionThenPauseAndASeek(later: Double) async throws {
        let w = try World(), mac = try await w.playing()
        w.lag = 0.04; w.isDead = true
        mac.next(); await w.run(0.3); mac.pause(); await w.run(0.3); mac.seek(50); await w.run(later)
        mac.next(); await w.run(0.3); w.isDead = false; await w.run(40)
        check(w, w.server.track ?? "none", plays: true, "\(later)")
    }
    /// The same album is picked again, so the song is the same: the seek counts. From paused it plays as soon as the server says so.
    @Test(arguments: [0, 0.1, 1]) func theSameAlbumAgainFromPausedAndASeek(between: Double) async throws {
        let w = try World(), mac = try await w.playing(at: 20)
        mac.pause(); await w.run(1); w.lag = 1.9; await w.run(5)
        w.album(World.songs); await w.run(between); mac.seek(50); await w.run(4 - between)
        expect(w, w.sound.isAudible && w.server.playing && mac.playing, "\(between): \(w.summary)")
        await w.run(20); check(w, "one", plays: true, "\(between)", apart: 4)
        expect(w, w.server.position >= 50 && mac.place >= 50, "\(between): here \(mac.place), there \(w.server.position)")
    }
    @Test(arguments: [0.7, 1.6, 1.75, 1.9], [0, 0.1, 0.3, 0.6, 1]) func theSameAlbumAgainWhileItPlaysAndASeek(lag: Double, between: Double) async throws {
        let w = try World(), mac = try await w.playing(at: 20)
        w.lag = lag; await w.run(5)
        w.album(World.songs); await w.run(between); mac.seek(50)
        let moves = w.sound.moves.count
        await w.run(20); check(w, "one", plays: true, "\(lag), \(between)", apart: 4)
        let back = w.sound.moves.dropFirst(moves).filter { $0.from >= 49 && $0.to < 40 }
        expect(w, back.isEmpty && w.server.position >= 50, "\(lag), \(between): \(w.sound.moves)")
    }
    /// The song from its start, a seek, and another song before the first answer: that one plays from its start, also when it is the
    /// same once more and its key stays what it was.
    @Test(arguments: ["previous", "the same album"], [0.1, 0.3, 1, 1.6, 1.9]) func anotherSongBeforeTheAnswerEndsTheSeek(first: String, lag: Double) async throws {
        for last in ["next", "album", "the same album"] {
            let w = try World(), mac = try await w.playing(), when = "\(first), \(last), \(lag)"
            w.lag = lag; await w.run(5)
            if first == "previous" { mac.seek(5); await w.run(4 * lag + 1) }
            let gap = min(0.1, lag / 2), moves = w.sound.moves.count
            pick(first, w); await w.run(gap); mac.seek(50); await w.run(gap); pick(last, w); await w.run(4 * lag + 8)
            check(w, w.server.track ?? "none", plays: true, when, apart: 2.5)
            expect(w, w.server.position < 30 && w.sound.moves.dropFirst(moves).allSatisfy { $0.to < 40 }, "\(when): at \(w.server.position), \(w.sound.moves)")
        }
    }
    /// The phone has the music by the answer: the seek was about the sound of this device.
    @Test(arguments: [0.3, 0.7, 1.4]) func aSeekBehindASongIsNotForTheDeviceThatPlaysByThen(lag: Double) async throws {
        let w = try World(), mac = try await w.playing(at: 20)
        w.lag = lag; await w.run(3)
        w.album(World.songs); await w.run(0.1); mac.seek(70); w.phone("transfer", ["to": World.phone, "play": true]); await w.run(12)
        expect(w, w.server.playing && w.server.activeDevice == World.phone && w.server.position < 30 && !w.sound.isAudible, "\(lag): \(w.summary), at \(w.server.position)")
    }
    /// The connection goes before the answer: the song plays in the end, and nothing waits any more.
    @Test(arguments: ["next", "the same album", "previous"], [0.05, 0.3, 0.9]) func theConnectionGoesWhileASeekWaits(what: String, cut: Double) async throws {
        for how in ["lost", "dead", "deaf"] {
            let w = try World(), mac = try await w.playing(at: 20), when = "\(what), \(cut), \(how)"
            w.lag = 0.5; await w.run(2); w.isDead = how == "dead"; w.isDeaf = how == "deaf"
            pick(what, w); await w.run(0.05); mac.seek(50); await w.run(cut)
            if how == "lost" { w.breakDown() }
            await w.run(1); await w.comeBack(45)
            check(w, w.server.track ?? "none", plays: true, when, apart: 2.5)
            expect(w, mac.presses.owed == 0 && mac.presses.wish == nil && mac.untilAnswered.isEmpty, "\(when): something still waits")
        }
    }
    /// Signed out, or another window is this device now: whoever waits gets an answer, and the seek does not take that back.
    @Test(arguments: ["signed out", "replaced"]) func aSeekBehindASongIsNotLeftWaiting(why: String) async throws {
        let w = try World(), mac = try await w.playing()
        var answers = 0
        w.lag = 0.5; mac.next(); await w.run(0.1); mac.seek(50)
        mac.command("seek", with: { ["positionMs": 60_000] }) { _ in answers += 1 }
        #expect(mac.untilAnswered.count == 2 && answers == 0)
        let opened = w.openings.count
        if why == "replaced" { w.replace() } else { mac.close() }
        await w.run(10)
        expect(w, answers == 1 && mac.untilAnswered.isEmpty && mac.line.isEmpty && w.openings.count == opened && mac.link?.isAvailable != true, "\(why): \(answers) answers, \(w.openings.count - opened) connections")
    }

    // MARK: 13. A song that was asked for, and then it stopped here

    /// It waited for the connection when the output went, so it is not played: that is said, once. A play that waited is not worth a word.
    @Test(arguments: ["next", "album", "play"], [0.2, 1, 2]) func aSongThatWaitedIsSaidToHaveNoAnswer(what: String, away: Double) async throws {
        let w = try World(), mac = try await w.playing(), when = "\(what), \(away)"
        w.lag = 0.04
        if what == "play" { mac.pause(); await w.run(1) }
        w.breakDown(); await w.run(0.1)
        if what == "play" { mac.command("stopAfterCurrent", with: { ["on": false] }) { _ in } } // (the play is in the line behind it)
        pick(what, w); await w.run(0.3); mac.outputLost("耳机")
        let starts = w.sound.starts
        await w.run(away); await w.comeBack(20)
        check(w, "one", plays: false, when)
        expect(w, w.sound.starts == starts && unanswered(w) == (what == "play" ? 0 : 1), "\(when): \(w.notices.map(\.text))")
        mac.resume(); await w.run(3); check(w, "one", plays: true, "\(when), again")
    }
    /// It was sent, and the server did not hear it, or was not heard: the song is there, paused, or it is not, and that is said once.
    @Test(arguments: ["next", "album"], [0.7, 2, 6]) func aSongThatWasNotHeardIsSaidToHaveNoAnswer(what: String, away: Double) async throws {
        for deaf in [false, true] {
            let w = try World(), mac = try await w.playing(), when = "\(what), \(away), \(deaf)"
            w.lag = 0.04; w.isDead = !deaf; w.isDeaf = deaf
            pick(what, w); await w.run(0.3); mac.outputLost("耳机")
            let starts = w.sound.starts
            await w.run(0.1); w.breakDown(); await w.run(away); await w.comeBack(20)
            check(w, w.server.track ?? "none", plays: false, when)
            expect(w, w.sound.starts == starts && unanswered(w) == 1, "\(when): \(w.notices.map(\.text))")
            mac.resume(); await w.run(3); check(w, w.server.track ?? "none", plays: true, "\(when), again")
        }
    }

    /// Play is pressed after that, and the connection is soon back: the song plays, so there is nothing to say.
    @Test(arguments: ["next", "album"], [0.2, 0.7]) func aSongThatPlaysInTheEndIsNotSaidToHaveNoAnswer(what: String, away: Double) async throws {
        for lag in [0.04, 0.2] {
            let w = try World(), mac = try await w.playing(), when = "\(what), \(away), \(lag)"
            w.lag = lag; w.isDead = true
            pick(what, w); await w.run(0.3); mac.outputLost("耳机"); await w.run(0.2); mac.resume(); await w.run(0.1)
            w.breakDown(); await w.run(away); await w.comeBack(20)
            check(w, what == "next" ? "two" : "three", plays: true, when)
            expect(w, unanswered(w) == 0, "\(when): \(w.notices.map(\.text))")
        }
    }

    // MARK: Whatever is pressed

    /// The same numbers each time.
    private struct Dice {
        private var x: UInt32
        init(_ seed: Int) { x = UInt32(truncatingIfNeeded: seed &* 2_654_435_761) | 1 }
        mutating func roll(_ sides: Int) -> Int { x ^= x << 13; x ^= x >> 17; x ^= x << 5; return Int(x % UInt32(sides)) }
        mutating func one<T>(of things: [T]) -> T { things[roll(things.count)] }
    }
    private final class Press {
        let plays: Bool, orNot: Bool
        /// Refused, and said; or for another reason it may count, or not.
        var isRefused: Bool
        init(plays: Bool, orNot: Bool = false, isRefused: Bool = false) { self.plays = plays; self.orNot = orNot; self.isRefused = isRefused }
    }

    /// Several times something, and a while after each, in each order of the queue, with and without data for the player while the
    /// network is away; then the network is right again, and there is time for everything.
    /// SEEDS and SEED in the environment: how many, from which one on. `once`: they found something once, and are always looked at.
    private func atRandom(_ things: [String], once: [Int], _ act: (String, World, inout Dice) async -> Void, wrong: (World) -> [String]) async throws {
        let environment = ProcessInfo.processInfo.environment
        let first = environment["SEED"].flatMap(Int.init) ?? 1, count = environment["SEEDS"].flatMap(Int.init) ?? 300
        var failed: [String] = [], stories: [String] = []
        let seeds = Array(first..<(first + count)) + (environment["SEED"] == nil ? once.filter { $0 >= first + count } : [])
        for seed in seeds {
            var dice = Dice(seed), did: [String] = []
            let w = try World(); try await w.playing()
            let order = [PlaybackOrder.repeatAll, .default, .repeatOne, .random, .shuffleTracks][seed % 5]
            w.store.setPlaybackOrder(order); await w.run(1)
            w.lag = dice.one(of: [0.001, 0.005, 0.015, 0.04, 0.2, 0.7, 1.9]); w.buffer = dice.one(of: [.infinity, 0, 3]); w.feed()
            did.append("\(order), lag \(w.lag), data for \(w.buffer) s:")
            await act("begin", w, &dice)
            for _ in 0..<7 {
                let what = dice.one(of: things)
                did.append(what); w.tell("— \(what)")
                await act(what, w, &dice); w.look()
                let wait = dice.one(of: [0, 0.05, 0.2, 0.6, 2, 4, 12]); did.append("\(wait)"); await w.run(wait)
            }
            w.isDead = false; w.hasNetwork = true; w.tell("— the network is right again")
            await w.run(35)
            // (Until nothing happens any more: no connection is being made, nothing is told, and no song has just ended or begun.)
            for round in 0..<40 {
                let wasCalm = isCalm(w)
                await w.run(round < 20 ? 10 : 7.3)
                if wasCalm, isCalm(w) { break }
            }
            var all = wrong(w)
            let presses = w.store.presses
            if !w.isStuck, presses.wish != nil || presses.isTelling || presses.owed != 0 || !w.store.line.isEmpty || !w.store.untilTold.isEmpty || !w.store.unsaid.isEmpty {
                all.append("something still waits: \(presses.wish?.rawValue ?? "no wish"), \(presses.isTelling), \(presses.owed), \(w.store.line.count), \(w.store.unsaid.count)")
            }
            if all.isEmpty { continue }
            failed.append("seed \(seed): \(did.joined(separator: " ")): \(all.joined(separator: "; "))")
            if failed.count <= 3 { stories.append("seed \(seed)"); stories += w.story }
        }
        let report = (["\(failed.count) of \(seeds.count)"] + failed + stories).joined(separator: "\n")
        if !failed.isEmpty { Issue.record("\(report)") }
    }
    private func isCalm(_ w: World) -> Bool {
        guard w.store.connected, !w.store.presses.isTelling else { return false }
        guard let ended = w.store.ended else { return w.sound.isAudible || !w.store.streams.wantsPlayback }
        return !ended.waits && !w.server.playing && !w.store.playing
    }
    /// Besides what is pressed: "stop after this song", the output that goes, the computer that sleeps, and the network.
    private static let others = ["stop", "output", "sleep", "drop", "back", "dead", "alive", "restart"]
    private func change(_ what: String, _ w: World, _ dice: inout Dice) async {
        switch what {
        case "stop": w.store.setStopAfterCurrent(dice.roll(3) > 0)
        case "output": w.store.outputLost("耳机")
        case "sleep":
            await w.sleep(dice.one(of: [1, 30, 3600]))
            if dice.roll(2) > 0 { await w.run(0) } // (what waited may be done before the app hears that it is awake)
            w.store.systemDidWake()
        case "drop": w.breakDown()
        case "back": w.hasNetwork = true
        case "dead": w.isDead = true
        case "alive": w.isDead = false
        case "restart": await w.run(2 * w.lag + 0.25); w.restart()
        default: break
        }
    }

    /// What is pressed here last stands, however the connection is meanwhile; the phone only queues songs. When the music stops
    /// here by itself, or the computer sleeps, that counts like a pause. So does an output that goes while something that was asked
    /// for has no answer yet, though nothing sounds.
    @Test func whateverIsPressedLastStands() async throws {
        var presses: [Press] = []
        try await atRandom(["pause", "play", "seek", "pause", "play", "next", "album", "end", "add"] + Self.others, once: [852, 888, 3138, 4044, 6663], { what, w, dice in
            func pressed(_ press: Press) -> (ConnectFailure?) -> Void { presses.append(press); return { if $0 != nil { press.isRefused = true } } }
            switch what {
            case "begin":
                presses = []
                w.onTrouble = { presses.append(Press(plays: false)) }
                w.onOver = { presses.append(Press(plays: false, isRefused: true)) } // (the songs were over: it may stay so)
            case "pause": presses.append(Press(plays: false)); w.store.pause()
            // (While the sound is not here, play is a command like any other: without an answer it may be done or not.)
            case "play": presses.append(Press(plays: true, isRefused: !w.store.hasSound)); w.store.resume()
            case "next": w.store.command("next", with: { [:] }, done: pressed(Press(plays: true, orNot: true))) // (as `next()` does)
            case "album": w.album(["three", "one", "two"], done: pressed(Press(plays: true)))
            case "seek", "end":
                // (There was nothing more to play without the server, so it stands paused: a place in that song does not start it.)
                if w.store.ended != nil, !w.store.playing { presses.append(Press(plays: false, isRefused: true)) }
                w.store.seek(what == "end" ? World.length - 1 : 5 + Double(dice.roll(10)))
            case "add": w.phone("add", ["ids": ["three"]])
            case "sleep":
                let press = Press(plays: false), wasHere = w.store.hasSound
                presses.append(press); await change(what, w, &dice)
                if !wasHere { press.isRefused = true }
            case "output":
                let wasHere = w.store.hasSound, wasSilent = w.store.trouble != nil || !w.store.streams.wantsPlayback, stops = w.store.presses.stops
                await change(what, w, &dice)
                if wasSilent, w.store.presses.stops != stops { presses.append(Press(plays: false, isRefused: !wasHere)) }
            default: await change(what, w, &dice)
            }
        }, wrong: { w in
            // Refused, and said: done or not. With no active device `next` moves the session, and it stays paused.
            var ends: Set<Bool> = [true]
            for press in presses {
                if press.isRefused || (press.orNot && w.nextForNobody > 0) { ends.insert(press.plays) } else { ends = [press.plays] }
            }
            if w.stoppedAfterAnEnd > 0 { ends.insert(false) }
            let server = w.server, plays = server.playing
            var wrong: [String] = []
            if !ends.contains(plays) { wrong.append(plays ? "it plays" : "it is paused") }
            if server.activeDevice == nil { // (paused, and nothing is loaded anywhere)
                if plays || w.sound.isAudible || w.store.playing { wrong.append("\(w.summary), at no device") }
                return wrong
            }
            if w.summary != World.summary(server.track ?? "none", plays) { wrong.append(w.summary) }
            if !w.isStuck, w.apart > 2.5 { wrong.append("here \(w.store.place), there \(server.position)") }
            return wrong
        })
    }

    /// The phone presses, too: whoever it was, in the end this device does what the session says, and is silent when another
    /// one plays.
    @Test func thisDeviceAndTheSessionAgreeInTheEnd() async throws {
        try await atRandom(["pause", "play", "seek", "next", "album", "end", "here", "phone pause", "phone play", "phone seek", "phone next", "phone here", "phone album", "add"]
                           + Self.others, once: [837, 966, 23649, 288130], { what, w, dice in
            switch what {
            case "pause": w.store.pause()
            case "play": w.store.resume()
            case "next": w.store.next()
            case "album": w.album(["three", "one", "two"])
            case "seek": w.store.seek(5 + Double(dice.roll(60)))
            case "end": w.store.seek(World.length - 1)
            case "here": w.store.transfer(to: World.mac)
            case "phone pause": w.phone("pause")
            case "phone play": w.phone("play")
            case "phone seek": w.phone("seek", ["positionMs": 5000 + 1000 * dice.roll(60)])
            case "phone next": w.phone("next")
            case "phone here": w.phone("transfer", ["to": World.phone])
            case "phone album": w.phone("playContext", ["context": ["kind": "album", "id": "p", "label": "p"], "ids": ["two", "three"]])
            case "add": w.phone("add", ["ids": ["three"]])
            default: await change(what, w, &dice)
            }
        }, wrong: { w in
            let server = w.server
            guard !w.isStuck else { return [] } // (what the phone did was not heard here)
            guard server.activeDevice == World.mac else {
                return w.sound.isAudible || w.store.playing != server.playing ? ["\(w.summary), at \(server.activeDevice ?? "no device")"] : []
            }
            var wrong: [String] = []
            if w.summary != World.summary(server.track ?? "none", server.playing) { wrong.append(w.summary) }
            if w.apart > 2.5 { wrong.append("here \(w.store.place), there \(server.position)") }
            return wrong
        })
    }
}

}

// MARK: - What is decided, without a player or a connection

/// A session as the server says it.
private func session(rev: Int = 5, song: String? = "one", key: String = "k1", play: Int = 3, playing: Bool = true, at: Double = 1000, ms: Int = 30_000,
                     active: String? = "mac", last: String = "mac", context: String = "a", mode: String = "default", stops: Bool = false) throws -> ConnectState {
    let quoted = { (text: String?) in text.map { "\"\($0)\"" } ?? "null" }
    let current = song.map { #"{"key":"\#(key)","trackId":"\#($0)"}"# } ?? "null"
    let session = #"{"rev":\#(rev),"activeDevice":\#(quoted(active)),"lastDevice":{"id":"\#(last)","name":"x"},"current":\#(current),"playing":\#(playing),"# +
        #""positionMs":\#(ms),"at":\#(at),"durationMs":100000,"play":\#(play),"mode":"\#(mode)","stopAfterCurrent":\#(stops),"context":{"kind":"album","id":"\#(context)"}}"#
    var model = ConnectModel(deviceID: "mac", clock: { 0 })
    _ = model.receive(Data(#"{"type":"welcome","version":2,"deviceId":"mac","serverTime":2000,"session":\#(session),"queue":{"queueRev":1,"pointer":0,"order":[],"manual":[]},"devices":[]}"#.utf8))
    return try #require(model.state)
}

@Test func whetherACommandIsSentOnceMore() throws {
    let before = try session(), later = 2500.0 // (it was pressed at 2000, by the server's clock)
    /// Pressed with `before`, no answer; then the `welcome` brings `after`.
    func again(_ action: String, _ fields: [String: Any] = [:], after: ConnectState, now: ConnectState? = nil, thenPaused: Bool = false,
               sounds: Bool = true, queue: ConnectQueue = .empty, then: ConnectQueue = .empty) -> Presses.Again {
        var presses = Presses()
        let pressed = presses.moment(before, queue: queue)
        if thenPaused { _ = presses.press(.pause) }
        presses.welcome(after, queue: then, deviceID: "mac", known: "k1", ends: false, sounds: sounds)
        return presses.again(action, fields, pressed: pressed, now: now ?? after, deviceID: "mac", hasSound: true)
    }
    // The session is as it was, or only the queue is another one.
    for action in ["play", "pause", "seek", "next", "previous", "jump", "playContext", "add", "clear"] { #expect(again(action, after: before) == .send, "\(action)") }
    let queued = try session(rev: 7)
    #expect(again("next", after: queued) == .send && again("pause", after: queued) == .send)
    #expect(again("add", after: queued) == .unknown && again("clear", after: queued) == .unknown) // (it may have been this very one)
    // What counts is what the `welcome` brought, and not what this device said since.
    let since = try session(rev: 9, at: later)
    #expect(again("next", after: before, now: since) == .send)
    // Somebody played, paused, sought or went to a song since: not again, and said, unless it is what was asked for.
    let paused = try session(rev: 6, playing: false, at: later)
    #expect(again("pause", after: paused) == .done && again("play", after: paused) == .unknown && again("next", after: paused) == .unknown)
    #expect(again("seek", ["positionMs": 30_000], after: paused) == .done && again("seek", ["positionMs": 31_000], after: paused) == .unknown)
    let another = try session(rev: 6, song: "two", key: "k2", play: 4, at: later, context: "b", mode: "repeatAll")
    #expect(again("jump", ["entry": "k2"], after: another) == .done && again("jump", ["entry": "k3"], after: another) == .unknown)
    #expect(again("mode", ["mode": "repeatAll"], after: another) == .done)
    #expect(again("playContext", ["context": ["kind": "album", "id": "b", "label": "B"], "startId": "two"], after: another) == .done)
    #expect(again("playContext", ["context": ["kind": "album", "id": "b", "label": "B"], "startId": "one"], after: another) == .unknown)
    // What the session and its queue show: another device, "stop after this song", and the songs that were queued, or taken out.
    let onPhone = try session(rev: 6, at: later, active: "phone"), stops = try session(rev: 6, at: later, stops: true)
    #expect(again("transfer", ["to": "phone"], after: onPhone) == .done && again("transfer", ["to": "mac"], after: onPhone) == .unknown)
    #expect(again("transfer", ["to": "phone", "play": true], after: onPhone) == .done && again("transfer", ["to": "phone", "play": false], after: onPhone) == .unknown)
    #expect(again("stopAfterCurrent", ["on": true], after: stops) == .done && again("stopAfterCurrent", ["on": false], after: stops) == .unknown)
    func queue(_ manual: [String], list: [String] = []) -> ConnectQueue {
        ConnectQueue(queueRev: 1, pointer: -1, order: list, manual: manual.map { .init(key: $0, trackId: String($0.dropFirst(2))) })
    }
    let q1 = queue(["q1one"]), add = ["ids": ["one", "two"], "next": false] as [String: Any]
    #expect(again("add", add, after: queued, queue: q1, then: queue(["q1one", "q2one", "q3two", "q4two"])) == .done)
    #expect(again("add", add, after: queued, queue: q1, then: queue(["q1one", "q2two"])) == .unknown) // (one of them was there before)
    #expect(again("remove", ["entries": ["q1one"]], after: queued, queue: q1, then: queue(["q2one"])) == .done)
    #expect(again("remove", ["entries": ["q1one"]], after: queued, queue: q1, then: q1) == .unknown)
    #expect(again("remove", ["entries": ["c1:two"]], after: queued, queue: q1, then: q1) == .unknown) // (the list's keys change)
    #expect(again("clear", ["manual": true], after: queued, queue: q1, then: queue([], list: ["one"])) == .done)
    #expect(again("clear", ["manual": false], after: queued, queue: q1, then: queue([], list: ["one"])) == .unknown)
    // Done, and stopped since because this device was away: to be heard here, unless paused since, or nothing was heard here any more.
    let stopped = try session(rev: 7, song: "two", key: "k2", play: 4, playing: false, at: later, active: nil)
    #expect(again("next", after: stopped) == .play && again("next", after: stopped, thenPaused: true) == .done)
    #expect(again("next", after: stopped, sounds: false) == .unknown && again("jump", ["entry": "k2"], after: stopped, sounds: false) == .done)
    let phones = try session(rev: 7, song: "two", key: "k2", play: 4, playing: false, at: later, active: nil, last: "phone")
    #expect(again("next", after: phones) == .unknown)
    #expect(again("next", after: before, thenPaused: true) == .sendThenPause && again("play", after: before, thenPaused: true) == .done)
}

@Test func whatTheServerIsToldOfAPress() throws {
    func telling(_ wish: Presses.Wish, _ s: ConnectState, key: String? = "k1", sure: Bool = true) -> Presses.Telling? {
        Presses.telling(wish, s, deviceID: "mac", key: key, sure: sure)
    }
    func says(place: Bool, _ command: Presses.Telling.Command?) -> Presses.Telling { Presses.Telling(place: place, command: command) }
    let playing = try session(), paused = try session(playing: false), nobody = try session(playing: false, active: nil)
    let phonePaused = try session(playing: false, active: "phone"), phonePlays = try session(active: "phone"), empty = try session(song: nil)
    #expect(telling(.play, paused) == says(place: true, .play) && telling(.pause, playing) == says(place: true, .pause))
    #expect(telling(.play, nobody) == says(place: true, .play) && telling(.pause, nobody) == says(place: true, nil))
    #expect(telling(.play, phonePaused) == says(place: true, .transfer))
    // Another device plays: this one is silent. Paused there as here, or only sought here: nothing to say.
    #expect(telling(.play, phonePlays) == nil && telling(.pause, phonePaused) == nil && telling(.place, phonePaused) == nil)
    // After a seek alone the place, and nothing about playing.
    #expect(telling(.place, playing) == says(place: true, nil) && telling(.place, paused) == says(place: true, nil))
    // Another song: no place in it.
    #expect(telling(.play, paused, key: "k0") == says(place: false, .play))
    // As it is already; said all the same when the session may have changed.
    #expect(telling(.play, playing) == says(place: true, nil) && telling(.play, playing, sure: false) == says(place: true, .play))
    #expect(telling(.play, empty) == nil)
}

@Test func whatStandsWhenAConnectionBegins() throws {
    func after(_ session: ConnectState, known: String? = "k1", ends: Bool = false, sounds: Bool = true, _ pressed: (inout Presses) -> Void) -> Presses.Wish? {
        var presses = Presses()
        pressed(&presses)
        presses.welcome(session, deviceID: "mac", known: known, ends: ends, sounds: sounds)
        return presses.wish
    }
    func pause(_ p: inout Presses) { let press = p.press(.pause); p.stand(press) }
    func play(_ p: inout Presses) { let press = p.press(.play); p.stand(press) }
    func seek(_ p: inout Presses) { let press = p.press(.place); p.stand(press) }
    let playing = try session(), paused = try session(playing: false), nobody = try session(playing: false, active: nil)
    let second = try session(song: "two", key: "k2", play: 4), stopped = try session(song: "two", key: "k2", play: 4, playing: false, active: nil)
    // The `resume` said it, and the session is as it was pressed; otherwise it stands.
    #expect(after(paused, pause) == nil); #expect(after(playing, play) == nil)
    #expect(after(playing, pause) == .pause); #expect(after(paused, play) == .play)
    #expect(after(playing, seek) == .place); #expect(after(playing, ends: true, play) == .play)
    let sought = after(playing) { play(&$0); seek(&$0) }
    #expect(sought == .play)
    // A pause, then another song, and the server had heard both: that one plays. A pause after it holds it.
    let picked = after(second) { pause(&$0); $0.pick() }, held = after(second) { $0.pick(); pause(&$0) }
    #expect(picked == nil && held == .pause)
    // A song asked for on a dead connection: done, and stopped because this device was away.
    let unheard = after(stopped) { $0.goesOn = true }, waits = after(stopped) { $0.goesOn = true; pause(&$0) }, never = after(nobody) { $0.goesOn = true }
    #expect(unheard == .play && waits == .pause && never == nil)
    // Nothing is heard here any more, or it has stopped by itself since: nothing begins. A play ends with that, a seek stands.
    let silent = after(stopped, sounds: false) { $0.goesOn = true }, stop = after(stopped) { $0.goesOn = true; $0.stop(play: 3, open: nil) }
    #expect(silent == nil && stop == nil)
    let ended = after(paused) { play(&$0); $0.stop(play: 3, open: nil) }, place = after(paused) { play(&$0); seek(&$0); $0.stop(play: 3, open: nil) }
    let kept = after(playing) { pause(&$0); $0.stop(play: 3, open: nil) }
    #expect(ended == nil && place == .place && kept == .pause)
}
#endif
