#if os(macOS)
import SwiftUI
import SonusCore

/// How things move (docs/experience/README.md, section 10). When the system asks for less motion nothing moves, it only
/// fades in (rule V5).
enum Motion {
    typealias Shared = SonusValues.Motion
    static func enter(_ seconds: Double) -> Animation { curve(Shared.enterCurve, seconds) }
    static func leave(_ seconds: Double) -> Animation { curve(Shared.exitCurve, seconds) }
    private static func curve(_ c: [Double], _ seconds: Double) -> Animation { .timingCurve(c[0], c[1], c[2], c[3], duration: seconds) }
    static let page = enter(Shared.view), tint = Animation.easeInOut(duration: Shared.tint)
}

/// A page comes in from a little below (rule V4).
struct PageEntrance: ViewModifier {
    @Environment(\.accessibilityReduceMotion) private var still
    @ViewState private var shown = false
    func body(content: Content) -> some View {
        content.opacity(shown ? 1 : 0).offset(y: shown || still ? 0 : Motion.Shared.pageRise)
            .onAppear { withAnimation(Motion.page) { shown = true } }
    }
}

/// Its first rows from further below, one after the other.
struct RowEntrance: ViewModifier {
    let place: Int
    let shown: Bool
    @Environment(\.accessibilityReduceMotion) private var still
    func body(content: Content) -> some View {
        if place < Motion.Shared.rowCount {
            content.opacity(shown ? 1 : 0).offset(y: shown || still ? 0 : Motion.Shared.rowRise)
                .animation(Motion.enter(Motion.Shared.control).delay(still ? 0 : Double(place) * Motion.Shared.rowDelay), value: shown)
        } else { content }
    }
}
#endif
