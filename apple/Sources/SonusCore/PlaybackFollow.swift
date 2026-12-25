import Foundation

/// The song that is to play cannot go on, and nothing moves on from it by itself (rules T8 and T9).
public struct PlaybackTrouble: Equatable, Sendable {
    public let message: String
    /// Nothing is wrong with the song: the server or the sound output is gone.
    let gone: Bool
    /// The session is paused here, so somebody pressing play since means trying again.
    var told: Bool
    /// The session's revision when it was last told of it.
    var revision: Int
    /// The number the session's play had then.
    var play: Int?
}

/// What happened to a song here while the connection was down, to be said when it is back.
struct Unsaid {
    enum Event: String { case ended, failed }
    let event: Event, trackID: String, position: Double
    /// The number its play had; nil: it had none, or the server has no numbers.
    var play: Int?
}

/// How this device's audio follows the user's session, or its own queue without Connect; what becomes of a song that ends or
/// cannot play; and what was heard of it.
extension MusicStore {
    var serverCounts: Bool { link?.can("counts") == true }
    var uptime: TimeInterval { timing.uptime() }
    private var title: String { current?.title ?? "这首歌" }

    // MARK: Following the session

    private var player: SessionFollow.Player {
        guard let key = streams.key else { return .init() }
        let phase: SessionFollow.Player.Phase
        if let trouble { phase = trouble.told ? .held : .failed }
        else if ended?.key == key { phase = .ended }
        else if !streams.wantsPlayback { phase = .paused }
        // (Until the session was told that it sounds again, the difference is the wait and no jump.)
        else { phase = output.isAudible && waitingSince == nil ? .playing : .loading }
        return .init(key: key, phase: phase, position: streams.position, play: ended?.play)
    }

