#if os(macOS)
import Combine
import ImageIO
import SwiftUI
import SonusCore

struct AlbumGroup: Identifiable {
    enum ID: Hashable {
        case server(String)
        case metadata(String, String)
    }
    let id: ID
    let title: String
    let artist: String
    let cover: Song
    let tracks: [Song]
}

struct ArtistGroup: Identifiable {
    let id: String
    let name: String
    let tracks: [Song]
    let albums: [AlbumGroup]
    let cover: Song?
    let plays: Int
}

extension Song {
    var desktopAlbumID: AlbumGroup.ID {
        if let albumId, !albumId.isEmpty { return .server(albumId) }
        return .metadata(album, artist)
    }
    var desktopArtistID: String { artistId.flatMap { $0.isEmpty ? nil : $0 } ?? artist }
    var desktopHiRes: Bool { (bitDepth ?? 0) > 16 || (samplingRate ?? 0) > 48_000 }
}

struct LibraryIndex {
    let revision = UUID()
    let tracks: [Song]
    let albums: [AlbumGroup]
    let artists: [ArtistGroup]
    let recent: [AlbumGroup]
    let added: [AlbumGroup]
    let forgotten: [AlbumGroup]
    let hiRes: [AlbumGroup]
    let topArtists: [ArtistGroup]
    let genres: [(name: String, cover: Song)]

    init(songs: [Song], now: Date = Date()) {
        tracks = songs
        let groups = Dictionary(grouping: songs, by: \.desktopAlbumID)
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
                              tracks: ordered)
        }.sorted {
            let order = $0.title.localizedStandardCompare($1.title)
            if order == .orderedSame { return $0.artist.localizedStandardCompare($1.artist) == .orderedAscending }
            return order == .orderedAscending
        }

        let byAlbum = Dictionary(uniqueKeysWithValues: albums.map { ($0.id, $0) })
        artists = Dictionary(grouping: songs, by: \.desktopArtistID).map { id, tracks in
            let releases = Set(tracks.map(\.desktopAlbumID)).compactMap { byAlbum[$0] }.sorted {
                $0.title.localizedStandardCompare($1.title) == .orderedAscending
            }
            return ArtistGroup(id: id, name: tracks.first(where: { !$0.artist.isEmpty })?.artist ?? "未知艺人",
                               tracks: tracks, albums: releases, cover: tracks.first(where: { $0.coverArt?.isEmpty == false }),
                               plays: tracks.reduce(0) { $0 + max(0, $1.playCount ?? 0) })
        }.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        topArtists = artists.filter { $0.plays > 0 }.sorted { $0.plays > $1.plays }

        // Parse once per library snapshot, not on every playback tick or during comparisons.
        let withFraction = ISO8601DateFormatter(), whole = ISO8601DateFormatter()
        withFraction.formatOptions.insert(.withFractionalSeconds)
        func timestamp(_ value: String?) -> Date? {
            guard let value, !value.hasPrefix("0001-01-01") else { return nil } // .NET's empty timestamp
            return withFraction.date(from: value) ?? whole.date(from: value)
        }
        var last: [AlbumGroup.ID: Date] = [:], created: [AlbumGroup.ID: Date] = [:]
        for track in songs {
            let id = track.desktopAlbumID
            if let date = timestamp(track.played), date <= now { last[id] = max(last[id] ?? date, date) }
            if let date = timestamp(track.created), date <= now { created[id] = max(created[id] ?? date, date) }
        }
        func dated(_ albums: [AlbumGroup], _ dates: [AlbumGroup.ID: Date]) -> [AlbumGroup] {
            albums.compactMap { album in dates[album.id].map { (album, $0) } }
                .sorted { $0.1 > $1.1 }.map(\.0)
        }
        recent = dated(albums, last)
        added = dated(albums, created)
        let cutoff = now.addingTimeInterval(-30 * 86_400)
        forgotten = recent.reversed().filter { last[$0.id].map { $0 < cutoff } == true }
        hiRes = albums.filter { $0.tracks.contains(where: \.desktopHiRes) }
        let genreTracks = Dictionary(grouping: songs) { $0.genre?.trimmingCharacters(in: .whitespacesAndNewlines) ?? "" }
        let names = genreTracks.keys.filter { !$0.isEmpty }.sorted { a, b in
            let ac = genreTracks[a]?.count ?? 0, bc = genreTracks[b]?.count ?? 0
            return ac != bc ? ac > bc : a.localizedStandardCompare(b) == .orderedAscending
        }
        genres = names.compactMap { name in
            guard let rows = genreTracks[name], let cover = rows.first(where: { $0.coverArt?.isEmpty == false }) ?? rows.first else { return nil }
            return (name, cover)
        }
    }

}

