import Foundation
import Testing
@testable import SonusCore

struct QualityStreamTests {
    private static let song = Song(id: "s+1", title: "", suffix: "flac", bitDepth: 24, samplingRate: 96000, bitRate: 2000)
    private static let extensionV1 = #""openSubsonicExtensions":[{"name":"sonusRenditions","versions":[1]}]"#
    private static let catalog = #""sonusRenditions":{"enabled":true,"songs":[{"id":"s+1","sourceFormat":"flac","sourceLossless":true,"sourceSampleRate":96000,"sourceBitDepth":24,"sourceBitRate":2000,"loudness":{"albumLufs":-19,"albumPeak":0.6},"renditions":[{"tier":"high","format":"opus","bitRate":160}]}]}"#
    private static func login() throws -> Login { try Login(server: "https://example.invalid", user: "user", salt: "s", token: "t") }
    private static func response(_ url: URL, _ fields: [String: String], _ code: Int = 200) -> HTTPURLResponse {
        HTTPURLResponse(url: url, statusCode: code, httpVersion: "HTTP/1.1", headerFields: fields)!
    }
    private static func param(_ url: URL, _ name: String) -> String? {
        URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems?.first { $0.name == name }?.value
    }
    private actor Server {
        var counts: [String: Int] = [:]
        let ext: String, catalog: String
        init(ext: String = extensionV1, catalog: String = QualityStreamTests.catalog) { self.ext = ext; self.catalog = catalog }
        func serve(_ r: URLRequest) -> (Data, URLResponse) {
            let url = r.url!, method = url.lastPathComponent
            counts[method, default: 0] += 1
            let field: String
            switch method {
            case "getOpenSubsonicExtensions.view": field = ext
            case "getSonusRenditions.view": field = catalog
            default: Issue.record("Unexpected method: \(method)"); field = ""
            }
            #expect(r.httpMethod == "GET")
            return (Data((#"{"subsonic-response":{"status":"ok","# + field + "}}").utf8), response(url, [:]))
        }
        func api() throws -> SubsonicAPI { SubsonicAPI(login: try login()) { await self.serve($0) } }
    }

    @Test func negotiatedTierIsNotProofOfPlaybackAndPrefetchIsShared() async throws {
        let server = Server(), prefs = QualityPreferences(metered: .high, loudnessLevel: .normal)
        let api = try await server.api()
        async let prefetched = api.prefetchRenditions(for: Self.song)
        async let prepared = api.prepareStream(for: Self.song, preferences: prefs, metered: true, downshift: 3)
        let (metadata, plan) = await (prefetched, prepared)
        #expect(metadata?.renditions.first?.bitRate == 160)
        #expect(plan.metadata == metadata && plan.gain == 1 / 0.6)
        #expect(plan.requestedTier == "high" && plan.badge.text.isEmpty)
        #expect(Self.param(plan.url, "sonusQuality") == "high" && Self.param(plan.url, "format") == nil)
        #expect(Self.param(plan.url, "id") == "s+1")
        let fallback = try #require(plan.mp3Fallback())
        #expect(Self.param(fallback.url, "sonusQuality") == nil && Self.param(fallback.url, "format") == "mp3")
        #expect(Self.param(fallback.url, "maxBitRate") == "160")
        #expect(fallback.mp3Fallback() == nil && fallback.metadata == plan.metadata && fallback.gain == plan.gain)
        #expect(fallback.badge.text.isEmpty)
        #expect(fallback.resolving(Self.response(fallback.url, ["Content-Type":"audio/mpeg"])).badge.text == "MP3")
        _ = await api.prepareStream(for: Self.song)
        #expect(await server.counts == ["getOpenSubsonicExtensions.view": 1, "getSonusRenditions.view": 1])
    }

    @Test func responseWinsOverCatalogAndSeekDecisionsFollowTheDeliveredRepresentation() async throws {
        let api = try await Server().api()
        let plan = await api.prepareStream(for: Self.song, preferences: .init(wifi: .high))
        let offsetURL = plan.url(forTimeOffset: 12)
        #expect(Self.param(offsetURL, "timeOffset") == "12" && offsetURL.absoluteString.contains("s%2B1"))
        let pending = plan.resolving(Self.response(offsetURL, ["X-Sonus-Quality":"transcode", "X-Sonus-Format":"mp3", "X-Sonus-Bit-Rate":"96", "Accept-Ranges":"none"]), requestedOffset: 12)
        #expect(pending.appliedOffset == 12 && !pending.acceptsRanges && pending.rangeRequest(fromByte: 100) == nil)
        #expect(pending.badge.text == "MP3 96" && !pending.badge.isLossless)
        #expect(Self.param(pending.url(forTimeOffset: 20), "timeOffset") == "20")
        let ready = plan.resolving(Self.response(plan.url, ["X-Sonus-Quality":"high", "X-Sonus-Format":"opus", "Content-Type":"audio/ogg", "Accept-Ranges":"bytes", "ETag":"\"v1\""]))
        #expect(ready.badge.text == "Opus 160" && ready.acceptsRanges && ready.appliedOffset == 0)
        #expect(ready.url(forTimeOffset: 30) == plan.url)
        let continuation = try #require(ready.rangeRequest(fromByte: 100))
        #expect(continuation.value(forHTTPHeaderField: "Range") == "bytes=100-")
        #expect(continuation.value(forHTTPHeaderField: "If-Range") == "\"v1\"")
        let ignored = pending.resolving(Self.response(offsetURL, ["content-type":"audio/flac", "accept-ranges":"bytes", "ETag":"W/\"weak\""]), requestedOffset: 12)
        #expect(ignored.appliedOffset == 0 && ignored.acceptsRanges && ignored.rangeRequest(fromByte: 10) == nil)
        #expect(ignored.badge.text == "无损" && !ignored.badge.isHiRes)
        let liveLegacy = ready.resolving(Self.response(offsetURL, ["Content-Type":"audio/mpeg", "Accept-Ranges":"none"]), requestedOffset: 12)
        #expect(liveLegacy.appliedOffset == 12 && !liveLegacy.acceptsRanges && liveLegacy.badge.text == "MP3")
        let cachedTranscode = plan.resolving(Self.response(plan.url, ["X-Sonus-Quality":"transcode", "Accept-Ranges":"bytes"]))
        #expect(cachedTranscode.acceptsRanges)
        let plainOgg = plan.resolving(Self.response(plan.url, ["Content-Type":"audio/ogg"]))
        #expect(plainOgg.badge.text == "Ogg") // container alone is not proof of Opus
        let original = plan.resolving(Self.response(plan.url, ["X-Sonus-Quality":"original", "X-Sonus-Format":"flac"]))
        #expect(original.badge.text == "无损 · 96 kHz/24 位" && original.badge.isHiRes)
        for (code, type) in [(200, "application/json"), (404, "audio/mpeg")] {
            let invalid = ready.resolving(Self.response(plan.url, ["Content-Type":type], code), requestedOffset: 11)
            #expect(invalid.responseInfo == nil && invalid.appliedOffset == 0 && invalid.badge.text.isEmpty)
        }
    }

    @Test func oldUnknownAndDisabledServersUseLegacyURLs() async throws {
        for extensions in [#""openSubsonicExtensions":[]"#, #""openSubsonicExtensions":[{"name":"sonusRenditions","versions":[2]}]"#] {
            let server = Server(ext: extensions), api = try await server.api()
            let plan = await api.prepareStream(for: Self.song)
            #expect(Self.param(plan.url, "sonusQuality") == nil && Self.param(plan.url, "format") == "raw")
            #expect(await server.counts["getSonusRenditions.view"] == nil)
            let unsupported = api.fallbackStream(for: Song(id: "s", title: "", suffix: "dsf"))
            #expect(Self.param(unsupported.url, "format") == "mp3" && unsupported.mp3Fallback() == nil)
        }
        let disabled = try await Server(catalog: #""sonusRenditions":{"enabled":false,"songs":[]}"#).api()
        #expect(await disabled.prepareStream(for: Self.song).requestedTier == nil)
    }

    @Test func discoveryFailuresRetryAndCatalogFailuresDoNotBlockPlayback() async throws {
        actor FailingOnce {
            var discoveries = 0
            func serve(_ r: URLRequest) throws -> (Data, URLResponse) {
                let url = r.url!
                if url.lastPathComponent == "getOpenSubsonicExtensions.view" {
                    discoveries += 1
                    if discoveries == 1 { throw URLError(.timedOut) }
                    return (Data((#"{"subsonic-response":{"status":"ok","# + QualityStreamTests.extensionV1 + "}}").utf8), QualityStreamTests.response(url, [:]))
                }
                return (Data(), QualityStreamTests.response(url, [:], 503))
            }
        }
        let server = FailingOnce(), api = SubsonicAPI(login: try Self.login()) { try await server.serve($0) }
        #expect(await api.prepareStream(for: Self.song).requestedTier == nil)
        let metered = await api.prepareStream(for: Self.song, metered: true)
        #expect(metered.requestedTier == "high" && metered.metadata == nil)
        #expect(await server.discoveries == 2)
    }

    @Test func unsupportedSourceGetsMP3OnlyWhenReadyRenditionCannotBeUsed() async throws {
        let api = try await Server(catalog: #""sonusRenditions":{"enabled":true,"songs":[]}"#).api()
        let song = Song(id: "w", title: "", suffix: "wma")
        let tier = await api.prepareStream(for: song, preferences: .init(wifi: .veryHigh))
        #expect(Self.param(tier.url, "sonusQuality") == "veryHigh" && Self.param(tier.url, "format") == "mp3")
        #expect(tier.mp3Fallback() != nil)
        let original = await api.prepareStream(for: song, preferences: .init(alwaysOriginal: true))
        #expect(Self.param(original.url, "sonusQuality") == nil && Self.param(original.url, "format") == "mp3")
        let ogg = await api.prepareStream(for: Song(id: "o", title: "", suffix: "opus"), preferences: .init(alwaysOriginal: true))
        #expect(Self.param(ogg.url, "sonusQuality") == "original" && Self.param(ogg.url, "format") == nil && ogg.mp3Fallback() != nil)
    }
}
