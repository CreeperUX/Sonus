#if os(macOS)
import Combine
import SwiftUI
import SonusCore

extension DesktopPage {
    @ViewBuilder func albumPage(_ id: AlbumGroup.ID) -> some View {
        if let album = index.albums.first(where: { $0.id == id }) {
            let item = DesktopItem(album)
            hero(item, kind: "专辑", songs: album.tracks) {
                if let song = album.tracks.first, album.tracks.allSatisfy({ $0.desktopArtistID == song.desktopArtistID }) {
                    Button(album.artist) { navigate(.artist(song.desktopArtistID)) }.buttonStyle(.link)
                } else { Text(verbatim: album.artist) }
            }
            actions(album.tracks, from: item.context)
            // Describe the recording actually displayed, not every track on a mixed-resolution album.
            if let first = album.tracks.first {
                let quality = [first.suffix?.uppercased(), first.bitDepth.flatMap { $0 > 0 ? "\($0) bit" : nil },
                               first.samplingRate.flatMap { $0 > 0 ? String(format: "%g kHz", Double($0) / 1000) : nil }].compactMap { $0 }.filter { !$0.isEmpty }
                if !quality.isEmpty {
                    HStack(spacing: 6) {
                        ForEach(quality, id: \.self) { part in Text(verbatim: part).padding(.horizontal, 7).padding(.vertical, 3).background(Brand.raised, in: RoundedRectangle(cornerRadius: 4)) }
                        if first.desktopHiRes { Text("Hi-Res").foregroundStyle(Brand.accentText).bold() }
                    }.font(.caption).help("首曲音质").accessibilityLabel(Text("首曲音质：\(quality.joined(separator: "，"))"))
                }
            }
            trackList(album.tracks, from: item.context, albumOrder: true)
        } else { missing("找不到这张专辑", route: .albums) }
    }

    @ViewBuilder func artistPage(_ id: String) -> some View {
        if let artist = index.artists.first(where: { $0.id == id }) ?? index.artists.first(where: { $0.name == id }) {
            let item = DesktopItem(artist)
            hero(item, kind: "艺人", songs: artist.tracks) {
                Text("\(artist.albums.count) 张专辑" + (artist.plays > 0 ? " · 播放 \(artist.plays) 次" : ""))
            }
            actions(artist.tracks, from: item.context)
            let popular = artist.tracks.filter { ($0.playCount ?? 0) > 0 }.sorted { ($0.playCount ?? 0) > ($1.playCount ?? 0) }
            if !popular.isEmpty { heading("热门歌曲"); trackList(popular, from: item.context, limit: 5, compact: true) }
            if !artist.albums.isEmpty { heading("唱片"); grid(artist.albums.map(DesktopItem.init)) }
            heading("全部歌曲"); trackList(artist.tracks, from: item.context)
        } else { missing("找不到这位艺人", route: .artists) }
    }

    @ViewBuilder func detail(_ item: DesktopItem, kind: String, songs: [Song], empty message: String,
                             list: LibraryPlaylist? = nil, remove: ((Int) -> Void)? = nil) -> some View {
        hero(item, kind: kind, songs: songs) {
            if let list, !list.owner.isEmpty { Text(verbatim: list.owner) }
        }
        actions(songs, from: item.context, list: list)
        if songs.isEmpty { empty("还没有歌曲", message, symbol: item.route == .liked ? "heart" : "music.note.list") }
        else { trackList(songs, from: item.context, remove: remove) }
    }

    func hero<Credit: View>(_ item: DesktopItem, kind: String, songs: [Song], @ViewBuilder credit: () -> Credit) -> some View {
        let small = width < 410
        let side: CGFloat = small ? 117 : min(200, max(124, width * 0.26))
        let layout = small ? AnyLayout(VStackLayout(alignment: .leading, spacing: 14)) : AnyLayout(HStackLayout(alignment: .bottom, spacing: 20))
        let seconds = songs.reduce(0.0) { $0 + ($1.duration.isFinite ? max(0, $1.duration) : 0) }
        return layout {
            DesktopArtwork(store: store, item: item).frame(width: side, height: side)
            VStack(alignment: .leading, spacing: 7) {
                Text(verbatim: kind).font(.callout.weight(.semibold)).foregroundStyle(Brand.muted)
                Text(verbatim: item.title).font(.system(size: width >= 700 ? 48 : 34, weight: .bold)).lineLimit(4)
                    .accessibilityAddTraits(.isHeader)
                credit().font(.headline)
                Text("\(songs.count) 首歌曲" + (seconds > 0 ? "，总时长 \(playbackTime(seconds))" : ""))
                    .font(.callout).foregroundStyle(Brand.muted)
            }.frame(maxWidth: .infinity, alignment: .leading)
        }.frame(maxWidth: .infinity, alignment: .leading).padding(.top, 6)
    }

