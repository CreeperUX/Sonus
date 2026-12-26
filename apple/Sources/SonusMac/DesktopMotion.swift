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
    @ViewState private var shown = false
    func body(content: Content) -> some View {
        content.modifier(Arrival(shown: shown, rise: Motion.Shared.pageRise, motion: Motion.page)).onAppear { shown = true }
    }
}

/// Its first rows from further below, one after the other. The rows watch this by themselves: the list has nothing to do anew
/// for it.
@MainActor final class RowsEntrance: ObservableObject {
    @Published var over = false
}
struct RowEntrance: ViewModifier {
    let place: Int
    let rows: RowsEntrance
    func body(content: Content) -> some View {
        if place < Motion.Shared.rowCount { content.modifier(One(place: place, rows: rows)) } else { content }
    }
    private struct One: ViewModifier {
        let place: Int
        @ObservedObject var rows: RowsEntrance
        @Environment(\.accessibilityReduceMotion) private var still
        func body(content: Content) -> some View {
            content.modifier(Arrival(shown: rows.over, rise: Motion.Shared.rowRise,
                                     motion: Motion.enter(Motion.Shared.control).delay(still ? 0 : Double(place) * Motion.Shared.rowDelay)))
        }
    }
}

/// Fades in and rises, and only that moves: with the animation on all that is inside, each word and picture of it was looked
/// through for every frame.
private struct Arrival: ViewModifier {
    let shown: Bool
    let rise: CGFloat
    let motion: Animation
    @Environment(\.accessibilityReduceMotion) private var still
    func body(content: Content) -> some View {
        content.geometryGroup().animation(motion) { $0.opacity(shown ? 1 : 0).offset(y: shown || still ? 0 : rise) }
    }
}
#endif
