import Foundation

public struct QualityBadge: Equatable, Sendable {
    public let text: String
    public let isLossless, isHiRes: Bool
    static let empty = Self(text: "", isLossless: false, isHiRes: false)
}

/// The representation described by a successful stream HEAD or GET, not the requested tier or catalog prediction.
public struct StreamResponseInfo: Equatable, Sendable {
    public let quality, format: String?
    public let sampleRate, bitDepth, bitRate: Int?
    public let acceptsRanges: Bool
    public let strongETag: String?

    init?(_ response: URLResponse) {
        guard let http = response as? HTTPURLResponse, http.statusCode == 200 || http.statusCode == 206 else { return nil }
        func header(_ key: String) -> String? {
            let text = http.value(forHTTPHeaderField: key)?.trimmingCharacters(in: .whitespacesAndNewlines)
            return text?.isEmpty == false ? text : nil
        }
        func number(_ key: String) -> Int? {
            guard let n = header(key).flatMap(Int.init), n > 0 else { return nil }; return n
        }
        let mime = (http.mimeType ?? "").lowercased()
        guard !["application/json", "application/xml", "text/xml", "text/html"].contains(mime) else { return nil }
        quality = header("X-Sonus-Quality")
        let mimeFormats = ["audio/mpeg": "mp3", "audio/mp3": "mp3", "audio/flac": "flac", "audio/x-flac": "flac",
                           "audio/aac": "aac", "audio/mp4": "mp4", "audio/x-m4a": "m4a", "audio/alac": "alac",
                           "audio/ogg": "ogg", "application/ogg": "ogg", "audio/opus": "opus", "audio/wav": "wav",
                           "audio/x-wav": "wav", "audio/wave": "wav", "audio/aiff": "aiff", "audio/x-aiff": "aiff"]
        format = header("X-Sonus-Format")?.lowercased() ?? mimeFormats[mime]
        sampleRate = number("X-Sonus-Sample-Rate"); bitDepth = number("X-Sonus-Bit-Depth"); bitRate = number("X-Sonus-Bit-Rate")
        acceptsRanges = http.statusCode == 206 || header("Accept-Ranges")?.lowercased().split(separator: ",").contains {
            $0.trimmingCharacters(in: .whitespaces) == "bytes"
        } == true
        // If-Range takes one strong validator, never a weak/date validator or a list of tags.
        if let tag = header("ETag"), tag.count >= 2, tag.first == "\"", tag.last == "\"",
           tag.dropFirst().dropLast().utf8.allSatisfy({ $0 == 0x21 || (0x23...0x7e).contains($0) || $0 >= 0x80 }) {
            strongETag = tag
        } else { strongETag = nil }
    }
}

public struct StreamPlan: Sendable {
    public let url: URL
    public let gain: Double
    public let requestedTier: String?
    public let metadata: SongRenditions?
    public private(set) var badge: QualityBadge
    public private(set) var responseInfo: StreamResponseInfo?
    public private(set) var appliedOffset: Int = 0
    public var acceptsRanges: Bool { responseInfo?.acceptsRanges == true && appliedOffset == 0 }
    private let song: Song
    private let mp3URL: URL?

    init(url: URL, mp3URL: URL?, song: Song, requestedTier: String?, metadata: SongRenditions?, gain: Double) {
        self.url = url; self.mp3URL = mp3URL; self.song = song; self.requestedTier = requestedTier
        self.metadata = metadata; self.gain = gain
        // The catalog is only an availability snapshot. It does not confirm the codec sent to this player.
        badge = .empty
    }

    /// 放弃镜像时重新从原始认证 URL 协商，旧响应的长度、ETag 和时间轴不能继承。
    func withoutMirror() -> Self {
        Self(url: MirrorMedia.origin(url), mp3URL: mp3URL, song: song, requestedTier: requestedTier, metadata: metadata, gain: gain)
    }

    /// Retry after an actual decoding failure. Dropping sonusQuality prevents the ready Ogg rendition from winning again.
    public func mp3Fallback() -> Self? {
        guard let mp3URL else { return nil }
        return Self(url: mp3URL, mp3URL: nil, song: song, requestedTier: nil, metadata: metadata, gain: gain)
    }

