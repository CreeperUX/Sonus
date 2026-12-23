import Combine
import Foundation

/// Mac 和 iOS 只绘制这个状态；Connect v2 和本机播放不各自维护一份可写队列。
@MainActor public final class MusicStore: ObservableObject {
    @Published public private(set) var songs: [Song] = []
    @Published public private(set) var signedIn = false
    @Published public private(set) var busy = false
    @Published public var message: String?
    @Published public private(set) var current: Song?
    @Published public private(set) var playing = false
    @Published public private(set) var position = 0.0
    @Published public private(set) var duration = 0.0
    @Published public private(set) var upcoming: [Song] = []
    @Published public private(set) var devices: [ConnectDevice] = []
    @Published public private(set) var activeDeviceName: String?
    @Published public private(set) var connected = false

    @Published public private(set) var queueEntries: [PlaybackQueueEntry] = []
    @Published private var localVolume: Double
    @Published private var localMuted = false
    public let deviceID: String
    public let deviceName: String
    public var libraryAPI: SubsonicAPI? { api }
    public var activeDeviceID: String? { supportsConnect ? state?.activeDevice : deviceID }
    public var lastDeviceName: String? { state?.activeDevice == nil ? state?.lastDeviceName : nil }
    public var playbackOrder: PlaybackOrder { state?.mode ?? queue.mode }
    public var stopAfterCurrent: Bool { state?.stopAfterCurrent ?? queue.stopAfterCurrent }
    public var contextLabel: String? { state?.contextLabel ?? localContextLabel }
    public var nextSong: Song? { (supportsConnect ? state?.nextID : queue.following).flatMap { byID[$0] } }
    public var localDevice: ConnectDevice {
        ConnectDevice(id: deviceID, name: deviceName, canPlay: true, kind: "desktop", volume: localVolume, muted: localMuted)
    }
    public var outputDevice: ConnectDevice {
        guard let id = activeDeviceID, id != deviceID else { return localDevice }
        return devices.first { $0.id == id } ?? ConnectDevice(id: id, name: activeDeviceName ?? id, canPlay: false)
    }
    public func song(for entry: PlaybackQueueEntry) -> Song { byID[entry.trackID] ?? Song(id: entry.trackID, title: entry.trackID) }
    private var remoteContext: [String] = []
    private var localContextLabel: String?
    private let output: AudioOutput
    private let streams: PlaybackStreams
    private let defaults: UserDefaults?
    private var network: PlaybackNetwork?
    @Published public private(set) var quality: QualityPreferences
    @Published public private(set) var qualityBadge = ""
    @Published public private(set) var metered = false
    @Published public private(set) var downshift = 0
    private var smoothTracks = 0, loweredThisTrack = false
    private var stallBegan: TimeInterval?
    private var waitingForAdvance: (key: String, revision: Int)?
    private var pendingMove: (edit: QueueMove, ref: String, rev: Int, attempt: Int)?

    public func setQuality(_ value: QualityPreferences) {
        guard quality != value else { return }; quality = value
        if let data = try? JSONEncoder().encode(value) { defaults?.set(data, forKey: "SonusAudioQuality") }
        resetNetworkQuality()
    }
    private func resetNetworkQuality() {
        downshift = 0; smoothTracks = 0; loweredThisTrack = false; stallBegan = nil
        streams.configure(quality, metered: metered, downshift: downshift)
    }
    private func updatePreload() {
        guard streams.key != nil, waitingForAdvance == nil else { return }
        streams.preload(stopAfterCurrent ? nil : nextSong)
    }
    private func stopAudio() { streams.stop(); waitingForAdvance = nil; stallBegan = nil }

    private var api: SubsonicAPI?
    private var byID: [String: Song] = [:]
    public var supportsConnect: Bool { link != nil }
    private var link: ConnectLink?
    @Published private var state: ConnectState?
    @Published private var queue = LocalQueue()
    private var generation = UUID()
    private var ticker: Task<Void, Never>?
    private var writer: Task<Void, Never>?
    private var lastReport = Date.distantPast
    private var lastAudible: Bool?
    private var listened = 0.0
    private var announced = false, counted = false
    private var consecutiveFailures = 0
    private var lastTick = ProcessInfo.processInfo.systemUptime

