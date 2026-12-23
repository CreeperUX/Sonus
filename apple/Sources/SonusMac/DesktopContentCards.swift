#if os(macOS)
import SwiftUI
import SonusCore

struct DesktopItem: Identifiable {
    var id: DesktopRoute { route }
    let route: DesktopRoute
    let title: String
    let subtitle: String
    let coverID: String?
    let tracks: [Song]
    let count: Int

    init(_ album: AlbumGroup) {
        self.init(route: .album(album.id), title: album.title, subtitle: album.artist,
                  coverID: album.cover.coverArt, tracks: album.tracks, count: album.tracks.count)
    }
    init(_ artist: ArtistGroup) {
        self.init(route: .artist(artist.id), title: artist.name, subtitle: "艺人", coverID: artist.cover?.coverArt,
                  tracks: artist.tracks, count: artist.tracks.count)
    }
    init(_ list: LibraryPlaylist) {
        self.init(route: .playlist(list.id), title: list.name, subtitle: list.owner.isEmpty ? "歌单" : list.owner + " 的歌单",
                  coverID: list.coverArt, tracks: [], count: list.songCount)
    }
    private init(route: DesktopRoute, title: String, subtitle: String, coverID: String?, tracks: [Song], count: Int) {
        self.route = route; self.title = title; self.subtitle = subtitle; self.coverID = coverID; self.tracks = tracks; self.count = count
    }
    static func liked(count: Int) -> Self {
        Self(route: .liked, title: "我喜欢的音乐", subtitle: "\(count) 首歌曲", coverID: nil, tracks: [], count: count)
    }
    /// What its songs come from, as the other clients name it.
    var context: PlaybackContext {
        switch route {
        case .album(.server(let id)): return PlaybackContext(kind: "album", id: id, label: title)
        case .album(.metadata(let album, let artist)): return PlaybackContext(kind: "album", id: album + "\n" + artist, label: title)
        case .artist(let id): return PlaybackContext(kind: "artist", id: id, label: title)
        case .playlist(let id): return PlaybackContext(kind: "playlist", id: id, label: title)
        case .liked: return .liked
        default: return .library
        }
    }
    var artist: Bool { if case .artist = route { return true }; return false }
    var symbol: String {
        switch route { case .artist: return "person.fill"; case .playlist: return "music.note.list"; default: return "opticaldisc" }
    }
    var kind: String { switch route { case .artist: return "艺人"; case .album: return "专辑"; default: return "歌单" } }
}

struct DesktopArtwork: View {
    let store: MusicStore
    let item: DesktopItem
    var body: some View {
        if item.route == .liked {
            GeometryReader { geo in
                ZStack {
                    LinearGradient(colors: [Brand.amber, Brand.gold], startPoint: .bottomLeading, endPoint: .topTrailing)
                    Image(systemName: "heart.fill").font(.system(size: geo.size.width * 0.39)).foregroundStyle(Brand.ink)
                }
            }.aspectRatio(1, contentMode: .fit).clipShape(RoundedRectangle(cornerRadius: 6)).accessibilityHidden(true)
        } else if item.artist {
            CoverArt(store: store, coverID: item.coverID, symbol: item.symbol).clipShape(Circle())
        } else { CoverArt(store: store, coverID: item.coverID, symbol: item.symbol) }
    }
}

/// A page's or a card's play button: what plays already pauses and goes on (rule P4).
struct DesktopPlayDisc: View {
    let name: String
    var side: CGFloat = 34
    var context: PlaybackContext? = nil
    let play: () -> Void
    @EnvironmentObject private var now: DesktopNowPlaying
    var body: some View {
        let playing = now.playing && context?.isSame(as: now.context) == true
        let label = (playing ? "暂停 " : "播放 ") + name
        Button(action: play) {
            Image(systemName: playing ? "pause.fill" : "play.fill").font(.system(size: side * 0.39, weight: .semibold)).offset(x: playing ? 0 : 1)
                .frame(width: side, height: side).foregroundStyle(Brand.onPlayButton).background(Brand.playButton, in: Circle())
        }.buttonStyle(.plain).help(label).accessibilityLabel(Text(verbatim: label))
    }
}

