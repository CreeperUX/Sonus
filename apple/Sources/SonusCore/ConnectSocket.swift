import Foundation

/// One WebSocket, as ConnectLink needs it: the system's, or one in a test without a network. What comes from it comes in its order,
/// and nothing comes any more once it was dropped or closed from here.
@MainActor protocol ConnectSocket: AnyObject {
    /// It is open: what is sent from now on is on its way.
    var onOpen: () -> Void { get set }
    var onText: (Data) -> Void { get set }
    /// It is gone, with the close code of the server; 0: it gave none.
    var onClose: (Int) -> Void { get set }
    func open()
    func send(_ text: String)
    /// Given up, without a goodbye: for the server a network loss.
    func drop()
    /// A goodbye (close code 1000), after `last` if there is something to say first.
    @discardableResult func close(saying last: String?) -> Task<Void, Never>?
}

private let goodbye = Data("goodbye".utf8)

/// The system's WebSockets of one link. A redirect is not followed: the address has the sign-in in it.
@MainActor final class SystemSockets {
    private final class Events: NSObject, URLSessionWebSocketDelegate, @unchecked Sendable {
        /// Set once, before the first connection.
        var opened: @Sendable (URLSessionTask) -> Void = { _ in }

        func urlSession(_ session: URLSession, webSocketTask: URLSessionWebSocketTask, didOpenWithProtocol protocol: String?) {
            opened(webSocketTask)
        }
        func urlSession(_ session: URLSession, task: URLSessionTask,
                        willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest,
                        completionHandler: @escaping (URLRequest?) -> Void) {
            completionHandler(nil)
        }
    }
    private let events = Events()
    private let session: URLSession
    private weak var latest: SystemSocket?

    init() {
        session = URLSession(configuration: .ephemeral, delegate: events, delegateQueue: nil)
        events.opened = { [weak self] task in Task { @MainActor in self?.latest?.opened(task) } }
    }
    deinit { session.finishTasksAndInvalidate() }

    func socket(_ url: URL) -> any ConnectSocket {
        let socket = SystemSocket(session.webSocketTask(with: url), of: self)
        latest = socket
        return socket
    }
}

@MainActor private final class SystemSocket: ConnectSocket {
    var onOpen: () -> Void = {}
    var onText: (Data) -> Void = { _ in }
    var onClose: (Int) -> Void = { _ in }
    private let task: URLSessionWebSocketTask
    private let sockets: SystemSockets
    private var isOver = false

    init(_ task: URLSessionWebSocketTask, of sockets: SystemSockets) {
        self.task = task; self.sockets = sockets
        task.maximumMessageSize = 1 << 20
    }
    deinit { if !isOver { task.cancel(with: .normalClosure, reason: goodbye) } }

    func open() { task.resume(); receive() }
    func opened(_ task: URLSessionTask) { if task === self.task, !isOver { onOpen() } }

    func send(_ text: String) {
        task.send(.string(text)) { [weak self] error in
            if error != nil { Task { @MainActor in self?.end() } }
        }
    }
    private func receive() {
        task.receive { [weak self] result in
            Task { @MainActor in
                guard let self, !self.isOver else { return }
                switch result {
                case .success(let frame):
                    if case .string(let text) = frame { self.onText(Data(text.utf8)) }
                    if !self.isOver { self.receive() }
                case .failure: self.end()
                }
            }
        }
    }
    private func end() {
        guard !isOver else { return }
        isOver = true
        onClose(task.closeCode.rawValue)
    }

    func drop() { isOver = true; task.cancel() }
    func close(saying last: String?) -> Task<Void, Never>? {
        isOver = true
        guard let last else { task.cancel(with: .normalClosure, reason: goodbye); return nil }
        // 先将主动退出交给服务器，再结束旧连接。重连时不能取消新 socket。
        return Task {
            let task = self.task
            let timeout = Task {
                try await Task.sleep(for: .seconds(1))
                task.cancel(with: .normalClosure, reason: goodbye)
            }
            defer { timeout.cancel() }
            try? await task.send(.string(last))
            task.cancel(with: .normalClosure, reason: goodbye)
        }
    }
}
