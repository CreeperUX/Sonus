import AVFoundation
import Foundation
import ObjectiveC
import UniformTypeIdentifiers

/// 只接管服务器明确标记为可寻址且具备强 ETag 的曲目。每个数据请求先验证响应，再向 AVPlayer 交付字节。
enum ValidatedMediaAsset {
    private static var ownerKey: UInt8 = 0
    static func make(url: URL, etag: String?, received: @escaping @Sendable (HTTPURLResponse) -> Void, changed: @escaping @Sendable () -> Void) -> AVURLAsset {
        let options: [String: Any] = [AVURLAssetReferenceRestrictionsKey: AVAssetReferenceRestrictions.forbidAll.rawValue]
        guard let etag, etag.hasPrefix("\""), etag.hasSuffix("\""), ["http", "https"].contains(url.scheme) else {
            return AVURLAsset(url: url, options: options)
        }
        // 自定义 URL 不携带凭证；delegate 只请求调用者最初指定的媒体地址。
        let asset = AVURLAsset(url: URL(string: "sonus-media://asset/\(UUID().uuidString)")!, options: options)
        let owner = RangeOwner(url, etag, received, changed)
        asset.resourceLoader.setDelegate(owner.loader, queue: owner.loader.queue)
        objc_setAssociatedObject(asset, &ownerKey, owner, .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
        return asset
    }
}

private final class RangeOwner {
    let loader: RangeLoader
    init(_ url: URL, _ etag: String, _ received: @escaping @Sendable (HTTPURLResponse) -> Void, _ changed: @escaping @Sendable () -> Void) { loader = RangeLoader(url, etag, received, changed) }
    deinit { loader.session.invalidateAndCancel() }
}

private final class RangeLoader: NSObject, AVAssetResourceLoaderDelegate, URLSessionDataDelegate, @unchecked Sendable {
    struct Pending {
        let request: AVAssetResourceLoadingRequest, task: URLSessionDataTask, start: Int64
        var remaining: Int64 = 0
    }
    let queue = DispatchQueue(label: "Sonus.stream.range")
    let url: URL, etag: String, changed: @Sendable () -> Void
    var tasks: [Int: Pending] = [:], invalid = false
    var session: URLSession!
    let received: @Sendable (HTTPURLResponse) -> Void
    var reported = false
    init(_ url: URL, _ etag: String, _ received: @escaping @Sendable (HTTPURLResponse) -> Void, _ changed: @escaping @Sendable () -> Void) {
        self.url = url; self.etag = etag; self.received = received; self.changed = changed
        super.init()
        let delegateQueue = OperationQueue(); delegateQueue.maxConcurrentOperationCount = 1; delegateQueue.underlyingQueue = queue
        let config = URLSessionConfiguration.ephemeral
        config.urlCache = nil; config.urlCredentialStorage = nil; config.httpShouldSetCookies = false
        session = URLSession(configuration: config, delegate: self, delegateQueue: delegateQueue)
    }
    func resourceLoader(_ loader: AVAssetResourceLoader, shouldWaitForLoadingOfRequestedResource request: AVAssetResourceLoadingRequest) -> Bool {
        let data = request.dataRequest, start = data.map { max($0.requestedOffset, $0.currentOffset) } ?? 0
        guard !invalid, start >= 0 else { request.finishLoading(with: URLError(.cannotDecodeContentData)); return true }
        var r = URLRequest(url: url)
        // R2 的验证标识只对对象本身有效。若发给 NAS，high 请求会被当作 NAS 的续传而不再跳转。
        if !MirrorMedia.optedIn(url) { r.setValue(etag, forHTTPHeaderField: "If-Range") }
        let end: String
        if let data, data.requestsAllDataToEndOfResource { end = "" }
        else if let data {
            let (limit, overflow) = data.requestedOffset.addingReportingOverflow(Int64(data.requestedLength))
            guard !overflow, limit > start else { request.finishLoading(); return true }; end = String(limit - 1)
        } else { end = "0" }
        r.setValue("bytes=\(start)-\(end)", forHTTPHeaderField: "Range"); r.setValue("identity", forHTTPHeaderField: "Accept-Encoding")
        let task = session.dataTask(with: r)
        tasks[task.taskIdentifier] = Pending(request: request, task: task, start: start); task.resume(); return true
    }
    func resourceLoader(_ loader: AVAssetResourceLoader, didCancel request: AVAssetResourceLoadingRequest) {
        if let i = tasks.first(where: { $0.value.request === request })?.key { tasks.removeValue(forKey: i)?.task.cancel() }
    }
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        var redirected = task.originalRequest.flatMap { MirrorMedia.redirect($0, response: response, to: request) }
        if let target = redirected?.url, MirrorMedia.isSignedObject(target) {
            redirected?.setValue(etag, forHTTPHeaderField: "If-Match")
        }
        completionHandler(redirected)
    }
    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse, completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
        let id = dataTask.taskIdentifier
        guard var p = tasks[id], !invalid, let http = response as? HTTPURLResponse else { completionHandler(.cancel); return }
        let tag = http.value(forHTTPHeaderField: "ETag")
        if http.statusCode == 200 || (http.statusCode == 206 && tag != etag) {
            // 同一地址已不再表示同一组字节。不要让整首 200 或新版本 206 流入旧解码器。
            invalid = true; changed(); completionHandler(.cancel); return
        }
        let range = http.value(forHTTPHeaderField: "Content-Range") ?? ""
        let parts = range.dropFirst(6).split(whereSeparator: { $0 == "-" || $0 == "/" })
        guard http.statusCode == 206, range.lowercased().hasPrefix("bytes "), parts.count == 3,
              let start = Int64(parts[0]), start == p.start, let end = Int64(parts[1]), let total = Int64(parts[2]), end >= start, total > end else { completionHandler(.cancel); return }
        if let data = p.request.dataRequest, !data.requestsAllDataToEndOfResource {
            let (limit, overflow) = data.requestedOffset.addingReportingOverflow(Int64(data.requestedLength))
            guard !overflow, end == min(total, limit) - 1 else { completionHandler(.cancel); return }
        }
        if !reported { reported = true; received(http) }
        p.remaining = end - start + 1; tasks[id] = p
        if let info = p.request.contentInformationRequest {
            let mime = response.mimeType ?? "application/octet-stream"
            info.contentLength = total; info.isByteRangeAccessSupported = true
            let type = UTType(mimeType: mime)?.identifier ?? UTType.data.identifier
            if let allowed = info.allowedContentTypes, !allowed.contains(type) { completionHandler(.cancel); return }
            info.contentType = type
        }
        completionHandler(.allow)
    }
    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        let id = dataTask.taskIdentifier
        guard var p = tasks[id], !invalid else { return }
        guard data.count <= p.remaining else { tasks[id] = nil; p.task.cancel(); p.request.finishLoading(with: URLError(.badServerResponse)); return }
        p.remaining -= Int64(data.count); tasks[id] = p; p.request.dataRequest?.respond(with: data)
    }
    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        guard let p = tasks.removeValue(forKey: task.taskIdentifier), !p.request.isCancelled, !p.request.isFinished else { return }
        if let error { p.request.finishLoading(with: error) }
        else if p.remaining != 0 || invalid { p.request.finishLoading(with: URLError(.badServerResponse)) }
        else { p.request.finishLoading() }
    }
}
