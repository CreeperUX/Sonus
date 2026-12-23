#if os(macOS)
import SwiftUI
import SonusCore

private struct DesktopSearchResults {
    enum Best { case item(DesktopItem), song(Song) }
    let songs: [Song], artists: [DesktopItem], albums: [DesktopItem], playlists: [DesktopItem]
    let best: Best?
    var count: Int { songs.count + artists.count + albums.count + playlists.count }
    var categories: [String] {
        ["全部"] + [("歌曲", songs.count), ("艺人", artists.count), ("专辑", albums.count), ("歌单", playlists.count)]
            .compactMap { $0.1 > 0 ? $0.0 : nil }
    }

    init(_ query: String, index: LibraryIndex, lists: [DesktopItem]) {
        let options: String.CompareOptions = [.caseInsensitive, .diacriticInsensitive, .widthInsensitive]
        func rank(_ name: String) -> Int {
            if Task.isCancelled { return 4 }
            if name.compare(query, options: options, locale: .current) == .orderedSame { return 0 }
            guard let range = name.range(of: query, options: options, locale: .current) else { return 4 }
            return range.lowerBound == name.startIndex ? 1 : 2
        }
        func ranked<T>(_ rows: [T], score: (T) -> Int) -> [(T, Int)] {
            rows.compactMap { row in let value = score(row); return value < 4 ? (row, value) : nil }
                .sorted { $0.1 < $1.1 }
        }
        let sr = ranked(index.tracks) { song in
            let title = rank(song.title)
            if title < 4 { return title }
            return [song.artist, song.album, song.genre ?? ""].contains(where: { rank($0) < 4 }) ? 3 : 4
        }
        let ar = ranked(index.artists) { rank($0.name) }
        let al = ranked(index.albums) { album in
            let title = rank(album.title)
            if title < 4 { return title }
            return rank(album.artist) < 4 || album.tracks.contains(where: { rank($0.genre ?? "") == 0 }) ? 3 : 4
        }
        let pl = ranked(lists) { rank($0.title) }
        artists = ar.map { DesktopItem($0.0) }; albums = al.map { DesktopItem($0.0) }
        playlists = pl.map(\.0); songs = sr.map(\.0)
        // Prefer exact names to prefixes and metadata-only matches, regardless of type.
        let candidates: [(Best, Int)?] = [ar.first.map { (.item(DesktopItem($0.0)), $0.1) },
                                          al.first.map { (.item(DesktopItem($0.0)), $0.1) },
                                          pl.first.map { (.item($0.0), $0.1) }, sr.first.map { (.song($0.0), $0.1) }]
        best = candidates.compactMap { $0 }.min { $0.1 < $1.1 }?.0
    }
}

private struct DesktopSearchPane: View {
    let page: DesktopPage
    let query: String
    @EnvironmentObject private var extras: LibraryExtras
    @ViewState private var results: DesktopSearchResults?
    private struct Key: Equatable { let query: String; let revision: UUID; let playlists: [LibraryPlaylist]; let likedCount: Int }
    var body: some View {
        let key = Key(query: query, revision: page.index.revision, playlists: extras.playlists, likedCount: extras.liked.count)
        LazyVStack(alignment: .leading, spacing: 22) {
            if let results { page.searchSections(query, results) }
            else { ProgressView("正在搜索…").padding(.vertical) }
        }.task(id: key) {
            let items = [DesktopItem.liked(count: key.likedCount)] + key.playlists.map(DesktopItem.init)
            let found = await Self.search(query, index: page.index, lists: items)
            if !Task.isCancelled { results = found }
        }
    }
    // Search on the generic executor once per query/catalog, not on the main thread at the playback clock's rate.
    nonisolated private static func search(_ query: String, index: LibraryIndex, lists: [DesktopItem]) async -> DesktopSearchResults {
        DesktopSearchResults(query, index: index, lists: lists)
    }
}

