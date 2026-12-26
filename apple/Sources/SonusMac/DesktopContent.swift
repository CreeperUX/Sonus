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
            let inset: CGFloat = proxy.size.width < 530 ? Space.pageEdgePhone : Space.pageEdge
            DesktopPage(store: store, index: index, route: route, navigate: navigate,
                        width: max(1, proxy.size.width - 2 * inset), inset: inset)
                .id(route.searchTerm == nil ? route : .search("")) // (what was found stays while more is typed)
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
    @EnvironmentObject var actions: DesktopActions
    @ViewState var filter: String?
    @ViewState var expandedShelves: Set<String> = []

    var liked: DesktopItem { .liked(count: extras.liked.count) }
    var playlists: [DesktopItem] { extras.playlists.map(DesktopItem.init) }

    private var backdropCover: String? {
        switch route {
        case .home: return (index.recent.first ?? index.added.first)?.cover.coverArt
        case .album(let id): return index.album(id)?.cover.coverArt
        case .artist(let id): return index.artist(id)?.cover?.coverArt
        case .playlist(let id): return extras.playlists.first(where: { $0.id == id })?.coverArt
        case .genre(let name): return index.genres.first(where: { $0.name == name })?.cover.coverArt
        default: return nil
        }
    }

    var body: some View {
        ScrollViewReader { reader in
            ScrollView {
                // The lists inside are lazy. A lazy stack around them would not know their rows, and could not scroll to one.
                VStack(alignment: .leading, spacing: 22) { content }
                    .padding(.horizontal, inset).padding(.top, 20).padding(.bottom, 32)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .environment(\.revealRow) { row, centred in reader.scrollTo(row, anchor: centred ? .center : nil) }
        }
        .modifier(PageEntrance())
        .background(alignment: .top) {
            DesktopBackdrop(cover: backdropCover, liked: route == .liked)
                .frame(height: SonusValues.Tint.height).ignoresSafeArea(edges: .top).allowsHitTesting(false).accessibilityHidden(true)
        }
    }

    @ViewBuilder private var content: some View {
        switch route {
        case .home: home
        case .search(let query): searchPage(query.trimmingCharacters(in: .whitespacesAndNewlines))
        case .songs: songsPage
        case .albums: collection("专辑", index.albums.map(DesktopItem.init), empty: "音乐库里还没有专辑")
        case .artists: collection("艺人", index.artists.map(DesktopItem.init), empty: "音乐库里还没有艺人")
        case .playlists: playlistsPage
        case .liked: DesktopLikedPage(page: self)
        case .album(let id): albumPage(id)
        case .artist(let id): artistPage(id)
        case .genre(let name): genrePage(name)
        case .playlist(let id):
            if let list = extras.playlists.first(where: { $0.id == id }) {
                DesktopPlaylistDetail(page: self, playlist: list)
            } else { missing("找不到这个歌单", route: .playlists) }
        case .lyrics: EmptyView() // (LyricsPage)
        }
    }

    func heading(_ title: String, page: Bool = false) -> some View {
        Text(verbatim: title).font(page ? Brand.title(width < 420 ? SonusValues.FontSize.Touch.pageTitle : FontSize.pageTitle) : Brand.title(FontSize.section))
            .accessibilityAddTraits(.isHeader)
    }
    func empty(_ title: String, _ description: String, symbol: String) -> some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: symbol).font(.title2).foregroundStyle(Brand.accentText).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 5) {
                Text(verbatim: title).font(.headline)
                if !description.isEmpty { Text(verbatim: description).font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted) }
            }
        }.frame(maxWidth: .infinity, alignment: .leading).padding(18)
            .background(Brand.panel, in: RoundedRectangle(cornerRadius: Corner.panel))
    }
    func failed(_ title: String, _ error: String, retry: @escaping () -> Void) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            empty(title, error, symbol: "exclamationmark.circle")
            Button("重试", action: retry)
        }
    }
    func missing(_ title: String, route: DesktopRoute) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            heading(title); Button("返回音乐库") { navigate(route) }
        }
    }
    /// One of them, or (pressed again) none.
    func chips(_ options: [String]) -> some View {
        ScrollView(.horizontal) {
            HStack(spacing: 7) {
                ForEach(options, id: \.self) { option in
                    Button { filter = filter == option ? nil : option } label: {
                        Text(verbatim: option).font(.system(size: FontSize.secondary, weight: .medium)).fixedSize().padding(.horizontal, 12).frame(height: 30)
                            .foregroundStyle(filter == option ? Brand.onPlayButton : Brand.text)
                            .background(filter == option ? Brand.playButton : Brand.raised, in: Capsule())
                    }.buttonStyle(.plain).accessibilityAddTraits(filter == option ? .isSelected : [])
                }
            }.padding(3)
        }.scrollIndicators(.hidden).accessibilityLabel("筛选")
    }
    func grid(_ items: [DesktopItem]) -> some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: min(width, Size.card)), spacing: Space.cardGap)], alignment: .leading, spacing: Space.cardGap) {
            ForEach(items) { card($0) }
        }
    }
    func card(_ item: DesktopItem) -> some View {
        DesktopSleeveCard(store: store, item: item) { navigate(item.route) }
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
                    let items = rows.prefix(12).map(item), narrow = width < 480
                    ScrollView(.horizontal) {
                        LazyHStack(alignment: .top, spacing: narrow ? Space.cardGapPhone : Space.cardGap) {
                            ForEach(items) { card($0).frame(width: narrow ? SonusValues.Size.Phone.card : Size.card) }
                        }.padding(3)
                    }.accessibilityLabel(Text(verbatim: title))
                }
            }
        }
    }
    @ViewBuilder func collection(_ title: String, _ items: [DesktopItem], empty message: String) -> some View {
        heading(title, page: true)
        if items.isEmpty { empty(message, "在服务器上添加音乐后，它们会出现在这里。", symbol: "music.note.list") }
        else { grid(items) }
    }
    @ViewBuilder var songsPage: some View {
        let item = DesktopItem.library(index.tracks)
        heading("全部歌曲", page: true)
        if item.count == 0 { empty("音乐库里还没有歌曲", "在服务器上添加音乐后，它们会出现在这里。", symbol: "music.note") }
        else { actionRow(item, songs: item.tracks); trackList(item.tracks, from: item.context) }
    }
    @ViewBuilder var playlistsPage: some View {
        HStack { heading("歌单", page: true); Spacer(); Button { actions.createPlaylist() } label: { Label("新建歌单", systemImage: "plus") } }
        grid([liked] + playlists)
    }
}

