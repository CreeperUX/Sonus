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

/// The library at the side, as the system draws such a list: what is chosen is the page that is open, the arrow keys go from
/// one to the next.
struct DesktopShellLibrary: View {
    let store: MusicStore
    let catalog: DesktopShellCatalog
    let route: DesktopRoute
    @EnvironmentObject private var extras: LibraryExtras
    @EnvironmentObject private var actions: DesktopActions
    @Environment(\.openURL) private var openURL
    // (Not @AppStorage: a key with a dot in it is looked up again, and the whole list with it, whenever anything is written to the
    // settings. The system writes the window's place there with every step while its size is changed.)
    private static let sortKey = "desktop.librarySort", kindKey = "desktop.libraryKind"
    @ViewState private var sort = UserDefaults.standard.string(forKey: sortKey).flatMap(ShellLibrarySort.init(rawValue:)) ?? .recent
    @ViewState private var chosen = UserDefaults.standard.string(forKey: kindKey) ?? ""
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
            tools
            List(selection: Binding<DesktopRoute?>(get: { route }, set: { if let next = $0 { actions.navigate(next) } })) {
                ForEach(visible) { entry in ShellLibraryRow(store: store, entry: entry).tag(entry.id) }
                if ready && visible.isEmpty { Text("没有匹配的项目").foregroundStyle(.secondary).selectionDisabled() }
            }
            .listStyle(.sidebar).accessibilityLabel("音乐库项目")
            .contextMenu(forSelectionType: DesktopRoute.self) { chosen in
                if let entry = visible.first(where: { chosen.contains($0.id) }) { DesktopItemMenu(item: entry.item) }
            }
        }
        .onChange(of: sort) { _, sort in UserDefaults.standard.set(sort.rawValue, forKey: Self.sortKey) }
        .onChange(of: chosen) { _, kind in UserDefaults.standard.set(kind, forKey: Self.kindKey) }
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

    private var tools: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 2) {
                Text("音乐库").font(.headline).accessibilityAddTraits(.isHeader).frame(maxWidth: .infinity, alignment: .leading)
                Menu {
                    Button("新建歌单") { actions.createPlaylist() }
                    if let page = actions.rulesPage(nil) { Button("在网页中新建智能歌单") { openURL(page) } }
                } label: { Image(systemName: "plus").frame(width: Size.minTarget, height: Size.minTarget) } primaryAction: { actions.createPlaylist() }
                .fixedSize().accessibilityLabel("新建歌单").help("新建歌单（⌘N）")
                Menu {
                    Picker("排序", selection: $sort) {
                        ForEach(ShellLibrarySort.allCases, id: \.self) { Text(verbatim: $0.rawValue).tag($0) }
                    }.pickerStyle(.inline)
                } label: { Image(systemName: "arrow.up.arrow.down").frame(width: Size.minTarget, height: Size.minTarget) }
                .fixedSize().accessibilityLabel("排序，\(sort.rawValue)").help("排序：\(sort.rawValue)")
                Menu {
                    Button("全部歌曲") { actions.navigate(.songs) }
                    Button("全部专辑") { actions.navigate(.albums) }
                    Button("全部艺人") { actions.navigate(.artists) }
                    Button("全部歌单") { actions.navigate(.playlists) }
                } label: { Image(systemName: "ellipsis").frame(width: Size.minTarget, height: Size.minTarget) }
                .fixedSize().accessibilityLabel("浏览音乐库").help("浏览音乐库")
            }
            .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize(horizontal: false, vertical: true).tint(.secondary)
            Picker("筛选", selection: $chosen) {
                Text("全部").tag("")
                ForEach(ShellLibraryKind.allCases, id: \.self) { Text(verbatim: $0.rawValue).tag($0.rawValue) }
            }
            .pickerStyle(.segmented).labelsHidden().tint(Brand.accent)
            TextField("在音乐库中搜索", text: $query, prompt: Text("在音乐库中搜索")).textFieldStyle(.roundedBorder).labelsHidden()
                .overlay(alignment: .trailing) {
                    if !query.isEmpty {
                        Button { query = "" } label: { Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary).frame(width: Size.minTarget, height: Size.minTarget).contentShape(Rectangle()) }
                            .buttonStyle(.plain).accessibilityLabel("清除音乐库筛选词").help("清除")
                    }
                }
        }
        .padding(.horizontal, 14).padding(.top, 4).padding(.bottom, 8)
    }
}

private struct ShellLibraryRow: View {
    let store: MusicStore
    let entry: ShellLibraryItem
    @EnvironmentObject private var now: DesktopNowPlaying
    /// The row is the chosen one, in the system's strong colour.
    @Environment(\.backgroundProminence) private var prominence

    var body: some View {
        let item = entry.item, sounds = item.context.isSame(as: now.context), marked = prominence != .increased
        HStack(spacing: 12) {
            DesktopArtwork(store: store, item: item, size: .row).frame(width: 48, height: 48)
            VStack(alignment: .leading, spacing: 4) {
                Text(verbatim: item.title).font(.system(size: FontSize.songTitle, weight: .medium))
                    .foregroundStyle(sounds && marked ? AnyShapeStyle(Brand.accentText) : AnyShapeStyle(.primary))
                HStack(spacing: 4) {
                    if entry.pinned { Image(systemName: "pin.fill").foregroundStyle(marked ? AnyShapeStyle(Brand.accentText) : AnyShapeStyle(.secondary)) }
                    Text(verbatim: entry.subtitle)
                }
                .font(.system(size: FontSize.secondary)).foregroundStyle(.secondary)
            }.lineLimit(1)
            Spacer(minLength: 0)
            if sounds { PlayingMark(playing: now.playing) }
        }
        .frame(height: Size.libraryRow - 8)
        .accessibilityElement(children: .ignore).accessibilityLabel(Text(verbatim: "\(item.title)，\(entry.subtitle)")).help(item.title)
    }
}
#endif
