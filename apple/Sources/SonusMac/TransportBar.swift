#if os(macOS)
import Accessibility
import SwiftUI
import SonusCore

/// The playback bar: the song on the left, the transport and the position in the middle, the rest on the right.
struct TransportBar: View {
    @ObservedObject var store: MusicStore
    let lyricsShown: Bool
    let toggleLyrics: () -> Void
    let show: (InspectorPage) -> Void
    @EnvironmentObject private var actions: DesktopActions
    @ViewState private var draft: Double?
    @ViewState private var volumePopover = false
    private var length: Double { store.duration.isFinite ? max(0, store.duration) : 0 }
    private var position: Double { min(length, max(0, store.position.isFinite ? store.position : 0)) }

    var body: some View {
        GeometryReader { proxy in
            let width = proxy.size.width, compact = width < 880
            HStack(spacing: compact ? 8 : 20) {
                song.frame(maxWidth: .infinity, alignment: .leading)
                VStack(spacing: 2) { transport(compact); progress }.frame(width: min(520, width * (compact ? 0.38 : 0.40)))
                more(compact).frame(maxWidth: .infinity, alignment: .trailing)
            }.padding(.horizontal, compact ? 12 : 20).frame(height: Size.playbackBar)
        }.frame(height: Size.playbackBar).background(Brand.window).foregroundStyle(Brand.text)
            .onChange(of: store.current?.id) { _, _ in draft = nil }
    }

    @ViewBuilder private var song: some View {
        HStack(spacing: 6) {
            Button { show(.now) } label: {
                if let song = store.current { TrackLabel(store: store, song: song, qualityBadge: store.qualityBadge, side: 56) }
                else { HStack(spacing: 10) { CoverArt(store: store, song: nil).frame(width: 56, height: 56); Text("还没有播放任何歌曲").font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted) } }
            }.buttonStyle(.plain).help("打开“正在播放”").contextMenu { if let song = store.current { DesktopSongMenu(song: song) } }
            if let song = store.current { LikeControl(song: song) }
        }
    }

    private func transport(_ compact: Bool) -> some View {
        let order = store.playbackOrder
        return HStack(spacing: compact ? 4 : 12) {
            IconControl("随机播放", "shuffle", selected: order.isShuffled, value: order.isShuffled ? order.name : "关") { store.setPlaybackOrder(order.afterShuffleButton) }
            IconControl("上一首", "backward.end.fill", action: store.previous).disabled(store.current == nil)
            Button(action: store.toggle) {
                Image(systemName: store.trouble != nil ? "arrow.clockwise" : store.playing ? "pause.fill" : "play.fill").font(.system(size: 15, weight: .semibold)).foregroundStyle(Brand.onPlayButton)
                    .frame(width: 38, height: 38).background(Brand.playButton, in: Circle())
            }.buttonStyle(.plain).accessibilityLabel(playLabel).help("\(playLabel)（空格）").disabled(store.current == nil && store.queueEntries.isEmpty && store.songs.isEmpty)
            IconControl("下一首", "forward.end.fill", action: store.next).disabled(store.current == nil && store.queueEntries.isEmpty)
            IconControl(order == .repeatOne ? "单曲循环" : order == .repeatAll ? "列表循环" : "循环播放", order == .repeatOne ? "repeat.1" : "repeat",
                        selected: [.repeatOne, .repeatAll].contains(order), value: [.repeatOne, .repeatAll].contains(order) ? order.name : "关") { store.setPlaybackOrder(order.afterRepeatButton) }
        }
    }
    private var playLabel: String { store.trouble != nil ? "重试" : store.playing ? "暂停" : "播放" }

    private var progress: some View {
        HStack(spacing: 8) {
            Text(verbatim: playbackTime(draft ?? position)).frame(minWidth: 40, alignment: .trailing)
            CommitSlider(label: "播放进度", value: position, maximum: max(1, length), step: 5, format: playbackTime,
                         commit: { store.seek(min(length, $0)) }, draft: $draft).disabled(length <= 0 || store.current == nil)
            Text(verbatim: playbackTime(length)).frame(minWidth: 40, alignment: .leading)
        }.font(.system(size: FontSize.figures)).monospacedDigit().foregroundStyle(Brand.mutedOnWindow)
    }

    private func more(_ compact: Bool) -> some View {
        let device = store.outputDevice, name = device.id == store.deviceID ? "这台 Mac" : device.name
        return HStack(spacing: compact ? 3 : 6) {
            IconControl("歌词", "quote.bubble", selected: lyricsShown, value: lyricsShown ? "开" : "关", action: toggleLyrics).disabled(store.current == nil && !lyricsShown)
            IconControl("播放队列", "list.bullet") { show(.queue) }
            IconControl("连接到设备", "hifispeaker.2", selected: store.activeDeviceName != nil) { show(.devices) }
            if compact {
                IconControl("音量", "speaker.wave.2") { volumePopover.toggle() }.popover(isPresented: $volumePopover) {
                    VolumeControl(store: store, device: device, name: name, showsValue: true).id(device.id).frame(width: 210).padding(10)
                }
            } else { VolumeControl(store: store, device: device, name: name).id(device.id).frame(width: 124) }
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
            }.buttonStyle(.plain).help("连接到设备").padding(.horizontal, Space.panelGap).padding(.top, 5)
                .onChange(of: store.activeDeviceName) { _, name in
                    if let name { AccessibilityNotification.Announcement("正在「\(name)」上播放").post() }
                }
        }
    }
}
#endif
