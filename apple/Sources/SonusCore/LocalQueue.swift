import Foundation

public enum PlaybackOrder: String, CaseIterable, Sendable {
    case `default`, shuffleTracks, shuffleAlbums, shuffleFolders, random, repeatAll, repeatOne

    var grouped: Bool { self == .shuffleAlbums || self == .shuffleFolders }
    var arranged: Bool { grouped || self == .shuffleTracks }

    func arrangedGroups<T>(_ items: [T], start: T?, key: (T) -> String) -> [T] {
        let groups = Dictionary(grouping: items, by: key)
        var keys = groups.keys.shuffled()
        if let start, let i = keys.firstIndex(of: key(start)) { keys.swapAt(0, i) }
        return keys.flatMap { groups[$0] ?? [] }
    }

    public var isShuffled: Bool {
        switch self {
        case .shuffleTracks, .shuffleAlbums, .shuffleFolders, .random: return true
        default: return false
        }
    }
}

public struct PlaybackQueueEntry: Identifiable, Equatable, Sendable {
    public let id: String
    public let trackID: String
    public let manual: Bool

    static func context(index: Int, trackID: String) -> Self {
        Self(id: "c\(index):\(trackID)", trackID: trackID, manual: false)
    }
}

/// The context stores source offsets so two occurrences of a song can be removed or shuffled independently.
struct LocalQueue {
    private struct Occurrence: Equatable {
        let sourceIndex: Int
        let trackID: String
    }
    private var context: [Occurrence] = []
    private var nextSourceIndex = 0
    private var index = -1
    private var manual: [PlaybackQueueEntry] = []
    private var manualSequence = 0
    private var inManual = false
    private(set) var current: String?
    private(set) var mode: PlaybackOrder = .default
    var stopAfterCurrent = false

    var entries: [PlaybackQueueEntry] {
        manual + context.indices.dropFirst(index + 1).map { .context(index: $0, trackID: context[$0].trackID) }
    }
    var upcoming: [String] { entries.map(\.trackID) }
    var following: String? {
        guard !stopAfterCurrent, mode != .repeatOne else { return nil }
        if let first = manual.first { return first.trackID }
        guard mode != .random else { return nil }
        if context.indices.contains(index + 1) { return context[index + 1].trackID }
        return wraps ? context.first?.trackID : nil
    }
    private var wraps: Bool { mode == .repeatAll || mode.arranged }

    mutating func start(_ ids: [String], at id: String, group: (String) -> String = { _ in "" }) {
        guard let selected = ids.firstIndex(of: id) else { return }
        context = ids.enumerated().map { Occurrence(sourceIndex: $0.offset, trackID: $0.element) }
        nextSourceIndex = ids.count
        index = selected
        current = id
        inManual = false
        if mode.arranged { arrange(around: context[selected], group: group) }
    }

    mutating func setMode(_ newMode: PlaybackOrder, group: (String) -> String = { _ in "" }) {
        guard newMode != mode else { return }
        let reshuffle = mode.arranged || newMode.arranged
        mode = newMode
        if reshuffle { arrange(around: context.indices.contains(index) ? context[index] : nil, group: group) }
    }

    private mutating func arrange(around anchor: Occurrence?, group: (String) -> String) {
        if mode.grouped {
            context = mode.arrangedGroups(context.sorted { $0.sourceIndex < $1.sourceIndex }, start: anchor) { group($0.trackID) }
        } else if mode == .shuffleTracks {
            context.shuffle()
            if let anchor, let i = context.firstIndex(of: anchor) { context.swapAt(0, i) }
        } else { context.sort { $0.sourceIndex < $1.sourceIndex } }
        index = anchor.flatMap { context.firstIndex(of: $0) } ?? -1
    }

    mutating func add(_ id: String, next: Bool = false) {
        manualSequence += 1
        let entry = PlaybackQueueEntry(id: "q\(manualSequence)", trackID: id, manual: true)
        if next { manual.insert(entry, at: 0) } else { manual.append(entry) }
    }

    @discardableResult mutating func move(_ move: QueueMove) -> Bool {
        guard entries == move.snapshot else { return false }
        let moved = Set(move.keys)
        let occurrences = Dictionary(uniqueKeysWithValues: zip(move.snapshot.dropFirst(manual.count).map(\.id), context.dropFirst(index + 1)))
        var newManual: [PlaybackQueueEntry] = []
        var newContext = Array(context.prefix(index + 1)) // history and current pointer never move
        for row in move.ordered {
            if moved.contains(row.id) ? move.manual : row.manual {
                if row.manual { newManual.append(row) }
                else {
                    manualSequence += 1
                    newManual.append(.init(id: "q\(manualSequence)", trackID: row.trackID, manual: true))
                }
            } else if let occurrence = occurrences[row.id] {
                newContext.append(occurrence)
            } else {
                newContext.append(Occurrence(sourceIndex: nextSourceIndex, trackID: row.trackID))
                nextSourceIndex += 1
            }
        }
        manual = newManual; context = newContext
        return true
    }

    mutating func remove(_ entry: PlaybackQueueEntry) {
        if entry.manual { manual.removeAll { $0 == entry } }
        else if let i = contextIndex(for: entry) { context.remove(at: i) }
    }

    mutating func jump(_ entry: PlaybackQueueEntry) -> String? {
        if entry.manual {
            guard let i = manual.firstIndex(of: entry) else { return nil }
            manual.remove(at: i)
        } else {
            guard let i = contextIndex(for: entry) else { return nil }
            index = i
        }
        inManual = entry.manual
        current = entry.trackID
        return current
    }

    private func contextIndex(for entry: PlaybackQueueEntry) -> Int? {
        guard let colon = entry.id.firstIndex(of: ":"), let i = Int(entry.id.dropFirst().prefix(upTo: colon)),
              i > index, context.indices.contains(i), entry == .context(index: i, trackID: context[i].trackID) else { return nil }
        return i
    }

    @discardableResult mutating func next(ended: Bool = false) -> String? {
        if ended && stopAfterCurrent { stopAfterCurrent = false; return nil }
        if ended && mode == .repeatOne { return current }
        if !manual.isEmpty { current = manual.removeFirst().trackID; inManual = true; return current }
        return step(1)
    }

    @discardableResult mutating func previous() -> String? {
        if inManual, context.indices.contains(index) { inManual = false; current = context[index].trackID; return current }
        return step(-1)
    }

    private mutating func step(_ direction: Int) -> String? {
        guard !context.isEmpty else { return nil }
        let target = mode == .random ? Int.random(in: context.indices) : index + direction
        if context.indices.contains(target) { index = target }
        else if wraps { index = direction > 0 ? 0 : context.count - 1 }
        else { return nil }
        inManual = false
        current = context[index].trackID
        return current
    }

    var snapshot: [String] {
        guard let current else { return [] }
        var before = context.prefix(index + 1).suffix(100).map(\.trackID)
        if inManual || before.last != current { before.append(current) }
        return Array((before.suffix(100) + upcoming).prefix(500))
    }

    static func window(_ ids: [String], startingAt id: String) -> [String] {
        let offset = max(0, min((ids.firstIndex(of: id) ?? 0) - 100, ids.count - 10_000))
        return Array(ids.dropFirst(offset).prefix(10_000))
    }
}
