import Foundation

/// 异步音质协商、服务器时间偏移与 AVQueuePlayer 的衔接。key 是播放条目的标识，不能只比较歌曲 ID。
@MainActor final class PlaybackStreams {
    private let output: AudioOutput
    private(set) var key: String?, song: Song?, plan: StreamPlan?
    private var api: SubsonicAPI?
    private var operation: Task<Void, Never>?, staging: Task<Void, Never>?
    private var loadID = UUID(), stageID = UUID()
    private var prepared: (song: Song, plan: StreamPlan)?, candidate: Song?, nextBadge = ""
    private var activeAsset = UUID(), nextAsset = UUID()
    private var issuing: (id: UUID, plan: StreamPlan, offset: Int)?
    private var desiredPosition = 0.0, desiredPlaying = false
    private var retryCount = 0, usedCompatibility = false
    private var prefs = QualityPreferences(), metered = false, downshift = 0
    var onBadge: (String) -> Void = { _ in }
    var position: Double { output.key == key && key != nil ? output.position : desiredPosition }
    /// Whether it is to sound, as soon as it can.
    var wantsPlayback: Bool { key != nil && desiredPlaying }
    /// The song that follows without a gap, or sounds already when this one is over.
    var following: Song? { output.hasNext ? prepared?.song : nil }

    init(output: AudioOutput) {
        self.output = output
        output.assetFactory = { [weak self] url, tag in
            let item = self?.issuing
            let headers: @Sendable (HTTPURLResponse) -> Void = { [weak self] response in
                guard let item else { return }
                Task { @MainActor in self?.didReceive(response, id: item.id, source: item.plan, offset: item.offset, url: url) }
            }
            if let info = item?.plan.responseInfo, !info.acceptsRanges {
                return LinearMediaAsset.make(url, received: headers)
            }
            return ValidatedMediaAsset.make(url: url, etag: tag, received: headers) { [weak self] in
                Task { @MainActor in if let id = item?.id { self?.representationChanged(id: id) } }
            }
        }
    }
    func configure(_ preferences: QualityPreferences, metered: Bool, downshift: Int) {
        guard prefs != preferences || self.metered != metered || self.downshift != downshift else { return }
        prefs = preferences; self.metered = metered; self.downshift = downshift
        if let song, let plan { output.setGain(preferences.gain(for: song, metadata: plan.metadata)) }
        // 下一首已经开始渲染、等待 Connect 交回条目标识时，不得因恢复一档而移除正在出声的 item。
        guard output.key != nil || prepared == nil else { return }
        let next = candidate; invalidateNext(); preload(next)
    }
    func start(_ song: Song, key: String, api: SubsonicAPI, at position: Double, play: Bool, allowAdopt: Bool) {
        operation?.cancel(); operation = nil; loadID = UUID()
        self.song = song; self.key = key; self.api = api; desiredPosition = position; desiredPlaying = play
        retryCount = 0; usedCompatibility = false
        if allowAdopt, let ready = prepared, ready.song.id == song.id,
           output.adoptPreloaded(id: song.id, key: key, play: play) {
            activeAsset = nextAsset; self.plan = ready.plan; output.setGain(prefs.gain(for: song, metadata: ready.plan.metadata)); onBadge(nextBadge)
            if abs(output.position - position) > 1.5 { seek(position) }
            invalidateNext(); return
        }
        invalidateNext(); output.clear(); plan = nil; onBadge(""); open()
    }
    func stop() {
        operation?.cancel(); operation = nil; loadID = UUID(); invalidateNext(); output.clear()
        activeAsset = UUID(); key = nil; song = nil; api = nil; plan = nil; desiredPosition = 0; desiredPlaying = false; onBadge("")
    }
    /// The entry is known, its song not yet: silence, at that place.
    func expect(_ key: String, api: SubsonicAPI, at position: Double, play: Bool) {
        stop(); self.key = key; self.api = api; desiredPosition = position; desiredPlaying = play
    }
    /// Silence, but the entry and the place in it stay: `reopen` goes on from there.
    func halt() {
        let at = position
        operation?.cancel(); operation = nil; loadID = UUID(); invalidateNext(); output.clear()
        activeAsset = UUID(); desiredPosition = at; desiredPlaying = false; onBadge("")
    }
    /// The same song at the same place, asked for anew.
    func reopen(play: Bool) {
        let at = position, next = candidate
        invalidateNext(); candidate = next; output.clear(); plan = nil
        usedCompatibility = false; retryCount = 0; desiredPosition = at; desiredPlaying = play; open()
    }
    /// The session has an entry of its own for what plays already.
    func rename(_ key: String) { self.key = key; output.rename(key) }

