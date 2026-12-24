import AVFoundation
#if os(macOS)
import CoreAudio
#endif
import Foundation
import Testing
@testable import SonusCore

extension SoundTests {
@Suite(.serialized) @MainActor struct AudioOutputTests {
    enum Failure: Error { case timeout(String), sound(String) }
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

    /// What a file sounds like whose value says which 1,024 frames are heard.
    struct Ramp {
        static let step: Float = 0.0005
        let frames: Int, base: Float
        /// One frame that is another value: a marker at an edge.
        var marker: (frame: Int, value: Float)?
        func value(_ frame: Int) -> Float { frame == marker?.frame ? marker!.value : base + (base < 0 ? -1 : 1) * Float(frame / 1_024) * Self.step }
        func sounds(_ sample: Float, at frame: Int, gain: Float) -> Bool {
            let x = value(frame) * gain
            // Amplified beyond the knee it is limited, not clipped.
            return abs(x) > 0.9 ? abs(sample) > 0.98 && abs(sample) < 1 && (sample < 0) == (x < 0) : abs(sample - x) < 0.0001
        }
    }

    /// The blocks one item was asked for, and when. They include silence before and after the file, which has *no* zero samples.
    /// A device loopback would be needed to align the taps of two items on one device clock.
    final class Capture {
        struct Block {
            let time, length: Double; let samples: [Float]
            /// Our tap was asked for it and it came to nothing, or it cannot be read: why.
            var refused: String?
            /// The system gave it no place in the file.
            var timeless = false
        }
        private var kept: [Block] = []
        private let lock = NSLock()
        init(_ blocks: [Block] = []) { kept = blocks; kept.reserveCapacity(4_096) }
        func receive(_ format: AudioStreamBasicDescription, _ list: UnsafeMutablePointer<AudioBufferList>,
                     _ count: Int, _ range: CMTimeRange) {
            let now = ProcessInfo.processInfo.systemUptime
            func keep(_ block: Block) { lock.lock(); kept.append(block); lock.unlock() }
            func refuse(_ why: String) { keep(Block(time: now, length: 0, samples: [], refused: why)) }
            guard count > 0 else { refuse("no frames"); return }
            guard format.mFormatFlags & kAudioFormatFlagIsFloat != 0, format.mBitsPerChannel == 32,
                  let b = UnsafeMutableAudioBufferListPointer(list).first, let p = b.mData?.assumingMemoryBound(to: Float.self) else { refuse("no floats"); return }
            let stride = Int(b.mNumberChannels), there = min(count, Int(b.mDataByteSize) / (4 * stride))
            keep(Block(time: now, length: Double(there) / format.mSampleRate, samples: (0..<there).map { p[$0 * stride] },
                       timeless: !range.start.seconds.isFinite))
        }
        var blocks: [Block] { lock.lock(); defer { lock.unlock() }; return kept }

