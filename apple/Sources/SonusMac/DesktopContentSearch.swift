#if os(macOS)
import SwiftUI
import SonusCore

/// What the server found (rule L3), as this library has it, in the server's order; the playlists are looked through here.
private struct DesktopSearchResults {
    let songs: [Song], artists: [DesktopItem], albums: [DesktopItem], playlists: [DesktopItem]
    var count: Int { songs.count + artists.count + albums.count + playlists.count }
    var categories: [String] {
        [("歌曲", songs.count), ("艺人", artists.count), ("专辑", albums.count), ("歌单", playlists.count)]
            .compactMap { $0.1 > 0 ? $0.0 : nil }
    }
    /// The first artist, else album, else playlist; the songs are beside it anyway.
    var best: DesktopItem? { artists.first ?? albums.first ?? playlists.first }

    init(_ found: LibrarySearch, query: String, index: LibraryIndex, lists: [DesktopItem]) {
        songs = found.songs
        artists = found.artists.compactMap { index.artist($0).map { DesktopItem($0) } }
        albums = found.albums.compactMap { index.album(.server($0)).map { DesktopItem($0) } }
        playlists = lists.filter { $0.title.localizedStandardContains(query) }
    }
}

private struct DesktopSearchPane: View {
    let page: DesktopPage
    let query: String
    @EnvironmentObject private var extras: LibraryExtras
    private enum Phase { case searching, found(LibrarySearch, String), failed(String) }
    private struct Key: Hashable { let query: String, attempt: Int }
    @ViewState private var phase = Phase.searching
    @ViewState private var attempt = 0
    var body: some View {
        VStack(alignment: .leading, spacing: 22) {
            switch phase {
            case .searching: ProgressView("正在搜索…").padding(.vertical)
            case .found(let found, let query): page.searchSections(query, DesktopSearchResults(found, query: query, index: page.index, lists: [page.liked] + page.playlists))
            // That it failed is not that there is nothing (rule L4).
            case .failed(let reason): page.failed("搜索失败", reason) { phase = .searching; attempt += 1 }
            }
        }.task(id: Key(query: query, attempt: attempt)) {
            do {
                let found = try await extras.search(query, store: page.store)
                if !Task.isCancelled { phase = .found(found, query) }
            } catch { if !Task.isCancelled, !error.isCancellation { phase = .failed(Notices.words(error)) } }
        }
    }
}

extension DesktopPage {
    @ViewBuilder func searchPage(_ query: String) -> some View {
        if query.isEmpty {
            heading("浏览全部", page: true)
            Text("在音乐库中搜索标题、艺人和专辑。").foregroundStyle(Brand.muted)
            LazyVGrid(columns: [GridItem(.adaptive(minimum: min(width, 155)), spacing: 12)], spacing: 12) {
                ForEach(index.genres) { genre in
                    Button { navigate(.genre(genre.name)) } label: {
                        ZStack(alignment: .bottomTrailing) {
                            Brand.raised
                            CoverArt(store: store, song: genre.cover, size: .row).frame(width: 65, height: 65)
                                .rotationEffect(.degrees(19)).offset(x: 13, y: 13)
                            Text(verbatim: genre.name).font(.headline).lineLimit(2).multilineTextAlignment(.leading)
                                .padding(.trailing, 33).padding(12).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                        }.frame(height: 92).clipShape(RoundedRectangle(cornerRadius: Corner.panel))
                    }.buttonStyle(.plain).accessibilityLabel(Text("流派：\(genre.name)"))
                }
            }
        } else { DesktopSearchPane(page: self, query: query) }
    }

    @ViewBuilder fileprivate func searchSections(_ query: String, _ results: DesktopSearchResults) -> some View {
        let context = PlaybackContext(kind: "search", id: query, label: "搜索“\(query)”")
        if results.count == 0 {
            empty("没有找到“\(query)”", "换个关键词，或检查拼写。", symbol: "magnifyingglass")
        } else {
            chips(results.categories)
            switch results.categories.contains(filter ?? "") ? filter : nil {
            case "歌曲": heading("歌曲"); trackList(results.songs, from: context)
            case "艺人": heading("艺人"); grid(results.artists)
            case "专辑": heading("专辑"); grid(results.albums)
            case "歌单": heading("歌单"); grid(results.playlists)
            default:
                let layout = width >= 660 && !results.songs.isEmpty ? AnyLayout(HStackLayout(alignment: .top, spacing: 18)) : AnyLayout(VStackLayout(alignment: .leading, spacing: 18))
                layout {
                    if let best = results.best {
                        VStack(alignment: .leading, spacing: 10) { heading("最佳结果"); bestCard(best) }
                            .frame(maxWidth: width >= 660 && !results.songs.isEmpty ? min(340, width * 0.39) : .infinity, alignment: .leading)
                    }
                    if !results.songs.isEmpty {
                        VStack(alignment: .leading, spacing: 10) {
                            heading("歌曲"); trackList(results.songs, from: context, limit: 4, compact: true)
                        }.frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
                shelf("艺人", results.artists); shelf("专辑", results.albums); shelf("歌单", results.playlists)
            }
        }
    }

    private func bestCard(_ item: DesktopItem) -> some View {
        ZStack(alignment: .bottomTrailing) {
            Button { navigate(item.route) } label: {
                VStack(alignment: .leading, spacing: 9) {
                    DesktopArtwork(store: store, item: item, size: .row).frame(width: 86, height: 86).padding(.bottom, 3)
                    Text(verbatim: item.title).font(Brand.title(FontSize.section)).lineLimit(2)
                    Text(verbatim: item.kind == "专辑" ? "专辑 · " + item.subtitle : item.subtitle).font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted).lineLimit(1)
                }.padding(16).padding(.trailing, 34).frame(maxWidth: .infinity, minHeight: 180, alignment: .leading)
                    .contentShape(Rectangle())
            }.buttonStyle(.plain)
            if item.count > 0 { DesktopPlayDisc(name: item.title, side: 48, context: item.context) { actions.toggle(item) }.padding(12) }
        }.background(Brand.raised, in: RoundedRectangle(cornerRadius: Corner.panel)).contextMenu { DesktopItemMenu(item: item) }
    }
}
#endif
