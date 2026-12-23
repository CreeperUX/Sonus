#if os(macOS)
import SwiftUI

/// How things move (docs/experience/README.md, section 10). When the system asks for less motion nothing moves, it only
/// fades in (rule V5).
enum Motion {
    static func enter(_ seconds: Double) -> Animation { .timingCurve(0.2, 0.8, 0.2, 1, duration: seconds) }
    static func leave(_ seconds: Double) -> Animation { .timingCurve(0.4, 0, 0.9, 0.55, duration: seconds) }
    static let page = enter(0.15), tint = Animation.easeInOut(duration: 0.6)
}

/// A page comes in from 6 below (rule V4).
struct PageEntrance: ViewModifier {
    @Environment(\.accessibilityReduceMotion) private var still
    @ViewState private var shown = false
    func body(content: Content) -> some View {
        content.opacity(shown ? 1 : 0).offset(y: shown || still ? 0 : 6)
            .onAppear { withAnimation(Motion.page) { shown = true } }
    }
}

/// Its first eight rows from 12 below, one after the other.
struct RowEntrance: ViewModifier {
    let place: Int
    let shown: Bool
    @Environment(\.accessibilityReduceMotion) private var still
    func body(content: Content) -> some View {
        if place < 8 {
            content.opacity(shown ? 1 : 0).offset(y: shown || still ? 0 : 12)
                .animation(Motion.enter(0.2).delay(still ? 0 : Double(place) * 0.024), value: shown)
        } else { content }
    }
}
#endif
