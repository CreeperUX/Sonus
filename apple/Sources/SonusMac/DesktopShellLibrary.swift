#if os(macOS)
import SwiftUI
import SonusCore

private enum ShellLibraryKind: String, CaseIterable {
    case playlist = "歌单", album = "专辑", artist = "艺人"
}

private enum ShellLibrarySort: String, CaseIterable {
    case recent = "最近播放", added = "最近添加", title = "名称", creator = "创作者"
}

private struct ShellLibraryItem: Identifiable {
    let id: DesktopRoute
    let kind: ShellLibraryKind
    let title: String
    let subtitle: String
    let creator: String
    let coverID: String?
    var recentRank = Int.max
    var addedRank = Int.max
}

struct DesktopShellCatalog {
    static let empty = DesktopShellCatalog(songs: [])
    let revision = UUID()
    let index: LibraryIndex
    fileprivate let entries: [ShellLibraryItem]

    init(songs: [Song]) {
        index = LibraryIndex(songs: songs)
        let recent = Dictionary(uniqueKeysWithValues: index.recent.enumerated().map { ($1.id, $0) })
        let added = Dictionary(uniqueKeysWithValues: index.added.enumerated().map { ($1.id, $0) })
        let albums = index.albums.map { album in
            ShellLibraryItem(id: .album(album.id), kind: .album, title: album.title,
                             subtitle: "专辑 · \(album.artist)", creator: album.artist, coverID: album.cover.coverArt,
                             recentRank: recent[album.id] ?? .max, addedRank: added[album.id] ?? .max)
        }
        let artists = index.artists.map { artist in
            ShellLibraryItem(id: .artist(artist.id), kind: .artist, title: artist.name, subtitle: "艺人",
                             creator: artist.name, coverID: artist.cover?.coverArt,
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
            ShellLibraryItem(id: .liked, kind: .playlist, title: "我喜欢的音乐", subtitle: "歌单 · \(order.likedCount) 首歌曲", creator: "", coverID: nil),
            ShellLibraryItem(id: .songs, kind: .playlist, title: "媒体库", subtitle: "\(catalog.index.tracks.count) 首歌曲", creator: "", coverID: nil)
        ]
        let playlists = order.playlists.map { item in
            ShellLibraryItem(id: .playlist(item.id), kind: .playlist, title: item.name,
                             subtitle: item.owner.isEmpty ? "歌单 · \(item.songCount) 首歌曲" : "歌单 · \(item.owner)",
                             creator: item.owner, coverID: item.coverArt)
        }
        let rows = (playlists + catalog.entries).sorted { lhs, rhs in
            if order.sort == .recent && lhs.recentRank != rhs.recentRank { return lhs.recentRank < rhs.recentRank }
            if order.sort == .added && lhs.addedRank != rhs.addedRank { return lhs.addedRank < rhs.addedRank }
            if order.sort == .creator {
                let creators = lhs.creator.localizedStandardCompare(rhs.creator)
                if creators != .orderedSame { return creators == .orderedAscending }
            }
            let titles = lhs.title.localizedStandardCompare(rhs.title)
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
                (query.isEmpty || row.title.localizedStandardContains(query) || row.subtitle.localizedStandardContains(query))
        }
    }
}

struct DesktopShellLibrary: View {
    let store: MusicStore
    let catalog: DesktopShellCatalog
    let route: DesktopRoute
    let rail: Bool
    let navigate: (DesktopRoute) -> Void
    let toggleRail: () -> Void
    @EnvironmentObject private var extras: LibraryExtras
    @AppStorage("desktop.librarySort") private var sort = ShellLibrarySort.recent
    @ViewState private var kind: ShellLibraryKind?
    @ViewState private var query = ""
    @ViewState private var ordered: [ShellLibraryItem] = []
    @ViewState private var revision = UUID()
    @ViewState private var visible: [ShellLibraryItem] = []
    @ViewState private var ready = false
    @ViewState private var creating = false
    @ViewState private var newName = ""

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
        .alert("新建歌单", isPresented: $creating) {
            TextField("歌单名称", text: $newName)
            Button("取消", role: .cancel) {}
            Button("创建") {
                let name = newName.trimmingCharacters(in: .whitespacesAndNewlines)
                Task {
                    let existing = Set(extras.playlists.map(\.id))
                    await extras.createPlaylist(name: name, store: store)
                    if let added = extras.playlists.first(where: { $0.name == name && !existing.contains($0.id) }) { navigate(.playlist(added.id)) }
                    else if let reason = extras.errorMessage { store.message = reason }
                }
            }.disabled(newName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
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
                Button { newName = ""; creating = true } label: { Image(systemName: "plus").frame(width: 26, height: 26).background(Brand.raised, in: Circle()) }
                    .accessibilityLabel("新建歌单").help("新建歌单")
                Menu {
                    Button("全部歌曲") { navigate(.songs) }
                    Button("全部专辑") { navigate(.albums) }
                    Button("全部艺人") { navigate(.artists) }
                    Button("全部歌单") { navigate(.playlists) }
                } label: { Image(systemName: "ellipsis.circle").font(.system(size: 17)) }
                .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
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
                    Button { kind = kind == item ? nil : item } label: {
                        Text(verbatim: item.rawValue).font(.system(size: 12, weight: .medium))
                            .padding(.horizontal, 12).frame(height: 27)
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
                    Button { query = "" } label: { Image(systemName: "xmark.circle.fill") }.accessibilityLabel("清除曲库筛选词")
                }
                Menu {
                    Picker("排序", selection: $sort) {
                        ForEach(ShellLibrarySort.allCases, id: \.self) { Text(verbatim: $0.rawValue).tag($0) }
                    }
                } label: { Label(sort.rawValue, systemImage: "arrow.up.arrow.down") }
                .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize().accessibilityLabel("排序，\(sort.rawValue)")
            }
            .font(.system(size: 12)).foregroundStyle(Brand.muted).frame(height: 30)
        }
        .buttonStyle(.plain).padding(.horizontal, 16).padding(.bottom, 6)
    }

