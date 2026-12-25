import Foundation

/// What was pressed on this device while it has the sound, and the session has not heard of yet (docs/protocol/connect.md, What
/// each device does with a `session`). Only what is decided about it: PlaybackPresses.swift sends the commands, and the player
/// does as it is told there.
struct Presses {
    /// What was pressed last and is done here already: it stands, whatever an older session says, until the server has heard of it.
    /// `place`: a seek alone, so playing or paused is as the session says.
    enum Wish: String { case play, pause, place }

    /// The commands for another song.
    static let songs: Set<String> = ["next", "previous", "jump", "playContext"]
    /// Those that something sounds after.
    static let sounding = songs.union(["play"])
    /// The ones about the music that sounds here. When another device plays by the time they can be sent, they are over.
    static let aboutThisSound: Set<String> = ["play", "pause", "seek", "next", "previous"]

    private(set) var wish: Wish?
    /// Sought here, and the session does not know the place yet.
    private(set) var moved = false
    /// The server hears of it right now, or of the songs that ended here meanwhile. The commands pressed since wait for that.
    var isTelling = false
    /// Own commands for what is done here already, without an answer yet.
    var owed = 0

    /// The songs that were asked for here, and those of them that were sent to the server.
    private(set) var picked = 0, sent = 0
    /// How many of these have no answer yet: the session is on its way to another song.
    private(set) var underWay = 0
    /// How often play or pause, or a place, was pressed; which of the first two it was.
    private(set) var plays = 0, places = 0, last: Wish?
    /// `picked` when the wish to play or pause was pressed.
    private var pickedThen = 0

    /// A song was asked for here on a connection that was dead, and nobody knows whether the server heard it.
    var goesOn = false

    /// The music stopped here by itself (rule T9, or the computer sleeps), and nothing has been pressed, nor has it played, since:
    /// a play or a song that was asked for before has ended with it. (Over, too, when none of that can play here any more.) How
    /// often that has happened.
    private(set) var isStopped = false, stops = 0
    /// Then: the session's play, the latest command that was on its way to the server (0: none), and whether a play was, or
    /// stood here, so the server may have it.
    private(set) var stoppedPlay: Int?, stoppedOpen = 0, mayPlay = false

    /// The session as the last `welcome` brought it, before this device said anything over the new connection.
    private(set) var welcomed: ConnectState?
    private var welcomedQueue = ConnectQueue.empty
    /// Something was heard here then.
    private var sounded = false

    // MARK: Pressed

    /// A press, to be known again by. `waits`: a seek, for the answer to a song that was asked for before it.
    struct Press { let what: Wish; fileprivate let number, picked: Int, waits: Bool }
    mutating func press(_ what: Wish) -> Press {
        if what == .place { places += 1 } else { plays += 1; last = what; isStopped = false }
        return Press(what: what, number: what == .place ? places : plays, picked: picked, waits: what == .place && underWay > 0)
    }
    /// Not pressed again since. (Nor was a song asked for, which a pause before it is not about, nor a seek that waits for the one before.)
    func isLast(_ press: Press) -> Bool {
        press.number == (press.what == .place ? places : plays) && ((press.what != .pause && !press.waits) || press.picked == picked)
    }
    /// It is done here now, and stands.
    mutating func stand(_ press: Press) {
        if press.what == .place { wish = wish ?? .place; moved = true } else { wish = press.what; pickedThen = press.picked }
    }
    /// The songs that sound here are told next, or their places.
    mutating func stand(_ what: Wish) { wish = what }
    mutating func drop() { wish = nil; moved = false }

    /// It stopped by itself. A play that stands ends with it, and is no pause: nothing is told of it. (A seek stands.)
    mutating func stop(play: Int?, open: Int?) {
        mayPlay = open != nil || wish == .play || (isStopped && mayPlay)
        _ = press(.pause)
        isStopped = true; stops += 1; stoppedPlay = play; stoppedOpen = open ?? 0; goesOn = false
        if wish == .play { rest() }
    }
    /// What was pressed to play or pause does not stand any more.
    mutating func rest() { wish = moved ? .place : nil }
    /// It plays again, or whatever plays here later was pressed by somebody.
    mutating func begin() { isStopped = false }

    mutating func pick() { picked += 1; isStopped = false }
    mutating func send(song: Bool) { if song { sent += 1; underWay += 1 } }
    mutating func answered(song: Bool) { if song { underWay = max(0, underWay - 1) } }
    /// The new song waits: a pause was pressed after it.
    mutating func holdTheNew() { wish = .pause; pickedThen = picked }

    // MARK: A connection begins

    /// `session`: what the `welcome` brought. `known`: the entry of the session this device was at. `ends`: it still has to be
    /// told of songs that ended here.
    /// `sounds`: something is heard here still.
    mutating func welcome(_ session: ConnectState, queue: ConnectQueue = .empty, deviceID: String, known: String?, ends: Bool, sounds: Bool = true) {
        welcomed = session; welcomedQueue = queue; sounded = sounds
        let isHere = session.activeDevice == deviceID, elsewhere = session.key != nil && session.key != known
        // Paused here, then a song was asked for, and the server had heard both: it plays.
        if wish == .pause, pickedThen != picked, isHere, session.playing, elsewhere { drop() }
        // The server had heard of the song, and the session has stopped at it since, because this device was away. (When nothing is
        // heard here by now, nothing begins by itself.)
        if goesOn, sounds, wish != .pause, known != nil, elsewhere, session.stopped(without: deviceID) { wish = .play }
        goesOn = false
        // As it was pressed: the `resume` said so.
        if !ends, owed == 0, isHere, known != nil, session.key == known, !moved, session.playing == (wish == .play) { drop() }
    }

