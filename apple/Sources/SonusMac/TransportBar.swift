#if os(macOS)
import Accessibility
import SwiftUI
import SonusCore

/// The playback bar: the song on the left, the transport and the position in the middle, the rest on the right. It stands on
/// glass over the page, which goes on under it (section 11). In a narrow page it has two lines, beside an open panel in a narrow
/// window three.
struct TransportBar: View {
    @ObservedObject var store: MusicStore
    let lyricsShown: Bool
    let toggleLyrics: () -> Void
    let show: (InspectorPage) -> Void
    @EnvironmentObject private var actions: DesktopActions
    @ViewState private var volumePopover = false
    @ViewState private var width: CGFloat = 800

    var body: some View {
        let narrow = width < 640, slider = width >= 740
        VStack(spacing: 8) {
            if narrow {
                HStack(spacing: 8) { song(side: 40).frame(maxWidth: .infinity, alignment: .leading); more(slider: false) }
                if width < 420 { transport; progress } else { HStack(spacing: 10) { transport; progress } }
            } else {
                HStack(spacing: 16) {
                    song(side: 52).frame(maxWidth: .infinity, alignment: .leading)
                    VStack(spacing: 0) { transport; progress }.frame(width: min(520, width * 0.42))
                    more(slider: slider).frame(maxWidth: .infinity, alignment: .trailing)
                }
            }
            RemotePlaybackBanner(store: store) { show(.devices) }
        }
        .padding(.horizontal, narrow ? 12 : 16).padding(.vertical, 9)
        // (As narrow as it is told to be: with a least width of its own it kept the page, and so the window's sides, from giving way.)
        .frame(minWidth: 0, maxWidth: 1080).onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
        .modifier(BarGlass())
        .padding(.horizontal, 16).padding(.bottom, 14).padding(.top, 6)
    }

    @ViewBuilder private func song(side: CGFloat) -> some View {
        HStack(spacing: 6) {
            Button { show(.now) } label: {
                if let song = store.current { TrackLabel(store: store, song: song, qualityBadge: store.qualityBadge, side: side) }
                else { HStack(spacing: 10) { CoverArt(store: store, song: nil, size: .row).frame(width: side, height: side); Text("还没有播放任何歌曲").lineLimit(1).minimumScaleFactor(0.8).font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted) } }
            }.buttonStyle(.plain).help("打开“正在播放”").contextMenu { if let song = store.current { DesktopSongMenu(song: song) } }
            if let song = store.current { LikeControl(song: song) }
        }
    }

    private var transport: some View {
        let order = store.playbackOrder
        return HStack(spacing: 8) {
            IconControl("随机播放", "shuffle", selected: order.isShuffled, value: order.isShuffled ? order.name : "关") { store.setPlaybackOrder(order.afterShuffleButton) }
            IconControl("上一首", "backward.fill", size: 17, strong: true, action: store.previous).disabled(store.current == nil)
            Button(action: store.toggle) {
                Image(systemName: store.trouble != nil ? "arrow.clockwise" : store.playing ? "pause.fill" : "play.fill").font(.system(size: 24, weight: .medium))
                    .contentTransition(.symbolEffect(.replace)).frame(width: 40, height: 34).contentShape(Rectangle())
            }.buttonStyle(.borderless).foregroundStyle(Brand.text).accessibilityLabel(playLabel).help("\(playLabel)（空格）").disabled(store.current == nil && store.queueEntries.isEmpty && store.songs.isEmpty)
            IconControl("下一首", "forward.fill", size: 17, strong: true, action: store.next).disabled(store.current == nil && store.queueEntries.isEmpty)
            IconControl(order == .repeatOne ? "单曲循环" : order == .repeatAll ? "列表循环" : "循环播放", order == .repeatOne ? "repeat.1" : "repeat",
                        selected: [.repeatOne, .repeatAll].contains(order), value: [.repeatOne, .repeatAll].contains(order) ? order.name : "关") { store.setPlaybackOrder(order.afterRepeatButton) }
        }
    }
    private var playLabel: String { store.trouble != nil ? "重试" : store.playing ? "暂停" : "播放" }

    private var progress: some View { PlaybackProgress(store: store, clock: store.clock, songID: store.current?.id, duration: store.duration) }

    private func more(slider: Bool) -> some View {
        let device = store.outputDevice, name = device.id == store.deviceID ? "这台 Mac" : device.name
        return HStack(spacing: 2) {
            IconControl("歌词", "quote.bubble", selected: lyricsShown, value: lyricsShown ? "开" : "关", action: toggleLyrics).disabled(store.current == nil && !lyricsShown)
            IconControl("播放队列", "list.bullet") { show(.queue) }
            IconControl("连接到设备", "hifispeaker.2", selected: store.activeDeviceName != nil) { show(.devices) }
            if slider { VolumeControl(store: store, device: device, name: name).id(device.id).frame(minWidth: 92, maxWidth: 140) }
            else {
                IconControl("音量", "speaker.wave.2") { volumePopover.toggle() }.popover(isPresented: $volumePopover) {
                    VolumeControl(store: store, device: device, name: name, showsValue: true).id(device.id).frame(width: 210).padding(10)
                }
            }
        }
    }
}

