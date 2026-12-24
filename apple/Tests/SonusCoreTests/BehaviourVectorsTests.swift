import Foundation
import Testing
@testable import SonusCore

/// The shared behaviour data (docs/experience/behaviour-vectors.json; how it works: behaviour-vectors.md beside it) run
/// against this app's own code. Every section is run here or said to be out of reach, and what the app is known to do
/// otherwise is listed by name.
struct BehaviourVectorsTests {
    private typealias Fields = [String: Any]

    /// What this app is known to do otherwise: "section/case" → why. A case that starts to pass must be taken off.
    private static let known: [String: String] = [:]

    private static let run: Set<String> = ["played", "autoQuality", "gain", "replayGain", "badge", "longLength", "songs", "greeting",
                                           "lyrics", "structuredLyrics", "currentLine"]

    /// Sections whose code these tests cannot get at: section → where it is.
    private static let notReached = [
        "length": "SonusMac, run by SonusMacTests",
        "hiRes": "SonusMac, run by SonusMacTests",
        "longUnheard": "SonusMac, run by SonusMacTests"
    ]

    private static func sections() throws -> [String: Fields] {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        let data = try Data(contentsOf: root.appendingPathComponent("docs/experience/behaviour-vectors.json"))
        let file = try JSONSerialization.jsonObject(with: data) as? Fields
        let sections = file?["sections"] as? [String: Fields]
        return try #require(sections)
    }

    @Test func theAppDoesWhatTheDataSays() throws {
        let sections = try Self.sections()
        #expect(Set(sections.keys) == Self.run.union(Self.notReached.keys))
        var cases = Set<String>()
        for (section, body) in sections where Self.run.contains(section) {
            for fields in body["cases"] as? [Fields] ?? [] {
                let name = fields["name"] as? String ?? ""
                let key = section + "/" + name
                cases.insert(key)
                let wrong = try Self.wrong(section, fields)
                if Self.known[key] != nil {
                    #expect(wrong != nil, "this passes now: take \(key) off the known differences")
                } else {
                    let said = wrong ?? ""
                    #expect(wrong == nil, "\(key): \(said)")
                }
            }
        }
        #expect(cases.isSuperset(of: Self.known.keys))
    }

    // MARK: One case: what is wrong, nil when it is right

    private static func wrong(_ section: String, _ c: Fields) throws -> String? {
        switch section {
        case "played": return said(HeardPlays.enough(milliseconds: number(c["heardMs"]) ?? -1, duration: (number(c["lengthMs"]) ?? 0) / 1000), flag(c["counts"]))
        case "autoQuality": return try autoQuality(c)
        case "gain", "replayGain": return gain(c)
        case "badge": return badge(c)
        case "longLength": return said(Words.length(number(c["seconds"]) ?? -1), c["text"] as? String)
        case "songs": return said(Words.songs(whole(c["count"]) ?? -1), c["text"] as? String)
        case "greeting": return said(Words.greeting(hour: whole(c["hour"]) ?? -1), c["text"] as? String)
        case "currentLine":
            let lines = (c["times"] as? [Any] ?? []).map { LibraryLyric(seconds: number($0), text: "") }
            return said(LibraryLyric.current(in: lines, at: number(c["position"]) ?? -1) ?? -1, whole(c["line"]))
        case "lyrics": return sameLines(LibraryLyric.parse(c["text"] as? String ?? ""), c)
        case "structuredLyrics":
            let entry = try JSONSerialization.data(withJSONObject: c["entry"] as? Fields ?? [:])
            return sameLines(try JSONDecoder().decode(StructuredLyrics.self, from: entry).lines, c)
        default: return "no code for this section"
        }
    }

    private static func said<T: Equatable>(_ it: T, _ wanted: T?) -> String? { it == wanted ? nil : "\(it)" }

    /// Here as in MusicStore: a song that begins, waits or ends is told to AutoQuality; another network or setting begins anew.
    private static func autoQuality(_ c: Fields) throws -> String? {
        func quality(_ value: Any?) throws -> AudioQuality {
            let quality = AudioQuality(rawValue: value as? String ?? "")
            return try #require(quality)
        }
        var mobile = c["network"] as? String == "mobile"
        var prefs = QualityPreferences(wifi: try quality(c["wifi"]), metered: try quality(c["mobile"]), alwaysOriginal: flag(c["original"]))
        let start = prefs.tier(metered: mobile, downshift: 0)
        if start != c["start"] as? String { return "\(start) at the start" }
        var n = 0, auto = AutoQuality()
        auto.begin()
        for step in c["steps"] as? [Fields] ?? [] {
            n += 1
            switch step["do"] as? String ?? "" {
            case "network": mobile = step["to"] as? String == "mobile"; auto = AutoQuality()
            case "setting":
                let to = try quality(step["to"])
                if step["of"] as? String == "mobile" { prefs.metered = to } else { prefs.wifi = to }
                auto = AutoQuality()
            case "original": prefs.alwaysOriginal = flag(step["on"]); auto = AutoQuality()
            case "stall":
                if (number(step["ms"]) ?? 0) >= AutoQuality.patience * 1000 { auto.wait(most: prefs.maxDownshift(metered: mobile)) }
            case "end": auto.end(); auto.begin()
            case "skip": auto.begin()
            default: return "step \(n) is one this test does not know"
            }
            if auto.lowered != whole(step["lowered"]) { return "\(auto.lowered) steps down after step \(n)" }
            let tier = prefs.tier(metered: mobile, downshift: auto.lowered)
            if tier != step["tier"] as? String { return "\(tier) after step \(n)" }
        }
        return nil
    }

