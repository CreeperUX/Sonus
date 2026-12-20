import Foundation
#if os(iOS)
import UIKit
#endif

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

public struct ConnectState: Sendable {
    public let key: String?
    public let trackID: String?
    public let activeDevice: String?
    public let lastDeviceName: String?
    public let playing: Bool
    public let duration: Double
    public let revision: Int
    public let mode: PlaybackOrder
    public let stopAfterCurrent: Bool
    public let contextLabel: String?
    public let nextID: String?
    public let now: Song?
    private let reportedPosition: Double
    private let serverElapsed: Double
    private let received = ContinuousClock.now

    /// Seconds on the server's timeline. A retained snapshot advances while playing.
    public var position: Double {
        guard playing else { return reportedPosition }
        let elapsed = received.duration(to: .now).components
        let seconds = Double(elapsed.seconds) + Double(elapsed.attoseconds) / 1e18
        let projected = reportedPosition + max(0, serverElapsed + seconds)
        // A device can report beyond the library's duration (e.g. a VBR file).
        return duration > 0 ? min(projected, max(duration, reportedPosition)) : projected
    }

    fileprivate init(_ session: WireSession, serverTime: Double) {
        key = session.current?.key
        trackID = session.current?.trackId
        activeDevice = session.activeDevice
        lastDeviceName = session.lastDevice?.name
        playing = session.playing
        reportedPosition = max(0, session.positionMs / 1000)
        duration = max(0, session.durationMs / 1000)
        revision = session.rev
        mode = session.mode.flatMap(PlaybackOrder.init(rawValue:)) ?? .default
        stopAfterCurrent = session.stopAfterCurrent ?? false
        contextLabel = session.context?.label
        nextID = session.next
        if let id = session.current?.trackId, let item = session.now {
            now = Song(id: id, title: item.title ?? id, artist: item.artist ?? "", album: item.album ?? "",
                       albumId: item.albumId, coverArt: item.coverArt, duration: duration)
        } else { now = nil }
        serverElapsed = (serverTime - session.at) / 1000
    }
}

private struct WireSession: Decodable {
    struct Entry: Decodable { let key, trackId: String }
    struct LastDevice: Decodable { let name: String }
    let rev: Int
    struct Now: Decodable { let title, artist, album, albumId, coverArt: String? }
    struct Context: Decodable { let label: String? }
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

private struct WireQueue: Decodable {
    struct ManualEntry: Decodable { let key, trackId: String }
    let queueRev, pointer: Int
    let order: [String]
    let manual: [ManualEntry]

    var entries: [PlaybackQueueEntry] {
        let count = pointer >= order.count ? order.count : max(-1, pointer) + 1
        return manual.map { .init(id: $0.key, trackID: $0.trackId, manual: true) } +
            order.indices.dropFirst(count).map { .context(index: $0, trackID: order[$0]) }
    }
}

private struct ServerMessage: Decodable {
    let type: String
    let version: Int?
    let explicitGoodbye: Bool?
    let deviceId, action, code, message, ref: String?
    let serverTime, volume: Double?
    let muted: Bool?
    let session: WireSession?
    let queue: WireQueue?
    let devices: [ConnectDevice]?
}

private final class ConnectRedirectDelegate: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest,
                    completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

@MainActor public final class ConnectLink {
    public var onState: (ConnectState) -> Void = { _ in }
    var onCommandResult: (String, String?) -> Void = { _, _ in }
    public var onDevices: ([ConnectDevice]) -> Void = { _ in }
    public var onQueue: ([String]) -> Void = { _ in }
    /// Queue entry keys, and the complete context for album/folder shuffle arrangement.
    public var onQueueSnapshot: ([PlaybackQueueEntry], [String]) -> Void = { _, _ in }
    public var onVolume: (Double) -> Void = { _ in }
    public var onDeviceVolume: (Double, Bool) -> Void = { _, _ in }
    public var onAvailability: (Bool) -> Void = { _ in }
    public var onError: (String) -> Void = { _ in }
    /// Actual player state, in seconds, when recovering a dropped active session.
    public var onResume: () -> (playing: Bool, position: Double)? = { nil }
    /// A newer connection or a device-limit eviction took this device's place. Release local audio.
    public var onReplaced: () -> Void = {}

    private let url: URL?
    private let deviceID: String
    private let name: String
    private let transport = URLSession(configuration: .ephemeral, delegate: ConnectRedirectDelegate(), delegateQueue: nil)
    private var socket: URLSessionWebSocketTask?
    private var retry: Task<Void, Never>?
    private var handshakeTimeout: Task<Void, Never>?
    private var backoff = 1
    private var generation: UInt = 0
    private var available = false
    private var explicitGoodbye = false
    private var state: ConnectState?
    private var queueRevision = 0
    private var volume = 1.0
    private var muted = false

