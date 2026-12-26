#if os(macOS)
import Combine
import SwiftUI
import UniformTypeIdentifiers
import SonusCore

extension DesktopPage {
    @ViewBuilder func albumPage(_ id: AlbumGroup.ID) -> some View {
        if let album = index.album(id) {
            let item = DesktopItem(album)
            hero(item, kind: "专辑", songs: album.tracks) {
                HStack(spacing: 6) {
                    if let artist = item.artistID { Button(album.artist) { navigate(.artist(artist)) }.buttonStyle(.link) }
                    else { Text(verbatim: album.artist) }
                    if let year = album.year { Text(verbatim: "· \(year)").foregroundStyle(Brand.muted) }
                }
            }
            actionRow(item, songs: album.tracks)
            // Describe the recording actually displayed, not every track on a mixed-resolution album.
            if let first = album.tracks.first {
                let quality = [first.suffix?.uppercased(), first.bitDepth.flatMap { $0 > 0 ? "\($0) 位" : nil },
                               first.samplingRate.flatMap { $0 > 0 ? String(format: "%g kHz", Double($0) / 1000) : nil }].compactMap { $0 }.filter { !$0.isEmpty }
                if !quality.isEmpty {
                    HStack(spacing: 6) {
                        ForEach(quality, id: \.self) { part in Text(verbatim: part).padding(.horizontal, 7).padding(.vertical, 3).background(Brand.raised, in: RoundedRectangle(cornerRadius: 4)) }
                        if first.desktopHiRes { Text("Hi-Res").foregroundStyle(Brand.accentText).bold() }
                    }.font(.caption).help("首曲音质").accessibilityLabel(Text("首曲音质：\(quality.joined(separator: "，"))"))
                }
            }
            trackList(album.tracks, from: item.context, albumOrder: true)
            if let year = album.year { Text(verbatim: "发行于 \(year) 年").font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted) }
        } else { missing("找不到这张专辑", route: .albums) }
    }

    @ViewBuilder func artistPage(_ id: String) -> some View {
        if let artist = index.artist(id) {
            let item = DesktopItem(artist)
            hero(item, kind: "艺人", songs: artist.tracks) {
                Text("\(artist.albums.count) 张专辑" + (artist.plays > 0 ? " · 播放 \(artist.plays) 次" : ""))
            }
            actionRow(item, songs: artist.tracks)
            DesktopPopularSongs(page: self, artist: artist, context: item.context)
            if !artist.albums.isEmpty { heading("唱片"); grid(artist.albums.map(DesktopItem.init)) }
            DesktopBiography(page: self, artist: artist)
            shelf("同流派艺人", index.related(to: artist), item: DesktopItem.init)
        } else { missing("找不到这位艺人", route: .artists) }
    }

    @ViewBuilder func genrePage(_ name: String) -> some View {
        let songs = index.tracks(ofGenre: name), context = PlaybackContext(kind: "genre", id: name, label: name)
        heading(name, page: true)
        if songs.isEmpty { empty("没有找到“\(name)”", "", symbol: "music.note") }
        else {
            playRow(name, songs: songs, from: context) {}
            let albums = Set(songs.map(\.albumKey))
            shelf("专辑", index.albums.filter { albums.contains($0.id) }, item: DesktopItem.init)
            heading("歌曲"); trackList(songs, from: context)
        }
    }

    func hero<Credit: View>(_ item: DesktopItem, kind: String, songs: [Song], @ViewBuilder credit: () -> Credit) -> some View {
        let small = width < 410
        let side: CGFloat = small ? 117 : min(item.artist ? Size.artistCover : Size.pageCover, max(124, width * 0.32))
        let layout = small ? AnyLayout(VStackLayout(alignment: .leading, spacing: 14)) : AnyLayout(HStackLayout(alignment: .bottom, spacing: 20))
        let seconds = songs.reduce(0.0) { $0 + ($1.duration.isFinite ? max(0, $1.duration) : 0) }
        return layout {
            DesktopArtwork(store: store, item: item).frame(width: side, height: side)
            VStack(alignment: .leading, spacing: 7) {
                Text(verbatim: kind).font(.system(size: FontSize.secondary, weight: .semibold)).foregroundStyle(Brand.muted)
                Text(verbatim: item.title).font(Brand.title(width >= 700 ? FontSize.hero : 34)).lineLimit(4)
                    .accessibilityAddTraits(.isHeader)
                credit().font(.system(size: FontSize.songTitle, weight: .semibold))
                Text(verbatim: Words.songs(songs.count) + (seconds > 0 ? "，\(Words.length(seconds))" : ""))
                    .font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted)
            }.frame(maxWidth: .infinity, alignment: .leading)
        }.frame(maxWidth: .infinity, alignment: .leading).padding(.top, 6)
    }

    /// 播放 · 随机播放 · 更多
    func actionRow(_ item: DesktopItem, songs: [Song]) -> some View {
        playRow(item.title, songs: songs, from: item.context) {
            Menu { DesktopItemMenu(item: item, onPage: true) } label: { Image(systemName: "ellipsis").font(.system(size: 16)).frame(width: 32, height: 32) }
                .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize().tint(Brand.text).accessibilityLabel(Text("\(item.title) 的更多选项")).help("更多选项")
        }
    }
    func playRow<More: View>(_ name: String, songs: [Song], from context: PlaybackContext, @ViewBuilder more: () -> More) -> some View {
        HStack(spacing: 14) {
            DesktopPlayDisc(name: name, side: 48, context: context) { store.toggle(songs, from: context) }
            Button { store.play(songs, from: context, shuffle: true) } label: { Image(systemName: "shuffle").font(.system(size: 18, weight: .medium)).frame(width: 32, height: 32).contentShape(Rectangle()) }
                .buttonStyle(.plain).help("随机播放 \(name)").accessibilityLabel(Text("随机播放 \(name)"))
            more()
        }.disabled(songs.isEmpty)
    }

    func trackList(_ songs: [Song], from context: PlaybackContext, limit: Int? = nil, compact: Bool = false, albumOrder: Bool = false,
                   edit: DesktopTrackEdit = .none) -> some View {
        DesktopTracks(store: store, songs: songs, context: context, count: min(limit ?? songs.count, songs.count), compact: compact,
                      albumOrder: albumOrder, showAlbum: !compact && !albumOrder && width >= 610,
                      showLike: !compact && width >= 475, navigate: navigate, edit: edit)
    }
}

