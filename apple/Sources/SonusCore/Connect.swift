import Foundation
#if os(iOS)
import UIKit
#endif

private final class ConnectRedirectDelegate: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest,
                    completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

/// The connection to the user's session (docs/protocol/connect.md, Connecting): keeps itself connected, 1 s doubling to 30 s
/// between tries, until it is stopped. What it says is in ConnectModel; what this device does about it, in MusicStore.
@MainActor public final class ConnectLink {
    public var onState: (ConnectState) -> Void = { _ in }
    /// Just before the state and the queue of a new connection.
    var onWelcome: () -> Void = {}
    var onQueue: (ConnectQueue) -> Void = { _ in }
    public var onDevices: ([ConnectDevice]) -> Void = { _ in }
    /// Another device changed this one's volume.
    public var onDeviceVolume: (Double, Bool) -> Void = { _, _ in }
    public var onAvailability: (Bool) -> Void = { _ in }
    /// What no request is waiting for: a song that could not be played here, say. Not that the session moved on.
    public var onFailure: (ConnectFailure) -> Void = { _ in }
    /// Likes, ratings or plays changed, on any device.
    var onMarks: () -> Void = {}
    /// Actual player state, in seconds, when recovering a dropped active session.
    public var onResume: () -> (playing: Bool, position: Double)? = { nil }
    /// A newer connection or a device-limit eviction took this device's place. Release local audio.
    public var onReplaced: () -> Void = {}

