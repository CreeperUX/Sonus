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
        await w.comeBack(1)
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
        w.album(["two"]); await w.run(2 * lag + gap); mac.seek(60); await w.run(8 + 4 * lag)
        check(w, "two", plays: true, "\(lag), \(gap)", apart: 1.5 + lag); #expect(mac.place > 60 && mac.place < 72, "\(lag), \(gap)")
        // Its clock goes on while it loads: that is no jump.
        let moves = w.sound.moves.count
        w.album(["three"]); await w.run(0.5); w.phone("add", ["ids": ["one"]]); await w.run(8 + 4 * lag)
        expect(w, w.sound.moves.count == moves && mac.place < 9, "\(lag): \(w.sound.moves)")
    }

    /// Paused when it was about to end, here or on the phone, and over before the answer: the server hears of the pause, then of the
    /// end, and goes on to the next song. That one waits.
    @Test(arguments: [0.005, 0.015, 0.2, 0.7, 1.4], [true, false]) func aPauseJustBeforeTheEndHoldsTheNextSong(lag: Double, here: Bool) async throws {
        let w = try World(), mac = try await w.playing()
        w.lag = lag; mac.seek(99) // (it is over 1 s after the answer)
        if here { await w.run(1 + lag); mac.pause() } else { await w.run(1 + 1.5 * lag); w.phone("pause") }
        await w.run(10); check(w, "two", plays: false, "\(lag), \(here)"); expect(w, w.complaints.isEmpty, "\(w.complaints)")
        mac.resume(); await w.run(5); check(w, "two", plays: true, "\(lag), \(here)", apart: 1 + 2 * lag)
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
        var isRefused = false
        init(plays: Bool, orNot: Bool = false) { self.plays = plays; self.orNot = orNot }
    }

    /// Several times something, and a while after each; then the network is right again, and there is time for everything.
    /// SEEDS and SEED in the environment: how many, from which one on.
    private func atRandom(_ things: [String], _ act: (String, World, inout Dice) async -> Void, wrong: (World) -> [String]) async throws {
        let environment = ProcessInfo.processInfo.environment
        let first = environment["SEED"].flatMap(Int.init) ?? 1, count = environment["SEEDS"].flatMap(Int.init) ?? 8000
        var failed: [String] = [], stories: [String] = []
        for seed in first..<(first + count) {
            var dice = Dice(seed), did: [String] = []
            let w = try World(); try await w.playing()
            w.store.setPlaybackOrder(.repeatAll); await w.run(1)
            w.lag = dice.one(of: [0.001, 0.005, 0.015, 0.04, 0.2, 0.7, 1.9]); did.append("lag \(w.lag)")
            await act("begin", w, &dice)
            for _ in 0..<7 {
                let what = dice.one(of: things)
                did.append(what); w.tell("— \(what)")
                await act(what, w, &dice)
                let wait = dice.one(of: [0, 0.05, 0.2, 0.6, 2, 4, 12]); did.append("\(wait)"); await w.run(wait)
            }
            w.isDead = false; w.hasNetwork = true; w.tell("— the network is right again")
            await w.run(35)
            // (Until nothing happens any more: no connection is being made, and no song has just ended.)
            for _ in 0..<20 {
                let isCalm = w.store.connected && w.store.ended == nil
                await w.run(10)
                if isCalm, w.store.connected, w.store.ended == nil { break }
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
        let report = (["\(failed.count) of \(count)"] + failed + stories).joined(separator: "\n")
        if !failed.isEmpty { Issue.record("\(report)") }
    }
    private static let network = ["drop", "back", "dead", "alive", "restart"]
    private func change(_ what: String, _ w: World) async {
        switch what {
        case "drop": w.breakDown()
        case "back": w.hasNetwork = true
        case "dead": w.isDead = true
        case "alive": w.isDead = false
        case "restart": await w.run(2 * w.lag + 0.25); w.restart()
        default: break
        }
    }

    /// What is pressed here last stands, however the connection is meanwhile; the phone only queues songs.
    @Test func whateverIsPressedLastStands() async throws {
        var presses: [Press] = []
        try await atRandom(["pause", "play", "seek", "pause", "play", "next", "album", "end", "add"] + Self.network, { what, w, dice in
            func pressed(_ press: Press) -> (ConnectFailure?) -> Void { presses.append(press); return { if $0 != nil { press.isRefused = true } } }
            switch what {
            case "begin": presses = []
            case "pause": presses.append(Press(plays: false)); w.store.pause()
            case "play": presses.append(Press(plays: true)); w.store.resume()
            case "next": w.store.command("next", with: { [:] }, done: pressed(Press(plays: true, orNot: true))) // (as `next()` does)
            case "album": w.album(["three", "one", "two"], done: pressed(Press(plays: true)))
            case "seek", "end":
                // (There was nothing more to play without the server, so it stands paused: a place in that song does not start it.)
                if w.store.ended != nil, !w.store.playing { pressed(Press(plays: false))(.offline) }
                w.store.seek(what == "end" ? World.length - 1 : 5 + Double(dice.roll(10)))
            case "add": w.phone("add", ["ids": ["three"]])
            default: await change(what, w)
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
                           + Self.network, { what, w, dice in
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
            default: await change(what, w)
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
                     active: String? = "mac", last: String = "mac", context: String = "a", mode: String = "default") throws -> ConnectState {
    let quoted = { (text: String?) in text.map { "\"\($0)\"" } ?? "null" }
    let current = song.map { #"{"key":"\#(key)","trackId":"\#($0)"}"# } ?? "null"
    let session = #"{"rev":\#(rev),"activeDevice":\#(quoted(active)),"lastDevice":{"id":"\#(last)","name":"x"},"current":\#(current),"playing":\#(playing),"# +
        #""positionMs":\#(ms),"at":\#(at),"durationMs":100000,"play":\#(play),"mode":"\#(mode)","context":{"kind":"album","id":"\#(context)"}}"#
    var model = ConnectModel(deviceID: "mac", clock: { 0 })
    _ = model.receive(Data(#"{"type":"welcome","version":2,"deviceId":"mac","serverTime":2000,"session":\#(session),"queue":{"queueRev":1,"pointer":0,"order":[],"manual":[]},"devices":[]}"#.utf8))
    return try #require(model.state)
}

@Test func whetherACommandIsSentOnceMore() throws {
    let before = try session(), later = 2500.0 // (it was pressed at 2000, by the server's clock)
    /// Pressed with `before`, no answer; then the `welcome` brings `after`.
    func again(_ action: String, _ fields: [String: Any] = [:], after: ConnectState, now: ConnectState? = nil, thenPaused: Bool = false) -> Presses.Again {
        var presses = Presses()
        let pressed = presses.moment(before)
        if thenPaused { _ = presses.press(.pause) }
        presses.welcome(after, deviceID: "mac", known: "k1", ends: false)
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
    // Done, and stopped since because this device was away: to be heard here, unless paused since.
    let stopped = try session(rev: 7, song: "two", key: "k2", play: 4, playing: false, at: later, active: nil)
    #expect(again("next", after: stopped) == .play && again("next", after: stopped, thenPaused: true) == .done)
    let phones = try session(rev: 7, song: "two", key: "k2", play: 4, playing: false, at: later, active: nil, last: "phone")
    #expect(again("next", after: phones) == .unknown)
    #expect(again("next", after: before, thenPaused: true) == .sendThenPause)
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
    func after(_ session: ConnectState, known: String? = "k1", ends: Bool = false, _ pressed: (inout Presses) -> Void) -> Presses.Wish? {
        var presses = Presses()
        pressed(&presses)
        presses.welcome(session, deviceID: "mac", known: known, ends: ends)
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
}
#endif
