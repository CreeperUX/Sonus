#if os(macOS)
import SwiftUI
import SonusCore

/// What the menus do, the same from a page, a card, the sidebar, a song's row and the queue; and the questions they ask.
/// (The menus have this and not the store, which changes twice a second while something plays.)
@MainActor final class DesktopActions: ObservableObject {
    @Published var renaming: LibraryPlaylist?
    @Published var deleting: LibraryPlaylist?
    @Published var properties: Song?
    private(set) var navigate: (DesktopRoute) -> Void = { _ in }
    private weak var store: MusicStore?
    private weak var extras: LibraryExtras?

    func attach(_ store: MusicStore, _ extras: LibraryExtras, navigate: @escaping (DesktopRoute) -> Void) {
        self.store = store; self.extras = extras; self.navigate = navigate
    }

    /// The songs of an album, an artist or a playlist, then something with them, whatever else is done meanwhile.
    private func with(_ item: DesktopItem, _ work: @escaping @MainActor (MusicStore, [Song]) -> Void) {
        guard let store, let extras else { return }
        guard case .playlist(let id) = item.route else {
            work(store, item.route == .liked ? store.likedSongs() : item.tracks); return
        }
        Task {
            do {
                let songs = try await extras.playlistSongs(id, store: store)
                if songs.isEmpty { store.notices.say("这个歌单还是空的") } else { work(store, songs) }
            } catch { store.notices.say(error) }
        }
    }

    /// A card's or a page's play button: what plays already pauses and goes on (rule P4).
    func toggle(_ item: DesktopItem) {
        if let store, store.isCurrent(item.context) { store.toggle(); return }
        play(item)
    }
    /// (What is to play next takes the place of what was still being fetched to be played, and of nothing else.)
    func play(_ item: DesktopItem, shuffle: Bool = false) {
        guard let store, let extras else { return }
        guard case .playlist(let id) = item.route else {
            store.play(item.route == .liked ? store.likedSongs() : item.tracks, from: item.context, shuffle: shuffle); return
        }
        store.play(from: item.context, shuffle: shuffle) { try await extras.playlistSongs(id, store: store) }
    }
    func enqueue(_ item: DesktopItem, next: Bool = false) {
        with(item) { store, songs in store.enqueue(songs, next: next) }
    }
    func add(_ item: DesktopItem, to list: LibraryPlaylist?) { with(item) { [weak self] _, songs in self?.add(songs, to: list) } }

    /// To one of the user's playlists, or (nil) a new one.
    func add(_ songs: [Song], to list: LibraryPlaylist?) {
        guard let store, let extras else { return }
        Task {
            if let list { await extras.add(songs, to: list, store: store); return }
            guard let made = await extras.createPlaylist(with: songs, store: store) else { return }
            store.notices.say("已创建“\(made.name)”", .done, action: "打开") { [weak self] in self?.navigate(.playlist(made.id)) }
        }
    }
    /// 新建歌单: made at once and opened; named afterwards (rule L5).
    func createPlaylist() {
        guard let store, let extras else { return }
        Task { if let made = await extras.createPlaylist(store: store) { navigate(.playlist(made.id)) } }
    }
    func enqueue(_ song: Song, next: Bool = false) { store?.enqueue(song, next: next) }
    func startRadio(_ song: Song) { store?.startRadio(from: song) }
    /// Where a smart playlist is changed, or (nil) a new one is made: the server's web page (rule L9).
    func rulesPage(_ list: LibraryPlaylist?) -> URL? { store.flatMap { extras?.smartPlaylistPage(list, store: $0) } }
    func toggleLike(_ song: Song) {
        guard let store, let extras else { return }
        Task { await extras.toggleLike(song, store: store) }
    }
    func rename(_ list: LibraryPlaylist, to name: String) {
        guard let store, let extras else { return }
        Task { await extras.renamePlaylist(list.id, name: name, store: store) }
    }
    func delete(_ list: LibraryPlaylist, leaving route: DesktopRoute) {
        guard let store, let extras else { return }
        Task { if await extras.deletePlaylist(list.id, store: store), route == .playlist(list.id) { navigate(.home) } }
    }
}

