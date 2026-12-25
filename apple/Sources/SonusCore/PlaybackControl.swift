import Foundation

/// What the user can do to playback, here and in the system's media controls. With Connect everything but this device's own
/// volume goes to the session, whichever device plays it; without, to this app's own queue.
extension MusicStore {
    // MARK: Commands of the session

    /// The answer decides (rule M3): returns when the server did it. `args` is worked out when it is sent, when it is known what
    /// the server can do.
    private func ask(_ action: String, _ args: @escaping () -> [String: Any]) async throws {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            command(action, with: args) { failure in
                if let failure { continuation.resume(throwing: failure) } else { continuation.resume() }
            }
        }
    }
    /// The same, from a button: what went wrong is said, `done` follows what the server did.
    private func command(_ action: String, with args: @escaping () -> [String: Any] = { [:] }, done: @escaping () -> Void = {}) {
        command(action, with: args) { [self] (failure: ConnectFailure?) in if let failure { notices.say(failure) } else { done() } }
    }

    // MARK: Playing a list

    /// The page's play button (rule P4): what plays already pauses and goes on; anything else starts from its first song, or
    /// a random one when shuffling.
    public func toggle(_ songs: [Song], from context: PlaybackContext) {
        if isCurrent(context) { toggle() } else { play(songs, from: context) }
    }
    /// What plays now, or is paused, comes from there.
    public func isCurrent(_ context: PlaybackContext) -> Bool { current != nil && context.isSame(as: self.context) }

    /// Plays the list as it is on the screen (rule P2). `index`: from that song on, that very copy of it (rule P3); none: from
    /// the first, or a random one when shuffling. `shuffle`: sets the order to shuffle by song, unless it is some kind of
    /// shuffling already (rule P5).
    public func play(_ songs: [Song], from context: PlaybackContext, at index: Int? = nil, shuffle: Bool = false) {
        guard api != nil, !songs.isEmpty else { return }
        wishes += 1
        learn(songs)
        let ids = songs.map(\.id), start = index.flatMap { ids.indices.contains($0) ? ids[$0] : nil }
        let shuffle = shuffle && !playbackOrder.isShuffled
        guard link != nil else {
            localContext = context; failures = 0
            queue.start(ids, at: start, index: index, shuffle: shuffle, group: group(for: queue.mode))
            if shuffle { keepOrder() }
            localLoad(); return
        }
        sentList = ids
        let window = LocalQueue.window(ids, startingAt: start, index: index)
        command("playContext", with: { [self] in
            var args: [String: Any] = ["context": ["kind": context.kind, "id": context.id, "label": context.label], "ids": window.ids]
            args["startId"] = start
            if link?.can("startIndex") == true { args["startIndex"] = window.start }
            if shuffle { args["shuffle"] = true }
            args["order"] = arranged(shuffle ? .shuffleTracks : playbackOrder, window.ids, start: start, index: window.start)
            return args
        })
    }
    /// The same for a list that has to be fetched first. When something else is to play before it is here, it does not.
    public func play(from context: PlaybackContext, at index: Int? = nil, shuffle: Bool = false, empty: String = "这个歌单还是空的",
                     fetch: @escaping @MainActor () async throws -> [Song]) {
        wishes += 1
        let wish = wishes
        Task {
            do {
                let songs = try await fetch()
                guard wish == wishes else { return }
                if songs.isEmpty { notices.say(empty) } else { play(songs, from: context, at: index, shuffle: shuffle) }
            } catch { if wish == wishes { notices.say(error) } }
        }
    }
    /// A song in a list, from the first copy of it on.
    public func play(_ song: Song, in songs: [Song]) {
        let album = song.albumId.flatMap { id in songs.allSatisfy { $0.albumId == id } ? id : nil }
        play(songs, from: album.map { PlaybackContext(kind: "album", id: $0, label: song.album) } ?? .library,
             at: songs.firstIndex { $0.id == song.id })
    }

    /// A radio from a song (rule L7): the song, then up to 50 like it; from a server that knows none, others of its artist
    /// and its genre at random.
    public func startRadio(from song: Song) {
        guard let api else { return }
        play(from: PlaybackContext(kind: "radio", id: song.id, label: "\(song.title) 电台"), at: 0, empty: "没有找到相似的歌曲。") { [self] in
            var others = try await api.similar(to: song.id).filter { $0.id != song.id }
            if others.isEmpty {
                let genre = song.genre ?? ""
                others = songs.filter { $0.id != song.id && ($0.artistKey == song.artistKey || (!genre.isEmpty && $0.genre == genre)) }.shuffled()
            }
            return others.isEmpty ? [] : [song] + others.prefix(50)
        }
    }

    /// What keeps songs together when shuffling by album or by folder.
    private func group(for mode: PlaybackOrder) -> LocalQueue.Group {
        { [byID] id in
            guard let song = byID[id] else { return "" }
            if mode == .shuffleAlbums { return song.albumId ?? song.album }
            let path = (song.path ?? "").replacingOccurrences(of: "\\", with: "/")
            return path.lastIndex(of: "/").map { String(path[..<$0]) } ?? ""
        }
    }
    /// What a server that does not arrange albums and folders itself has to be sent (docs/protocol/connect.md, Albums and
    /// folders); nil: nothing.
    private func arranged(_ mode: PlaybackOrder, _ ids: [String], start: String?, index: Int?) -> [String]? {
        guard mode.grouped, link?.can("arrange") != true, !ids.isEmpty else { return nil }
        var queue = LocalQueue(mode: mode)
        queue.start(ids, at: start, index: index, group: group(for: mode))
        return queue.order
    }
    /// The session's list as it was before it was shuffled, as far as this device knows: a server that needs the list arranged
    /// for it gets the songs of an album in the album's order.
    private var ownOrder: [String] {
        var left = Dictionary(sessionQueue.order.map { ($0, 1) }, uniquingKeysWith: +)
        func take(_ id: String) -> Bool { if let n = left[id], n > 0 { left[id] = n - 1; return true } else { return false } }
        let known = sentList.filter(take)
        return known + sessionQueue.order.filter(take)
    }

    // MARK: The order

    public func setPlaybackOrder(_ order: PlaybackOrder) {
        guard order != playbackOrder else { return }
        guard link != nil else {
            queue.setMode(order, group: group(for: order)); keepOrder(); refreshQueue(); save(); return
        }
        command("mode", with: { [self] in
            var args: [String: Any] = ["mode": order.rawValue]
            args["order"] = arranged(order, ownOrder, start: sessionQueue.contextSong, index: nil)
            return args
        })
    }
    /// Without Connect the order is this app's to keep (rule T11).
    private func keepOrder() { defaults?.set(queue.mode.rawValue, forKey: "SonusPlaybackOrder") }

    public func setStopAfterCurrent(_ on: Bool) {
        if link != nil { command("stopAfterCurrent", with: { ["on": on] }) } else { queue.stopAfterCurrent = on; updatePreload() }
    }

    // MARK: The queue

    public func enqueue(_ song: Song, next: Bool = false) { enqueue([song], next: next) }
    public func enqueue(_ songs: [Song], next: Bool = false) {
        guard !songs.isEmpty else { return }
        learn(songs)
        let ids = songs.map(\.id), text = songs.count > 1 ? "已将 \(songs.count) 首加入播放队列" : "已加入播放队列"
        add(ids, next: next) { [weak self] in self?.notices.say(text, .done) }
    }
    private func add(_ ids: [String], next: Bool, done: @escaping () -> Void = {}) {
        guard link != nil else { queue.add(ids, next: next); refreshQueue(); save(); done(); return }
        command("add", with: { ["ids": ids, "next": next] }, done: done)
    }

    public func move(_ move: QueueMove) {
        if link == nil { moveHere(move) } else { Task { await perform(move) } }
    }
    @discardableResult private func moveHere(_ move: QueueMove) -> Bool {
        guard move.snapshot == queueEntries else { notices.say(Self.queueMoved, .warning); return false }
        guard queue.move(move) else { return false }
        refreshQueue(); save()
        return true
    }
    /// True: it was done.
    @discardableResult private func perform(_ move: QueueMove) async -> Bool {
        guard link != nil else { return moveHere(move) }
        guard move.snapshot == queueEntries else { notices.say(Self.queueMoved, .warning); return false }
        // 播放位置的报告也会推进 rev。只对未变的完整快照、且确实收到更高版本时重发；不能把一次过期拖拽套用到另一份顺序。
        var sent = -1
        for _ in 0..<3 {
            guard move.snapshot == queueEntries, let rev = state?.revision, rev > sent else { break }
            sent = rev
            do { try await ask("move", { move.arguments.merging(["rev": rev]) { _, new in new } }); return true }
            catch let failure as ConnectFailure where failure.code == "stale" { continue }
            catch { notices.say(error); return false }
        }
        notices.say(Self.queueMoved, .warning)
        return false
    }
    /// One place up or down in its own part of the queue. Answers the key the song has there (a song of the list gets a new
    /// one with each place); nil: it was not moved.
    public func shift(_ key: String, by step: Int) async -> String? {
        let snapshot = queueEntries
        guard let entry = snapshot.first(where: { $0.id == key }) else { return nil }
        let part = snapshot.filter { $0.manual == entry.manual }
        guard let i = part.firstIndex(of: entry), part.indices.contains(i + step) else { return nil }
        let before = step < 0 ? i + step : i + step + 1
        guard let move = QueueMove(snapshot: snapshot, keys: [key], before: part.indices.contains(before) ? part[before].id : nil, manual: entry.manual),
              await perform(move) else { return nil }
        for _ in 0..<40 where queueEntries == snapshot { try? await Task.sleep(for: .milliseconds(25)) } // (its new order is on the way)
        let now = queueEntries.filter { $0.manual == entry.manual }
        return now.indices.contains(i + step) && now[i + step].trackID == entry.trackID ? now[i + step].id : nil
    }
    private static let queueMoved = "队列已变化，请重新拖动。"

    public func jump(to entry: PlaybackQueueEntry) {
        wishes += 1
        if link != nil { command("jump", with: { ["entry": entry.id] }); return }
        if queue.jump(entry.id) != nil { failures = 0; localLoad() }
    }
    public func remove(_ entry: PlaybackQueueEntry) {
        if link != nil { command("remove", with: { ["entries": [entry.id]] }); return }
        queue.remove([entry.id]); refreshQueue(); save()
    }
    /// The songs queued by hand, which can be taken back; or the rest of the list (rules Q2 and W6).
    public func clearQueue(manual: Bool) {
        let gone = queueEntries.filter { $0.manual == manual }.map(\.trackID)
        guard !gone.isEmpty else { return }
        let done: () -> Void = { [weak self] in
            guard let self else { return }
            if manual { self.notices.say("已清除 \(gone.count) 首", action: "撤销") { [weak self] in self?.add(gone, next: true) } }
            else { self.notices.say("已清除 \(gone.count) 首") }
        }
        guard link != nil else { queue.clear(manual: manual); refreshQueue(); save(); done(); return }
        command("clear", with: { ["manual": manual] }, done: done)
    }

    // MARK: The transport

    public func toggle() { if playing { pause() } else { resume() } }

    public func pause() {
        // (Another window is this device by now, and nothing plays here: no reason to take that back.)
        guard current != nil, link?.isReplaced != true || streams.key != nil else { return }
        let here: () -> Void = { [self] in playing = false; streams.setPlaying(false); save() }
        if link != nil { press(.pause, byItself: here, done: sayFailure) } else { here() }
    }

    /// Goes on, tries the song that stands here again, or starts something when nothing is there: the songs queued by hand,
    /// else the liked songs, else the whole library (rule P6).
    public func resume() {
        if current == nil && !queueEntries.contains(where: \.manual) { playSomething(); return }
        failures = 0
        if link != nil {
            let press = presses.plays + 1
            self.press(.play, byItself: { [self] in playHere() }, done: { [self] failure in
                sayFailure(failure)
                // The session that answered has a song that stood here tried again (follow). One that played all the while had
                // nothing new to say. (Not when it has stopped, or was paused, since.)
                if failure == nil, trouble != nil, presses.plays == press, state?.activeDevice == deviceID, state?.playing == true { retryHere() }
            })
            return
        }
        if trouble != nil { retryHere(); return }
        if current == nil { if queue.next() != nil { localLoad() }; return }
        if streams.key == nil { localLoad(at: position) } else { playing = true; streams.setPlaying(true); save() }
    }
    /// Without the server. A song that is over, with none after it here, begins once more.
    private func playHere() {
        if ended != nil, streams.following == nil { beginAgain(at: 0, play: true) }
        else if trouble != nil { retryHere() }
        else {
            playing = true; streams.setPlaying(true)
            if !connected { goOnAlone() } // (with the next song, when this one is over)
        }
    }
    private func sayFailure(_ failure: ConnectFailure?) { if let failure { notices.say(failure) } }
    private func playSomething() {
        let liked = likedSongs()
        if !liked.isEmpty { play(liked, from: .liked) } else { play(songs, from: .library) }
    }

    public func next() {
        if link != nil { command("next"); return }
        failures = 0
        if queue.next() != nil { localLoad() } else { localStop() }
    }
    public func previous() {
        if link != nil { command("previous"); return }
        failures = 0
        if position <= 3, queue.previous() != nil { localLoad() } else { seek(0) }
    }
    public func seek(_ seconds: Double) {
        guard seconds.isFinite, current != nil else { return }
        let p = max(0, duration > 0 ? min(duration, seconds) : seconds)
        let here: () -> Void = { [self] in
            if standsStill { stopHere() } // (a seek does not start what the system has stopped)
            if link != nil, ended != nil, streams.following == nil { beginAgain(at: p, play: playing) } else { move(to: p) }
            save()
        }
        if link != nil { press(.place, at: p, byItself: here, done: sayFailure) } else { here() }
    }

    // MARK: Devices

    public func transfer(to id: String) { command("transfer", with: { ["to": id] }) }
    #if os(macOS)
    public func selectOutput(_ uid: String?) { output.outputDeviceUID = uid }
    #endif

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
            command("volume", with: { args })
        }
    }
    /// The device that sounds, louder or softer (rules T7 and C5): `steps` of 5 %.
    public func changeVolume(by steps: Int) {
        let device = outputDevice, level = device.muted ? 0 : device.volume
        setDeviceVolume(device.id, volume: ((level * 20).rounded() + Double(steps)) / 20, muted: false)
    }
    func applyLocalVolume(_ volume: Double, muted: Bool) {
        localVolume = volume; localMuted = muted; output.volume = muted ? 0 : volume
        defaults?.set(volume, forKey: "SonusVolume")
    }
}

public extension PlaybackContext {
    /// The kinds and ids the other clients use.
    static let library = Self(kind: "playlist", id: "library", label: "音乐库")
    static let liked = Self(kind: "playlist", id: "liked", label: "我喜欢的音乐")
}
