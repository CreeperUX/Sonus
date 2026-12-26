#if os(macOS)
import Accessibility
import Combine
import SwiftUI
import SonusCore

/// What the pages mark: the song that plays, whether it does, and what it comes from. The store itself changes with the queue,
/// the devices and the volume too; a page that watched it would be laid out anew each time.
@MainActor final class DesktopNowPlaying: ObservableObject {
    @Published private(set) var songID: String?
    @Published private(set) var playing = false
    @Published private(set) var context: PlaybackContext?
    private var changes: AnyCancellable?

    func watch(_ store: MusicStore) {
        guard changes == nil else { return }
        // @Published 在更新值之前发送，下一轮主线程再读完整的状态。
        changes = store.objectWillChange.receive(on: DispatchQueue.main).sink { [weak self, weak store] in
            if let self, let store { self.read(store) }
        }
        read(store)
    }
    private func read(_ store: MusicStore) {
        if songID != store.current?.id { songID = store.current?.id }
        if playing != store.playing { playing = store.playing }
        if context != store.context { context = store.context }
    }
}

/// The notices at the bottom of the window (rule W5). A failure does not look like the others, and each is read out (A3).
struct NoticesView: View {
    @ObservedObject var notices: Notices
    @Environment(\.accessibilityReduceMotion) private var still

    var body: some View {
        VStack(spacing: 8) {
            ForEach(notices.shown) { notice in
                row(notice).transition(.asymmetric(insertion: (still ? AnyTransition.opacity : .opacity.combined(with: .offset(y: Motion.Shared.rowRise))).animation(Motion.enter(Motion.Shared.enter)),
                                                   removal: .opacity.animation(Motion.leave(Motion.Shared.exit))))
            }
        }.padding(.bottom, 14).padding(.horizontal, 20)
            .animation(still ? nil : Motion.enter(Motion.Shared.control), value: notices.shown.map(\.id))
            .onChange(of: notices.shown.last?.id) { _, id in
                guard let id, let notice = notices.shown.first(where: { $0.id == id }) else { return }
                AccessibilityNotification.Announcement(notice.text).post()
            }
    }
    private func row(_ notice: Notice) -> some View {
        HStack(spacing: 10) {
            Image(systemName: Self.symbol(notice.kind)).foregroundStyle(Self.color(notice.kind)).accessibilityHidden(true)
            Text(verbatim: notice.text).font(.system(size: FontSize.secondary)).lineLimit(3).fixedSize(horizontal: false, vertical: true)
            if let action = notice.action {
                Button(action) { notices.act(notice.id) }.buttonStyle(.plain).font(.system(size: FontSize.secondary, weight: .semibold)).foregroundStyle(Brand.accentText)
            }
            Button { notices.dismiss(notice.id) } label: { Image(systemName: "xmark").font(.caption.weight(.bold)).frame(width: Size.minTarget, height: Size.minTarget).contentShape(Rectangle()) }
                .buttonStyle(.plain).foregroundStyle(Brand.muted).accessibilityLabel("关闭").help("关闭")
        }
        .padding(.leading, 14).padding(.trailing, 6).frame(minHeight: 40)
        .background(Brand.toast, in: RoundedRectangle(cornerRadius: Corner.panel))
        .overlay { RoundedRectangle(cornerRadius: Corner.panel).strokeBorder(notice.kind == .failure ? Self.color(.failure).opacity(0.7) : Brand.line) }
        .shadow(color: .black.opacity(0.25), radius: 12, y: 4)
        .frame(maxWidth: 560)
        .accessibilityElement(children: .contain)
    }
    private static func symbol(_ kind: Notice.Kind) -> String {
        switch kind {
        case .plain: return "info.circle"
        case .done: return "checkmark.circle"
        case .warning: return "exclamationmark.triangle"
        case .failure: return "xmark.octagon"
        }
    }
    private static func color(_ kind: Notice.Kind) -> Color {
        switch kind {
        case .plain: return Brand.muted
        case .done: return Brand.good
        case .warning: return Brand.warn
        case .failure: return Brand.bad
        }
    }
}
#endif
