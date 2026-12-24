import Combine
import Foundation

public extension Error {
    /// No failure: what it was for is gone, a window that was closed, say. (URLSession has a word of its own for it.)
    var isCancellation: Bool { self is CancellationError || (self as? URLError)?.code == .cancelled }
}

/// A line shown for a moment at the bottom of the window (rule W5).
public struct Notice: Identifiable {
    public enum Kind: Equatable, Sendable { case plain, done, warning, failure }
    public let id: Int
    public let kind: Kind
    public let text: String
    /// The words on its button: 撤销, 重试, 接着播放…
    public let action: String?
    /// Seconds; nil: until it is dealt with.
    public let duration: Double?
}

/// The notices on show, three at the most. 5 s each, 12 s with a button; a failure that can be tried again stays.
@MainActor public final class Notices: ObservableObject {
    @Published public private(set) var shown: [Notice] = []
    private var handlers: [Int: () -> Void] = [:]
    private var sequence = 0
    private let sleep: (Double) async -> Void
    private static let most = 3

    init(sleep: @escaping (Double) async -> Void = { try? await Task.sleep(for: .seconds($0)) }) { self.sleep = sleep }

    /// The same words again take the place of the ones on show, but not of ones with a button of their own: each 撤销 puts
    /// something else back. (重试 does the same as before.) Answers a number to take it back with.
    @discardableResult public func say(_ text: String, _ kind: Notice.Kind = .plain, action: String? = nil,
                                       perform: (() -> Void)? = nil) -> Int {
        for same in shown where same.text == text && same.action == action && (action == nil || kind == .failure) { dismiss(same.id) }
        sequence += 1
        let id = sequence, stays = kind == .failure && action != nil
        let notice = Notice(id: id, kind: kind, text: text, action: action, duration: stays ? nil : action == nil ? 5 : 12)
        shown.append(notice); handlers[id] = perform
        while shown.count > Self.most, let first = (shown.first(where: { $0.duration != nil }) ?? shown.first) { dismiss(first.id) }
        if let seconds = notice.duration {
            Task { [weak self, sleep] in await sleep(seconds); self?.dismiss(id) }
        }
        return id
    }

    /// A failure, in its own words. Not one the user asked for by going elsewhere, nor that the session moved on.
    public func say(_ error: Error, action: String? = nil, perform: (() -> Void)? = nil) {
        if error.isCancellation || (error as? ConnectFailure)?.isQuiet == true { return }
        say(Self.words(error), .failure, action: action, perform: perform)
    }

    /// What went wrong, without the address and the technical words of the system's network errors.
    public static func words(_ error: Error) -> String {
        guard let error = error as? URLError else { return error.localizedDescription }
        switch error.code {
        case .notConnectedToInternet, .networkConnectionLost, .dataNotAllowed: return "没有网络连接。"
        case .timedOut: return "服务器没有回应。"
        default: return "连不上服务器。"
        }
    }

    public func act(_ id: Int) {
        let handler = handlers[id]
        dismiss(id)
        handler?()
    }
    public func dismiss(_ id: Int) { shown.removeAll { $0.id == id }; handlers[id] = nil }
    public func clear() { shown = []; handlers = [:] }
}
