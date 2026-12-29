#if os(macOS)
import SwiftUI
import SonusCore
import UniformTypeIdentifiers

/// The three things the right panel shows (rule N2).
enum InspectorPage: String, CaseIterable {
    case now = "正在播放", queue = "播放队列", devices = "连接到设备"

    static var first: Self {
        #if DEBUG
        // For the pictures of tools/capture-pages.sh.
        if let page = VisualCheck.argument("--panel") { return page == "queue" ? .queue : page == "devices" ? .devices : .now }
        #endif
        return .now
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
    let index: LibraryIndex
    @EnvironmentObject private var actions: DesktopActions

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Picker("右侧面板", selection: $page) { ForEach(InspectorPage.allCases, id: \.self) { Text(verbatim: $0.rawValue).tag($0) } }
                .pickerStyle(.segmented).labelsHidden().tint(Brand.accent)
            ScrollViewReader { reader in
                ScrollView {
                    VStack(alignment: .leading, spacing: 16) {
                        switch page {
                        case .now: nowPlaying
                        case .queue: PlaybackQueue(store: store) { reader.scrollTo($0) }
                        case .devices: PlaybackDevices(store: store)
                        }
                    }.frame(maxWidth: .infinity, alignment: .leading)
                }.id(page)
            }
        }
        .padding(16).frame(maxHeight: .infinity, alignment: .top)
        .foregroundStyle(Brand.text)
    }

    /// The cover, the song, then four cards: 歌词, 音频信息, 关于艺人, 接下来播放.
    @ViewBuilder private var nowPlaying: some View {
        if let song = store.current {
            if let label = store.contextLabel { Text(verbatim: label).font(.system(size: FontSize.secondary, weight: .semibold)).foregroundStyle(Brand.muted).lineLimit(1) }
            CoverArt(store: store, song: song).frame(maxWidth: .infinity).contextMenu { DesktopSongMenu(song: song) }
            HStack(alignment: .top) {
                VStack(alignment: .leading, spacing: 5) {
                    Button { actions.navigate(.album(song.albumKey)) } label: { Text(verbatim: song.title).font(Brand.title(FontSize.section)).multilineTextAlignment(.leading) }.help("查看专辑")
                    Button { actions.navigate(.artist(song.artistKey)) } label: { Text(verbatim: song.artist).font(.system(size: FontSize.songTitle, weight: .medium)).foregroundStyle(Brand.muted) }.help("查看艺人")
                }.buttonStyle(.plain)
                Spacer(minLength: 4)
                LikeControl(song: song)
            }
            card {
                HStack {
                    title("歌词"); Spacer()
                    IconControl("打开歌词页面", "arrow.up.left.and.arrow.down.right") { actions.navigate(.lyrics) }
                }
                LyricLines(store: store, song: song, full: false).id(song.id)
            }
            card { title("音频信息"); FactList(facts: SongFacts.file(song)) }
            if let artist = index.artist(song.artistKey) { AboutArtistCard(store: store, artist: artist).id(artist.id) }
            card {
                HStack {
                    title("接下来播放"); Spacer()
                    Button("打开播放队列") { page = .queue }.buttonStyle(.link)
                }
                if let next = store.nextSong { TrackLabel(store: store, song: next) }
                else { Text(verbatim: noNext).foregroundStyle(Brand.muted) }
            }
        } else {
            VStack(alignment: .leading, spacing: 12) {
                RoundedRectangle(cornerRadius: Corner.panel).fill(Brand.raised).aspectRatio(1, contentMode: .fit)
                    .overlay { Image(systemName: "music.note").font(.system(size: 32, weight: .light)).foregroundStyle(Brand.muted) }
                    .accessibilityHidden(true)
                Text("还没有播放任何歌曲").font(.system(size: FontSize.songTitle, weight: .medium)).foregroundStyle(Brand.muted)
            }
        }
    }
    private var noNext: String {
        store.stopAfterCurrent ? "播完当前歌曲后停止" : store.playbackOrder == .repeatOne ? "单曲循环" : store.playbackOrder == .random ? "每次随便抽一首" : "队列里没有歌曲"
    }
    private func title(_ text: String) -> some View { Text(verbatim: text).font(.system(size: FontSize.songTitle, weight: .semibold)).accessibilityAddTraits(.isHeader) }
    private func card<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 12, content: content)
            .padding(14).frame(maxWidth: .infinity, alignment: .leading).background(Brand.raised, in: RoundedRectangle(cornerRadius: Corner.panel))
    }
}

