import Foundation

public enum PlaybackOrder: String, CaseIterable, Sendable {
    case `default`, repeatAll, repeatOne, shuffleTracks, shuffleAlbums, shuffleFolders, random

    /// By album or by folder.
    var grouped: Bool { self == .shuffleAlbums || self == .shuffleFolders }
    /// The list itself is put in another order (`random` draws a song each time instead).
    var arranged: Bool { grouped || self == .shuffleTracks }
    public var isShuffled: Bool { arranged || self == .random }
}

public struct PlaybackQueueEntry: Identifiable, Equatable, Sendable {
    public let id: String
    public let trackID: String
    public let manual: Bool

    static func context(index: Int, trackID: String) -> Self {
        Self(id: "c\(index):\(trackID)", trackID: trackID, manual: false)
    }
}

/// What plays and what comes next, on a server without Connect: the same rules, and the same keys, as the session's queue
/// (docs/protocol/connect.md, Queue; the reference is tools/demo-server/connect-session.mjs, and the tests replay its
/// vectors). The context in playback order with a pointer, and the songs queued by hand, which play first.
///
/// While the context is shuffled each of its songs has its place, its index in the context's own order (nil: dragged in
/// since the shuffling began). So a song that a list holds twice is two songs.
struct LocalQueue {
    typealias Group = (String) -> String
    private struct Item { let trackID: String; var place: Int? }
    private struct Queued { let key: String; let trackID: String; var place: Int? }

    private var context: [Item] = []
    private(set) var pointer = -1
    private var manual: [Queued] = []
    private var sequence = 0
    private(set) var current: String?
    /// The entry the current song was when it became current; a new order leaves it.
    private(set) var currentKey: String?
    private(set) var mode: PlaybackOrder = .default
    var stopAfterCurrent = false
    /// A number from 0 up to, not including, the given one.
    var random: (Int) -> Int = { Int.random(in: 0..<$0) }

    var order: [String] { context.map(\.trackID) }
    var entries: [PlaybackQueueEntry] {
        manual.map { .init(id: $0.key, trackID: $0.trackID, manual: true) } +
            context.indices.dropFirst(pointer + 1).map { .context(index: $0, trackID: context[$0].trackID) }
    }
    var upcoming: [String] { entries.map(\.trackID) }
    private var wraps: Bool { mode == .repeatAll || mode.arranged }

    /// What follows when the current song ends; nil when that is not known now (at random), the same song, or the end.
    var following: String? {
        guard !stopAfterCurrent, mode != .repeatOne else { return nil }
        if let first = manual.first { return first.trackID }
        guard mode != .random else { return nil }
        if context.indices.contains(pointer + 1) { return context[pointer + 1].trackID }
        return wraps ? context.first?.trackID : nil
    }

    /// Plays a list from `id` (the copy at `index`, when that is it), or from its first song; when shuffling, from a random
    /// one, by album or folder from the first of a random one. `arranged`: the list as the sender put it, by album or folder.
    @discardableResult mutating func start(_ ids: [String], at id: String? = nil, index: Int? = nil, shuffle: Bool = false,
                                           arranged: [String]? = nil, group: Group = { _ in "" }) -> String? {
        if shuffle && !mode.arranged { mode = .shuffleTracks }
        guard !ids.isEmpty else { return nil }
        var at: Int?
        if let id { at = index.flatMap { ids.indices.contains($0) && ids[$0] == id ? $0 : nil } ?? ids.firstIndex(of: id) }
        if at == nil, let arranged { at = arranged.lazy.compactMap { ids.firstIndex(of: $0) }.first }
        if at == nil, mode.grouped {
            let keys = ids.map(group)
            var all: [String] = [], seen = Set<String>()
            for key in keys where seen.insert(key).inserted { all.append(key) }
            let first = all[random(all.count)]
            at = keys.firstIndex(of: first)
        }
        begin(ids)
        pointer = at ?? (mode.isShuffled ? random(ids.count) : 0)
        if mode.arranged { arrange(arranged, group: group) } else { forgetPlaces() }
        return go(to: max(0, pointer))
    }

    /// Takes over a queue that was saved, in the order it was played in: a shuffled one is not shuffled again.
    mutating func resume(_ ids: [String], at id: String) {
        guard let at = ids.firstIndex(of: id) else { return }
        begin(ids); manual = []
        if !mode.arranged { forgetPlaces() }
        _ = go(to: at)
    }

