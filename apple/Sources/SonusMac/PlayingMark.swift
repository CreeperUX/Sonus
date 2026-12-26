#if os(macOS)
import AppKit
import SwiftUI
import SonusCore

/// A waveform that a light runs through while the song plays. It stands still when the system asks for less motion (rule V5).
struct PlayingMark: View {
    let playing: Bool
    /// On a darkened cover, which is dark in both themes.
    var onCover = false
    @Environment(\.accessibilityReduceMotion) private var still
    var body: some View {
        let color = onCover ? Brand.accent : Brand.accentMark
        Group {
            if playing && !still { RunningWave(color: NSColor(color)).frame(width: 18, height: 16).allowsHitTesting(false) }
            else { Image(systemName: playing ? "waveform" : "pause.fill").font(.system(size: 13, weight: .semibold)).foregroundStyle(color) }
        }.accessibilityHidden(true)
    }
}

/// The system draws this movement by itself. SwiftUI's symbol effect asks the app for each of its frames: a fifth of the main
/// thread went into this one small picture for as long as the music played.
private struct RunningWave: NSViewRepresentable {
    let color: NSColor
    func makeNSView(context: Context) -> Wave { Wave() }
    func updateNSView(_ view: Wave, context: Context) { view.color = color }

    final class Wave: NSView {
        var color = NSColor.labelColor { didSet { if color != oldValue { needsDisplay = true } } }
        private let light = CAGradientLayer(), shape = CALayer()
        private static let symbol = NSImage(systemSymbolName: "waveform", accessibilityDescription: nil)?
            .withSymbolConfiguration(.init(pointSize: 13, weight: .semibold))

        override init(frame: NSRect) {
            super.init(frame: frame)
            wantsLayer = true
            light.startPoint = CGPoint(x: 0, y: 0.5); light.endPoint = CGPoint(x: 1, y: 0.5)
            light.locations = [0, 0.5, 1]; light.mask = shape; shape.contentsGravity = .center
            layer?.addSublayer(light)
        }
        @available(*, unavailable) required init?(coder: NSCoder) { fatalError() }
        override var wantsUpdateLayer: Bool { true }
        override func hitTest(_ point: NSPoint) -> NSView? { nil }

        override func updateLayer() {
            effectiveAppearance.performAsCurrentDrawingAppearance {
                let dim = color.withAlphaComponent(0.35).cgColor
                light.colors = [dim, color.cgColor, dim]
            }
        }
        override func viewDidChangeEffectiveAppearance() { super.viewDidChangeEffectiveAppearance(); needsDisplay = true }
        override func layout() {
            super.layout()
            CATransaction.begin(); CATransaction.setDisableActions(true)
            light.frame = bounds; shape.frame = light.bounds
            CATransaction.commit()
        }
        override func viewDidChangeBackingProperties() { super.viewDidChangeBackingProperties(); draw() }
        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            draw()
            // (A layer that leaves its window forgets what moves on it.)
            guard window != nil, light.animation(forKey: "run") == nil else { return }
            let run = CABasicAnimation(keyPath: "locations")
            run.fromValue = [-0.6, -0.3, 0]; run.toValue = [1, 1.3, 1.6]
            run.duration = 1.2; run.repeatCount = .infinity; run.isRemovedOnCompletion = false
            run.preferredFrameRateRange = CAFrameRateRange(minimum: 15, maximum: 60, preferred: 30)
            light.add(run, forKey: "run")
        }
        private func draw() {
            guard let window, let symbol = Self.symbol else { return }
            let scale = window.backingScaleFactor
            shape.contentsScale = scale; shape.contents = symbol.layerContents(forContentsScale: scale)
        }
    }
}
#endif
