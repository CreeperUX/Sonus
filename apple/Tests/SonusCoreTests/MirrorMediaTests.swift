import Foundation
import Testing
@testable import SonusCore

struct MirrorMediaTests {
    private func signed(_ path: String = "m/1/abc") -> URL {
        URL(string: "https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com/private/\(path)?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=test%2F20261130%2Fauto%2Fs3%2Faws4_request&X-Amz-Date=20261130T000000Z&X-Amz-Expires=3600&X-Amz-SignedHeaders=host&X-Amz-Signature=\(String(repeating: "a", count: 64))")!
    }
    private func api() throws -> SubsonicAPI {
        SubsonicAPI(login: try Login(server: "https://music.example/prefix", user: "test", apiKey: "local-test-only"))
    }
    @Test func onlySignedMediaCanLeaveTheOrigin() throws {
        let api = try api(), url = api.coverURL(id: "+&=")
        let target = signed("a/hash")
        let response = try #require(HTTPURLResponse(url: url,statusCode:302,httpVersion:nil,headerFields:nil))
        for method in ["GET", "HEAD"] {
            var source = URLRequest(url:url); source.httpMethod = method
            source.setValue("bytes=1-9", forHTTPHeaderField:"Range");source.setValue("\"e\"", forHTTPHeaderField:"If-Range")
            var proposed = URLRequest(url:target); proposed.httpMethod = method
            for name in ["Authorization", "Cookie", "Referer"] { proposed.setValue("sensitive", forHTTPHeaderField:name) }
            let clean = try #require(MirrorMedia.redirect(source,response:response,to:proposed))
            #expect(clean.url == target && clean.httpMethod == method)
            #expect(clean.value(forHTTPHeaderField:"Range") == "bytes=1-9" && clean.value(forHTTPHeaderField:"If-Range") == "\"e\"")
            #expect(clean.allHTTPHeaderFields?.count == 2)
            proposed.httpMethod = "POST"; #expect(MirrorMedia.redirect(source,response:response,to:proposed) == nil)
        }
        let raw = target.absoluteString
        for bad in [raw + "&apiKey=bad",raw.replacingOccurrences(of:"https:",with:"http:"),raw.replacingOccurrences(of:".com/",with:".com.invalid/"),raw.replacingOccurrences(of:".com/",with:".com:444/"),raw.replacingOccurrences(of:"//",with:"//user@"),raw + "#fragment"] {
            #expect(!MirrorMedia.isSignedObject(try #require(URL(string:bad))))
        }
        let local = MirrorMedia.origin(url)
        #expect(local.absoluteString.contains("sonusMirror=0") && local.absoluteString.contains("%2B%26%3D"))
        #expect(MirrorMedia.redirect(URLRequest(url:local),response:response,to:URLRequest(url:target)) == nil)
        #expect(!MirrorMedia.optedIn(api.connectURL))
    }
    @Test func signedHighHasAnOpusBadgeAndIndependentFallback() throws {
        let api = try api(), song = Song(id:"a+b",title:"song",suffix:"flac")
        let plan = api.fallbackStream(for:song)
        let response = try #require(HTTPURLResponse(url:signed("high/a/b/c"),statusCode:206,httpVersion:nil,headerFields:["content-type":"audio/ogg","ETag":"\"mirror\""]))
        let remote = plan.resolving(response), local = remote.withoutMirror()
        #expect(remote.badge.text == "Opus 160")
        #expect(local.responseInfo == nil && local.url.host == "music.example" && !MirrorMedia.optedIn(local.url))
        #expect(local.url.absoluteString.contains("a%2Bb") && local.url.absoluteString.contains("sonusMirror=0"))
    }
    /// Every tier may come from R2, which knows nothing of them: the server says it when it sends the client there.
    @Test func theServerSaysWhatTheMirrorPlays() async throws {
        let api = try api(), track = Song(id:"1",title:"song",suffix:"dsf",samplingRate:2_822_400)
        let session = URLSession(configuration: MirrorStub.configuration); defer { session.invalidateAndCancel() }
        for (type, says, badge) in [("audio/flac", ["Quality":"lossless","Format":"flac","Sample-Rate":"96000","Bit-Depth":"24"], "无损 · 96 kHz/24 位"),
                                    ("audio/flac", ["Quality":"original","Format":"flac","Sample-Rate":"44100","Bit-Depth":"16"], "无损 · 44.1 kHz/16 位"),
                                    ("audio/ogg", ["Quality":"veryHigh","Format":"opus","Bit-Rate":"256"], "Opus 256"),
                                    ("audio/ogg", ["Quality":"normal","Format":"opus"], "Opus 96")] {
            let song = MirrorStub.Song(Data(count: 1_000), type: type)
            song.server = { _ in .link(Dictionary(uniqueKeysWithValues: says.map { ("X-Sonus-" + $0.key, $0.value) })) }
            let head = try #require(await MirrorMedia.head(song.url, in: session))
            #expect(head.url.map(MirrorMedia.isSignedObject) == true && head.value(forHTTPHeaderField: "ETag") == "\"object\"")
            // (What the bucket itself says does not count: the stub's says "bucket".)
            #expect(head.value(forHTTPHeaderField: "x-sonus-quality") == says["Quality"])
            let plan = api.fallbackStream(for: track).resolving(head)
            #expect(plan.badge.text == badge && plan.responseInfo?.strongETag == "\"object\"" && plan.acceptsRanges)
        }
    }
    /// A server from before 2026-12-31 sends the client away without a word: the object's name says the tier.
    @Test func anOlderServersObjectsAreKnownByTheirNames() throws {
        let plan = try api().fallbackStream(for: Song(id:"1",title:"song",suffix:"flac",bitDepth:24,samplingRate:96000))
        for (path, type, badge) in [("m/1/abc","audio/flac","无损 · 96 kHz/24 位"),("high/1/a/b","audio/ogg","Opus 160"),("veryHigh/1/a/b","audio/ogg","Opus 256"),
                                    ("normal/1/a/b","audio/ogg","Opus 96"),("lossless/1/a/b","audio/flac","无损")] {
            let response = try #require(HTTPURLResponse(url:signed(path),statusCode:206,httpVersion:nil,headerFields:["Content-Type":type,"ETag":"\"mirror\""]))
            #expect(plan.resolving(MirrorMedia.described(response, by: nil)).badge.text == badge, "\(path)")
        }
        // The server's own answers are left as they are.
        let own = try #require(HTTPURLResponse(url:plan.url,statusCode:206,httpVersion:nil,headerFields:["X-Sonus-Quality":"high"]))
        #expect(MirrorMedia.described(own, by: nil) === own)
    }
    @Test func failingCoverRetriesOnceAtOrigin() async throws {
        let url = try api().coverURL(id: "cover")
        let bytes = try Data(contentsOf: URL(fileURLWithPath:#filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent("assets/icon-32.png"))
        var requests = [URL]()
        let result = try await SubsonicAPI.artworkData(from:url) { address in
            requests.append(address)
            let mirrored = MirrorMedia.optedIn(address)
            return (mirrored ? Data("expired".utf8) : bytes, HTTPURLResponse(url:address,statusCode:mirrored ? 403 : 200,httpVersion:nil,headerFields:nil)!)
        }
        #expect(requests == [url,MirrorMedia.origin(url)] && result == bytes)
    }
}