        /// Every frame of the file was heard once, in order and at one of the gains; answers those, in order.
        ///
        /// One thing is accepted: on a crowded machine the system misses a render cycle now and then. That block is never asked
        /// for, and what follows comes when it would have come anyway. So one whole block may be missing between two others of
        /// the same gain when the clock says that a cycle was left out there. A second one, a loss at an edge of the file, at a
        /// change of the gain or without that gap in the clock is a fault, and so is a block that comes twice, or one that our
        /// tap was asked for and that came to nothing. Before the item begins the system asks for a block or two that have no
        /// time: they must be silent, and there is none of them within the file.
        func gains(of ramp: Ramp, among gains: [Float]) throws -> [Float] {
            if let why = blocks.lazy.compactMap(\.refused).first { throw Failure.sound("a block was refused, \(why): \(story(of: ramp, gains))") }
            var used: [Float] = [], next = 0, last: (block: Block, gain: Float)?, missed = false
            func silent(_ samples: ArraySlice<Float>) -> Bool { samples.allSatisfy { abs($0) < 0.001 } }
            for block in blocks {
                var samples = block.samples[...]
                if next == 0 { samples = samples.drop { abs($0) < 0.001 } }
                if next == 0 || next == ramp.frames, silent(samples) { continue }
                if block.timeless { throw Failure.sound("no time at frame \(next): \(story(of: ramp, gains))") }
                func gain(at start: Int) -> Float? {
                    let inside = samples.prefix(max(0, ramp.frames - start))
                    guard !inside.isEmpty, silent(samples.dropFirst(inside.count)) else { return nil }
                    return gains.first { gain in zip(start..., inside).allSatisfy { ramp.sounds($1, at: $0, gain: gain) } }
                }
                var start = next, found = gain(at: next)
                if found == nil, !missed, let last, ((block.time - last.block.time) / last.block.length).rounded() == 2 {
                    start = next + last.block.samples.count
                    found = gain(at: start).flatMap { $0 == last.gain ? $0 : nil }
                    missed = found != nil
                    if missed { print("The system missed a render cycle at frame \(next): \(story(of: ramp, gains))") }
                }
                guard let found else { throw Failure.sound("not what comes at frame \(next): \(story(of: ramp, gains))") }
                if used.last != found { used.append(found) }
                next = min(ramp.frames, start + samples.count); last = (block, found)
            }
            guard next == ramp.frames else { throw Failure.sound("ends at frame \(next) of \(ramp.frames): \(story(of: ramp, gains))") }
            return used
        }
        /// Which 1,024 frames each block began with, at which gain and when (ms).
        private func story(of ramp: Ramp, _ gains: [Float]) -> String {
            let blocks = blocks, began = blocks.first?.time ?? 0
            return blocks.map { block in
                let ms = Int((block.time - began) * 1_000)
                if let why = block.refused { return "(\(why))@\(ms)" }
                let mark = block.timeless ? "(no time)" : ""
                guard let sample = block.samples.first(where: { abs($0) > 0.001 }) else { return "\(mark)–@\(ms)" }
                let place = gains.lazy.compactMap { gain -> String? in
                    let number = Int(((abs(sample / gain) - abs(ramp.base)) / Ramp.step).rounded())
                    return (0...ramp.frames / 1_024).contains(number) ? "\(number)×\(gain)" : nil
                }.first
                return "\(mark)\(place ?? "\(sample)")+\(block.samples.count)@\(ms)"
            }.joined(separator: " ")
        }
    }