/// Scrolls the page to a row of its list of songs: to the middle, or just far enough to see it.
struct DesktopRowID: Hashable { let position: Int }
extension Int { var rowID: DesktopRowID { DesktopRowID(position: self) } }
private struct RevealRowKey: EnvironmentKey { static let defaultValue: (DesktopRowID, _ centred: Bool) -> Void = { _, _ in } }
extension EnvironmentValues {
    var revealRow: (DesktopRowID, _ centred: Bool) -> Void {
        get { self[RevealRowKey.self] }
        set { self[RevealRowKey.self] = newValue }
    }
}

/// The page takes the colour of its cover (rule V2): mixed into the panel at the top, darker halfway down, the panel's own at
/// the end.
private struct DesktopBackdrop: View {
    let cover: String?
    let liked: Bool
    @EnvironmentObject private var cache: CoverCache
    @Environment(\.colorScheme) private var scheme
    @ViewState private var tint: NSColor?
    private typealias Tint = SonusValues.Tint
    var body: some View {
        let color = liked ? Brand.liked : tint ?? Brand.noCover, dark = scheme == .dark
        let half = Color(nsColor: color.blended(withFraction: Tint.middleShade, of: .black) ?? color)
        LinearGradient(stops: [.init(color: Color(nsColor: color).opacity(dark ? Tint.topMixDark : Tint.topMixLight), location: 0),
                               .init(color: half.opacity(dark ? Tint.middleMixDark : Tint.middleMixLight), location: Tint.middle),
                               .init(color: half.opacity(0), location: 1)], startPoint: .top, endPoint: .bottom)
        .background(Brand.panel).animation(Motion.tint, value: tint)
        .onChange(of: cover, initial: true) { _, id in tint = cache.tint(for: id) }
        .onReceive(cache.didLoad.filter { $0 == cover }) { tint = cache.tint(for: $0) }
    }
}
#endif
