#if os(macOS)
import Foundation
import Testing
import SonusCore
@testable import SonusMac

/// The sections of the shared behaviour data (docs/experience/behaviour-vectors.json) whose code is in the Mac app and not
/// in SonusCore. The others, and what is out of reach: SonusCoreTests/BehaviourVectorsTests. The app does all of these as
/// the data says; what it is known to do otherwise would be listed there and here by name.
struct MacBehaviourVectorsTests {
    private typealias Fields = [String: Any]

    private func cases(_ section: String) throws -> [Fields] {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        let data = try Data(contentsOf: root.appendingPathComponent("docs/experience/behaviour-vectors.json"))
        let file = try JSONSerialization.jsonObject(with: data) as? Fields
        let sections = file?["sections"] as? [String: Fields]
        let cases = sections?[section]?["cases"] as? [Fields] ?? []
        #expect(!cases.isEmpty)
        return cases
    }
    private func name(_ c: Fields) -> String { c["name"] as? String ?? "" }

    @Test func lengthsOfSongs() throws {
        for c in try cases("length") {
            let seconds = c["seconds"] as? NSNumber, text = c["text"] as? String
            #expect(playbackTime(seconds?.doubleValue ?? -1) == text, "\(name(c))")
        }
    }

    @Test func highResolution() throws {
        for c in try cases("hiRes") {
            let song = Song(id: "1", title: "", bitDepth: (c["bitDepth"] as? NSNumber)?.intValue, samplingRate: (c["sampleRate"] as? NSNumber)?.intValue)
            let hiRes = c["hiRes"] as? Bool
            #expect(song.desktopHiRes == hiRes, "\(name(c))")
        }
    }

    @Test func notHeardForLong() throws {
        let now = Date(), dates = ISO8601DateFormatter()
        for c in try cases("longUnheard") {
            var songs: [Song] = []
            for album in c["albums"] as? [Fields] ?? [] {
                let id = album["id"] as? String ?? ""
                for days in album["songs"] as? [Any] ?? [] {
                    let ago = (days as? NSNumber)?.doubleValue // null: never played
                    let played = ago.map { dates.string(from: now.addingTimeInterval(-$0 * 86_400)) }
                    songs.append(Song(id: "\(id)\(songs.count)", title: "", album: id, albumId: id, played: played))
                }
            }
            let shown = LibraryIndex(songs: songs, now: now).forgotten.map(\.title), wanted = c["shown"] as? [String]
            #expect(shown == wanted, "\(name(c))")
        }
    }
}
#endif
