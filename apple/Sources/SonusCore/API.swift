import Foundation

public struct Song: Codable, Hashable, Identifiable, Sendable {
    public let id, title, artist, album: String
    public let albumId, coverArt: String?
    public let duration: Double
    public let track, discNumber: Int?
    public let suffix: String?
    public let artistId, created, genre, path: String?
    public let bitDepth, samplingRate, bitRate, year, size: Int?
    public let replayGain: ReplayGainInfo?
    /// The user's own marks: they change while the library stays (`getSonusMarks`).
    public internal(set) var played, starred: String?
    public internal(set) var playCount: Int?

    public init(id: String, title: String, artist: String = "", album: String = "", albumId: String? = nil,
                coverArt: String? = nil, duration: Double = 0, track: Int? = nil, discNumber: Int? = nil, suffix: String? = nil,
                artistId: String? = nil, playCount: Int? = nil, played: String? = nil, created: String? = nil,
                bitDepth: Int? = nil, samplingRate: Int? = nil, genre: String? = nil, starred: String? = nil, path: String? = nil,
                bitRate: Int? = nil, replayGain: ReplayGainInfo? = nil, year: Int? = nil, size: Int? = nil) {
        self.id = id
        self.title = title
        self.artist = artist
        self.album = album
        self.albumId = albumId
        self.coverArt = coverArt
        self.duration = duration
        self.track = track
        self.discNumber = discNumber
        self.suffix = suffix
        self.artistId = artistId; self.playCount = playCount; self.played = played; self.created = created
        self.bitDepth = bitDepth; self.samplingRate = samplingRate; self.genre = genre; self.starred = starred; self.path = path
        self.bitRate = bitRate; self.replayGain = replayGain; self.year = year; self.size = size
    }

    public init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: CodingKeys.self)
        id = try fields.decode(String.self, forKey: .id)
        title = try fields.decodeIfPresent(String.self, forKey: .title) ?? id
        artist = try fields.decodeIfPresent(String.self, forKey: .artist) ?? ""
        album = try fields.decodeIfPresent(String.self, forKey: .album) ?? ""
        albumId = try fields.decodeIfPresent(String.self, forKey: .albumId)
        coverArt = try fields.decodeIfPresent(String.self, forKey: .coverArt)
        duration = max(0, try fields.decodeIfPresent(Double.self, forKey: .duration) ?? 0)
        track = try fields.decodeIfPresent(Int.self, forKey: .track)
        discNumber = try fields.decodeIfPresent(Int.self, forKey: .discNumber)
        suffix = try fields.decodeIfPresent(String.self, forKey: .suffix)
        // Missing or vendor-specific metadata must not discard an otherwise playable song.
        func text(_ key: CodingKeys) -> String? { try? fields.decode(String.self, forKey: key) }
        func integer(_ key: CodingKeys) -> Int? { (try? fields.decode(Int.self, forKey: key)) ?? text(key).flatMap(Int.init) }
        artistId = text(.artistId); played = text(.played); created = text(.created); genre = text(.genre); starred = text(.starred); path = text(.path)
        playCount = integer(.playCount); bitDepth = integer(.bitDepth); samplingRate = integer(.samplingRate); bitRate = integer(.bitRate)
        year = integer(.year); size = integer(.size)
        replayGain = try? fields.decode(ReplayGainInfo.self, forKey: .replayGain)
    }
}

enum APIError: Error, LocalizedError, Equatable {
    case invalidServer, invalidLogin, invalidResponse, invalidPosition
    case http(Int), subsonic(Int)

    /// The server knows who asks, and does not let them in (any more).
    var refusesLogin: Bool { if case .subsonic(let code) = self { return (40...44).contains(code) } else { return false } }

    var errorDescription: String? {
        switch self {
        case .invalidServer: return "请输入有效的 HTTP 或 HTTPS 服务器地址（不要包含登录信息、查询参数或片段）。"
        case .invalidLogin: return "登录信息不完整。"
        case .invalidResponse: return "服务器没有返回有效的 Subsonic 响应。"
        case .invalidPosition: return "队列中的播放位置无效。"
        case .http(let code): return "服务器返回了 HTTP \(code)。"
        case .subsonic(40): return "用户名或密码不正确。"
        case .subsonic(41...44): return "服务器不接受保存的登录信息，请重新登录。"
        case .subsonic(50): return "服务器不允许这个操作。"
        case .subsonic(70): return "服务器上没有找到它。"
        case .subsonic(let code): return "服务器拒绝了请求（\(code)）。"
        }
    }
}

