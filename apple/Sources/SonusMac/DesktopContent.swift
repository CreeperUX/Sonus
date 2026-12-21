#if os(macOS)
import Combine
import SwiftUI
import SonusCore

struct DesktopContent: View {
    let store: MusicStore
    let index: LibraryIndex
    let route: DesktopRoute
    let navigate: (DesktopRoute) -> Void

    var body: some View {
        GeometryReader { proxy in
            let inset: CGFloat = proxy.size.width < 530 ? 16 : 28
            DesktopPage(store: store, index: index, route: route, navigate: navigate,
                        width: max(1, proxy.size.width - 2 * inset), inset: inset)
                .id(route)
        }
        .foregroundStyle(Brand.text)
        .background(Brand.panel)
    }
}

/// One scrolling surface per destination, including detail track lists. Route identity also
/// cancels playlist requests and resets scroll, filters and sheets on navigation.
struct DesktopPage: View {
    let store: MusicStore
    let index: LibraryIndex
    let route: DesktopRoute
    let navigate: (DesktopRoute) -> Void
    let width: CGFloat
    let inset: CGFloat
    @EnvironmentObject var extras: LibraryExtras
    @ViewState var filter = "全部"
    @ViewState var expandedShelves: Set<String> = []
    @ViewState var naming: DesktopNaming?
    @ViewState var deleting: LibraryPlaylist?
    @ViewState var request: DesktopPlayRequest?
    @ViewState var actionError: String?

    var liked: DesktopItem { .liked(count: extras.liked.count) }
    var likedTracks: [Song] { index.tracks.filter { extras.liked.contains($0.id) } }
    var playlists: [DesktopItem] { extras.playlists.map(DesktopItem.init) }

    private var backdropCover: String? {
        switch route {
        case .home: return (index.recent.first ?? index.added.first)?.cover.coverArt
        case .album(let id): return index.albums.first(where: { $0.id == id })?.cover.coverArt
        case .artist(let id): return index.artists.first(where: { $0.id == id || $0.name == id })?.cover?.coverArt
        case .playlist(let id): return extras.playlists.first(where: { $0.id == id })?.coverArt
        default: return nil
        }
    }

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 22) {
                if let error = actionError ?? extras.errorMessage { SessionMessage(message: error) }
                switch route {
                case .home: home
                case .search(let query): searchPage(query.trimmingCharacters(in: .whitespacesAndNewlines))
                case .songs: songsPage
                case .albums: collection("专辑", index.albums.map(DesktopItem.init), empty: "媒体库中还没有专辑。")
                case .artists: collection("艺人", index.artists.map(DesktopItem.init), empty: "媒体库中还没有艺人。")
                case .playlists: playlistsPage
                case .liked: detail(liked, kind: "歌单", songs: likedTracks, empty: "在歌曲的更多选项里选择“喜欢”，即可在这里找到它。")
                case .album(let id): albumPage(id)
                case .artist(let id): artistPage(id)
                case .playlist(let id):
                    if let list = extras.playlists.first(where: { $0.id == id }) {
                        DesktopPlaylistDetail(page: self, playlist: list)
                    } else { missing("找不到这个歌单", route: .playlists) }
                case .settings: EmptyView() // The shell owns settings.
                }
            }
            .padding(.horizontal, inset).padding(.top, 20).padding(.bottom, 32)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .background(alignment: .top) {
            DesktopBackdrop(cover: backdropCover, liked: route == .liked)
                .frame(height: 340).allowsHitTesting(false).accessibilityHidden(true)
        }
        .sheet(item: $naming) { action in DesktopNameSheet(action: action) { name in
            Task {
                switch action {
                case .create(let song): await extras.createPlaylist(name: name, song: song, store: store)
                case .rename(let list): await extras.renamePlaylist(list.id, name: name, store: store)
                }
            }
        } }
        .alert("删除歌单？", isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }), presenting: deleting) { list in
            Button("取消", role: .cancel) { }
            Button("删除", role: .destructive) {
                Task {
                    await extras.deletePlaylist(list.id, store: store)
                    if !extras.playlists.contains(where: { $0.id == list.id }), route == .playlist(list.id) { navigate(.playlists) }
                }
            }
        } message: { list in Text("只会删除“\(list.name)”，媒体库里的歌曲不受影响。") }
        .task(id: request?.id) {
            guard let request else { return }
            do {
                let songs = try await extras.playlistSongs(request.playlistID, store: store)
                try Task.checkCancellation()
                if let first = songs.first { store.play(first, in: songs) }
                else { actionError = "这个歌单还没有歌曲。" }
            } catch { if !Task.isCancelled { actionError = error.localizedDescription } }
        }
    }

    func play(_ item: DesktopItem) {
        actionError = nil
        request = nil
        switch item.route {
        case .playlist(let id): request = DesktopPlayRequest(playlistID: id)
        case .liked: play(likedTracks)
        default: play(item.tracks)
        }
    }
    func play(_ songs: [Song]) { if let first = songs.first { store.play(first, in: songs) } }
    func owns(_ list: LibraryPlaylist) -> Bool {
        guard let user = store.libraryAPI?.login.user, !user.isEmpty else { return false }
        return !list.readonly && list.owner == user
    }
    func heading(_ title: String, page: Bool = false) -> some View {
        Text(verbatim: title).font(.system(size: page ? (width < 420 ? 29 : 36) : 22, weight: .bold))
            .accessibilityAddTraits(.isHeader)
    }
    func empty(_ title: String, _ description: String, symbol: String) -> some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: symbol).font(.title2).foregroundStyle(Brand.accentText).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 5) {
                Text(verbatim: title).font(.headline)
                Text(verbatim: description).font(.callout).foregroundStyle(Brand.muted)
            }
        }.frame(maxWidth: .infinity, alignment: .leading).padding(18)
            .background(Brand.panel, in: RoundedRectangle(cornerRadius: 8))
    }
    func missing(_ title: String, route: DesktopRoute) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            heading(title); Button("返回曲库") { navigate(route) }
        }
    }
    func chips(_ options: [String]) -> some View {
        ScrollView(.horizontal) {
            HStack(spacing: 7) {
                ForEach(options, id: \.self) { option in
                    Button { filter = option } label: {
                        Text(verbatim: option).font(.callout.weight(.medium)).fixedSize().padding(.horizontal, 12).padding(.vertical, 6)
                            .foregroundStyle(filter == option ? Brand.onPlayButton : Brand.text)
                            .background(filter == option ? Brand.playButton : Brand.raised, in: Capsule())
                    }.buttonStyle(.plain).accessibilityAddTraits(filter == option ? .isSelected : [])
                }
            }.padding(3)
        }.scrollIndicators(.hidden).accessibilityLabel("筛选")
    }
    func grid(_ items: [DesktopItem]) -> some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: min(width, 138), maximum: 224), spacing: 14)], alignment: .leading, spacing: 20) {
            ForEach(items) { card($0) }
        }
    }
    func card(_ item: DesktopItem) -> some View {
        DesktopSleeveCard(store: store, item: item, open: { navigate(item.route) }, play: { play(item) })
    }
    func shelf(_ title: String, _ items: [DesktopItem]) -> some View { shelf(title, items, item: { $0 }) }
    @ViewBuilder func shelf<Model>(_ title: String, _ rows: [Model], item: (Model) -> DesktopItem) -> some View {
        if !rows.isEmpty {
            let expanded = expandedShelves.contains(title)
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    heading(title); Spacer()
                    if rows.count > 12 {
                        Button(expanded ? "收起" : "显示全部") {
                            if expanded { expandedShelves.remove(title) } else { expandedShelves.insert(title) }
                        }.buttonStyle(.link).accessibilityLabel(Text(expanded ? "收起\(title)" : "显示全部\(title)"))
                    }
                }
                if expanded { grid(rows.map(item)) }
                else {
                    let items = rows.prefix(12).map(item)
                    ScrollView(.horizontal) {
                        LazyHStack(alignment: .top, spacing: 14) {
                            ForEach(items) { card($0).frame(width: width < 480 ? 126 : 148) }
                        }.padding(3)
                    }.accessibilityLabel(Text(verbatim: title))
                }
            }
        }
    }
    @ViewBuilder func collection(_ title: String, _ items: [DesktopItem], empty message: String) -> some View {
        heading(title, page: true)
        if items.isEmpty { empty(message, "请先在服务器的媒体库中添加音乐。", symbol: "music.note.list") }
        else { grid(items) }
    }
    @ViewBuilder var songsPage: some View {
        let songs = index.tracks
        heading("歌曲", page: true)
        if songs.isEmpty { empty("媒体库还没有歌曲", "请先在服务器的媒体库中添加音乐。", symbol: "music.note") }
        else { actions(songs); trackList(songs) }
    }
    @ViewBuilder var playlistsPage: some View {
        HStack { heading("歌单", page: true); Spacer(); Button { naming = .create(nil) } label: { Label("新建歌单", systemImage: "plus") } }
        grid([liked] + playlists)
    }
}