    func setPlaying(_ play: Bool) {
        desiredPlaying = play
        // (Also when this song is over and the next one sounds already.)
        if output.key != nil || output.hasNext || !play { output.setPlaying(play) }
    }
    func seek(_ position: Double) {
        desiredPosition = max(0, position)
        guard let plan, output.key != nil else { return }
        if let info = plan.responseInfo, !info.acceptsRanges {
            let next = candidate; invalidateNext(); candidate = next; output.clear(); open(base: plan)
        } else { output.seek(position) }
    }
    private func open(base: StreamPlan? = nil) {
        guard let song, let key, let api else { return }
        operation?.cancel(); let request = UUID(); loadID = request
        let preferences = prefs, metered = metered, downshift = downshift
        operation = Task { [weak self] in
            let source: StreamPlan
            if let base { source = base } else { source = await api.prepareStream(for: song, preferences: preferences, metered: metered, downshift: downshift) }
            guard !Task.isCancelled, let self, self.loadID == request else { return }
            var resolved = await Self.probe(source, requireHeaders: source.requestedTier != nil || self.usedCompatibility)
            guard !Task.isCancelled, self.loadID == request else { return }
            var mediaURL = resolved.url, requestedOffset = 0
            // 首选基础 URL 的 Range；只有明确无法按字节 seek 才改为另一条转码流。
            while resolved.responseInfo != nil, !resolved.acceptsRanges, self.desiredPosition >= 1 {
                let offset = Int(clamping: Int64(min(self.desiredPosition, 2_147_483_647)))
                let url = resolved.url(forTimeOffset: offset)
                guard url != resolved.url else { break }
                guard let response = await Self.headers(for: url) else { break }
                let atOffset = source.resolving(response, requestedOffset: offset)
                guard !Task.isCancelled, self.loadID == request else { return }
                if abs(Double(offset) - self.desiredPosition) >= 1 { continue }
                if atOffset.responseInfo != nil { resolved = atOffset; mediaURL = url; requestedOffset = offset }; break
            }
            self.plan = resolved; self.operation = nil
            self.install(resolved, url: mediaURL, requestedOffset: requestedOffset, key: key, song: song)
            // HEAD 可用于选择解码路径，但在与实际 GET 匹配前不对用户声称该档已播出。
            self.onBadge("")
            if let next = self.candidate { self.candidate = nil; self.preload(next) }
        }
    }
    private func install(_ plan: StreamPlan, url: URL, requestedOffset: Int, key: String, song: Song) {
        activeAsset = UUID(); issuing = (activeAsset, plan, requestedOffset); defer { issuing = nil }
        output.load(url, key: key, position: desiredPosition, play: desiredPlaying,
                    gain: prefs.gain(for: song, metadata: plan.metadata), timeOffset: Double(plan.appliedOffset),
                    strongETag: plan.acceptsRanges ? plan.responseInfo?.strongETag : nil)
    }
    private func didReceive(_ response: HTTPURLResponse, id: UUID, source: StreamPlan, offset: Int, url: URL) {
        let actual = source.resolving(response, requestedOffset: offset)
        if id == activeAsset, let key, let song {
            let oldOffset = plan?.appliedOffset; plan = actual; onBadge(actual.badge.text)
            if actual.appliedOffset != oldOffset {
                // HEAD 和 GET 之间转码变成可 Range 的原文件时，不能把偏移加两次。
                let next = candidate; invalidateNext(); install(actual, url: url, requestedOffset: offset, key: key, song: song); preload(next)
            }
        } else if id == nextAsset, let next = prepared?.song { prepared = (next, actual); nextBadge = actual.badge.text }
    }
    private static func headers(for url: URL) async -> HTTPURLResponse? {
        guard !Task.isCancelled else { return nil }
        var r = URLRequest(url: url); r.httpMethod = "HEAD"; r.timeoutInterval = 5
        let result = try? await MirrorMedia.session.data(for: r)
        guard let http = result?.1 as? HTTPURLResponse, (200...299).contains(http.statusCode) else { return nil }; return http
    }
    private static func probe(_ plan: StreamPlan, requireHeaders: Bool) async -> StreamPlan {
        guard MirrorMedia.optedIn(plan.url) else {
            guard requireHeaders, let response = await headers(for: plan.url) else { return plan }
            return plan.resolving(response)
        }
        // HEAD 和 GET 都从 NAS 分别发起，不能拿 HEAD 签名去 GET。镜像必须支持带校验的范围读取。
        if let response = await headers(for: plan.url), let info = StreamResponseInfo(response) {
            if response.url.map(MirrorMedia.isSignedObject) == true {
                if info.acceptsRanges, info.strongETag != nil { return plan.resolving(response) }
            } else {
                // 内网、旧服务器、尚未上传和实时转码走原站；不让不受控的系统加载器处理跨站跳转。
                let local = plan.withoutMirror()
                return requireHeaders ? local.resolving(response) : local
            }
        }
        let local = plan.withoutMirror()
        guard requireHeaders, let response = await headers(for: local.url) else { return local }
        return local.resolving(response)
    }
    private func invalidateNext() {
        stageID = UUID(); nextAsset = UUID(); staging?.cancel(); staging = nil; prepared = nil; nextBadge = ""; candidate = nil; output.preload(nil, id: nil)
    }
    func preload(_ next: Song?) {
        guard candidate?.id != next?.id else { return }
        invalidateNext(); candidate = next
        guard let next, let api, key != nil, output.key != nil else { return }
        let id = stageID, preferences = prefs, metered = metered, downshift = downshift
        staging = Task { [weak self] in
            let base = await api.prepareStream(for: next, preferences: preferences, metered: metered, downshift: downshift)
            let resolved = await Self.probe(base, requireHeaders: base.requestedTier != nil)
            guard !Task.isCancelled, let self, self.stageID == id, self.output.key != nil else { return }
            self.prepared = (next, resolved); self.nextAsset = UUID(); self.issuing = (self.nextAsset, resolved, 0); defer { self.issuing = nil }
            self.output.preload(resolved.url, id: next.id, gain: self.prefs.gain(for: next, metadata: resolved.metadata), strongETag: resolved.acceptsRanges ? resolved.responseInfo?.strongETag : nil)
        }
    }
    private func representationChanged(id: UUID) {
        if id == activeAsset, let plan, retryCount < 2 {
            retryCount += 1; let p = position; let next = candidate
            invalidateNext(); candidate = next; output.clear(); self.plan = nil; desiredPosition = p; open(base: plan.withoutMirror())
        } else if id == nextAsset, prepared != nil {
            // 不让下一首的过期缓存影响当前曲。从真正切到下一首时重新协商。
            invalidateNext()
        }
    }
    /// First at the same quality from the server itself (rule S7): that the mirror did not answer, or its signature ran out,
    /// is not that the song cannot be decoded.
    func retryAtOrigin(at p: Double) -> Bool {
        guard let plan, key != nil, MirrorMedia.optedIn(plan.url) else { return false }
        retry(plan.withoutMirror(), at: p); return true
    }
    /// Then, once, as MP3.
    func retryAsMP3(at p: Double) -> Bool {
        guard let plan, key != nil, !usedCompatibility, let mp3 = plan.mp3Fallback() else { return false }
        usedCompatibility = true; retry(mp3, at: p); return true
    }
    private func retry(_ plan: StreamPlan, at p: Double) {
        desiredPosition = p; let next = candidate
        invalidateNext(); candidate = next; output.clear(); open(base: plan)
    }
}
