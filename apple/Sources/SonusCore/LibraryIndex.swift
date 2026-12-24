import Foundation

/// An album as the library has it: the songs that say they are of it, in the order of its discs.
public struct AlbumGroup: Identifiable, Sendable {
    public enum ID: Hashable, Sendable {
        case server(String)
        /// A server without album ids: the title and the artist.
        case metadata(String, String)
    }
    public let id: ID
    public let title: String
    public let artist: String
    public let cover: Song
    public let tracks: [Song]
    public let year: Int?
}

public struct ArtistGroup: Identifiable, Sendable {
    public let id: String
    public let name: String
    /// By album, the newest first: the order in which the page plays them (rule P4).
    public let tracks: [Song]
    /// The newest first.
    public let albums: [AlbumGroup]
    public let cover: Song?
    public let plays: Int
    /// The one most of the songs have.
    public let genre: String?
}

public extension Song {
    var albumKey: AlbumGroup.ID {
        if let albumId, !albumId.isEmpty { return .server(albumId) }
        return .metadata(album, artist)
    }
    var artistKey: String { artistId.flatMap { $0.isEmpty ? nil : $0 } ?? artist }
    /// Rule N7.
    var isHiRes: Bool { (bitDepth ?? 0) > 16 || (samplingRate ?? 0) > 48_000 }
}

/// The library put in order once, for every page: albums, artists, genres and the rows of the home page.
public struct LibraryIndex: Sendable {
    public struct Genre: Identifiable, Sendable {
        public var id: String { name }
        public let name: String
        public let cover: Song
    }
    public let revision = UUID()
    public let tracks: [Song]
    public let albums: [AlbumGroup]
    public let artists: [ArtistGroup]
    public let recent: [AlbumGroup]
    public let added: [AlbumGroup]
    public let forgotten: [AlbumGroup]
    public let hiRes: [AlbumGroup]
    public let topArtists: [ArtistGroup]
    public let genres: [Genre]
    private let albumPlaces: [AlbumGroup.ID: Int]
    private let artistPlaces: [String: Int]

    public func album(_ id: AlbumGroup.ID) -> AlbumGroup? { albumPlaces[id].map { albums[$0] } }
    /// By id, or by name: some servers name a song's artist without an id.
    public func artist(_ id: String) -> ArtistGroup? { artistPlaces[id].map { artists[$0] } ?? artists.first { $0.name == id } }
    /// Artists of the same genre, those heard most first.
    public func related(to artist: ArtistGroup, most: Int = 8) -> [ArtistGroup] {
        guard let genre = artist.genre else { return [] }
        return Array(artists.filter { $0.id != artist.id && $0.genre == genre }.sorted { $0.plays > $1.plays }.prefix(most))
    }
    public func tracks(ofGenre genre: String) -> [Song] { tracks.filter { Self.genre(of: $0) == genre } }
    private static func genre(of song: Song) -> String { song.genre?.trimmingCharacters(in: .whitespacesAndNewlines) ?? "" }

    public init(songs: [Song], now: Date = Date()) {
        tracks = songs
        let groups = Dictionary(grouping: songs, by: \.albumKey)
        albums = groups.compactMap { id, entries in
            let ordered = entries.sorted { a, b in
                if (a.discNumber ?? 1) != (b.discNumber ?? 1) { return (a.discNumber ?? 1) < (b.discNumber ?? 1) }
                if (a.track ?? Int.max) != (b.track ?? Int.max) { return (a.track ?? Int.max) < (b.track ?? Int.max) }
                return a.title.localizedStandardCompare(b.title) == .orderedAscending
            }
            guard let first = ordered.first else { return nil }
            let artists = Set(ordered.map(\.artist).filter { !$0.isEmpty })
            return AlbumGroup(id: id, title: first.album.isEmpty ? "未知专辑" : first.album,
                              artist: artists.count > 1 ? "多位艺人" : artists.first ?? "未知艺人",
                              cover: ordered.first(where: { $0.coverArt?.isEmpty == false }) ?? first,
                              tracks: ordered, year: ordered.compactMap(\.year).filter { $0 > 0 }.max())
        }.sorted {
            let order = $0.title.localizedStandardCompare($1.title)
            if order == .orderedSame { return $0.artist.localizedStandardCompare($1.artist) == .orderedAscending }
            return order == .orderedAscending
        }

        let byAlbum = Dictionary(uniqueKeysWithValues: albums.map { ($0.id, $0) })
        artists = Dictionary(grouping: songs, by: \.artistKey).map { id, tracks in
            let releases = Set(tracks.map(\.albumKey)).compactMap { byAlbum[$0] }.sorted {
                if ($0.year ?? 0) != ($1.year ?? 0) { return ($0.year ?? 0) > ($1.year ?? 0) }
                return $0.title.localizedStandardCompare($1.title) == .orderedAscending
            }
            let genres = Dictionary(grouping: tracks.map(Self.genre).filter { !$0.isEmpty }) { $0 }
            let genre = genres.max { $0.value.count != $1.value.count ? $0.value.count < $1.value.count : $0.key > $1.key }?.key
            return ArtistGroup(id: id, name: tracks.first(where: { !$0.artist.isEmpty })?.artist ?? "未知艺人",
                               tracks: releases.flatMap { $0.tracks.filter { $0.artistKey == id } }, albums: releases,
                               cover: releases.lazy.map(\.cover).first(where: { $0.coverArt?.isEmpty == false }),
                               plays: tracks.reduce(0) { $0 + max(0, $1.playCount ?? 0) }, genre: genre)
        }.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        topArtists = artists.filter { $0.plays > 0 }.sorted { $0.plays > $1.plays }
        albumPlaces = Dictionary(uniqueKeysWithValues: albums.enumerated().map { ($0.element.id, $0.offset) })
        artistPlaces = Dictionary(uniqueKeysWithValues: artists.enumerated().map { ($0.element.id, $0.offset) })

        // Parse once per library snapshot, not on every playback tick or during comparisons.
        var last: [AlbumGroup.ID: Date] = [:], created: [AlbumGroup.ID: Date] = [:]
        for track in songs {
            let id = track.albumKey
            if let date = ServerTime.date(track.played), date <= now { last[id] = max(last[id] ?? date, date) }
            if let date = ServerTime.date(track.created), date <= now { created[id] = max(created[id] ?? date, date) }
        }
        func dated(_ albums: [AlbumGroup], _ dates: [AlbumGroup.ID: Date]) -> [AlbumGroup] {
            albums.compactMap { album in dates[album.id].map { (album, $0) } }
                .sorted { $0.1 > $1.1 }.map(\.0)
        }
        recent = dated(albums, last)
        added = dated(albums, created)
        // Played once, and not for thirty days (rule N7).
        let cutoff = now.addingTimeInterval(-30 * 86_400)
        forgotten = recent.reversed().filter { last[$0.id].map { $0 < cutoff } == true }
        hiRes = albums.filter { $0.tracks.contains(where: \.isHiRes) }
        let genreTracks = Dictionary(grouping: songs, by: Self.genre)
        let names = genreTracks.keys.filter { !$0.isEmpty }.sorted { a, b in
            let ac = genreTracks[a]?.count ?? 0, bc = genreTracks[b]?.count ?? 0
            return ac != bc ? ac > bc : a.localizedStandardCompare(b) == .orderedAscending
        }
        genres = names.compactMap { name in
            guard let rows = genreTracks[name], let cover = rows.first(where: { $0.coverArt?.isEmpty == false }) ?? rows.first else { return nil }
            return Genre(name: name, cover: cover)
        }
    }
}