    /// What the server is told of a wish: the place, when the session is at the song that sounds here, and then a command.
    struct Telling: Equatable {
        enum Command: String { case play, pause, transfer }
        let place: Bool
        let command: Command?
    }
    /// Nil: nothing. `sure`: the commands carry the revision this is decided on, so what the session is already need not be said.
    static func telling(_ wish: Wish, _ session: ConnectState, deviceID: String, key: String?, sure: Bool) -> Telling? {
        let isElsewhere = session.activeDevice != nil && session.activeDevice != deviceID
        guard session.key != nil, !isElsewhere || (!session.playing && wish == .play) else { return nil }
        let command: Telling.Command?
        switch wish {
        case .place: command = nil
        case .play: command = isElsewhere ? .transfer : sure && session.playing ? nil : .play
        case .pause: command = session.activeDevice == nil || (sure && !session.playing) ? nil : .pause
        }
        return Telling(place: session.key == key, command: command)
    }

    // MARK: No answer

    /// The session when a command was pressed, and the songs that were queued by hand.
    struct Moment {
        fileprivate let revision: Int, play: Int?, key: String?, now: Double, here: TimeInterval // (the server's clock, and this device's)
        fileprivate let plays, stops: Int, manual: Set<String>
    }
    func moment(_ session: ConnectState, queue: ConnectQueue = .empty) -> Moment {
        Moment(revision: session.revision, play: session.play, key: session.key, now: session.serverNow, here: session.hereNow, plays: plays, stops: stops,
               manual: Set(queue.manual.map(\.key)))
    }
    func isLast(since moment: Moment) -> Bool { plays == moment.plays }
    /// It has stopped here by itself since: a song that was asked for then has ended with it.
    func hasStopped(since moment: Moment) -> Bool { stops != moment.stops }

    enum Again: Equatable {
        /// Once more. `thenPause`: a pause was pressed since, so the new song waits.
        case send, sendThenPause
        /// The server did it, and the session stopped at the new song because this device was away: it is to be heard here.
        case play
        /// Nothing: the session is what was asked for.
        case done
        /// Nobody knows, and it is not done twice: the person is told.
        case unknown
    }
    /// What becomes of a command without an answer when there is a new connection. Sent once more only when the session is still as
    /// it was at the press: the same revision, or, for a command about what plays, nobody has played, paused, sought or gone to
    /// a song since, by the server's clock (also by the `welcome`'s word of it: what was known of it at the press may have been old). The
    /// session of the `welcome` counts; `now`: what has become of it.
    func again(_ action: String, _ fields: [String: Any], pressed: Moment, now: ConnectState, deviceID: String, hasSound: Bool) -> Again {
        guard let was = welcomed else { return .unknown }
        let isSong = Self.songs.contains(action), isPaused = plays != pressed.plays && last == .pause
        if action == "play", isPaused { return .done } // (a pause was pressed since, or it stopped by itself)
        let isStill = was.revision == pressed.revision || ((isSong || ["play", "pause", "seek"].contains(action)) && was.at <= min(pressed.now, was.serverTime(at: pressed.here)))
        if isStill { return isSong && isPaused && hasSound ? .sendThenPause : .send }
        // (When the old song was not heard any more, nothing begins by itself.)
        if isSong, now.stopped(without: deviceID), was.play != pressed.play || was.key != pressed.key, isPaused || sounded { return isPaused ? .done : .play }
        return Self.shows(was, welcomedQueue, action, fields, pressed: pressed) ? .done : .unknown
    }
    /// The session, or its queue, is what was asked for. (Where a song that was dragged is now does not say so, nor that one of the
    /// list is gone: the others of the list have other keys then.)
    private static func shows(_ session: ConnectState, _ queue: ConnectQueue, _ action: String, _ fields: [String: Any], pressed: Moment) -> Bool {
        switch action {
        case "play": return session.playing
        case "pause": return !session.playing
        case "seek": return (fields["positionMs"] as? Int).map(session.isAt) ?? false
        case "jump": return session.key != nil && session.key == fields["entry"] as? String
        case "mode": return session.mode.rawValue == fields["mode"] as? String
        case "playContext":
            let context = fields["context"] as? [String: String], start = fields["startId"] as? String
            return session.playing && context != nil && session.context?.kind == context?["kind"] && session.context?.id == context?["id"]
                && (start == nil || session.trackID == start)
        case "transfer":
            guard let to = fields["to"] as? String, session.activeDevice == to else { return false }
            return (fields["play"] as? Bool).map { $0 == session.playing } ?? true
        case "stopAfterCurrent": return session.stopAfterCurrent == fields["on"] as? Bool
        case "add":
            let new = queue.manual.filter { !pressed.manual.contains($0.key) }.map(\.trackId), ids = fields["ids"] as? [String] ?? []
            return !ids.isEmpty && new.count >= ids.count && (0...(new.count - ids.count)).contains { Array(new[$0..<($0 + ids.count)]) == ids }
        case "remove":
            let keys = Set(fields["entries"] as? [String] ?? [])
            return !keys.isEmpty && keys.isSubset(of: pressed.manual) && !queue.manual.contains { keys.contains($0.key) }
                && session.key.map { !keys.contains($0) } ?? true // (nor has it begun)
        case "clear":
            return (fields["manual"] as? Bool).map { manual in !queue.entries.contains { $0.manual == manual } } ?? false
        default: return false
        }
    }
}