    @Test func theAutomaticQualityGoesDownAsFarAsTheDataSays() throws {
        let section = try Self.sections()["autoQuality"], most = section?["most"] as? Fields
        let wifi = Self.whole(most?["wifi"]), mobile = Self.whole(most?["mobile"])
        #expect(QualityPreferences().maxDownshift(metered: false) == wifi)
        #expect(QualityPreferences().maxDownshift(metered: true) == mobile)
    }

    /// With a level: what was measured, else the tags. Without one the levelling is off: the tags alone.
    private static func gain(_ c: Fields) -> String? {
        let by = c["by"] as? String ?? "", level = c["level"] as? String ?? "off"
        let prefs = QualityPreferences(loudnessLevel: LoudnessLevel(rawValue: level) ?? .off, loudnessMode: LoudnessMode(rawValue: by) ?? .album,
                                       replayGain: ReplayGainMode(rawValue: by) ?? .album)
        var tags: ReplayGainInfo?, loudness: LoudnessInfo?
        if let t = c["tags"] as? Fields {
            tags = ReplayGainInfo(trackGain: number(t["trackGain"]), trackPeak: number(t["trackPeak"]),
                                  albumGain: number(t["albumGain"]), albumPeak: number(t["albumPeak"]))
        }
        if let m = c["measured"] as? Fields {
            loudness = LoudnessInfo(trackLufs: number(m["trackLufs"]), trackPeak: number(m["trackPeak"]),
                                    albumLufs: number(m["albumLufs"]), albumPeak: number(m["albumPeak"]))
        }
        let metadata = SongRenditions(id: "1", sourceFormat: nil, sourceLossless: nil, sourceSampleRate: nil, sourceBitDepth: nil,
                                      sourceBitRate: nil, loudness: loudness, renditions: [])
        let gain = prefs.gain(for: Song(id: "1", title: "", replayGain: tags), metadata: metadata)
        guard let wanted = number(c["gain"]), abs(gain - wanted) <= 0.001 else { return "\(gain)" }
        return nil
    }

    private static func badge(_ c: Fields) -> String? {
        var headers = ["Content-Type": "application/octet-stream"]
        headers["X-Sonus-Quality"] = c["quality"] as? String
        headers["X-Sonus-Format"] = c["format"] as? String
        headers["X-Sonus-Sample-Rate"] = whole(c["sampleRate"]).map { String($0) }
        headers["X-Sonus-Bit-Depth"] = whole(c["bitDepth"]).map { String($0) }
        headers["X-Sonus-Bit-Rate"] = whole(c["bitRate"]).map { String($0) }
        let url = URL(string: "https://example.invalid/rest/stream.view")!
        let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: headers)!
        let plan = StreamPlan(url: url, mp3URL: nil, song: Song(id: "1", title: ""), requestedTier: nil, metadata: nil, gain: 1)
        let badge = plan.resolving(response).badge
        let right = badge.text == c["text"] as? String && badge.isLossless == flag(c["lossless"]) && badge.isHiRes == flag(c["hiRes"])
        return right ? nil : "\(badge)"
    }

    private static func sameLines(_ lines: [LibraryLyric], _ c: Fields) -> String? {
        func rounded(_ seconds: Double?, _ text: String) -> LibraryLyric {
            LibraryLyric(seconds: seconds.map { ($0 * 1_000_000).rounded() / 1_000_000 }, text: text)
        }
        let wanted = (c["lines"] as? [Fields] ?? []).map { rounded(number($0["time"]), $0["text"] as? String ?? "") }
        return lines.map { rounded($0.seconds, $0.text) } == wanted ? nil : "\(lines)"
    }

    // MARK: Reading the data: null, and nothing at all, is nil

    private static func number(_ value: Any?) -> Double? { (value as? NSNumber)?.doubleValue }
    private static func whole(_ value: Any?) -> Int? { (value as? NSNumber)?.intValue }
    private static func flag(_ value: Any?) -> Bool { value as? Bool ?? false }
}
