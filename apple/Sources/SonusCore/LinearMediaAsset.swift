import AVFoundation
import Foundation
import ObjectiveC
import UniformTypeIdentifiers

/// AVPlayer 会对普通 URL 发 Range，部分实时转码服务只能返回一次 200。一次顺序 GET
/// 写入匿名临时文件，把系统重复读取的区间从本机交付；跳转则由上层重新发 timeOffset。
enum LinearMediaAsset {
    private static var ownerKey: UInt8 = 0
    static func make(_ url: URL, received: @escaping @Sendable (HTTPURLResponse) -> Void) -> AVURLAsset {
        let asset = AVURLAsset(url: URL(string: "sonus-linear://audio/\(UUID().uuidString)")!, options: [AVURLAssetReferenceRestrictionsKey: AVAssetReferenceRestrictions.forbidAll.rawValue])
        let owner = LinearOwner(url, received); asset.resourceLoader.setDelegate(owner.loader, queue: owner.loader.queue)
        objc_setAssociatedObject(asset, &ownerKey, owner, .OBJC_ASSOCIATION_RETAIN_NONATOMIC); return asset
    }
}
private final class LinearOwner {
    let loader: LinearLoader
    init(_ url: URL, _ received: @escaping @Sendable (HTTPURLResponse) -> Void) { loader = LinearLoader(url, received) }
    deinit { loader.session.invalidateAndCancel() }
}
private final class LinearLoader: NSObject, AVAssetResourceLoaderDelegate, URLSessionDataDelegate, @unchecked Sendable {
    let queue = DispatchQueue(label: "Sonus.stream.linear"), url: URL
    let received: @Sendable (HTTPURLResponse) -> Void
    let file = tmpfile(), limit: Int64 = 512 * 1024 * 1024
    var session: URLSession!, task: URLSessionDataTask?, requests: [ObjectIdentifier: AVAssetResourceLoadingRequest] = [:]
    var length: Int64 = -1, available: Int64 = 0, type: String?, done = false, failure: Error?
    init(_ url: URL, _ received: @escaping @Sendable (HTTPURLResponse) -> Void) {
        self.url = url; self.received = received; super.init()
        let ops = OperationQueue(); ops.maxConcurrentOperationCount = 1; ops.underlyingQueue = queue
        let c = URLSessionConfiguration.ephemeral; c.urlCache = nil; c.urlCredentialStorage = nil; c.httpShouldSetCookies = false
        session = URLSession(configuration:c,delegate:self,delegateQueue:ops)
    }
    deinit { if let file { fclose(file) } }
    func resourceLoader(_ loader: AVAssetResourceLoader, shouldWaitForLoadingOfRequestedResource request: AVAssetResourceLoadingRequest) -> Bool {
        requests[ObjectIdentifier(request)] = request
        if file == nil { failure = URLError(.cannotCreateFile) }
        if task == nil && failure == nil { task = session.dataTask(with: url); task?.resume() }; pump(); return true
    }
    func resourceLoader(_ loader: AVAssetResourceLoader, didCancel r: AVAssetResourceLoadingRequest) { requests.removeValue(forKey:ObjectIdentifier(r)) }
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(request.url.map { AuthenticatedRedirects.allowed(from:url,to:$0) } == true ? request : nil)
    }
    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse, completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
        guard let h = response as? HTTPURLResponse, h.statusCode == 200, h.expectedContentLength <= limit,
              let info = StreamResponseInfo(h) else { failure = URLError(.badServerResponse); completionHandler(.cancel); pump(); return }
        length = h.expectedContentLength
        type = UTType(mimeType:h.mimeType ?? "")?.identifier ?? info.format.flatMap { UTType(filenameExtension:$0)?.identifier } ?? UTType.data.identifier
        received(h); completionHandler(.allow); pump()
    }
    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        guard failure == nil, !done, let file else { return }
        guard available + Int64(data.count) <= limit,
              data.withUnsafeBytes({ pwrite(fileno(file),$0.baseAddress,data.count,available) }) == data.count else {
            failure = URLError(.cannotWriteToFile); task?.cancel(); pump(); return
        }
        available += Int64(data.count); pump()
    }
    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        done = true; if failure == nil { failure = error }; if length < 0 { length = available }
        if length != available && failure == nil { failure = URLError(.networkConnectionLost) }; pump()
    }
    private func pump() {
        for (id,r) in requests {
            func finish(_ error: Error? = nil) {
                requests[id] = nil
                guard !r.isCancelled, !r.isFinished else { return }
                if let error { r.finishLoading(with:error) } else { r.finishLoading() }
            }
            if let failure { finish(failure); continue }
            guard let type, let file else { continue }
            if let info = r.contentInformationRequest {
                // 未声明长度的转码不伪造文件大小；系统要精确大小时需等本次转码完成。
                guard length >= 0 else { continue }
                if let allowed = info.allowedContentTypes, !allowed.contains(type) { finish(URLError(.cannotDecodeContentData)); continue }
                info.contentType = type; info.contentLength = length; info.isByteRangeAccessSupported = true; info.isEntireLengthAvailableOnDemand = done
            }
            guard let data = r.dataRequest else { finish(); continue }
            var pos = max(data.requestedOffset,data.currentOffset)
            let (end,overflow) = data.requestedOffset.addingReportingOverflow(Int64(data.requestedLength))
            guard pos >= 0, !overflow else { finish(URLError(.badServerResponse)); continue }
            let target = data.requestsAllDataToEndOfResource ? (length >= 0 ? length : Int64.max) : (length >= 0 ? min(end,length) : end)
            while pos < min(available,target) {
                let size = Int(min(128 * 1024,min(available,target)-pos)); var bytes = Data(count:size)
                let got = bytes.withUnsafeMutableBytes { pread(fileno(file),$0.baseAddress,size,pos) }
                guard got == size else { finish(URLError(.cannotOpenFile)); break }
                data.respond(with:bytes); pos += Int64(size)
            }
            if requests[id] != nil && (pos >= target || done) { finish() }
        }
    }
}
