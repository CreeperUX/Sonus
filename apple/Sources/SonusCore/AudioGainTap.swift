import AVFoundation
import MediaToolbox
import os

/// One control per player item, never the device volume. The render thread never waits for a UI change.
final class AudioGainControl {
    private let value: OSAllocatedUnfairLock<Double>
    init(_ gain: Double) { value = .init(initialState: Self.valid(gain)) }
    func set(_ gain: Double) { value.withLock { $0 = Self.valid(gain) } }
    fileprivate func read() -> Double? { value.withLockIfAvailable { $0 } }
    private static func valid(_ gain: Double) -> Double { gain.isFinite ? max(0, gain) : 1 }
}

/// The probe is nil in production. Samples are borrowed, post-gain and **before** the player/device mixer.
/// No frames and an invalid time: the source gave no sound for this block, and none is heard. (Frames with an invalid time are
/// the silence the system asks for before the item begins.)
/// A probe must not retain the buffers. The supplied time range is on the individual asset's timeline.
typealias AudioPCMProbe = (AudioStreamBasicDescription, UnsafeMutablePointer<AudioBufferList>, Int, CMTimeRange) -> Void

private final class AudioTapState {
    let control: AudioGainControl
    let probe: AudioPCMProbe?
    var gain: Double
    var format = AudioStreamBasicDescription()
    init(_ control: AudioGainControl, probe: AudioPCMProbe?) {
        self.control = control; self.probe = probe; gain = control.read() ?? 1
    }

    // Transparent below the knee; above it approach full scale smoothly instead of flattening peaks.
    @inline(__always) func scale(_ sample: Double) -> Double {
        guard sample.isFinite else { return 0 }
        let x = sample * gain, a = abs(x)
        if a <= 0.9 { return x }
        if gain <= 1 { return min(1, max(-1, x)) }
        let limited = 1 - 0.1 / (1 + (a - 0.9) * 10)
        return x.sign == .minus ? -limited : limited
    }

    func process(_ list: UnsafeMutablePointer<AudioBufferList>, frames: Int) {
        if let latest = control.read() { gain = latest }
        let f = format, flags = f.mFormatFlags
        let planar = flags & kAudioFormatFlagIsNonInterleaved != 0
        let bytes = Int(f.mBytesPerFrame) / (planar ? 1 : max(1, Int(f.mChannelsPerFrame)))
        let bits = Int(f.mBitsPerChannel), big = flags & kAudioFormatFlagIsBigEndian != 0
        for b in UnsafeMutableAudioBufferListPointer(list) {
            guard let p = b.mData, bytes > 0 else { continue }
            let count = min(frames * Int(b.mNumberChannels), Int(b.mDataByteSize) / bytes)
            if flags & kAudioFormatFlagIsFloat != 0, !big, bytes == 4 {
                let a = p.assumingMemoryBound(to: Float.self)
                for i in 0..<count { a[i] = Float(scale(Double(a[i]))) }
            } else if flags & kAudioFormatFlagIsFloat != 0, !big, bytes == 8 {
                let a = p.assumingMemoryBound(to: Double.self)
                for i in 0..<count { a[i] = scale(a[i]) }
            } else if flags & kAudioFormatFlagIsFloat == 0, (1...4).contains(bytes), (1...bytes*8).contains(bits) {
                // Packed/aligned signed and offset-binary LPCM, including the iOS 8.24 fixed-point format.
                let fraction = Int((flags & kLinearPCMFormatFlagsSampleFractionMask) >> kLinearPCMFormatFlagsSampleFractionShift)
                let mid = Int64(1) << (bits - 1), mask = mid * 2 - 1
                let unit = fraction == 0 ? Double(mid) : Double(Int64(1) << fraction)
                let shift = flags & kAudioFormatFlagIsAlignedHigh == 0 ? 0 : bytes * 8 - bits
                let signed = flags & kAudioFormatFlagIsSignedInteger != 0
                let a = p.assumingMemoryBound(to: UInt8.self)
                for i in 0..<count {
                    var v: Int64 = 0
                    for j in 0..<bytes { v |= Int64(a[i * bytes + j]) << ((big ? bytes - 1 - j : j) * 8) }
                    v = (v >> shift) & mask
                    let s = signed ? (v ^ mid) - mid : v - mid
                    let out = min(mid - 1, max(-mid, Int64((scale(Double(s) / unit) * unit).rounded())))
                    v = ((signed ? out : out + mid) & mask) << shift
                    for j in 0..<bytes { a[i * bytes + j] = UInt8(truncatingIfNeeded: v >> ((big ? bytes - 1 - j : j) * 8)) }
                }
            }
        }
    }
}

private func tapState(_ tap: MTAudioProcessingTap) -> AudioTapState {
    Unmanaged<AudioTapState>.fromOpaque(MTAudioProcessingTapGetStorage(tap)).takeUnretainedValue()
}

enum AudioGainTap {
    static func mix(track: AVAssetTrack, control: AudioGainControl, probe: AudioPCMProbe?) throws -> AVAudioMix {
        let state = AudioTapState(control, probe: probe)
        var callbacks = MTAudioProcessingTapCallbacks(version: kMTAudioProcessingTapCallbacksVersion_0,
            clientInfo: Unmanaged.passUnretained(state).toOpaque(), init: { _, info, storage in
                storage.pointee = Unmanaged<AudioTapState>.fromOpaque(info!).retain().toOpaque()
            }, finalize: { tap in
                Unmanaged<AudioTapState>.fromOpaque(MTAudioProcessingTapGetStorage(tap)).release()
            }, prepare: { tap, _, format in tapState(tap).format = format.pointee }, unprepare: nil,
            process: { tap, requested, _, list, produced, flags in
                var range = CMTimeRange.invalid
                let status = MTAudioProcessingTapGetSourceAudio(tap, requested, list, flags, &range, produced)
                let state = tapState(tap)
                guard status == noErr else {
                    produced.pointee = 0
                    state.probe?(state.format, list, 0, .invalid)
                    return
                }
                state.process(list, frames: produced.pointee)
                state.probe?(state.format, list, produced.pointee, range)
            })
        var tap: MTAudioProcessingTap?
        let result = withExtendedLifetime(state) {
            MTAudioProcessingTapCreate(nil, &callbacks, kMTAudioProcessingTapCreationFlag_PostEffects, &tap)
        }
        guard result == noErr, let tap else { throw NSError(domain: NSOSStatusErrorDomain, code: Int(result)) }
        let params = AVMutableAudioMixInputParameters(track: track)
        params.audioTapProcessor = tap
        let mix = AVMutableAudioMix(); mix.inputParameters = [params]; return mix
    }
}