/// The position and the length of the song. Of the bar, only this changes twice a second.
private struct PlaybackProgress: View {
    let store: MusicStore
    @ObservedObject var clock: PlaybackClock
    let songID: String?
    let duration: Double
    @ViewState private var draft: Double?
    private var length: Double { duration.isFinite ? max(0, duration) : 0 }
    private var position: Double { min(length, max(0, clock.position.isFinite ? clock.position : 0)) }

    var body: some View {
        HStack(spacing: 8) {
            Text(verbatim: playbackTime(draft ?? position)).frame(minWidth: 40, alignment: .trailing)
            CommitSlider(label: "播放进度", value: position, maximum: max(1, length), step: 5, format: playbackTime,
                         commit: { store.seek(min(length, $0)) }, draft: $draft).disabled(length <= 0 || songID == nil)
            Text(verbatim: playbackTime(length)).frame(minWidth: 40, alignment: .leading)
        }.font(.system(size: FontSize.figures)).monospacedDigit().foregroundStyle(Brand.muted)
            .onChange(of: songID) { _, _ in draft = nil }
    }
}

/// Liquid Glass; before macOS 26, the system's material of that time.
private struct BarGlass: ViewModifier {
    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: 22, style: .continuous)
        if #available(macOS 26, *) { content.glassEffect(.regular, in: shape) }
        else {
            content.background(.regularMaterial, in: shape).overlay { shape.strokeBorder(Brand.line) }
                .shadow(color: .black.opacity(0.18), radius: 14, y: 4)
        }
    }
}

/// Where the session plays, when that is not here (rule C2). Pressed, it opens the list of devices.
struct RemotePlaybackBanner: View {
    @ObservedObject var store: MusicStore
    let showDevices: () -> Void
    var body: some View {
        if store.current != nil, let name = store.activeDeviceName ?? store.lastDeviceName {
            let active = store.activeDeviceName != nil
            Button(action: showDevices) {
                HStack(spacing: 6) {
                    Spacer()
                    Image(systemName: active ? "hifispeaker.fill" : "clock")
                    Text(verbatim: active ? "正在「\(name)」上播放" : "上次在「\(name)」播放").lineLimit(1)
                    Image(systemName: "chevron.right").imageScale(.small)
                }.font(.system(size: FontSize.figures, weight: .semibold)).padding(.horizontal, 12).frame(height: Size.minTarget)
                    .foregroundStyle(active ? Brand.ink : Brand.muted).background(active ? Brand.accent : Brand.raised, in: RoundedRectangle(cornerRadius: Corner.row))
            }.buttonStyle(.plain).help("连接到设备")
                .onChange(of: store.activeDeviceName) { _, name in
                    if let name { AccessibilityNotification.Announcement("正在「\(name)」上播放").post() }
                }
        }
    }
}
#endif
