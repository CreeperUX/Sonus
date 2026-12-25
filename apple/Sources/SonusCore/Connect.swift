import Foundation
#if os(iOS)
import UIKit
#endif

/// The connection to the user's session (docs/protocol/connect.md, Connecting): keeps itself connected, 1 s doubling to 30 s
/// between tries, until it is stopped. One that nothing answers on is given up, though nobody has said that it is gone (the
/// computer slept, the network is another one); a slow one is not taken for that. What it says is in ConnectModel; what this
/// device does about it, in MusicStore.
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
    /// Something this device said has its answer, and whoever waited for that has heard of it.
    var onAnswer: () -> Void = {}
    /// Likes, ratings or plays changed, on any device.
    var onMarks: () -> Void = {}
    /// Actual player state, in seconds, when recovering a dropped active session: asked for when the new connection is open.
    public var onResume: () -> (playing: Bool, position: Double)? = { nil }
    /// A newer connection or a device-limit eviction took this device's place. Release local audio.
    public var onReplaced: () -> Void = {}

    /// How long an answer may take, and no longer than that on a slow connection either (seconds); how long the first message of
    /// the server may, and how long a connection may take to open.
    private static let answers = 10.0, slowest = 30.0, welcomes = 15.0, opens = 30.0

    private let url: URL?
    private let name: String
    private let timing: Timing
    private let makeSocket: (URL) -> any ConnectSocket
    private var socket: (any ConnectSocket)?
    private var isOpen = false
    private var retry: Later?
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
    /// The commands and reports without an answer yet, in the order they were sent.
    private var requests: [(ref: Int, what: String, sent: TimeInterval, answer: (ConnectAnswer) -> Void)] = []
    /// When something last came from the server, and how long an answer may take by now: longer on a slow connection.
    private var heardAt = -TimeInterval.infinity, patience = ConnectLink.answers
    private var waiting: [(id: Int, resume: (Bool) -> Void)] = []

    /// The authenticated rest/connect endpoint. HTTP(S) endpoints are also accepted.
    public convenience init(url: URL, deviceID: String, name: String) {
        self.init(url: url, deviceID: deviceID, name: name, timing: .system)
    }
    /// `socket`: makes the connections; none: the system's.
    init(url: URL, deviceID: String, name: String, timing: Timing, socket: ((URL) -> any ConnectSocket)? = nil) {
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
        self.name = name; self.timing = timing
        if let socket { makeSocket = socket } else { let sockets = SystemSockets(); makeSocket = { sockets.socket($0) } }
        model = ConnectModel(deviceID: deviceID, clock: timing.now)
    }

    /// What the server of the latest connection does beyond the first version 2.
    func can(_ what: String) -> Bool { model.can.contains(what) }

    public func start() {
        guard socket == nil, retry == nil else { return }
        guard let url else { onFailure(ConnectFailure(code: "invalid", message: "Connect 的地址无效。")); return }
        isReplaced = false
        generation &+= 1
        let new = makeSocket(url)
        socket = new; isOpen = false
        new.onOpen = { [weak self, weak new] in if let self, let new { self.opened(new) } }
        new.onText = { [weak self, weak new] text in
            guard let self, let new, self.socket === new else { return }
            self.heardAt = self.timing.now()
            self.handle(text, on: new)
        }
        new.onClose = { [weak self, weak new] code in if let self, let new { self.lose(new, code: code) } }
        // (A network may swallow everything, and say nothing.)
        timing.after(Self.opens) { [weak self, weak new] in if let self, let new, !self.isOpen { self.lose(new, givenUp: true) } }
        new.open()
    }
    /// The server hears who this is, and what plays here now.
    private func opened(_ new: any ConnectSocket) {
        guard socket === new, !isOpen else { return }
        isOpen = true
        timing.after(max(Self.welcomes, patience)) { [weak self, weak new] in
            if let self, let new, !self.isAvailable { self.lose(new, givenUp: true) }
        }
        #if os(iOS)
        let kind = UIDevice.current.userInterfaceIdiom == .pad ? "tablet" : "phone", system = "iOS"
        #else
        let kind = "desktop", system = "macOS"
        #endif
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
        var resume: (state: ConnectState, playing: Bool, position: Double)?
        if let state = model.state, model.isActive, state.key != nil, let player = onResume() { resume = (state, player.playing, player.position) }
        guard socket === new else { return }
        send(ConnectMessage.hello(deviceID: model.deviceID, name: name, kind: kind, client: "Sonus \(version ?? "0") (\(system))",
                                  volume: volume, muted: muted, resume: resume), on: new)
    }

    /// Tries now rather than when the time between tries is over. `byUser`: also when another connection took this device's
    /// place, which that takes back.
    public func reconnect(byUser: Bool = false) {
        guard !isAvailable, byUser || !isReplaced else { return }
        retry?.callOff(); retry = nil; backoff = 1
        start()
    }
    /// The computer slept: the connection may be dead without a word. A new one says how things are.
    func renew() {
        guard !isReplaced else { return }
        if let socket { lose(socket) }
        reconnect()
    }

    /// Waits for the connection: a command of the user's, given while it is being made. False: it did not come.
    func ready(within seconds: Double = 3) async -> Bool {
        await withCheckedContinuation { continuation in whenReady(within: seconds) { continuation.resume(returning: $0) } }
    }
    func whenReady(within seconds: Double, _ then: @escaping (Bool) -> Void) {
        if isAvailable { then(true); return }
        reconnect(byUser: true)
        refs += 1; let id = refs
        waiting.append((id: id, resume: then))
        timing.after(seconds) { [weak self] in self?.stopWaiting(false) { $0 == id } }
    }
    private func stopWaiting(_ value: Bool, _ which: (Int) -> Bool = { _ in true }) {
        let done = waiting.filter { which($0.id) }
        waiting.removeAll { which($0.id) }
        done.forEach { $0.resume(value) }
    }

    @discardableResult public func stop() -> Task<Void, Never>? {
        generation &+= 1
        retry?.callOff(); retry = nil; backoff = 1
        let old = socket, was = isAvailable, open = requests, sayGoodbye = was && explicitGoodbye
        socket = nil; isOpen = false; isAvailable = false; requests = []; explicitGoodbye = false
        model.forget()
        stopWaiting(false)
        if was { onAvailability(false) }
        open.forEach { $0.answer(.unanswered(.offline)) }
        return old?.close(saying: sayGoodbye ? #"{"type":"goodbye"}"# : nil)
    }

    /// Sends a command (`args`: its fields on the wire, times in ms) and says what became of it.
    func request(_ action: String, _ args: [String: Any] = [:], answer: @escaping (ConnectAnswer) -> Void) {
        guard isAvailable, let socket else { answer(.unanswered(.offline)); return }
        refs += 1
        let ref = refs
        guard send(ConnectMessage.command(action, args.merging(["ref": String(ref)]) { _, new in new }), on: socket) else {
            answer(ConnectAnswer(failure: ConnectFailure(code: "invalid", message: "这次操作的数据太多了，没有发出去。"))); return
        }
        expect(ref, action, on: socket, answer)
    }
    private func expect(_ ref: Int, _ what: String, on socket: any ConnectSocket, _ answer: @escaping (ConnectAnswer) -> Void) {
        let sent = timing.now()
        requests.append((ref: ref, what: what, sent: sent, answer: answer))
        look(sent: sent, on: socket, in: patience) { [weak self] in self?.requests.contains { $0.ref == ref } != true }
    }
    /// The number of the latest of what has no answer yet; nil: everything has one.
    var latestOpen: Int? { requests.last?.ref }
    func hasOpen(upTo ref: Int) -> Bool { requests.contains { $0.ref <= ref } }
    /// Whether one of these commands has none yet.
    func hasOpen(_ commands: Set<String>) -> Bool { requests.contains { commands.contains($0.what) } }
    /// Without the answer by then: when nothing else has come for so long either, the connection is dead, and another one is made.
    /// Should it only have been slow, the next one is given more time.
    private func look(sent: TimeInterval, on old: any ConnectSocket, in seconds: TimeInterval, isAnswered: @escaping () -> Bool) {
        timing.after(seconds) { [weak self, weak old] in
            guard let self, let old, self.socket === old, !isAnswered() else { return }
            let more = min(self.heardAt + self.patience, sent + 3 * self.patience) - self.timing.now()
            if more > 0.001 { self.look(sent: sent, on: old, in: more, isAnswered: isAnswered); return }
            self.patience = min(Self.slowest, self.patience * 2)
            self.lose(old, givenUp: true)
        }
    }
    private func settle(_ ref: String, _ answer: ConnectAnswer) {
        guard let i = requests.firstIndex(where: { String($0.ref) == ref }) else { return }
        let request = requests.remove(at: i)
        patience = min(Self.slowest, max(Self.answers, 2 * (timing.now() - request.sent)))
        request.answer(answer)
        onAnswer()
    }

    /// The reports that want an answer: the session goes on after an end or a failure, and what plays next is in it; and whether it
    /// plays here is not to stay unknown on a connection that is dead.
    private static let answered: Set<String> = ["ended", "failed", "playing", "paused"]

    /// What really happened here (the active device): about the entry it plays, at the revision it last followed. `answer`: what
    /// became of one that wants an answer.
    @discardableResult func report(_ event: String, key: String, position: Double, duration: Double? = nil, heard: [String: Any]? = nil,
                                   answer: @escaping (ConnectAnswer) -> Void = { _ in }) -> Bool {
        guard isAvailable, let socket, let state = model.state, model.isActive, key == state.key,
              var report = ConnectMessage.report(event, key: key, position: position, revision: state.revision, duration: duration, heard: heard)
        else { return false }
        guard Self.answered.contains(event) else { return send(report, on: socket) }
        refs += 1
        let ref = refs
        report["ref"] = String(ref)
        guard send(report, on: socket) else { return false }
        expect(ref, event, on: socket) { [weak self] in
            // (The song could not play, and the session is at the next: said, as without a `ref`.)
            if let failure = $0.failure, failure.code == "unplayable" { self?.onFailure(failure) }
            answer($0)
        }
        return true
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

    @discardableResult private func send(_ message: [String: Any], on socket: any ConnectSocket) -> Bool {
        guard JSONSerialization.isValidJSONObject(message), let data = try? JSONSerialization.data(withJSONObject: message),
              data.count <= 1 << 20 else { return false }
        socket.send(String(decoding: data, as: UTF8.self))
        return true
    }

    private func handle(_ data: Data, on now: any ConnectSocket) {
        switch model.receive(data) {
        case .answer(ref: let ref, let answer): settle(ref, answer)
        case .failure(let failure): if !failure.isQuiet { onFailure(failure) }
        case .welcome(explicitGoodbye: let goodbye):
            backoff = 1
            explicitGoodbye = goodbye
            isAvailable = true
            onAvailability(true)
            // Each of these may stop the link, or start another connection.
            guard socket === now else { return }
            onDevices(model.devices)
            guard socket === now else { return }
            onWelcome()
            guard socket === now else { return }
            onQueue(model.queue)
            guard socket === now, let state = model.state else { return }
            onState(state)
            guard socket === now else { return }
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

    /// The connection is over: it broke, the server closed it (`code`), or it was `givenUp` here.
    private func lose(_ old: any ConnectSocket, code: Int = 0, givenUp: Bool = false) {
        guard socket === old else { return }
        let was = isAvailable, replaced = [4000, 4001].contains(code), open = requests
        old.drop()
        socket = nil; isOpen = false; isAvailable = false; requests = []
        if replaced { isReplaced = true; model.forget(); backoff = 1 }
        else {
            model.disconnect()
            if givenUp && was { start() } else { tryLater() }
        }
        let endedGeneration = generation
        if was { onAvailability(false) }
        if replaced, generation == endedGeneration { onReplaced() }
        // Last, and in their order: what is done about it starts from how things are now.
        open.forEach { $0.answer(.unanswered(givenUp ? .timeout : .offline)) }
    }
    private func tryLater() {
        let delay = backoff
        backoff = min(backoff * 2, 30)
        retry = timing.after(Double(delay)) { [weak self] in self?.retry = nil; self?.start() }
    }
}
