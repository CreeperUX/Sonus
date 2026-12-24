import Foundation

/// Whether the session's position is still the one this device reported (docs/protocol/connect.md, What each device does with a
/// session). Its clock is off then, by the way to the server and by what was waited for data, and is nothing to seek for.
struct OwnPosition {
    /// Said, and not seen in a session yet: several may be on their way on a slow connection. (One the server refused, because
    /// somebody had just moved the song, never comes back.)
    private var said: [(ms: Int, time: TimeInterval)] = []
    private var taken: (ms: Int, at: Double)?
    /// No answer takes longer: the connection is given up before (ConnectLink).
    private static let patience: TimeInterval = 30

    mutating func say(_ ms: Int, now: TimeInterval) { said.append((ms: ms, time: now)) }
    /// What is not answered by now never will be: the connection was another one, or the song.
    mutating func forget() { said = [] }
    mutating func holds(for session: ConnectState, now: TimeInterval) -> Bool {
        said.removeAll { now - $0.time > Self.patience }
        if let i = said.firstIndex(where: { session.isAt($0.ms) }) { taken = (ms: said[i].ms, at: session.at); said.removeSubrange(...i) }
        // Both: a seek may reach the server in the same millisecond as the report, and somebody may seek to the same place later.
        return taken.map { session.at == $0.at && session.isAt($0.ms) } ?? false
    }
}

/// What this device's player does to match the session (docs/protocol/connect.md, What each device does with a session).
enum SessionFollow {
    /// The player as it is.
    struct Player: Equatable {
        enum Phase {
            case none, loading, playing, paused
            /// The song reached its end here, and the session was told.
            case ended
            /// It does not play here, and the session was told.
            case failed
            /// The same, and the session is paused on it: somebody pressing play since means trying it again (rule T9).
            case held
        }
        /// The session's entry it has loaded.
        var key: String?
        var phase = Phase.none
        var position = 0.0 // seconds
        /// The number the play that ended had.
        var play: Int?
    }

    enum Step: Equatable {
        /// Not the active device, or nothing to play: silence.
        case stop
        /// Nothing to do: it failed or ended here, and the session has not moved yet.
        case idle
        case load(key: String, trackID: String, at: Double, play: Bool)
        /// The right song: moved to `seek`, if at all, playing or not.
        case adjust(seek: Double?, play: Bool)
    }

    /// `want`: where the session is now. `jumped`: somebody moved it since the last one, so a song that still loads is moved too.
    /// `own`: the position is still the one this device reported (OwnPosition).
    static func step(_ session: ConnectState, deviceID: String, player: Player, want: Double, jumped: Bool = false, own: Bool = false) -> Step {
        guard session.activeDevice == deviceID, let key = session.key, let trackID = session.trackID else {
            return player.key == nil && player.phase == .none ? .idle : .stop
        }
        let load = Step.load(key: key, trackID: trackID, at: want, play: session.playing)
        guard key == player.key else { return load }
        switch player.phase {
        case .none: return load
        case .failed: return .idle
        case .held: return session.playing ? load : .idle
        case .ended:
            // Played again when the session plays on: repeat one, or play after the end. The number says so; without one, a
            // session that is still near the song's end has not heard of it yet.
            let again: Bool
            if let was = player.play, let now = session.play { again = was != now }
            else { again = session.duration <= 0 || want < session.duration - 2 }
            return session.playing && again ? load : .idle
        case .loading, .playing, .paused:
            // The server's clock goes on while a song loads: only a jump may interrupt that.
            let off = !own && abs(player.position - want) > 1.5 && (player.phase != .loading || jumped)
            return .adjust(seek: off ? want : nil, play: session.playing)
        }
    }
}
