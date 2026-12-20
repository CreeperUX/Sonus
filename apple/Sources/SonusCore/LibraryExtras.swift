import Combine
import Foundation

public struct LibraryPlaylist: Decodable, Hashable, Identifiable, Sendable {
    public let id, name, owner: String
    public let songCount: Int
    public let readonly: Bool
    public let coverArt: String?

    public init(id: String, name: String, owner: String, songCount: Int, coverArt: String? = nil, readonly: Bool = false) {
        self.readonly = readonly
        self.id = id; self.name = name; self.owner = owner; self.songCount = songCount; self.coverArt = coverArt
    }

    private enum CodingKeys: String, CodingKey { case id, name, owner, songCount, coverArt, readonly }
    public init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: CodingKeys.self)
        id = try fields.decode(String.self, forKey: .id)
        name = try fields.decodeIfPresent(String.self, forKey: .name) ?? id
        owner = try fields.decodeIfPresent(String.self, forKey: .owner) ?? ""
        readonly = try fields.decodeIfPresent(Bool.self, forKey: .readonly) ?? false
        songCount = try fields.decodeIfPresent(Int.self, forKey: .songCount) ?? 0
        coverArt = try fields.decodeIfPresent(String.self, forKey: .coverArt)
    }
}

public struct LibraryLyric: Hashable, Sendable {
    public let seconds: Double?
    public let text: String
    public init(seconds: Double?, text: String) { self.seconds = seconds; self.text = text }

