import Foundation

/// The commands for the session, and what is pressed on this device while it has the sound: done here at once when the server
/// cannot be told now, or after 3 s without an answer, and the server hears of it when it can (docs/protocol/connect.md, What
/// each device does with a `session`). What is decided about it is in Presses.swift.
extension MusicStore {
    /// How long a press waits for the server, or for a connection (seconds).
    private static let patience = 3.0

    /// This device has the sound: the session says so, or it plays by itself.
    var hasSound: Bool { state?.activeDevice == deviceID || (presses.wish != nil && link?.isReplaced == false) }
    /// Something is heard here, or about to be.
    var sounds: Bool { streams.wantsPlayback && trouble == nil && ended == nil }
    /// Where the sound is: a song that is over stands at its end, until the session has gone on from there.
    var place: Double {
        guard let ended else { return streams.position }
        return isAtTheEnd ? ended.position : state?.position ?? ended.position
    }
    /// The song here is over, and the session, as this device knows it, has not gone on from it.
    var isAtTheEnd: Bool {
        guard let end = ended else { return false }
        guard let state, end.key == streams.key, end.key != aloneKey else { return true }
        return end.key == state.key && end.play == state.play
    }

    // MARK: A command

    /// A command for the session, and what became of it: nil when the server did it. Without an answer the connection is gone,
    /// and there is a new one: it is sent once more when the session is still as it was, so nothing is done twice, and nobody's
    /// later press undone. `fields` are worked out when it is sent: what the server can do is known then.
    func command(_ action: String, with fields: @escaping () -> [String: Any], done: @escaping (ConnectFailure?) -> Void) {
        let isSong = Presses.songs.contains(action)
        if isSong { noticeStop() }
        let pressed = state.map { presses.moment($0, queue: sessionQueue) }
        if isSong { presses.pick() }
        ask(action, fields) { [self] answer in
            guard let pressed, let link, !link.isReplaced, answer.isUnanswered, answer.failure?.code != "away", action != "volume" else {
                done(answer.failure); return
            }
            ask(action, fields, pressed: pressed) { [self] answer in
                // Away for longer, or again, and it may have been done: seen at the next `welcome`. (After "stopped here", or when the
                // songs are over, nothing begins by itself.)
                if answer.isUnanswered, isSong, hasSound, sounds, presses.isLast(since: pressed), presses.wish != .pause {
                    presses.goesOn = true
                }
                // (It stopped here by itself meanwhile: at the most the song waits there now, paused, and nobody would know why. Not
                // when play was pressed after that.)
                done(answer.failure ?? (isSong && presses.hasStopped(since: pressed) && presses.last != .play ? .unknown : nil))
            }
        }
    }