/// 热门: the five songs heard most, or ten.
private struct DesktopPopularSongs: View {
    let page: DesktopPage
    let artist: ArtistGroup
    let context: PlaybackContext
    @ViewState private var more = false
    var body: some View {
        let songs = artist.tracks.enumerated().sorted { a, b in
            let x = a.element.playCount ?? 0, y = b.element.playCount ?? 0
            return x != y ? x > y : a.offset < b.offset
        }.map { $0.element }
        VStack(alignment: .leading, spacing: 12) {
            page.heading("热门")
            page.trackList(songs, from: context, limit: more ? 10 : 5, compact: true)
            if songs.count > 5 { Button(more ? "收起" : "显示更多") { more.toggle() }.buttonStyle(.link) }
        }
    }
}

/// 简介, when the server has one. That it cannot be read is no news on a page that has the music.
private struct DesktopBiography: View {
    let page: DesktopPage
    let artist: ArtistGroup
    @EnvironmentObject private var extras: LibraryExtras
    @ViewState private var about: ArtistBiography?
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let about {
                page.heading("简介")
                Text(verbatim: about.text).lineSpacing(4).textSelection(.enabled).frame(maxWidth: 720, alignment: .leading)
                if let link = about.link { Link("在 Last.fm 上阅读全文", destination: link) }
            }
        }.task(id: artist.id) { about = try? await extras.biography(of: artist.id, store: page.store) }
    }
}

/// 我喜欢的音乐: the latest first; one that is no longer liked goes.
struct DesktopLikedPage: View {
    let page: DesktopPage
    @EnvironmentObject private var extras: LibraryExtras
    var body: some View {
        let songs = page.store.likedSongs(), item = page.liked
        VStack(alignment: .leading, spacing: 22) {
            page.hero(item, kind: "歌单", songs: songs) { Text(verbatim: page.store.libraryAPI?.login.user ?? "") }
            page.actionRow(item, songs: songs)
            if songs.isEmpty { page.empty("还没有喜欢的歌曲", "在任意歌曲的“更多选项”中选择“喜欢”。", symbol: "heart") }
            else { page.trackList(songs, from: item.context, edit: .liked) }
        }
    }
}

