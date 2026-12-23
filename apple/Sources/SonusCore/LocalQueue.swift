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
    private struct Occurrence: Hashable {
        let sourceIndex: Int
        let trackID: String
    }
    private var context: [Occurrence] = []
    /// The context in its own order, with the songs dragged into it where they were put; removed songs stay in here.
    private var own: [Occurrence] = []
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
        own = context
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

    /// The context goes on from its own song (`anchor`), also while a hand-queued song plays.
    private mutating func arrange(around anchor: Occurrence?, group: (String) -> String) {
        if mode.grouped {
            let listed = Set(own), here = Set(context)
            let songs = own.filter { here.contains($0) } + context.filter { !listed.contains($0) }
            context = mode.arrangedGroups(songs, start: anchor) { group($0.trackID) }
        } else if mode == .shuffleTracks {
            context.shuffle()
            if let anchor, let i = context.firstIndex(of: anchor) { context.swapAt(0, i) }
        } else { unshuffle(); return }
        index = anchor.flatMap { context.firstIndex(of: $0) } ?? -1
    }

    /// Back from shuffling: the context's own order, without the songs removed meanwhile. The songs that were dragged into
    /// it while shuffled are not in that order: those still to come follow where the context is, those that played stay
    /// behind the song they followed. The same rule as docs/protocol/connect.md (Queue).
    private mutating func unshuffle() {
        let listed = Set(own), here = Set(context)
        var first: [Occurrence] = []
        var after: [Occurrence: [Occurrence]] = [:]
        var last: Occurrence?
        var played = 0
        for (i, song) in context.enumerated() {
            if listed.contains(song) {
                if i <= index { last = song; played = 0 }
            } else if let last {
                after[last, default: []].append(song)
                if i <= index { played = after[last]?.count ?? 0 }
            } else {
                first.append(song)
                if i <= index { played = first.count }
            }
        }
        context = first + own.filter { here.contains($0) }.flatMap { [$0] + (after[$0] ?? []) }
        index = (last.flatMap { context.firstIndex(of: $0) } ?? -1) + played
        keepDragged()
    }

    /// The songs dragged into the context become part of its own order, each behind the song it follows. Only while the
    /// context is in its own order.
    private mutating func keepDragged() {
        var listed = Set(own)
        var before: Occurrence?
        for song in context {
            if listed.insert(song).inserted {
                let at = before.flatMap { own.firstIndex(of: $0) }.map { $0 + 1 } ?? 0
                own.insert(song, at: at)
            }
            before = song
        }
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
        if !mode.arranged { keepDragged() }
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