    /// The session changed, or is there again: it is shown, and this device's audio follows it while it is the active one. What was
    /// pressed here and the server has not heard of yet stands before it (Presses).
    func follow(_ s: ConnectState) {
        match(s)
        settle() // (what stood until a song that ended here had its answer)
        goOnWithLine()
    }
    private func match(_ s: ConnectState) {
        let before = state, back = isRejoining, isHere = s.activeDevice == deviceID
        isRejoining = false
        listen()
        state = s; updateDeviceLabel()
        if back {
            // (A song this device went on to by itself is no entry of the session's.)
            presses.welcome(s, queue: sessionQueue, deviceID: deviceID, known: aloneKey == nil ? streams.key : before?.key,
                            ends: isHere && unsaid.first.map { $0.trackID == s.trackID } ?? false, sounds: sounds)
        }
        if s.key == nil || (s.playing && !isHere) { presses.drop() } // another device sounds, or none has anything to play
        let own = ownPosition.holds(for: s, now: uptime)
        if back { ownPosition.forget() } // (what the `resume` said was taken now, or never)
        if isHere, !unsaid.isEmpty, back || isSayingEnds || presses.wish == nil {
            if sayWhatEnded(s, after: before, again: back || !isSayingEnds) { isSayingEnds = true; presses.isTelling = true; return }
        }
        let said = isSayingEnds
        if said { isSayingEnds = false; presses.isTelling = false }
        if isHere, let key = s.key, let id = s.trackID, aloneKey != nil, streams.key == aloneKey, streams.song?.id == id, ended == nil, !presses.isTelling {
            // The session is where this device went on to by itself: the same sound, under the session's name for it. Where it is by
            // now, and that it is paused, the server is told; not when another song was asked for since.
            aloneKey = nil
            streams.rename(key)
            if serverCounts { heard.begin(id, number: s.play) }
            lastAudible = nil; position = streams.position
            if presses.underWay == 0 {
                show(s); playing = streams.wantsPlayback
                reportLoaded(); settleHeard(); updatePreload()
                tell(streams.wantsPlayback ? presses.wish ?? .place : .pause)
                return
            }
        }
        if said {
            // Paused here since the song ended, or stopped by itself: so is the next one.
            if isHere, s.playing, presses.wish == .pause || (trouble.map(\.gone) ?? !streams.wantsPlayback) { tell(.pause); return }
            presses.drop() // (what else was pressed was about a song that is over)
        }
        if isHere, s.playing, presses.isStopped {
            // It stopped here by itself, and nothing was pressed since. What the session plays all the same was asked for before, or
            // it has gone on there: that waits. (Not what another device begins on this one later.)
            if isStoppedOpen || isWaitingForStopped { isWaitingForStopped = true; trouble?.told = false; settleHeard(); return }
            if back, presses.mayPlay || s.key != streams.key || s.play != presses.stoppedPlay {
                // (Where it stopped, when a place was sought here: that stands.)
                trouble?.told = false; settleHeard(); holdTheNext(s, withPlace: presses.moved && s.key == streams.key); return
            }
        }
        // Nothing of what was asked for before that can play here any more: whatever does later was pressed by somebody.
        if presses.isStopped, !isHere || !s.playing, !isStoppedOpen, !isWaitingForStopped, !presses.isTelling, presses.owed == 0 { presses.begin() }
        if back, let wish = presses.wish { settleHeard(); tell(wish); return }
        // Paused just before the server heard that the song was over, and it goes on to the next one all the same: so is that one,
        // when the answer to the end is here (endAnswered).
        if isHere, s.playing, ended?.waits == true, !isAtTheEnd, isPausedHere { settleHeard(); return }
        if presses.wish != nil, streams.key != nil {
            if isHere, s.key == streams.key, let id = s.trackID, serverCounts { heard.begin(id, number: s.play) }
            // (After a seek alone it plays, or is paused, as the session says, also before the server has heard of the place.)
            if presses.wish == .place, isHere, s.key == streams.key, trouble == nil, ended == nil, saidStates == 0, s.playing != streams.wantsPlayback {
                playing = s.playing; streams.setPlaying(s.playing)
            }
            settleHeard(); updatePreload(); return
        }
        guard isHere, let key = s.key, let id = s.trackID else {
            // Another device plays, or none: the one that is left stops at once (rule 4 of the protocol).
            unsaid = []; ownPosition = OwnPosition()
            if streams.key != nil { releaseAudio() }
            show(s); position = s.position
            settleHeard(); return
        }
        show(s)
        aloneKey = nil
        if serverCounts { heard.begin(id, number: s.play) }
        // Nobody played, paused or sought in the session while the connection was down: what this device does is what is true,
        // and is said.
        let same = back && streams.key == key && ended == nil && before.map(s.playsAs) == true
        if let trouble, streams.key == key {
            // Paused there, too: play means trying again from now on. So it does when the same song begins once more, one song on
            // repeat: a higher number says so, or, from a server without numbers, any answer to that it failed.
            let again = s.play.map { $0 > trouble.play ?? $0 } ?? (!trouble.gone && s.revision > trouble.revision)
            if !s.playing || again {
                self.trouble?.told = true
                if same, trouble.gone { report("paused") }
            } else if trouble.gone, !trouble.told, presses.last != .play, s.revision != trouble.revision || same { // (not of the session as it was then)
                self.trouble?.revision = s.revision; report("paused")
            } else if !trouble.told, same { report("failed") }
        } else if same { report(streams.wantsPlayback ? "playing" : "paused") }
        if same {
            playing = trouble == nil && streams.wantsPlayback
            settleHeard(); updatePreload()
            return
        }
        // (What the system has stopped is not started again by this, nor is the next song begun. Nor by the session after a paused one:
        // a play that was pressed before the stop may be on its way.)
        if noticeStop() { settleHeard(); return }
        if s.playing, trouble?.told != false || streams.key != key { presses.begin() }
        let jumped = before.map(s.jumped) ?? false
        switch SessionFollow.step(s, deviceID: deviceID, player: player, want: s.position, jumped: jumped, own: own) {
        case .stop: releaseAudio()
        case .idle:
            if !s.playing {
                if trouble != nil { streams.seek(s.position) } // somebody may have moved it: tried again from there
                else { streams.setPlaying(false) } // the songs are over, or it was paused at its end
            } else if trouble == nil { streams.setPlaying(true) } // (the next one, that is loaded already)
            if !s.playing || trouble == nil { position = s.position }
        case .load(let key, let id, let at, let play):
            load(id, key: key, at: at, play: play)
        case .adjust(let seek, let play):
            if let seek { move(to: seek) }
            // (What this device has just said of itself stands until that has its answer.)
            isUnsettled = saidStates > 0 && play != streams.wantsPlayback
            if isUnsettled { playing = streams.wantsPlayback }
            else if !play || !standsStill { streams.setPlaying(play) } // (one that stands still at its end is over, or tick sees that it is not)
        }
        settleHeard(); updatePreload()
    }