    func actions(_ songs: [Song], from context: PlaybackContext, list: LibraryPlaylist? = nil) -> some View {
        HStack(spacing: 12) {
            DesktopPlayDisc(name: context.label, side: 46, context: context) { store.toggle(songs, from: context) }.disabled(songs.isEmpty)
            Button { store.play(songs, from: context, shuffle: true) } label: { Label("随机播放", systemImage: "shuffle") }
                .disabled(songs.isEmpty)
            Menu {
                Button("加入播放队列") { store.enqueue(songs) }.disabled(songs.isEmpty)
                if let list, owns(list) {
                    Divider()
                    Button("重命名歌单") { naming = .rename(list) }
                    Button("删除歌单", role: .destructive) { deleting = list }
                }
            } label: { Image(systemName: "ellipsis").frame(width: 24, height: 20) }
                .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize().accessibilityLabel("更多选项").help("更多选项")
        }
    }

    func trackList(_ songs: [Song], from context: PlaybackContext, limit: Int? = nil, compact: Bool = false, albumOrder: Bool = false,
                   remove: ((Int) -> Void)? = nil) -> some View {
        DesktopTracks(store: store, songs: songs, context: context, count: min(limit ?? songs.count, songs.count), compact: compact,
                      albumOrder: albumOrder, showAlbum: !compact && !albumOrder && width >= 610,
                      showLike: !compact && width >= 475, navigate: navigate, create: { naming = .create($0) }, remove: remove)
    }
}

struct DesktopPlaylistDetail: View {
    let page: DesktopPage
    let playlist: LibraryPlaylist
    @EnvironmentObject private var extras: LibraryExtras
    private enum Phase { case loading, loaded([Song]), failed(String) }
    @ViewState private var phase = Phase.loading
    @ViewState private var revision = 0
    @ViewState private var removing = false
    private struct Key: Hashable { let id: String; let count, revision: Int }

    var body: some View {
        VStack(alignment: .leading, spacing: 22) {
            switch phase {
            case .loading: ProgressView("正在读取歌单…").padding()
            case .failed(let reason):
                page.empty("无法读取歌单", reason, symbol: "exclamationmark.circle"); Button("重试") { revision += 1 }
            case .loaded(let songs):
                let editable = page.owns(playlist)
                page.detail(DesktopItem(playlist), kind: editable ? "歌单" : "只读歌单", songs: songs,
                            empty: editable ? "在任意歌曲的更多选项里选择“加入歌单”。" : "这个歌单没有收录歌曲。",
                            list: playlist, remove: editable ? remove : nil)
                    .disabled(removing)
            }
        }.task(id: Key(id: playlist.id, count: playlist.songCount, revision: revision)) {
            phase = .loading
            do {
                let songs = try await extras.playlistSongs(playlist.id, store: page.store)
                try Task.checkCancellation(); phase = .loaded(songs)
            } catch { if !Task.isCancelled { phase = .failed(error.localizedDescription) } }
        }
    }
    private func remove(_ index: Int) {
        guard !removing else { return }; removing = true
        Task {
            await extras.removeFromPlaylist(playlist.id, at: index, store: page.store)
            // Always reload, including on conflict; never delete from a stale local copy by ID.
            phase = .loading; revision += 1; removing = false
        }
    }
}

private struct DesktopTracks: View {
    let store: MusicStore
    let songs: [Song]
    let context: PlaybackContext
    let count: Int
    let compact, albumOrder, showAlbum, showLike: Bool
    let navigate: (DesktopRoute) -> Void
    let create: (Song) -> Void
    let remove: ((Int) -> Void)?
    @EnvironmentObject private var extras: LibraryExtras
    @EnvironmentObject private var now: DesktopNowPlaying
    @FocusState private var focused: Int?
    @ViewState private var hovered: Int?

