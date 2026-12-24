import Foundation

/// 设备代码只在内存中保存，浏览器只接收同源的批准地址和短码。
public struct BrowserAuthorization: Sendable {
    public let userCode: String
    public let verificationURL: URL
    private let deviceCode: String
    private let server: URL
    private let interval: Int
    private let deadline: ContinuousClock.Instant

    public enum Failure: LocalizedError {
        case unavailable, invalid, expired, denied, server(Int)
        public var errorDescription: String? {
            switch self {
            case .unavailable: return "服务器不支持在浏览器中登录，请使用密码或应用专用密码。"
            case .invalid: return "服务器返回了无效的登录代码或批准地址。"
            case .expired: return "登录代码已过期，请重新开始。"
            case .denied: return "这次登录未获允许。"
            case let .server(status): return "服务器未能处理登录请求（HTTP \(status)）。"
            }
        }
    }
    private static func post(_ action: String, server: URL, fields: [String: String]) async throws -> Data {
        var r = URLRequest(url: server.appendingPathComponent("auth/device/" + action))
        r.httpMethod = "POST"; r.setValue("application/json", forHTTPHeaderField: "Content-Type")
        r.httpBody = try JSONEncoder().encode(fields); r.timeoutInterval = 15
        let (data, response) = try await SubsonicAPI.authenticatedSession.data(for: r)
        guard let status = (response as? HTTPURLResponse)?.statusCode else { throw Failure.invalid }
        if [404, 405, 501].contains(status) { throw Failure.unavailable }
        guard (200..<300).contains(status) else { throw Failure.server(status) }
        return data
    }
    static func approvalURL(_ path: String, server: URL) throws -> URL {
        guard !path.isEmpty, let url = URL(string: path, relativeTo: server)?.absoluteURL,
              AuthenticatedRedirects.allowed(from: server, to: url) else { throw Failure.invalid }
        return url
    }
    public static func start(server address: String) async throws -> Self {
        struct Start: Decodable { let deviceCode, userCode, verificationPath: String; let expiresIn, interval: Int }
        let server = try Login.address(address)
        let data = try await post("start", server: server, fields: ["client": "Sonus", "device": "Sonus · macOS"])
        guard let reply = try? JSONDecoder().decode(Start.self, from: data), !reply.deviceCode.isEmpty, !reply.userCode.isEmpty, reply.expiresIn > 0 else { throw Failure.unavailable }
        return try Self(userCode: reply.userCode, verificationURL: approvalURL(reply.verificationPath, server: server), deviceCode: reply.deviceCode, server: server, interval: min(60, max(1, reply.interval)), deadline: .now.advanced(by: .seconds(min(1800, reply.expiresIn))))
    }
    public func wait() async throws -> Login {
        struct Poll: Decodable { let status: String; let apiKey, username: String? }
        while ContinuousClock.now < deadline {
            try await Task.sleep(for: .seconds(interval)); try Task.checkCancellation()
            let data: Data
            do { data = try await Self.post("poll", server: server, fields: ["deviceCode": deviceCode]) }
            catch let e as URLError where [.timedOut, .networkConnectionLost, .notConnectedToInternet].contains(e.code) { continue }
            let reply = try JSONDecoder().decode(Poll.self, from: data)
            switch reply.status {
            case "approved": return try Login(server: server.absoluteString, user: reply.username ?? "", apiKey: reply.apiKey ?? "")
            case "expired": throw Failure.expired
            case "denied": throw Failure.denied
            case "pending": continue
            default: throw Failure.invalid
            }
        }
        throw Failure.expired
    }
    public static func revoke(_ login: Login) async {
        if let key = login.apiKey { _ = try? await post("revoke", server: login.baseURL, fields: ["apiKey": key]) }
    }
}

extension MusicStore {
    @MainActor public func finishAuthorization(_ login: Login) async throws {
        guard !busy, !signedIn else { await BrowserAuthorization.revoke(login); return }
        do { try await load { SubsonicAPI(login: login) } }
        catch { await BrowserAuthorization.revoke(login); throw error }
        if signedIn {
            do { try CredentialStore.save(login) } catch { notices.say("已登录，但未能将登录信息存入钥匙串。", .warning) }
        } else { await BrowserAuthorization.revoke(login) }
    }
}