private struct DesktopBackdrop: View {
    let cover: String?
    let liked: Bool
    @EnvironmentObject private var cache: CoverCache
    @Environment(\.colorScheme) private var scheme
    @ViewState private var tint: Color?
    var body: some View {
        LinearGradient(colors: [(liked ? Brand.amber : tint ?? Brand.graphite).opacity(scheme == .dark ? 0.39 : 0.20), .clear],
                       startPoint: .top, endPoint: .bottom)
            .background(Brand.panel)
            .onChange(of: cover, initial: true) { _, id in tint = cache.tint(for: id) }
            .onReceive(cache.didLoad.filter { $0 == cover }) { tint = cache.tint(for: $0) }
    }
}

struct DesktopPlayRequest { let id = UUID(); let playlistID: String }

enum DesktopNaming: Identifiable {
    case create(Song?), rename(LibraryPlaylist)
    var id: String { switch self { case .create: return "create"; case .rename(let list): return "rename-" + list.id } }
    var original: String { if case .rename(let list) = self { return list.name }; return "" }
    var title: String { if case .create = self { return "新建歌单" }; return "重命名歌单" }
}

private struct DesktopNameSheet: View {
    let action: DesktopNaming
    let save: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @ViewState private var name: String
    init(action: DesktopNaming, save: @escaping (String) -> Void) {
        self.action = action; self.save = save; _name = ViewState(initialValue: action.original)
    }
    var body: some View {
        let value = name.trimmingCharacters(in: .whitespacesAndNewlines)
        VStack(alignment: .leading, spacing: 16) {
            Text(verbatim: action.title).font(.title2.bold()).accessibilityAddTraits(.isHeader)
            if case .create(let song?) = action { Text("新歌单将收录“\(song.title)”。").font(.callout).foregroundStyle(Brand.muted) }
            TextField("歌单名称", text: $name)
            HStack { Spacer(); Button("取消") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("保存") { save(value); dismiss() }.keyboardShortcut(.defaultAction).disabled(value.isEmpty || value == action.original)
            }
        }.padding(24).frame(minWidth: 280)
    }
}
#endif
