#if os(macOS)
import AVFoundation
import Foundation
import Testing
@testable import SonusCore

/// A server that sends the client to R2, and that bucket, in this process: both answer as the test says. (Only https and R2's
/// own hosts are followed, so no server on the loopback can stand in for them.)
final class MirrorStub: URLProtocol, @unchecked Sendable {
    enum Answer {
        /// 302 to a fresh link, with what the server says of the object.
        case link([String: String] = [:])
        /// The song from the asked-for place on. It breaks off at that byte of the file: with an error, without one, or in silence.
        case song(etag: String, until: Int? = nil, then: End = .closed)
        case status(Int), unreachable(URLError.Code), nothing
    }
    enum End { case closed, reset, silence }
    struct Call { let url: URL, range, match, validator: String? }

    /// One song at one address.
    final class Song: @unchecked Sendable {
        let id = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased(), data: Data, type: String
        /// What each says when it is asked for these bytes. (Asked one at a time.)
        /// (Two declarations: the compiler takes two closures of one for the same.)
        var server: (ClosedRange<Int>) -> Answer = { _ in .link() }
        var bucket: (ClosedRange<Int>) -> Answer = { _ in .song(etag: "\"object\"") }
        private let lock = NSLock()
        private var asked: (server: [Call], bucket: [Call]) = ([], [])
        var calls: (server: [Call], bucket: [Call]) { lock.withLock { asked } }
        init(_ data: Data, type: String = "audio/wav") {
            self.data = data; self.type = type
            MirrorStub.lock.withLock { MirrorStub.songs[id] = self }
        }
        var url: URL { URL(string: "https://\(id).mirror.test/rest/stream.view?id=1&sonusQuality=lossless&sonusMirror=1")! }
        func link(_ n: Int) -> URL {
            URL(string: "https://\(id).r2.cloudflarestorage.com/private/lossless/1/a/b?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=test%2F20261231%2Fauto%2Fs3%2Faws4_request&X-Amz-Date=20261231T000000Z&X-Amz-Expires=3600&X-Amz-SignedHeaders=host&X-Amz-Signature=\(String(format: "%064x", n))")!
        }
        fileprivate func answer(_ request: URLRequest, _ bytes: ClosedRange<Int>) -> (Answer, Int) {
            let call = Call(url: request.url!, range: request.value(forHTTPHeaderField: "Range"), match: request.value(forHTTPHeaderField: "If-Match"),
                            validator: request.value(forHTTPHeaderField: "If-Range"))
            return lock.withLock {
                if MirrorMedia.isSignedObject(call.url) { asked.bucket.append(call); return (bucket(bytes), asked.bucket.count) }
                asked.server.append(call); return (server(bytes), asked.server.count)
            }
        }
    }
    private static let lock = NSLock()
    nonisolated(unsafe) private static var songs: [String: Song] = [:]
    static var configuration: URLSessionConfiguration {
        let config = MirrorMedia.configuration(); config.protocolClasses = [MirrorStub.self]; return config
    }