    /// The song that plays goes on, and the context goes on from its own song, which is not the one that plays while a
    /// hand-queued one does.
    mutating func setMode(_ new: PlaybackOrder, arranged: [String]? = nil, group: Group = { _ in "" }) {
        let old = mode
        mode = new
        guard !context.isEmpty, new.arranged || old.arranged else { return }
        // Albums and folders arranged here have their songs as the list has them.
        let again = new.grouped && arranged == nil
        if old.arranged && (!new.arranged || again) { unshuffle() }
        guard new.arranged else { return }
        if !old.arranged || again { begin(order) } // what to come back to: the order as it is now, drags included
        arrange(arranged, group: group)
    }

    /// The order kept from the last time (rule T11), before anything is in the queue.
    init(mode: PlaybackOrder = .default) { self.mode = mode }

    /// The context in its own order, its places given.
    private mutating func begin(_ ids: [String]) {
        context = ids.enumerated().map { Item(trackID: $0.element, place: $0.offset) }
        forgetQueuedPlaces()
    }
    private mutating func forgetPlaces() { for i in context.indices { context[i].place = nil } }
    /// The places of songs dragged out are of the shuffling that is over.
    private mutating func forgetQueuedPlaces() { for i in manual.indices { manual[i].place = nil } }

    /// Back from shuffling: the context's own order, without the songs removed meanwhile. The songs that were dragged into
    /// it are not in that order: those still to come follow where the context is, those that played stay behind the song
    /// they followed.
    private mutating func unshuffle() {
        var behind: [Int: [String]] = [:] // a place (-1: before the first) → the dragged songs behind it
        var last = -1, played = 0
        for (i, item) in context.enumerated() {
            if let place = item.place {
                if i <= pointer { last = place; played = 0; behind[place] = [] }
            } else {
                behind[last, default: []].append(item.trackID)
                if i <= pointer { played = behind[last]?.count ?? 0 }
            }
        }
        let own = context.compactMap { item in item.place.map { (place: $0, trackID: item.trackID) } }.sorted { $0.place < $1.place }
        var list = behind[-1] ?? []
        pointer = played - 1
        for song in own {
            if song.place == last { pointer = list.count + played }
            list.append(song.trackID)
            list += behind[song.place] ?? []
        }
        context = list.map { Item(trackID: $0, place: nil) }
        forgetQueuedPlaces()
    }

    /// Shuffles the context: its songs with their places, going on from the one at the pointer.
    private mutating func arrange(_ arranged: [String]?, group: Group) {
        var songs = context
        let at: Int? = songs.indices.contains(pointer) ? pointer : nil
        let first: [Int] = at.map { [$0] } ?? []
        let others: [Int] = songs.indices.filter { $0 != at }
        var to: [Int] = [] // indexes in `songs`
        if mode == .shuffleTracks {
            to = first + shuffled(others)
        } else if let arranged {
            // Each id takes the first song of that id left, the one at the pointer first.
            var left: [String: [Int]] = [:]
            for i in first + others { left[songs[i].trackID, default: []].append(i) }
            for id in arranged {
                if let i = left[id]?.first { left[id]?.removeFirst(); to.append(i) }
                else { songs.append(Item(trackID: id, place: nil)); to.append(songs.count - 1) }
            }
        } else {
            var groups: [String: [Int]] = [:], keys: [String] = []
            for i in songs.indices {
                let key = group(songs[i].trackID)
                if groups[key] == nil { keys.append(key) }
                groups[key, default: []].append(i)
            }
            let own: [String] = at.map { [group(songs[$0].trackID)] } ?? []
            for key in own + shuffled(keys.filter { !own.contains($0) }) { to += groups[key] ?? [] }
        }
        context = to.map { songs[$0] }
        pointer = at.flatMap { to.firstIndex(of: $0) } ?? -1
    }

    private func shuffled<T>(_ items: [T]) -> [T] {
        var list = items
        for i in list.indices.dropFirst().reversed() { list.swapAt(i, random(i + 1)) }
        return list
    }

    private mutating func go(to index: Int) -> String? {
        guard context.indices.contains(index) else { return nil }
        pointer = index
        current = context[index].trackID; currentKey = "c\(index):\(context[index].trackID)"
        return current
    }

