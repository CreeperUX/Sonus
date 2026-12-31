import AVFoundation
import Foundation
import ObjectiveC
import UniformTypeIdentifiers

/// 从 R2 取歌断了线时怎么等，数和 Windows 的 HttpAudioStream 一样。
struct MirrorPatience: Sendable {
    /// 一次请求从问服务器到 R2 回答，最多等几秒；已经断着的时候只等 `reconnect`。
    var answer = 8.0, reconnect = 4.0
    /// 断线以后在 R2 上一共试几秒，没有回答的也算在内；然后由家里的服务器接着发。
    var total = 6.0
    /// 收到一半没有动静了，过几秒算断线。
    var silence = 15.0
    /// 每次重试之前等几秒。连服务器也没有回答，是网络断了，不怪 R2：全部用上；不然只用前 `tries` 次。
    var waits = [0, 0.2, 0.5, 1.5, 3], tries = 3
    /// 又收到这么多字节以后，次数从头数。
    var enough: Int64 = 1 << 20
}

/// 只接管服务器明确标记为可寻址且具备强 ETag 的曲目。每个数据请求先验证响应，再向 AVPlayer 交付字节。
/// 从 R2 来的，断线后向服务器再要一个链接，从断的地方接着取；播放器只是多等一会儿，缓冲还在放。
enum ValidatedMediaAsset {
    private static var ownerKey: UInt8 = 0
    static func make(url: URL, etag: String?, patience: MirrorPatience = .init(), configuration: URLSessionConfiguration = MirrorMedia.configuration(),
                     received: @escaping @Sendable (HTTPURLResponse) -> Void, changed: @escaping @Sendable () -> Void) -> AVURLAsset {
        let options: [String: Any] = [AVURLAssetReferenceRestrictionsKey: AVAssetReferenceRestrictions.forbidAll.rawValue]
        guard let etag, etag.hasPrefix("\""), etag.hasSuffix("\""), ["http", "https"].contains(url.scheme) else {
            return AVURLAsset(url: url, options: options)
        }
        // 自定义 URL 不携带凭证；delegate 只请求调用者最初指定的媒体地址。
        let asset = AVURLAsset(url: URL(string: "sonus-media://asset/\(UUID().uuidString)")!, options: options)
        let owner = RangeOwner(RangeLoader(url, etag, patience, configuration, received, changed))
        asset.resourceLoader.setDelegate(owner.loader, queue: owner.loader.queue)
        objc_setAssociatedObject(asset, &ownerKey, owner, .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
        return asset
    }
}

private final class RangeOwner {
    let loader: RangeLoader
    init(_ loader: RangeLoader) { self.loader = loader }
    // （在它自己的队列上：等着重试的请求不能再用已经关掉的 session。）
    deinit { let loader = loader; loader.queue.async { loader.close() } }
}

private final class RangeLoader: NSObject, AVAssetResourceLoaderDelegate, URLSessionDataDelegate, @unchecked Sendable {
    /// AVPlayer 要的一段，断线以后还是它。
    struct Wanted {
        let request: AVAssetResourceLoadingRequest, end: String
        /// 下一个要交的字节；最后一个，得到第一次回答才知道。
        var next: Int64
        var last: Int64?
        /// 断线以后：试过几次，服务器是不是也没有回答，又收到多少字节；什么时候断的（接上了就是 nil）。
        var tries = 0, serverLost = false, came: Int64 = 0
        var lostAt: DispatchTime?
    }
    enum Loss { case server, bucket, refused }
    struct Pending {
        var wanted: Wanted
        let task: URLSessionDataTask
        /// 回答核对过了，正在收。
        var isOpen = false
        /// 服务器让去 R2 的那个回答；nil：还没有离开服务器。
        var sent: HTTPURLResponse?
        var due = DispatchTime.distantFuture
        var loss: Loss?
    }
    let queue = DispatchQueue(label: "Sonus.stream.range")
    let url: URL, etag: String, patience: MirrorPatience, isMirrored: Bool, changed: @Sendable () -> Void
    var tasks: [Int: Pending] = [:], waiting: [Int: Wanted] = [:], waits = 0, length: Int64?, invalid = false, closed = false
    var session: URLSession!
    let received: @Sendable (HTTPURLResponse) -> Void
    var reported = false
    init(_ url: URL, _ etag: String, _ patience: MirrorPatience, _ configuration: URLSessionConfiguration,
         _ received: @escaping @Sendable (HTTPURLResponse) -> Void, _ changed: @escaping @Sendable () -> Void) {
        self.url = url; self.etag = etag; self.patience = patience; isMirrored = MirrorMedia.optedIn(url); self.received = received; self.changed = changed
        super.init()
        let delegateQueue = OperationQueue(); delegateQueue.maxConcurrentOperationCount = 1; delegateQueue.underlyingQueue = queue
        session = URLSession(configuration: configuration, delegate: self, delegateQueue: delegateQueue)
    }
    func close() { closed = true; tasks = [:]; waiting = [:]; session.invalidateAndCancel() }