    /// Keep the base URL (including its original percent-escaped auth and ID) for seekable files.
    /// A timeOffset URL is a new representation; never reuse an old Range or If-Range on it.
    public func url(forTimeOffset seconds: Int) -> URL {
        guard seconds > 0, !acceptsRanges, var parts = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return url }
        parts.percentEncodedQuery = (parts.percentEncodedQuery.map { $0 + "&" } ?? "") + "timeOffset=\(seconds)"
        return parts.url ?? url
    }

    /// Byte continuation is safe only with a strong validator. A 200 instead of 206 means restart, never append.
    public func rangeRequest(fromByte offset: Int64) -> URLRequest? {
        guard acceptsRanges, offset >= 0, let tag = responseInfo?.strongETag else { return nil }
        var request = URLRequest(url: url)
        request.setValue("bytes=\(offset)-", forHTTPHeaderField: "Range"); request.setValue(tag, forHTTPHeaderField: "If-Range")
        return request
    }

    /// Resolve again with GET if HEAD and playback disagree. An offset on a headerless, range-capable Navidrome
    /// reply was ignored: the media timeline begins at zero, so seek locally instead of adding the offset twice.
    public func resolving(_ response: URLResponse, requestedOffset: Int = 0) -> Self {
        var result = self
        let actual = StreamResponseInfo(response)
        result.responseInfo = actual; result.appliedOffset = 0; result.badge = .empty
        guard let actual else { return result }
        let object = response.url.flatMap { MirrorMedia.isSignedObject($0) ? $0.path.split(separator: "/").dropFirst().first : nil }
        // 2026-12-31 以前的服务器跳转时不说是哪一档，只能看对象的名字。
        let tier = object.map(String.init).flatMap { ["lossless", "veryHigh", "high", "normal"].contains($0) ? $0 : nil }
        let q = (actual.quality ?? (object == "m" ? "original" : tier))?.lowercased()
        if requestedOffset > 0, q == "transcode" || (q == nil && !actual.acceptsRanges) { result.appliedOffset = requestedOffset }
        // Only a confirmed original can inherit source rates. Even the same legacy MIME could be a transcode.
        let source = (metadata?.sourceFormat ?? song.suffix)?.lowercased()
        let original = q == "original"
        let fmt = tier != nil && actual.format == "ogg" ? "opus" : actual.format ?? (original ? source : nil)
        let compatibleSource = original && (actual.format == nil || actual.format == source || source == nil)
        result.badge = Self.badge(format: fmt, quality: q, sourceLossless: compatibleSource ? metadata?.sourceLossless : nil,
                                 sampleRate: actual.sampleRate ?? (compatibleSource ? metadata?.sourceSampleRate ?? song.samplingRate : nil),
                                 bitDepth: actual.bitDepth ?? (compatibleSource ? metadata?.sourceBitDepth ?? song.bitDepth : nil),
                                 bitRate: actual.bitRate ?? (compatibleSource ? metadata?.sourceBitRate ?? song.bitRate : nil))
        return result
    }

    private static func badge(format: String?, quality: String?, sourceLossless: Bool?, sampleRate: Int?, bitDepth: Int?, bitRate: Int?) -> QualityBadge {
        let lossy = ["mp3", "opus", "aac", "vorbis", "wma", "mpc"].contains(format ?? "")
        let lossless = !lossy && (["flac", "wav", "alac", "aif", "aiff", "wv", "ape", "dsf", "dff"].contains(format ?? "") ||
                                 quality == "lossless" || (sourceLossless ?? ((bitDepth ?? 0) > 0)))
        if lossless {
            var detail: [String] = []
            if let rate = sampleRate, rate > 0 {
                let kHz = (Double(rate) / 1000).formatted(.number.locale(Locale(identifier: "en_US_POSIX")).precision(.fractionLength(0...1)))
                detail.append("\(kHz) kHz")
            }
            if let depth = bitDepth, depth > 0 { detail.append("\(depth) 位") }
            return QualityBadge(text: detail.isEmpty ? "无损" : "无损 · " + detail.joined(separator: "/"), isLossless: true,
                                isHiRes: (bitDepth ?? 0) > 16 || (sampleRate ?? 0) > 48000)
        }
        guard let format, !format.isEmpty else { return .empty }
        // A file is called by its extension: what is in an .m4a that is not lossless, or in an original .ogg.
        let label = ["opus": "Opus", "vorbis": "Vorbis", "ogg": quality == "original" ? "Vorbis" : "Ogg", "m4a": "AAC", "mp4": "AAC"][format] ?? format.uppercased()
        let rate = bitRate ?? (format == "opus" ? ["veryhigh": 256, "high": 160, "normal": 96][quality ?? ""] : nil)
        let text = rate.flatMap { $0 > 0 ? "\(label) \($0)" : nil } ?? label
        return QualityBadge(text: text, isLossless: false, isHiRes: false)
    }
}