    /// It is not to play here: paused, on whichever device, or stopped by itself.
    private var isPausedHere: Bool {
        presses.isStopped || presses.wish == .pause || (presses.wish == nil && (trouble.map(\.gone) ?? !streams.wantsPlayback))
    }
    /// The answer to a song that ended here is there, and the session was before it: at the next song, say, though a pause was
    /// pressed just before the end. That one waits, unless somebody has done something since, or play was pressed here (the server
    /// may have heard it together with the end, and it changed nothing): then the session is right.
    private func endAnswered(_ answer: ConnectAnswer) {
        ended?.waits = false
        guard let state, link?.isAvailable == true else { return }
        guard state.activeDevice == deviceID, state.playing, !isAtTheEnd, isPausedHere, !presses.isTelling, presses.owed == 0 else { settle(); return }
        if presses.last != .play || presses.plays == ended?.plays {
            if presses.isStopped, isStoppedOpen { isWaitingForStopped = true; return }
            if presses.isStopped || (answer.failure == nil && answer.revision == state.revision && presses.underWay == 0) { holdTheNext(state); return }
        }
        presses.drop() // (what was pressed was about a song that is over, or another one was asked for since)
        follow(state)
    }

    /// The session's song, for the bar. (The position of what plays here is the player's.)
    private func show(_ s: ConnectState) {
        current = s.trackID.flatMap { byID[$0] } ?? s.now
        playing = s.playing && !(trouble != nil && s.activeDevice == deviceID && s.key == streams.key)
        duration = s.duration > 0 ? s.duration : current?.duration ?? 0
        if let id = s.trackID { meet([id]) }
    }

    /// What ended here while the connection was down is said first, one song after the other: the session moves on with each,
    /// until it is at the song that plays. True: one was said, and the session that answers is waited for. `again`: from the
    /// beginning, over a new connection, say; what was said over the last one may not have been heard.
    private func sayWhatEnded(_ s: ConnectState, after before: ConnectState?, again: Bool) -> Bool {
        while let was = unsaid.first?.play, let now = s.play, now > was { unsaid.removeFirst() } // the session has gone on from it
        guard let first = unsaid.first else { return false }
        guard first.trackID == s.trackID, let key = s.key else { unsaid = []; return false }
        // Somebody paused it meanwhile: that is what they want of what plays here by now, too, unless play was pressed here. (A song
        // that cannot play is not said to have failed in a session that is paused.)
        if again, !s.playing, before.map(s.playsAs) != true, presses.wish != .play {
            if first.event == .failed { unsaid = []; return false }
            playing = false; streams.setPlaying(false)
        }
        guard let play = s.play else { // a server from before the numbers: said once
            if link?.report(first.event.rawValue, key: key, position: first.position) == true { unsaid.removeFirst() }
            return true
        }
        if !again && toldEnd == play { return true } // the answer is on its way
        if serverCounts { heard.number(first.trackID, play); tellHeard() }
        if link?.report(first.event.rawValue, key: key, position: first.position) == true { unsaid[0].play = play; toldEnd = play }
        return true
    }

    /// What `hello` says of a device that lost its connection and plays on. One that went on to the next song by itself is,
    /// for the session, at the end of the one the session still has. Nil: it is at another song than the session.
    var whatGoesOn: (playing: Bool, position: Double)? {
        guard let key = streams.key, let state else { return nil }
        if let first = unsaid.first {
            guard first.trackID == state.trackID else { return nil }
            return (first.event == .failed || streams.wantsPlayback, first.position)
        }
        guard key == state.key else { return nil }
        if ended != nil { return (state.playing, place) }
        return (streams.wantsPlayback && trouble == nil, streams.position)
    }

    // MARK: Loading

    private func load(_ id: String, key: String, at: Double, play: Bool) {
        startSong(id)
        playing = play; position = at; waitingSince = play ? uptime : nil
        if let song = byID[id], let api { streams.start(song, key: key, api: api, at: at, play: play, allowAdopt: true); return }
        // Added since the library was read, perhaps. What played before does not sound on under it.
        guard let api else { return }
        streams.expect(key, api: api, at: at, play: play)
        let load = loads
        Task {
            do {
                let song = try await stranger(id)
                guard load == loads, streams.key == key else { return }
                guard let song else { cannotPlay(); return }
                current = song
                if duration <= 0 { duration = song.duration }
                streams.start(song, key: key, api: api, at: streams.position, play: streams.wantsPlayback, allowAdopt: false)
                updatePreload()
            } catch { if load == loads { serverGone() } }
        }
    }

