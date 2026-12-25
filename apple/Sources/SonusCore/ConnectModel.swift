import Foundation

public struct ConnectDevice: Decodable, Equatable, Sendable {
    public let id: String
    public let name: String
    public let canPlay: Bool

    public let kind: String
    public let volume: Double
    public let muted: Bool

    public init(id: String, name: String, canPlay: Bool, kind: String = "other", volume: Double = 1, muted: Bool = false) {
        self.id = id; self.name = name; self.canPlay = canPlay; self.kind = kind
        self.volume = min(1, max(0, volume)); self.muted = muted
    }

    private enum CodingKeys: String, CodingKey { case id, name, canPlay, kind, volume, muted }
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        try self.init(id: c.decode(String.self, forKey: .id), name: c.decode(String.self, forKey: .name),
                      canPlay: c.decode(Bool.self, forKey: .canPlay), kind: c.decodeIfPresent(String.self, forKey: .kind) ?? "other",
                      volume: c.decodeIfPresent(Double.self, forKey: .volume) ?? 1, muted: c.decodeIfPresent(Bool.self, forKey: .muted) ?? false)
    }
}

/// What playback comes from: an album, a playlist, an artist, a search… (`session.context`). The kinds and ids are those of
/// the other clients, so that a page here knows what another device started.
public struct PlaybackContext: Equatable, Hashable, Sendable {
    public let kind, id, label: String
    public init(kind: String, id: String, label: String) { self.kind = kind; self.id = id; self.label = label }
    /// The same album, playlist or artist, whatever it is called by now.
    public func isSame(as other: PlaybackContext?) -> Bool { kind == other?.kind && id == other?.id }
}

/// The user's one playback session as the server last said it.
public struct ConnectState: Sendable {
    public let key: String?
    public let trackID: String?
    public let activeDevice: String?
    public let lastDeviceName: String?
    let lastDeviceID: String?
    public let playing: Bool
    public let duration: Double
    public let revision: Int
    public let queueRevision: Int
    /// The number of this play of the song (docs/protocol/connect.md, Plays); nil: a server from before it had one.
    public let play: Int?
    public let mode: PlaybackOrder
    public let stopAfterCurrent: Bool
    public let context: PlaybackContext?
    public let nextID: String?
    public let now: Song?
    private let reportedPosition: Double
    /// When the position was that one (ms, on the server's clock).
    let at: Double
    private let serverTime: Double
    private let received: TimeInterval
    private let clock: @Sendable () -> TimeInterval

    /// The server's clock now (ms).
    var serverNow: Double { serverTime(at: hereNow) }
    /// This device's clock now, for `serverTime(at:)`.
    var hereNow: TimeInterval { clock() }
    /// The server's clock (ms) at that time of this device's, by what this session said of it.
    func serverTime(at here: TimeInterval) -> Double { serverTime + (here - received) * 1000 }
    /// Seconds on the server's timeline. A retained snapshot advances while playing.
    public var position: Double { position(at: serverNow) }
    func position(at time: Double) -> Double {
        guard playing else { return reportedPosition }
        let projected = reportedPosition + max(0, time - at) / 1000
        // A device can report beyond the library's duration (e.g. a VBR file).
        return duration > 0 ? min(projected, max(duration, reportedPosition)) : projected
    }

    /// The position the server has is the one that was said to it.
    func isAt(_ milliseconds: Int) -> Bool { ConnectMessage.milliseconds(reportedPosition) == milliseconds }

    /// Nobody played, paused or sought since `other`, and the same song is on. (The queue may be another one.)
    func playsAs(_ other: ConnectState) -> Bool {
        key == other.key && play == other.play && playing == other.playing && reportedPosition == other.reportedPosition && at == other.at
    }
    /// Somebody went to another place of the song since `other`; not that its clock went on. (By the server's clock alone: this
    /// device's idea of it is off by the way each message took.)
    func jumped(from other: ConnectState) -> Bool {
        key == other.key && abs(reportedPosition - other.reportedPosition - (other.playing ? max(0, at - other.at) / 1000 : 0)) > 1.5
    }
    /// The same play goes on as in `other`, whatever its place is by now.
    func isSamePlay(as other: ConnectState) -> Bool {
        key == other.key && play == other.play && playing == other.playing && activeDevice == other.activeDevice
    }
    /// Nobody plays, and that device was the last that did: it was away for too long, or the server stopped.
    func stopped(without device: String) -> Bool { !playing && activeDevice == nil && lastDeviceID == device }