/// 关于艺人
private struct AboutArtistCard: View {
    let store: MusicStore
    let artist: ArtistGroup
    @EnvironmentObject private var actions: DesktopActions
    @EnvironmentObject private var extras: LibraryExtras
    @ViewState private var about: ArtistBiography?
    var body: some View {
        Button { actions.navigate(.artist(artist.id)) } label: {
            VStack(alignment: .leading, spacing: 10) {
                Text("关于艺人").font(.system(size: FontSize.songTitle, weight: .semibold))
                HStack(spacing: 12) {
                    CoverArt(store: store, coverID: artist.cover?.coverArt, symbol: "person.fill", size: .row).clipShape(Circle()).frame(width: 56, height: 56)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(verbatim: artist.name).font(.system(size: FontSize.songTitle, weight: .semibold)).lineLimit(2)
                        Text(verbatim: "\(artist.albums.count) 张专辑，\(Words.songs(artist.tracks.count))").font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted)
                    }
                }
                if let about { Text(verbatim: about.text).font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted).lineLimit(4).multilineTextAlignment(.leading) }
            }.padding(14).frame(maxWidth: .infinity, alignment: .leading).background(Brand.raised, in: RoundedRectangle(cornerRadius: Corner.panel)).contentShape(Rectangle())
        }.buttonStyle(.plain).help("查看艺人").task { about = try? await extras.biography(of: artist.id, store: store) }
    }
}

/// 播放队列 (rules Q1 and Q2): what plays, the songs queued by hand, and what is left of the list, by its name.
private struct PlaybackQueue: View {
    @ObservedObject var store: MusicStore
    /// Scrolls just far enough to see this entry.
    let reveal: (String) -> Void
    @ViewState private var drag: (ticket: UUID, snapshot: [PlaybackQueueEntry], key: String)?
    @ViewState private var moving = false
    /// Where the focus goes by the keys. The row takes it when it is there: it may be new, or out of sight until now.
    private struct Goal: Equatable { let id = UUID(); let key: String }
    @ViewState private var going: Goal?
    @FocusState private var focused: String?
    @Environment(\.everyControl) private var every

    var body: some View {
        if let current = store.current {
            VStack(alignment: .leading, spacing: 9) {
                Text("正在播放").font(.system(size: FontSize.songTitle, weight: .semibold)).accessibilityAddTraits(.isHeader)
                HStack {
                    TrackLabel(store: store, song: current); Spacer(minLength: 4)
                    PlayingMark(playing: store.playing)
                }.contextMenu { DesktopSongMenu(song: current) }
                    .accessibilityElement(children: .combine).accessibilityValue(store.playing ? "正在播放" : "已暂停")
            }
        }
        let entries = store.queueEntries
        if entries.isEmpty {
            Text("队列里没有歌曲").foregroundStyle(Brand.muted)
        } else {
            let split = entries.firstIndex(where: { !$0.manual }) ?? entries.endIndex
            section("接下来播放", entries[..<split], manual: true, snapshot: entries)
            section("接下来：\(store.contextLabel ?? "音乐库")", entries[split...], manual: false, snapshot: entries)
        }
    }