    /// The queue of a server without Connect is at another song.
    func localLoad(play: Bool = true, at p: Double = 0) {
        guard let id = queue.current, let song = byID[id], let api else { return }
        startSong(id)
        current = song; duration = song.duration; position = p; playing = play; waitingSince = play ? uptime : nil
        streams.start(song, key: queue.currentKey ?? id, api: api, at: p, play: play, allowAdopt: true)
        refreshQueue(); if play { save() }
    }
    /// The end of the queue: the last song stands at its beginning, to be played again (rule T2).
    func localStop() { releaseAudio(); playing = false; position = 0; save() }
    func refreshQueue() { publishQueue(queue.entries); updatePreload() }

    private func startSong(_ id: String) {
        listen()
        if !serverCounts {
            if beganAhead != id { heard.begin(id) }
            countOwn()
        }
        loads += 1; beganAhead = nil; ended = nil; trouble = nil; retriedAfter = nil; ownPosition.forget()
        waitingSince = nil; isSeeking = false; stillLooks = 0; lastAudible = nil; announced = false; isUnsettled = false
        auto.begin(); configureStreams()
        lastReport = uptime
    }

    func releaseAudio() {
        listen(); heard.leave()
        loads += 1; beganAhead = nil; ended = nil; trouble = nil; aloneKey = nil; waitingSince = nil; isSeeking = false; stillLooks = 0
        isUnsettled = false
        streams.stop()
    }
    /// To another place of the song. What it waited for before that is over.
    func move(to seconds: Double) {
        listen()
        isSeeking = output.key != nil; waitingSince = nil; stillLooks = 0
        streams.seek(seconds); position = seconds
    }

    func updatePreload() {
        // (What the session has next follows the session's song, and not another one that sounds here for now.)
        guard streams.key != nil, ended == nil, trouble == nil, link == nil || streams.key == state?.key else { return }
        streams.preload(stopAfterCurrent ? nil : (supportsConnect ? state?.nextID : queue.following).flatMap { byID[$0] })
    }

    /// Songs of the queue this app has not read yet are asked for, to be shown and to be loaded ahead.
    func meet(_ ids: [String]) {
        for id in Set(ids) where byID[id] == nil && strangers[id] == nil {
            Task {
                guard let song = try? await stranger(id) else { return }
                if current?.id == id { current = song }
                publishQueue(queueEntries); updatePreload()
            }
        }
    }
    /// Nil: the server has no such song.
    private func stranger(_ id: String) async throws -> Song? {
        if let song = byID[id] { return song }
        guard let api else { return nil }
        let asking: Task<Song?, Error> = strangers[id] ?? Task {
            do { return try await api.song(id) } catch APIError.subsonic { return nil }
        }
        strangers[id] = asking
        do {
            let song = try await asking.value
            if let song, self.api?.sessionID == api.sessionID { byID[id] = song; strangers[id] = nil }
            return song
        } catch { strangers[id] = nil; throw error }
    }

    // MARK: Ends and failures

    func finished(_ ended: Bool) {
        guard let key = output.finishedKey, key == streams.key else { return }
        heard.look(source: output.finishedSource, position: output.finishedPosition, paused: !ended, uptime: uptime)
        if ended { songEnded(key, at: output.finishedPosition) }
        else { songFailed(at: output.finishedPosition, output.finishedReason) }
    }

    private func songEnded(_ key: String, at end: Double) {
        listen(final: true)
        auto.end()
        // Its successor sounds already, if it was loaded ahead: heard from now on, whatever number it gets.
        let next = streams.following
        guard link != nil else {
            failures = 0
            if let next { beganAhead = next.id; heard.begin(next.id) }
            if queue.next(ended: true) != nil { localLoad() } else { localStop() }
            return
        }
        guard let s = state, hasSound, let song = streams.song else { releaseAudio(); return }
        tellHeard()
        if let next { beganAhead = next.id; heard.begin(next.id) }
        endCount += 1
        let number = endCount
        ended = (key: key, position: end, play: s.play, kept: false, waits: false, number: number, plays: presses.plays)
        let isSaid = key == s.key && link?.report("ended", key: key, position: end) { [weak self] in
            if let self, self.ended?.number == number, self.ended?.waits == true { self.endAnswered($0) }
        } == true
        if isSaid { ended?.waits = true } else { goOnAlone(after: song) }
    }