/// HTTP requests may contain a reusable credential in their URL or form body.
/// Never follow a redirect to a different origin, with userinfo, or as a different method.
final class AuthenticatedRedirects: NSObject, URLSessionTaskDelegate {
    static func allowed(from source: URL, to target: URL) -> Bool {
        guard let scheme = source.scheme?.lowercased(), ["http", "https"].contains(scheme),
              target.scheme?.lowercased() == scheme, let host = source.host?.lowercased(), !host.isEmpty,
              target.host?.lowercased() == host, target.user == nil, target.password == nil else { return false }
        let port = scheme == "https" ? 443 : 80
        return (source.port ?? port) == (target.port ?? port)
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        guard let original = task.originalRequest, let source = original.url, let target = request.url,
              original.httpMethod == request.httpMethod, Self.allowed(from: source, to: target) else {
            completionHandler(nil)
            return
        }
        completionHandler(request)
    }
}

private struct Envelope: Decodable {
    enum CodingKeys: String, CodingKey { case response = "subsonic-response" }
    let response: Reply
}

private struct Reply: Decodable {
    struct Failure: Decodable { let code: Int }
    struct Named: Decodable { let id: String }
    struct Search: Decodable { let song: [Song]?; let album, artist: [Named]? }
    struct Scan: Decodable { let count: Int? }
    struct Songs: Decodable { let song: [Song]? }
    struct Artist: Decodable { let biography, lastFmUrl: String? }
    struct Extension: Decodable, Sendable { let name: String; let versions: [Int]? }
    struct Queue: Decodable {
        struct Entry: Decodable { let id: String }
        let entry: [Entry]?
        let current: String?
        let position: Double?
    }
    let status: String
    let error: Failure?
    let searchResult3: Search?
    let openSubsonicExtensions: [Extension]?
    struct Catalog: Decodable { let enabled: Bool; let songs: [SongRenditions] }
    let sonusRenditions: Catalog?
    let playQueue: Queue?
    struct Playlists: Decodable { let playlist: [LibraryPlaylist]? }
    struct Playlist: Decodable { let id: String?; let entry: [Song]? }
    struct Starred: Decodable {
        struct Track: Decodable { let id: String; let starred: String? }
        let song: [Track]?
    }
    struct LyricsList: Decodable { let structuredLyrics: [StructuredLyrics]? }
    struct Lyrics: Decodable { let value: String? }
    let playlists: Playlists?, playlist: Playlist?, starred2: Starred?, lyricsList: LyricsList?, lyrics: Lyrics?
    let song: Song?, scanStatus: Scan?, sonusMarks: SonusMarks?, similarSongs2: Songs?, artistInfo2: Artist?
}

private actor Capabilities {
    private var known: [Reply.Extension]?

    private var loading: Task<[Reply.Extension], Error>?

    func get(fetch: @escaping @Sendable () async throws -> [Reply.Extension]) async throws -> [Reply.Extension] {
        if let known { return known }
        if let loading { return try await loading.value }
        let task = Task { try await fetch() }
        loading = task
        defer { loading = nil }
        let result = try await task.value
        known = result
        return result
    }
}

public struct SubsonicAPI: Sendable {
    public let login: Login
    /// Identifies this login session without comparing or exposing its credentials.
    let sessionID = UUID()
    typealias Transport = @Sendable (URLRequest) async throws -> (Data, URLResponse)
    private let transport: Transport
    private let capabilities = Capabilities()
    private let qualityCache = QualityCache()

    /// Use for authenticated cover and Connect requests too; the shared system session lacks our redirect policy.
    public static let authenticatedSession: URLSession = {
        let config = URLSessionConfiguration.ephemeral
        config.urlCache = nil
        config.urlCredentialStorage = nil
        config.httpShouldSetCookies = false
        return URLSession(configuration: config, delegate: AuthenticatedRedirects(), delegateQueue: nil)
    }()

    private static let network: Transport = { request in
        do { return try await authenticatedSession.data(for: request) }
        catch let error as URLError {
            // Do not surface the failing URL (which includes the token) in errors or logs.
            throw URLError(error.code)
        }
    }

    public init(login: Login) { self.init(login: login, transport: Self.network) }

    init(login: Login, transport: @escaping Transport) {
        self.login = login
        self.transport = transport
    }

