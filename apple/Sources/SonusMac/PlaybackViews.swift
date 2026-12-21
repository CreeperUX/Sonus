#if os(macOS)
import SwiftUI
import SonusCore
import UniformTypeIdentifiers

enum InspectorPage: String, CaseIterable {
    case now = "播放中", queue = "队列", devices = "设备"
}

private func control(_ label: String, _ symbol: String, selected: Bool = false,
                     action: @escaping () -> Void) -> some View {
    Button(action: action) {
        Image(systemName: symbol).frame(width: 26, height: 28)
            .foregroundStyle(selected ? Brand.accentText : Brand.text).contentShape(Rectangle())
    }.buttonStyle(.plain).accessibilityLabel(label).help(label)
}

private struct LikeControl: View {
    let store: MusicStore
    let song: Song
    @EnvironmentObject private var extras: LibraryExtras
    @ViewState private var changing = false
    var body: some View {
        let liked = extras.liked.contains(song.id)
        control(liked ? "取消喜欢" : "喜欢这首歌", liked ? "heart.fill" : "heart", selected: liked) {
            changing = true
            Task { await extras.toggleLike(song, store: store); changing = false }
        }.disabled(changing)
    }
}

private struct QueueDragTicket: Codable, Transferable {
    let id: UUID
    static var transferRepresentation: some TransferRepresentation {
        CodableRepresentation(contentType: UTType(exportedAs: "com.creeperux.sonus.queue-row"))
            .visibility(.ownProcess)
    }
}

private struct QueueDropTarget: ViewModifier {
    let accept: (QueueDragTicket) -> Bool
    @ViewState private var targeted = false
    func body(content: Content) -> some View {
        content.contentShape(Rectangle())
            .overlay(alignment: .top) {
                if targeted { Rectangle().fill(Brand.accentText).frame(height: 2).allowsHitTesting(false) }
            }
            .dropDestination(for: QueueDragTicket.self) { items, _ in
                guard items.count == 1, let ticket = items.first else { return false }
                return accept(ticket)
            } isTargeted: { targeted = $0 }
    }
}

