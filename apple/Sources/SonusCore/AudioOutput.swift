import AVFoundation
import Foundation

/// Why a song stopped before its end, as far as it changes what to do about it (rule T9).
enum AudioFailure: Equatable {
    case song, network, output

    /// The system's players hide the reason under one or two more general ones.
    static func reason(of error: Error?) -> Self {
        var next = error as NSError?
        for _ in 0..<5 {
            guard let error = next else { break }
            if error.domain == NSURLErrorDomain, unreachable.contains(error.code) { return .network }
            // deviceWasDisconnected, deviceNotConnected, deviceInUseByAnotherApplication, mediaServicesWereReset
            if error.domain == AVFoundationErrorDomain, [-11808, -11814, -11815, -11819].contains(error.code) { return .output }
            next = error.userInfo[NSUnderlyingErrorKey] as? NSError
        }
        return .song
    }
    private static let unreachable: Set<Int> = [NSURLErrorTimedOut, NSURLErrorCannotFindHost, NSURLErrorCannotConnectToHost,
        NSURLErrorNetworkConnectionLost, NSURLErrorDNSLookupFailed, NSURLErrorNotConnectedToInternet, NSURLErrorSecureConnectionFailed,
        NSURLErrorInternationalRoamingOff, NSURLErrorDataNotAllowed]
}

/// Audio is local. A queue occurrence (Slot), song ID and Connect session key are deliberately distinct.
@MainActor final class AudioOutput {
    @MainActor private final class Slot {
        let serial: Int, url: URL, id: String, etag: String?, offset: Double, item: AVPlayerItem, gain: AudioGainControl
        var key: String?, target: Double?, seekID = 0
        var prepared = false, inserted = false, readyNotified = false
        /// It has sounded since it was last to play.
        var hasSounded = false
        var terminal: Bool?, reason = AudioFailure.song
        var setup: Task<Void, Never>?, observation: NSKeyValueObservation?, stallObserver: NSObjectProtocol?
        var endObservers = [NSObjectProtocol](), seekEpoch = 0
        init(serial: Int, url: URL, id: String, key: String?, etag: String?, offset: Double, item: AVPlayerItem, gain: Double) {
            self.serial = serial; self.url = url; self.id = id; self.key = key; self.etag = etag; self.offset = offset
            self.item = item; self.gain = AudioGainControl(gain)
        }
        func cancel() {
            setup?.cancel(); setup = nil; observation = nil
            endObservers.forEach(NotificationCenter.default.removeObserver); endObservers.removeAll()
            if let stallObserver { NotificationCenter.default.removeObserver(stallObserver); self.stallObserver = nil }
            seekID += 1; item.cancelPendingSeeks(); item.asset.cancelLoading()
        }
        deinit {
            endObservers.forEach(NotificationCenter.default.removeObserver)
            if let stallObserver { NotificationCenter.default.removeObserver(stallObserver) }
        }
        var position: Double {
            if let target { return target }
            let t = item.currentTime().seconds
            return offset + (t.isFinite ? max(0, t) : 0)
        }
    }