    private func row(_ item: ShellLibraryItem) -> some View {
        Button { navigate(item.id) } label: {
            HStack(spacing: 12) {
                artwork(item).frame(width: 48, height: 48)
                if !rail {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(verbatim: item.title).font(.system(size: 14, weight: .medium))
                        HStack(spacing: 4) {
                            if item.id == .liked || item.id == .songs { Image(systemName: "pin.fill").foregroundStyle(Brand.accentText) }
                            Text(verbatim: item.subtitle)
                        }
                        .font(.caption).foregroundStyle(Brand.muted)
                    }.lineLimit(1)
                    Spacer(minLength: 0)
                }
            }
            .padding(.horizontal, 8).frame(maxWidth: .infinity, minHeight: 60)
            .background(route == item.id ? Brand.raised : .clear, in: RoundedRectangle(cornerRadius: 6))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain).accessibilityLabel("\(item.title)，\(item.subtitle)")
        .accessibilityAddTraits(route == item.id ? .isSelected : []).help(item.title)
    }

    @ViewBuilder private func artwork(_ item: ShellLibraryItem) -> some View {
        if let id = item.coverID, !id.isEmpty {
            if item.kind == .artist { CoverArt(store: store, coverID: id).clipShape(Circle()) }
            else { CoverArt(store: store, coverID: id) }
        } else {
            let liked = item.id == .liked
            let symbol = liked ? "heart.fill" : item.id == .songs ? "music.note.list" :
                item.kind == .artist ? "person.fill" : item.kind == .album ? "opticaldisc" : "music.note"
            Image(systemName: symbol).font(.system(size: 21, weight: .medium))
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .foregroundStyle(liked ? Brand.ink : Brand.muted)
                .background(liked ? Brand.accent : Brand.raised,
                            in: RoundedRectangle(cornerRadius: item.kind == .artist ? 24 : 5))
        }
    }
}
#endif