/// 加入歌单 ▸
private struct AddToPlaylistMenu: View {
    @EnvironmentObject private var extras: LibraryExtras
    let add: (LibraryPlaylist?) -> Void
    var body: some View {
        Menu("加入歌单") {
            Button("新建歌单") { add(nil) }
            let lists = extras.editable
            if !lists.isEmpty { Divider() }
            ForEach(lists) { list in Button { add(list) } label: { Text(verbatim: list.name) } }
        }
    }
}

/// The menu of an album, an artist or a playlist (rules M1 and M2): on a card and in the sidebar 播放 and 随机播放 come first,
/// the rest is what its page offers. What cannot be done is left out.
struct DesktopItemMenu: View {
    let item: DesktopItem
    var onPage = false
    @EnvironmentObject private var actions: DesktopActions
    @EnvironmentObject private var extras: LibraryExtras
    @Environment(\.openURL) private var openURL

    var body: some View {
        if item.count > 0 {
            if !onPage {
                Button("播放") { actions.play(item) }
                Button("随机播放") { actions.play(item, shuffle: true) }
                Divider()
            }
            Button("加入播放队列") { actions.enqueue(item) }
            Button("下一首播放") { actions.enqueue(item, next: true) }
        }
        switch item.route {
        case .album:
            AddToPlaylistMenu { actions.add(item, to: $0) }
            if let artist = item.artistID {
                Divider()
                Button("查看艺人") { actions.navigate(.artist(artist)) }
            }
        case .playlist(let id):
            if let list = extras.playlists.first(where: { $0.id == id }), extras.owns(list) {
                if item.count > 0 { Divider() }
                if list.isSmart, let page = actions.rulesPage(list) { Button("在网页中修改规则") { openURL(page) } }
                Button("重命名") { actions.renaming = list }
                Button("删除歌单", role: .destructive) { actions.deleting = list }
            }
        default: EmptyView()
        }
    }
}

/// The menu of a song (rule M1), in a list, in the queue and where it plays.
struct DesktopSongMenu: View {
    enum Place {
        case list
        /// Taken out of a playlist of the user's, or of the liked songs.
        case playlist(remove: () -> Void), liked
        case queue(play: () -> Void, remove: () -> Void, up: (() -> Void)?, down: (() -> Void)?)
    }
    let song: Song
    var place = Place.list
    /// Written beside 喜欢, in the menu bar.
    var likeKey: KeyboardShortcut?
    @EnvironmentObject private var actions: DesktopActions
    @EnvironmentObject private var extras: LibraryExtras

    var body: some View {
        if case .queue(let play, let remove, let up, let down) = place {
            Button("立即播放", action: play)
            Button("从队列中移除", action: remove)
            if up != nil || down != nil {
                Divider()
                if let up { Button("上移", action: up) }
                if let down { Button("下移", action: down) }
            }
            Divider()
        } else {
            Button("加入播放队列") { actions.enqueue(song) }
        }
        Button("下一首播放") { actions.enqueue(song, next: true) }
        AddToPlaylistMenu { actions.add([song], to: $0) }
        if case .playlist(let remove) = place { Button("从歌单中移除", action: remove) }
        if case .liked = place { Button("从我喜欢的音乐中移除") { actions.toggleLike(song) } }
        Button("开始电台") { actions.startRadio(song) }
        Button(extras.liked.contains(song.id) ? "取消喜欢" : "喜欢") { actions.toggleLike(song) }.keyboardShortcut(likeKey)
        Divider()
        Button("查看艺人") { actions.navigate(.artist(song.artistKey)) }
        Button("查看专辑") { actions.navigate(.album(song.albumKey)) }
        Divider()
        Button("属性") { actions.properties = song }
    }
}

/// The questions and sheets the menus open, once for the whole window.
struct DesktopDialogs: ViewModifier {
    @ObservedObject var actions: DesktopActions
    let route: DesktopRoute

    func body(content: Content) -> some View {
        content
            .sheet(item: $actions.renaming) { list in RenameSheet(list: list) { actions.rename(list, to: $0) } }
            .sheet(item: $actions.properties) { SongProperties(song: $0) }
            .alert(Text(verbatim: "删除“\(actions.deleting?.name ?? "")”？"), isPresented: Binding(get: { actions.deleting != nil }, set: { if !$0 { actions.deleting = nil } }),
                   presenting: actions.deleting) { list in
                Button("取消", role: .cancel) {}.keyboardShortcut(.defaultAction)
                Button("删除歌单", role: .destructive) { actions.delete(list, leaving: route) }
            } message: { _ in Text("只删除这个歌单，音乐库里的歌曲不受影响。") }
    }
}