    /// Sent now, or as soon as there is a connection and the server has been told what was pressed here meanwhile: in one line
    /// with the others that wait, in their order. What is about the sound of this device is over when another one plays by then.
    /// `pressed`: it had no answer; only when the session is still as it was.
    private func ask(_ action: String, _ fields: @escaping () -> [String: Any], pressed: Presses.Moment? = nil,
                     answer: @escaping (ConnectAnswer) -> Void) {
        guard let link else { answer(.unanswered(.offline)); return }
        let songs = presses.sent, about = hasSound ? streams.key ?? state?.key : state?.key, load = about != nil && about == aloneKey ? loads : nil
        // A seek is about the song it was pressed in: over when another one was asked for since, or the session is at another. (The one
        // this device went on to by itself gets the session's name.)
        let isOver: () -> Bool = { [self] in
            guard action == "seek" else { return false }
            return songs != presses.sent || (link.isAvailable && state != nil && state?.key != (load == loads ? streams.key : about))
        }
        let wasHere = hasSound
        // Right behind a song that was asked for: only its answer says which song is there. What is pressed after the seek does not wait for
        // that, so the seek is not in the line. (Another song meanwhile ends it: isOver.)
        if action == "seek", pressed == nil, presses.underWay > 0 {
            untilAnswered.append { [self] in
                guard self.link === link, !link.isReplaced else { answer(.unanswered(.offline)); return }
                let isElsewhere = wasHere && state?.playing == true && state?.activeDevice != deviceID
                if isOver() || isElsewhere { answer(.done) } else { ask(action, fields, answer: answer) }
            }
            return
        }
        if link.isAvailable, pressed == nil, action == "volume" || (!presses.isTelling && line.isEmpty) {
            if isOver() { answer(.done) } else { send(action, fields(), answer) }
            return
        }
        let until = timing.now() + Self.patience, stops = presses.stops, takesBack = link.isReplaced
        inLine { [self] next in
            // (Pressed before another connection became this device: that does not take it back.)
            guard self.link === link, takesBack || !link.isReplaced else { next(); answer(.unanswered(.offline)); return }
            link.whenReady(within: until - timing.now()) { [self] isThere in
                guard isThere, self.link === link else { next(); answer(.unanswered(.away)); return }
                whenTold { [self] in
                    // The music stopped here by itself since: a play or a song that waited has ended with it. (Of the song the person is told.)
                    let hasStopped = stops != presses.stops
                    if isOver() || (hasStopped && action == "play") { answer(.done) }
                    else if hasStopped, Presses.songs.contains(action) { answer(ConnectAnswer(failure: .unknown)) }
                    else { takeTurn(action, fields(), pressed: pressed, wasHere: wasHere, answer) }
                    next() // (it is sent)
                }
            }
        }
    }
    private func takeTurn(_ action: String, _ fields: [String: Any], pressed: Presses.Moment?, wasHere: Bool,
                          _ answer: @escaping (ConnectAnswer) -> Void) {
        guard let link, link.isAvailable, let state else { send(action, fields, answer); return }
        if wasHere, state.playing, state.activeDevice != deviceID, Presses.aboutThisSound.contains(action) { answer(.done); return }
        guard let pressed else { send(action, fields, answer); return }
        switch presses.again(action, fields, pressed: pressed, now: state, deviceID: deviceID, hasSound: hasSound) {
        case .send: send(action, fields, answer)
        case .sendThenPause:
            presses.holdTheNew()
            send(action, fields, answer)
            owe { send("pause", [:], $0) }
        case .play: send("play", ["rev": state.revision], answer)
        case .done: answer(.done)
        case .unknown: answer(ConnectAnswer(failure: .unknown))
        }
    }
    private func send(_ action: String, _ fields: [String: Any], _ answer: @escaping (ConnectAnswer) -> Void) {
        guard let link else { answer(.unanswered(.offline)); return }
        let isSong = Presses.songs.contains(action)
        presses.send(song: isSong)
        link.request(action, fields) { [self] in
            presses.answered(song: isSong); answer($0)
            if isSong, presses.underWay == 0 { goOnWithSeeks() }
        }
    }
    private func goOnWithSeeks() {
        let work = untilAnswered
        untilAnswered = []
        work.forEach { $0() }
    }

    /// The commands that wait, one after the other. Each says when it is the next one's turn.
    private func inLine(_ turn: @escaping (@escaping () -> Void) -> Void) {
        line.append(turn)
        if line.count == 1 { takeFirst() }
    }
    private func takeFirst() {
        line.first?({ [self] in line.removeFirst(); takeFirst() })
    }
    private func whenTold(_ work: @escaping () -> Void) { if presses.isTelling { untilTold.append(work) } else { work() } }
    /// What waited for the server to be told.
    func goOnWithLine() {
        guard !presses.isTelling, !untilTold.isEmpty else { return }
        let work = untilTold
        untilTold = []
        work.forEach { $0() }
    }

    // MARK: Play, pause and a seek

