#if os(macOS)
import Foundation
import JavaScriptCore
import Testing
@testable import SonusCore

/// This app's MusicStore and its connection against the protocol's reference server (tools/demo-server/connect-session.mjs,
/// in JavaScriptCore), with the clock, the network and the player in the test's hands: minutes of lost and slow connections
/// in no time, the same each time, and without a sound. (web/test/world.mjs is the same for the web client.)
@MainActor final class World {
    typealias Fields = [String: Any]
    /// Every song is this long, in seconds.
    static let length = 100.0
    nonisolated static let songs = ["one", "two", "three"]
    static let mac = "the-mac-of-the-user", phone = "a-phone-of-the-user"

    private final class Clock: @unchecked Sendable { var now = 1_000_000.0 }
    private let clock = Clock()
    /// `here`: of this computer, which stands still while it sleeps.
    private var timers: [(at: TimeInterval, later: Later, here: Bool)] = []
    var now: TimeInterval { clock.now }

    /// Seconds a message takes, each way. (Never none: the server tells what was before a press from what came after it by its
    /// clock, in milliseconds.)
    var lag = 0.001
    /// Seconds the server's clock is from this one.
    var serverClock = 0.0
    /// Whether connections can be made.
    var hasNetwork = true
    /// The connection is dead, and nobody has noticed: nothing arrives, and what was sent on it by then never will.
    var isDead = false
    /// The same, but only what the server says is lost.
    var isDeaf = false
    /// Without the network the player has data for that many seconds, and then it is silent.
    var buffer = Double.infinity
    private var lostAt: TimeInterval?
    private(set) var isAsleep = false
    /// Kinds of messages of the server's that never arrive.
    var hidden: Set<String> = []
    /// What this app sent, when.
    private(set) var sent: [(at: TimeInterval, message: Fields)] = []
    /// When it began to make connections.
    private(set) var openings: [TimeInterval] = []
    /// `next` asked for while no device was the active one: the session moves, and stays paused.
    private(set) var nextForNobody = 0
    /// Songs that ended here, as the server heard, and it has stopped at the next one before this app heard of that. (The `resume`
    /// is about the song before, then, and is not taken: this device stops, says connect.md, The music goes on.)
    private(set) var stoppedAfterAnEnd = 0
    private var lastEnded: String?
    /// The music here has just stopped by itself (rule T9); the songs are over, here or for the server.
    var onTrouble: () -> Void = {}, onOver: () -> Void = {}
    private var isHeld = false, isOut = false
    /// What happened, for the log of a test that failed.
    private(set) var story: [String] = []
    var log: String { story.suffix(150).joined(separator: "\n") }
    /// What the person was told.
    private(set) var notices: [Notice] = []

    private let js = JSContext()!
    private var sockets: [String: WorldSocket] = [:]
    private weak var latest: WorldSocket?
    private var isPhoneThere = false

    private(set) var store: MusicStore!
    private(set) var sound: WorldSound!
    private var streams: WorldStreams!

    init() throws {
        js.exceptionHandler = { _, error in Issue.record("the reference server: \(error?.toString() ?? "")") }
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        // Two modules in one script: without what they say to each other.
        var script = ""
        for file in ["web/src/api/queue.js", "tools/demo-server/connect-session.mjs"] {
            for line in try String(contentsOf: root.appendingPathComponent(file), encoding: .utf8).split(separator: "\n", omittingEmptySubsequences: false) {
                if line.hasPrefix("import ") || line.hasPrefix("export {") { continue }
                script += String(line.hasPrefix("export ") ? line.dropFirst(7) : line) + "\n"
            }
        }
        // (What it takes at random is the same each time.)
        js.evaluateScript(script + """
        var luck = 1; Math.random = () => (luck = luck * 48271 % 2147483647) / 2147483647;
        var theTime = 0, server, world = {
          start(saved) {
            const about = id => ({ title: id, artist: 'a', album: 'al', albumId: 'al-' + id, durationMs: \(Int(Self.length * 1000)), folder: '' });
            server = new ConnectSession({ now: () => theTime, lookup: about, saved });
          },
          hello: text => server.hello(JSON.parse(text)).out,
          message: (id, text) => server.message(id, JSON.parse(text)),
          drop: id => server.drop(id), leave: id => server.leave(id), tick: () => server.tick(),
          restart() { world.start(JSON.parse(JSON.stringify(server.save()))); return []; },
          look: () => ({ ...server.session(), place: server.positionAt(), manual: server.queue.manual.length }),
          call(time, what, ...args) { theTime = time; return JSON.stringify({ result: world[what](...args), timer: server.nextTimer() }); },
        };
        world.start(null);
        """)
    }

