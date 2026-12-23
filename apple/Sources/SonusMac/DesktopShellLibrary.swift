#if os(macOS)
import SwiftUI
import SonusCore

private enum ShellLibraryKind: String, CaseIterable, Sendable {
    case playlist = "歌单", album = "专辑", artist = "艺人"
}

private enum ShellLibrarySort: String, CaseIterable {
    case recent = "最近播放", added = "最近添加", title = "字母顺序", creator = "创作者"
}

private struct ShellLibraryItem: Identifiable, Sendable {
    var id: DesktopRoute { item.route }
    let kind: ShellLibraryKind
    let item: DesktopItem
    let subtitle: String
    let creator: String
    var pinned = false
    var recentRank = Int.max
    var addedRank = Int.max
}

struct DesktopShellCatalog: Sendable {
    static let empty = DesktopShellCatalog(songs: [])
    let revision = UUID()
    let index: LibraryIndex
    fileprivate let entries: [ShellLibraryItem]

    init(songs: [Song]) {
        index = LibraryIndex(songs: songs)
        let recent = Dictionary(uniqueKeysWithValues: index.recent.enumerated().map { ($1.id, $0) })
        let added = Dictionary(uniqueKeysWithValues: index.added.enumerated().map { ($1.id, $0) })
        let albums = index.albums.map { album in
            ShellLibraryItem(kind: .album, item: DesktopItem(album), subtitle: "专辑 · \(album.artist)", creator: album.artist,
                             recentRank: recent[album.id] ?? .max, addedRank: added[album.id] ?? .max)
        }
        let artists = index.artists.map { artist in
            ShellLibraryItem(kind: .artist, item: DesktopItem(artist), subtitle: "艺人", creator: artist.name,
                             recentRank: artist.albums.compactMap { recent[$0.id] }.min() ?? .max,
                             addedRank: artist.albums.compactMap { added[$0.id] }.min() ?? .max)
        }
        entries = albums + artists
    }
}

private struct ShellLibraryOrder: Equatable {
    let revision: UUID
    let playlists: [LibraryPlaylist]
    let sort: ShellLibrarySort
    let likedCount: Int
}

private struct ShellLibraryFilter: Equatable {
    let revision: UUID
    let kind: ShellLibraryKind?
    let query: String
}

actor DesktopShellWorker {
    static let shared = DesktopShellWorker()

    func catalog(songs: [Song]) -> DesktopShellCatalog { DesktopShellCatalog(songs: songs) }

    fileprivate func ordered(_ catalog: DesktopShellCatalog, by order: ShellLibraryOrder) -> [ShellLibraryItem] {
        let pinned = [
            ShellLibraryItem(kind: .playlist, item: .liked(count: order.likedCount), subtitle: "歌单 · \(Words.songs(order.likedCount))", creator: "", pinned: true),
            ShellLibraryItem(kind: .playlist, item: .library(catalog.index.tracks), subtitle: Words.songs(catalog.index.tracks.count), creator: "", pinned: true)
        ]
        let playlists = order.playlists.map { list in
            ShellLibraryItem(kind: .playlist, item: DesktopItem(list), subtitle: "\(list.isSmart ? "智能歌单" : "歌单") · \(Words.songs(list.songCount))", creator: list.owner)
        }
        let rows = (playlists + catalog.entries).sorted { lhs, rhs in
            if order.sort == .recent && lhs.recentRank != rhs.recentRank { return lhs.recentRank < rhs.recentRank }
            if order.sort == .added && lhs.addedRank != rhs.addedRank { return lhs.addedRank < rhs.addedRank }
            if order.sort == .creator {
                let creators = lhs.creator.localizedStandardCompare(rhs.creator)
                if creators != .orderedSame { return creators == .orderedAscending }
            }
            let titles = lhs.item.title.localizedStandardCompare(rhs.item.title)
            if titles != .orderedSame { return titles == .orderedAscending }
            return lhs.subtitle.localizedStandardCompare(rhs.subtitle) == .orderedAscending
        }
        return pinned + rows
    }

    fileprivate func filtered(_ entries: [ShellLibraryItem], by filter: ShellLibraryFilter) -> [ShellLibraryItem] {
        let query = filter.query.trimmingCharacters(in: .whitespacesAndNewlines)
        if query.isEmpty && filter.kind == nil { return entries }
        return entries.filter { row in
            (filter.kind == nil || row.kind == filter.kind) &&
                (query.isEmpty || row.item.title.localizedStandardContains(query) || row.subtitle.localizedStandardContains(query))
        }
    }
}

