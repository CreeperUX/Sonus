import Foundation
import Testing
@testable import SonusCore

struct QualityCacheTests {
    private final class Clock: @unchecked Sendable {
        let lock = NSLock()
        private var value = ContinuousClock.now
        func now() -> ContinuousClock.Instant { lock.withLock { value } }
        func advance(_ seconds: Int) { lock.withLock { value = value.advanced(by: .seconds(seconds)) } }
    }
    private actor Counter {
        var calls = 0
        func lookup(_ value: RenditionLookup?) throws -> RenditionLookup {
            calls += 1
            guard let value else { throw URLError(.timedOut) }; return value
        }
    }

    @Test func pendingEntriesRefreshAndTransientFailuresDoNotPoisonTheCache() async throws {
        let clock = Clock(), counter = Counter()
        let cache = QualityCache(capacity: 2, now: { clock.now() })
        let pending = RenditionLookup(enabled: true, song: nil)
        let completeSong = try JSONDecoder().decode(SongRenditions.self, from: Data(#"{"id":"s","sourceLossless":false,"loudness":{"trackLufs":-12},"renditions":[{"tier":"normal","format":"opus"},{"tier":"high","format":"opus"}]}"#.utf8))
        let complete = RenditionLookup(enabled: true, song: completeSong)
        func read(_ result: RenditionLookup?) async -> RenditionLookup? {
            await cache.get(id: "s") { try await counter.lookup(result) }
        }
        #expect(await read(nil) == nil)
        #expect(await read(pending)?.enabled == true)
        #expect(await read(complete)?.song == nil)
        #expect(await counter.calls == 2)
        clock.advance(31)
        #expect(await read(complete)?.song == completeSong)
        clock.advance(599)
        #expect(await read(nil)?.song == completeSong)
        #expect(await counter.calls == 3)
        clock.advance(2)
        #expect(await read(nil)?.song == completeSong) // stalled refresh: keep usable old measurements
        #expect(await read(pending)?.song == nil) // retry on next prepare; do not make a transient failure sticky
        #expect(await counter.calls == 5)
    }

    @Test func boundedCacheDoesNotRetainTheWholeLibrary() async {
        let clock = Clock(), counter = Counter()
        let cache = QualityCache(capacity: 2, now: { clock.now() })
        for id in ["1", "2", "3", "1"] {
            _ = await cache.get(id: id) { try await counter.lookup(.init(enabled: true, song: nil)) }
            clock.advance(1)
        }
        #expect(await counter.calls == 4)
    }
}