    private static func song(_ request: URLRequest) -> Song? {
        (request.url?.host?.split(separator: ".").first).flatMap { id in lock.withLock { songs[String(id)] } }
    }
    override class func canInit(with request: URLRequest) -> Bool { song(request) != nil }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}
    override func startLoading() {
        guard let song = Self.song(request), let url = request.url else { return }
        let wanted = request.value(forHTTPHeaderField: "Range")?.dropFirst(6).split(separator: "-", omittingEmptySubsequences: false).map { Int($0) }
        let start = wanted?.first.flatMap { $0 } ?? 0, last = min(wanted?.last.flatMap { $0 } ?? .max, song.data.count - 1)
        let (answer, n) = song.answer(request, start...max(start, last))
        func respond(_ status: Int, _ fields: [String: String]) -> HTTPURLResponse { HTTPURLResponse(url: url, statusCode: status, httpVersion: "HTTP/1.1", headerFields: fields)! }
        switch answer {
        case .link(let says):
            let target = song.link(n)
            var next = URLRequest(url: target); next.httpMethod = request.httpMethod
            client?.urlProtocol(self, wasRedirectedTo: next, redirectResponse: respond(302, says.merging(["Location": target.absoluteString]) { a, _ in a }))
        case .status(let status):
            client?.urlProtocol(self, didReceive: respond(status, ["Content-Type": "application/xml"]), cacheStoragePolicy: .notAllowed)
            client?.urlProtocolDidFinishLoading(self)
        case .unreachable(let code): client?.urlProtocol(self, didFailWithError: URLError(code))
        case .nothing: break
        case .song(let etag, let until, let end):
            var fields = ["Content-Type": song.type, "ETag": etag, "Accept-Ranges": "bytes", "X-Sonus-Quality": "bucket"]
            if wanted != nil { fields["Content-Range"] = "bytes \(start)-\(last)/\(song.data.count)" }
            client?.urlProtocol(self, didReceive: respond(wanted == nil ? 200 : 206, fields), cacheStoragePolicy: .notAllowed)
            guard request.httpMethod != "HEAD" else { client?.urlProtocolDidFinishLoading(self); return }
            let cut = until.flatMap { (start...last).contains($0) ? $0 : nil }
            if (cut ?? last + 1) > start { client?.urlProtocol(self, didLoad: song.data[start..<(cut ?? last + 1)]) }
            switch cut == nil ? .closed : end {
            case .closed: client?.urlProtocolDidFinishLoading(self)
            case .reset:
                // (Not at once: the session would throw away what has just come.)
                Thread.sleep(forTimeInterval: 0.05); client?.urlProtocol(self, didFailWithError: URLError(.networkConnectionLost))
            case .silence: break
            }
        }
    }
}

/// A connection to R2 that is lost in the middle of a song (docs/protocol/renditions.md, rule S7).
extension SoundTests.AudioOutputTests {
    /// Quick, but in the same order as the real one.
    private static let patience = MirrorPatience(answer: 2, reconnect: 0.4, total: 1, silence: 0.3, waits: [0, 0.02, 0.05, 0.05, 0.05])
    private static let broken = 150_000

    /// Three seconds of a ramp: every frame can be told from its neighbours a little further on.
    private func song() throws -> (MirrorStub.Song, Ramp) {
        let d = try directory(); defer { try? FileManager.default.removeItem(at: d) }
        let ramp = Ramp(frames: 144_000, base: 0.125), file = d.appendingPathComponent("song.wav")
        try write(file, frames: ramp.frames, sample: ramp.value)
        return (MirrorStub.Song(try Data(contentsOf: file)), ramp)
    }
    private final class Heard: @unchecked Sendable {
        private let lock = NSLock()
        private var _changed = 0, _answers: [HTTPURLResponse] = []
        var changed: Int { lock.withLock { _changed } }
        var answers: [HTTPURLResponse] { lock.withLock { _answers } }
        func change() { lock.withLock { _changed += 1 } }
        func receive(_ response: HTTPURLResponse) { lock.withLock { _answers.append(response) } }
    }
    private func player(_ song: MirrorStub.Song, _ heard: Heard, _ capture: Capture) -> AudioOutput {
        let out = AudioOutput(); out.volume = 0
        out.pcmProbe = { _ in capture.receive }
        out.assetFactory = { url, tag in
            ValidatedMediaAsset.make(url: url, etag: tag, patience: Self.patience, configuration: MirrorStub.configuration, received: heard.receive, changed: heard.change)
        }
        return out
    }

