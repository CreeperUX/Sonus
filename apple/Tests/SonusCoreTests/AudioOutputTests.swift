import AVFoundation
#if os(macOS)
import CoreAudio
#endif
import Foundation
import Testing
@testable import SonusCore

extension SoundTests {
@Suite(.serialized) @MainActor struct AudioOutputTests {
    enum Failure: Error { case timeout(String) }
    let rate = 48_000.0

    func directory() throws -> URL {
        let d = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: d, withIntermediateDirectories: false); return d
    }
    func write(_ url: URL, frames: Int, sample: (Int) -> Float) throws {
        let flac = url.pathExtension == "flac"
        var settings: [String: Any] = [AVFormatIDKey: flac ? kAudioFormatFLAC : kAudioFormatLinearPCM,
                                       AVSampleRateKey: rate, AVNumberOfChannelsKey: 1]
        if flac { settings[AVEncoderBitDepthHintKey] = 16 } else { settings[AVLinearPCMBitDepthKey] = 16 }
        let file = try AVAudioFile(forWriting: url, settings: settings)
        let buffer = try #require(AVAudioPCMBuffer(pcmFormat: file.processingFormat, frameCapacity: UInt32(frames)))
        buffer.frameLength = UInt32(frames)
        for i in 0..<frames { buffer.floatChannelData![0][i] = sample(i) }
        try file.write(from: buffer)
    }
    func until(_ what: String, _ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now.advanced(by: .seconds(6))
        while !condition() {
            if ContinuousClock.now >= deadline { throw Failure.timeout(what) }
            try await Task.sleep(for: .milliseconds(5))
        }
    }

    /// Per-item render quanta include pre/post-roll silence; the fixture itself has *no* zero samples.
    /// A device loopback would be needed to align the two taps on one device clock.
    final class Capture {
        private var samples: [Float]
        private var used = 0
        private let lock = NSLock()
        init(_ frames: Int) { samples = .init(repeating: .nan, count: frames + 48_000) }
        func receive(_ format: AudioStreamBasicDescription, _ list: UnsafeMutablePointer<AudioBufferList>,
                     _ count: Int, _ range: CMTimeRange) {
            guard count > 0, range.start.seconds.isFinite, format.mFormatFlags & kAudioFormatFlagIsFloat != 0,
                  format.mBitsPerChannel == 32, let b = UnsafeMutableAudioBufferListPointer(list).first,
                  let p = b.mData?.assumingMemoryBound(to: Float.self) else { return }
            let stride = Int(b.mNumberChannels)
            lock.lock(); defer { lock.unlock() }
            for i in 0..<min(count, Int(b.mDataByteSize) / (4 * stride)) where used < samples.count {
                samples[used] = p[i * stride]; used += 1
            }
        }
        var result: ArraySlice<Float> {
            lock.lock(); defer { lock.unlock() }
            let raw = samples.prefix(used)
            guard let start = raw.firstIndex(where: { abs($0) > 0.001 }), let end = raw.lastIndex(where: { abs($0) > 0.001 }) else { return [] }
            return raw[start...end] // do not filter interior samples: silence or duplication inside fails the checks
        }
    }