struct DesktopShellLibrary: View {
    let store: MusicStore
    let catalog: DesktopShellCatalog
    let route: DesktopRoute
    let rail: Bool
    let toggleRail: () -> Void
    @EnvironmentObject private var extras: LibraryExtras
    @EnvironmentObject private var actions: DesktopActions
    @Environment(\.openURL) private var openURL
    @AppStorage("desktop.librarySort") private var sort = ShellLibrarySort.recent
    @AppStorage("desktop.libraryKind") private var chosen = ""
    private var kind: ShellLibraryKind? { ShellLibraryKind(rawValue: chosen) }
    @ViewState private var query = ""
    @ViewState private var ordered: [ShellLibraryItem] = []
    @ViewState private var revision = UUID()
    @ViewState private var visible: [ShellLibraryItem] = []
    @ViewState private var ready = false

    var body: some View {
        let order = ShellLibraryOrder(revision: catalog.revision, playlists: extras.playlists,
                                      sort: sort, likedCount: extras.liked.count)
        let filter = ShellLibraryFilter(revision: revision, kind: kind, query: query)
        VStack(alignment: .leading, spacing: 0) {
            header
            if !rail { tools }
            ScrollView {
                LazyVStack(spacing: 2) {
                    ForEach(visible) { item in row(item) }
                    if ready && visible.isEmpty && !rail { Text("没有匹配的项目").foregroundStyle(Brand.muted).padding() }
                }
                .padding(.horizontal, 8).padding(.bottom, 8)
            }.accessibilityLabel("音乐库项目")
        }
        .task(id: order) {
            let items = await DesktopShellWorker.shared.ordered(catalog, by: order)
            guard !Task.isCancelled else { return }
            ordered = items
            revision = UUID()
        }
        .task(id: filter) {
            let items = await DesktopShellWorker.shared.filtered(ordered, by: filter)
            guard !Task.isCancelled else { return }
            visible = items
            ready = true
        }
    }

    private var header: some View {
        HStack {
            Button(action: toggleRail) {
                HStack(spacing: 10) {
                    Image(systemName: "books.vertical").font(.system(size: 19, weight: .medium))
                    if !rail { Text("音乐库").font(.system(size: 15, weight: .semibold)) }
                }
                .frame(minHeight: 34)
            }
            .accessibilityLabel(rail ? "展开音乐库" : "折叠音乐库").help(rail ? "展开音乐库" : "折叠音乐库")
            if !rail {
                Spacer()
                Menu {
                    Button("新建歌单") { actions.createPlaylist() }
                    if let page = actions.rulesPage(nil) { Button("在网页中新建智能歌单") { openURL(page) } }
                } label: { Image(systemName: "plus").frame(width: Size.minTarget, height: Size.minTarget) } primaryAction: { actions.createPlaylist() }
                .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize().tint(Brand.muted).accessibilityLabel("新建歌单").help("新建歌单")
                Menu {
                    Button("全部歌曲") { actions.navigate(.songs) }
                    Button("全部专辑") { actions.navigate(.albums) }
                    Button("全部艺人") { actions.navigate(.artists) }
                    Button("全部歌单") { actions.navigate(.playlists) }
                } label: { Image(systemName: "ellipsis.circle").font(.system(size: 17)).frame(width: Size.minTarget, height: Size.minTarget) }
                .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize().tint(Brand.muted)
                .accessibilityLabel("浏览音乐库").help("浏览音乐库")
            }
        }
        .buttonStyle(.plain).foregroundStyle(Brand.muted)
        .frame(maxWidth: .infinity, alignment: rail ? .center : .leading)
        .padding(.horizontal, rail ? 8 : 16).padding(.top, 10).padding(.bottom, 6)
    }