struct PlaybackInspector: View {
    @ObservedObject var store: MusicStore
    @Binding var page: InspectorPage
    @ViewState private var lyrics = false
    @ViewState private var adding = false
    @ViewState private var drag: (ticket: UUID, snapshot: [PlaybackQueueEntry], key: String)?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text(verbatim: page == .now ? (store.contextLabel ?? "正在播放") : page == .queue ? "播放队列" : "播放设备")
                    .font(.headline).lineLimit(1).accessibilityAddTraits(.isHeader)
                Spacer()
                if page == .queue { control("加入歌曲", "plus") { adding = true }.disabled(store.songs.isEmpty) }
                Menu {
                    Picker("播放面板", selection: $page) {
                        ForEach(InspectorPage.allCases, id: \.self) { Text(verbatim: $0.rawValue).tag($0) }
                    }.pickerStyle(.inline)
                } label: { Image(systemName: "ellipsis").frame(width: 26, height: 26) }
                .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize().accessibilityLabel("切换播放面板").help("切换播放面板")
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    switch page {
                    case .now: nowPlaying
                    case .queue: queue
                    case .devices: devices
                    }
                }.frame(maxWidth: .infinity, alignment: .leading)
            }.id(page)
        }
        .padding(16).frame(maxHeight: .infinity, alignment: .top)
        .background(Brand.panel).foregroundStyle(Brand.text)
        .sheet(isPresented: $lyrics) { LyricsSheet(store: store) }
        .sheet(isPresented: $adding) { QueuePicker(store: store) }
    }

    @ViewBuilder private var nowPlaying: some View {
        if let song = store.current {
            CoverArt(store: store, song: song).frame(maxWidth: .infinity)
            HStack(alignment: .top) {
                VStack(alignment: .leading, spacing: 5) {
                    Text(verbatim: song.title).font(.system(size: 24, weight: .bold)).textSelection(.enabled)
                    Text(verbatim: song.artist).font(.headline).foregroundStyle(Brand.muted)
                    if !song.album.isEmpty { Text(verbatim: song.album).font(.callout).foregroundStyle(Brand.muted) }
                }
                Spacer(minLength: 4)
                LikeControl(store: store, song: song)
            }
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    Text("歌词").font(.headline); Spacer()
                    control("展开歌词", "arrow.up.left.and.arrow.down.right") { lyrics = true }
                }
                LyricLines(store: store, song: song, full: false).id(song.id)
            }.padding(14).frame(maxWidth: .infinity, alignment: .leading).background(Brand.raised, in: RoundedRectangle(cornerRadius: 8))
            HStack {
                Text("下一首").font(.headline); Spacer()
                Button("打开队列") { page = .queue }.buttonStyle(.link)
            }
            if let next = store.nextSong { TrackLabel(store: store, song: next) }
            else { Text(store.stopAfterCurrent ? "播完本曲后停止" : store.playbackOrder == .repeatOne ? "本曲将循环播放" : store.playbackOrder == .random ? "播放时随机选择" : "没有下一首")
                    .foregroundStyle(Brand.muted) }
        } else {
            VStack(alignment: .leading, spacing: 10) {
                RoundedRectangle(cornerRadius: 8).fill(Color(nsColor: .quaternaryLabelColor).opacity(0.7))
                    .aspectRatio(1, contentMode: .fit)
                    .background(Brand.raised, in: RoundedRectangle(cornerRadius: 8))
                    .overlay { Image(systemName: "music.note").font(.system(size: 32, weight: .light)).foregroundStyle(Brand.muted.opacity(0.8)) }
                    .accessibilityHidden(true)
                Text("未在播放").font(.system(size: 24)).foregroundStyle(Brand.muted)
            }.padding(16).accessibilityHint("双击音乐库中的歌曲开始播放。")
        }
    }

    @ViewBuilder private var queue: some View {
        if let current = store.current {
            VStack(alignment: .leading, spacing: 9) {
                Label(store.playing ? "正在播放" : "已暂停", systemImage: store.playing ? "waveform" : "pause.fill")
                    .font(.caption.bold()).foregroundStyle(Brand.accentText)
                TrackLabel(store: store, song: current)
            }.padding(12).frame(maxWidth: .infinity, alignment: .leading).background(Brand.raised, in: RoundedRectangle(cornerRadius: 8))
        }
        if store.queueEntries.isEmpty {
            Text("队列为空。使用右上角的加号，或在音乐库中选取歌曲加入队列。").foregroundStyle(Brand.muted)
        } else {
            let entries = store.queueEntries
            let split = entries.firstIndex(where: { !$0.manual }) ?? entries.endIndex
            queueSection("手动加入", entries[..<split], manual: true, snapshot: entries)
            queueSection(store.contextLabel ?? "接下来播放", entries[split...], manual: false, snapshot: entries)
        }
    }

    private func queueSection(_ title: String, _ entries: ArraySlice<PlaybackQueueEntry>, manual: Bool,
                              snapshot: [PlaybackQueueEntry]) -> some View {
        LazyVStack(alignment: .leading, spacing: 9) {
            HStack { Text(verbatim: title).font(.headline); Text("\(entries.count)").font(.caption).foregroundStyle(Brand.muted) }
            ForEach(entries) { entry in
                let song = store.song(for: entry)
                HStack {
                    Image(systemName: "line.3.horizontal").foregroundStyle(Brand.muted)
                        .frame(width: 20, height: 32).contentShape(Rectangle()).help("拖移以调整队列顺序")
                        .onDrag {
                            let ticket = QueueDragTicket(id: UUID())
                            drag = (ticket.id, snapshot, entry.id)
                            let provider = NSItemProvider(); provider.register(ticket); return provider
                        }.accessibilityHidden(true) // The adjacent menu offers the same moves without a pointer.
                    Button { if snapshot == store.queueEntries { store.jump(to: entry) } } label: {
                        TrackLabel(store: store, song: song).frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                    }.buttonStyle(.plain).accessibilityLabel("跳到\(song.title)").help("跳到此歌曲")
                    Menu {
                        Button("上移一位") {
                            guard let i = entries.firstIndex(of: entry), i > entries.startIndex else { return }
                            place(snapshot, key: entry.id, before: entries[i - 1].id, manual: manual)
                        }.disabled(entry == entries.first)
                        Button("下移一位") {
                            guard let i = entries.firstIndex(of: entry), i + 1 < entries.endIndex else { return }
                            place(snapshot, key: entry.id, before: i + 2 < entries.endIndex ? entries[i + 2].id : nil, manual: manual)
                        }.disabled(entry == entries.last)
                        Button("移到本组开头") { place(snapshot, key: entry.id, before: entries.first?.id, manual: manual) }
                            .disabled(entry == entries.first)
                        Button("移到本组末尾") { place(snapshot, key: entry.id, before: nil, manual: manual) }
                            .disabled(entry == entries.last)
                        Divider()
                        Button(manual ? "移到接下来播放开头" : "移到手动队列末尾") {
                            place(snapshot, key: entry.id, before: manual ? snapshot.first { !$0.manual }?.id : nil, manual: !manual)
                        }
                        Divider()
                        Button("从队列移除") { if snapshot == store.queueEntries { store.remove(entry) } }
                    } label: { Image(systemName: "ellipsis").frame(width: 26, height: 28) }
                    .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
                    .accessibilityLabel("调整\(song.title)的队列位置").help("移动或移除歌曲")
                }.contextMenu {
                    Button("跳到此歌曲") { if snapshot == store.queueEntries { store.jump(to: entry) } }
                    Button("从队列移除") { if snapshot == store.queueEntries { store.remove(entry) } }
                }.modifier(QueueDropTarget { accept($0, before: entry.id, manual: manual) })
            }
            Text(entries.isEmpty ? "拖到此处加入" : "拖到此处排在末尾")
                .font(.caption).foregroundStyle(Brand.muted).padding(.vertical, 4)
                .frame(maxWidth: .infinity, alignment: .leading).accessibilityHidden(true)
                .modifier(QueueDropTarget { accept($0, before: nil, manual: manual) })
        }
    }

    private func accept(_ ticket: QueueDragTicket, before anchor: String?, manual: Bool) -> Bool {
        guard let drag, drag.ticket == ticket.id else { return false }
        self.drag = nil
        return place(drag.snapshot, key: drag.key, before: anchor, manual: manual)
    }

    @discardableResult private func place(_ snapshot: [PlaybackQueueEntry], key: String, before anchor: String?, manual: Bool) -> Bool {
        guard snapshot == store.queueEntries, let move = QueueMove(snapshot: snapshot, keys: [key], before: anchor, manual: manual) else { return false }
        store.move(move); return true
    }

    @ViewBuilder private var devices: some View {
        if store.supportsConnect && !store.connected {
            Label("正在连接 Sonus Connect", systemImage: "antenna.radiowaves.left.and.right").foregroundStyle(Brand.muted)
        }
        let currentID = store.activeDeviceID
        if currentID != nil {
            let active = store.outputDevice
            VStack(alignment: .leading, spacing: 10) {
                Label("当前设备", systemImage: "speaker.wave.2.fill").font(.caption.bold()).foregroundStyle(Brand.accentText)
                Text(verbatim: deviceName(active)).font(.title3.bold())
                if let song = store.current { Text("\(store.playing ? "正在播放" : "已暂停")：\(song.title)").lineLimit(2).foregroundStyle(Brand.muted) }
                VolumeControl(store: store, device: active, showsValue: true).id(active.id)
            }.padding(14).frame(maxWidth: .infinity, alignment: .leading).background(Brand.raised, in: RoundedRectangle(cornerRadius: 8))
        } else if let last = store.lastDeviceName { Text("上次在「\(last)」播放").foregroundStyle(Brand.muted) }
        let others = ([store.localDevice] + store.devices.filter { $0.id != store.deviceID }).filter { $0.id != currentID }
        if !others.isEmpty {
            Text(currentID == nil ? "可用设备" : "其它设备").font(.headline)
            ForEach(others, id: \.id) { device in
                VStack(alignment: .leading, spacing: 4) {
                    Button { store.transfer(to: device.id) } label: {
                        HStack {
                            Image(systemName: deviceSymbol(device)).frame(width: 24)
                            Text(verbatim: deviceName(device)).lineLimit(1); Spacer()
                            if device.canPlay { Image(systemName: "arrow.right.circle").foregroundStyle(Brand.muted) }
                            else { Text("只能遥控").font(.caption).foregroundStyle(Brand.muted) }
                        }.contentShape(Rectangle())
                    }.buttonStyle(.plain).disabled(!store.connected || !device.canPlay).help("切换播放设备")
                    if device.canPlay { VolumeControl(store: store, device: device, showsValue: true).id(device.id) }
                }
            }
        } else if store.supportsConnect { Text("在其它设备上登录同一账号，即可在此切换播放。").font(.callout).foregroundStyle(Brand.muted) }
    }
    private func deviceName(_ device: ConnectDevice) -> String { device.id == store.deviceID ? "这台 Mac" : device.name }
}

