import AVFoundation
import Combine
import Foundation

/// Mac 和 iOS 只绘制这个状态；Connect v2 和本机播放不各自维护一份可写队列。
///
/// Here: signing in, the library and what is shown. PlaybackControl.swift has what the user can do, PlaybackPresses.swift how
/// the server hears of it, PlaybackFollow.swift how this device's audio follows the session, or its own queue, and what
/// becomes of songs that end or fail.
@MainActor public final class MusicStore: ObservableObject {
    @Published public internal(set) var songs: [Song] = []
    /// The songs the user likes → since when. (`Song.starred` is what it was when the library was read.)
    @Published public internal(set) var likes: [String: String] = [:]
    @Published public internal(set) var signedIn = false
    @Published public internal(set) var busy = false
    /// What went wrong with signing in; everything later is a notice.
    @Published public var message: String?
    /// The saved sign-in is there, the server is not: why (rule W2).
    @Published public internal(set) var unreachable: String?
    /// The server and user of the saved sign-in, to fill in when they are asked for again.
    public internal(set) var lastLogin: (server: String, user: String)?
    public let notices: Notices

    @Published public internal(set) var current: Song?
    @Published public internal(set) var playing = false
    /// The position alone: `position` is what it says, and a change of it is not one of the store.
    public let clock = PlaybackClock()
    public internal(set) var position: Double { get { clock.position } set { clock.position = newValue } }
    @Published public internal(set) var duration = 0.0
    @Published public internal(set) var upcoming: [Song] = []
    @Published public internal(set) var queueEntries: [PlaybackQueueEntry] = []
    @Published public internal(set) var devices: [ConnectDevice] = []
    @Published public internal(set) var activeDeviceName: String?
    @Published public internal(set) var connected = false
    /// The song stands here because it cannot go on; the play button tries again.
    @Published public internal(set) var trouble: PlaybackTrouble? {
        didSet { if trouble == nil, let id = troubleNotice { troubleNotice = nil; notices.dismiss(id) } }
    }
    var troubleNotice: Int?

    @Published public internal(set) var quality: QualityPreferences
    @Published public internal(set) var qualityBadge = ""
    @Published public internal(set) var metered = false
    @Published var localVolume: Double
    @Published var localMuted = false
    @Published var state: ConnectState?
    @Published var queue: LocalQueue

    public let deviceID: String
    public let deviceName: String
    public var libraryAPI: SubsonicAPI? { api }
    public var supportsConnect: Bool { link != nil }
    public var activeDeviceID: String? { supportsConnect ? state?.activeDevice : deviceID }
    public var lastDeviceName: String? { state?.activeDevice == nil ? state?.lastDeviceName : nil }
    public var playbackOrder: PlaybackOrder { state?.mode ?? queue.mode }
    public var stopAfterCurrent: Bool { state?.stopAfterCurrent ?? queue.stopAfterCurrent }
    /// What the songs come from.
    public var context: PlaybackContext? { supportsConnect ? state?.context : localContext }
    public var contextLabel: String? { context.flatMap { $0.label.isEmpty ? nil : $0.label } }
    public var nextSong: Song? { (supportsConnect ? state?.nextID : queue.following).map(song(id:)) }
    public var localDevice: ConnectDevice {
        ConnectDevice(id: deviceID, name: deviceName, canPlay: true, kind: "desktop", volume: localVolume, muted: localMuted)
    }
    public var outputDevice: ConnectDevice {
        guard let id = activeDeviceID, id != deviceID else { return localDevice }
        return devices.first { $0.id == id } ?? ConnectDevice(id: id, name: activeDeviceName ?? id, canPlay: false)
    }
    public func song(for entry: PlaybackQueueEntry) -> Song { song(id: entry.trackID) }
    func song(id: String) -> Song { byID[id] ?? Song(id: id, title: id) }

    let output: any SoundOutput
    let streams: any SongStreams
    let timing: Timing
    /// Makes the connections to the session; nil: the system's.
    var makeSocket: ((URL) -> any ConnectSocket)?
    let defaults: UserDefaults?
    private var network: PlaybackNetwork?
    var api: SubsonicAPI?
    /// Every song this app knows: the library, and what playlists, the server's search and the session named besides.
    var byID: [String: Song] = [:]
    var link: ConnectLink?
    var generation = UUID()
    private var ticker: Later?
    private var writer: Task<Void, Never>?

