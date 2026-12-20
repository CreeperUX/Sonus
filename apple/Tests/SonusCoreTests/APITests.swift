import CryptoKit
import Foundation
import Testing
@testable import SonusCore

struct APITests {
    private func login(_ server: String = "https://music.example:8443/proxy%20site/sonus/") throws -> Login {
        try Login(server: server, user: "user+名字", salt: "test-salt", token: "test-token")
    }

    private static func result(_ request: URLRequest, _ fields: String = "", status: Int = 200) -> (Data, URLResponse) {
        let payload = #"{"subsonic-response":{"status":"ok""# + fields + "}}"
        return (Data(payload.utf8), HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: nil)!)
    }

    private static func params(_ request: URLRequest) -> [URLQueryItem] {
        var parts = URLComponents(url: request.url!, resolvingAgainstBaseURL: false)!
        if let data = request.httpBody { parts.percentEncodedQuery = String(decoding: data, as: UTF8.self) }
        return parts.queryItems ?? []
    }

    @Test func signInChecksServerWithDerivedToken() async throws {
        let password = "päss word"
        let api = try await SubsonicAPI.signIn(server: "music.example/sonus/", user: " a+b ", password: password) { request in
            #expect(request.url?.path == "/sonus/rest/ping.view")
            #expect(request.url?.scheme == "https")
            let query = Self.params(request)
            #expect(query.contains(URLQueryItem(name: "u", value: "a+b")))
            let salt = try #require(query.first { $0.name == "s" }?.value)
            #expect(salt.count == 32)
            let token = Insecure.MD5.hash(data: Data((password + salt).utf8)).map { String(format: "%02x", $0) }.joined()
            #expect(query.contains(URLQueryItem(name: "t", value: token)))
            #expect(!query.contains { $0.name == "p" || $0.value == password })
            return Self.result(request)
        }
        let stored = try JSONEncoder().encode(api.login)
        let keys = try #require(JSONSerialization.jsonObject(with: stored) as? [String: String])
        #expect(Set(keys.keys) == Set(["server", "user", "salt", "token"]))
        #expect(!keys.values.contains(password))
        let restored = try JSONDecoder().decode(Login.self, from: stored)
        #expect(restored.server == "https://music.example/sonus")
        #expect(restored.token == api.login.token)
    }

    @Test func failedPingDoesNotReturnLogin() async {
        await #expect(throws: APIError.self) {
            _ = try await SubsonicAPI.signIn(server: "https://music.example", user: "user", password: "bad") { request in
                let (_, response) = Self.result(request)
                return (Data(#"{"subsonic-response":{"status":"failed","error":{"code":40}}}"#.utf8), response)
            }
        }
    }

    @Test(arguments: ["", "file:///tmp/sonus", "https://a:b@music.example", "https://music.example?u=a", "https://music.example/#part",
                      "https://music%2Fexample", "https://music.example:999999999999999999999999"])
    func rejectsInvalidServer(_ address: String) {
        #expect(throws: APIError.self) { try login(address) }
    }

    @Test func mediaAndConnectURLsPreserveBaseAndEscapeIdentifiers() throws {
        let api = SubsonicAPI(login: try login())
        let id = "曲 + &/=?#"
        let cover = api.coverURL(id: id)
        #expect(cover.path == "/proxy site/sonus/rest/getCoverArt.view")
        #expect(cover.port == 8443)
        #expect(cover.absoluteString.contains("%2B"))
        #expect(Self.params(URLRequest(url: cover)).contains(URLQueryItem(name: "id", value: id)))
        #expect(api.connectURL.scheme == "wss")
        #expect(api.connectURL.path.hasSuffix("/rest/connect.view"))
        let params = Self.params(URLRequest(url: api.connectURL))
        #expect(params.contains(URLQueryItem(name: "protocol", value: "2")))
        #expect(params.contains(URLQueryItem(name: "t", value: "test-token")))
        #expect(SubsonicAPI(login: try login("http://localhost:4533/music")).connectURL.scheme == "ws")
        for (suffix, format) in [("FLAC", "raw"), ("dsf", "mp3"), (nil, "mp3")] {
            let url = api.streamURL(for: Song(id: id, title: "", suffix: suffix))
            #expect(Self.params(URLRequest(url: url)).contains(URLQueryItem(name: "format", value: format)))
        }
    }

    @Test func credentialRedirectsStayOnOriginalOrigin() throws {
        let source = try #require(URL(string: "https://music.example/prefix/rest/ping.view"))
        for (target, allowed) in [("https://music.example:443/other", true), ("http://music.example/", false),
                                  ("https://music.example:8000/", false), ("https://other.example/", false),
                                  ("https://user@music.example/", false)] {
            #expect(AuthenticatedRedirects.allowed(from: source, to: try #require(URL(string: target))) == allowed)
        }
    }

    @Test func paginatesCappedSearchAndDecodesMissingFields() async throws {
        let api = SubsonicAPI(login: try login()) { request in
            #expect(request.url?.lastPathComponent == "search3.view")
            let query = Self.params(request)
            #expect(query.contains(URLQueryItem(name: "query", value: "")))
            #expect(query.contains(URLQueryItem(name: "artistCount", value: "0")))
            let offset = query.first { $0.name == "songOffset" }?.value
            switch offset {
            case "0": return Self.result(request, #", "searchResult3":{"song":[{"id":"1"},{"id":"2", "album":null}]}"#)
            case "2": return Self.result(request, #", "searchResult3":{"song":[{"id":"3","title":"Track","artist":"Artist","album":"Album","albumId":"a","coverArt":"c","duration":1.5,"track":2,"discNumber":3}]}"#)
            default:
                #expect(offset == "3")
                return Self.result(request, #", "searchResult3":{}"#)
            }
        }
        let songs = try await api.songs()
        #expect(songs.map(\.id) == ["1", "2", "3"])
        #expect(songs.first == Song(id: "1", title: "1"))
        #expect(songs.last == Song(id: "3", title: "Track", artist: "Artist", album: "Album", albumId: "a", coverArt: "c", duration: 1.5, track: 2, discNumber: 3))
    }

    @Test func readsAndPostsOrderedQueueAndScrobbles() async throws {
        let api = SubsonicAPI(login: try login()) { request in
            switch request.url?.lastPathComponent {
            case "getOpenSubsonicExtensions.view":
                return Self.result(request, #", "openSubsonicExtensions":[{"name":"formPost","versions":[1]},{"name":"sonusConnect","versions":[1,2]}]"#)
            case "getPlayQueue.view":
                return Self.result(request, #", "playQueue":{"entry":[{"id":"b"},{"id":"a+"},{"id":"b"}],"current":"a+","position":12345}"#)
            case "savePlayQueue.view":
                #expect(request.httpMethod == "POST")
                #expect(request.url?.query == nil)
                #expect(request.value(forHTTPHeaderField: "Content-Type") == "application/x-www-form-urlencoded")
                let params = Self.params(request)
                #expect(params.filter { $0.name == "id" }.compactMap(\.value) == ["b", "a+", "b"])
                #expect(params.contains(URLQueryItem(name: "current", value: "a+")))
                #expect(params.contains(URLQueryItem(name: "position", value: "12345")))
            case "scrobble.view":
                #expect(Self.params(request).contains(URLQueryItem(name: "submission", value: "false")))
                #expect(Self.params(request).contains(URLQueryItem(name: "id", value: "a+")))
            default: Issue.record("Unexpected method")
            }
            return Self.result(request)
        }
        #expect(try await api.supportsConnectV2())
        let saved = try await api.savedQueue()
        let q = try #require(saved)
        #expect(q.ids == ["b", "a+", "b"])
        #expect(q.current == "a+")
        #expect(q.position == 12.345)
        try await api.saveQueue(ids: q.ids, current: q.current, position: q.position)
        try await api.scrobble(id: "a+", submission: false)
    }

    @Test func plainServerUsesGETAndEmptyQueueIsNil() async throws {
        let api = SubsonicAPI(login: try login()) { request in
            switch request.url?.lastPathComponent {
            case "getOpenSubsonicExtensions.view": return Self.result(request, status: 404)
            case "getPlayQueue.view": return Self.result(request, #", "playQueue":{}"#)
            default:
                #expect(request.httpMethod == "GET")
                #expect(Self.params(request).contains(URLQueryItem(name: "submission", value: "true")))
                return Self.result(request)
            }
        }
        #expect(try await !api.supportsConnectV2())
        let saved = try await api.savedQueue()
        #expect(saved == nil)
        try await api.scrobble(id: "a", submission: true)
    }
}
