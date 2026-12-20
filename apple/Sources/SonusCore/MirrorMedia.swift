import Foundation
import ImageIO

/// 仅媒体请求允许跳往 R2。登录、REST、WebSocket 仍然使用原有的同源策略。
enum MirrorMedia {
    static func optedIn(_ url: URL) -> Bool {
        let media = ["/rest/getCoverArt.view", "/rest/stream.view"]
        guard media.contains(where: { url.path.hasSuffix($0) }) else { return false }
        let values = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems?.filter { $0.name == "sonusMirror" }
        return values?.count == 1 && values?.first?.value == "1"
    }

    static func origin(_ url: URL) -> URL {
        guard optedIn(url), var c = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return url }
        // 只替换自己写入的参数，不能重新编码用户名中的 + 或反代路径。
        c.percentEncodedQuery = c.percentEncodedQuery?.split(separator: "&").map { $0 == "sonusMirror=1" ? "sonusMirror=0" : String($0) }.joined(separator: "&")
        return c.url ?? url
    }

    static func isSignedObject(_ target: URL) -> Bool {
        guard let c = URLComponents(url: target, resolvingAgainstBaseURL: false), c.scheme?.lowercased() == "https",
              c.user == nil, c.password == nil, c.fragment == nil, c.port == nil || c.port == 443,
              let host = c.host?.lowercased(), host.range(of: #"^[0-9a-f]{32}\.r2\.cloudflarestorage\.com$"#, options: .regularExpression) != nil,
              let items = c.queryItems, items.count == 6 else { return false }
        let allowed = Set(["X-Amz-Algorithm", "X-Amz-Credential", "X-Amz-Date", "X-Amz-Expires", "X-Amz-SignedHeaders", "X-Amz-Signature"])
        guard Set(items.map(\.name)) == allowed, items.allSatisfy({ $0.value?.isEmpty == false }) else { return false }
        let params = Dictionary(uniqueKeysWithValues: items.map { ($0.name, $0.value ?? "") })
        guard let expires = Int(params["X-Amz-Expires"] ?? ""), (1...604800).contains(expires),
              params["X-Amz-Date"]?.range(of: #"^[0-9]{8}T[0-9]{6}Z$"#, options:.regularExpression) != nil,
              params["X-Amz-Credential"]?.range(of: #"^[a-zA-Z0-9]+/[0-9]{8}/[a-zA-Z0-9-]+/s3/aws4_request$"#, options:.regularExpression) != nil else { return false }
        return params["X-Amz-Algorithm"] == "AWS4-HMAC-SHA256" && params["X-Amz-SignedHeaders"] == "host"
            && params["X-Amz-Signature"]?.range(of: #"^[0-9a-fA-F]{64}$"#, options: .regularExpression) != nil
    }

    static func redirect(_ original: URLRequest, response: HTTPURLResponse, to request: URLRequest) -> URLRequest? {
        guard let from = original.url, let at = response.url, let target = request.url,
              AuthenticatedRedirects.allowed(from: from, to: at), original.httpMethod == request.httpMethod else { return nil }
        if AuthenticatedRedirects.allowed(from: from, to: target) { return request }
        guard response.statusCode == 302, ["HEAD", "GET"].contains(original.httpMethod), optedIn(from), isSignedObject(target) else { return nil }
        // 不从 Foundation 自动构造的重定向请求复制 Cookie、Authorization、Referer 等字段。
        var clean = URLRequest(url: target); clean.httpMethod = original.httpMethod; clean.httpShouldHandleCookies = false
        for header in ["Range", "If-Range", "Accept-Encoding"] { clean.setValue(original.value(forHTTPHeaderField: header), forHTTPHeaderField: header) }
        return clean
    }

    static let session: URLSession = {
        let config = URLSessionConfiguration.ephemeral
        config.urlCache = nil; config.urlCredentialStorage = nil; config.httpShouldSetCookies = false
        return URLSession(configuration: config, delegate: MirrorMediaRedirects(), delegateQueue: nil)
    }()
}

private final class MirrorMediaRedirects: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(task.originalRequest.flatMap { MirrorMedia.redirect($0, response: response, to: request) })
    }
}

public extension SubsonicAPI {
    /// 仅重试原站，签名链接不会用作缓存键或被带回 NAS。
    static func artworkData(from url: URL) async throws -> Data {
        try await artworkData(from: url) { try await MirrorMedia.session.data(from: $0) }
    }
    internal static func artworkData(from url: URL, fetch: (URL) async throws -> (Data, URLResponse)) async throws -> Data {
        for address in MirrorMedia.optedIn(url) ? [url, MirrorMedia.origin(url)] : [url] {
            try Task.checkCancellation()
            do {
                let (data, response) = try await fetch(address)
                guard let http = response as? HTTPURLResponse, http.statusCode == 200,
                      let image = CGImageSourceCreateWithData(data as CFData, nil), CGImageSourceGetCount(image) > 0,
                      CGImageSourceGetStatus(image) == .statusComplete else { continue }
                return data
            } catch is CancellationError { throw CancellationError() }
            catch let error as URLError where error.code == .cancelled { throw CancellationError() }
            catch { continue }
        }
        throw URLError(.cannotDecodeContentData)
    }
}