    // PlaybackPresses.swift
    var presses = Presses()
    /// The commands that wait for the connection, or for the server to be told, in their order.
    var line: [(@escaping () -> Void) -> Void] = []
    var untilTold: [() -> Void] = []
    /// The seeks that wait for the answer to a song that was asked for before them.
    var untilAnswered: [() -> Void] = []
    /// The latest places that were sought here (ms): a session that is there was moved from here.
    var sought: [Int] = []
    /// The music stopped here by itself, and the session plays on what was asked for before: until all of that has its answer, that
    /// is not followed.
    var isWaitingForStopped = false
    /// The pause that stands is not one that was pressed (holdTheNext).
    var isHoldingStopped = false
    /// How many own reports that it plays, or is paused, have no answer yet; a session that says otherwise is not followed before
    /// that, or two of them that cross would start and stop the music for ever.
    var saidStates = 0, isUnsettled = false

    // PlaybackFollow.swift
    var heard = HeardPlays()
    var auto = AutoQuality()
    var localContext: PlaybackContext?
    var sessionQueue = ConnectQueue.empty
    /// The list this device last sent, in its own order.
    var sentList: [String] = []
    /// The connection is new: what is true now, the session or this device, is not settled.
    var isRejoining = false
    /// What ended here while the connection was down, to be said when it is back.
    var unsaid: [Unsaid] = []
    /// It is being said, and the session that answers waited for.
    var isSayingEnds = false
    /// The number of the play that was last said to have ended then.
    var toldEnd: Int?
    /// The key of the song this device went on to by itself while the connection was down.
    var aloneKey: String?
    var aloneCount = 0
    /// The song that ended here: the session was told, and its answer is on the way (`waits`), or it will be (`kept`). `plays`: how
    /// often play or pause had been pressed by then.
    var ended: (key: String, position: Double, play: Int?, kept: Bool, waits: Bool, number: Int, plays: Int)?
    var endCount = 0
    /// The song that began by itself when the last one ended, before the queue or the session said so.
    var beganAhead: String?
    /// Another number for each load: what an answer is still about.
    var loads = 0
    /// How much of the song had been heard (ms) when it was tried once more after the network had been away.
    var retriedAfter: Double?
    var ownPosition = OwnPosition()
    /// It is to sound and does not: while it loads, after a seek, or for want of data.
    var waitingSince: TimeInterval?, askedAt = -TimeInterval.infinity
    /// A seek is under way in the player.
    var isSeeking = false
    /// Whether the system has stopped the player (AudioOutput.isStopped), and for how many looks. (In the tests a player that is
    /// paused from outside stands for one without data, unless they say otherwise.)
    var isStoppedBySystem: () -> Bool = { false }
    var stillLooks = 0
    /// Asks whether the server is there. (The tests answer in their own time.)
    var askServer: @MainActor (SubsonicAPI?, @escaping @MainActor (Bool) -> Void) -> Void = { api, then in
        Task { @MainActor in then(await api?.answers() == true) }
    }
    /// Another number for each wish to play something: a list that is still fetched for an earlier one is not played.
    var wishes = 0
    var lastReport = -TimeInterval.infinity
    var lastAudible: Bool?
    var announced = false
    var failures = 0
    var strangers: [String: Task<Song?, Error>] = [:]

    // The library
    private var libraryReadAt = Date()
    private var knownCount: Int?
    private(set) var libraryReads = 0
    private var lostAt: TimeInterval?

    // Likes.swift
    var marks: MarksFollower?
    var likings: [String: Liking] = [:]
    var likeChanges = 0