    private var tools: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                ForEach(ShellLibraryKind.allCases, id: \.self) { item in
                    Button { chosen = kind == item ? "" : item.rawValue } label: {
                        Text(verbatim: item.rawValue).font(.system(size: FontSize.figures, weight: .medium))
                            .padding(.horizontal, 12).frame(height: Size.minTarget)
                            .foregroundStyle(kind == item ? Brand.onPlayButton : Brand.text)
                            .background(kind == item ? Brand.playButton : Brand.raised, in: Capsule())
                    }
                    .accessibilityAddTraits(kind == item ? .isSelected : [])
                    .help(kind == item ? "清除筛选" : "只显示\(item.rawValue)")
                }
            }
            HStack(spacing: 7) {
                Image(systemName: "magnifyingglass")
                TextField("在音乐库中搜索", text: $query).textFieldStyle(.plain).accessibilityLabel("在音乐库中搜索")
                if !query.isEmpty {
                    Button { query = "" } label: { Image(systemName: "xmark.circle.fill").frame(width: Size.minTarget, height: Size.minTarget).contentShape(Rectangle()) }.accessibilityLabel("清除曲库筛选词")
                }
                Menu {
                    Picker("排序", selection: $sort) {
                        ForEach(ShellLibrarySort.allCases, id: \.self) { Text(verbatim: $0.rawValue).tag($0) }
                    }
                } label: { Label(sort.rawValue, systemImage: "arrow.up.arrow.down") }
                .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize().tint(Brand.muted).accessibilityLabel("排序，\(sort.rawValue)")
            }
            .font(.system(size: FontSize.figures)).foregroundStyle(Brand.muted).frame(height: 30)
        }
        .buttonStyle(.plain).padding(.horizontal, 16).padding(.bottom, 6)
    }

    private func row(_ entry: ShellLibraryItem) -> some View { ShellLibraryRow(store: store, entry: entry, rail: rail, current: route == entry.id) }
}

private struct ShellLibraryRow: View {
    let store: MusicStore
    let entry: ShellLibraryItem
    let rail, current: Bool
    @EnvironmentObject private var actions: DesktopActions
    @EnvironmentObject private var now: DesktopNowPlaying
    @ViewState private var hovered = false

    var body: some View {
        let item = entry.item, sounds = item.context.isSame(as: now.context)
        Button { actions.navigate(item.route) } label: {
            HStack(spacing: 12) {
                DesktopArtwork(store: store, item: item).frame(width: 48, height: 48)
                if !rail {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(verbatim: item.title).font(.system(size: FontSize.songTitle, weight: .medium)).foregroundStyle(sounds ? Brand.accentText : Brand.text)
                        HStack(spacing: 4) {
                            if entry.pinned { Image(systemName: "pin.fill").foregroundStyle(Brand.accentText) }
                            Text(verbatim: entry.subtitle)
                        }
                        .font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted)
                    }.lineLimit(1)
                    Spacer(minLength: 0)
                    if sounds { PlayingMark(playing: now.playing) }
                }
            }
            .padding(.horizontal, 8).frame(maxWidth: .infinity, minHeight: Size.libraryRow)
            .background(current ? Brand.raised : hovered ? Brand.hover : Color.clear, in: RoundedRectangle(cornerRadius: Corner.row))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain).onHover { hovered = $0 }.accessibilityLabel(Text(verbatim: "\(item.title)，\(entry.subtitle)"))
        .accessibilityAddTraits(current ? .isSelected : []).help(item.title)
        .contextMenu { DesktopItemMenu(item: item) }
    }
}
#endif
