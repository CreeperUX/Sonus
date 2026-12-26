#if os(macOS)
import SwiftUI
import SonusCore

/// An album, an artist or a playlist, wherever it is shown.
struct DesktopItem: Identifiable {
    var id: DesktopRoute { route }
    let route: DesktopRoute
    let title: String
    let subtitle: String
    let coverID: String?
    let tracks: [Song]
    let count: Int
    /// An album's one artist.
    var artistID: String?

    init(_ album: AlbumGroup) {
        self.init(route: .album(album.id), title: album.title, subtitle: album.artist,
                  coverID: album.cover.coverArt, tracks: album.tracks, count: album.tracks.count)
        if let artist = album.tracks.first?.artistKey, album.tracks.allSatisfy({ $0.artistKey == artist }) { artistID = artist }
    }
    init(_ artist: ArtistGroup) {
        self.init(route: .artist(artist.id), title: artist.name, subtitle: "艺人", coverID: artist.cover?.coverArt,
                  tracks: artist.tracks, count: artist.tracks.count)
    }
    init(_ list: LibraryPlaylist) {
        let kind = list.isSmart ? "智能歌单" : "歌单"
        self.init(route: .playlist(list.id), title: list.name, subtitle: list.owner.isEmpty ? kind : "\(kind) · \(list.owner)",
                  coverID: list.coverArt, tracks: [], count: list.songCount)
    }
    private init(route: DesktopRoute, title: String, subtitle: String, coverID: String?, tracks: [Song], count: Int) {
        self.route = route; self.title = title; self.subtitle = subtitle; self.coverID = coverID; self.tracks = tracks; self.count = count
    }
    static func liked(count: Int) -> Self {
        Self(route: .liked, title: "我喜欢的音乐", subtitle: Words.songs(count), coverID: nil, tracks: [], count: count)
    }
    static func library(_ songs: [Song]) -> Self {
        Self(route: .songs, title: "全部歌曲", subtitle: Words.songs(songs.count), coverID: nil, tracks: songs, count: songs.count)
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
        switch route { case .artist: return "person.fill"; case .playlist: return "music.note.list"; case .songs: return "books.vertical.fill"; default: return "opticaldisc" }
    }
    var kind: String { switch route { case .artist: return "艺人"; case .album: return "专辑"; case .songs: return "音乐库"; default: return "歌单" } }
}

struct DesktopArtwork: View {
    let store: MusicStore
    let item: DesktopItem
    var size = CoverSize.card
    var body: some View {
        if item.route == .liked {
            GeometryReader { geo in
                ZStack {
                    LinearGradient(colors: [Brand.amber, Brand.gold], startPoint: .bottomLeading, endPoint: .topTrailing)
                    Image(systemName: "heart.fill").font(.system(size: geo.size.width * 0.39)).foregroundStyle(Brand.ink)
                }
            }.aspectRatio(1, contentMode: .fit).clipShape(CoverShape()).accessibilityHidden(true)
        } else if item.artist {
            CoverArt(store: store, coverID: item.coverID, symbol: item.symbol, size: size).clipShape(Circle())
        } else { CoverArt(store: store, coverID: item.coverID, symbol: item.symbol, size: size) }
    }
}

/// A page's or a card's play button: what plays already pauses and goes on (rule P4).
struct DesktopPlayDisc: View {
    let name: String
    var side: CGFloat = 34
    var context: PlaybackContext? = nil
    let play: () -> Void
    @EnvironmentObject private var now: DesktopNowPlaying
    @ViewState private var hovered = false
    var body: some View {
        let playing = now.playing && context?.isSame(as: now.context) == true
        let label = (playing ? "暂停 " : "播放 ") + name
        Button(action: play) {
            Image(systemName: playing ? "pause.fill" : "play.fill").font(.system(size: side * 0.39, weight: .semibold)).offset(x: playing ? 0 : 1)
                .frame(width: side, height: side).foregroundStyle(Brand.ink).background(hovered ? Brand.accentHi : Brand.pagePlay, in: Circle())
        }.buttonStyle(.plain).onHover { hovered = $0 }.help(label).accessibilityLabel(Text(verbatim: label))
    }
}