    public convenience init() {
        let defaults = UserDefaults.standard, key = "SonusConnectDeviceID"
        let id = defaults.string(forKey: key) ?? UUID().uuidString
        defaults.set(id, forKey: key)
        let output = AudioOutput()
        self.init(deviceID: id, name: DeviceName.here(), output: output, defaults: defaults)
        isStoppedBySystem = { [weak output] in output?.isStopped == true }
        network = PlaybackNetwork { [weak self] value in
            Task { @MainActor in
                guard let self else { return }
                self.link?.reconnect() // the network is there (again)
                guard self.metered != value else { return }; self.metered = value; self.resetNetworkQuality()
            }
        }
    }
    convenience init(deviceID: String, name: String, output: AudioOutput, defaults: UserDefaults? = nil, notices: Notices? = nil) {
        self.init(deviceID: deviceID, name: name, output: output, streams: PlaybackStreams(output: output), timing: .system, defaults: defaults, notices: notices)
    }
    init(deviceID: String, name: String, output: any SoundOutput, streams: any SongStreams, timing: Timing, defaults: UserDefaults? = nil,
         notices: Notices? = nil) {
        self.output = output; self.streams = streams; self.timing = timing; self.defaults = defaults; self.notices = notices ?? Notices()
        // Without settings (tests) the volume the output was given stays.
        let volume = defaults.map { ($0.object(forKey: "SonusVolume") as? Double).map { min(1, max(0, $0)) } ?? 0.8 }
        localVolume = volume ?? output.volume
        if let volume { output.volume = volume }
        quality = defaults?.data(forKey: "SonusAudioQuality").flatMap { try? JSONDecoder().decode(QualityPreferences.self, from: $0) } ?? QualityPreferences()
        queue = LocalQueue(mode: defaults?.string(forKey: "SonusPlaybackOrder").flatMap(PlaybackOrder.init(rawValue:)) ?? .default)
        self.deviceID = deviceID; deviceName = name
        streams.configure(quality, metered: metered, downshift: 0)
        streams.onBadge = { [weak self] value in self?.qualityBadge = value }
        output.onStall = { [weak self] in
            guard let self, self.waitingSince == nil, self.streams.wantsPlayback else { return }
            self.waitingSince = self.uptime
        }
        output.onReady = { [weak self] in self?.reportLoaded() }
        output.onSeek = { [weak self] in self?.isSeeking = false; self?.report("position") }
        output.onFinish = { [weak self] ended in self?.finished(ended) }
    }

    public func setQuality(_ value: QualityPreferences) {
        guard quality != value else { return }; quality = value
        if let data = try? JSONEncoder().encode(value) { defaults?.set(data, forKey: "SonusAudioQuality") }
        resetNetworkQuality()
    }
    private func resetNetworkQuality() { auto = AutoQuality(); configureStreams() }
    func configureStreams() { streams.configure(quality, metered: metered, downshift: auto.lowered) }

    // MARK: Signing in

    /// With the sign-in kept from the last time. Without a network it stays: `unreachable`, to be tried again.
    public func restore() async {
        guard !busy, !signedIn else { return }
        do {
            guard let login = try CredentialStore.load() else { return }
            await restore { SubsonicAPI(login: login) }
        } catch { message = "无法读取钥匙串中的登录信息，请重新登录。" }
    }
    func restore(_ source: () -> SubsonicAPI) async {
        let api = source()
        lastLogin = (api.login.server, api.login.user)
        do { try await load { api }; unreachable = nil }
        catch let error as APIError where error.refusesLogin { unreachable = nil; message = APIError.subsonic(44).localizedDescription }
        catch { if !error.isCancellation { unreachable = Notices.words(error) } }
    }
    public func signIn(server: String, user: String, password: String) async {
        guard !busy, !signedIn else { return }
        do {
            try await load { try await SubsonicAPI.signIn(server: server, user: user, password: password) }
            if signedIn, let api {
                do { try CredentialStore.save(api.login) }
                catch { notices.say("已登录，但未能将登录信息存入钥匙串。", .warning) }
            }
        } catch { if !error.isCancellation { message = Self.signInFailure(error, server: server) } }
    }
    public static func signInFailure(_ error: Error, server: String) -> String {
        guard error is URLError else { return error.localizedDescription }
        let host = (try? Login.address(server))?.host ?? server
        return "连不上 \(host)。检查地址和网络；服务器在外网时需要 HTTPS。"
    }

