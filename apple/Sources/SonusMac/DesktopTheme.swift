#if os(macOS)
import SwiftUI
import SonusCore

// 与 Windows / Android 的 Sonus 调色板相同，深浅外观由系统解析。
enum Brand {
    private static func color(_ rgb: Int) -> NSColor {
        NSColor(srgbRed: Double(rgb >> 16) / 255, green: Double((rgb >> 8) & 255) / 255, blue: Double(rgb & 255) / 255, alpha: 1)
    }
    private static func adaptive(_ dark: Int, _ light: Int) -> Color { shaded(dark, 1, light, 1) }
    private static func shaded(_ dark: Int, _ darkOpacity: Double, _ light: Int, _ lightOpacity: Double) -> Color {
        Color(nsColor: NSColor(name: nil) { appearance in
            let isDark = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            return color(isDark ? dark : light).withAlphaComponent(isDark ? darkOpacity : lightOpacity)
        })
    }
    static let window = adaptive(0x040607, 0xDAD4CA), panel = adaptive(0x151B1F, 0xF8F6F1)
    static let raised = adaptive(0x20272C, 0xECE7DF), muted = adaptive(0xA9B0B3, 0x5C6265)
    static let text = adaptive(0xF4F1EB, 0x111416), accentText = adaptive(0xF8B700, 0x6C4C00)
    static let raisedHi = adaptive(0x2A3338, 0xE3DDD3), quiet = adaptive(0x839196, 0x5F6466)
    static let accent = adaptive(0xF8B700, 0xF8B700), accentHi = adaptive(0xFFC522, 0xFFC522), playButton = text, onPlayButton = adaptive(0x111416, 0xF8F6F1)
    static let toast = adaptive(0x1B2227, 0xFFFFFF)
    static let good = adaptive(0x80AB9E, 0x326D5D), warn = adaptive(0xD9A441, 0x805B00)
    static let bad = adaptive(0xC1877C, 0x944E46), info = adaptive(0x6497A7, 0x406878)
    static let line = shaded(0xEFEBE5, 0.14, 0x050607, 0.15), hover = shaded(0xEFEBE5, 0.07, 0x050607, 0.06)
    static let tile = shaded(0xF4F1EB, 0.09, 0x111416, 0.08), tileHover = shaded(0xF4F1EB, 0.17, 0x111416, 0.14)
    /// What a page is tinted with that has no cover, and the page of the liked songs.
    static let noCover = color(0x3A4148), liked = color(0x6B4E0A)
    static let gold = Color(nsColor: color(0xFFCE3D)), amber = Color(nsColor: color(0xE69900))
    static let graphite = Color(nsColor: color(0x293338)), ink = Color(nsColor: color(0x111416))
}

extension Brand {
    /// Titles: Latin letters and figures in Chakra Petch, which the app brings along (Resources/Fonts), Chinese in the
    /// system's bold.
    static func title(_ size: CGFloat) -> Font {
        let system = NSFont.systemFont(ofSize: size, weight: .bold)
        guard let latin = NSFont(name: "ChakraPetch-SemiBold", size: size) else { return Font(system as CTFont) }
        let both = latin.fontDescriptor.addingAttributes([.cascadeList: [system.fontDescriptor]])
        return Font((NSFont(descriptor: both, size: size) ?? latin) as CTFont)
    }
}
#endif