private struct RenameSheet: View {
    let list: LibraryPlaylist
    let save: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @ViewState private var name: String
    init(list: LibraryPlaylist, save: @escaping (String) -> Void) {
        self.list = list; self.save = save; _name = ViewState(initialValue: list.name)
    }
    var body: some View {
        let value = name.trimmingCharacters(in: .whitespacesAndNewlines)
        VStack(alignment: .leading, spacing: 16) {
            Text("重命名歌单").font(.title2.bold()).accessibilityAddTraits(.isHeader)
            TextField("名称", text: $name).textFieldStyle(.roundedBorder)
                .onChange(of: name) { _, text in if text.count > LibraryExtras.longestName { name = String(text.prefix(LibraryExtras.longestName)) } }
            HStack {
                Spacer()
                Button("取消") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("重命名") { save(value); dismiss() }.keyboardShortcut(.defaultAction).disabled(value.isEmpty || value == list.name)
            }
        }.padding(24).frame(width: 360)
    }
}

/// 属性: what the file and the server say of a song.
private struct SongProperties: View {
    let song: Song
    @Environment(\.dismiss) private var dismiss
    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("属性").font(.title2.bold()).accessibilityAddTraits(.isHeader)
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    FactList(facts: SongFacts.tags(song))
                    Divider()
                    FactList(facts: SongFacts.file(song))
                }.frame(maxWidth: .infinity, alignment: .leading)
            }
            HStack { Spacer(); Button("关闭") { dismiss() }.keyboardShortcut(.defaultAction) }
        }.padding(24).frame(width: 460, height: 460)
    }
}

struct FactList: View {
    let facts: [(name: String, value: String)]
    var body: some View {
        Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 16, verticalSpacing: 7) {
            ForEach(facts, id: \.name) { fact in
                GridRow {
                    Text(verbatim: fact.name).foregroundStyle(Brand.muted).gridColumnAlignment(.leading)
                    Text(verbatim: fact.value).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                }.accessibilityElement(children: .combine)
            }
        }.font(.system(size: FontSize.secondary))
    }
}

enum SongFacts {
    typealias Fact = (name: String, value: String)
    static func tags(_ song: Song) -> [Fact] {
        let number = song.track.map { track in (song.discNumber ?? 1) > 1 ? "\(song.discNumber ?? 1).\(track)" : "\(track)" }
        return given([("标题", song.title), ("艺人", song.artist), ("专辑", song.album), ("序号", number), ("流派", song.genre),
                      ("年份", song.year.map { "\($0)" }), ("时长", song.duration > 0 ? playbackTime(song.duration) : nil)])
    }
    /// 音频信息
    static func file(_ song: Song) -> [Fact] {
        let kHz = song.samplingRate.flatMap { $0 > 0 ? "\((Double($0) / 1000).formatted(.number.precision(.fractionLength(0...1)))) kHz" : nil }
        let size = song.size.flatMap { $0 > 0 ? ByteCountFormatter.string(fromByteCount: Int64($0), countStyle: .file) : nil }
        let played = ServerTime.date(song.played).map { $0.formatted(date: .abbreviated, time: .shortened) }
        func gain(_ db: Double?) -> String? { db.map { String(format: "%+.2f dB", $0) } }
        return given([("编码", song.suffix?.uppercased()), ("比特率", song.bitRate.flatMap { $0 > 0 ? "\($0) kbps" : nil }), ("采样率", kHz),
                      ("位深", song.bitDepth.flatMap { $0 > 0 ? "\($0) 位" : nil }), ("文件大小", size),
                      ("回放增益（歌曲）", gain(song.replayGain?.trackGain)), ("回放增益（专辑）", gain(song.replayGain?.albumGain)),
                      ("播放次数", "\(song.playCount ?? 0)"), ("上次播放", played ?? "从未"), ("位置", song.path)])
    }
    private static func given(_ facts: [(String, String?)]) -> [Fact] {
        facts.compactMap { name, value in value.flatMap { $0.isEmpty ? nil : (name: name, value: $0) } }
    }
}
#endif
