import Foundation
import Testing
@testable import SonusCore

struct QualityPolicyTests {
    @Test func preferencesRoundTripIncludingOlderOrUnknownSettings() throws {
        let prefs = QualityPreferences(wifi: .veryHigh, metered: .normal, alwaysOriginal: true, loudnessLevel: .loud,
                                       loudnessMode: .track, replayGain: .off)
        #expect(try JSONDecoder().decode(QualityPreferences.self, from: JSONEncoder().encode(prefs)) == prefs)
        let partial = Data(#"{"wifi":"future","metered":"lossless"}"#.utf8)
        #expect(try JSONDecoder().decode(QualityPreferences.self, from: partial) == QualityPreferences(metered: .lossless))
    }

    @Test func downshiftsAreTemporaryAndOnlyForTheCurrentAutomaticNetwork() {
        let auto = QualityPreferences()
        #expect([-1, 0, 1, 2, 3, Int.max].map { auto.tier(metered: false, downshift: $0) } == ["lossless", "lossless", "veryHigh", "high", "normal", "normal"])
        #expect([Int.min, 0, 1, Int.max].map { auto.tier(metered: true, downshift: $0) } == ["high", "high", "normal", "normal"])
        for manual in AudioQuality.allCases where manual != .auto {
            let prefs = QualityPreferences(wifi: .auto, metered: manual)
            #expect(prefs.maxDownshift(metered: true) == 0)
            #expect(prefs.tier(metered: true, downshift: 3) == manual.rawValue)
            #expect(prefs.maxDownshift(metered: false) == 3)
        }
        #expect(QualityPreferences(alwaysOriginal: true).tier(metered: false, downshift: 2) == "original")
        #expect(QualityPreferences(alwaysOriginal: true).maxDownshift(metered: false) == 0)
    }

    private func song(_ tags: ReplayGainInfo? = nil) -> Song { Song(id: "1", title: "", replayGain: tags) }
    private func catalog(trackLUFS: Double?, trackPeak: Double?, albumLUFS: Double?, albumPeak: Double?) -> SongRenditions {
        .init(id: "1", sourceFormat: nil, sourceLossless: nil, sourceSampleRate: nil, sourceBitDepth: nil, sourceBitRate: nil,
              loudness: .init(trackLufs: trackLUFS, trackPeak: trackPeak, albumLufs: albumLUFS, albumPeak: albumPeak), renditions: [])
    }

    @Test func gainUsesOneStageAndPrefersR128ToTags() {
        let track = song(.init(trackGain: -3, albumGain: -12))
        let measured = catalog(trackLUFS: -10, trackPeak: 0.45, albumLUFS: -24, albumPeak: 0.5)
        let album = QualityPreferences(loudnessLevel: .normal)
        #expect(album.gain(for: track, metadata: measured) == 2)
        let single = QualityPreferences(loudnessLevel: .quiet, loudnessMode: .track)
        #expect(abs(single.gain(for: track, metadata: measured) - pow(10, -8.0 / 20)) < 1e-10)
        #expect(abs(QualityPreferences().gain(for: track, metadata: measured) - pow(10, -12.0 / 20)) < 1e-10)
        #expect(QualityPreferences(replayGain: .off).gain(for: track, metadata: measured) == 1)
    }

    @Test func tagFallbackShiftsFromMinus18AndOnlyBoostsWithAValidPeak() throws {
        let track = try JSONDecoder().decode(Song.self, from: Data(#"{"id":"1","bitRate":"320","replayGain":{"trackGain":"2","trackPeak":0.6,"albumGain":"broken"}}"#.utf8))
        #expect(track.bitRate == 320 && track.replayGain?.trackGain == 2)
        #expect(track.replayGain?.albumGain == nil)
        let prefs = QualityPreferences(loudnessLevel: .normal, replayGain: .off)
        #expect(prefs.gain(for: track) == 1 / 0.6)
        #expect(QualityPreferences(replayGain: .track).gain(for: track) == 1) // (only ever lowered)
        #expect(abs(QualityPreferences(replayGain: .track).gain(for: song(.init(trackGain: -3))) - pow(10, -3.0 / 20)) < 1e-10)
        for peak in [nil, Double.nan, 0, .infinity, -1.0, 0.00001] as [Double?] {
            #expect(prefs.gain(for: song(.init(albumGain: 100, albumPeak: peak))) == 1)
            #expect(prefs.gain(for: song(), metadata: catalog(trackLUFS: -100, trackPeak: peak, albumLUFS: nil, albumPeak: nil)) == 1)
        }
        #expect(prefs.gain(for: song(.init(trackGain: 100, trackPeak: 0.001))) == 4)
        #expect(prefs.gain(for: song(.init(trackGain: -100, trackPeak: 100))) == 0.01)
        #expect(prefs.gain(for: song(.init(trackGain: .nan))) == 1)
    }
}