extension DesktopPage {
    @ViewBuilder func searchPage(_ query: String) -> some View {
        if query.isEmpty {
            heading("浏览全部", page: true)
            Text("在媒体库中搜索歌曲、艺人、专辑和歌单。").foregroundStyle(Brand.muted)
            if !index.genres.isEmpty {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: min(width, 155)), spacing: 12)], spacing: 12) {
                    ForEach(index.genres, id: \.name) { genre in
                        Button { navigate(.search(genre.name)) } label: {
                            ZStack(alignment: .bottomTrailing) {
                                Brand.raised
                                CoverArt(store: store, song: genre.cover).frame(width: 65, height: 65)
                                    .rotationEffect(.degrees(19)).offset(x: 13, y: 13)
                                Text(verbatim: genre.name).font(.headline).lineLimit(2).multilineTextAlignment(.leading)
                                    .padding(.trailing, 33).padding(12).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                            }.frame(height: 92).clipShape(RoundedRectangle(cornerRadius: 8))
                        }.buttonStyle(.plain).accessibilityLabel(Text("搜索流派：\(genre.name)"))
                    }
                }
            }
        } else { DesktopSearchPane(page: self, query: query) }
    }

    @ViewBuilder fileprivate func searchSections(_ query: String, _ results: DesktopSearchResults) -> some View {
            let context = PlaybackContext(kind: "search", id: query, label: "搜索“\(query)”")
            if results.count == 0 {
                heading("搜索", page: true)
                empty("没有找到“\(query)”", "换个关键词，或检查拼写。", symbol: "magnifyingglass")
            } else {
                Text("找到 \(results.count) 项").foregroundStyle(Brand.muted)
                chips(results.categories)
                switch results.categories.contains(filter) ? filter : "全部" {
                case "歌曲": heading("歌曲"); trackList(results.songs, from: context)
                case "艺人": heading("艺人"); grid(results.artists)
                case "专辑": heading("专辑"); grid(results.albums)
                case "歌单": heading("歌单"); grid(results.playlists)
                default:
                    let layout = width >= 660 && !results.songs.isEmpty ? AnyLayout(HStackLayout(alignment: .top, spacing: 18)) : AnyLayout(VStackLayout(alignment: .leading, spacing: 18))
                    layout {
                        if let best = results.best {
                            VStack(alignment: .leading, spacing: 10) { heading("最佳结果"); bestCard(best, songs: results.songs, from: context) }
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

    private func bestCard(_ best: DesktopSearchResults.Best, songs: [Song], from search: PlaybackContext) -> some View {
        let title: String, caption: String, canPlay: Bool, open: () -> Void, start: () -> Void, context: PlaybackContext?
        switch best {
        case .item(let item):
            title = item.title; caption = item.kind == "专辑" ? "专辑 · " + item.subtitle : item.kind
            context = item.context; canPlay = item.count > 0; open = { navigate(item.route) }; start = { play(item) }
        case .song(let song):
            title = song.title; caption = song.artist.isEmpty ? "歌曲" : "歌曲 · " + song.artist
            context = nil; canPlay = true
            open = { store.play(songs, from: search, at: songs.firstIndex { $0.id == song.id }) }; start = open
        }
        return ZStack(alignment: .bottomTrailing) {
            Button(action: open) {
                VStack(alignment: .leading, spacing: 9) {
                    Group {
                        switch best {
                        case .item(let item): DesktopArtwork(store: store, item: item)
                        case .song(let song): CoverArt(store: store, song: song)
                        }
                    }.frame(width: 86, height: 86).padding(.bottom, 3)
                    Text(verbatim: title).font(.title2.bold()).lineLimit(2)
                    Text(verbatim: caption).font(.callout).foregroundStyle(Brand.muted).lineLimit(1)
                }.padding(16).padding(.trailing, 34).frame(maxWidth: .infinity, minHeight: 180, alignment: .leading)
                    .contentShape(Rectangle())
            }.buttonStyle(.plain)
            if canPlay { DesktopPlayDisc(name: title, side: 37, context: context, play: start).padding(12) }
        }.background(Brand.raised, in: RoundedRectangle(cornerRadius: 8))
    }
}
#endif