private func deviceSymbol(_ device: ConnectDevice) -> String {
    switch device.kind {
    case "desktop", "web": return "desktopcomputer"
    case "phone": return "iphone"
    case "tablet": return "ipad"
    default: return device.canPlay ? "hifispeaker" : "appletvremote.gen1"
    }
}

private struct TrackLabel: View {
    let store: MusicStore
    let song: Song
    var qualityBadge: String? = nil
    var body: some View {
        HStack(spacing: 10) {
            CoverArt(store: store, song: song).frame(width: 38, height: 38)
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: song.title).font(.headline).lineLimit(1)
                Text(verbatim: song.artist).font(.caption).foregroundStyle(Brand.muted).lineLimit(1)
                if let qualityBadge, !qualityBadge.isEmpty {
                    Text(verbatim: qualityBadge).font(.caption2.weight(.medium)).foregroundStyle(Brand.accentText).lineLimit(1)
                }
            }
        }.accessibilityElement(children: .combine)
    }
}

private struct QueuePicker: View {
    let store: MusicStore
    @Environment(\.dismiss) private var dismiss
    @ViewState private var query = ""
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack { Text("加入播放队列").font(.title2.bold()); Spacer(); Button("完成") { dismiss() } }
            TextField("搜索歌名或艺人", text: $query).textFieldStyle(.roundedBorder)
            let matches = query.isEmpty ? store.songs : store.songs.filter { ($0.title + " " + $0.artist).localizedCaseInsensitiveContains(query) }
            if matches.isEmpty { Text("没有匹配的歌曲").foregroundStyle(Brand.muted); Spacer() }
            else { List(matches) { song in
                Button { store.enqueue(song); dismiss() } label: {
                    HStack { TrackLabel(store: store, song: song); Spacer(); Image(systemName: "plus") }.contentShape(Rectangle())
                }.buttonStyle(.plain).help("加入播放队列")
            }.listStyle(.plain) }
        }.padding(20).frame(minWidth: 350, minHeight: 360)
    }
}