    /// The connection is down, and a song ended here that the session does not know of (or was told of when nobody listened
    /// any more): this device goes on with what it has, and says so when it is back. Not when the songs are over, and the session
    /// knows: its play has another number then.
    func goOnAlone() {
        guard let end = ended, hasSound, let s = state, let song = streams.song else { return }
        guard s.playing || presses.wish == .play || (end.play != nil && end.play == s.play) else { return }
        goOnAlone(after: song)
    }
    /// The song that is over here once more, from there: it was pressed, and nothing follows it here. That it had ended nobody
    /// needs to hear any more.
    func beginAgain(at seconds: Double, play: Bool) {
        guard let song = streams.song, let key = streams.key, let api else { return }
        if ended?.kept == true, unsaid.last?.trackID == song.id { unsaid.removeLast() }
        if !play, trouble?.gone == true { presses.holdTheNew() } // (it had stopped here, and a seek does not start it)
        startSong(song.id)
        playing = play; position = seconds; waitingSince = play ? uptime : nil
        if let own = ConnectMessage.milliseconds(seconds) { ownPosition.say(own, now: uptime) }
        streams.start(song, key: key, api: api, at: seconds, play: play, allowAdopt: false)
    }
    private func goOnAlone(after song: Song) {
        guard let end = ended, !end.kept else { return }
        ended?.kept = true
        // (A song this device went on to by itself has no number.)
        unsaid.append(Unsaid(event: .ended, trackID: song.id, position: end.position, play: end.key == aloneKey ? nil : end.play))
        guard let next = streams.following, let api else { playing = false; return }
        aloneCount += 1
        let alone = "alone\(aloneCount)", at = output.position
        startSong(next.id)
        aloneKey = alone; current = next; duration = next.duration; position = at
        streams.start(next, key: alone, api: api, at: at, play: streams.wantsPlayback, allowAdopt: true) // (paused since it ended: so is this one)
    }

    private func songFailed(at place: Double, _ reason: AudioFailure) {
        if streams.retryAtOrigin(at: place) { return }
        streams.seek(place)
        if reason == .output { hold("声音输出出错，“\(title)”停在这里。", gone: true); return }
        let load = loads, asked = uptime
        askServer(api) { [self] answers in
            guard load == loads, trouble == nil, streams.key != nil else { return }
            guard answers else { serverGone(); return }
            // The network was away a moment ago and is back: once more from the same place, and again when it sounded since.
            let sounded = heard.current?.milliseconds ?? 0
            if reason == .network || uptime - asked > 1, retriedAfter.map({ sounded > $0 + 3000 }) ?? true {
                retriedAfter = sounded; streams.reopen(play: streams.wantsPlayback); return
            }
            if !streams.retryAsMP3(at: streams.position) { cannotPlay() }
        }
    }

    private func serverGone() { hold("连不上服务器，“\(title)”停在这里。", gone: true) }

    /// This song cannot play here. With a session the server goes on to the next and says so; without one this app does,
    /// five songs in a row at the most (rule T8).
    private func cannotPlay() {
        if link != nil { hold("无法播放“\(title)”。", gone: false); return }
        guard playing else { hold("无法播放“\(title)”。", gone: false); return }
        failures += 1
        let name = title
        if failures >= 5 { hold("无法播放“\(name)”；连续 5 首都无法播放，已停止播放。", gone: false); failures = 0 }
        else if queue.next() != nil { notices.say("无法播放“\(name)”，已跳到下一首。", .warning); localLoad() }
        else { hold("无法播放“\(name)”，后面没有歌曲了。", gone: false) }
    }

