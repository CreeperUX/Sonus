import Foundation

/// The commands for the session, and what is pressed on this device while it has the sound: done here at once when the server
/// cannot be told now, or after 3 s without an answer, and the server hears of it when it can (docs/protocol/connect.md, What
/// each device does with a `session`). What is decided about it is in Presses.swift.
extension MusicStore {
    /// How long a press waits for the server, or for a connection (seconds).
    private static let patience = 3.0

    /// This device has the sound: the session says so, or it plays by itself.
    var hasSound: Bool { state?.activeDevice == deviceID || (presses.wish != nil && link?.isReplaced == false) }
    /// Where the sound is: a song that is over stands at its end.
    var place: Double { ended?.position ?? streams.position }

    // MARK: A command

    /// A command for the session, and what became of it: nil when the server did it. Without an answer the connection is gone,
    /// and there is a new one: it is sent once more when the session is still as it was, so nothing is done twice, and nobody's
    /// later press undone. `fields` are worked out when it is sent: what the server can do is known then.
    func command(_ action: String, with fields: @escaping () -> [String: Any], done: @escaping (ConnectFailure?) -> Void) {
        let pressed = state.map(presses.moment), isSong = Presses.songs.contains(action)
        if isSong { presses.pick() }
        ask(action, fields) { [self] answer in
            guard let pressed, let link, !link.isReplaced, answer.isUnanswered, answer.failure?.code != "away", action != "volume" else {
                done(answer.failure); return
            }
            ask(action, fields, pressed: pressed) { [self] answer in
                // Away for longer, or again, and it may have been done: seen at the next `welcome`.
                if answer.isUnanswered, isSong, hasSound, streams.key == nil || streams.wantsPlayback, presses.isLast(since: pressed), presses.wish != .pause {
                    presses.goesOn = true
                }
                done(answer.failure)
            }
        }
    }

    /// Sent now, or as soon as there is a connection and the server has been told what was pressed here meanwhile: in one line
    /// with the others that wait, in their order. What is about the sound of this device is over when another one plays by then.
    /// `pressed`: it had no answer; only when the session is still as it was.
    private func ask(_ action: String, _ fields: @escaping () -> [String: Any], pressed: Presses.Moment? = nil,
                     answer: @escaping (ConnectAnswer) -> Void) {
        guard let link else { answer(.unanswered(.offline)); return }
        if link.isAvailable, pressed == nil, action == "volume" || (!presses.isTelling && line.isEmpty) {
            send(action, fields(), answer); return
        }
        let until = timing.now() + Self.patience, wasHere = hasSound, songs = presses.sent, takesBack = link.isReplaced
        inLine { [self] next in
            // (Pressed before another connection became this device: that does not take it back.)
            guard self.link === link, takesBack || !link.isReplaced else { next(); answer(.unanswered(.offline)); return }
            link.whenReady(within: until - timing.now()) { [self] isThere in
                guard isThere, self.link === link else { next(); answer(.unanswered(.away)); return }
                whenTold { [self] in
                    takeTurn(action, fields(), pressed: pressed, wasHere: wasHere, songs: songs, answer)
                    next() // (it is sent)
                }
            }
        }
    }
    private func takeTurn(_ action: String, _ fields: [String: Any], pressed: Presses.Moment?, wasHere: Bool, songs: Int,
                          _ answer: @escaping (ConnectAnswer) -> Void) {
        guard let link, link.isAvailable, let state else { send(action, fields, answer); return }
        if wasHere, state.playing, state.activeDevice != deviceID, Presses.aboutThisSound.contains(action) { answer(.done); return }
        if action == "seek", songs != presses.sent { answer(.done); return } // it was about the song before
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
        link.request(action, fields) { [self] in presses.answered(song: isSong); answer($0) }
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
        let press = presses.press(what), action = what == .place ? "seek" : what.rawValue
        let milliseconds = seconds.flatMap(ConnectMessage.milliseconds)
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
            if answer.isUnanswered { doItStill() } else { done(answer.failure) }
        }
    }

    /// Paused by the computer, not in this app: done already, and it counts like a pause pressed here.
    func pausedOutside() {
        guard let link, hasSound else { return }
        if !link.isAvailable || presses.wish != nil || presses.isTelling { press(.pause, byItself: {}, done: { _ in }); return }
        report("paused")
        let pressed = presses.press(.pause)
        presses.stand(pressed)
        owe { ask("pause", { [:] }, answer: $0) } // (a report is refused when the session has just changed)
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
        guard tries < 8, let link, link.isAvailable, let state, tries == 0 || !isOverAndSaid,
              let telling = Presses.telling(wish, state, deviceID: deviceID, key: streams.key, sure: tries < 5) else { told(); return }
        let revision = tries < 5 ? state.revision : nil
        let then: (Int?) -> Void = { [self] revision in
            // (When it ended meanwhile, the session goes on from there.)
            guard let command = telling.command, !isOverAndSaid else { told(); return }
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
    /// The song here is over, and the server was told so: what the session is now is on its way.
    private var isOverAndSaid: Bool {
        guard let end = ended, let state else { return false }
        return !end.kept && state.activeDevice == deviceID && end.key == state.key && end.play == state.play
    }

    /// Nothing is told any more, nor owed: the session is right again, and is followed. (Not that of a song that is over: the answer
    /// to that is on its way. Without numbers nobody knows whether it was here already.)
    func settle() {
        guard presses.wish != nil, !presses.isTelling, presses.owed == 0, link?.isAvailable == true, let state,
              ended?.play == nil || !isOverAndSaid else { return }
        presses.drop()
        follow(state)
        // The session's clock began when the command arrived, the sound here when it was pressed, or later.
        timing.after(0.5) { [weak self] in self?.sayPlace() }
    }
    private func sayPlace() {
        guard presses.wish == nil, !presses.isTelling, ended == nil, trouble == nil, output.key != nil, streams.key == state?.key,
              output.isAudible || !streams.wantsPlayback else { return }
        report("position")
    }
}