    @ViewBuilder private func section(_ title: String, _ entries: ArraySlice<PlaybackQueueEntry>, manual: Bool, snapshot: [PlaybackQueueEntry]) -> some View {
        LazyVStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(verbatim: title).font(.system(size: FontSize.songTitle, weight: .semibold)).lineLimit(1).accessibilityAddTraits(.isHeader)
                Spacer()
                if !entries.isEmpty { Button("清除") { store.clearQueue(manual: manual) }.buttonStyle(.link).accessibilityLabel("清除“\(title)”") }
            }.padding(.bottom, 6)
            ForEach(entries) { entry in row(entry, entries, manual: manual, snapshot: snapshot) }
            // The end of the part, and all of it when it is empty: something can be dropped there.
            Text(entries.isEmpty ? "拖到这里" : " ").font(.caption).foregroundStyle(Brand.muted).padding(.vertical, 4)
                .frame(maxWidth: .infinity, alignment: .leading).accessibilityHidden(true)
                .modifier(QueueDropTarget { accept($0, before: nil, manual: manual) })
        }
    }

    private func row(_ entry: PlaybackQueueEntry, _ entries: ArraySlice<PlaybackQueueEntry>, manual: Bool, snapshot: [PlaybackQueueEntry]) -> some View {
        // (Read here, by the queue: what a row reads by itself while it is drawn is not looked at again when it changes.)
        let song = store.song(for: entry), chosen = focused == entry.id, aim = going, every = every
        let up: (() -> Void)? = entry == entries.first ? nil : { shift(entry, by: -1) }
        let down: (() -> Void)? = entry == entries.last ? nil : { shift(entry, by: 1) }
        let play: () -> Void = { if snapshot == store.queueEntries { store.jump(to: entry) } }
        let menu = DesktopSongMenu(song: song, place: .queue(play: play, remove: { store.remove(entry) }, up: up, down: down))
        return PointerRow(chosen: chosen) { pointer in
            let active = pointer.rests || chosen
            HStack(spacing: 8) {
                Image(systemName: "line.3.horizontal").font(.caption).foregroundStyle(Brand.muted).opacity(active ? 1 : 0.35)
                    .frame(width: 14, height: 40).contentShape(Rectangle()).help("拖动以调整次序")
                    .onDrag {
                        let ticket = QueueDragTicket(id: UUID())
                        drag = (ticket.id, snapshot, entry.id)
                        let provider = NSItemProvider(); provider.register(ticket); return provider
                    }.accessibilityHidden(true) // (the menu and Alt with the arrow keys do the same)
                // (No button: see DesktopTracks.)
                TrackLabel(store: store, song: song, side: 36).frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                    .focusable(interactions: .edit).focused($focused, equals: entry.id).focusEffectDisabled()
                    .onChange(of: aim, initial: true) { _, goal in
                        guard goal?.key == entry.id else { return }
                        Task {
                            guard going == goal else { return }
                            going = nil; reveal(entry.id)
                            if !DesktopKeys.typing { focused = entry.id }
                        }
                    }
                    .simultaneousGesture(TapGesture(count: 2).onEnded { play() })
                    .onKeyPress(.return) { play(); return .handled }
                    .onKeyPress(.space, phases: [.down, .repeat]) { press in if press.phase == .down { store.toggle() }; return .handled }
                    .onKeyPress(.delete) { store.remove(entry); return .handled }
                    .onKeyPress(keys: [.upArrow, .downArrow]) { press in
                        let isDown = press.key == .downArrow
                        if press.modifiers.contains(.option) { (isDown ? down : up)?(); return .handled }
                        guard let i = snapshot.firstIndex(of: entry), snapshot.indices.contains(i + (isDown ? 1 : -1)) else { return .ignored }
                        go(to: snapshot[i + (isDown ? 1 : -1)].id); return .handled
                    }
                    .accessibilityElement(children: .ignore).accessibilityAddTraits(.isButton)
                    .accessibilityLabel(Text(verbatim: "\(song.title)，\(song.artist)")).accessibilityHint("双击或按回车播放").accessibilityAction(.default, play)
                if pointer.ready || chosen || every {
                    Menu { menu } label: { Image(systemName: "ellipsis").frame(width: Size.minTarget, height: Size.minTarget) }
                        .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize().tint(Brand.muted).opacity(active ? 1 : 0.01)
                        .frame(width: Size.minTarget, height: Size.minTarget) // (as wide as the place kept for it)
                        .accessibilityLabel(Text("\(song.title) 的更多选项")).help("更多选项")
                } else { Color.clear.frame(width: Size.minTarget, height: Size.minTarget) }
            }.frame(height: Size.queueRow)
                // (The click itself gives the song the focus. Given a second time here it is lost.)
                .simultaneousGesture(TapGesture().onEnded { going = nil })
                .contextMenu { menu }
                .probe("queue-\(snapshot.firstIndex(of: entry) ?? -1)", focused: chosen)
                .modifier(QueueDropTarget { accept($0, before: entry.id, manual: manual) })
        }
    }

    /// One place up or down in its own part, and the focus goes with it: the song may have another key there, and so another
    /// row. A key that is held down waits for the server.
    private func shift(_ entry: PlaybackQueueEntry, by step: Int) {
        guard !moving else { return }
        moving = true
        Task {
            if let key = await store.shift(entry.id, by: step), !DesktopKeys.typing { go(to: key) }
            moving = false
        }
    }
    private func go(to key: String) {
        let goal = Goal(key: key)
        going = goal; reveal(key)
        Task {
            for _ in 0..<20 {
                try? await Task.sleep(for: .milliseconds(50))
                guard going == goal else { return }
                reveal(key)
            }
            going = nil // (it is not in the queue any more)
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
}

/// 连接到设备 (rule C1): the device that sounds, with its volume; the others under it, a click moves playback there.
private struct PlaybackDevices: View {
    @ObservedObject var store: MusicStore
    var body: some View {
        let activeID = store.activeDeviceID
        if activeID != nil {
            let active = store.outputDevice
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 10) {
                    Image(systemName: Self.symbol(active)).font(.system(size: 20)).foregroundStyle(Brand.accentText)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(verbatim: name(active)).font(.system(size: FontSize.songTitle, weight: .semibold)).foregroundStyle(Brand.accentText)
                        Text(verbatim: status).font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted).lineLimit(2)
                    }
                }.accessibilityElement(children: .combine)
                VolumeControl(store: store, device: active, name: name(active), showsValue: true).id(active.id)
            }.padding(14).frame(maxWidth: .infinity, alignment: .leading).background(Brand.raised, in: RoundedRectangle(cornerRadius: Corner.panel))
        } else if let last = store.lastDeviceName { Text("上次在「\(last)」播放").foregroundStyle(Brand.muted) }
        let others = ([store.localDevice] + store.devices.filter { $0.id != store.deviceID }).filter { $0.id != activeID }
        if !others.isEmpty {
            Text("其他设备").font(.system(size: FontSize.songTitle, weight: .semibold)).accessibilityAddTraits(.isHeader)
            ForEach(others, id: \.id) { device in
                VStack(alignment: .leading, spacing: 4) {
                    Button { store.transfer(to: device.id) } label: {
                        HStack {
                            Image(systemName: Self.symbol(device)).frame(width: 24)
                            Text(verbatim: name(device)).font(.system(size: FontSize.songTitle, weight: .medium)).lineLimit(1); Spacer()
                            if !device.canPlay { Text("只能遥控").font(.caption).foregroundStyle(Brand.muted) }
                        }.frame(minHeight: 32).contentShape(Rectangle())
                    }.buttonStyle(.plain).disabled(!store.connected || !device.canPlay || store.current == nil).help("在这台设备上播放")
                    if device.canPlay { VolumeControl(store: store, device: device, name: name(device), showsValue: true).id(device.id) }
                }
            }
        }
        if store.supportsConnect {
            Text("没看到你的设备？在那台设备上打开 Sonus，并登录同一个账号。").font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
    private var status: String {
        let state = store.playing ? "正在播放" : "已暂停"
        return store.current.map { "\(state) · \($0.title)" } ?? "空闲"
    }
    private func name(_ device: ConnectDevice) -> String { device.id == store.deviceID ? "这台 Mac" : device.name }
    private static func symbol(_ device: ConnectDevice) -> String {
        switch device.kind {
        case "desktop", "web": return "desktopcomputer"
        case "phone": return "iphone"
        case "tablet": return "ipad"
        default: return device.canPlay ? "hifispeaker" : "appletvremote.gen1"
        }
    }
}
#endif