    /// Play, pause or a seek pressed here, in the window or on the keys. The session does it; on the device that has the sound
    /// `byItself` does, at once when the server cannot be told now, or after 3 s without an answer, unless the same was pressed
    /// again since. `done`: it is, here or there; or what the server had against it.
    func press(_ what: Presses.Wish, at seconds: Double? = nil, byItself: @escaping () -> Void, done: @escaping (ConnectFailure?) -> Void) {
        guard let link else { return }
        noticeStop()
        if what != .place { isHoldingStopped = false } // (a pause that stands is the person's own from now on)
        let press = presses.press(what), action = what == .place ? "seek" : what.rawValue
        let milliseconds = seconds.flatMap(ConnectMessage.milliseconds)
        if let milliseconds { sought = sought.suffix(4) + [milliseconds] }
        let fields: () -> [String: Any] = { milliseconds.map { ["positionMs": $0] } ?? [:] }
        let doIt: () -> Void = { [self] in
            presses.stand(press)
            if let own = milliseconds ?? ConnectMessage.milliseconds(place) { ownPosition.say(own, now: uptime) }
            if what == .play, !link.isAvailable { link.reconnect(byUser: true) } // now, not when the time between two tries is over
            byItself()
        }
        guard hasSound else { command(action, with: fields, done: done); return }
        if !link.isAvailable || presses.wish != nil || presses.isTelling {
            doIt()
            // In its place behind the others; when there is nothing, the server is told of it at the `welcome`.
            if link.isAvailable || !line.isEmpty { owe { ask(action, fields, answer: $0) } }
            done(nil); return
        }
        let doItStill: () -> Void = { [self] in
            noticeStop() // (it was stopped after this press, perhaps, which does not start it again then)
            if self.link === link, presses.isLast(press), hasSound { doIt() }
            done(nil)
        }
        let late = timing.after(Self.patience) { [self] in
            presses.owed += 1
            doItStill()
        }
        ask(action, fields) { [self] answer in
            guard !late.isOver else { paid(); return } // it was too late: done here already
            late.callOff()
            if answer.isUnanswered { doItStill(); return }
            if answer.failure == nil { followAsItIs() } // (the server did it after whatever this device had said)
            done(answer.failure)
        }
    }

    /// Paused by the computer, not in this app: done already, and it counts like a pause pressed here. (A report is refused when
    /// the session has just changed, so there is a command, too.)
    func pausedOutside() {
        guard let link, hasSound else { return }
        if link.isAvailable, presses.wish == nil, !presses.isTelling { report("paused") }
        let press = presses.press(.pause)
        presses.stand(press)
        if let own = ConnectMessage.milliseconds(place) { ownPosition.say(own, now: uptime) }
        if link.isAvailable || !line.isEmpty { owe { pauseTheSession(press, tries: 0, $0) } }
    }
    /// With the revision, so it does not reach a device that has just taken the music; once more while the music is this one's.
    private func pauseTheSession(_ press: Presses.Press, tries: Int, _ answer: @escaping (ConnectAnswer) -> Void) {
        ask("pause", { [self] in state.map { ["rev": $0.revision] as [String: Any] } ?? [:] }) { [self] in
            if $0.failure?.code == "stale", tries < 5, presses.isLast(press), state?.playing == true, state?.activeDevice == deviceID {
                pauseTheSession(press, tries: tries + 1, answer)
            } else { answer($0) }
        }
    }

    /// The music stopped here by itself: the server or the output is gone (rule T9), or the computer sleeps while nothing sounds.
    /// What was pressed to play before has ended with it, so nothing begins to sound later when nobody presses anything.
    func stoppedByItself() {
        guard let link else { return }
        let open = link.latestOpen, wasPlay = presses.wish == .play
        presses.stop(play: state?.play, open: open)
        // (While that play stood, the session was not followed. It is, when everything has its answer.)
        if wasPlay, open != nil { isWaitingForStopped = true }
    }
    /// What was asked for before that is still without an answer.
    var isStoppedOpen: Bool { presses.stoppedOpen > 0 && link?.hasOpen(upTo: presses.stoppedOpen) == true }
    /// Something has its answer. The last of what was asked for before the music stopped: a session that plays here all the same waits.
    func answered() {
        guard isWaitingForStopped, !isStoppedOpen else { return }
        isWaitingForStopped = false
        guard link?.isAvailable == true, let state else { return }
        if presses.isStopped, !presses.isTelling, state.playing, state.activeDevice == deviceID { holdTheNext(state) } else { follow(state) }
    }

