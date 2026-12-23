#if os(macOS)
import SwiftUI
import SonusCore

// The shared sizes, those of a mouse; what is written as a number elsewhere is this app's own (rule V0).
typealias Size = SonusValues.Size.Mouse
typealias FontSize = SonusValues.FontSize.Mouse
typealias Space = SonusValues.Space
typealias Corner = SonusValues.Corner

/// The colours every Sonus client shares (docs/experience/README.md, section 10), light or dark as the system says.
enum Brand {
    private static func color(_ shade: SonusValues.Shade) -> NSColor {
        NSColor(srgbRed: Double(shade.rgb >> 16) / 255, green: Double((shade.rgb >> 8) & 255) / 255, blue: Double(shade.rgb & 255) / 255, alpha: shade.opacity)
    }
    private static func color(_ rgb: Int) -> NSColor { color(SonusValues.Shade(rgb)) }
    private static func shared(_ name: KeyPath<SonusValues.Palette, SonusValues.Shade>) -> Color {
        let dark = color(SonusValues.dark[keyPath: name]), light = color(SonusValues.light[keyPath: name])
        return Color(nsColor: NSColor(name: nil) { $0.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? dark : light })
    }
    static let window = shared(\.window), panel = shared(\.panel), raised = shared(\.raised), raisedHi = shared(\.raisedHi)
    static let text = shared(\.text), muted = shared(\.muted), quiet = shared(\.quiet)
    static let mutedOnWindow = shared(\.mutedOnWindow), quietOnWindow = shared(\.quietOnWindow)
    static let accent = shared(\.accent), accentHi = shared(\.accentHi), accentText = shared(\.accentText), accentMark = shared(\.accentMark)
    static let playButton = shared(\.play), onPlayButton = shared(\.onPlay), pagePlay = shared(\.pagePlay), toast = shared(\.toast)
    static let progress = shared(\.progress), progressActive = shared(\.progressActive)
    static let good = shared(\.good), warn = shared(\.warn), bad = shared(\.bad), info = shared(\.info)
    static let line = shared(\.line), hover = shared(\.hover), tile = shared(\.tile), tileHover = shared(\.tileHover)
    /// What a page is tinted with that has no cover, and the page of the liked songs.
    static let noCover = color(SonusValues.Tint.neutral), liked = color(0x6B4E0A)
    static let gold = Color(nsColor: color(0xFFCE3D)), amber = Color(nsColor: color(0xE69900))
    static let graphite = Color(nsColor: color(0x293338)), ink = shared(\.onAccent)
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