    /// The song stays where it is, silent, to be tried again. The session hears "paused" when nothing is wrong with the song
    /// and "failed" when there is; nothing when it is paused already: told that a song it does not play cannot play, it
    /// would move on, for ever with repeat.
    private func hold(_ message: String, gone: Bool) {
        listen()
        if gone { stoppedByItself() }
        let told = link != nil && state?.playing == false
        streams.halt()
        trouble = PlaybackTrouble(message: message, gone: gone, told: told, revision: state?.revision ?? 0, play: state?.play)
        position = streams.position; playing = false; waitingSince = nil; stillLooks = 0
        if link != nil && !told {
            report(gone ? "paused" : "failed")
            // Nobody hears it now: said when the connection is back, and the session goes on from there.
            if !gone, !connected, let song = streams.song {
                unsaid.append(Unsaid(event: .failed, trackID: song.id, position: position, play: streams.key == aloneKey ? nil : state?.play))
            }
        }
        // (A song that failed in a session that plays: the server says what becomes of it.)
        if gone || told || !connected { troubleNotice = notices.say(message, .failure, action: "重试") { [weak self] in self?.resume() } }
    }
    /// The song that stands here once more, from its place.
    func retryHere() {
        guard trouble != nil, streams.key != nil else { return }
        if unsaid.last?.event == .failed { unsaid.removeLast() }
        trouble = nil; retriedAfter = nil; lastAudible = nil; loads += 1; playing = true; waitingSince = uptime
        if streams.song != nil { streams.reopen(play: true) }
        else if let key = state?.key, let id = state?.trackID { load(id, key: key, at: streams.position, play: true) }
    }

    // MARK: Reports

    func report(_ event: String) {
        guard connected, state?.activeDevice == deviceID, let key = streams.key else { return }
        let isState = event == "playing" || event == "paused"
        if isUnsettled, isState || event == "position" { return }
        listen()
        let play: HeardPlays.Play? = event == "loaded" || !serverCounts ? nil : heard.current
        let saying = play.flatMap(heard.saying)
        let length = event == "loaded" ? output.duration : nil, at = place
        let isAnswered: (ConnectAnswer) -> Void = { [weak self] answer in
            guard let self, isState else { return }
            self.saidStates = max(0, self.saidStates - 1)
            if self.saidStates == 0 { self.followAsItIs() }
            if answer.failure?.code == "stale" { self.sayPlace() } // (somebody did something meanwhile, and the place is not known there)
        }
        if link?.report(event, key: key, position: at, duration: length, heard: saying, answer: isAnswered) == true {
            if isState { saidStates += 1 }
            if isState || event == "position", let ms = ConnectMessage.milliseconds(at) { ownPosition.say(ms, now: uptime) }
            if let play, saying != nil { heard.told(play) }
            if event == "playing" || event == "position" { lastReport = uptime }
        }
    }
    func reportLoaded() { if aloneKey == nil { report("loaded") } }

    // MARK: What was heard

    /// Looks where the sound is. A play that was heard long enough is counted: by the server, which is told now, or by this
    /// app when the server does not count, or when it had no number for the play and never will.
    func listen(final: Bool = false) {
        if !final { heard.look(source: output.source, position: output.position, paused: !output.isAudible, uptime: uptime) }
        guard let play = heard.current, !play.counted, HeardPlays.enough(milliseconds: play.milliseconds, duration: length(of: play)) else { return }
        if play.number != nil { heard.count(); tellHeard() }
        else if !serverCounts { heard.count(); count(play) }
    }
    private func length(of play: HeardPlays.Play) -> Double {
        if let known = byID[play.trackID]?.duration, known > 0 { return known }
        return current?.id == play.trackID ? output.duration ?? duration : 0
    }
    private func count(_ play: HeardPlays.Play) {
        guard let api else { return }
        Task {
            guard (try? await api.scrobble(id: play.trackID, submission: true, at: play.began)) != nil else { return }
            if !hasMarks { applyOwnPlay(play.trackID, at: play.began ?? Date()) }
        }
    }
    /// Tells the server what it does not know yet of the plays that have a number.
    func tellHeard() {
        guard serverCounts, let link else { return }
        for play in heard.untold { if let saying = heard.saying(play), link.report(heard: saying) { heard.told(play) } }
    }
    /// The plays that never got a number and are over: this app counts them, by the same rule.
    func countOwn() {
        for play in heard.takeUnnumbered() where !play.counted && HeardPlays.enough(milliseconds: play.milliseconds, duration: length(of: play)) { count(play) }
    }
    private func settleHeard() {
        tellHeard()
        if unsaid.isEmpty { countOwn() }
    }