/// (It opens its page by itself: with a closure for that, no card is like the one before, and all of them were made anew for each
/// step while the window's size is changed.)
struct DesktopSleeveCard: View {
    let store: MusicStore
    let item: DesktopItem
    @EnvironmentObject private var actions: DesktopActions
    @Environment(\.everyControl) private var every
    @ViewState private var hovered = false
    @FocusState private var focused: Bool
    @FocusState private var playFocused: Bool
    private func open() { actions.navigate(item.route) }
    var body: some View {
        let active = hovered || focused || playFocused
        VStack(alignment: .leading, spacing: 8) {
            ZStack(alignment: .bottomTrailing) {
                Button(action: open) { DesktopArtwork(store: store, item: item).contentShape(Rectangle()) }
                    .buttonStyle(.plain).focused($focused)
                    .accessibilityLabel(Text("打开\(item.kind)：\(item.title)"))
                if item.count > 0 && (active || every) {
                    DesktopPlayDisc(name: item.title, side: 40, context: item.context) { actions.toggle(item) }.focused($playFocused).padding(6)
                        .opacity(active ? 1 : 0).allowsHitTesting(active)
                }
            }
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: item.title).font(.system(size: FontSize.songTitle, weight: .semibold)).lineLimit(1)
                Text(verbatim: item.subtitle).font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted).lineLimit(1)
            }.onTapGesture(perform: open).accessibilityHidden(true)
        }
        .onHover { hovered = $0 }.help("\(item.title) · \(item.subtitle)")
        .contextMenu { DesktopItemMenu(item: item) }
        .accessibilityAction(named: Text("播放")) { if item.count > 0 { actions.toggle(item) } }
    }
}

private struct DesktopQuickTile: View {
    let store: MusicStore
    let item: DesktopItem
    @EnvironmentObject private var actions: DesktopActions
    @ViewState private var hovered = false
    @FocusState private var focus: Target?
    private enum Target { case open, play }
    private func open() { actions.navigate(item.route) }
    var body: some View {
        HStack(spacing: 0) {
            Button(action: open) {
                HStack(spacing: 11) {
                    DesktopArtwork(store: store, item: item, size: .row).frame(width: 56, height: 56)
                    Text(verbatim: item.title).font(.system(size: FontSize.songTitle, weight: .semibold)).lineLimit(2).multilineTextAlignment(.leading)
                    Spacer(minLength: 0)
                }.contentShape(Rectangle())
            }.buttonStyle(.plain).focused($focus, equals: .open).accessibilityLabel(Text("打开\(item.title)"))
            if item.count > 0 {
                DesktopPlayDisc(name: item.title, side: 32, context: item.context) { actions.toggle(item) }.focused($focus, equals: .play).padding(.horizontal, 8)
                    .opacity(hovered || focus != nil ? 1 : 0).allowsHitTesting(hovered || focus != nil)
            }
        }.background(hovered || focus != nil ? Brand.tileHover : Brand.tile, in: RoundedRectangle(cornerRadius: Corner.row))
            .onHover { hovered = $0 }
            .contextMenu { DesktopItemMenu(item: item) }
    }
}

extension DesktopPage {
    @ViewBuilder var home: some View {
        chips(["专辑", "歌单", "艺人"])
        TimelineView(.periodic(from: .now, by: 60)) { context in
            heading(Words.greeting(hour: Calendar.current.component(.hour, from: context.date)), page: true)
        }
        let recent = index.recent.prefix(8).map(DesktopItem.init)
        let quick = [liked] + Array(recent.prefix(3)) + playlists.prefix(2) + recent.dropFirst(3)
        LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 8), count: width >= 1000 ? 4 : width >= 425 ? 2 : 1), spacing: 8) {
            ForEach(quick.prefix(8)) { item in
                DesktopQuickTile(store: store, item: item)
            }
        }.accessibilityLabel("快捷入口")
        if filter == nil || filter == "专辑" { shelf("最近播放", index.recent, item: DesktopItem.init) }
        if filter == nil || filter == "歌单" { shelf("你的歌单", [liked] + playlists) }
        if filter == nil || filter == "艺人" { shelf("你常听的艺人", index.topArtists, item: DesktopItem.init) }
        if filter == nil || filter == "专辑" {
            shelf("高解析度收藏", index.hiRes, item: DesktopItem.init)
            shelf("最近添加", index.added, item: DesktopItem.init)
            shelf("很久没听了", index.forgotten, item: DesktopItem.init)
        }
        if index.tracks.isEmpty { empty("音乐库里还没有歌曲", "在服务器上添加音乐后，就能从这里开始播放。", symbol: "music.note") }
        else if filter == "艺人" && index.topArtists.isEmpty {
            empty("还没有常听的艺人", "服务器记录播放次数后，会在这里列出常听的艺人。", symbol: "person.2")
        }
    }
}
#endif