    var body: some View {
        LazyVStack(alignment: .leading, spacing: 0) {
            if !compact {
                HStack(spacing: 7) {
                    Text(albumOrder ? "#" : "").frame(width: albumOrder ? 29 : 36)
                    Text("标题").frame(maxWidth: .infinity, alignment: .leading)
                    if showAlbum { Text("专辑").frame(maxWidth: 140, alignment: .leading) }
                    if showLike { Color.clear.frame(width: 19, height: 1) }
                    Text("时长").frame(minWidth: 37, alignment: .trailing); Color.clear.frame(width: 22, height: 1)
                }
                    .font(.caption).foregroundStyle(Brand.muted).padding(.horizontal, 5).padding(.bottom, 7)
                Divider()
            }
            // Position identifies a playlist entry; the same recording can occur more than once.
            ForEach(0..<count, id: \.self) { position in
                let song = songs[position]
                if albumOrder, position == 0 ? (songs.last?.discNumber ?? 1) != (song.discNumber ?? 1) : (songs[position-1].discNumber ?? 1) != (song.discNumber ?? 1) {
                    Label("碟 \(song.discNumber ?? 1)", systemImage: "opticaldisc").font(.headline).padding(.vertical, 10)
                }
                row(song, position)
            }
        }
        .accessibilityLabel("歌曲列表")
    }
    private func row(_ song: Song, _ position: Int) -> some View {
        let current = song.id == now.songID, playing = now.playing
        return HStack(spacing: 7) {
            Button { play(position) } label: {
                ZStack {
                    if albumOrder {
                        if current { Image(systemName: playing ? "speaker.wave.2.fill" : "pause.fill").foregroundStyle(Brand.accentText) }
                        else { Text(verbatim: String(song.track ?? position + 1)).monospacedDigit().foregroundStyle(Brand.muted) }
                    } else { CoverArt(store: store, song: song).frame(width: 36, height: 36) }
                    if hovered == position || focused == position {
                        Image(systemName: "play.fill").font(.caption.bold()).foregroundStyle(Brand.onPlayButton)
                            .frame(width: 24, height: 24).background(Brand.playButton, in: Circle())
                    }
                }.frame(width: albumOrder ? 29 : 36, height: 36).contentShape(Rectangle())
            }.buttonStyle(.plain).accessibilityLabel(Text("播放 \(song.title)"))
            Button { focused = position } label: {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(verbatim: song.title).font(.body.weight(.medium)).lineLimit(1).foregroundStyle(current ? Brand.accentText : Brand.text)
                        if !song.artist.isEmpty { Text(verbatim: song.artist).font(.caption).foregroundStyle(Brand.muted).lineLimit(1) }
                    }.frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
            }.buttonStyle(.plain).focused($focused, equals: position)
                .simultaneousGesture(TapGesture(count: 2).onEnded { play(position) })
                .onKeyPress(.space) {
                    guard store.current != nil else { return .ignored }; store.toggle(); return .handled
                }
                .onKeyPress(.return) { play(position); return .handled }
                .onKeyPress(.downArrow) { focused = min(count - 1, position + 1); return .handled }
                .onKeyPress(.upArrow) { focused = max(0, position - 1); return .handled }
                .accessibilityLabel(Text("\(song.title)，\(song.artist)"))
                .accessibilityHint("双击或按回车播放")
                .accessibilityAction { play(position) }
                .accessibilityValue(Text(current ? (playing ? "正在播放" : "已暂停") : ""))
            if showAlbum {
                Button(song.album.isEmpty ? "未知专辑" : song.album) { navigate(.album(song.desktopAlbumID)) }.lineLimit(1).buttonStyle(.plain)
                    .foregroundStyle(Brand.muted).frame(maxWidth: 140, alignment: .leading)
            }
            if showLike {
                Button { Task { await extras.toggleLike(song, store: store) } } label: {
                    Image(systemName: extras.liked.contains(song.id) ? "heart.fill" : "heart")
                        .foregroundStyle(extras.liked.contains(song.id) ? Brand.accentText : Brand.muted)
                }.buttonStyle(.plain).accessibilityLabel(Text(likeLabel(song))).help(likeLabel(song))
            }
            Text(verbatim: song.duration > 0 ? playbackTime(song.duration) : "–:––").font(.callout).monospacedDigit().foregroundStyle(Brand.muted)
            Menu { menu(song, position) } label: { Image(systemName: "ellipsis").frame(width: 22, height: 23) }
                .fixedSize().menuStyle(.borderlessButton).menuIndicator(.hidden)
                .accessibilityLabel(Text("\(song.title)的更多选项")).help("更多选项")
        }.padding(.horizontal, 5).padding(.vertical, compact ? 4 : 6)
            .background((current || focused == position) ? Brand.raised : Color.clear, in: RoundedRectangle(cornerRadius: 5))
            .onHover { inside in if inside { hovered = position } else if hovered == position { hovered = nil } }
            .contextMenu { menu(song, position) }
    }
    private func likeLabel(_ song: Song) -> String { extras.liked.contains(song.id) ? "取消喜欢" : "喜欢" }
    /// This list as it is on the screen, from this very copy of the song (rules P2 and P3).
    private func play(_ position: Int) { store.play(songs, from: context, at: position) }
    @ViewBuilder private func menu(_ song: Song, _ position: Int) -> some View {
        Button("播放") { play(position) }
        Button("下一首播放") { store.enqueue([song], next: true) }
        Button("加入播放队列") { store.enqueue(song) }
        Button(likeLabel(song)) { Task { await extras.toggleLike(song, store: store) } }
        Menu("加入歌单") {
            let lists = extras.playlists.filter { !$0.readonly && !$0.owner.isEmpty && $0.owner == store.libraryAPI?.login.user }
            ForEach(lists) { list in Button(list.name) { Task { await extras.addToPlaylist(list.id, song: song, store: store) } } }
            if !lists.isEmpty { Divider() }
            Button("新建歌单…") { create(song) }
        }
        Divider()
        Button("查看艺人") { navigate(.artist(song.desktopArtistID)) }
        Button("查看专辑") { navigate(.album(song.desktopAlbumID)) }
        if let remove { Divider(); Button("从歌单移除", role: .destructive) { remove(position) } }
    }
}
#endif