    enum Trouble: String, CaseIterable { case reset, closed, silence, expired, refused, unreachable, serverBusy, serverUnreachable }
    @Test(arguments: Trouble.allCases) func aLostConnectionGoesOnAtTheMirrorWithoutAGap(_ trouble: Trouble) async throws {
        let (song, ramp) = try song(), heard = Heard(), capture = Capture()
        var isBroken = false, troubles = 0
        song.server = { _ in
            guard isBroken, troubles < 2, let answer: MirrorStub.Answer = [.serverBusy: .status(503), .serverUnreachable: .unreachable(.notConnectedToInternet)][trouble] else {
                return .link(["X-Sonus-Quality": "lossless"])
            }
            troubles += 1; return answer
        }
        song.bucket = { bytes in
            if !isBroken, bytes.contains(Self.broken) {
                isBroken = true; return .song(etag: "\"object\"", until: Self.broken, then: [.closed: .closed, .silence: .silence][trouble] ?? .reset)
            }
            guard isBroken, troubles < 2, let answer: MirrorStub.Answer = [.expired: .status(403), .refused: .status(503), .unreachable: .unreachable(.cannotConnectToHost)][trouble] else {
                return .song(etag: "\"object\"")
            }
            troubles += 1; return answer
        }
        let out = player(song, heard, capture); defer { out.clear() }
        var ends = [Bool](); out.onFinish = { ends.append($0) }
        out.load(song.url, key: "k", position: 0, play: true, strongETag: "\"object\"")
        try await until("the song to its end") { !ends.isEmpty }
        #expect(ends == [true] && heard.changed == 0)
        // Not a frame twice, none missing: where it broke off, too.
        #expect(try capture.gains(of: ramp, among: [1]) == [1])
        let calls = song.calls
        // From the byte where it broke off, after what stood in the way. (The player divides the rest of the file as it likes.)
        let ranges = calls.bucket.map { $0.range ?? "" }
        #expect(ranges.contains { $0.hasPrefix("bytes=\(Self.broken)-") } && ranges.count < 10, "\(ranges)")
        #expect(troubles == ([.reset, .closed, .silence].contains(trouble) ? 0 : 2))
        // Each time on a fresh link, and only for the same object. The server is asked for links, never with the bucket's validator.
        #expect(Set(calls.bucket.map(\.url)).count == calls.bucket.count)
        #expect(calls.bucket.allSatisfy { $0.match == "\"object\"" && $0.validator == nil })
        #expect(calls.server.allSatisfy { $0.url == song.url && $0.match == nil && $0.validator == nil })
        #expect(heard.answers.count == 1 && heard.answers.first?.value(forHTTPHeaderField: "X-Sonus-Quality") == "lossless")
    }

    enum Farewell: String, CaseIterable { case refuses, hangs, otherObject, whole, serverItself, noNetwork }
    @Test(arguments: Farewell.allCases) func theMirrorIsLeftWhenThatDoesNotHelp(_ farewell: Farewell) async throws {
        let (song, _) = try song(), heard = Heard()
        var isBroken = false
        song.server = { _ in
            guard isBroken else { return .link() }
            switch farewell {
            case .serverItself: return .song(etag: "\"server\"")
            case .noNetwork: return .unreachable(.notConnectedToInternet)
            default: return .link()
            }
        }
        song.bucket = { bytes in
            guard isBroken else {
                guard bytes.contains(Self.broken) else { return .song(etag: "\"object\"") }
                isBroken = true; return .song(etag: "\"object\"", until: Self.broken, then: .reset)
            }
            switch farewell {
            case .refuses: return .status(403)
            case .hangs: return .nothing
            case .whole: return .status(412)
            default: return .song(etag: "\"another\"")
            }
        }
        let out = player(song, heard, Capture()); defer { out.clear() }
        var ends = [Bool](); out.onFinish = { ends.append($0) }
        out.load(song.url, key: "k", position: 0, play: true, strongETag: "\"object\"")
        try await until("the mirror is given up") { !ends.isEmpty || heard.changed > 0 }
        switch farewell {
        case .otherObject, .whole, .serverItself: #expect(heard.changed == 1)
        case .refuses, .hangs, .noNetwork: #expect(ends == [false] && heard.changed == 0)
        }
        // Without a network the player has to know that it is the network.
        if farewell == .noNetwork { #expect(out.finishedReason == .network) }
    }
}
#endif