    private var player: AVQueuePlayer
    private var currentObservation: NSKeyValueObservation?, statusObservation: NSKeyValueObservation?
    init(player: AVQueuePlayer? = nil) { self.player = player ?? AVQueuePlayer(); watchCurrentItem() }
    private var active: Slot?, next: Slot?
    private var serial = 0
    private func watchCurrentItem() {
        // Item readiness and native queue advancement are independent notifications. Either may arrive first.
        currentObservation = player.observe(\.currentItem, options: [.new]) { [weak self] _, _ in
            Task { @MainActor in
                guard let self else { return }
                self.noteSound()
                if let a = self.active { self.checkReady(a) }
            }
        }
        statusObservation = player.observe(\.timeControlStatus, options: [.new]) { [weak self] _, _ in
            Task { @MainActor in self?.noteSound() }
        }
    }
    /// What is at the player sounds now, though perhaps not for long (isStopped).
    private func noteSound() {
        guard wantsPlayback, isAudible, let s = [active, next].compactMap({ $0 }).first(where: { $0.item === player.currentItem }) else { return }
        s.hasSounded = true
    }
    var assetFactory: (URL, String?) -> AVURLAsset = { url, _ in
        AVURLAsset(url: url, options: [AVURLAssetReferenceRestrictionsKey: AVAssetReferenceRestrictions.forbidAll.rawValue])
    }
    // Optional instrumentation only; normal playback has no sample-copy/collection overhead.
    var pcmProbe: ((URL) -> AudioPCMProbe?)?
    var onReady: () -> Void = {}, onSeek: () -> Void = {}, onStall: () -> Void = {}
    var onFinish: (Bool) -> Void = { _ in }
    private(set) var finishedKey: String?, finishedPosition: Double = 0
    private(set) var finishedSource: Int?
    /// Why it ended before its end.
    private(set) var finishedReason = AudioFailure.song
    private(set) var wantsPlayback = false
    var key: String? { active?.key }
    var position: Double { active?.position ?? next?.position ?? 0 }
    /// A next song that can go on by itself is there, or sounds already.
    var hasNext: Bool { next.map { $0.prepared && $0.terminal != false } ?? false }
    var isAudible: Bool { player.timeControlStatus == .playing }
    /// Somebody else has stopped the player, the system when its output goes, say: this song was to play and sounded, nobody here has
    /// paused it since, and it stands still. One that waits for data does not stand still for the system, one that is over is not at
    /// the player any more, and one that loads or is being moved has not been started yet.
    var isStopped: Bool {
        guard wantsPlayback, let a = active, a.hasSounded, a.target == nil, a.terminal == nil, a.item === player.currentItem,
              a.item.status == .readyToPlay else { return false }
        return player.timeControlStatus == .paused
    }
    /// What is, or was last, at the player, told apart from any other load of the same song (HeardPlays).
    var source: Int? { (active ?? next)?.serial }
    /// The length of what plays, by the file; nil: not known.
    var duration: Double? { active.flatMap { let d = $0.item.duration.seconds; return d.isFinite && d > 0 ? $0.offset + d : nil } }
    #if os(macOS)
    var outputDeviceUID: String? {
        get { player.audioOutputDeviceUniqueID }
        set { if player.audioOutputDeviceUniqueID != newValue { player.audioOutputDeviceUniqueID = newValue } }
    }
    #endif
    var volume: Double {
        get { Double(player.volume) }
        set { player.volume = Float(newValue.isFinite ? min(max(0, newValue), 1) : 0) }
    }

    /// Position and seek use absolute song seconds; `timeOffset` is the actual origin of the response body.
    func load(_ url: URL, key: String, position: Double, play: Bool, gain: Double = 1,
              timeOffset: Double = 0, strongETag: String? = nil) {
        clear()
        if player.status == .failed {
            let replacement = AVQueuePlayer(); replacement.volume = player.volume
            #if os(macOS)
            replacement.audioOutputDeviceUniqueID = player.audioOutputDeviceUniqueID
            #endif
            player = replacement; watchCurrentItem()
        }
        player.actionAtItemEnd = .advance
        let offset = timeOffset.isFinite ? max(0, timeOffset) : 0
        let slot = makeSlot(url, id: key, key: key, etag: strongETag, offset: offset, gain: gain)
        active = slot; wantsPlayback = play
        slot.target = max(offset, position.isFinite ? position : offset)
        prepare(slot)
    }

    /// A nil candidate revokes it, including already-advanced but still unclaimed audio.
    func preload(_ url: URL?, id: String?, gain: Double = 1, strongETag: String? = nil) {
        guard let url, let id else { discardNext(); return }
        if let n = next, n.id == id, n.url == url, n.etag == strongETag {
            n.gain.set(gain); return
        }
        discardNext()
        guard active != nil else { return }
        let n = makeSlot(url, id: id, key: nil, etag: strongETag, offset: 0, gain: gain)
        next = n; prepare(n)
    }

