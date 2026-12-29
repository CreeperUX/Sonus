#if os(macOS)
import SwiftUI
import SonusCore

/// The song's lyrics: a few lines on the panel's card, or all of them on a page of their own.
struct LyricLines: View {
    let store: MusicStore
    let song: Song
    let full: Bool
    @EnvironmentObject private var extras: LibraryExtras
    @Environment(\.accessibilityReduceMotion) private var still
    private enum Phase { case loading, loaded([LibraryLyric]), failed(String) }
    @ViewState private var phase = Phase.loading
    @ViewState private var attempt = 0
    @ViewState private var follow = LyricFollow()
    /// The line that is sung. The position changes twice a second, this only from line to line.
    @ViewState private var active: Int?
    private func lineNow(_ lines: [LibraryLyric], at position: Double) -> Int? { LibraryLyric.current(in: lines, at: position) }

    var body: some View {
        Group {
            switch phase {
            case .loading: ProgressView("正在读取歌词…").controlSize(.small)
            // That they could not be read is not that there are none (rule L4).
            case .failed(let reason):
                VStack(alignment: .leading, spacing: 8) {
                    Text("歌词没有读出来：\(reason)").foregroundStyle(Brand.muted)
                    Button("重试") { attempt += 1 }
                }
            case .loaded(let lines):
                if lines.isEmpty { Text("这首歌没有歌词").foregroundStyle(Brand.muted) }
                else if full { page(lines) } else { excerpt(lines) }
            }
        }
        .onReceive(store.clock.$position) { position in
            guard case .loaded(let lines) = phase else { return }
            let line = lineNow(lines, at: position)
            if line != active { active = line }
        }
        .task(id: attempt) {
            phase = .loading
            do {
                let lines = try await extras.lyrics(for: song, store: store)
                if !Task.isCancelled { active = lineNow(lines, at: store.position); phase = .loaded(lines) }
            } catch { if !Task.isCancelled, !error.isCancellation { phase = .failed(Notices.words(error)) } }
        }
    }

    private func page(_ lines: [LibraryLyric]) -> some View {
        let timed = lines.contains { $0.seconds != nil }
        return ScrollViewReader { reader in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 18) {
                    if !timed { Text("这些歌词没有时间，不会跟着歌走。").font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted) }
                    ForEach(lines.indices, id: \.self) { i in line(lines[i], active: active == i, timed: timed).id(i) }
                }.frame(maxWidth: 760, alignment: .leading).frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.vertical, 24)
                    .background(UserScrollWatcher { follow.userScrolled(at: Date()) })
            }
            // The line that is sung stands in the upper third; whoever scrolls is left alone for 5 s (rule L8).
            .onChange(of: active, initial: true) { _, i in
                guard let i, follow.follows(at: Date()) else { return }
                withAnimation(still ? nil : Motion.enter(Motion.Shared.sheet)) { reader.scrollTo(i, anchor: UnitPoint(x: 0, y: 0.33)) }
            }
        }
    }
    private func excerpt(_ lines: [LibraryLyric]) -> some View {
        let timed = lines.contains { $0.seconds != nil }
        let start = min(max(0, (active ?? 0) - 1), max(0, lines.count - 4))
        return VStack(alignment: .leading, spacing: 8) {
            ForEach(start..<min(start + 4, lines.count), id: \.self) { i in line(lines[i], active: active == i, timed: timed) }
        }
    }
    @ViewBuilder private func line(_ value: LibraryLyric, active: Bool, timed: Bool) -> some View {
        // Without times no line is the one that is sung: all of them can be read well.
        let text = Text(verbatim: value.text.isEmpty ? "♪" : value.text).font(.system(size: full ? FontSize.lyrics : 15, weight: full ? .bold : .medium))
            .foregroundStyle(active ? Brand.text : timed ? Brand.quiet : Brand.text).multilineTextAlignment(.leading)
            .fixedSize(horizontal: false, vertical: true)
        if let seconds = value.seconds {
            Button { follow = LyricFollow(); store.seek(seconds) } label: { text }.buttonStyle(.plain).help("跳到 \(playbackTime(seconds))")
                .accessibilityAddTraits(active ? .isSelected : [])
        } else { text }
    }
}

/// Hears of the scrolling that a person does, not of that the app does itself.
private struct UserScrollWatcher: NSViewRepresentable {
    let scrolled: () -> Void
    func makeNSView(context: Context) -> Watcher { Watcher() }
    func updateNSView(_ view: Watcher, context: Context) { view.scrolled = scrolled }

    final class Watcher: NSView {
        var scrolled: () -> Void = {}
        private var observers: [NSObjectProtocol] = []
        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            stop()
            guard window != nil, let scroll = enclosingScrollView else { return }
            observers = [NSScrollView.willStartLiveScrollNotification, NSScrollView.didLiveScrollNotification, NSScrollView.didEndLiveScrollNotification].map { name in
                NotificationCenter.default.addObserver(forName: name, object: scroll, queue: .main) { [weak self] _ in
                    MainActor.assumeIsolated { self?.scrolled() }
                }
            }
        }
        private func stop() { observers.forEach(NotificationCenter.default.removeObserver); observers = [] }
        deinit { observers.forEach(NotificationCenter.default.removeObserver) }
    }
}

/// 歌词, as a page.
struct LyricsPage: View {
    @ObservedObject var store: MusicStore
    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let song = store.current {
                VStack(alignment: .leading, spacing: 5) {
                    Text("歌词").font(.system(size: FontSize.secondary, weight: .semibold)).foregroundStyle(Brand.muted)
                    Text(verbatim: song.title).font(Brand.title(FontSize.pageTitle)).lineLimit(2).accessibilityAddTraits(.isHeader)
                    Text(verbatim: song.artist).foregroundStyle(Brand.muted)
                }
                LyricLines(store: store, song: song, full: true).id(song.id).padding(.top, 12)
            } else {
                Text("歌词").font(Brand.title(FontSize.pageTitle)).accessibilityAddTraits(.isHeader)
                Text("还没有播放任何歌曲").foregroundStyle(Brand.muted).padding(.top, 12)
            }
            Spacer(minLength: 0)
        }.padding(.horizontal, Space.pageEdge).padding(.top, 24).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .modifier(PageEntrance()).foregroundStyle(Brand.text).background(Brand.panel)
            .toolbarBackground(.hidden, for: .windowToolbar)
    }
}
#endif