    public convenience init() {
        let defaults = UserDefaults.standard, key = "SonusConnectDeviceID"
        let id = defaults.string(forKey: key) ?? UUID().uuidString
        defaults.set(id, forKey: key)
        self.init(deviceID: id, name: ProcessInfo.processInfo.hostName, output: AudioOutput(), defaults: defaults)
        network = PlaybackNetwork { [weak self] value in
            Task { @MainActor in
                guard let self, self.metered != value else { return }; self.metered = value; self.resetNetworkQuality()
            }
        }
    }
    init(deviceID: String, name: String, output: AudioOutput, defaults: UserDefaults? = nil) {
        self.output = output; self.localVolume = output.volume; self.defaults = defaults
        quality = defaults?.data(forKey: "SonusAudioQuality").flatMap { try? JSONDecoder().decode(QualityPreferences.self, from: $0) } ?? QualityPreferences()
        streams = PlaybackStreams(output: output)
        self.deviceID = deviceID; deviceName = name
        streams.configure(quality, metered: metered, downshift: 0)
        streams.onBadge = { [weak self] value in self?.qualityBadge = value }
        output.onStall = { [weak self] in
            guard let self, self.stallBegan == nil else { return }; self.stallBegan = ProcessInfo.processInfo.systemUptime
        }
        output.onReady = { [weak self] in self?.report("loaded") }
        output.onSeek = { [weak self] in self?.report("position") }
        output.onFinish = { [weak self] ended in self?.finished(ended) }
    }