    /// Only after natural completion. Never seeks, including for two consecutive copies of the same song.
    @discardableResult func adoptPreloaded(id: String, key: String, play: Bool) -> Bool {
        guard active == nil, let n = next, n.id == id, n.terminal != false else { return false }
        next = nil; active = n; n.key = key; wantsPlayback = play
        if let ended = n.terminal {
            // Even a very short track can end while awaiting the server's new key. Deliver *after* adoption.
            Task { @MainActor [weak self, weak n] in
                guard let self, let n, self.active === n else { return }; self.finish(n, ended)
            }
        } else {
            enqueuePrepared(); setPlaying(play)
            // Do not call into Store synchronously while it is still installing the new session.
            Task { @MainActor [weak self, weak n] in if let n { self?.checkReady(n) } }
        }
        return true
    }

    /// The session has an entry of its own for what plays already.
    func rename(_ key: String) { active?.key = key }

    func setGain(_ gain: Double) { active?.gain.set(gain) }
    func setPlaying(_ play: Bool) {
        if !play { active?.hasSounded = false; next?.hasSounded = false }
        guard let a = active else {
            // The last song is over, and the next one sounds already, or would: paused and gone on with like any other.
            wantsPlayback = play && next.map { $0.terminal == nil } ?? false
            if !wantsPlayback { player.pause() } else if next?.inserted == true { player.play() }
            return
        }
        wantsPlayback = play
        if !play { player.pause() }
        else if a.target == nil, a.item === player.currentItem, a.item.status == .readyToPlay { player.play(); noteSound() }
    }
    func seek(_ seconds: Double) {
        // (One that was at the player and is not any more is over, and will say so. One that is not there yet is moved when it is.)
        guard seconds.isFinite, let a = active, a.terminal == nil,
              !a.inserted || !a.readyNotified || a.item === player.currentItem else { return }
        a.target = max(a.offset, seconds); a.seekID += 1; observeEnd(a)
        if a.item.status == .readyToPlay { applyTarget(a) }
    }

    func clear() {
        let old = [active, next]; active = nil; next = nil; wantsPlayback = false
        player.pause(); player.removeAllItems(); old.forEach { $0?.cancel() }
        finishedKey = nil; finishedPosition = 0; finishedReason = .song
    }

    private func discardNext() {
        guard let n = next else { return }; next = nil
        if active == nil { player.pause(); wantsPlayback = false }
        if player.items().contains(n.item) { player.remove(n.item) }
        n.cancel()
    }

    private func makeSlot(_ url: URL, id: String, key: String?, etag: String?, offset: Double, gain: Double) -> Slot {
        let item = AVPlayerItem(asset: assetFactory(url, etag))
        serial += 1
        let s = Slot(serial: serial, url: url, id: id, key: key, etag: etag, offset: offset, item: item, gain: gain)
        s.observation = item.observe(\.status, options: [.new]) { [weak self, weak s] _, _ in
            Task { @MainActor in
                guard let self, let s else { return }
                if s.item.status == .failed { self.terminal(s, false, s.item.error) } else { self.checkReady(s) }
            }
        }
        observeEnd(s)
        s.stallObserver = NotificationCenter.default.addObserver(forName: AVPlayerItem.playbackStalledNotification, object: item, queue: nil) { [weak self, weak s] _ in
            Task { @MainActor in
                guard let self, let s, self.active === s, self.player.currentItem === s.item, s.terminal == nil else { return }
                self.onStall()
            }
        }
        return s
    }

    private func observeEnd(_ s: Slot) {
        // A terminal notification can already be in flight on the main actor when a new seek wins.
        s.seekEpoch += 1; let epoch = s.seekEpoch
        s.endObservers.forEach(NotificationCenter.default.removeObserver)
        s.endObservers = [(AVPlayerItem.didPlayToEndTimeNotification, true), (AVPlayerItem.failedToPlayToEndTimeNotification, false)].map { name, ended in
            NotificationCenter.default.addObserver(forName: name, object: s.item, queue: nil) { [weak self, weak s] note in
                let error = note.userInfo?[AVPlayerItemFailedToPlayToEndTimeErrorKey] as? Error
                Task { @MainActor in
                    guard let s, s.seekEpoch == epoch else { return }; self?.terminal(s, ended, error)
                }
            }
        }
    }

