import Combine
import Foundation

public struct LibraryPlaylist: Decodable, Hashable, Identifiable, Sendable {
    public let id, name, owner: String
    public let songCount: Int
    public let readonly: Bool
    public let coverArt: String?
    /// When it last changed, as the server says it.
    public let changed: String?
    /// Filled by rules (rule L9): its songs are good for a while.
    public let isSmart: Bool

    public init(id: String, name: String, owner: String, songCount: Int, coverArt: String? = nil, readonly: Bool = false,
                changed: String? = nil, isSmart: Bool = false) {
        self.readonly = readonly; self.changed = changed; self.isSmart = isSmart
        self.id = id; self.name = name; self.owner = owner; self.songCount = songCount; self.coverArt = coverArt
    }

    private enum CodingKeys: String, CodingKey { case id, name, owner, songCount, coverArt, readonly, changed, validUntil }
    public init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: CodingKeys.self)
        id = try fields.decode(String.self, forKey: .id)
        name = try fields.decodeIfPresent(String.self, forKey: .name) ?? id
        owner = try fields.decodeIfPresent(String.self, forKey: .owner) ?? ""
        readonly = try fields.decodeIfPresent(Bool.self, forKey: .readonly) ?? false
        songCount = try fields.decodeIfPresent(Int.self, forKey: .songCount) ?? 0
        coverArt = try fields.decodeIfPresent(String.self, forKey: .coverArt)
        changed = try? fields.decodeIfPresent(String.self, forKey: .changed)
        isSmart = ((try? fields.decodeIfPresent(String.self, forKey: .validUntil)) ?? nil)?.isEmpty == false
    }
}

/// What the server found, in its order.
public struct LibrarySearch: Equatable, Sendable {
    public let songs: [Song]
    /// Ids.
    public let albums, artists: [String]
}

public struct ArtistBiography: Equatable, Sendable {
    public let text: String
    /// Where the rest of it is.
    public let link: URL?

