#if os(macOS)
import Combine
import ImageIO
import SwiftUI
import SonusCore

func playbackTime(_ seconds: Double) -> String { Words.time(seconds) }

extension Song { var desktopHiRes: Bool { isHiRes } }

/// How much of a cover is kept, in pixels: a row shows it at up to 88 points, and a card's takes seven times the memory.
enum CoverSize: Hashable {
    case row, card
    var pixels: Int { self == .row ? 176 : 480 }
}

/// The covers that were shown, ready to be drawn, and the files they came from. Fetching and decoding stay off the main thread:
/// a cover takes half a frame to decode, and a page that is scrolled needs several at once.
@MainActor
final class CoverCache: ObservableObject {
    let didLoad = PassthroughSubject<String, Never>()
    private let rows = NSCache<NSString, CGImage>(), cards = NSCache<NSString, CGImage>()
    private let files = NSCache<NSString, NSData>()
    private let colors = NSCache<NSString, NSColor>()
    private struct Key: Hashable { let id: String, size: CoverSize }
    private let fetching = SharedWork<String, Data>(), decoding = SharedWork<Key, CGImage>()

    init() {
        let megabyte = 1024 * 1024
        rows.totalCostLimit = 24 * megabyte; cards.totalCostLimit = 96 * megabyte; files.totalCostLimit = 48 * megabyte
        colors.countLimit = 256
    }
    private func pictures(_ size: CoverSize) -> NSCache<NSString, CGImage> { size == .row ? rows : cards }

    func picture(_ id: String, _ size: CoverSize) -> CGImage? { pictures(size).object(forKey: id as NSString) }

    func load(_ id: String, _ size: CoverSize, from url: URL) async throws -> CGImage {
        if let picture = picture(id, size) { return picture }
        let file = try await data(id, from: url)
        let picture = try await decoding.run(Key(id: id, size: size)) { try Self.decode(file, pixels: size.pixels) }
        pictures(size).setObject(picture, forKey: id as NSString, cost: picture.bytesPerRow * picture.height)
        didLoad.send(id)
        return picture
    }
    private func data(_ id: String, from url: URL) async throws -> Data {
        if let file = files.object(forKey: id as NSString) { return file as Data }
        let file = try await fetching.run(id) { try await SubsonicAPI.artworkData(from: url) }
        files.setObject(file as NSData, forKey: id as NSString, cost: file.count)
        return file
    }
    nonisolated static func decode(_ file: Data, pixels: Int) throws -> CGImage {
        let options: [CFString: Any] = [kCGImageSourceCreateThumbnailFromImageAlways: true,
                                        kCGImageSourceCreateThumbnailWithTransform: true,
                                        kCGImageSourceShouldCacheImmediately: true,
                                        kCGImageSourceThumbnailMaxPixelSize: pixels]
        guard let source = CGImageSourceCreateWithData(file as CFData, nil),
              let picture = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else { throw URLError(.cannotDecodeContentData) }
        return picture
    }

    // Only sample artwork already decoded for a visible sleeve. Page tints never issue cover requests.
    func tint(for id: String?) -> NSColor? {
        guard let id else { return nil }; let key = id as NSString
        if let color = colors.object(forKey: key) { return color }
        guard let cg = picture(id, .card) ?? picture(id, .row), let space = CGColorSpace(name: CGColorSpace.sRGB) else { return nil }
        // The average of the cover made very small, and no brighter than it may be (rule V2).
        let side = SonusValues.Tint.sample
        var pixels = [UInt8](repeating: 0, count: side * side * 4)
        let ok = pixels.withUnsafeMutableBytes { bytes in
            guard let context = CGContext(data: bytes.baseAddress, width: side, height: side, bitsPerComponent: 8,
                                          bytesPerRow: side * 4, space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return false }
            context.interpolationQuality = .high; context.draw(cg, in: CGRect(x: 0, y: 0, width: side, height: side)); return true
        }
        guard ok, let color = Self.tint(pixels) else { return nil }
        colors.setObject(color, forKey: key); return color
    }
}

extension CoverCache {
    /// `pixels`: red, green, blue and alpha, premultiplied. Nil: nothing to see.
    nonisolated static func tint(_ pixels: [UInt8]) -> NSColor? {
        var sum = [0.0, 0, 0, 0]
        for i in stride(from: 0, to: pixels.count - 3, by: 4) { for n in 0..<4 { sum[n] += Double(pixels[i + n]) } }
        guard sum[3] > 0 else { return nil }
        let average = sum.prefix(3).map { $0 / sum[3] * 255 } // (premultiplied by an alpha of up to 255)
        typealias Tint = SonusValues.Tint
        let brightness = Tint.luminanceRed * average[0] + Tint.luminanceGreen * average[1] + Tint.luminanceBlue * average[2]
        let shade = brightness > Tint.maxLuminance ? Tint.maxLuminance / brightness : 1
        return NSColor(srgbRed: average[0] * shade / 255, green: average[1] * shade / 255, blue: average[2] * shade / 255, alpha: 1)
    }
}

/// A cover's corners: a small one, in a row, has smaller ones than a card's or a page's.
struct CoverShape: Shape {
    func path(in rect: CGRect) -> Path {
        RoundedRectangle(cornerRadius: rect.width < 100 ? Corner.smallCover : Corner.panel).path(in: rect)
    }
}

struct CoverArt: View {
    let store: MusicStore
    let coverID: String?
    let symbol: String
    let size: CoverSize
    @EnvironmentObject private var cache: CoverCache
    /// (Held here too: the cache may let go of it while it is shown.)
    @ViewState private var loaded: (id: String, picture: CGImage)?

    init(store: MusicStore, song: Song?, size: CoverSize = .card) { self.init(store: store, coverID: song?.coverArt, size: size) }
    init(store: MusicStore, coverID: String?, symbol: String = "opticaldisc", size: CoverSize = .card) {
        self.store = store; self.coverID = coverID; self.symbol = symbol; self.size = size
    }

    var body: some View {
        // One that is kept is there at once, and no empty sleeve flashes up before it.
        let picture = coverID.flatMap { id in loaded?.id == id ? loaded?.picture : cache.picture(id, size) }
        Color.clear.aspectRatio(1, contentMode: .fit)
            .overlay {
                if let picture { Image(decorative: picture, scale: 1).resizable().scaledToFill() }
                else { EmptySleeve(symbol: symbol) }
            }
            .clipShape(CoverShape())
            .accessibilityHidden(true)
            .task(id: coverID) { await load() }
    }

    private func load() async {
        guard let id = coverID, !id.isEmpty, loaded?.id != id, let url = store.coverURL(id: id) else { return }
        // Missing covers and cancelled requests use the record sleeve.
        guard let picture = try? await cache.load(id, size, from: url), !Task.isCancelled else { return }
        loaded = (id, picture)
    }
}

private struct EmptySleeve: View {
    let symbol: String
    var body: some View {
        GeometryReader { proxy in
            ZStack {
                LinearGradient(colors: [Brand.graphite, Brand.ink], startPoint: .topLeading, endPoint: .bottomTrailing)
                Image(systemName: symbol).resizable().scaledToFit().padding(proxy.size.width * 0.26)
                    .foregroundStyle(Brand.gold.opacity(0.7))
            }.frame(width: proxy.size.width, height: proxy.size.height)
        }
    }
}
#endif