    @Test func nativeQueueHandsOffWAVToFLACWithDistinctDecodedGainAndSessionKeys() async throws {
        let d = try directory(); defer { try? FileManager.default.removeItem(at: d) }
        let w = d.appendingPathComponent("a.wav"), f = d.appendingPathComponent("b.flac")
        let n = 16_384, m = 23_040 // five complete 4,608-frame FLAC blocks
        try write(w, frames: n) { $0 == n - 1 ? 0.75 : 0.125 }
        try write(f, frames: m) { $0 == 0 ? -0.75 : -0.25 }
        let a = Capture(n), b = Capture(m), player = AVQueuePlayer(), out = AudioOutput(player: player)
        defer { out.clear() }; out.volume = 0
        out.pcmProbe = { url in url == w ? a.receive : b.receive }
        var keys = [String](), positions = [Double](), stallCount = 0
        out.onStall = { stallCount += 1 }
        out.onFinish = { ended in
            #expect(ended); #expect(out.key == nil)
            keys.append(out.finishedKey ?? "?"); positions.append(out.finishedPosition)
        }
        out.load(w, key: "old-session", position: 0, play: false, gain: 2)
        out.preload(f, id: "song", gain: 0.5)
        try await until("both items in AVQueuePlayer") { player.items().count == 2 && player.currentItem?.status == .readyToPlay }
        let old = player.items()[0], queued = player.items()[1]
        NotificationCenter.default.post(name: AVPlayerItem.playbackStalledNotification, object: queued)
        NotificationCenter.default.post(name: AVPlayerItem.playbackStalledNotification, object: old)
        try await until("current stall only") { stallCount == 1 }
        out.setPlaying(true)
        try await until("native advancement with no adoption") { keys == ["old-session"] && player.currentItem === queued && out.position > 0.03 }
        // A stale old-key seek must not rewind the unclaimed second song.
        out.seek(0); #expect(out.position > 0.02)
        #expect(!out.adoptPreloaded(id: "other-song", key: "stale", play: true))
        let before = out.position
        #expect(out.adoptPreloaded(id: "song", key: "new-session", play: true)); #expect(player.currentItem === queued)
        #expect(out.position >= before - 0.005)
        NotificationCenter.default.post(name: AVPlayerItem.failedToPlayToEndTimeNotification, object: old)
        try await until("both natural ends") { keys.count == 2 }
        #expect(keys == ["old-session", "new-session"]); #expect(stallCount == 1); #expect(out.volume == 0)
        #expect(abs(positions[0] - Double(n) / rate) < 0.001); #expect(abs(positions[1] - Double(m) / rate) < 0.001)
        let left = a.result, right = b.result
        #expect(left.count == n); #expect(right.count == m)
        #expect(left.dropLast().allSatisfy { abs($0 - 0.25) < 0.0002 }) // 0.125 amplified >1 independently of mute
        let last = try #require(left.last), first = try #require(right.first)
        #expect(last > 0.98 && last < 1) // soft-limited marker, not hard-clipped
        #expect(abs(first + 0.375) < 0.0002); #expect(right.dropFirst().allSatisfy { abs($0 + 0.125) < 0.0002 })
    }