struct DesktopPlaylistDetail: View {
    let page: DesktopPage
    let playlist: LibraryPlaylist
    @EnvironmentObject private var extras: LibraryExtras
    @EnvironmentObject private var actions: DesktopActions
    @Environment(\.openURL) private var openURL
    private enum Phase { case loading, loaded([Song]), failed(String) }
    @ViewState private var phase = Phase.loading
    @ViewState private var attempt = 0
    /// How often it was changed here: what was read before the last change is behind.
    @ViewState private var changes = 0
    private struct Key: Hashable { let id: String, changed: String?, count, attempt: Int }

    var body: some View {
        VStack(alignment: .leading, spacing: 22) {
            switch phase {
            case .loading: ProgressView("正在读取歌单…").padding()
            case .failed(let reason): page.failed("无法读取歌单", reason) { phase = .loading; attempt += 1 }
            case .loaded(let songs): loaded(songs)
            }
        }.task(id: Key(id: playlist.id, changed: playlist.changed, count: playlist.songCount, attempt: attempt)) {
            // The songs there are stay on the screen until the new ones are here.
            do {
                var songs: [Song], seen: Int
                repeat {
                    seen = changes; songs = try await extras.playlistSongs(playlist.id, store: page.store)
                    try Task.checkCancellation()
                } while seen != changes
                phase = .loaded(songs)
            } catch { if !Task.isCancelled, !error.isCancellation { phase = .failed(Notices.words(error)) } }
        }
    }

    @ViewBuilder private func loaded(_ songs: [Song]) -> some View {
        let item = DesktopItem(playlist), editable = extras.canEdit(playlist)
        page.hero(item, kind: playlist.isSmart ? "智能歌单" : playlist.readonly ? "歌单（只读）" : "歌单", songs: songs) { Text(verbatim: playlist.owner) }
        page.actionRow(item, songs: songs)
        if playlist.isSmart, extras.owns(playlist), let rules = actions.rulesPage(playlist) {
            HStack(spacing: 8) {
                Text("按规则自动选歌。").foregroundStyle(Brand.muted)
                Button("在网页中修改规则") { openURL(rules) }.buttonStyle(.link)
            }.font(.system(size: FontSize.secondary))
        }
        if songs.isEmpty { page.empty("这个歌单还是空的", editable ? "在任意歌曲的“更多选项”中选择“加入歌单”。" : "", symbol: "music.note.list") }
        else { page.trackList(songs, from: item.context, edit: editable ? .playlist(remove: { remove($0, songs) }, move: { await move($0, $1, songs) }) : .none) }
    }

    private func remove(_ index: Int, _ songs: [Song]) {
        Task { show(await extras.remove(at: index, of: songs, from: playlist, store: page.store)) }
    }
    private func move(_ index: Int, _ target: Int, _ songs: [Song]) async -> Bool {
        show(await extras.move(from: index, to: target, of: songs, in: playlist, store: page.store))
    }
    /// Shown when the server did it; when it did not, read again: never changed from a copy that is behind.
    @discardableResult private func show(_ songs: [Song]?) -> Bool {
        if let songs { phase = .loaded(songs); changes += 1 } else { attempt += 1 }
        return songs != nil
    }
}

/// What can be done to a list of songs besides playing it.
enum DesktopTrackEdit {
    case none, liked
    /// `move(from, before)`: places in the list, its count for the end. True: it was done.
    case playlist(remove: (Int) -> Void, move: @MainActor (Int, Int) async -> Bool)
}

/// A row on its way to another place of its own list.
private struct TrackDragTicket: Codable, Transferable {
    let list: UUID
    let position: Int
    /// The song that was there.
    let song: String
    static var transferRepresentation: some TransferRepresentation {
        CodableRepresentation(contentType: UTType(exportedAs: "com.creeperux.sonus.track-row")).visibility(.ownProcess)
    }
}