    // LRC permits several timestamps on one line, and a global offset anywhere in the file.
    private static let stamp = try! NSRegularExpression(pattern: #"\[(\d{1,3}):(\d{1,2})(?:[.:](\d{1,3}))?\]"#)
    private static let offset = try! NSRegularExpression(pattern: #"^\[offset:\s*([+-]?\d+)\s*\]$"#, options: .caseInsensitive)
    static func parse(_ text: String) -> [Self] {
        var timed: [(Double, String)] = [], plain: [Self] = [], offsetSeconds = 0.0
        for raw in text.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline) {
            let line = raw.trimmingCharacters(in: .whitespaces), ns = line as NSString
            let range = NSRange(location: 0, length: ns.length)
            if let m = offset.firstMatch(in: line, range: range) {
                offsetSeconds = (Double(ns.substring(with: m.range(at: 1))) ?? 0) / 1000
                continue
            }
            let stamps = stamp.matches(in: line, range: range)
            if stamps.isEmpty {
                if line.range(of: #"^\[[a-zA-Z]+:.*\]$"#, options: .regularExpression) != nil { continue }
                if !line.isEmpty || !plain.isEmpty { plain.append(Self(seconds: nil, text: line)) }
            } else {
                let words = stamp.stringByReplacingMatches(in: line, range: range, withTemplate: "").trimmingCharacters(in: .whitespaces)
                for m in stamps {
                    guard let minutes = Double(ns.substring(with: m.range(at: 1))), let seconds = Double(ns.substring(with: m.range(at: 2))) else { continue }
                    let fraction = m.range(at: 3).location == NSNotFound ? 0 : Double("0." + ns.substring(with: m.range(at: 3))) ?? 0
                    timed.append((minutes * 60 + seconds + fraction, words))
                }
            }
        }
        if !timed.isEmpty { return timed.sorted { $0.0 < $1.0 }.map { Self(seconds: max(0, $0.0 - offsetSeconds), text: $0.1) } }
        while plain.last?.text.isEmpty == true { plain.removeLast() }
        return plain
    }
}

struct StructuredLyrics: Decodable {
    struct Line: Decodable { let start: Double?, value: String }
    let synced: Bool?, offset: Double?, line: [Line]?
    var lines: [LibraryLyric] {
        // Both start and offset are milliseconds; a positive offset displays the line earlier.
        (line ?? []).map { LibraryLyric(seconds: synced == true ? $0.start.map { max(0, ($0 - (offset ?? 0)) / 1000) } : nil, text: $0.value) }
    }
}

/// Server state for library views, independent of the playback queue. Never key by a bare song/playlist ID across logins.
@MainActor public final class LibraryExtras: ObservableObject {
    @Published public private(set) var playlists: [LibraryPlaylist] = []
    @Published public private(set) var liked: Set<String> = []
    @Published public var errorMessage: String?

    private weak var store: MusicStore?
    private var loginChanges: AnyCancellable?
    private var sessionID: UUID?
    private var loadedLikes = false
    private var tail: Task<Void, Never>?, jobs: [UUID: Task<Void, Never>] = [:]

    public init() {}

    private func reset() {
        for job in jobs.values { job.cancel() }; jobs.removeAll(); tail = nil
        sessionID = nil; loadedLikes = false; playlists = []; liked = []; errorMessage = nil
    }

    private func bind(_ store: MusicStore) -> SubsonicAPI? {
        if self.store !== store {
            loginChanges?.cancel(); reset(); self.store = store
            loginChanges = store.$signedIn.sink { [weak self, weak store] signedIn in
                guard let self, let store else { return }
                self.select(signedIn ? store.libraryAPI : nil, songs: store.songs)
            }
        }
        let api = store.libraryAPI
        select(api, songs: store.songs)
        return api
    }

    private func select(_ api: SubsonicAPI?, songs: [Song]) {
        guard api?.sessionID != sessionID else { return }
        reset(); sessionID = api?.sessionID
        if api != nil { liked = Set(songs.filter { $0.starred != nil }.map(\.id)) }
    }

    private func check(_ api: SubsonicAPI) throws {
        try Task.checkCancellation()
        guard sessionID == api.sessionID, store?.libraryAPI?.sessionID == api.sessionID else { throw CancellationError() }
    }

    // Serialize writes and refreshes in initiation order. Two quick toggles must not both send `star`,
    // and a slow pre-write refresh must not overwrite a newer successful edit.
    private func perform(_ store: MusicStore, _ action: @escaping @MainActor (SubsonicAPI) async throws -> Void) async {
        guard !Task.isCancelled, let api = bind(store) else { return }
        let prior = tail, id = UUID()
        let task = Task {
            await prior?.value
            do {
                try check(api); errorMessage = nil; try await action(api)
            } catch {
                if (try? check(api)) != nil { errorMessage = error.localizedDescription }
            }
            jobs[id] = nil
            if jobs.isEmpty { tail = nil }
        }
        tail = task; jobs[id] = task
        await task.value
    }

    private func loadLikes(_ api: SubsonicAPI) async throws {
        let ids = try await api.likedIDs(); try check(api); liked = ids; loadedLikes = true
    }
    private func loadPlaylists(_ api: SubsonicAPI) async throws {
        let lists = try await api.playlists(); try check(api); playlists = lists
    }

    public func refresh(store: MusicStore) async {
        await perform(store) { api in
            do { try await self.loadPlaylists(api) }
            catch { try self.check(api); self.errorMessage = error.localizedDescription }
            try self.check(api); try await self.loadLikes(api)
        }
    }

    public func toggleLike(_ song: Song, store: MusicStore) async {
        await perform(store) { api in
            if !self.loadedLikes { try await self.loadLikes(api) }
            let remove = self.liked.contains(song.id)
            try await api.write(remove ? .unstar : .star, [("id", song.id)])
            try self.check(api)
            if remove { self.liked.remove(song.id) } else { self.liked.insert(song.id) }
        }
    }

    private func read<T>(_ store: MusicStore, _ action: (SubsonicAPI) async throws -> T) async throws -> T {
        try Task.checkCancellation()
        guard let api = bind(store) else { throw CancellationError() }
        let result: T
        do { result = try await action(api) } catch { try check(api); throw error }
        try check(api); return result
    }

    public func playlistSongs(_ id: String, store: MusicStore) async throws -> [Song] {
        try await read(store) { try await $0.playlistSongs(id) }
    }
    public func lyrics(for song: Song, store: MusicStore) async throws -> [LibraryLyric] {
        try await read(store) { try await $0.lyrics(for: song) }
    }

    private func editPlaylist(_ method: SubsonicAPI.LibraryWrite, _ params: [(String, String)], store: MusicStore) async {
        await perform(store) { api in
            try await api.write(method, params); try self.check(api); try await self.loadPlaylists(api)
        }
    }
    public func createPlaylist(name: String, song: Song? = nil, store: MusicStore) async {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { return }
        var fields = [("name", name)]
        if let song { fields.append(("songId", song.id)) }
        await editPlaylist(.createPlaylist, fields, store: store)
    }
    public func addToPlaylist(_ id: String, song: Song, store: MusicStore) async {
        await editPlaylist(.updatePlaylist, [("playlistId", id), ("songIdToAdd", song.id)], store: store)
    }
    public func renamePlaylist(_ id: String, name: String, store: MusicStore) async {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { return }
        await editPlaylist(.updatePlaylist, [("playlistId", id), ("name", name)], store: store)
    }
    /// Original zero-based entry index, not song ID: a playlist may contain the same recording twice.
    public func removeFromPlaylist(_ id: String, at index: Int, store: MusicStore) async {
        guard index >= 0 else { return }
        await editPlaylist(.updatePlaylist, [("playlistId", id), ("songIndexToRemove", String(index))], store: store)
    }
    public func deletePlaylist(_ id: String, store: MusicStore) async {
        await editPlaylist(.deletePlaylist, [("id", id)], store: store)
    }
}