    mutating func add(_ ids: [String], next: Bool = false) {
        let added = ids.map { id in sequence += 1; return Queued(key: "q\(sequence)", trackID: id, place: nil) }
        manual = next ? added + manual : manual + added
    }

    /// A drag: every entry in the new order, and which of them moved to which part.
    @discardableResult mutating func move(_ move: QueueMove) -> Bool {
        guard entries == move.snapshot else { return false }
        let from = pointer + 1, moved = Set(move.keys)
        var places: [String: Int] = [:]
        for song in manual { places[song.key] = song.place }
        for i in context.indices.dropFirst(from) { places["c\(i):\(context[i].trackID)"] = context[i].place }
        var queued: [Queued] = [], rest: [Item] = []
        for row in move.ordered {
            if moved.contains(row.id) ? move.manual : row.manual {
                if !row.manual { sequence += 1 }
                queued.append(Queued(key: row.manual ? row.id : "q\(sequence)", trackID: row.trackID, place: places[row.id]))
            } else {
                rest.append(Item(trackID: row.trackID, place: places[row.id]))
            }
        }
        manual = queued; context = Array(context.prefix(from)) + rest
        return true
    }

    mutating func remove(_ keys: [String]) {
        let gone = Set(keys), indexes = Set(keys.compactMap(contextIndex))
        manual.removeAll { gone.contains($0.key) }
        context = context.indices.filter { !indexes.contains($0) }.map { context[$0] }
    }

    /// The songs queued by hand, or the rest of the context.
    mutating func clear(manual byHand: Bool) {
        if byHand { manual = [] } else { context = Array(context.prefix(pointer + 1)) }
    }

    mutating func jump(_ key: String) -> String? {
        if let i = manual.firstIndex(where: { $0.key == key }) {
            current = manual.remove(at: i).trackID; currentKey = key
            return current
        }
        return contextIndex(key).flatMap { go(to: $0) }
    }

    /// A context key names a place and the song expected there: only while that is still to come and still that song.
    private func contextIndex(_ key: String) -> Int? {
        guard key.hasPrefix("c"), let colon = key.firstIndex(of: ":"), let i = Int(key.dropFirst().prefix(upTo: colon)),
              i > pointer, context.indices.contains(i), context[i].trackID == key[key.index(after: colon)...] else { return nil }
        return i
    }

    /// Nil: the end, or stop after the current song.
    @discardableResult mutating func next(ended: Bool = false) -> String? {
        if ended && stopAfterCurrent { stopAfterCurrent = false; return nil }
        if ended && mode == .repeatOne { return current }
        if !manual.isEmpty {
            let song = manual.removeFirst()
            current = song.trackID; currentKey = song.key
            return current
        }
        return step(1)
    }

    /// While a hand-queued song plays: the context's song before it.
    @discardableResult mutating func previous() -> String? {
        if currentKey?.hasPrefix("q") == true, context.indices.contains(pointer) { return go(to: pointer) }
        return step(-1)
    }

    private mutating func step(_ direction: Int) -> String? {
        guard !context.isEmpty else { return nil }
        var to = mode == .random ? random(context.count) : pointer + direction
        if !context.indices.contains(to) {
            guard wraps else { return nil }
            to = direction > 0 ? 0 : context.count - 1
        }
        return go(to: to)
    }

    /// The queue as savePlayQueue takes it: up to 100 songs that played, the current one, what follows; 500 at the most.
    var snapshot: [String] {
        guard let current else { return [] }
        var before = context.prefix(pointer + 1).suffix(100).map(\.trackID)
        if currentKey?.hasPrefix("q") == true || before.last != current { before.append(current) }
        return Array((before.suffix(100) + upcoming).prefix(500))
    }

    /// At most `limit` songs of a list, in their own order, that hold the one to start with (from 100 before it), as the
    /// server keeps them; and that song's index among them: the copy at `index`, when that is the song.
    static func window(_ ids: [String], startingAt id: String?, index: Int? = nil, limit: Int = 10_000) -> (ids: [String], start: Int?) {
        let at = id.flatMap { id in index.flatMap { ids.indices.contains($0) && ids[$0] == id ? $0 : nil } ?? ids.firstIndex(of: id) }
        let from = max(0, min((at ?? 0) - 100, ids.count - limit))
        return (Array(ids.dropFirst(from).prefix(limit)), at.map { $0 - from })
    }
}