    /// What the check of the sound lets pass and what not.
    @Test func onlyACycleTheSystemLeftOutMayBeMissing() throws {
        let ramp = Ramp(frames: 40_000, base: 0.125), size = 4_096, length = Double(size) / rate
        // 300 frames of silence first, ten blocks, the last one silent at its end; the gain changes with the sixth.
        func blocks(_ numbers: [Int], late: [Int: Double] = [:], gain: (Int) -> Float = { $0 < 5 ? 1 : 2 }) -> Capture {
            var time = 100.0
            return Capture(numbers.map { n in
                time += length * (1 + (late[n] ?? 0))
                return .init(time: time, length: length, samples: (0..<size).map { i in
                    let frame = n * size + i - 300
                    return (0..<ramp.frames).contains(frame) ? ramp.value(frame) * gain(n) : 0
                })
            })
        }
        #expect(try blocks(Array(0..<10)).gains(of: ramp, among: [1, 2]) == [1, 2])
        #expect(try blocks([0, 1, 3, 4, 5, 6, 7, 8, 9], late: [3: 0.8]).gains(of: ramp, among: [1, 2]) == [1, 2])
        for (wrong, late) in [([0, 1, 3, 4, 5, 6, 7, 8, 9], [:]), // no gap in the clock
                              ([0, 1, 4, 5, 6, 7, 8, 9], [4: 1]), // more is missing than the clock says
                              ([0, 1, 4, 5, 6, 7, 8, 9], [4: 2]), ([0, 2, 4, 5, 6, 7, 8, 9], [2: 1, 4: 1]), // two cycles
                              ([0, 1, 2, 3, 4, 6, 7, 8, 9], [6: 1]), // where the gain changes
                              ([1, 2, 3, 4, 5, 6, 7, 8, 9], [1: 1]), ([0, 1, 2, 3, 4, 5, 6, 7, 8], [:]), // at an edge
                              ([0, 1, 2, 2, 3, 4, 5, 6, 7, 8, 9], [:]), ([0, 2, 1, 3, 4, 5, 6, 7, 8, 9], [2: 1])] as [([Int], [Int: Double])] {
            #expect(throws: Failure.self) { try blocks(wrong, late: late).gains(of: ramp, among: [1, 2]) }
        }
        #expect(throws: Failure.self) { try blocks(Array(0..<10), gain: { _ in 1.1 }).gains(of: ramp, among: [1, 2]) }
        // Our own tap was asked and gave nothing: the clock alone would excuse it.
        var refused = blocks([0, 1, 3, 4, 5, 6, 7, 8, 9], late: [3: 1]).blocks
        refused.insert(.init(time: refused[1].time + length, length: 0, samples: [], refused: "no frames"), at: 2)
        #expect(throws: Failure.self) { try Capture(refused).gains(of: ramp, among: [1, 2]) }
        // Blocks without a time: silence around the file is nothing, silence within it and sound are faults.
        let whole = blocks(Array(0..<10)).blocks
        func silence(at time: Double) -> Capture.Block { .init(time: time, length: length, samples: Array(repeating: 0, count: size), timeless: true) }
        #expect(try Capture([silence(at: 99.9)] + whole + [silence(at: 102)]).gains(of: ramp, among: [1, 2]) == [1, 2])
        var within = blocks([0, 1, 3, 4, 5, 6, 7, 8, 9], late: [3: 1]).blocks
        within.insert(silence(at: within[1].time + length), at: 2)
        #expect(throws: Failure.self) { try Capture(within).gains(of: ramp, among: [1, 2]) }
        for i in [0, 4, 9] {
            var sounding = whole; sounding[i].timeless = true
            #expect(throws: Failure.self) { try Capture(sounding).gains(of: ramp, among: [1, 2]) }
        }
    }

    @Test func nativeQueueHandsOffWAVToFLACWithDistinctDecodedGainAndSessionKeys() async throws {
        let d = try directory(); defer { try? FileManager.default.removeItem(at: d) }
        let w = d.appendingPathComponent("a.wav"), f = d.appendingPathComponent("b.flac")
        let n = 16_384, m = 23_040 // five complete 4,608-frame FLAC blocks
        let first = Ramp(frames: n, base: 0.125, marker: (n - 1, 0.75)), second = Ramp(frames: m, base: -0.25, marker: (0, -0.75))
        try write(w, frames: n, sample: first.value); try write(f, frames: m, sample: second.value)
        let a = Capture(), b = Capture(), player = AVQueuePlayer(), out = AudioOutput(player: player)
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
        // Amplified >1 independently of mute; the marker at the end of the first is limited, not clipped.
        #expect(try a.gains(of: first, among: [2]) == [2]); #expect(try b.gains(of: second, among: [0.5]) == [0.5])
    }

    @Test func changingGainAffectsUpcomingPCMWithoutChangingVolumeOrTheStagedGain() async throws {
        let d = try directory(); defer { try? FileManager.default.removeItem(at: d) }
        let w = d.appendingPathComponent("long.wav"), f = d.appendingPathComponent("short.wav")
        let long = Ramp(frames: 144_000, base: 0.125), short = Ramp(frames: 9_216, base: -0.5)
        try write(w, frames: long.frames, sample: long.value); try write(f, frames: short.frames, sample: short.value)
        let a = Capture(), b = Capture(), player = AVQueuePlayer(), out = AudioOutput(player: player)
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
        #expect(try a.gains(of: long, among: [1, 2]) == [1, 2]); #expect(try b.gains(of: short, among: [0.5]) == [0.5])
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