    public static func signIn(server: String, user: String, password: String) async throws -> SubsonicAPI {
        try await signIn(server: server, user: user, password: password, transport: network)
    }

    static func signIn(server: String, user: String, password: String, transport: @escaping Transport) async throws -> SubsonicAPI {
        let login = try Login(server: server, user: user, password: password)
        let api = SubsonicAPI(login: login, transport: transport)
        _ = try await api.call("ping")
        return api
    }

    public func songs() async throws -> [Song] {
        var songs: [Song] = [], seen = Set<String>(), offset = 0
        while true {
            let reply = try await call("search3", [("query", ""), ("artistCount", "0"), ("albumCount", "0"),
                                                   ("songCount", "500"), ("songOffset", String(offset))])
            let page = reply.searchResult3?.song ?? []
            // A server can cap the page size, or ignore songOffset. Advance by what it actually sent.
            let newSongs = page.filter { seen.insert($0.id).inserted }
            guard !newSongs.isEmpty else { return songs }
            songs += newSongs
            offset += page.count
        }
    }

    /// Whether the server is there: it gives a Subsonic answer, be it a refusal. A timeout, a broken body or an error of a
    /// proxy is none.
    func answers() async -> Bool {
        do { _ = try await call("ping", timeout: 5); return true }
        catch APIError.subsonic { return true }
        catch { return false }
    }

    /// A song added since the library was read.
    func song(_ id: String) async throws -> Song {
        guard let song = try await call("getSong", [("id", id)]).song else { throw APIError.subsonic(70) }
        return song
    }

    /// How many songs the server has; nil when it does not say.
    func songCount() async throws -> Int? { try await call("getScanStatus", timeout: 10).scanStatus?.count }

    /// What the user likes and played, changed since `since` (docs/protocol/connect.md, Marks).
    func marks(since: String?) async throws -> SonusMarks {
        guard let marks = try await call("getSonusMarks", since.map { [("since", $0)] } ?? []).sonusMarks else { throw APIError.invalidResponse }
        return marks
    }

    public func coverURL(id: String) -> URL { url("getCoverArt", [("id", id), ("size", "600"), ("sonusMirror", "1")]) }

    private static let nativeSourceFormats: Set<String> = ["mp3", "aac", "m4a", "mp4", "alac", "flac", "wav", "aif", "aiff", "caf"]

    public func streamURL(for song: Song) -> URL {
        let format = Self.nativeSourceFormats.contains(song.suffix?.lowercased() ?? "") ? [("format", "raw")] : [("format", "mp3"), ("maxBitRate", "320")]
        return url("stream", [("id", song.id), ("sonusMirror", "1")] + format)
    }

    public func supportsRenditions() async throws -> Bool {
        try await extensions().contains { $0.name == "sonusRenditions" && $0.versions?.contains(1) == true }
    }

    private func renditionLookup(for id: String) async -> RenditionLookup? {
        guard (try? await supportsRenditions()) == true else { return nil }
        let result = await qualityCache.get(id: id) {
            guard let catalog = try await call("getSonusRenditions", [("id", id)], timeout: 5).sonusRenditions else { throw APIError.invalidResponse }
            return RenditionLookup(enabled: catalog.enabled, song: catalog.enabled ? catalog.songs.first { $0.id == id } : nil)
        }
        // Metadata is optional: an advertised server still negotiates tiers when just the catalog fetch fails.
        return result ?? RenditionLookup(enabled: true, song: nil)
    }

    /// Prime the same session-scoped, bounded cache used by prepareStream (e.g. for the next queue entry).
    @discardableResult public func prefetchRenditions(for song: Song) async -> SongRenditions? {
        await renditionLookup(for: song.id)?.song
    }

    /// Discover server capabilities and fetch this song's catalog; never opens or HEADs the stream itself.
    public func prepareStream(for song: Song, preferences: QualityPreferences = .init(), metered: Bool = false,
                              downshift: Int = 0) async -> StreamPlan {
        let lookup = await renditionLookup(for: song.id)
        return streamPlan(song: song, preferences: preferences, metered: metered, downshift: downshift, lookup: lookup)
    }

    /// No networking or assumed extensions. Uses ReplayGain tags already present in the song.
    public func fallbackStream(for song: Song, preferences: QualityPreferences = .init(), metered: Bool = false,
                               downshift: Int = 0) -> StreamPlan {
        streamPlan(song: song, preferences: preferences, metered: metered, downshift: downshift, lookup: nil)
    }