private struct LyricsSheet: View {
    @ObservedObject var store: MusicStore
    @Environment(\.dismiss) private var dismiss
    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack { Text("歌词").font(.title.bold()); Spacer(); Button("完成") { dismiss() }.keyboardShortcut(.cancelAction) }
            if let song = store.current {
                TrackLabel(store: store, song: song)
                Divider()
                LyricLines(store: store, song: song, full: true).id(song.id)
            } else { Text("尚未播放").foregroundStyle(Brand.muted); Spacer() }
        }.padding(22).frame(minWidth: 360, idealWidth: 480, minHeight: 400).background(Brand.panel)
    }
}

private struct LyricLines: View {
    @ObservedObject var store: MusicStore
    let song: Song
    let full: Bool
    @EnvironmentObject private var extras: LibraryExtras
    @ViewState private var lines: [LibraryLyric]?
    @ViewState private var failed = false
    @ViewState private var attempt = 0
    private var active: Int? { lines?.lastIndex { line in line.seconds.map { $0 <= store.position } ?? false } }

    var body: some View {
        Group {
            if failed {
                HStack { Text("歌词未能载入").foregroundStyle(Brand.muted); Button("重试") { attempt += 1 } }
            } else if let lines {
                if lines.isEmpty { Text("暂无歌词").foregroundStyle(Brand.muted) }
                else if full {
                    ScrollViewReader { reader in
                        ScrollView {
                            LazyVStack(alignment: .leading, spacing: 14) {
                                ForEach(lines.indices, id: \.self) { i in line(lines[i], active: active == i).id(i) }
                            }.frame(maxWidth: .infinity, alignment: .leading)
                        }.onChange(of: active, initial: true) { _, i in if let i { reader.scrollTo(i, anchor: .center) } }
                    }
                } else {
                    let start = min(max(0, (active ?? 0) - 1), max(0, lines.count - 3))
                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(start..<min(start + 3, lines.count), id: \.self) { i in line(lines[i], active: active == i) }
                    }
                }
            } else { ProgressView("正在读取歌词").controlSize(.small) }
        }
        .task(id: attempt) {
            failed = false; lines = nil
            do {
                let result = try await extras.lyrics(for: song, store: store)
                if !Task.isCancelled { lines = result }
            } catch { if !Task.isCancelled { failed = true } }
        }
    }
    @ViewBuilder private func line(_ value: LibraryLyric, active: Bool) -> some View {
        let text = Text(verbatim: value.text).font(full ? .title3.weight(.semibold) : .body.weight(.medium))
            .foregroundStyle(active ? Brand.accentText : Brand.muted).multilineTextAlignment(.leading)
        if let seconds = value.seconds {
            Button { store.seek(seconds) } label: { text }.buttonStyle(.plain).help("跳到 \(playbackTime(seconds))")
                .accessibilityAddTraits(active ? .isSelected : [])
        } else { text }
    }
}