    // MARK: Time

    /// `work`, at that time, after what was to happen then already.
    @discardableResult fileprivate func at(_ time: TimeInterval, here: Bool = false, _ work: @escaping @MainActor () -> Void) -> Later {
        let later = Later(work)
        timers.append((at: time, later: later, here: here))
        return later
    }
    fileprivate var timing: Timing {
        let clock = clock
        return Timing(now: { clock.now }, uptime: { clock.now }, schedule: { [weak self] seconds, work in
            self?.at(clock.now + seconds, here: true, work) ?? Later(work)
        })
    }

    /// The time goes on by that many seconds.
    func run(_ seconds: Double) async {
        let end = clock.now + seconds
        var turns = 0
        hear()
        while let i = timers.indices.filter({ timers[$0].at <= end && !(isAsleep && timers[$0].here) }).min(by: { timers[$0].at < timers[$1].at }) {
            let timer = timers.remove(at: i)
            guard !timer.later.isOver else { continue }
            clock.now = max(clock.now, timer.at)
            timer.later.happen()
            hear(); look()
            turns += 1
            if turns % 50 == 0 { await Task.yield() }
        }
        clock.now = end
        for _ in 0..<3 { await Task.yield() }
    }
    /// True: it came to be so within that many seconds.
    @discardableResult func run(until condition: () -> Bool, within seconds: Double = 60) async -> Bool {
        let end = clock.now + seconds
        while !condition() {
            guard clock.now < end else { return false }
            await run(0.05)
        }
        return true
    }
    func tell(_ line: String) { story.append(String(format: "%9.3f  ", clock.now - 1_000_000) + line) }
    private func hear() {
        for notice in store?.notices.shown ?? [] where notice.id > notices.last?.id ?? 0 { notices.append(notice); tell("NOTICE \(notice.text)") }
    }
    /// The system stops the player, because its output went, say; nobody tells this app.
    func stopThePlayer() { tell("the system stops the player"); sound.stopBySystem() }
    /// Whether the music here has just stopped by itself, or is over.
    func look() {
        let held = store?.trouble != nil, out = store != nil && store.ended != nil && !store.playing
        if held, !isHeld { onTrouble() }
        if out, !isOut { onOver() }
        isHeld = held; isOut = out
    }
    /// What went wrong, as the person was told.
    var complaints: [String] { hear(); return notices.filter { $0.kind == .failure || $0.kind == .warning }.map(\.text) }

    // MARK: The server

    struct Server: Decodable {
        struct Entry: Decodable { let key, trackId: String }
        let activeDevice: String?, current: Entry?, playing: Bool, place: Double, play, rev, manual: Int
        var track: String? { current?.trackId }
        /// Seconds.
        var position: Double { place / 1000 }
    }
    var server: Server {
        // (What the reference server answers is always there.)
        let data = try! JSONSerialization.data(withJSONObject: call("look") as! Fields)
        return try! JSONDecoder().decode(Server.self, from: data)
    }
    private func call(_ what: String, _ arguments: String...) -> Any? {
        var all: [Any] = [((clock.now + serverClock) * 1000).rounded(.down), what]
        for argument in arguments { all.append(argument) }
        guard let text = js.objectForKeyedSubscript("world")?.invokeMethod("call", withArguments: all)?.toString(),
              let answer = try? JSONSerialization.jsonObject(with: Data(text.utf8)) as? Fields else { return nil }
        // The grace period of a device that is gone.
        if let due = answer["timer"] as? Double, what != "look" { _ = at(max(clock.now, due / 1000 - serverClock + 0.001)) { [weak self] in self?.serve("tick") } }
        return answer["result"]
    }
    private func serve(_ what: String, _ arguments: String...) {
        let answers = (arguments.count == 2 ? call(what, arguments[0], arguments[1]) : arguments.count == 1 ? call(what, arguments[0]) : call(what)) as? [Fields] ?? []
        for answer in answers {
            guard let to = answer["to"] as? String, let message = answer["msg"] as? Fields, let socket = sockets[to] else { continue }
            socket.receive(message)
        }
    }
    private static func text(_ fields: Fields) -> String {
        (try? JSONSerialization.data(withJSONObject: fields)).map { String(decoding: $0, as: UTF8.self) } ?? ""
    }