    @Test func changingGainAffectsUpcomingPCMWithoutChangingVolumeOrTheStagedGain() async throws {
        let d = try directory(); defer { try? FileManager.default.removeItem(at: d) }
        let w = d.appendingPathComponent("long.wav"), f = d.appendingPathComponent("short.wav")
        let frames = 144_000; try write(w, frames: frames) { _ in 0.125 }; try write(f, frames: 9_216) { _ in -0.5 }
        let a = Capture(frames), b = Capture(9_216), player = AVQueuePlayer(), out = AudioOutput(player: player)
        defer { out.clear() }; out.volume = 0
        out.pcmProbe = { url in url == w ? a.receive : b.receive }
        var keys = [String?]()
        out.onFinish = { _ in
            keys.append(out.finishedKey)
            if keys.count == 1 { #expect(out.adoptPreloaded(id: "B", key: "B", play: true)) }
        }
        out.load(w, key: "A", position: 0, play: true); out.preload(f, id: "B", gain: 0.5)
        try await until("steady playback before changing gain") { player.currentTime().seconds > 0.25 && player.items().count == 2 }
        out.setGain(2); #expect(out.volume == 0)
        try await until("both items ended") { keys.count == 2 }
        #expect(keys == ["A", "B"])
        let left = a.result, right = b.result
        #expect(left.count == frames); #expect(left.first == 0.125); #expect(left.last == 0.25)
        #expect(right.count == 9_216); #expect(right.allSatisfy { abs($0 + 0.25) < 0.0002 })
    }

    @Test func repeatLateAdoptionRevocationAndFailureAreScopedByOccurrence() async throws {
        let d = try directory(); defer { try? FileManager.default.removeItem(at: d) }
        let w = d.appendingPathComponent("same.wav"), bad = d.appendingPathComponent("absent.flac")
        try write(w, frames: 16_384) { _ in 0 }
        let player = AVQueuePlayer(), out = AudioOutput(player: player); defer { out.clear() }; out.volume = 0
        var events = [String]()
        out.onFinish = { events.append("\(out.finishedKey ?? "nil"):\($0)") }
        out.load(w, key: "A", position: 0, play: false)
        out.preload(bad, id: "broken")
        try await until("foreground ready") { player.currentItem?.status == .readyToPlay }
        #expect(events.isEmpty)
        out.preload(w, id: "same"); try await until("repeat staged") { player.items().count == 2 }
        let revoked = player.items()[1]; out.preload(nil, id: nil); #expect(player.items().count == 1)
        NotificationCenter.default.post(name: AVPlayerItem.failedToPlayToEndTimeNotification, object: revoked)
        out.preload(w, id: "same"); try await until("new occurrence staged") { player.items().count == 2 }
        #expect(player.items()[1] !== revoked); out.setPlaying(true)
        try await until("unclaimed repeat already ended") { player.items().isEmpty && events == ["A:true"] }
        #expect(out.adoptPreloaded(id: "same", key: "B", play: true))
        try await until("deferred repeat reports using its new key") { events == ["A:true", "B:true"] }
        out.load(bad, key: "failed", position: 0, play: true)
        try await until("single foreground failure") { events.count == 3 }
        #expect(events.last == "failed:false")
        out.load(bad, key: "cancelled", position: 0, play: true); out.clear()
        try await Task.sleep(for: .milliseconds(100)); #expect(events.count == 3); #expect(!out.isAudible)
    }

    #if os(macOS)
    @Test func rebindingPlayerRouteCannotRestartAnOutputAfterOwnershipLoss() async throws {
        // Bind only this muted player to the current default device, never change the system route.
        var prop = AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyDefaultOutputDevice,
                                              mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
        var device = AudioDeviceID(0), size = UInt32(MemoryLayout<AudioDeviceID>.size)
        try #require(AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &prop, 0, nil, &size, &device) == noErr)
        prop.mSelector = kAudioDevicePropertyDeviceUID
        var string: Unmanaged<CFString>?; size = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
        try #require(AudioObjectGetPropertyData(device, &prop, 0, nil, &size, &string) == noErr)
        let uid = try #require(string).takeRetainedValue() as String
        let d = try directory(); defer { try? FileManager.default.removeItem(at: d) }
        let w = d.appendingPathComponent("route.wav"); try write(w, frames: 48_000) { _ in 0 }
        let player = AVQueuePlayer(), out = AudioOutput(player: player); defer { out.clear() }; out.volume = 0
        var ends = 0; out.onFinish = { _ in ends += 1 }
        out.load(w, key: "mine", position: 0, play: true); out.preload(w, id: "queued")
        try await until("native queue is playing") { out.isAudible && player.items().count == 2 }
        let old = try #require(player.currentItem); out.seek(0.7); out.outputDeviceUID = uid
        #expect(player.audioOutputDeviceUniqueID == uid); #expect(player.currentItem === old)
        out.clear(); out.outputDeviceUID = nil
        NotificationCenter.default.post(name: AVPlayerItem.didPlayToEndTimeNotification, object: old)
        try await Task.sleep(for: .milliseconds(150))
        #expect(player.items().isEmpty); #expect(ends == 0); #expect(out.key == nil); #expect(!out.isAudible)
    }
    #endif

    @Test func offsetSeekAndStopCannotAffectReplacementOrRevokedOutput() async throws {
        let d = try directory(); defer { try? FileManager.default.removeItem(at: d) }
        let w = d.appendingPathComponent("truncated.wav"); try write(w, frames: 48_000) { _ in 0.125 }
        let player = AVQueuePlayer(), out = AudioOutput(player: player); defer { out.clear() }; out.volume = 0
        var etags = [String?](), seekEvents = [String?](), ends = [String?]()
        out.assetFactory = { url, tag in etags.append(tag); return AVURLAsset(url: url) }
        out.onSeek = { seekEvents.append(out.key) }; out.onFinish = { _ in ends.append(out.finishedKey) }
        out.load(w, key: "offset", position: 21, play: false, timeOffset: 21, strongETag: "\"rep\"")
        out.preload(w, id: "next", strongETag: "\"next\"")
        try await until("origin ready") { seekEvents == ["offset"] && player.items().count == 2 }
        #expect(etags == ["\"rep\"", "\"next\""]); #expect(player.currentTime() == .zero); #expect(out.position == 21)
        // Delivered by AVFoundation, still waiting for the main actor when a newer seek wins.
        NotificationCenter.default.post(name: AVPlayerItem.didPlayToEndTimeNotification, object: player.currentItem)
        out.seek(21.33); out.seek(21.75)
        try await until("physical seek subtracts origin") { seekEvents.count == 2 && abs(player.currentTime().seconds - 0.75) < 0.002 }
        let stale = try #require(player.currentItem); out.seek(21.05)
        out.load(w, key: "replacement", position: 0, play: false)
        NotificationCenter.default.post(name: AVPlayerItem.didPlayToEndTimeNotification, object: stale)
        try await until("replacement ready") { seekEvents.last == "replacement" }
        #expect(ends.isEmpty); #expect(seekEvents == ["offset", "offset", "replacement"])
        out.preload(w, id: "next"); out.setPlaying(true)
        try await until("unclaimed audio started") { ends == ["replacement"] && player.currentItem != nil }
        out.preload(nil, id: nil); #expect(player.items().isEmpty); #expect(!out.wantsPlayback)
        out.clear(); #expect(!out.adoptPreloaded(id: "next", key: "lost", play: true)); #expect(out.key == nil)
    }
}
}