/// The drag has its own draft: clock ticks and network echoes never pull the thumb away from the pointer.
private struct CommitSlider: View {
    let label: String
    let value: Double
    let maximum: Double
    let format: (Double) -> String
    let commit: (Double) -> Void
    @Binding var draft: Double?
    var body: some View {
        Slider(value: Binding(get: { min(maximum, max(0, draft ?? value)) }, set: { v in
            if draft != nil { draft = v } else { commit(v) }
        }), in: 0...maximum, onEditingChanged: { editing in
            if editing { draft = value } else if let v = draft { draft = nil; commit(v) }
        }) { Text(verbatim: label) }
        .labelsHidden().controlSize(.small).accessibilityLabel(label).accessibilityValue(format(draft ?? value))
    }
}

private struct VolumeControl: View {
    let store: MusicStore
    let device: ConnectDevice
    let showsValue: Bool
    @ViewState private var draft: Double?
    private var value: Double { device.muted ? 0 : device.volume }
    private var label: String { "「\(device.name)」的音量" }
    private func percent(_ value: Double) -> String { "\(Int((value * 100).rounded()))%" }
    var body: some View {
        HStack(spacing: 4) {
            control(device.muted ? "取消静音：\(device.name)" : "静音：\(device.name)", device.muted || value == 0 ? "speaker.slash.fill" : "speaker.wave.2.fill") {
                store.setDeviceVolume(device.id, muted: !device.muted)
            }
            CommitSlider(label: label, value: value, maximum: 1, format: percent, commit: { v in
                store.setDeviceVolume(device.id, volume: v, muted: false)
            }, draft: $draft).help(label)
            if showsValue { Text(verbatim: percent(draft ?? value)).font(.caption.monospacedDigit()).foregroundStyle(Brand.muted).frame(width: 38, alignment: .trailing) }
        }.disabled(!device.canPlay || (device.id != store.deviceID && !store.connected))
    }
}

struct TransportBar: View {
    @ObservedObject var store: MusicStore
    let showDevices: () -> Void
    let showQueue: (() -> Void)?
    let showNow: (() -> Void)?
    init(store: MusicStore, showDevices: @escaping () -> Void, showQueue: @escaping () -> Void, showNow: @escaping () -> Void) {
        self.store = store; self.showDevices = showDevices; self.showQueue = showQueue; self.showNow = showNow
    }
    // The original, devices-only bar remains callable by older hosts.
    init(store: MusicStore, showDevices: @escaping () -> Void) {
        self.store = store; self.showDevices = showDevices; self.showQueue = nil; self.showNow = nil
    }
    @ViewState private var fallbackPage: InspectorPage = .now
    @ViewState private var fallbackInspector = false
    private func open(_ page: InspectorPage, _ callback: (() -> Void)?) {
        if let callback { callback() } else { fallbackPage = page; fallbackInspector = true }
    }
    @ViewState private var draft: Double?
    @ViewState private var lyrics = false
    @ViewState private var volumePopover = false
    private var length: Double { store.duration.isFinite ? max(0, store.duration) : 0 }
    private var position: Double { min(length, max(0, store.position.isFinite ? store.position : 0)) }