    /// 刷新曲库，不重新登录，也不重建当前播放队列或音频设备。
    public func refreshLibrary() async {
        guard let api, !busy else { return }
        let session = generation; busy = true
        defer { if generation == session { busy = false } }
        do {
            let fresh = try await api.songs()
            guard generation == session, !Task.isCancelled, fresh != songs else { return }
            byID = Dictionary(fresh.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first }); songs = fresh
            if let song = current, let updated = byID[song.id] { current = updated }
            publishQueue(queueEntries)
        } catch { if generation == session && !Task.isCancelled { message = error.localizedDescription } }
    }

    public func restore() async {
        guard !busy, !signedIn else { return }
        do {
            guard let login = try CredentialStore.load() else { return }
            try await load { SubsonicAPI(login: login) }
        } catch { message = error.localizedDescription }
    }
    public func signIn(server: String, user: String, password: String) async {
        guard !busy, !signedIn else { return }
        do {
            try await load { try await SubsonicAPI.signIn(server: server, user: user, password: password) }
            if signedIn, let api {
                do { try CredentialStore.save(api.login) }
                catch { message = "已登录，但未能将登录凭证存入钥匙串。" }
            }
        } catch { message = error.localizedDescription }
    }
    func load(_ source: () async throws -> SubsonicAPI) async throws {
        let id = UUID(); generation = id; busy = true; message = nil
        defer { if generation == id { busy = false } }
        let api = try await source()
        let library = try await api.songs()
        let v2 = try await api.supportsConnectV2()
        let saved = v2 ? nil : try? await api.savedQueue()
        guard generation == id else { return }
        self.api = api; songs = library; byID = Dictionary(library.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first }); signedIn = true
        if v2 { attachConnect(api) }
        else if let saved, let song = byID[saved.current] {
            queue.start(saved.ids.filter { byID[$0] != nil }, at: song.id)
            if queue.current != nil { localLoad(play: false, at: saved.position) }
        }
        ticker = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 500_000_000)
                guard !Task.isCancelled else { return }; self?.tick()
            }
        }
    }
    private func attachConnect(_ api: SubsonicAPI) {
        let client = ConnectLink(url: api.connectURL, deviceID: deviceID, name: deviceName)
        link = client
        client.onState = { [weak self] state in self?.follow(state) }
        client.onQueueSnapshot = { [weak self] entries, context in
            guard let self else { return }
            self.remoteContext = context; self.publishQueue(entries)
        }
        client.onDevices = { [weak self] devices in self?.devices = devices; self?.updateDeviceLabel() }
        client.onDeviceVolume = { [weak self] volume, muted in self?.applyLocalVolume(volume, muted: muted) }
        client.onAvailability = { [weak self] ready in self?.connected = ready; if !ready { self?.pendingMove = nil } }
        client.onCommandResult = { [weak self] ref, code in
            guard let self, let prior = self.pendingMove, prior.ref == ref else { return }; self.pendingMove = nil
            guard code == "stale" else { return }
            // 队列广播先于 session 广播，播放位置报告也会推进 rev。只对未变的完整快照、
            // 且确实收到更高版本时重发；不能把一次过期拖拽套用到另一份顺序。
            if prior.edit.snapshot == self.queueEntries, let rev = self.state?.revision, rev > prior.rev, prior.attempt < 2 {
                self.sendMove(prior.edit, revision: rev, attempt: prior.attempt + 1)
            } else { self.message = "队列已变化，请重新拖动。" }
        }
        client.onError = { [weak self] text in self?.message = text }
        client.onResume = { [weak self] in
            guard let self, self.output.key != nil else { return nil }
            return (self.output.isAudible, self.output.position)
        }
        client.onReplaced = { [weak self] in
            guard let self else { return }
            self.stopAudio(); self.state = nil; self.playing = false; self.devices = []; self.activeDeviceName = nil
            self.message = "此设备的会话已由另一连接接管。请重新登录以连接。"
        }
        client.device(volume: localVolume, muted: localMuted)
        client.start()
    }
    private func updateDeviceLabel() {
        guard let state, let id = state.activeDevice else { activeDeviceName = nil; return }
        activeDeviceName = id == deviceID ? nil : devices.first { $0.id == id }?.name ?? state.lastDeviceName
    }
    private func follow(_ s: ConnectState) {
        let previousPosition = state?.position
        state = s; updateDeviceLabel(); current = s.trackID.flatMap { byID[$0] } ?? s.now
        playing = s.playing; duration = s.duration > 0 ? s.duration : current?.duration ?? 0; position = s.position
        guard s.activeDevice == deviceID, let song = current, let key = s.key, let api else {
            if streams.key != nil { stopAudio(); resetCounters() }
            return
        }
        var advanced = false
        if let wait = waitingForAdvance {
            if wait.key == key, s.playing, s.revision <= wait.revision || s.position > 1.5 { return }
            waitingForAdvance = nil; advanced = true
        }
        if streams.key != key || advanced {
            resetCounters(); streams.start(song, key: key, api: api, at: position, play: playing, allowAdopt: advanced)
        } else {
            // 加载期间服务器时钟仍在走。只有实际跳转才中断尚未就绪的转码请求，不能反复重开同一首。
            if abs(streams.position - position) > 1.5,
               output.isAudible || previousPosition.map({ abs($0 - position) > 1.5 }) == true { streams.seek(position) }
            streams.setPlaying(playing)
        }
        updatePreload()
    }
    private func send(_ op: String, _ args: [String: Any] = [:]) {
        guard connected else { message = "正在连接播放会话，请稍后再试。"; return }
        link?.command(op, args)
    }
    public func play(_ song: Song, in songs: [Song]) {
        guard api != nil else { return }
        let ids = songs.map(\.id)
        let album = song.albumId != nil && songs.allSatisfy { $0.albumId == song.albumId }
        let label = album ? song.album : "音乐库"
        let mode = playbackOrder, group = grouping(for: mode)
        if link != nil {
            let context = ["kind": album ? "album" : "library", "id": album ? song.albumId! : "library", "label": label]
            let window = LocalQueue.window(ids, startingAt: song.id)
            var args: [String: Any] = ["context": context, "ids": window, "startId": song.id]
            if mode.grouped { args["order"] = mode.arrangedGroups(window, start: song.id, key: group) }
            send("playContext", args); return
        }
        localContextLabel = label
        queue.start(ids, at: song.id, group: group); consecutiveFailures = 0; localLoad()
    }

    private func grouping(for mode: PlaybackOrder) -> (String) -> String {
        { [byID] id in
            guard let song = byID[id] else { return "" }
            if mode == .shuffleAlbums { return song.albumId ?? song.album }
            let path = (song.path ?? "").replacingOccurrences(of: "\\", with: "/")
            return path.lastIndex(of: "/").map { String(path[..<$0]) } ?? ""
        }
    }

    /// The song the session's context is at: the one that plays, or the one a hand-queued song came after.
    private var remoteContextSong: String? {
        let i = remoteContext.count - queueEntries.filter { !$0.manual }.count - 1
        return remoteContext.indices.contains(i) ? remoteContext[i] : nil
    }

    public func setPlaybackOrder(_ order: PlaybackOrder) {
        let group = grouping(for: order)
        if link != nil {
            var args: [String: Any] = ["mode": order.rawValue]
            if order.grouped { args["order"] = order.arrangedGroups(remoteContext, start: remoteContextSong, key: group) }
            send("mode", args)
        } else { queue.setMode(order, group: group); refreshQueue(); save() }
    }
    public func setStopAfterCurrent(_ on: Bool) {
        if link != nil { send("stopAfterCurrent", ["on": on]) } else { queue.stopAfterCurrent = on; updatePreload() }
    }

    public func enqueue(_ song: Song) { enqueue([song]) }
    public func enqueue(_ songs: [Song]) { enqueue(songs, next: false) }
    public func enqueue(_ songs: [Song], next: Bool) {
        guard !songs.isEmpty else { return }
        if link != nil { send("add", ["ids": songs.map(\.id), "next": next]); return }
        for song in next ? Array(songs.reversed()) : songs { queue.add(song.id, next: next) }
        refreshQueue(); save()
    }
    public func move(_ move: QueueMove) {
        guard move.snapshot == queueEntries else { message = "队列已变化，请重新拖动。"; return }
        if link != nil {
            guard let revision = state?.revision else { return }
            sendMove(move, revision: revision, attempt: 0); return
        }
        if queue.move(move) { refreshQueue(); save() }
    }
    private func sendMove(_ edit: QueueMove, revision: Int, attempt: Int) {
        let ref = UUID().uuidString; pendingMove = (edit, ref, revision, attempt)
        var args = edit.arguments; args["rev"] = revision; args["ref"] = ref; send("move", args)
    }
    public func jump(to entry: PlaybackQueueEntry) {
        if link != nil { send("jump", ["entry": entry.id]); return }
        if queue.jump(entry) != nil { consecutiveFailures = 0; localLoad() }
    }
    public func remove(_ entry: PlaybackQueueEntry) {
        if link != nil { send("remove", ["entries": [entry.id]]); return }
        queue.remove(entry); refreshQueue(); save()
    }
    public func previous() {
        if link != nil { send("previous"); return }
        if position > 3 { seek(0) } else if queue.previous() != nil { localLoad() }
    }
    public func next() {
        if link != nil { send("next"); return }
        if queue.next() != nil { localLoad() } else { localStop() }
    }
    public func toggle() {
        if link != nil {
            if !connected && state?.activeDevice == deviceID && output.key != nil {
                playing.toggle(); streams.setPlaying(playing)
            } else { send(current == nil ? "play" : "toggle") }
            return
        }
        if current == nil { if queue.next() != nil { localLoad() }; return }
        playing.toggle(); streams.setPlaying(playing)
        if playing && streams.key == nil { localLoad(at: position) } else { save() }
    }
    public func seek(_ seconds: Double) {
        guard seconds.isFinite, current != nil else { return }
        let p = max(0, duration > 0 ? min(duration, seconds) : seconds)
        if link != nil && (connected || state?.activeDevice != deviceID || output.key == nil) {
            if let ms = Int(exactly: (p * 1000).rounded()) { send("seek", ["positionMs": ms]) }; return
        }
        streams.seek(p); position = p; save()
    }
    public func transfer(to id: String) { send("transfer", ["to": id]) }
    #if os(macOS)
    public func selectOutput(_ uid: String?) { output.outputDeviceUID = uid }
    #endif
    public func coverURL(for song: Song) -> URL? { song.coverArt.flatMap { coverURL(id: $0) } }
    public func coverURL(id: String) -> URL? { api?.coverURL(id: id) }

    /// Device volume belongs to that device even when it isn't the active output. Never change activeDevice here.
    public func setDeviceVolume(_ id: String, volume: Double? = nil, muted: Bool? = nil) {
        guard volume != nil || muted != nil, volume?.isFinite != false else { return }
        let level = volume.map { min(1, max(0, $0)) }
        if id == deviceID {
            applyLocalVolume(level ?? localVolume, muted: muted ?? localMuted)
            link?.device(volume: localVolume, muted: localMuted)
        } else if link != nil {
            var args: [String: Any] = ["device": id]
            args["volume"] = level; args["muted"] = muted
            send("volume", args)
        }
    }
    private func applyLocalVolume(_ volume: Double, muted: Bool) {
        localVolume = volume; localMuted = muted; output.volume = muted ? 0 : volume
    }
    private func publishQueue(_ entries: [PlaybackQueueEntry]) {
        queueEntries = entries; upcoming = entries.map(song(for:))
    }
    private func refreshQueue() { publishQueue(queue.entries); updatePreload() }
    private func localLoad(play: Bool = true, at p: Double = 0, allowAdopt: Bool = false) {
        guard let id = queue.current, let song = byID[id], let api else { return }
        resetCounters(); current = song; duration = song.duration; position = p; playing = play
        streams.start(song, key: id, api: api, at: p, play: play, allowAdopt: allowAdopt); refreshQueue(); if play { save() }
    }
    private func localStop() { stopAudio(); playing = false; position = 0; save() }
    private func finished(_ ended: Bool) {
        guard let key = output.finishedKey, key == streams.key else { return }
        let at = output.finishedPosition
        if !ended && streams.retryDecode(at: at) { return }
        if ended && downshift > 0 && !loweredThisTrack {
            smoothTracks += 1
            if smoothTracks >= 2 { downshift -= 1; smoothTracks = 0 }
        }
        if let link {
            guard let s = state, s.activeDevice == deviceID, key == s.key else { stopAudio(); return }
            waitingForAdvance = (key, s.revision)
            if connected { link.report(ended ? "ended" : "failed", key: key, position: at) }
            else { stopAudio(); playing = false }
            return
        }
        if !ended {
            consecutiveFailures += 1
            message = "无法播放「\(current?.title ?? "当前歌曲")」。"
            if consecutiveFailures >= 5 { localStop(); return }
        } else { consecutiveFailures = 0 }
        if queue.next(ended: ended) != nil { localLoad(allowAdopt: ended) } else { localStop() }
    }
    private func resetCounters() {
        lastAudible = nil; announced = false; counted = false; listened = 0; stallBegan = nil; loweredThisTrack = false
        streams.configure(quality, metered: metered, downshift: downshift)
        lastTick = ProcessInfo.processInfo.systemUptime; lastReport = Date()
    }
    private func report(_ op: String) {
        guard connected, state?.activeDevice == deviceID, let key = output.key else { return }
        link?.report(op, key: key, position: output.position)
    }
    private func tick() {
        let now = ProcessInfo.processInfo.systemUptime, delta = min(1, max(0, now - lastTick)); lastTick = now
        guard output.key != nil else { if let state { position = state.position }; return }
        position = output.position
        let audible = output.isAudible
        if audible { listened += delta; consecutiveFailures = 0; stallBegan = nil }
        else if !output.wantsPlayback { stallBegan = nil }
        else if let began = stallBegan, now - began >= 4.5, !loweredThisTrack, streams.plan?.requestedTier != nil,
                downshift < quality.maxDownshift(metered: metered) {
            loweredThisTrack = true; downshift += 1; smoothTracks = 0
            streams.configure(quality, metered: metered, downshift: downshift)
        }
        if lastAudible != audible && (audible || !output.wantsPlayback) {
            lastAudible = audible; report(audible ? "playing" : "paused")
        }
        if let api, let current, audible {
            if !announced { announced = true; Task { try? await api.scrobble(id: current.id, submission: false) } }
            if !counted && listened >= (duration > 0 ? min(240, duration / 2) : 240) {
                counted = true; Task { try? await api.scrobble(id: current.id, submission: true) }
            }
            if Date().timeIntervalSince(lastReport) >= 30 {
                lastReport = Date(); if link != nil { report("position") } else { save() }
            }
        }
    }
    private func save() {
        guard link == nil, let api, let id = queue.current else { return }
        let ids = queue.snapshot, pos = position, prior = writer
        // 旧存档不能比新存档更晚抵达服务器。
        writer = Task { await prior?.value; try? await api.saveQueue(ids: ids, current: id, position: pos) }
    }
    @discardableResult public func close() -> Task<Void, Never>? {
        if output.key != nil { position = output.position }
        save(); generation = UUID(); ticker?.cancel(); ticker = nil
        let goodbye = link?.stop()
        link = nil; state = nil; stopAudio(); resetNetworkQuality()
        return goodbye ?? writer
    }
    public func signOut() {
        let login = api?.login
        close(); api = nil; songs = []; byID = [:]; queue = LocalQueue(); devices = []; publishQueue([])
        remoteContext = []; localContextLabel = nil
        if let login, login.apiKey != nil { Task { await BrowserAuthorization.revoke(login) } }
        signedIn = false; busy = false; connected = false; playing = false; current = nil
        activeDeviceName = nil; duration = 0; position = 0; message = nil
        do { try CredentialStore.clear() } catch { message = "无法清除钥匙串中的登录凭证。" }
    }
}
