import Foundation

struct RenditionLookup: Sendable {
    let enabled: Bool
    let song: SongRenditions?
}

/// One cache per authenticated API instance (including its struct copies). In-flight prefetches are shared with play.
actor QualityCache {
    private struct Entry {
        let result: RenditionLookup
        let expires: ContinuousClock.Instant
    }
    private var entries: [String: Entry] = [:]
    private var loading: [String: Task<RenditionLookup, Error>] = [:]
    private let capacity: Int
    private let now: @Sendable () -> ContinuousClock.Instant

    init(capacity: Int = 256, now: @escaping @Sendable () -> ContinuousClock.Instant = { .now }) {
        self.capacity = capacity; self.now = now
    }

    func get(id: String, fetch: @escaping @Sendable () async throws -> RenditionLookup) async -> RenditionLookup? {
        let previous = entries[id]
        if let previous, previous.expires > now() { return previous.result }
        if let pending = loading[id] { return (try? await pending.value) ?? previous?.result }
        let task = Task { try await fetch() }
        loading[id] = task
        defer { loading[id] = nil }
        // Do not turn a temporary network or schema failure into a negative cache entry.
        guard let result = try? await task.value else { return previous?.result }
        let complete = result.song.map { $0.loudness != nil && $0.renditions.count >= ($0.sourceLossless == true ? 4 : 2) } ?? false
        if entries[id] == nil, entries.count >= capacity, let oldest = entries.min(by: { $0.value.expires < $1.value.expires }) {
            entries.removeValue(forKey: oldest.key)
        }
        entries[id] = Entry(result: result, expires: now().advanced(by: .seconds(complete ? 600 : 30)))
        return result
    }
}