struct DesktopSleeveCard: View {
    let store: MusicStore
    let item: DesktopItem
    let open: () -> Void
    let play: () -> Void
    @ViewState private var hovered = false
    @FocusState private var focused: Bool
    @FocusState private var playFocused: Bool
    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ZStack(alignment: .bottomTrailing) {
                Button(action: open) { DesktopArtwork(store: store, item: item).contentShape(Rectangle()) }
                    .buttonStyle(.plain).focused($focused)
                    .accessibilityLabel(Text("打开\(item.kind)：\(item.title)"))
                if item.count > 0 {
                    DesktopPlayDisc(name: item.title, context: item.context, play: play).focused($playFocused).padding(6)
                        .opacity(hovered || focused || playFocused ? 1 : 0)
                        .allowsHitTesting(hovered || focused || playFocused)
                }
            }
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: item.title).font(.headline).lineLimit(1)
                Text(verbatim: item.subtitle).font(.callout).foregroundStyle(Brand.muted).lineLimit(1)
            }.onTapGesture(perform: open).accessibilityHidden(true)
        }
        .onHover { hovered = $0 }.help("\(item.title) · \(item.subtitle)")
        .contextMenu { Button("打开", action: open); Button("播放", action: play).disabled(item.count == 0) }
        .accessibilityAction(named: Text("播放")) { if item.count > 0 { play() } }
    }
}

private struct DesktopQuickTile: View {
    let store: MusicStore
    let item: DesktopItem
    let open: () -> Void
    let play: () -> Void
    @ViewState private var hovered = false
    @FocusState private var focus: Target?
    private enum Target { case open, play }
    var body: some View {
        HStack(spacing: 0) {
            Button(action: open) {
                HStack(spacing: 11) {
                    DesktopArtwork(store: store, item: item).frame(width: 56, height: 56)
                    Text(verbatim: item.title).font(.headline).lineLimit(2).multilineTextAlignment(.leading)
                    Spacer(minLength: 0)
                }.contentShape(Rectangle())
            }.buttonStyle(.plain).focused($focus, equals: .open).accessibilityLabel(Text("打开\(item.title)"))
            if item.count > 0 {
                DesktopPlayDisc(name: item.title, side: 29, context: item.context, play: play).focused($focus, equals: .play).padding(.horizontal, 8)
                    .opacity(hovered || focus != nil ? 1 : 0).allowsHitTesting(hovered || focus != nil)
            }
        }.background(hovered || focus != nil ? Brand.text.opacity(0.16) : Brand.text.opacity(0.09), in: RoundedRectangle(cornerRadius: 6))
            .onHover { hovered = $0 }
            .contextMenu { Button("打开", action: open); Button("播放", action: play).disabled(item.count == 0) }
    }
}

extension DesktopPage {
    @ViewBuilder var home: some View {
        chips(["全部", "专辑", "歌单", "艺人"])
        TimelineView(.periodic(from: .now, by: 60)) { context in
            let hour = Calendar.current.component(.hour, from: context.date)
            heading(hour < 5 ? "夜深了" : hour < 12 ? "早上好" : hour < 18 ? "下午好" : "晚上好", page: true)
        }
        let recent = index.recent.prefix(8).map(DesktopItem.init)
        let quick = [liked] + Array(recent.prefix(3)) + playlists.prefix(2) + recent.dropFirst(3)
        LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 8), count: width >= 1000 ? 4 : width >= 425 ? 2 : 1), spacing: 8) {
            ForEach(quick.prefix(8)) { item in
                DesktopQuickTile(store: store, item: item, open: { navigate(item.route) }, play: { play(item) })
            }
        }.accessibilityLabel("快捷入口")
        if filter == "全部" || filter == "专辑" { shelf("最近播放", index.recent, item: DesktopItem.init) }
        if filter == "全部" || filter == "歌单" { shelf("你的歌单", [liked] + playlists) }
        if filter == "全部" || filter == "艺人" { shelf("你常听的艺人", index.topArtists, item: DesktopItem.init) }
        if filter == "全部" || filter == "专辑" {
            shelf("高解析度收藏", index.hiRes, item: DesktopItem.init)
            shelf("最近添加到媒体库", index.added, item: DesktopItem.init)
            shelf("很久没听了", index.forgotten, item: DesktopItem.init)
        }
        if index.tracks.isEmpty { empty("媒体库还没有歌曲", "在服务器添加音乐后，就能从这里开始播放。", symbol: "music.note") }
        else if filter == "艺人" && index.topArtists.isEmpty {
            empty("还没有常听的艺人", "服务器记录播放次数后，会在这里列出常听的艺人。", symbol: "person.2")
        } else if filter == "专辑" && recent.isEmpty && index.added.isEmpty && index.hiRes.isEmpty {
            empty("暂时没有专辑推荐", "可以前往曲库浏览全部专辑。", symbol: "square.stack")
            Button("浏览专辑") { navigate(.albums) }
        }
    }
}
#endif