    private func streamPlan(song: Song, preferences: QualityPreferences, metered: Bool, downshift: Int, lookup: RenditionLookup?) -> StreamPlan {
        let desired = preferences.tier(metered: metered, downshift: downshift)
        let source = (lookup?.song?.sourceFormat ?? song.suffix ?? "").trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        // Ogg decoding varies by OS. Try it, don't reject it based solely on a suffix or a requested tier.
        let trySource = Self.nativeSourceFormats.contains(source) || ["opus", "ogg", "oga"].contains(source)
        let tier = lookup?.enabled == true && (desired != "original" || trySource) ? desired : nil
        let limit = ["normal": "96", "high": "160", "veryHigh": "256"][tier ?? ""] ?? "320"
        let id = [("id", song.id)]
        let mp3 = [("format", "mp3"), ("maxBitRate", limit)]
        var params = id
        if let tier { params.append(("sonusQuality", tier)) }
        if !trySource { params += mp3 }
        else if tier == nil { params.append(("format", "raw")) }
        params.append(("sonusMirror", "1"))
        return StreamPlan(url: url("stream", params), mp3URL: (!trySource && tier == nil) ? nil : url("stream", id + mp3 + [("sonusMirror", "0")]),
                          song: song, requestedTier: tier, metadata: lookup?.song, gain: preferences.gain(for: song, metadata: lookup?.song))
    }

    public func supportsConnectV2() async throws -> Bool {
        try await extensions().contains { $0.name == "sonusConnect" && $0.versions?.contains(2) == true }
    }

    public var connectURL: URL { url("connect", [("protocol", "2")], websocket: true) }

    /// Queue positions in the public API are seconds; Subsonic stores milliseconds.
    public func savedQueue() async throws -> (ids: [String], current: String, position: Double)? {
        guard let queue = try await call("getPlayQueue").playQueue,
              let ids = queue.entry?.map(\.id), let current = queue.current, ids.contains(current) else { return nil }
        return (ids, current, max(0, queue.position ?? 0) / 1000)
    }

    public func saveQueue(ids: [String], current: String, position: Double) async throws {
        let milliseconds = (position * 1000).rounded()
        guard position.isFinite, let ms = Int64(exactly: max(0, milliseconds)) else { throw APIError.invalidPosition }
        let form = try await extensions().contains { $0.name == "formPost" }
        _ = try await call("savePlayQueue", ids.map { ("id", $0) } + [("current", current), ("position", String(ms))], form: form)
    }

    /// `at`: when the play began, for one that is reported later.
    public func scrobble(id: String, submission: Bool, at: Date? = nil) async throws {
        let form = try await extensions().contains { $0.name == "formPost" }
        let time = at.map { [("time", String(Int64($0.timeIntervalSince1970 * 1000)))] } ?? []
        _ = try await call("scrobble", [("id", id), ("submission", String(submission))] + time, form: form)
    }

    /// The server's search (rule L3), in its order: songs whole, albums and artists by id.
    public func search(_ query: String) async throws -> LibrarySearch {
        let found = try await call("search3", [("query", query), ("songCount", "200"), ("albumCount", "60"), ("artistCount", "30")]).searchResult3
        return LibrarySearch(songs: found?.song ?? [], albums: found?.album?.map(\.id) ?? [], artists: found?.artist?.map(\.id) ?? [])
    }

    /// Songs like this one, as the server knows them; none when it does not.
    func similar(to id: String) async throws -> [Song] {
        do { return try await call("getSimilarSongs2", [("id", id), ("count", "50")]).similarSongs2?.song ?? [] }
        catch APIError.subsonic, APIError.http(404), APIError.http(501) { return [] }
    }

    /// What is written about an artist, without the markup; nil when nothing is.
    func biography(of artistID: String) async throws -> ArtistBiography? {
        do {
            let info = try await call("getArtistInfo2", [("id", artistID)]).artistInfo2
            return ArtistBiography(markup: info?.biography ?? "", link: info?.lastFmUrl)
        } catch APIError.subsonic, APIError.http(404), APIError.http(501) { return nil }
    }

    /// Whether smart playlists can be made and changed on the server's web page.
    func hasSmartPlaylists() async throws -> Bool { try await extensions().contains { $0.name == "sonusSmartPlaylists" } }