    /// Nil when there is nothing to read.
    init?(markup: String, link: String?) {
        var text = markup
        for (pattern, by) in [(#"(?s)<a\b[^>]*>.*?</a>\.?"#, ""), (#"<[^>]+>"#, ""), ("&quot;", "\""), ("&#39;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")] {
            text = text.replacingOccurrences(of: pattern, with: by, options: [.regularExpression, .caseInsensitive])
        }
        text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return nil }
        self.text = text
        self.link = link.flatMap { URL(string: $0) }.flatMap { ["http", "https"].contains($0.scheme?.lowercased() ?? "") ? $0 : nil }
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
    /// The liked songs, as the store has them (Likes.swift).
    @Published public private(set) var liked: Set<String> = []
    @Published private var smartPlaylists = false

    private weak var store: MusicStore?
    private var loginChanges: AnyCancellable?, likeChanges: AnyCancellable?
    private var sessionID: UUID?
    private var tail: Task<Void, Never>?
    /// What is under way or waits → how to call it off.
    private var jobs: [UUID: () -> Void] = [:]

    public init() {}

    private func reset() {
        for cancel in jobs.values { cancel() }; jobs.removeAll(); tail = nil
        sessionID = nil; playlists = []
    }

    private func bind(_ store: MusicStore) -> SubsonicAPI? {
        if self.store !== store {
            loginChanges?.cancel(); reset(); self.store = store
            loginChanges = store.$signedIn.sink { [weak self, weak store] signedIn in
                guard let self, let store else { return }
                self.select(signedIn ? store.libraryAPI : nil)
            }
            likeChanges = store.$likes.sink { [weak self] likes in
                let liked = Set(likes.keys)
                if let self, self.liked != liked { self.liked = liked }
            }
        }
        let api = store.libraryAPI
        select(api)
        return api
    }

    private func select(_ api: SubsonicAPI?) {
        guard api?.sessionID != sessionID else { return }
        reset(); sessionID = api?.sessionID
    }

    private func check(_ api: SubsonicAPI) throws {
        try Task.checkCancellation()
        guard sessionID == api.sessionID, store?.libraryAPI?.sessionID == api.sessionID else { throw CancellationError() }
    }

    // Serialize writes and refreshes in initiation order: a slow pre-write refresh must not overwrite a newer successful edit.
    /// Nil: it was not done. What went wrong is said here, unless nobody asked for it.
    @discardableResult private func perform<T: Sendable>(_ store: MusicStore, quietly: Bool = false,
                                                         _ action: @escaping @MainActor (SubsonicAPI) async throws -> T) async -> T? {
        guard !Task.isCancelled, let api = bind(store) else { return nil }
        let prior = tail, id = UUID()
        let task = Task { () -> T? in
            await prior?.value
            defer {
                jobs[id] = nil
                if jobs.isEmpty { tail = nil }
            }
            do {
                try check(api)
                return try await action(api)
            } catch {
                if !quietly, (try? check(api)) != nil { store.notices.say(error) }
                return nil
            }
        }
        tail = Task { _ = await task.value }; jobs[id] = { task.cancel() }
        return await task.value
    }

    private func loadPlaylists(_ api: SubsonicAPI) async throws {
        let lists = try await api.playlists(); try check(api)
        if playlists != lists { playlists = lists }
        let smart = try await api.hasSmartPlaylists(); try check(api)
        if smartPlaylists != smart { smartPlaylists = smart }
    }

    /// The playlists, and what the user liked and played on other devices.
    public func refresh(store: MusicStore, quietly: Bool = false) async {
        await perform(store, quietly: quietly) { api in
            try await self.loadPlaylists(api)
            try await store.refreshMarks()
        }
    }

    public func toggleLike(_ song: Song, store: MusicStore) async {
        guard bind(store) != nil else { return }
        await store.setLiked(song, store.likes[song.id] == nil)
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

    public func search(_ query: String, store: MusicStore) async throws -> LibrarySearch {
        let found = try await read(store) { try await $0.search(query) }
        store.learn(found.songs)
        return found
    }
    public func biography(of artistID: String, store: MusicStore) async throws -> ArtistBiography? {
        try await read(store) { try await $0.biography(of: artistID) }
    }

    // MARK: Playlists

    /// Whether the user may change it here. A smart playlist's songs are its rules', but its name is the user's.
    public func owns(_ list: LibraryPlaylist) -> Bool { !list.owner.isEmpty && list.owner == store?.libraryAPI?.login.user }
    public func canEdit(_ list: LibraryPlaylist) -> Bool { owns(list) && !list.readonly && !list.isSmart }
    /// Those a song can be added to.
    public var editable: [LibraryPlaylist] { playlists.filter(canEdit) }
    public static let longestName = 80

    /// The server's web page, where smart playlists are made and changed (rule L9); nil: this server has no such page.
    public func smartPlaylistPage(_ list: LibraryPlaylist? = nil, store: MusicStore) -> URL? {
        guard smartPlaylists, let base = store.libraryAPI?.login.baseURL else { return nil }
        let id = (list?.id ?? "new").addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? "new"
        return URL(string: base.absoluteString + "/#/smart/" + id)
    }

    /// A new playlist, named by its number and to be renamed (rule L5), with these songs in it. Nil: it was not made.
    public func createPlaylist(with songs: [Song] = [], store: MusicStore) async -> LibraryPlaylist? {
        await createPlaylist(name: "我的歌单 #\(playlists.filter(owns).count + 1)", with: songs, store: store)
    }
    @discardableResult public func createPlaylist(name: String, with songs: [Song] = [], store: MusicStore) async -> LibraryPlaylist? {
        let name = Self.cut(name)
        guard !name.isEmpty else { return nil }
        let made = await perform(store) { api -> LibraryPlaylist? in
            let before = Set(self.playlists.map(\.id))
            let id = try await api.write(.createPlaylist, [("name", name)] + songs.map { ("songId", $0.id) }); try self.check(api)
            try await self.loadPlaylists(api)
            // (An older server answers without the playlist.)
            return self.playlists.first { id == nil ? $0.name == name && !before.contains($0.id) : $0.id == id }
        }
        return made ?? nil
    }
    private static func cut(_ name: String) -> String { String(name.trimmingCharacters(in: .whitespacesAndNewlines).prefix(longestName)) }

    /// Adds songs. Those the playlist holds already are not added again unasked: that is said, and offered (rule D4).
    public func add(_ songs: [Song], to list: LibraryPlaylist, store: MusicStore) async {
        await perform(store) { api in
            let held = Set(try await api.playlistSongs(list.id).map(\.id)); try self.check(api)
            var seen = Set<String>()
            let ids = songs.map(\.id).filter { seen.insert($0).inserted }
            let fresh = ids.filter { !held.contains($0) }, again = ids.filter(held.contains)
            if !fresh.isEmpty { try await self.append(fresh, to: list, api) }
            if again.isEmpty { store.notices.say("已将 \(fresh.count) 首加入“\(list.name)”", .done); return }
            let there = again.count > 1 ? "这 \(again.count) 首已经在“\(list.name)”里了" : "已经在“\(list.name)”里了"
            let text = fresh.isEmpty ? there : "已将 \(fresh.count) 首加入“\(list.name)”，另外 \(again.count) 首已经在里面"
            store.notices.say(text, action: "仍要添加") { [weak self, weak store] in
                guard let self, let store else { return }
                Task {
                    await self.perform(store) { api in
                        try await self.append(again, to: list, api)
                        store.notices.say("已将 \(again.count) 首加入“\(list.name)”", .done)
                    }
                }
            }
        }
    }
    private func append(_ ids: [String], to list: LibraryPlaylist, _ api: SubsonicAPI) async throws {
        try await api.write(.updatePlaylist, [("playlistId", list.id)] + ids.map { ("songIdToAdd", $0) }); try check(api)
        try await loadPlaylists(api)
    }

    public func renamePlaylist(_ id: String, name: String, store: MusicStore) async {
        let name = Self.cut(name)
        guard !name.isEmpty else { return }
        await perform(store) { api in
            try await api.write(.updatePlaylist, [("playlistId", id), ("name", name)]); try self.check(api)
            try await self.loadPlaylists(api)
        }
    }

    /// Takes out the song at a place of the list as it is on the screen: that very copy of it (rule D4), and it can be put
    /// back. Answers the songs there are now; nil: nothing was done, and the page is behind.
    @discardableResult public func remove(at index: Int, of shown: [Song], from list: LibraryPlaylist, store: MusicStore) async -> [Song]? {
        guard shown.indices.contains(index) else { return nil }
        let song = shown[index]
        let rest = await perform(store) { api -> [Song] in
            var songs = try await api.playlistSongs(list.id); try self.check(api)
            // (What else changed since does not matter.)
            guard songs.indices.contains(index), songs[index].id == song.id else { throw try await self.behind(list, api) }
            try await api.write(.updatePlaylist, [("playlistId", list.id), ("songIndexToRemove", String(index))]); try self.check(api)
            songs.remove(at: index)
            try? await self.loadPlaylists(api)
            return songs
        }
        guard let rest else { return nil }
        store.notices.say("已移除“\(song.title)”", action: "撤销") { [weak self, weak store] in
            guard let self, let store else { return }
            Task { await self.putBack(song, at: index, in: list, store: store) }
        }
        return rest
    }
    /// Undo: the song comes back to its place in the list as it is by now, whatever has changed since.
    private func putBack(_ song: Song, at index: Int, in list: LibraryPlaylist, store: MusicStore) async {
        await perform(store) { api in
            var songs = try await api.playlistSongs(list.id); try self.check(api)
            songs.insert(song, at: min(index, songs.count))
            try await self.write(songs, to: list, api)
        }
    }
    private func write(_ songs: [Song], to list: LibraryPlaylist, _ api: SubsonicAPI) async throws {
        try await api.write(.createPlaylist, [("playlistId", list.id)] + songs.map { ("songId", $0.id) }); try check(api)
        try? await loadPlaylists(api)
    }
    /// The page shows the list as it was: read again, and what to say of it.
    private func behind(_ list: LibraryPlaylist, _ api: SubsonicAPI) async throws -> ConnectFailure {
        try await loadPlaylists(api)
        return ConnectFailure(code: "changed", message: "“\(list.name)”已经变了，请再试一次。")
    }
    /// Moves the song at `index` before the one at `target` (the count: to the end), as the list is on the screen.
    public func move(from index: Int, to target: Int, of shown: [Song], in list: LibraryPlaylist, store: MusicStore) async -> [Song]? {
        guard shown.indices.contains(index), (0...shown.count).contains(target), target != index, target != index + 1 else { return nil }
        var moved = shown
        let song = moved.remove(at: index)
        moved.insert(song, at: target > index ? target - 1 : target)
        // Places are those of the list as it was shown: when it is another one by now, nothing is changed.
        let done: Void? = await perform(store) { [moved] api in
            let now = try await api.playlistSongs(list.id); try self.check(api)
            guard now.map(\.id) == shown.map(\.id) else { throw try await self.behind(list, api) }
            try await self.write(moved, to: list, api)
        }
        return done == nil ? nil : moved
    }

    @discardableResult public func deletePlaylist(_ id: String, store: MusicStore) async -> Bool {
        let done: Void? = await perform(store) { api in
            try await api.write(.deletePlaylist, [("id", id)]); try self.check(api); try await self.loadPlaylists(api)
        }
        return done != nil
    }
}
