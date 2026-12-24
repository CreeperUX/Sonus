import Foundation

public enum AudioQuality: String, Codable, CaseIterable, Sendable { case auto, normal, high, veryHigh, lossless }
public enum LoudnessLevel: String, Codable, CaseIterable, Sendable { case off, quiet, normal, loud }
public enum LoudnessMode: String, Codable, CaseIterable, Sendable { case album, track }
public enum ReplayGainMode: String, Codable, CaseIterable, Sendable { case album, track, off }

/// Preferences only: buffering downshifts, the playing track's multiplier and user volume are never persisted here.
public struct QualityPreferences: Codable, Equatable, Sendable {
    public var wifi, metered: AudioQuality
    public var alwaysOriginal: Bool
    public var loudnessLevel: LoudnessLevel
    public var loudnessMode: LoudnessMode
    public var replayGain: ReplayGainMode

    public init(wifi: AudioQuality = .auto, metered: AudioQuality = .auto, alwaysOriginal: Bool = false,
                loudnessLevel: LoudnessLevel = .off, loudnessMode: LoudnessMode = .album, replayGain: ReplayGainMode = .album) {
        self.wifi = wifi; self.metered = metered; self.alwaysOriginal = alwaysOriginal
        self.loudnessLevel = loudnessLevel; self.loudnessMode = loudnessMode; self.replayGain = replayGain
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(wifi: (try? c.decode(AudioQuality.self, forKey: .wifi)) ?? .auto,
                  metered: (try? c.decode(AudioQuality.self, forKey: .metered)) ?? .auto,
                  alwaysOriginal: (try? c.decode(Bool.self, forKey: .alwaysOriginal)) ?? false,
                  loudnessLevel: (try? c.decode(LoudnessLevel.self, forKey: .loudnessLevel)) ?? .off,
                  loudnessMode: (try? c.decode(LoudnessMode.self, forKey: .loudnessMode)) ?? .album,
                  replayGain: (try? c.decode(ReplayGainMode.self, forKey: .replayGain)) ?? .album)
    }

    public func maxDownshift(metered: Bool) -> Int {
        guard !alwaysOriginal, (metered ? self.metered : wifi) == .auto else { return 0 }
        return metered ? 1 : 3
    }

    func tier(metered: Bool, downshift: Int) -> String {
        if alwaysOriginal { return "original" }
        let setting = metered ? self.metered : wifi
        guard setting == .auto else { return setting.rawValue }
        let ladder: [AudioQuality] = [.lossless, .veryHigh, .high, .normal]
        return ladder[(metered ? 2 : 0) + min(max(0, downshift), maxDownshift(metered: metered))].rawValue
    }

    /// Linear *track* multiplier, independent of user volume. Use a gain stage capable of > 1, not a volume setting.
    /// R128 takes precedence; when enabled, ReplayGain is its -18 LUFS fallback, never an additional boost.
    public func gain(for song: Song, metadata: SongRenditions? = nil) -> Double {
        let target: Double
        switch loudnessLevel {
        case .quiet: target = -18
        case .normal: target = -14
        case .loud: target = -11
        case .off: target = -18
        }
        let album = loudnessLevel == .off ? replayGain == .album : loudnessMode == .album
        func selected(_ albumValue: Double?, _ trackValue: Double?) -> Double? {
            let ordered = album ? [albumValue, trackValue] : [trackValue, albumValue]
            return ordered.compactMap { $0 }.first(where: \.isFinite)
        }
        func multiplier(db: Double, albumPeak: Double?, trackPeak: Double?) -> Double {
            func validPeak(_ x: Double?) -> Double? {
                guard let x, x.isFinite, x > 0.0001 else { return nil }; return x
            }
            // An inconsistent album tag must not authorize clipping a larger measured peak on this track.
            let peak = [selected(validPeak(albumPeak), validPeak(trackPeak)), validPeak(trackPeak)].compactMap { $0 }.max()
            // Apply the true-peak ceiling last: even malformed extreme peaks cannot override it via the gain floor.
            let linear = min(4, max(0.05, pow(10, db / 20)))
            return min(linear, peak.map { 1 / $0 } ?? 1)
        }
        if loudnessLevel != .off, let l = metadata?.loudness, let measured = selected(l.albumLufs, l.trackLufs) {
            return multiplier(db: target - measured, albumPeak: l.albumPeak, trackPeak: l.trackPeak)
        }
        guard loudnessLevel != .off || replayGain != .off, let tags = song.replayGain,
              let db = selected(tags.albumGain, tags.trackGain) else { return 1 }
        let gain = multiplier(db: db + (target + 18), albumPeak: tags.albumPeak, trackPeak: tags.trackPeak)
        return loudnessLevel == .off ? min(1, gain) : gain // switched off, the tags only ever lower (rule S3)
    }
}

public struct ReplayGainInfo: Codable, Hashable, Sendable {
    public let trackGain, trackPeak, albumGain, albumPeak: Double?
    public init(trackGain: Double? = nil, trackPeak: Double? = nil, albumGain: Double? = nil, albumPeak: Double? = nil) {
        self.trackGain = trackGain; self.trackPeak = trackPeak; self.albumGain = albumGain; self.albumPeak = albumPeak
    }
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        func value(_ key: CodingKeys) -> Double? {
            let number = (try? c.decode(Double.self, forKey: key)) ?? (try? c.decode(String.self, forKey: key)).flatMap(Double.init)
            return number?.isFinite == true ? number : nil
        }
        self.init(trackGain: value(.trackGain), trackPeak: value(.trackPeak), albumGain: value(.albumGain), albumPeak: value(.albumPeak))
    }
}

public struct LoudnessInfo: Decodable, Equatable, Sendable {
    public let trackLufs, trackPeak, albumLufs, albumPeak: Double?
}

public struct RenditionInfo: Decodable, Equatable, Sendable {
    public let tier, format: String
    public let sampleRate, bitDepth, channels, totalSamples, bitRate, fileSize: Int?
}

public struct SongRenditions: Decodable, Equatable, Sendable {
    public let id: String
    public let sourceFormat: String?
    public let sourceLossless: Bool?
    public let sourceSampleRate, sourceBitDepth, sourceBitRate: Int?
    public let loudness: LoudnessInfo?
    public let renditions: [RenditionInfo]
}