    /// The session plays here, and it is not to: paused, just before the server heard that the song was over; or stopped by itself.
    /// The place is the session's own, but for one that was sought here and is not known there (`withPlace`). Nothing that somebody
    /// has done there since is undone: another try only when it was no more than the queue, or a place of this device's. After
    /// five the last one goes without the revision (somebody keeps changing the queue).
    func holdTheNext(_ session: ConnectState, withPlace: Bool = false, tries: Int = 0) {
        guard let link else { return }
        if presses.isStopped, presses.wish != .pause { isHoldingStopped = true }
        presses.stand(.pause); presses.isTelling = true
        let plays = presses.plays, revision = tries < 5 ? session.revision : nil
        let own = withPlace ? ConnectMessage.milliseconds(place) : nil
        let answered: (ConnectAnswer) -> Void = { [self] answer in
            if answer.failure?.code == "stale", presses.isStopped || presses.plays == plays, let now = state,
               now.playsAs(session) || (now.isSamePlay(as: session) && (own.map(now.isAt) == true || sought.contains(where: now.isAt))) {
                holdTheNext(now, withPlace: withPlace, tries: tries + 1)
            } else { isHoldingStopped = false; told() }
        }
        let pause: (Int?) -> Void = { revision in
            var fields: [String: Any] = [:]
            fields["rev"] = revision
            link.request("pause", fields, answer: answered)
        }
        guard let own else { pause(revision); return }
        ownPosition.say(own, now: uptime)
        var fields: [String: Any] = ["positionMs": own]
        fields["rev"] = revision
        link.request("seek", fields) { answer in
            if answer.failure == nil { pause(revision == nil ? nil : answer.revision) } else { answered(answer) }
        }
    }

    /// An own command for something that is done here already: until it is answered, that stands.
    private func owe(_ asking: (@escaping (ConnectAnswer) -> Void) -> Void) {
        presses.owed += 1
        asking { [self] _ in paid() }
    }
    private func paid() { presses.owed = max(0, presses.owed - 1); settle() }

    // MARK: Telling the server

    /// The server is told what was pressed here meanwhile: what the person hears goes on, where it is, also when another device
    /// has the session paused, and a pause stays one. Each command with the revision it was decided on, and decided anew when
    /// that is no longer the session's; at last without one (a device that keeps sending). Not when another device plays by now.
    func tell(_ wish: Presses.Wish) {
        presses.stand(wish); presses.isTelling = true
        tell(wish, tries: 0)
    }
    private func tell(_ wish: Presses.Wish, tries: Int) {
        guard tries < 8, let link, link.isAvailable, let state, tries == 0 || ended?.waits != true,
              let telling = Presses.telling(wish, state, deviceID: deviceID, key: streams.key, sure: tries < 5) else { told(); return }
        let revision = tries < 5 ? state.revision : nil
        let then: (Int?) -> Void = { [self] revision in
            // (When it ended meanwhile, the session goes on from there; and what stopped by itself is not played.)
            guard let command = telling.command, ended?.waits != true, wish != .play || trouble?.gone != true else { told(); return }
            var fields: [String: Any] = command == .transfer ? ["to": deviceID, "play": true] : [:]
            fields["rev"] = revision
            link.request(command.rawValue, fields) { [self] in told($0, wish, tries: tries) }
        }
        guard telling.place, let own = ConnectMessage.milliseconds(place) else { then(revision); return }
        ownPosition.say(own, now: uptime)
        var fields: [String: Any] = ["positionMs": own]
        fields["rev"] = revision
        link.request("seek", fields) { [self] answer in
            if answer.failure == nil { then(revision == nil ? nil : answer.revision) } else { told(answer, wish, tries: tries) }
        }
    }
    private func told(_ answer: ConnectAnswer, _ wish: Presses.Wish, tries: Int) {
        if answer.failure?.code == "stale" { tell(wish, tries: tries + 1) } else { told() }
    }
    private func told() {
        presses.isTelling = false
        settle(); goOnWithLine()
    }
    /// Nothing is told any more, nor owed: the session is right again, and is followed. (Not that of a song that is over: the answer
    /// to that is on its way.)
    func settle() {
        guard presses.wish != nil, !presses.isTelling, presses.owed == 0, link?.isAvailable == true, state != nil, ended?.waits != true else { return }
        presses.drop()
        isUnsettled = true; followAsItIs()
        // The session's clock began when the command arrived, the sound here when it was pressed, or later.
        timing.after(0.5) { [weak self] in self?.sayPlace() }
    }
    /// The session was not followed while this device had said something else of itself; it is now.
    func followAsItIs() {
        guard isUnsettled, let state else { isUnsettled = false; return }
        let open = saidStates
        saidStates = 0; isUnsettled = false
        follow(state)
        saidStates += open
    }
    func sayPlace() {
        guard presses.wish == nil, !presses.isTelling, ended == nil, trouble == nil, output.key != nil, streams.key == state?.key,
              output.isAudible || !streams.wantsPlayback else { return }
        report("position")
    }
}