    fileprivate init(_ session: WireSession, serverTime: Double, clock: @escaping @Sendable () -> TimeInterval) {
        key = session.current?.key
        trackID = session.current?.trackId
        activeDevice = session.activeDevice
        lastDeviceName = session.lastDevice?.name; lastDeviceID = session.lastDevice?.id
        playing = session.playing
        reportedPosition = max(0, session.positionMs / 1000)
        duration = max(0, session.durationMs / 1000)
        revision = session.rev
        queueRevision = session.queueRev ?? 0
        play = session.play
        mode = session.mode.flatMap(PlaybackOrder.init(rawValue:)) ?? .default
        stopAfterCurrent = session.stopAfterCurrent ?? false
        context = session.context.map { PlaybackContext(kind: $0.kind ?? "", id: $0.id ?? "", label: $0.label ?? "") }
        nextID = session.next
        if let id = session.current?.trackId, let item = session.now {
            now = Song(id: id, title: item.title ?? id, artist: item.artist ?? "", album: item.album ?? "",
                       albumId: item.albumId, coverArt: item.coverArt, duration: duration)
        } else { now = nil }
        at = session.at; self.serverTime = serverTime; self.clock = clock; received = clock()
    }
}

/// The session's queue: the context in playback order, and the songs queued by hand.
struct ConnectQueue: Decodable, Equatable {
    struct Manual: Decodable, Equatable { let key, trackId: String }
    let queueRev, pointer: Int
    let order: [String]
    let manual: [Manual]
    static let empty = Self(queueRev: 0, pointer: -1, order: [], manual: [])

    /// What the queue panel lists, by the keys the server knows it by.
    var entries: [PlaybackQueueEntry] {
        let count = pointer >= order.count ? order.count : max(-1, pointer) + 1
        return manual.map { .init(id: $0.key, trackID: $0.trackId, manual: true) } +
            order.indices.dropFirst(count).map { .context(index: $0, trackID: order[$0]) }
    }
    /// The song the context is at: the one that plays, or the one a hand-queued song came after.
    var contextSong: String? { order.indices.contains(pointer) ? order[pointer] : nil }
}

/// A refusal of the server, or no answer. `message` is for people.
public struct ConnectFailure: Error, LocalizedError, Equatable, Sendable {
    public let code, message: String
    public var errorDescription: String? { message }
    /// The session moved on meanwhile, and what it is now is on its way: nothing to tell the user.
    public var isQuiet: Bool { code == "stale" || code == "notActive" }
    static let offline = Self(code: "offline", message: "正在重新连接服务器，稍后再试。")
    static let timeout = Self(code: "timeout", message: "服务器没有回应，稍后再试。")
    /// There was no connection, and none came while it was waited for: the server was not asked.
    static let away = Self(code: "away", message: offline.message)
    /// No answer, and the session has changed since: nobody knows whether it was done.
    static let unknown = Self(code: "unknown", message: timeout.message)
}

/// What became of a command: the server did it, refused it, or gave no answer.
struct ConnectAnswer: Equatable {
    /// Nil: it was done.
    var failure: ConnectFailure?
    /// The session's, after it.
    var revision: Int?
    /// The connection closed or was given up, or there was none. (The server has a refusal with the code `offline`, too.)
    var isUnanswered = false

    static let done = Self()
    static func unanswered(_ why: ConnectFailure) -> Self { Self(failure: why, isUnanswered: true) }
}

private struct WireSession: Decodable {
    struct Entry: Decodable { let key, trackId: String }
    struct LastDevice: Decodable { let id: String?; let name: String }
    struct Now: Decodable { let title, artist, album, albumId, coverArt: String? }
    struct Context: Decodable { let kind, id, label: String? }
    let rev: Int
    let queueRev, play: Int?
    let now: Now?
    let next, mode: String?
    let stopAfterCurrent: Bool?
    let context: Context?
    let current: Entry?
    let activeDevice: String?
    let lastDevice: LastDevice?
    let playing: Bool
    let positionMs, at, durationMs: Double
}

private struct ServerMessage: Decodable {
    let type: String
    let version, rev: Int?
    let explicitGoodbye: Bool?
    let can: [String]?
    let deviceId, action, code, message, ref: String?
    let serverTime, volume: Double?
    let muted: Bool?
    let session: WireSession?
    let queue: ConnectQueue?
    let devices: [ConnectDevice]?
}

/// The session as this device knows it, and what a message of the server changes about it. No connection here: the tests
/// replay the protocol's vectors through it.
struct ConnectModel {
    enum Change: Equatable {
        case welcome(explicitGoodbye: Bool), session, queue, devices, marks
        case volume(Double?, muted: Bool?)
        case answer(ref: String, ConnectAnswer), failure(ConnectFailure)
    }