    private let url: URL?
    private let name: String
    private let transport = URLSession(configuration: .ephemeral, delegate: ConnectRedirectDelegate(), delegateQueue: nil)
    private var socket: URLSessionWebSocketTask?
    private var retry: Task<Void, Never>?
    private var handshakeTimeout: Task<Void, Never>?
    private var backoff = 1
    private var generation: UInt = 0
    public private(set) var isAvailable = false
    /// Another connection is this device now: only what the user does here takes it back, never the app by itself.
    public private(set) var isReplaced = false
    private var explicitGoodbye = false
    private var model: ConnectModel
    private var volume = 1.0
    private var muted = false
    private var refs = 0
    private var requests: [String: (ConnectFailure?) -> Void] = [:]
    private var waiting: [(id: Int, resume: (Bool) -> Void)] = []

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
        self.name = name
        model = ConnectModel(deviceID: deviceID)
    }

    deinit {
        retry?.cancel()
        handshakeTimeout?.cancel()
        socket?.cancel(with: .normalClosure, reason: Data("goodbye".utf8))
        transport.finishTasksAndInvalidate()
    }

    /// What the server of the latest connection does beyond the first version 2.
    func can(_ what: String) -> Bool { model.can.contains(what) }

    public func start() {
        guard socket == nil, retry == nil else { return }
        guard let url else { onFailure(ConnectFailure(code: "invalid", message: "Connect 的地址无效。")); return }
        isReplaced = false
        generation &+= 1
        let task = transport.webSocketTask(with: url)
        socket = task
        task.maximumMessageSize = 1 << 20
        task.resume()
        #if os(iOS)
        let kind = UIDevice.current.userInterfaceIdiom == .pad ? "tablet" : "phone", system = "iOS"
        #else
        let kind = "desktop", system = "macOS"
        #endif
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
        var resume: (state: ConnectState, playing: Bool, position: Double)?
        if let state = model.state, model.isActive, state.key != nil, let player = onResume() { resume = (state, player.playing, player.position) }
        guard socket === task else { return }
        handshakeTimeout = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(10)) } catch { return }
            guard !Task.isCancelled, self?.isAvailable == false else { return }
            self?.disconnected(task)
        }
        send(ConnectMessage.hello(deviceID: model.deviceID, name: name, kind: kind, client: "Sonus \(version ?? "0") (\(system))",
                                  volume: volume, muted: muted, resume: resume), on: task)
        receive(on: task)
    }

    /// Tries now rather than when the time between tries is over. `byUser`: also when another connection took this device's
    /// place, which that takes back.
    public func reconnect(byUser: Bool = false) {
        guard !isAvailable, byUser || !isReplaced else { return }
        retry?.cancel(); retry = nil; backoff = 1
        start()
    }
    /// The computer slept: the connection may be dead without a word. A new one says how things are.
    func renew() {
        guard !isReplaced else { return }
        if let socket { disconnected(socket) }
        reconnect()
    }

    /// Waits for the connection: a command of the user's, given while it is being made. False: it did not come.
    func ready(within seconds: Double = 3) async -> Bool {
        if isAvailable { return true }
        reconnect(byUser: true)
        refs += 1; let id = refs
        return await withCheckedContinuation { continuation in
            waiting.append((id: id, resume: { continuation.resume(returning: $0) }))
            Task { [weak self] in
                try? await Task.sleep(for: .seconds(seconds))
                self?.stopWaiting(false) { $0 == id }
            }
        }
    }
    private func stopWaiting(_ value: Bool, _ which: (Int) -> Bool = { _ in true }) {
        let done = waiting.filter { which($0.id) }
        waiting.removeAll { which($0.id) }
        done.forEach { $0.resume(value) }
    }

    @discardableResult public func stop() -> Task<Void, Never>? {
        generation &+= 1
        retry?.cancel()
        retry = nil
        handshakeTimeout?.cancel()
        handshakeTimeout = nil
        let old = socket
        socket = nil
        let sendGoodbye = isAvailable && explicitGoodbye
        explicitGoodbye = false
        backoff = 1
        model.forget()
        stopWaiting(false)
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

    /// Sends a command (`args`: its fields on the wire, times in ms) and says what became of it: nil when the server did it.
    func request(_ action: String, _ args: [String: Any] = [:], answer: @escaping (ConnectFailure?) -> Void) {
        guard isAvailable, let socket else { answer(.offline); return }
        refs += 1
        let ref = String(refs)
        requests[ref] = answer
        guard send(ConnectMessage.command(action, args.merging(["ref": ref]) { _, new in new }), on: socket) else {
            settle(ref, ConnectFailure(code: "invalid", message: "这次操作的数据太多了，没有发出去。")); return
        }
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(10))
            self?.settle(ref, .timeout)
        }
    }
    private func settle(_ ref: String, _ failure: ConnectFailure?) { requests.removeValue(forKey: ref)?(failure) }

    /// What really happened here (the active device): about the entry it plays, at the revision it last followed.
    @discardableResult func report(_ event: String, key: String, position: Double, duration: Double? = nil, heard: [String: Any]? = nil) -> Bool {
        guard isAvailable, let socket, let state = model.state, model.isActive, key == state.key,
              let report = ConnectMessage.report(event, key: key, position: position, revision: state.revision, duration: duration, heard: heard) else { return false }
        return send(report, on: socket)
    }
    /// How long a play was heard, by itself. Any device may say it, also one that playback was just taken from.
    func report(heard: [String: Any]) -> Bool {
        guard isAvailable, let socket else { return false }
        return send(ConnectMessage.heard(heard), on: socket)
    }

    /// Publish this device's own volume and include it on the next hello.
    public func device(volume: Double, muted: Bool = false) {
        guard volume.isFinite else { return }
        self.volume = min(1, max(0, volume))
        self.muted = muted
        if isAvailable, let socket {
            send(["type": "device", "volume": self.volume, "muted": muted], on: socket)
        }
    }

    @discardableResult private func send(_ message: [String: Any], on task: URLSessionWebSocketTask) -> Bool {
        guard JSONSerialization.isValidJSONObject(message), let data = try? JSONSerialization.data(withJSONObject: message),
              data.count <= 1 << 20 else { return false }
        task.send(.string(String(decoding: data, as: UTF8.self))) { [weak self] error in
            if error != nil { Task { @MainActor in self?.disconnected(task) } }
        }
        return true
    }

    private func receive(on task: URLSessionWebSocketTask) {
        task.receive { [weak self] result in
            Task { @MainActor in
                guard let self, self.socket === task else { return }
                switch result {
                case .success(let frame):
                    if case .string(let text) = frame { self.handle(Data(text.utf8), on: task) }
                    if self.socket === task { self.receive(on: task) }
                case .failure:
                    self.disconnected(task)
                }
            }
        }
    }

    private func handle(_ data: Data, on task: URLSessionWebSocketTask) {
        switch model.receive(data) {
        case .answer(ref: let ref, let failure): settle(ref, failure)
        case .failure(let failure): if !failure.isQuiet { onFailure(failure) }
        case .welcome(explicitGoodbye: let goodbye):
            handshakeTimeout?.cancel()
            handshakeTimeout = nil
            backoff = 1
            explicitGoodbye = goodbye
            setAvailable(true)
            // Each of these may stop the link, or start another connection.
            guard socket === task else { return }
            onDevices(model.devices)
            guard socket === task else { return }
            onWelcome()
            guard socket === task else { return }
            onQueue(model.queue)
            guard socket === task, let state = model.state else { return }
            onState(state)
            guard socket === task else { return }
            stopWaiting(true)
            if can("marks") { onMarks() }
        case .session: if let state = model.state { onState(state) }
        case .queue: onQueue(model.queue)
        case .devices: onDevices(model.devices)
        case .marks: onMarks()
        case .volume(let volume, muted: let muted):
            device(volume: volume ?? self.volume, muted: muted ?? self.muted)
            onDeviceVolume(self.volume, self.muted)
        case nil: break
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
            isReplaced = true
            model.forget()
            backoff = 1
        } else {
            model.disconnect()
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
        guard isAvailable != value else { return }
        isAvailable = value
        if !value {
            let open = requests
            requests = [:]
            open.values.forEach { $0(.offline) }
        }
        onAvailability(value)
    }
}