    /// The authenticated rest/connect endpoint. HTTP(S) endpoints are also accepted.
    public init(url: URL, deviceID: String, name: String) {
        var components = URLComponents(url: url, resolvingAgainstBaseURL: true)
        switch components?.scheme?.lowercased() {
        case "https", "wss": components?.scheme = "wss"
        case "http", "ws": components?.scheme = "ws"
        default: components = nil
        }
        var query = (components?.percentEncodedQueryItems ?? []).filter { $0.name.removingPercentEncoding != "protocol" }
        query.append(URLQueryItem(name: "protocol", value: "2"))
        components?.percentEncodedQueryItems = query
        self.url = components?.host == nil ? nil : components?.url
        self.deviceID = deviceID
        self.name = name
    }

    deinit {
        retry?.cancel()
        handshakeTimeout?.cancel()
        socket?.cancel(with: .normalClosure, reason: Data("goodbye".utf8))
        transport.finishTasksAndInvalidate()
    }

    public func start() {
        guard socket == nil, retry == nil else { return }
        guard let url else { onError("Invalid Connect endpoint."); return }
        generation &+= 1
        let task = transport.webSocketTask(with: url)
        socket = task
        task.maximumMessageSize = 1 << 20
        task.resume()
        #if os(iOS)
        let kind = UIDevice.current.userInterfaceIdiom == .pad ? "tablet" : "phone"
        #else
        let kind = "desktop"
        #endif
        var hello: [String: Any] = ["type": "hello", "explicitGoodbye": true, "deviceId": deviceID, "name": name, "kind": kind,
                                    "canPlay": true, "client": "Sonus (Apple)", "volume": volume, "muted": muted]
        if let state, state.activeDevice == deviceID, state.key != nil,
           let resume = onResume(), let ms = milliseconds(resume.position) {
            hello["resume"] = ["rev": state.revision, "playing": resume.playing, "positionMs": ms] as [String: Any]
        }
        guard socket === task else { return }
        handshakeTimeout = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(10)) } catch { return }
            guard !Task.isCancelled, self?.available == false else { return }
            self?.disconnected(task)
        }
        send(hello, on: task)
        receive(on: task)
    }

    @discardableResult public func stop() -> Task<Void, Never>? {
        generation &+= 1
        retry?.cancel()
        retry = nil
        handshakeTimeout?.cancel()
        handshakeTimeout = nil
        let old = socket
        socket = nil
        let sendGoodbye = available && explicitGoodbye
        explicitGoodbye = false
        backoff = 1
        state = nil
        setAvailable(false)
        guard let old else { return nil }
        guard sendGoodbye else {
            old.cancel(with: .normalClosure, reason: Data("goodbye".utf8))
            return nil
        }
        // 先将主动退出交给服务器，再结束旧连接。重连时不能取消新 socket。
        return Task { [self] in
            let timeout = Task {
                try await Task.sleep(for: .seconds(1))
                old.cancel(with: .normalClosure, reason: Data("goodbye".utf8))
            }
            defer { timeout.cancel(); withExtendedLifetime(self) {} }
            try? await old.send(.string(#"{"type":"goodbye"}"#))
            old.cancel(with: .normalClosure, reason: Data("goodbye".utf8))
        }
    }

    /// `op` is a v2 command action. `args` are its top-level wire fields (seek uses positionMs).
    public func command(_ op: String, _ args: [String: Any] = [:]) {
        guard available, let socket else { onError("Connect is offline."); return }
        var message = args
        if op == "playContext" {
            for field in ["ids", "order"] {
                guard let ids = args[field] as? [String], ids.count > 10_000 else { continue }
                let start = (args["startId"] as? String).flatMap { ids.firstIndex(of: $0) } ?? 0
                let from = min(max(0, start - 100), ids.count - 10_000)
                message[field] = Array(ids[from..<(from + 10_000)])
            }
        }
        message["type"] = "command"
        message["action"] = op
        send(message, on: socket)
    }

    public func report(_ op: String, key: String, position: Double) {
        guard available, let socket, let state, state.activeDevice == deviceID, key == state.key,
              let ms = milliseconds(position) else { return }
        send(["type": "report", "event": op, "key": key, "positionMs": ms, "rev": state.revision], on: socket)
    }

    /// Publish this device's own volume and include it on the next hello.
    public func device(volume: Double, muted: Bool = false) {
        guard volume.isFinite else { return }
        self.volume = min(1, max(0, volume))
        self.muted = muted
        if available, let socket {
            send(["type": "device", "volume": self.volume, "muted": muted], on: socket)
        }
    }

    private func milliseconds(_ seconds: Double) -> Int? {
        guard seconds.isFinite else { return nil }
        return Int(exactly: max(0, seconds * 1000).rounded())
    }

    private func send(_ message: [String: Any], on task: URLSessionWebSocketTask) {
        guard JSONSerialization.isValidJSONObject(message), let data = try? JSONSerialization.data(withJSONObject: message),
              data.count <= 1 << 20 else { onError("Invalid or oversized Connect message."); return }
        task.send(.string(String(decoding: data, as: UTF8.self))) { [weak self] error in
            if error != nil { Task { @MainActor in self?.disconnected(task) } }
        }
    }

    private func receive(on task: URLSessionWebSocketTask) {
        task.receive { [weak self] result in
            Task { @MainActor in
                guard let self, self.socket === task else { return }
                switch result {
                case .success(let frame):
                    if case .string(let text) = frame,
                       let message = try? JSONDecoder().decode(ServerMessage.self, from: Data(text.utf8)) {
                        self.handle(message, on: task)
                    }
                    if self.socket === task { self.receive(on: task) }
                case .failure:
                    self.disconnected(task)
                }
            }
        }
    }

    private func handle(_ message: ServerMessage, on task: URLSessionWebSocketTask) {
        switch message.type {
        case "ack":
            if let ref = message.ref { onCommandResult(ref, nil) }
        case "error":
            if let ref = message.ref { onCommandResult(ref, message.code ?? "invalid") }
            if message.code != "stale", message.code != "notActive" {
                onError(message.message ?? message.code ?? "Connect error.")
            }
        case "welcome":
            guard !available, message.version == 2, message.deviceId == deviceID,
                  let session = message.session, let serverTime = message.serverTime,
                  let queue = message.queue, let devices = message.devices else { return }
            let snapshot = ConnectState(session, serverTime: serverTime)
            state = snapshot
            queueRevision = queue.queueRev
            handshakeTimeout?.cancel()
            handshakeTimeout = nil
            backoff = 1
            explicitGoodbye = message.explicitGoodbye == true
            setAvailable(true)
            guard socket === task else { return }
            onDevices(devices)
            guard socket === task else { return }
            let entries = queue.entries
            onQueueSnapshot(entries, queue.order)
            guard socket === task else { return }
            onQueue(entries.map(\.trackID))
            guard socket === task else { return }
            onState(snapshot)
        case "session" where available:
            guard let session = message.session, let serverTime = message.serverTime,
                  session.rev >= (state?.revision ?? 0) else { return }
            let snapshot = ConnectState(session, serverTime: serverTime)
            state = snapshot
            onState(snapshot)
        case "queue" where available:
            guard let queue = message.queue, queue.queueRev >= queueRevision else { return }
            queueRevision = queue.queueRev
            let entries = queue.entries
            onQueueSnapshot(entries, queue.order)
            guard socket === task else { return }
            onQueue(entries.map(\.trackID))
        case "devices" where available:
            if let devices = message.devices { onDevices(devices) }
        case "deviceCommand" where available && message.action == "volume":
            guard message.volume != nil || message.muted != nil else { return }
            device(volume: message.volume ?? volume, muted: message.muted ?? muted)
            onDeviceVolume(volume, muted)
            guard socket === task else { return }
            onVolume(muted ? 0 : volume)
        default: break
        }
    }

    private func disconnected(_ task: URLSessionWebSocketTask) {
        guard socket === task else { return }
        socket = nil
        handshakeTimeout?.cancel()
        handshakeTimeout = nil
        let replaced = [4000, 4001].contains(task.closeCode.rawValue)
        task.cancel()
        if replaced {
            state = nil
            backoff = 1
        } else {
            let delay = backoff
            backoff = min(backoff * 2, 30)
            retry = Task { [weak self] in
                do { try await Task.sleep(for: .seconds(delay)) } catch { return }
                guard !Task.isCancelled, let self else { return }
                self.retry = nil
                self.start()
            }
        }
        let endedGeneration = generation
        setAvailable(false)
        if replaced, generation == endedGeneration { onReplaced() }
    }

    private func setAvailable(_ value: Bool) {
        guard available != value else { return }
        available = value
        onAvailability(value)
    }
}