    func load(_ source: () async throws -> SubsonicAPI) async throws {
        let id = UUID(); generation = id; busy = true; message = nil
        defer { if generation == id { busy = false } }
        let api = try await source()
        let began = Date()
        let library = try await api.songs()
        let v2 = try await api.supportsConnectV2()
        let saved = v2 ? nil : try? await api.savedQueue()
        guard generation == id else { return }
        self.api = api; take(library, readAt: began); signedIn = true
        marks = MarksFollower(ask: { [weak self] since in
            guard let self else { throw CancellationError() }
            let reads = self.libraryReads, answer = try await api.marks(since: since)
            guard reads == self.libraryReads, id == self.generation else { throw CancellationError() } // the library is newer
            return answer
        }, use: { [weak self] answer, skip in self?.apply(answer.song ?? [], skip: skip) })
        if v2 { attachConnect(api) }
        else if let saved, let song = byID[saved.current] {
            queue.resume(saved.ids.filter { byID[$0] != nil }, at: song.id)
            localContext = PlaybackContext(kind: "queue", id: "continue", label: "上次的播放队列")
            localLoad(play: false, at: saved.position)
            notices.say("接着上次听：\(song.title)", action: "接着播放") { [weak self] in self?.resume() }
        }
        ticker?.callOff(); tickLater()
    }
    private func tickLater() { ticker = timing.after(0.5) { [weak self] in self?.tickLater(); self?.tick() } }

    private func attachConnect(_ api: SubsonicAPI) {
        let client = ConnectLink(url: api.connectURL, deviceID: deviceID, name: deviceName, timing: timing, socket: makeSocket)
        link = client
        client.onWelcome = { [weak self] in self?.isRejoining = true }
        client.onState = { [weak self] state in self?.follow(state) }
        client.onQueue = { [weak self] queue in
            guard let self else { return }
            self.sessionQueue = queue; self.publishQueue(queue.entries); self.meet(queue.entries.prefix(20).map(\.trackID))
        }
        client.onDevices = { [weak self] devices in self?.devices = devices; self?.updateDeviceLabel() }
        client.onDeviceVolume = { [weak self] volume, muted in self?.applyLocalVolume(volume, muted: muted) }
        client.onAvailability = { [weak self] ready in
            guard let self else { return }
            self.connected = ready
            if !ready {
                self.lostAt = self.timing.now()
                self.saidStates = 0; self.isWaitingForStopped = false
                if self.isHoldingStopped { self.isHoldingStopped = false; if self.presses.wish == .pause { self.presses.rest() } }
                self.followAsItIs()
                if self.isSayingEnds { self.isSayingEnds = false; self.presses.isTelling = false } // from the beginning, next time
                self.goOnAlone(); self.goOnWithLine(); return
            }
            if let lost = self.lostAt, self.timing.now() - lost > 3 { self.notices.say("已重新连接服务器", .done) }
            self.lostAt = nil
        }
        client.onAnswer = { [weak self] in self?.answered() }
        client.onFailure = { [weak self] failure in self?.notices.say(failure.message, failure.code == "unplayable" ? .warning : .failure) }
        client.onMarks = { [weak self] in
            guard let self, let state = self.state else { return }
            // The first time, from before the library was read, by the server's clock.
            self.marks?.from(state.serverNow - Date().timeIntervalSince(self.libraryReadAt) * 1000)
            self.marks?.want()
        }
        client.onResume = { [weak self] in
            guard let self else { return nil }
            // What was said over the last connection may never have arrived; this is said now.
            self.ownPosition.forget()
            let goes = self.whatGoesOn
            if let own = goes.flatMap({ ConnectMessage.milliseconds($0.position) }) { self.ownPosition.say(own, now: self.uptime) }
            return goes
        }
        client.onReplaced = { [weak self] in
            guard let self else { return }
            self.releaseAudio(); self.unsaid = []; self.presses.drop()
            self.state = nil; self.playing = false; self.devices = []; self.activeDeviceName = nil
            self.notices.say("这台设备的播放由另一个窗口接管了。在这里按播放就接回来。", .warning)
        }
        client.device(volume: localVolume, muted: localMuted)
        client.start()
    }
    /// Pressed on the words that say it is lost (rule W2).
    public func reconnect() { link?.reconnect(byUser: true) }

