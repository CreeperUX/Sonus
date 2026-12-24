import Foundation

/// What `getSonusMarks` answers: the songs whose like, rating or plays may have changed, each as it is now
/// (docs/protocol/connect.md, Marks). The albums and artists it lists too are not used here.
public struct SonusMarks: Decodable, Equatable, Sendable {
    public struct Item: Decodable, Equatable, Sendable {
        public let id: String
        public let starred, played: String?
        public let playCount: Int?
    }
    let next: String
    let song: [Item]?
}

/// Likes and plays made on the user's other devices (rule L1): when to ask the server what changed, and what of an answer to
/// leave alone. The owner asks and uses.
///
/// One question at a time, and not more than one in two seconds; told of a change meanwhile, it asks once more after. What
/// the user changes here while a question is under way is newer than its answer: left alone, and asked for again.
@MainActor final class MarksFollower {
    private let every: Double
    private let clock: () -> TimeInterval
    private let sleep: (Double) async -> Void
    private let ask: @MainActor (String?) async throws -> SonusMarks
    private let use: @MainActor (SonusMarks, (String) -> Bool) -> Void

    private var since: String?
    private var asking = false, waiting = false, again = false, left = false
    private var askedAt = -TimeInterval.infinity
    /// id → how many of the user's own changes are under way.
    private var under: [String: Int] = [:]
    /// Those that ended since the question went out.
    private var changed = Set<String>()

    /// `use(answer, skip)` takes an answer over, but the items for which `skip(id)` is true.
    init(every: Double = 2, clock: @escaping () -> TimeInterval = { ProcessInfo.processInfo.systemUptime },
         sleep: @escaping (Double) async -> Void = { try? await Task.sleep(for: .seconds($0)) },
         ask: @escaping @MainActor (String?) async throws -> SonusMarks, use: @escaping @MainActor (SonusMarks, (String) -> Bool) -> Void) {
        self.every = every; self.clock = clock; self.sleep = sleep; self.ask = ask; self.use = use
    }

    /// What to ask from the first time: the server's time (ms) from before the library was read.
    func from(_ serverTime: Double) {
        if since == nil, let time = Int64(exactly: serverTime.rounded(.down)) { since = String(time) }
    }

    /// Asks, now or as soon as it may.
    func want() {
        if asking { again = true; return }
        guard !waiting else { return }
        waiting = true
        let rest = askedAt + every - clock()
        Task {
            if rest > 0 { await sleep(rest) }
            await go()
        }
    }

    private func go() async {
        waiting = false; asking = true; askedAt = clock(); changed = []
        // Not now: the next change, connection or look at the window asks again, from the same time.
        if let answer = try? await ask(since) {
            use(answer) { id in
                let skip = under[id] != nil || changed.contains(id)
                if skip { left = true }
                return skip
            }
            since = answer.next // (of an answer that was used only)
        }
        asking = false
        if again || (left && under.isEmpty) { again = false; left = false; want() }
    }

    /// Runs a change of the user's own.
    func own<T>(_ id: String, _ work: @MainActor () async throws -> T) async rethrows -> T {
        under[id, default: 0] += 1
        defer {
            under[id] = under[id].flatMap { $0 > 1 ? $0 - 1 : nil }
            changed.insert(id)
            if left && under.isEmpty && !asking { left = false; want() }
        }
        return try await work()
    }
}