private struct DesktopTracks: View {
    let store: MusicStore
    let songs: [Song]
    let context: PlaybackContext
    let count: Int
    let compact, albumOrder, showAlbum, showLike: Bool
    let navigate: (DesktopRoute) -> Void
    let edit: DesktopTrackEdit
    @EnvironmentObject private var extras: LibraryExtras
    @EnvironmentObject private var now: DesktopNowPlaying
    @EnvironmentObject private var actions: DesktopActions
    @Environment(\.revealRow) private var reveal
    @Environment(\.everyControl) private var every
    @FocusState private var focused: Int?
    @ViewState private var target: Int?
    @ViewState private var list = UUID()
    @ViewState private var entrance = RowsEntrance() // (what it says is for the rows alone)
    @ViewState private var moving = false
    /// Where the focus goes by the keys.
    @ViewState private var going: Int?
    private var movable: Bool { if case .playlist = edit { return true } else { return false } }

    var body: some View {
        LazyVStack(alignment: .leading, spacing: 0) {
            if !compact {
                HStack(spacing: 10) {
                    if movable { Color.clear.frame(width: 12, height: 1) }
                    Text(albumOrder ? "#" : "").frame(width: albumOrder ? 29 : Size.songCover)
                    Text("标题").frame(maxWidth: .infinity, alignment: .leading)
                    if showAlbum { Text("专辑").frame(maxWidth: 200, alignment: .leading) }
                    if showLike { Color.clear.frame(width: Size.minTarget, height: 1) }
                    Text("时长").frame(minWidth: 44, alignment: .trailing); Color.clear.frame(width: Size.minTarget, height: 1)
                }
                    .font(.system(size: FontSize.figures)).foregroundStyle(Brand.muted).padding(.horizontal, 8).padding(.bottom, 7)
                Divider()
            }
            // Position identifies a playlist entry; the same recording can occur more than once.
            ForEach(0..<count, id: \.rowID) { position in
                let song = songs[position]
                if albumOrder, position == 0 ? (songs.last?.discNumber ?? 1) != (song.discNumber ?? 1) : (songs[position-1].discNumber ?? 1) != (song.discNumber ?? 1) {
                    Label("碟片 \(song.discNumber ?? 1)", systemImage: "opticaldisc").font(.headline).padding(.vertical, 10)
                }
                row(song, position).modifier(RowEntrance(place: position, rows: entrance))
            }
            if case .playlist(_, let move) = edit, count > 1 {
                Color.clear.frame(height: 16).modifier(TrackDrop(target: count, over: $target) { drop($0, before: count, move) })
            }
        }
        .onAppear { entrance.over = true }
        .task {
            // Opened from what plays: that song in the middle, once (rule N5).
            guard !compact, context.isSame(as: now.context), let id = now.songID, let position = songs.prefix(count).firstIndex(where: { $0.id == id }) else { return }
            try? await Task.sleep(for: .milliseconds(50)) // (after the first layout)
            reveal(position.rowID, true)
        }
        .accessibilityLabel("歌曲列表")
    }
    @ViewBuilder private func row(_ song: Song, _ position: Int) -> some View {
        if case .playlist(_, let move) = edit {
            content(song, position).modifier(TrackDrop(target: position, over: $target) { drop($0, before: position, move) })
        } else { content(song, position) }
    }
    private func content(_ song: Song, _ position: Int) -> some View {
        // (Read here, by the list: what a row reads by itself while it is drawn is not looked at again when it changes.)
        let look = TrackLook(current: song.id == now.songID, playing: now.playing, chosen: focused == position, liked: extras.liked.contains(song.id), every: every)
        return PointerRow(chosen: look.chosen) { cells(song, position, look, $0) }
    }
    private struct TrackLook { let current, playing, chosen, liked, every: Bool }
    private func cells(_ song: Song, _ position: Int, _ look: TrackLook, _ pointer: RowPointer) -> some View {
        let current = look.current, playing = look.playing, liked = look.liked
        let active = pointer.rests || look.chosen, ready = pointer.ready || look.chosen || look.every
        let ticket = TrackDragTicket(list: list, position: position, song: song.id)
        return HStack(spacing: 10) {
            if movable {
                Image(systemName: "line.3.horizontal").font(.caption).foregroundStyle(Brand.muted).opacity(active ? 1 : 0)
                    .frame(width: 12, height: 40).contentShape(Rectangle()).help("拖动以调整次序")
                    .onDrag {
                        let provider = NSItemProvider(); provider.register(ticket); return provider
                    }.accessibilityHidden(true) // (Alt with the arrow keys does the same)
            }
            ZStack {
                if albumOrder {
                    if !active {
                        if current { PlayingMark(playing: playing) }
                        else { Text(verbatim: String(song.track ?? position + 1)).monospacedDigit().foregroundStyle(Brand.muted) }
                    }
                } else { CoverArt(store: store, song: song, size: .row).frame(width: Size.songCover, height: Size.songCover) }
                if active {
                    Image(systemName: "play.fill").font(.caption.bold()).foregroundStyle(albumOrder ? Brand.text : Color.white)
                        .frame(width: albumOrder ? 28 : Size.songCover, height: Size.songCover).background(albumOrder ? Color.clear : Color.black.opacity(0.5), in: CoverShape())
                } else if current && !albumOrder {
                    PlayingMark(playing: playing, onCover: true).frame(width: Size.songCover, height: Size.songCover).background(Color.black.opacity(0.5), in: CoverShape())
                }
            }.frame(width: albumOrder ? 29 : Size.songCover, height: Size.songCover).contentShape(Rectangle())
                .onTapGesture { play(position) }.accessibilityHidden(true)
            // One click chooses the row, two or Return play it (rule P1). No button: one takes the focus from a click only when
            // the system's keyboard navigation is on.
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: song.title).font(.system(size: FontSize.songTitle, weight: .medium)).lineLimit(1).foregroundStyle(current ? Brand.accentText : Brand.text)
                if !song.artist.isEmpty { Text(verbatim: song.artist).font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted).lineLimit(1) }
            }.frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                .focusable(interactions: .edit).focused($focused, equals: position).focusEffectDisabled()
                .simultaneousGesture(TapGesture(count: 2).onEnded { play(position) })
                .onKeyPress(.return) { play(position); return .handled }
                .onKeyPress(.space, phases: [.down, .repeat]) { press in // (what DesktopKeys leaves to the view with the focus)
                    if press.phase == .down { store.toggle() }
                    return .handled
                }
                .onKeyPress(keys: [.upArrow, .downArrow]) { press in
                    let step = press.key == .downArrow ? 1 : -1
                    // Alt moves the song itself (rules Q2 and L5).
                    if press.modifiers.contains(.option) {
                        guard case .playlist(_, let move) = edit else { return .ignored }
                        shift(position, by: step, move)
                    } else { go(to: min(count - 1, max(0, position + step))) }
                    return .handled
                }
                .accessibilityElement(children: .ignore).accessibilityAddTraits(.isButton)
                .accessibilityLabel(Text(verbatim: "\(song.title)，\(song.artist)"))
                .accessibilityHint("双击或按回车播放")
                .accessibilityAction { play(position) }
                .accessibilityValue(Text(current ? (playing ? "正在播放" : "已暂停") : ""))
            if showAlbum {
                RowLink(text: song.album.isEmpty ? "未知专辑" : song.album, button: look.every) { navigate(.album(song.albumKey)) }.lineLimit(1)
                    .font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted).frame(maxWidth: 200, alignment: .leading)
            }
            if showLike && !liked && !ready { Color.clear.frame(width: Size.minTarget, height: Size.minTarget) }
            else if showLike {
                Button { actions.toggleLike(song) } label: {
                    Image(systemName: liked ? "heart.fill" : "heart").foregroundStyle(liked ? Brand.accentText : Brand.muted).frame(width: Size.minTarget, height: Size.minTarget).contentShape(Rectangle())
                }.buttonStyle(.plain).opacity(liked || active ? 1 : 0).accessibilityLabel("喜欢").accessibilityValue(liked ? "开" : "关").help(liked ? "取消喜欢" : "喜欢")
            }
            Text(verbatim: song.duration > 0 ? playbackTime(song.duration) : "–:––").font(.system(size: FontSize.figures)).monospacedDigit().foregroundStyle(Brand.muted).frame(minWidth: 44, alignment: .trailing)
            if ready {
                Menu { menu(song, position) } label: { Image(systemName: "ellipsis").frame(width: Size.minTarget, height: Size.minTarget) }
                    .fixedSize().menuStyle(.borderlessButton).menuIndicator(.hidden).tint(Brand.muted).opacity(active ? 1 : 0.01)
                    .frame(width: Size.minTarget, height: Size.minTarget) // (as wide as the place kept for it, or the columns would jump)
                    .accessibilityLabel(Text("\(song.title) 的更多选项")).help("更多选项")
            } else { Color.clear.frame(width: Size.minTarget, height: Size.minTarget) }
        }.padding(.horizontal, 8).frame(height: Size.songRow)
            .simultaneousGesture(TapGesture().onEnded { // (anywhere in the row)
                going = position
                let pressed = DesktopKeys.pressed, typed = DesktopKeys.typing
                Task {
                    // A click on the name gives the row the focus by itself, and given a second time meanwhile it can be lost.
                    try? await Task.sleep(for: .milliseconds(50))
                    if going == position, focused != position, pressed == DesktopKeys.pressed, typed || !DesktopKeys.typing { focused = position }
                }
            })
            .contextMenu { menu(song, position) }
            .probe("track-\(position)", focused: look.chosen)
    }
    /// ⌥↑ and ⌥↓: one place on, and the focus goes with it. A key that is held down waits for the server.
    private func shift(_ position: Int, by step: Int, _ move: @escaping @MainActor (Int, Int) async -> Bool) {
        guard !moving, (0..<count).contains(position + step) else { return }
        moving = true
        Task {
            if await move(position, step > 0 ? position + 2 : position - 1), !DesktopKeys.typing { go(to: position + step) }
            moving = false
        }
    }
    private func go(to position: Int) {
        going = position; focused = position; reveal(position.rowID, false)
        Task {
            // A row that was out of sight is there, and can take the focus, only after the page has scrolled.
            try? await Task.sleep(for: .milliseconds(50))
            if going == position, focused == nil, !DesktopKeys.typing { focused = position }
        }
    }
    private func drop(_ ticket: TrackDragTicket, before target: Int, _ move: @escaping @MainActor (Int, Int) async -> Bool) -> Bool {
        // The list may have changed under the drag: the place is good only while that song stands there.
        guard ticket.list == list, songs.indices.contains(ticket.position), songs[ticket.position].id == ticket.song,
              ticket.position != target, ticket.position + 1 != target else { return false }
        Task { await move(ticket.position, target) }
        return true
    }
    /// This list as it is on the screen, from this very copy of the song (rules P2 and P3).
    private func play(_ position: Int) { store.play(songs, from: context, at: position) }
    private func menu(_ song: Song, _ position: Int) -> some View {
        let place: DesktopSongMenu.Place
        switch edit {
        case .none: place = .list
        case .liked: place = .liked
        case .playlist(let remove, _): place = .playlist(remove: { remove(position) })
        }
        return DesktopSongMenu(song: song, place: place)
    }
}

/// Words in a row that lead somewhere: a click is enough, and a button only for who comes to it with the keyboard.
private struct RowLink: View {
    let text: String
    let button: Bool
    let open: () -> Void
    var body: some View {
        if button { Button(text, action: open).buttonStyle(.plain) }
        else { Text(verbatim: text).onTapGesture(perform: open).accessibilityAddTraits(.isButton).accessibilityAction(.default, open) }
    }
}

/// A line shows where the row would go.
private struct TrackDrop: ViewModifier {
    let target: Int
    @Binding var over: Int?
    let accept: (TrackDragTicket) -> Bool
    func body(content: Content) -> some View {
        content.contentShape(Rectangle())
            .overlay(alignment: .top) { if over == target { Rectangle().fill(Brand.accentText).frame(height: 2).allowsHitTesting(false) } }
            .dropDestination(for: TrackDragTicket.self) { tickets, _ in
                over = nil
                guard let ticket = tickets.first, tickets.count == 1 else { return false }
                return accept(ticket)
            } isTargeted: { inside in if inside { over = target } else if over == target { over = nil } }
    }
}
#endif
