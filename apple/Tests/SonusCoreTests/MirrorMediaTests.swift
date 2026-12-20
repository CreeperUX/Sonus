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
