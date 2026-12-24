#if os(macOS)
import Combine
import ImageIO
import SwiftUI
import SonusCore

func playbackTime(_ seconds: Double) -> String { Words.time(seconds) }

extension Song { var desktopHiRes: Bool { isHiRes } }

@MainActor
final class CoverCache: ObservableObject {
    let images = NSCache<NSString, NSImage>()
    let didLoad = PassthroughSubject<String, Never>()
    private let colors = NSCache<NSString, NSColor>()
    init() { images.totalCostLimit = 32 * 1024 * 1024; colors.countLimit = 256 }

    // Only sample artwork already decoded for a visible sleeve. Page tints never issue cover requests.
    func tint(for id: String?) -> NSColor? {
        guard let id else { return nil }; let key = id as NSString
        if let color = colors.object(forKey: key) { return color }
        guard let cg = images.object(forKey: key)?.cgImage(forProposedRect: nil, context: nil, hints: nil),
              let space = CGColorSpace(name: CGColorSpace.sRGB) else { return nil }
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
        .clipShape(CoverShape())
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