    var body: some View {
        GeometryReader { proxy in
            let width = proxy.size.width, compact = width < 880
            HStack(spacing: compact ? 8 : 20) {
                HStack(spacing: 6) {
                    Button { open(.now, showNow) } label: {
                        if let song = store.current { TrackLabel(store: store, song: song, qualityBadge: store.qualityBadge) }
                        else { HStack { CoverArt(store: store, song: nil).frame(width: 38, height: 38); Text("尚未播放").foregroundStyle(Brand.muted) } }
                    }.buttonStyle(.plain).help("打开播放面板")
                    if let song = store.current { LikeControl(store: store, song: song) }
                }.frame(maxWidth: .infinity, alignment: .leading)
                VStack(spacing: 2) {
                    HStack(spacing: compact ? 4 : 12) {
                        control("随机播放", "shuffle", selected: store.playbackOrder.isShuffled) { store.setPlaybackOrder(store.playbackOrder.isShuffled ? .default : .shuffleTracks) }
                            .accessibilityValue(store.playbackOrder.isShuffled ? "开" : "关")
                        control("上一首", "backward.end.fill", action: store.previous).keyboardShortcut(.leftArrow, modifiers: .command).disabled(store.current == nil)
                        Button(action: store.toggle) {
                            Image(systemName: store.playing ? "pause.fill" : "play.fill").foregroundStyle(Brand.onPlayButton)
                                .frame(width: 36, height: 36).background(Brand.playButton, in: Circle())
                        }.buttonStyle(.plain).accessibilityLabel(store.playing ? "暂停" : "播放").help("播放或暂停（⇧⌘P）")
                            .keyboardShortcut("p", modifiers: [.command, .shift]).disabled(store.current == nil && store.queueEntries.isEmpty)
                        control("下一首", "forward.end.fill", action: store.next).keyboardShortcut(.rightArrow, modifiers: .command)
                            .disabled(store.current == nil && store.queueEntries.isEmpty)
                        control("循环播放", store.playbackOrder == .repeatOne ? "repeat.1" : "repeat", selected: [.repeatOne, .repeatAll].contains(store.playbackOrder)) {
                            store.setPlaybackOrder(store.playbackOrder == .repeatAll ? .repeatOne : store.playbackOrder == .repeatOne ? .default : .repeatAll)
                        }.accessibilityValue(store.playbackOrder == .repeatAll ? "列表循环" : store.playbackOrder == .repeatOne ? "单曲循环" : "关")
                    }
                    HStack(spacing: 5) {
                        Text(verbatim: playbackTime(draft ?? position))
                        CommitSlider(label: "播放进度", value: position, maximum: max(1, length), format: playbackTime,
                                     commit: { store.seek(min(length, $0)) }, draft: $draft).disabled(length <= 0 || store.current == nil)
                        Text(verbatim: playbackTime(length))
                    }.font(.caption.monospacedDigit()).foregroundStyle(Brand.muted)
                }.frame(width: min(460, width * (compact ? 0.38 : 0.36)))
                HStack(spacing: compact ? 3 : 6) {
                    if !compact { control("歌词", "quote.bubble") { lyrics = true }.disabled(store.current == nil) }
                    control("播放队列", "list.bullet") { open(.queue, showQueue) }
                    control("播放设备", "hifispeaker.2", selected: store.activeDeviceName != nil, action: showDevices)
                    if compact {
                        control("调整音量", "speaker.wave.2") { volumePopover.toggle() }.popover(isPresented: $volumePopover) {
                            VolumeControl(store: store, device: store.outputDevice, showsValue: true).id(store.outputDevice.id).frame(width: 210).padding(10)
                        }
                        control("歌词", "quote.bubble") { lyrics = true }.disabled(store.current == nil)
                    } else { VolumeControl(store: store, device: store.outputDevice, showsValue: false).id(store.outputDevice.id).frame(width: 102) }
                }.frame(maxWidth: .infinity, alignment: .trailing)
            }.padding(.horizontal, compact ? 12 : 20).frame(height: 76)
        }.frame(height: 76).background(Brand.window).foregroundStyle(Brand.text)
            .onChange(of: store.current?.id) { _, _ in draft = nil }
            .popover(isPresented: $fallbackInspector) { PlaybackInspector(store: store, page: $fallbackPage).frame(width: 340, height: 480) }
            .sheet(isPresented: $lyrics) { LyricsSheet(store: store) }
    }
}

struct RemotePlaybackBanner: View {
    @ObservedObject var store: MusicStore
    let showDevices: () -> Void
    var body: some View {
        if let name = store.activeDeviceName ?? store.lastDeviceName {
            let active = store.activeDeviceName != nil
            Button(action: showDevices) {
                HStack(spacing: 6) {
                    Spacer()
                    Image(systemName: active ? "hifispeaker.fill" : "clock")
                    Text(active ? (store.playing ? "正在「\(name)」上播放" : "已在「\(name)」上暂停") : "上次在「\(name)」播放").lineLimit(1)
                    Image(systemName: "chevron.right").imageScale(.small)
                }.font(.caption.weight(.semibold)).padding(.horizontal, 12).frame(height: 26)
                    .foregroundStyle(active ? Brand.ink : Brand.muted).background(active ? Brand.accent : Brand.raised)
            }.buttonStyle(.plain).help("查看播放设备").padding(.horizontal, 8).padding(.top, 5)
        }
    }
}
#endif