    // MARK: Twice a second

    func tick() {
        listen()
        guard streams.key != nil else { if let state { show(at: state.position) }; return }
        guard trouble == nil, ended == nil else { return }
        let now = uptime, audible = output.isAudible, wanted = streams.wantsPlayback
        show(at: streams.position)
        if audible {
            // The session's clock went on while this waited: put right, or the wait would be taken for a jump.
            let waited = waitingSince != nil && lastAudible == true
            failures = 0; waitingSince = nil; stillLooks = 0
            if waited { report("position") }
        } else if !wanted { waitingSince = nil; stillLooks = 0 }
        else if isHeldBySystem() { stopHere(); return }
        else {
            if waitingSince == nil { waitingSince = now }
            // Also when it waits to begin, or after a seek (rule S2).
            if let since = waitingSince, now - since >= AutoQuality.patience, streams.plan?.requestedTier != nil {
                auto.wait(most: quality.maxDownshift(metered: metered)); configureStreams()
            }
            // A player may wait for ever, and say nothing, when its server is gone (rule T9).
            if let since = waitingSince, now - max(since, askedAt) >= 10 { askWhetherServerIsThere(now) }
        }
        if !isUnsettled, output.key != nil, lastAudible != audible, audible || !output.wantsPlayback {
            lastAudible = audible; report(audible ? "playing" : "paused")
        }
        guard audible, let api, let current else { return }
        if !announced { announced = true; Task { try? await api.scrobble(id: current.id, submission: false) } }
        if now - lastReport >= 30 { lastReport = now; if link != nil { report("position") } else { save() } }
    }
    private func show(at seconds: Double) { if position != seconds { position = seconds } }
    /// It sounded, nobody here stopped it, and the system's player stands still all the same: the output went, say. It waits
    /// for nothing then, and is not to be said to play.
    var standsStill: Bool { streams.wantsPlayback && output.key != nil && !isSeeking && isStoppedBySystem() }
    /// In its last second: the song that stands still may just be over, and that is said in a moment.
    private var isAboutToEnd: Bool {
        let length = output.duration ?? duration
        return length > 0 && streams.position > length - 1
    }
    /// Before anything that may start the player: when the system has stopped it, and tick has not counted that yet, it counts now. What
    /// is pressed comes after it then, and a session does not undo it.
    @discardableResult func noticeStop() -> Bool {
        guard standsStill, !isAboutToEnd else { return false }
        stopHere()
        return true
    }
    /// Seen three times: not when it has only just ended or failed.
    private func isHeldBySystem() -> Bool {
        guard standsStill else { stillLooks = 0; return false }
        stillLooks += 1
        return stillLooks > 2
    }

    /// Paused by the computer and not by the user: the session is told.
    func stopHere() {
        listen()
        playing = false; streams.setPlaying(false); waitingSince = nil; stillLooks = 0
        if link != nil { lastAudible = false; pausedOutside() } else { save() }
    }

    // MARK: The computer

    /// Sleep ends the sound, and nothing sounds again by itself afterwards: another device may have taken playback meanwhile. Nor
    /// does what was asked for just before, and does not sound yet.
    public func systemWillSleep() { if trouble == nil, streams.wantsPlayback { stopHere() } else { stoppedByItself() } }
    /// (What the server still said while the computer fell asleep may have started it.) The connection may be dead without a word: a
    /// new one, before anything else.
    public func systemDidWake() {
        if trouble == nil, streams.wantsPlayback { stopHere() }
        link?.renew()
    }

    /// The output that was chosen here is gone (rule T9): the song stays where it is, and does not come out of another one
    /// unasked.
    public func outputLost(_ name: String) {
        guard trouble == nil, streams.wantsPlayback else {
            // Nothing sounds, and a play or a song that was asked for here has no answer yet: that ends with it, as before a sleep.
            if state?.activeDevice == nil || state?.activeDevice == deviceID, link?.hasOpen(Presses.sounding) == true || !line.isEmpty { stoppedByItself() }
            return
        }
        hold("“\(name)”断开了，“\(title)”停在这里。", gone: true)
    }

    private func askWhetherServerIsThere(_ now: TimeInterval) {
        askedAt = now
        let load = loads
        askServer(api) { [self] answers in
            if !answers, load == loads, waitingSince != nil, trouble == nil { serverGone() }
        }
    }
}