    let deviceID: String
    /// What this server does beyond the first version 2: `arrange`, `startIndex`, `counts`, `marks`.
    private(set) var can: Set<String> = []
    private(set) var state: ConnectState?
    private(set) var queue = ConnectQueue.empty
    private(set) var devices: [ConnectDevice] = []
    private(set) var isWelcome = false
    private let clock: @Sendable () -> TimeInterval

    init(deviceID: String, clock: @escaping @Sendable () -> TimeInterval = Timing.system.now) { self.deviceID = deviceID; self.clock = clock }

    var isActive: Bool { state?.activeDevice == deviceID }

    /// Nil: nothing for this device, or older than what it has.
    mutating func receive(_ data: Data) -> Change? {
        guard let message = try? JSONDecoder().decode(ServerMessage.self, from: data) else { return nil }
        switch message.type {
        case "ack":
            guard let ref = message.ref else { return nil }
            return .answer(ref: ref, ConnectAnswer(revision: message.rev))
        case "error":
            let code = message.code ?? "invalid"
            let failure = ConnectFailure(code: code, message: message.message ?? "服务器拒绝了这个操作。")
            if let ref = message.ref { return .answer(ref: ref, ConnectAnswer(failure: failure)) }
            return .failure(failure)
        case "welcome":
            guard !isWelcome, message.version == 2, message.deviceId == deviceID, let session = message.session,
                  let serverTime = message.serverTime, let queue = message.queue, let devices = message.devices else { return nil }
            // Taken whatever its rev; after it, never an older one.
            isWelcome = true; can = Set(message.can ?? [])
            state = ConnectState(session, serverTime: serverTime, clock: clock); self.queue = queue; self.devices = devices
            return .welcome(explicitGoodbye: message.explicitGoodbye == true)
        case "session" where isWelcome:
            guard let session = message.session, let serverTime = message.serverTime, session.rev >= (state?.revision ?? 0) else { return nil }
            state = ConnectState(session, serverTime: serverTime, clock: clock)
            return .session
        case "queue" where isWelcome:
            guard let queue = message.queue, queue.queueRev >= self.queue.queueRev else { return nil }
            self.queue = queue
            return .queue
        case "devices" where isWelcome:
            guard let devices = message.devices else { return nil }
            self.devices = devices
            return .devices
        case "deviceCommand" where isWelcome && message.action == "volume":
            guard message.volume != nil || message.muted != nil else { return nil }
            return .volume(message.volume, muted: message.muted)
        case "marks" where isWelcome: return .marks
        default: return nil
        }
    }

    /// The connection is gone: the session stays shown, and the next welcome replaces it.
    mutating func disconnect() { isWelcome = false }
    /// Another connection is this device now, or this one ended on purpose.
    mutating func forget() { self = ConnectModel(deviceID: deviceID, clock: clock) }
}

/// The messages of a client (docs/protocol/connect.md, Messages).
enum ConnectMessage {
    /// `playing` and `position` (seconds): this device was the active one, lost the connection and has gone on since.
    static func hello(deviceID: String, name: String, kind: String, client: String, volume: Double, muted: Bool,
                      resume: (state: ConnectState, playing: Bool, position: Double)? = nil) -> [String: Any] {
        var hello: [String: Any] = ["type": "hello", "deviceId": deviceID, "name": name, "kind": kind, "canPlay": true, "client": client,
                                    "volume": volume, "muted": muted, "can": ["marks"], "explicitGoodbye": true]
        if let resume, let key = resume.state.key, let ms = milliseconds(resume.position) {
            hello["resume"] = ["rev": resume.state.revision, "playing": resume.playing, "positionMs": ms, "key": key] as [String: Any]
        }
        return hello
    }
    static func command(_ action: String, _ fields: [String: Any]) -> [String: Any] {
        fields.merging(["type": "command", "action": action]) { _, own in own }
    }
    static func report(_ event: String, key: String, position: Double, revision: Int, duration: Double? = nil,
                       heard: [String: Any]? = nil) -> [String: Any]? {
        guard let ms = milliseconds(position) else { return nil }
        var report: [String: Any] = ["type": "report", "event": event, "key": key, "positionMs": ms, "rev": revision]
        if let duration, duration > 0 { report["durationMs"] = milliseconds(duration) }
        report["heard"] = heard
        return report
    }
    /// What was heard, by itself: on leaving a song, or of one that is over.
    static func heard(_ heard: [String: Any]) -> [String: Any] { ["type": "report", "event": "heard", "heard": heard] }

    static func milliseconds(_ seconds: Double) -> Int? {
        guard seconds.isFinite else { return nil }
        return Int(exactly: max(0, seconds * 1000).rounded())
    }
}