    private func prepare(_ s: Slot) {
        // Install the mix before insertion, not in readyToPlay (which can miss the first render quantum).
        s.setup = Task { @MainActor [weak self, weak s] in
            guard let s else { return }
            do {
                guard let track = try await s.item.asset.loadTracks(withMediaType: .audio).first else {
                    throw NSError(domain: AVFoundationErrorDomain, code: AVError.noSourceTrack.rawValue)
                }
                guard !Task.isCancelled, let self, self.active === s || self.next === s else { return }
                s.item.audioMix = try AudioGainTap.mix(track: track, control: s.gain, probe: self.pcmProbe?(s.url))
                s.prepared = true; self.enqueuePrepared()
            } catch { if !Task.isCancelled { self?.terminal(s, false, error) } }
        }
    }

    private func enqueuePrepared() {
        for case let s? in [active, next] {
            guard s.prepared, s.terminal == nil else { return }
            if s.inserted { continue }
            let after = player.items().last
            guard player.canInsert(s.item, after: after) else { terminal(s, false); return }
            s.inserted = true; player.insert(s.item, after: after)
            if active == nil && wantsPlayback { player.play() } // late, unclaimed successor
        }
    }

    private func checkReady(_ s: Slot) {
        guard active === s, s.item === player.currentItem, s.item.status == .readyToPlay,
              s.terminal == nil, !s.readyNotified else { return }
        s.readyNotified = true; onReady()
        guard active === s else { return }
        if s.target != nil { applyTarget(s) } else { setPlaying(wantsPlayback) }
    }

    private func applyTarget(_ s: Slot) {
        guard let target = s.target, s.item === player.currentItem, s.item.status == .readyToPlay else { return }
        let physical = target - s.offset
        // A live transcode starting at its origin must not receive a pointless, possibly unsupported, seek(0).
        if physical == 0, s.item.currentTime() == .zero, s.seekID == 0 {
            s.target = nil; setPlaying(wantsPlayback); onSeek(); return
        }
        s.seekID += 1; let id = s.seekID
        s.item.seek(to: CMTime(seconds: physical, preferredTimescale: 60_000), toleranceBefore: .zero, toleranceAfter: .zero) { [weak self, weak s] finished in
            Task { @MainActor in
                guard let self, let s, self.active === s, self.player.currentItem === s.item, s.seekID == id else { return }
                s.target = nil; self.setPlaying(self.wantsPlayback); if finished { self.onSeek() }
            }
        }
    }

    private func terminal(_ s: Slot, _ ended: Bool, _ error: Error? = nil) {
        guard (s === active || s === next), s.terminal == nil else { return }
        s.terminal = ended
        if !ended { s.reason = .reason(of: error) }
        if s === active { finish(s, ended) }
        else {
            if active == nil { wantsPlayback = false }
            if !ended, player.items().contains(s.item) { player.remove(s.item) }
        }
    }

    private func finish(_ s: Slot, _ ended: Bool) {
        guard active === s else { return }
        let duration = s.item.duration.seconds
        finishedPosition = ended && duration.isFinite ? s.offset + duration : s.position
        finishedKey = s.key; finishedSource = s.serial; finishedReason = s.reason; active = nil
        // Don't cancel the outgoing asset during AVFoundation's native handoff. Its observers are weak.
        if !ended { player.pause(); discardNext(); player.removeAllItems() }
        if next == nil || next?.terminal != nil { wantsPlayback = false }
        enqueuePrepared()
        onFinish(ended) // no old-state writes after a potentially reentrant adopt/load/clear
    }
}