    func playlists() async throws -> [LibraryPlaylist] { try await call("getPlaylists").playlists?.playlist ?? [] }
    /// The liked songs, and since when.
    func likes() async throws -> [String: String] {
        let songs = try await call("getStarred2").starred2?.song ?? []
        return Dictionary(songs.map { ($0.id, $0.starred ?? "") }, uniquingKeysWith: { first, _ in first })
    }
    func playlistSongs(_ id: String) async throws -> [Song] {
        guard let playlist = try await call("getPlaylist", [("id", id)]).playlist else { throw APIError.invalidResponse }
        return playlist.entry ?? []
    }

    enum LibraryWrite: String { case star, unstar, createPlaylist, updatePlaylist, deletePlaylist }
    /// Answers the id of a new playlist, where the server says it.
    @discardableResult func write(_ method: LibraryWrite, _ params: [(String, String)]) async throws -> String? {
        let form = try await extensions().contains { $0.name == "formPost" }
        try Task.checkCancellation()
        return try await call(method.rawValue, params, form: form).playlist?.id
    }

    func lyrics(for song: Song) async throws -> [LibraryLyric] {
        if try await extensions().contains(where: { $0.name == "songLyrics" }) {
            do {
                let options = try await call("getLyricsBySongId", [("id", song.id)]).lyricsList?.structuredLyrics ?? []
                let usable = options.filter { $0.line?.contains(where: { !$0.value.isEmpty }) == true }
                if let pick = usable.first(where: { $0.synced == true }) ?? usable.first { return pick.lines }
            } catch APIError.http(404), APIError.http(405), APIError.http(501), APIError.subsonic(0), APIError.subsonic(70), APIError.invalidResponse {
                // Some servers advertise the extension but only implement legacy lyrics for this track.
            }
        }
        try Task.checkCancellation()
        let value = try await call("getLyrics", [("artist", song.artist), ("title", song.title)]).lyrics?.value
        return LibraryLyric.parse(value ?? "")
    }

    private func extensions() async throws -> [Reply.Extension] {
        try await capabilities.get {
            do { return try await call("getOpenSubsonicExtensions", timeout: 5).openSubsonicExtensions ?? [] }
            catch APIError.http(404), APIError.http(405), APIError.http(501), APIError.subsonic(0), APIError.subsonic(70) {
                return [] // A plain Subsonic server without this OpenSubsonic method.
            }
        }
    }

    private typealias Parameters = [(String, String)]

    private func encoded(_ extra: Parameters) -> String {
        let auth = login.apiKey.map { [("apiKey", $0)] } ?? [("u", login.user), ("t", login.token), ("s", login.salt)]
        let client = [("v", "1.16.1"), ("c", "SonusApple"), ("f", "json")]
        // Unlike URLQueryItem's default, escape '+' (form parsers treat a literal '+' as a space).
        let safe = CharacterSet(charactersIn: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~")
        return (auth + client + extra).map { key, value in
            key + "=" + value.addingPercentEncoding(withAllowedCharacters: safe)!
        }.joined(separator: "&")
    }

    private func endpoint(_ method: String, query: String? = nil, websocket: Bool = false) -> URL {
        // Login validates the absolute base once, and method names are constants, never user input.
        var parts = URLComponents(url: login.baseURL, resolvingAgainstBaseURL: false)!
        parts.percentEncodedPath += "/rest/\(method).view"
        if websocket { parts.scheme = parts.scheme == "https" ? "wss" : "ws" }
        parts.percentEncodedQuery = query
        return parts.url!
    }

    private func url(_ method: String, _ extra: Parameters, websocket: Bool = false) -> URL {
        endpoint(method, query: encoded(extra), websocket: websocket)
    }

    private func call(_ method: String, _ extra: Parameters = [], form: Bool = false, timeout: TimeInterval? = nil) async throws -> Reply {
        let params = encoded(extra)
        var request = URLRequest(url: endpoint(method, query: form ? nil : params))
        if let timeout { request.timeoutInterval = timeout }
        if form {
            request.httpMethod = "POST"
            request.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
            request.httpBody = Data(params.utf8)
        }
        let (data, response) = try await transport(request)
        guard let http = response as? HTTPURLResponse else { throw APIError.invalidResponse }
        guard (200..<300).contains(http.statusCode) else { throw APIError.http(http.statusCode) }
        guard let body = try? JSONDecoder().decode(Envelope.self, from: data).response else { throw APIError.invalidResponse }
        guard body.status == "ok" else { throw APIError.subsonic(body.error?.code ?? 0) }
        return body
    }
}