    func resourceLoader(_ loader: AVAssetResourceLoader, shouldWaitForLoadingOfRequestedResource request: AVAssetResourceLoadingRequest) -> Bool {
        let data = request.dataRequest, start = data.map { max($0.requestedOffset, $0.currentOffset) } ?? 0
        guard !invalid, !closed, start >= 0 else { request.finishLoading(with: URLError(.cannotDecodeContentData)); return true }
        let end: String
        if let data, data.requestsAllDataToEndOfResource { end = "" }
        else if let data {
            let (limit, overflow) = data.requestedOffset.addingReportingOverflow(Int64(data.requestedLength))
            guard !overflow, limit > start else { request.finishLoading(); return true }; end = String(limit - 1)
        } else { end = "0" }
        ask(Wanted(request: request, end: end, next: start)); return true
    }
    func resourceLoader(_ loader: AVAssetResourceLoader, didCancel request: AVAssetResourceLoadingRequest) {
        if let i = tasks.first(where: { $0.value.wanted.request === request })?.key { tasks.removeValue(forKey: i)?.task.cancel() }
        if let i = waiting.first(where: { $0.value.request === request })?.key { waiting[i] = nil }
    }

    private func ask(_ wanted: Wanted) {
        var r = URLRequest(url: url)
        // R2 的验证标识只对对象本身有效。若发给 NAS，high 请求会被当作 NAS 的续传而不再跳转。
        if !isMirrored { r.setValue(etag, forHTTPHeaderField: "If-Range") }
        r.setValue("bytes=\(wanted.next)-\(wanted.end)", forHTTPHeaderField: "Range"); r.setValue("identity", forHTTPHeaderField: "Accept-Encoding")
        let task = session.dataTask(with: r)
        var p = Pending(wanted: wanted, task: task)
        if isMirrored {
            // 已经断着的时候，不回答的 R2 只能用剩下的耐心，不是每次都等满。
            let left = wanted.lostAt.map { wanted.serverLost ? patience.reconnect : min(max(patience.total - Self.seconds(since: $0), 0.1), patience.reconnect) }
            p.due = .now() + (left ?? patience.answer)
        }
        tasks[task.taskIdentifier] = p; task.resume()
        if isMirrored { watch(task.taskIdentifier) }
    }
    /// 到时候还没有动静，就算断线。
    private func watch(_ id: Int) {
        guard let due = tasks[id]?.due else { return }
        queue.asyncAfter(deadline: due) { [weak self] in
            guard let self, let p = self.tasks[id], p.loss == nil else { return }
            guard p.due <= .now() else { self.watch(id); return }
            self.tasks[id]?.loss = p.sent == nil ? .server : .bucket; p.task.cancel()
        }
    }
    /// 断线了：过一会儿从断的地方再要一次。false：不再试 R2。
    private func again(_ lost: Wanted, _ loss: Loss) -> Bool {
        var wanted = lost; wanted.serverLost = loss == .server; wanted.came = 0
        let lostAt = lost.lostAt ?? .now(); wanted.lostAt = lostAt
        guard wanted.serverLost ? lost.tries < patience.waits.count : lost.tries < patience.tries && Self.seconds(since: lostAt) < patience.total else { return false }
        wanted.tries += 1; waits += 1
        let turn = waits; waiting[turn] = wanted
        queue.asyncAfter(deadline: .now() + patience.waits[lost.tries]) { [weak self] in
            guard let self, let wanted = self.waiting.removeValue(forKey: turn), !wanted.request.isCancelled, !wanted.request.isFinished else { return }
            if self.invalid { wanted.request.finishLoading(with: URLError(.badServerResponse)) } else { self.ask(wanted) }
        }
        return true
    }
    private static func seconds(since time: DispatchTime) -> Double { Double(DispatchTime.now().uptimeNanoseconds - time.uptimeNanoseconds) / 1e9 }

    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        var redirected = task.originalRequest.flatMap { MirrorMedia.redirect($0, response: response, to: request) }
        if let target = redirected?.url, MirrorMedia.isSignedObject(target) {
            redirected?.setValue(etag, forHTTPHeaderField: "If-Match"); tasks[task.taskIdentifier]?.sent = response
        }
        completionHandler(redirected)
    }
    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse, completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
        let id = dataTask.taskIdentifier
        guard var p = tasks[id], p.loss == nil, !invalid, let http = response as? HTTPURLResponse else { completionHandler(.cancel); return }
        func refuse(_ loss: Loss = .refused) { tasks[id]?.loss = loss; completionHandler(.cancel) }
        let tag = http.value(forHTTPHeaderField: "ETag"), status = http.statusCode
        if status == 200 || status == 412 || (status == 206 && tag != etag) {
            // 同一地址已不再表示同一组字节（或者服务器改由自己发送）。不要让整首 200 或新版本 206 流入旧解码器。
            invalid = true; changed(); completionHandler(.cancel); return
        }
        if status != 206, isMirrored {
            // 链接过期、R2 出错：换一个链接。服务器自己忙或正在重启：等它。
            if p.sent != nil { refuse(.bucket); return }
            if [408, 429].contains(status) || status >= 500 { refuse(.server); return }
        }
        let range = http.value(forHTTPHeaderField: "Content-Range") ?? ""
        let parts = range.dropFirst(6).split(whereSeparator: { $0 == "-" || $0 == "/" })
        guard status == 206, range.lowercased().hasPrefix("bytes "), parts.count == 3,
              let start = Int64(parts[0]), start == p.wanted.next, let end = Int64(parts[1]), let total = Int64(parts[2]), end >= start, total > end,
              p.wanted.last.map({ $0 == end }) ?? true, !isMirrored || length.map({ $0 == total }) ?? true else { refuse(); return }
        if let data = p.wanted.request.dataRequest, !data.requestsAllDataToEndOfResource {
            let (limit, overflow) = data.requestedOffset.addingReportingOverflow(Int64(data.requestedLength))
            guard !overflow, end == min(total, limit) - 1 else { refuse(); return }
        }
        if !reported { reported = true; received(MirrorMedia.described(http, by: p.sent)) }
        if p.wanted.last == nil, let info = p.wanted.request.contentInformationRequest {
            let mime = response.mimeType ?? "application/octet-stream"
            info.contentLength = total; info.isByteRangeAccessSupported = true
            let type = UTType(mimeType: mime)?.identifier ?? UTType.data.identifier
            if let allowed = info.allowedContentTypes, !allowed.contains(type) { refuse(); return }
            info.contentType = type
        }
        length = total; p.wanted.last = end; p.wanted.lostAt = nil; p.isOpen = true
        if isMirrored { p.due = .now() + patience.silence }
        tasks[id] = p; completionHandler(.allow)
    }
    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        let id = dataTask.taskIdentifier
        guard var p = tasks[id], p.isOpen, p.loss == nil, !invalid, let last = p.wanted.last else { return }
        let count = Int64(data.count)
        guard count <= last - p.wanted.next + 1 else { tasks[id] = nil; p.task.cancel(); p.wanted.request.finishLoading(with: URLError(.badServerResponse)); return }
        p.wanted.next += count
        if isMirrored {
            p.due = .now() + patience.silence; p.wanted.came += count
            if p.wanted.came >= patience.enough { p.wanted.tries = 0 }
        }
        tasks[id] = p; p.wanted.request.dataRequest?.respond(with: data)
    }
    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        guard let p = tasks.removeValue(forKey: task.taskIdentifier), !p.wanted.request.isCancelled, !p.wanted.request.isFinished else { return }
        // （最后一个字节已经交出去了：之后连接怎样都不要紧。）
        if p.isOpen, !invalid, p.wanted.last.map({ p.wanted.next > $0 }) == true { p.wanted.request.finishLoading(); return }
        let loss = p.loss ?? (p.sent == nil ? .server : .bucket)
        if isMirrored, !invalid, loss != .refused, again(p.wanted, loss) { return }
        p.wanted.request.finishLoading(with: p.loss == nil ? error ?? URLError(.badServerResponse) : URLError(loss == .refused ? .badServerResponse : .timedOut))
    }
}