    func updateDeviceLabel() {
        guard let state, let id = state.activeDevice else { activeDeviceName = nil; return }
        activeDeviceName = id == deviceID ? nil : devices.first { $0.id == id }?.name ?? state.lastDeviceName
    }

    // MARK: The library

    private func take(_ library: [Song], readAt began: Date) {
        for song in library { byID[song.id] = song }
        songs = library; libraryReadAt = began; libraryReads += 1
        likes = keepingOwn(Dictionary(library.compactMap { song in song.starred.map { (song.id, $0) } }, uniquingKeysWith: { first, _ in first }))
        if let song = current, let updated = byID[song.id], updated != song { current = updated }
        publishQueue(queueEntries)
    }
    /// Songs from elsewhere than the library: a playlist, the server's search, a song the session names.
    func learn(_ songs: [Song]) { for song in songs where byID[song.id] == nil { byID[song.id] = song } }

    /// 刷新曲库，不重新登录，也不重建当前播放队列或音频设备。
    public func refreshLibrary() async {
        guard let api, !busy else { return }
        let session = generation; busy = true
        defer { if generation == session { busy = false } }
        do {
            let began = Date(), fresh = try await api.songs()
            guard generation == session, !Task.isCancelled else { return }
            take(fresh, readAt: began)
        } catch { if generation == session && !Task.isCancelled { notices.say(error, action: "重试") { [weak self] in Task { await self?.refreshLibrary() } } } }
    }
    /// The app is in front again (rule L1): the library is read anew only when the server has another number of songs. For what
    /// the user liked and played meanwhile there is refreshMarks.
    public func refreshIfChanged() async {
        guard let api, !busy, let count = try? await api.songCount(), count != knownCount ?? songs.count else { return }
        let reads = libraryReads
        await refreshLibrary()
        if libraryReads != reads { knownCount = count } // (it may count songs it does not list)
    }

    /// Whether this server says what the user likes and plays elsewhere.
    var hasMarks: Bool { link?.can("marks") == true }

    public func coverURL(for song: Song) -> URL? { song.coverArt.flatMap { coverURL(id: $0) } }
    public func coverURL(id: String) -> URL? { api?.coverURL(id: id) }

    func publishQueue(_ entries: [PlaybackQueueEntry]) {
        queueEntries = entries; upcoming = entries.map(song(for:))
    }

    // MARK: The end

    /// Without Connect the queue is kept on the server (rule T12).
    func save() {
        guard link == nil, let api, let id = queue.current else { return }
        let ids = queue.snapshot, pos = position, prior = writer
        // 旧存档不能比新存档更晚抵达服务器。
        writer = Task { await prior?.value; try? await api.saveQueue(ids: ids, current: id, position: pos) }
    }
    @discardableResult public func close() -> Task<Void, Never>? {
        if output.key != nil { position = output.position }
        listen(); heard.leave(); tellHeard(); countOwn()
        save(); generation = UUID(); ticker?.callOff(); ticker = nil
        // (Gone before it is stopped: what has no answer now is not sent once more.)
        let old = link
        link = nil; state = nil; presses.drop(); releaseAudio()
        let goodbye = old?.stop()
        resetNetworkQuality()
        return goodbye ?? writer
    }
    public func signOut() {
        let login = api?.login
        close(); api = nil; songs = []; byID = [:]; strangers = [:]; queue = LocalQueue(mode: queue.mode); devices = []; publishQueue([])
        sessionQueue = .empty; localContext = nil; sentList = []; unsaid = []; isSayingEnds = false; toldEnd = nil; presses = Presses(); sought = []; saidStates = 0; isUnsettled = false; heard = HeardPlays(); likes = [:]; likings = [:]; marks = nil; lostAt = nil; knownCount = nil
        if let login, login.apiKey != nil { Task { await BrowserAuthorization.revoke(login) } }
        signedIn = false; busy = false; connected = false; playing = false; current = nil; unreachable = nil; lastLogin = nil
        activeDeviceName = nil; duration = 0; position = 0; message = nil; notices.clear()
        do { try CredentialStore.clear() } catch { message = "无法清除钥匙串中的登录信息。" }
    }
}