func playbackTime(_ seconds: Double) -> String {
    guard seconds.isFinite, seconds >= 0, seconds < Double(Int.max) else { return "–:––" }
    let total = Int(seconds)
    if total >= 3600 { return String(format: "%d:%02d:%02d", total / 3600, total / 60 % 60, total % 60) }
    return String(format: "%d:%02d", total / 60, total % 60)
}

@MainActor
final class CoverCache: ObservableObject {
    let images = NSCache<NSString, NSImage>()
    let didLoad = PassthroughSubject<String, Never>()
    private let colors = NSCache<NSString, NSColor>()
    init() { images.totalCostLimit = 32 * 1024 * 1024; colors.countLimit = 256 }

    // Only sample artwork already decoded for a visible sleeve. Page tints never issue cover requests.
    func tint(for id: String?) -> Color? {
        guard let id else { return nil }; let key = id as NSString
        if let color = colors.object(forKey: key) { return Color(nsColor: color) }
        guard let cg = images.object(forKey: key)?.cgImage(forProposedRect: nil, context: nil, hints: nil),
              let space = CGColorSpace(name: CGColorSpace.sRGB) else { return nil }
        var pixel = [UInt8](repeating: 0, count: 4)
        let ok = pixel.withUnsafeMutableBytes { bytes in
            guard let context = CGContext(data: bytes.baseAddress, width: 1, height: 1, bitsPerComponent: 8,
                                          bytesPerRow: 4, space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return false }
            context.interpolationQuality = .high; context.draw(cg, in: CGRect(x: 0, y: 0, width: 1, height: 1)); return true
        }
        guard ok, pixel[3] > 0 else { return nil }
        let alpha = CGFloat(pixel[3])
        let color = NSColor(srgbRed: CGFloat(pixel[0])/alpha, green: CGFloat(pixel[1])/alpha, blue: CGFloat(pixel[2])/alpha, alpha: 1)
        colors.setObject(color, forKey: key); return Color(nsColor: color)
    }
}

struct CoverArt: View {
    let store: MusicStore
    let coverID: String?
    let symbol: String
    @EnvironmentObject private var cache: CoverCache
    @ViewState private var image: NSImage?
    @ViewState private var loadedID: String?

    init(store: MusicStore, song: Song?) { self.init(store: store, coverID: song?.coverArt) }
    init(store: MusicStore, coverID: String?, symbol: String = "opticaldisc") {
        self.store = store; self.coverID = coverID; self.symbol = symbol
    }

    var body: some View {
        GeometryReader { proxy in
            ZStack {
                LinearGradient(colors: [Brand.graphite, Brand.ink], startPoint: .topLeading, endPoint: .bottomTrailing)
                Image(systemName: symbol).resizable().scaledToFit().padding(proxy.size.width * 0.26)
                    .foregroundStyle(Brand.gold.opacity(0.7))
                if let image, loadedID == coverID {
                    Image(nsImage: image).resizable().scaledToFill()
                }
            }.frame(width: proxy.size.width, height: proxy.size.height).clipped()
        }
        .aspectRatio(1, contentMode: .fit)
        .clipShape(RoundedRectangle(cornerRadius: 6))
        .accessibilityHidden(true)
        .task(id: coverID) { await load() }
    }

    @MainActor private func load() async {
        image = nil
        guard let id = coverID, !id.isEmpty else { return }
        loadedID = id
        if let cached = cache.images.object(forKey: id as NSString) { image = cached; return }
        guard let url = store.coverURL(id: id) else { return }
        do {
            let data = try await SubsonicAPI.artworkData(from: url)
            guard !Task.isCancelled,
                  let source = CGImageSourceCreateWithData(data as CFData, nil) else { return }
            let options: [CFString: Any] = [kCGImageSourceCreateThumbnailFromImageAlways: true,
                                            kCGImageSourceCreateThumbnailWithTransform: true,
                                            kCGImageSourceThumbnailMaxPixelSize: 480]
            guard let thumbnail = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else { return }
            let artwork = NSImage(cgImage: thumbnail, size: .zero)
            cache.images.setObject(artwork, forKey: id as NSString, cost: thumbnail.bytesPerRow * thumbnail.height)
            image = artwork; cache.didLoad.send(id)
        } catch { /* Missing covers and cancelled requests use the record sleeve. */ }
    }
}
#endif