    /// A message of this app's arrived.
    fileprivate func arrived(_ message: Fields, on socket: WorldSocket) {
        if message["type"] as? String == "hello", let id = message["deviceId"] as? String {
            let old = sockets[id]
            socket.device = id; sockets[id] = socket
            if let old, old !== socket { old.close(by: 4000) }
            let now = server, resume = message["resume"] as? Fields
            if id == Self.mac, let key = resume?["key"] as? String, key == lastEnded, key != now.current?.key, now.activeDevice == nil { stoppedAfterAnEnd += 1 }
            serve("hello", Self.text(message))
        } else if let id = socket.device, sockets[id] === socket {
            if message["action"] as? String == "next", server.activeDevice == nil { nextForNobody += 1 }
            if message["event"] as? String == "ended" { lastEnded = message["key"] as? String }
            serve("message", id, Self.text(message))
            if ["ended", "failed"].contains(message["event"] as? String ?? "") || message["action"] as? String == "next", !server.playing { onOver() }
        }
    }
    /// The server sees that a connection is gone.
    fileprivate func gone(_ socket: WorldSocket, saidGoodbye: Bool) {
        guard let id = socket.device, sockets[id] === socket else { return }
        sockets[id] = nil
        serve(saidGoodbye ? "leave" : "drop", id)
    }

    // MARK: The network

    private var isReachable: Bool { hasNetwork && !isDead }
    /// The player's data comes over it, from now on.
    func feed() {
        lostAt = isReachable ? nil : lostAt ?? now
        sound.starve(lostAt.map { now - $0 >= buffer } ?? false)
        at(now + 0.25) { [weak self] in self?.feed() }
    }
    fileprivate func note(_ message: Fields) { sent.append((at: now, message: message)) }
    /// The connection breaks, here and there, and none can be made until `hasNetwork` is true again.
    func breakDown() {
        tell("the connection breaks")
        hasNetwork = false
        if let socket = sockets[Self.mac] { gone(socket, saidGoodbye: false) }
        latest?.close(by: 0); hear()
    }
    /// The server stops, what it stores is kept, and another one starts. (It can be reached when `hasNetwork` is true again.)
    func restart() {
        tell("the server restarts")
        hasNetwork = false; isPhoneThere = false; sockets = [:]
        serve("restart")
        latest?.close(by: 1001); hear()
    }
    /// Another connection is this device now.
    func replace() { tell("another connection is this device"); latest?.close(by: 4000); hear() }
    /// The network is right again; until this app is connected, and then `seconds` more.
    func comeBack(_ seconds: Double = 0) async {
        hasNetwork = true; isDead = false; isDeaf = false; hidden = []
        tell("the network is back")
        let isBack = await run(until: { store.connected }, within: 120)
        #expect(isBack, "no connection any more")
        await run(seconds)
    }
    /// The computer sleeps for that long: nothing happens here, and the server sees the connection go.
    func sleep(_ seconds: Double) async {
        tell("the computer sleeps")
        store.systemWillSleep()
        let socket = sockets[Self.mac]
        await run(lag + 0.001)
        isAsleep = true
        if let socket { if !socket.isLost { gone(socket, saidGoodbye: false) }; socket.isLost = true }
        await run(seconds)
        isAsleep = false
        tell("the computer is awake")
    }
    /// The server sees that this app's connection is gone, and nobody has noticed here.
    func vanish() {
        tell("the server sees the connection go")
        if let socket = sockets[Self.mac] { gone(socket, saidGoodbye: false); socket.isLost = true }
    }
    /// The connection is dead, and this app has not noticed yet.
    var isStuck: Bool { latest?.isStuck == true }

