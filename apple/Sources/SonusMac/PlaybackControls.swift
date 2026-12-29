#if os(macOS)
import SwiftUI
import SonusCore

/// A small round button of the bar and the panel.
struct IconControl: View {
    let label: String
    let symbol: String
    var size: CGFloat = 15
    /// In the colour of the text also when it is off.
    var strong = false
    var selected = false
    /// For a switch: whether it is on is read out (rule A1).
    var value: String?
    let action: () -> Void
    @ViewState private var hovered = false
    @Environment(\.isEnabled) private var enabled
    init(_ label: String, _ symbol: String, size: CGFloat = 15, strong: Bool = false, selected: Bool = false, value: String? = nil, action: @escaping () -> Void) {
        self.label = label; self.symbol = symbol; self.size = size; self.strong = strong; self.selected = selected; self.value = value; self.action = action
    }
    var body: some View {
        Button(action: action) {
            Image(systemName: symbol).font(.system(size: size, weight: .medium)).frame(width: Size.minTarget, height: Size.minTarget)
                .foregroundStyle(selected ? Brand.accentText : strong || hovered && enabled ? Brand.text : Brand.muted).contentShape(Rectangle())
        }.buttonStyle(.borderless).onHover { hovered = $0 }.opacity(enabled ? 1 : 0.4)
            .accessibilityLabel(label).accessibilityValue(value ?? "").help(label)
    }
}

struct LikeControl: View {
    let song: Song
    @EnvironmentObject private var extras: LibraryExtras
    @EnvironmentObject private var actions: DesktopActions
    var body: some View {
        let liked = extras.liked.contains(song.id)
        IconControl(liked ? "取消喜欢" : "喜欢", liked ? "heart.fill" : "heart", selected: liked, value: liked ? "开" : "关") { actions.toggleLike(song) }
    }
}

struct TrackLabel: View {
    let store: MusicStore
    let song: Song
    var qualityBadge: String?
    var side = Size.songCover
    var body: some View {
        HStack(spacing: 10) {
            CoverArt(store: store, song: song, size: .row).frame(width: side, height: side)
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: song.title).font(.system(size: FontSize.songTitle, weight: .semibold)).lineLimit(1)
                Text(verbatim: song.artist).font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted).lineLimit(1)
                if let qualityBadge, !qualityBadge.isEmpty {
                    Text(verbatim: qualityBadge).font(.caption2.weight(.medium)).foregroundStyle(Brand.accentText).lineLimit(1)
                }
            }
        }.accessibilityElement(children: .combine)
    }
}

/// The drag has its own draft: clock ticks and network echoes never pull the thumb away from the pointer. The player moves
/// when it is let go (rule T6); with the keyboard on it, the arrows move it by `step`.
struct CommitSlider: View {
    let label: String
    let value: Double
    let maximum: Double
    let step: Double
    let format: (Double) -> String
    let commit: (Double) -> Void
    /// Taken away while the thumb is held (the song changed), the rest of the drag does nothing.
    @Binding var draft: Double?
    @ViewState private var held = false
    @ViewState private var hovered = false
    var body: some View {
        Slider(value: Binding(get: { min(maximum, max(0, draft ?? value)) }, set: { v in
            if draft != nil { draft = v } else if !held { commit(v) }
        }), in: 0...maximum, onEditingChanged: { editing in
            held = editing
            if editing { draft = value } else if let v = draft { draft = nil; commit(v) }
        }) { Text(verbatim: label) }
        .labelsHidden().controlSize(.small).tint(hovered || draft != nil ? Brand.progressActive : Brand.progress)
        .onHover { hovered = $0 }
        .onKeyPress(keys: [.leftArrow, .rightArrow]) { press in
            commit(min(maximum, max(0, value + (press.key == .rightArrow ? step : -step)))); return .handled
        }
        .accessibilityLabel(label).accessibilityValue(format(draft ?? value))
        .accessibilityAdjustableAction { commit(min(maximum, max(0, value + ($0 == .increment ? step : -step)))) }
    }
}

struct VolumeControl: View {
    let store: MusicStore
    let device: ConnectDevice
    var name: String?
    var showsValue = false
    @ViewState private var draft: Double?
    private var value: Double { device.muted ? 0 : device.volume }
    private func percent(_ value: Double) -> String { "\(Int((value * 100).rounded()))%" }
    var body: some View {
        let name = name ?? device.name, label = "「\(name)」的音量"
        HStack(spacing: 4) {
            IconControl("「\(name)」静音", device.muted || value == 0 ? "speaker.slash.fill" : value < 0.5 ? "speaker.wave.1.fill" : "speaker.wave.2.fill",
                        value: device.muted ? "开" : "关") { store.setDeviceVolume(device.id, muted: !device.muted) }
            CommitSlider(label: label, value: value, maximum: 1, step: 0.05, format: percent, commit: { v in
                store.setDeviceVolume(device.id, volume: v, muted: false)
            }, draft: $draft).help(label)
            if showsValue { Text(verbatim: percent(draft ?? value)).font(.system(size: FontSize.figures)).monospacedDigit().foregroundStyle(Brand.muted).frame(width: 38, alignment: .trailing) }
        }.disabled(!device.canPlay || (device.id != store.deviceID && !store.connected))
    }
}
#endif
