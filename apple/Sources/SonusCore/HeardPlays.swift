import Foundation

/// How long songs really sounded here (rule T10 of docs/experience/README.md; docs/protocol/connect.md, Plays). A song counts
/// as played when half of it, or 4 minutes, was heard: with Connect the server counts, by what the devices say they heard;
/// otherwise this app does. The store looks at the player twice a second, and before anything moves, and says here where it
/// is: what is jumped over, waiting for data and pauses do not add up, playing muted does.
struct HeardPlays {
    struct Play: Equatable {
        /// The session's number of this play; nil: it has none (yet).
        fileprivate(set) var number: Int?
        let trackID: String
        fileprivate(set) var milliseconds = 0.0
        /// When it was first heard.
        fileprivate(set) var began: Date?
        fileprivate(set) var counted = false
        fileprivate var told = 0
        fileprivate let id: Int
    }

    /// This start of the app: after a restart its time begins at 0 again, and the server adds both.
    let run: String
    private var plays: [Play] = []
    private var currentID: Int?
    private var sequence = 0
    private var last: (source: Int, position: Double, paused: Bool, uptime: TimeInterval)?

    /// As many plays with a number as the server still takes something for: the one that is on and the four before it.
    private static let kept = 5
    /// The position and the clock are not read at the very same moment (seconds).
    private static let slack = 0.1

    init(run: String = UUID().uuidString) { self.run = run }

    var current: Play? { plays.first { $0.id == currentID } }

    static func enough(milliseconds: Double, duration: Double) -> Bool {
        milliseconds >= min(240_000, duration > 0 ? duration * 500 : 240_000)
    }

    /// What sounds from now on belongs to this play of the song. One with a number goes on where that play was (playback came
    /// back to this device). A song that began here by itself, before its number was known, is given the number.
    mutating func begin(_ trackID: String, number: Int? = nil) {
        if let number {
            self.number(trackID, number)
            if let known = plays.first(where: { $0.number == number && $0.trackID == trackID }) { currentID = known.id; return }
        }
        sequence += 1; currentID = sequence
        plays.append(Play(number: number, trackID: trackID, id: sequence))
        let numbered = plays.filter { $0.number != nil }
        if numbered.count > Self.kept, let oldest = numbered.first { plays.removeAll { $0.id == oldest.id } }
    }

    /// The session's number for a play of the song that began here before it had one.
    mutating func number(_ trackID: String, _ number: Int) {
        guard !plays.contains(where: { $0.number == number }),
              let i = plays.firstIndex(where: { $0.number == nil && !$0.counted && $0.trackID == trackID }) else { return }
        plays[i].number = number
    }

    /// Nothing sounds here any more.
    mutating func leave() { currentID = nil }

    /// Where the sound is: `source` names what plays (another one, or the same loaded anew, is not a jump), `position` in seconds.
    mutating func look(source: Int?, position: Double, paused: Bool, uptime: TimeInterval, date: Date = Date()) {
        let was = last
        last = source.map { (source: $0, position: position, paused: paused, uptime: uptime) }
        // Paused at both looks, only a jump can have moved it.
        guard let was, was.source == source, !(was.paused && paused), let i = plays.firstIndex(where: { $0.id == currentID }) else { return }
        let seconds = min(position - was.position, uptime - was.uptime + Self.slack) // no more than the time that went by
        guard seconds > 0 else { return }
        if plays[i].began == nil { plays[i].began = date.addingTimeInterval(-seconds) }
        plays[i].milliseconds += seconds * 1000
    }

    mutating func count() { if let i = plays.firstIndex(where: { $0.id == currentID }) { plays[i].counted = true } }

    /// The plays without a number that are over, taken away: this app counts them itself, by the same rule.
    mutating func takeUnnumbered() -> [Play] {
        let over = plays.filter { $0.number == nil && $0.id != currentID }
        plays.removeAll { $0.number == nil && $0.id != currentID }
        return over
    }

    /// The plays of the session of which the server has not been told everything.
    var untold: [Play] { plays.filter { $0.number != nil && Int($0.milliseconds.rounded()) > $0.told } }
    /// What a report says of a play: all in all, so saying it again changes nothing.
    func saying(_ play: Play) -> [String: Any]? {
        guard let number = play.number, play.milliseconds > 0 else { return nil }
        return ["play": number, "trackId": play.trackID, "ms": Int(play.milliseconds.rounded()), "run": run]
    }
    /// It was sent, as `play` was then.
    mutating func told(_ play: Play) {
        if let i = plays.firstIndex(where: { $0.id == play.id }) { plays[i].told = max(plays[i].told, Int(play.milliseconds.rounded())) }
    }
}