    /// A command of another device of the user's.
    func phone(_ action: String, _ fields: Fields = [:]) {
        tell("phone: \(action)")
        if !isPhoneThere {
            isPhoneThere = true
            serve("hello", Self.text(["type": "hello", "deviceId": Self.phone, "name": "phone", "kind": "phone", "canPlay": true, "client": "x"]))
        }
        serve("message", Self.phone, Self.text(fields.merging(["type": "command", "action": action]) { $1 }))
    }
    /// The phone's app is closed.
    func phoneLeaves() { isPhoneThere = false; serve("leave", Self.phone) }

    // MARK: This app

    /// Signs in, and is connected.
    @discardableResult func signIn() async throws -> MusicStore {
        let timing = timing
        sound = WorldSound(timing); streams = WorldStreams(sound, timing)
        store = MusicStore(deviceID: Self.mac, name: "Mac", output: sound, streams: streams, timing: timing, notices: Notices(sleep: { _ in }))
        store.makeSocket = { [unowned self] _ in
            self.openings.append(self.now); self.tell("a connection is made")
            let socket = WorldSocket(self)
            self.latest = socket
            return socket
        }
        store.isStoppedBySystem = { [unowned self] in self.sound.isStopped }
        store.askServer = { [unowned self] _, then in self.at(self.now + 0.05, here: true) { then(self.isReachable) } }
        let songs = Self.songs.map { #"{"id":"\#($0)","title":"\#($0)","albumId":"al-\#($0)","suffix":"mp3","duration":\#(Self.length)}"# }.joined(separator: ",")
        let api = SubsonicAPI(login: try Login(server: "https://music.invalid", user: "u", salt: "salt", token: "token")) { request in
            let url = request.url!, method = url.lastPathComponent
            let answer = method.hasPrefix("search3") ? #","searchResult3":{"song":[\#(songs)]}"#
                : method.hasPrefix("getOpenSubsonicExtensions") ? #","openSubsonicExtensions":[{"name":"sonusConnect","versions":[2]}]"# : ""
            return (Data((#"{"subsonic-response":{"status":"ok""# + answer + "}}").utf8), HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!)
        }
        try await store.load { api }
        let isThere = await run(until: { store.connected })
        try #require(isThere, "not connected")
        return store
    }
    /// The songs play here, from the first one's `at`; the phone is there, too.
    @discardableResult func playing(_ ids: [String] = World.songs, at seconds: Double = 5) async throws -> MusicStore {
        if store == nil { try await signIn() }
        album(ids)
        let sounds = await run(until: { store.playing && sound.isAudible && server.playing && server.track == ids[0] })
        try #require(sounds, "it does not play")
        await run(1)
        if seconds != 1 { store.seek(seconds); await run(max(1, 3 * lag)) }
        return store
    }
    /// "Play this album".
    func album(_ ids: [String], done: ((ConnectFailure?) -> Void)? = nil) {
        let context = PlaybackContext(kind: "album", id: ids.joined(), label: "album")
        guard let done else { store.play(ids.map { store.song(id: $0) }, from: context); return }
        store.command("playContext", with: { ["context": ["kind": context.kind, "id": context.id, "label": context.label], "ids": ids, "startId": ids[0]] }, done: done)
    }

    /// The song that sounds here, or would; whether it does; the same as the window shows it and as the server has it.
    var summary: String {
        let there = server
        return "\(streams.song?.id ?? "none") \(sound.isAudible ? "sounds" : "silent") \(store.playing ? "playing" : "paused"), "
            + "server: \(there.track ?? "none") \(there.playing ? "playing" : "paused")"
    }
    static func summary(_ song: String, _ plays: Bool) -> String {
        "\(song) \(plays ? "sounds playing" : "silent paused"), server: \(song) \(plays ? "playing" : "paused")"
    }
    /// How far apart the place here and the server's are.
    var apart: Double { abs(server.position - store.place) }
}

/// A connection of this app's to that server.
@MainActor private final class WorldSocket: ConnectSocket {
    var onOpen: () -> Void = {}
    var onText: (Data) -> Void = { _ in }
    var onClose: (Int) -> Void = { _ in }
    var device: String?
    private unowned let world: World
    private var isOver = false, isBroken = false, isDeaf = false
    var isLost = false
    /// When the last message of each direction arrives: none overtakes another.
    private var there = 0.0, here = 0.0

    init(_ world: World) { self.world = world }
    var isStuck: Bool { !isOver && (isLost || isDeaf) }

    func open() { _ = world.at(world.now + 2 * world.lag) { [weak self] in self?.tryToOpen() } }
    private func tryToOpen() {
        guard !isOver else { return }
        if !world.hasNetwork { close(by: 0); return }
        // (The system asks again until somebody answers.)
        if world.isDead { _ = world.at(world.now + 1) { [weak self] in self?.tryToOpen() }; return }
        onOpen()
    }
    func send(_ text: String) {
        guard !isOver, let message = try? JSONSerialization.jsonObject(with: Data(text.utf8)) as? World.Fields else { return }
        world.note(message)
        isLost = isLost || world.isDead
        world.tell("→ \(isLost ? "(lost) " : "")\(Self.short(message))")
        guard !isLost else { return }
        there = max(there, world.now + world.lag)
        _ = world.at(there) { [self] in if !isBroken { world.arrived(message, on: self) } }
    }
    func receive(_ message: World.Fields) {
        isDeaf = isDeaf || world.isDead || world.isDeaf
        guard !isDeaf, !world.hidden.contains(message["type"] as? String ?? ""), let data = try? JSONSerialization.data(withJSONObject: message) else { return }
        here = max(here, world.now + world.lag)
        _ = world.at(here) { [weak self] in
            guard let self, !self.isOver, !self.world.isAsleep else { return }
            self.world.tell("← \(Self.short(message))")
            self.onText(data)
        }
    }
    /// Not from this app: the network, or the server.
    func close(by code: Int) {
        guard !isOver else { return }
        isOver = true; isBroken = true
        onClose(code)
    }
    func drop() { leave(saidGoodbye: false) }
    func close(saying last: String?) -> Task<Void, Never>? { leave(saidGoodbye: true); return nil }
    private func leave(saidGoodbye: Bool) {
        guard !isOver else { return }
        isOver = true
        guard !isLost, !world.isDead else { return }
        there = max(there, world.now + world.lag)
        _ = world.at(there) { [self] in if !isBroken { world.gone(self, saidGoodbye: saidGoodbye) } }
    }

    /// A message in a line of the log.
    private static func short(_ message: World.Fields) -> String {
        var words = ["type", "action", "event"].compactMap { message[$0] as? String }
        for field in ["ref", "rev", "positionMs", "key", "to", "play", "entry", "code", "resume"] {
            if let value = message[field] { words.append("\(field) \(value)".replacingOccurrences(of: "\n", with: " ")) }
        }
        if let session = message["session"] as? World.Fields {
            let current = session["current"] as? World.Fields, plays = session["playing"] as? Bool == true
            func say(_ value: Any?) -> String { value.map { "\($0)" } ?? "none" }
            words.append("rev \(say(session["rev"])): \(say(current?["trackId"])) \(say(current?["key"])) \(plays ? "playing" : "paused")")
            words.append("at \(say(session["positionMs"])), play \(say(session["play"])), active \(say(session["activeDevice"]).prefix(5))")
        }
        return words.joined(separator: " ")
    }
}

/// A player without sound, that does in the world's time what AudioOutput does.
@MainActor final class WorldSound: SoundOutput {
    private final class Slot {
        let song: String, serial: Int
        var key: String?, at: Double, since: TimeInterval?, end: Later?, isLoaded = false, isOver = false
        init(song: String, serial: Int, key: String?, at: Double) { self.song = song; self.serial = serial; self.key = key; self.at = at }
    }
    /// Until a song that was asked for can sound.
    var loading = 0.3
    /// How often something began to sound, and was silenced, and how it was moved (seconds, from and to).
    private(set) var starts = 0, stops = 0, moves: [(from: Double, to: Double)] = []
    private var isHalted = false
    /// By somebody else than this app, and it is to play.
    var isStopped: Bool { isHalted && wantsPlayback && active != nil }
    func stopBySystem() {
        guard let s = active ?? next, s.since != nil else { return }
        silence(s); isHalted = true
    }

    private let timing: Timing
    private var active: Slot?, next: Slot?, serial = 0, isStarved = false
    init(_ timing: Timing) { self.timing = timing }

    var onReady: () -> Void = {}, onSeek: () -> Void = {}, onStall: () -> Void = {}, onFinish: (Bool) -> Void = { _ in }
    private(set) var finishedKey: String?, finishedPosition = 0.0, finishedSource: Int?
    let finishedReason = AudioFailure.song
    private(set) var wantsPlayback = false
    var volume = 1.0
    var outputDeviceUID: String?
    var key: String? { active?.key }
    var position: Double { (active ?? next).map(place) ?? 0 }
    var duration: Double? { active?.isLoaded == true ? World.length : nil }
    var source: Int? { (active ?? next)?.serial }
    var isAudible: Bool { active?.since != nil || next?.since != nil }
    var hasNext: Bool { next?.isLoaded == true }

    private func place(_ s: Slot) -> Double { min(World.length, s.at + (s.since.map { timing.now() - $0 } ?? 0)) }
    private func slot(_ song: String, key: String?, at: Double) -> Slot { serial += 1; return Slot(song: song, serial: serial, key: key, at: at) }

    func load(_ song: String, key: String, at: Double, play: Bool) {
        clear()
        let s = slot(song, key: key, at: at)
        active = s; wantsPlayback = play
        load(s) { [weak self, weak s] in
            guard let self, let s, self.active === s else { return }
            self.onReady()
            guard self.active === s else { return }
            self.setPlaying(self.wantsPlayback); self.onSeek()
        }
    }
    /// `then`: its data is here.
    private func load(_ s: Slot, after seconds: Double? = nil, _ then: @escaping @MainActor () -> Void) {
        timing.after(seconds ?? loading) { [weak self, weak s] in
            guard let self, let s, self.active === s || self.next === s else { return }
            if self.isStarved { self.load(s, after: 0.5, then); return }
            s.isLoaded = true; then()
        }
    }
    /// No data comes any more, or it does again.
    func starve(_ on: Bool) {
        guard isStarved != on else { return }
        isStarved = on
        if on { for s in [active, next] { if let s, s.since != nil { s.at = place(s); s.since = nil; s.end?.callOff(); onStall() } } }
        else if wantsPlayback, !isHalted, let s = active ?? next { begin(s) }
    }
    func preload(_ song: String?) {
        if let next { silence(next); self.next = nil; if active == nil { wantsPlayback = false } }
        guard let song, active != nil else { return }
        let s = slot(song, key: nil, at: 0)
        next = s
        load(s) { [weak self, weak s] in
            guard let self, let s else { return }
            if self.wantsPlayback, self.active == nil || self.active === s { self.begin(s) }
        }
    }
    func adopt(_ song: String, key: String, play: Bool) -> Bool {
        guard active == nil, let s = next, s.song == song else { return false }
        next = nil; active = s; s.key = key; wantsPlayback = play
        if s.isOver { timing.after(0) { [weak self, weak s] in if let self, let s, self.active === s { self.finish(s) } } }
        else {
            setPlaying(play)
            timing.after(0) { [weak self, weak s] in if let self, let s, self.active === s { self.onReady() } }
        }
        return true
    }
    func rename(_ key: String) { active?.key = key }
    func setPlaying(_ play: Bool) {
        guard let s = active ?? next, active != nil || !s.isOver else { wantsPlayback = false; return }
        wantsPlayback = play
        if play { begin(s) } else { silence(s) }
    }
    func seek(_ seconds: Double) {
        guard let s = active else { return }
        let sounds = s.since != nil
        if sounds { moves.append((from: place(s), to: seconds)) }
        s.end?.callOff(); s.since = nil; s.at = min(World.length, max(0, seconds))
        if sounds { begin(s) }
        guard s.isLoaded else { return }
        timing.after(0.02) { [weak self, weak s] in
            guard let self, let s, self.active === s else { return }
            if self.wantsPlayback { self.begin(s) } // (a player that is moved is told to play once more)
            self.onSeek()
        }
    }
    func clear() {
        for s in [active, next] { if let s { silence(s) } }
        active = nil; next = nil; wantsPlayback = false; finishedKey = nil; isHalted = false
    }

    private func begin(_ s: Slot) {
        isHalted = false
        guard s.isLoaded, s.since == nil, !s.isOver, !isStarved else { return }
        s.since = timing.now(); starts += 1
        s.end = timing.after(World.length - s.at) { [weak self, weak s] in if let self, let s { self.finish(s) } }
    }
    private func silence(_ s: Slot) {
        guard s.since != nil else { return }
        s.at = place(s); s.since = nil; s.end?.callOff(); stops += 1
    }
    private func finish(_ s: Slot) {
        s.at = World.length; s.since = nil; s.isOver = true
        guard active === s else { return } // (nobody asked for it yet)
        finishedKey = s.key; finishedPosition = World.length; finishedSource = s.serial; active = nil
        if let next, !next.isOver { if wantsPlayback { begin(next) } } else { wantsPlayback = false }
        onFinish(true)
    }
}

/// What PlaybackStreams does with it, without a network.
@MainActor final class WorldStreams: SongStreams {
    private let output: WorldSound, timing: Timing
    init(_ output: WorldSound, _ timing: Timing) { self.output = output; self.timing = timing }
    private(set) var key: String?, song: Song?
    let plan: StreamPlan? = nil
    var onBadge: (String) -> Void = { _ in }
    private var desiredPosition = 0.0, desiredPlaying = false
    private var opening: Later?, staging: Later?, candidate: Song?
    var position: Double { output.key == key && key != nil ? output.position : desiredPosition }
    var wantsPlayback: Bool { key != nil && desiredPlaying }
    var following: Song? { output.hasNext ? candidate : nil }

    func configure(_ preferences: QualityPreferences, metered: Bool, downshift: Int) {}
    func start(_ song: Song, key: String, api: SubsonicAPI, at position: Double, play: Bool, allowAdopt: Bool) {
        opening?.callOff()
        self.song = song; self.key = key; desiredPosition = position; desiredPlaying = play
        if allowAdopt, candidate?.id == song.id, output.adopt(song.id, key: key, play: play) {
            if abs(output.position - position) > 1.5 { seek(position) }
            staging?.callOff(); candidate = nil; return
        }
        dropNext(); output.clear(); open()
    }
    private func open() {
        opening?.callOff()
        opening = timing.after(0.05) { [weak self] in
            guard let self, let song = self.song, let key = self.key else { return }
            self.output.load(song.id, key: key, at: self.desiredPosition, play: self.desiredPlaying)
            if let next = self.candidate { self.candidate = nil; self.preload(next) }
        }
    }
    func expect(_ key: String, api: SubsonicAPI, at position: Double, play: Bool) {
        stop(); self.key = key; desiredPosition = position; desiredPlaying = play
    }
    func stop() {
        opening?.callOff(); dropNext(); output.clear()
        key = nil; song = nil; desiredPosition = 0; desiredPlaying = false
    }
    func halt() {
        let at = position
        opening?.callOff(); dropNext(); output.clear(); desiredPosition = at; desiredPlaying = false
    }
    func reopen(play: Bool) {
        let at = position, next = candidate
        dropNext(); candidate = next; output.clear(); desiredPosition = at; desiredPlaying = play; open()
    }
    func rename(_ key: String) { self.key = key; output.rename(key) }
    func setPlaying(_ play: Bool) {
        desiredPlaying = play
        if output.key != nil || output.hasNext || !play { output.setPlaying(play) }
    }
    func seek(_ position: Double) {
        desiredPosition = max(0, position)
        if output.key != nil { output.seek(position) }
    }
    private func dropNext() { staging?.callOff(); candidate = nil; output.preload(nil) }
    func preload(_ next: Song?) {
        guard candidate?.id != next?.id else { return }
        dropNext(); candidate = next
        guard let next, key != nil, output.key != nil else { return }
        staging = timing.after(0.05) { [weak self] in if let self, self.output.key != nil { self.output.preload(next.id) } }
    }
    func retryAtOrigin(at p: Double) -> Bool { false }
    func retryAsMP3(at p: Double) -> Bool { false }
}
#endif
