import Foundation
import Testing
@testable import SonusCore

private func reply(_ request: URLRequest, _ fields: String = "", status: Int = 200) -> (Data, URLResponse) {
    let body = #"{"subsonic-response":{"status":"ok""# + fields + "}}"
    return (Data(body.utf8), HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: nil)!)
}

private func api(_ server: String = "https://music.invalid/prefix", _ transport: @escaping SubsonicAPI.Transport) throws -> SubsonicAPI {
    SubsonicAPI(login: try Login(server: server, user: "demo", salt: "fixture-salt", token: "fixture-token"), transport: transport)
}

// Deliberately hold even a cancelled request until the test releases its late response.
private actor Gate {
    var waiting: CheckedContinuation<Void, Never>?, observer: CheckedContinuation<Void, Never>?
    func block() async {
        await withCheckedContinuation { waiting = $0; observer?.resume(); observer = nil }
    }
    func awaitRequest() async {
        if waiting == nil { await withCheckedContinuation { observer = $0 } }
    }
    func release() { waiting?.resume(); waiting = nil }
}

private actor DemoLibrary {
    var writes: [[String]] = []
    var starred = true
    func respond(_ request: URLRequest) -> (Data, URLResponse) {
        let method = request.url!.deletingPathExtension().lastPathComponent
        switch method {
        case "getOpenSubsonicExtensions": return reply(request, #", "openSubsonicExtensions":[{"name":"formPost","versions":[1]},{"name":"songLyrics","versions":[1]}]"#)
        case "search3", "getPlayQueue": return reply(request)
        case "getPlaylists": return reply(request, #", "playlists":{"playlist":[{"id":"p","owner":"demo","name":"Mix","songCount":2,"duration":120}]}"#)
        case "getPlaylist": return reply(request, #", "playlist":{"id":"p","name":"Mix","entry":[{"id":"t+1","artistId":"ar0","playCount":8,"played":"2025-01-02T03:04:05Z","created":"2024-01-01T00:00:00Z","bitDepth":24,"samplingRate":96000,"genre":"Folk","starred":"2025-01-02","path":"艺术家/曲.flac"},{"id":"t+1","bitDepth":{"unexpected":1},"samplingRate":"44100","genre":null,"played":false}]}"#)
        case "getStarred2": return reply(request, starred ? #", "starred2":{"song":[{"id":"t+1"}],"artist":[],"album":[]}"# : #", "starred2":{}"#)
        case "getLyricsBySongId": return reply(request, #", "lyricsList":{"structuredLyrics":[{"synced":false,"line":[{"value":"text"}]},{"synced":true,"offset":1250,"line":[{"start":0,"value":"起"},{"start":2500,"value":"落"}]}]}"#)
        case "star", "unstar", "updatePlaylist", "createPlaylist", "deletePlaylist":
            #expect(request.httpMethod == "POST")
            #expect(request.url?.query == nil)
            var parts = URLComponents(); parts.percentEncodedQuery = String(decoding: request.httpBody!, as: UTF8.self)
            let keys = ["id", "playlistId", "songIdToAdd", "songIndexToRemove", "name"]
            writes.append([method] + (parts.queryItems ?? []).filter { keys.contains($0.name) }.map { "\($0.name)=\($0.value ?? "")" })
            if method == "star" || method == "unstar" { starred = method == "star" }
            return reply(request)
        default: Issue.record("Unexpected method: \(method)"); return reply(request, status: 501)
        }
    }
}

struct LibraryExtrasTests {
    @MainActor private func store(_ client: SubsonicAPI) async throws -> MusicStore {
        let store = MusicStore(deviceID: "fixture", name: "Fixture", output: AudioOutput())
        try await store.load { client }; return store
    }

    @Test @MainActor func demoPlaylistsLikesAndMetadata() async throws {
        let fixture = DemoLibrary(), client = try api { await fixture.respond($0) }
        let store = try await store(client), extras = LibraryExtras()
        defer { store.close() }
        await extras.refresh(store: store)
        #expect(extras.editable.map(\.id) == ["p"])
        let list = try #require(extras.playlists.first)
        #expect(list.id == "p" && list.owner == "demo" && list.name == "Mix")
        #expect(list.songCount == 2 && list.coverArt == nil)
        #expect(extras.liked == ["t+1"])
        let songs = try await extras.playlistSongs(list.id, store: store)
        #expect(songs.map(\.id) == ["t+1", "t+1"])
        let first = try #require(songs.first), last = try #require(songs.last)
        #expect(first.artistId == "ar0" && first.playCount == 8 && first.genre == "Folk")
        #expect(first.played == "2025-01-02T03:04:05Z" && first.created == "2024-01-01T00:00:00Z")
        #expect(first.bitDepth == 24 && first.samplingRate == 96000 && first.starred != nil && first.path == "艺术家/曲.flac")
        #expect(last.bitDepth == nil && last.played == nil && last.genre == nil && last.samplingRate == 44100)
        #expect(try await extras.lyrics(for: first, store: store) == [.init(seconds: 0, text: "起"), .init(seconds: 1.25, text: "落")])

        // A like shows at once; a change of mind meanwhile is sent after it (rule L6).
        let one = Task { await extras.toggleLike(first, store: store) }
        while extras.liked.contains(first.id) { await Task.yield() }
        while await fixture.writes.isEmpty { await Task.yield() }
        await extras.toggleLike(first, store: store); await one.value
        #expect(extras.liked == ["t+1"])
        #expect(store.notices.shown.isEmpty)
        await extras.createPlaylist(name: " 新 + & 曲 ", store: store)
        // A song it holds already is offered, not added (rule D4).
        await extras.add([first], to: list, store: store)
        #expect(await fixture.writes.count == 3); #expect(store.notices.shown.map(\.text) == ["已经在“Mix”里了"])
        store.notices.act(try #require(store.notices.shown.first).id)
        while await fixture.writes.count < 4 { await Task.yield() }
        await extras.renamePlaylist("p", name: "New" + String(repeating: "长", count: 100), store: store)
        // The very copy that was picked goes, and comes back.
        #expect(await extras.remove(at: 1, of: songs, from: list, store: store)?.map(\.id) == ["t+1"])
        #expect(await extras.move(from: 0, to: 1, of: songs, in: list, store: store) == nil) // where it is
        #expect(await extras.remove(at: 0, of: [Song(id: "gone", title: "x")], from: list, store: store) == nil) // the page is behind
        #expect(await extras.deletePlaylist("p", store: store))
        #expect(await fixture.writes == [["unstar", "id=t+1"], ["star", "id=t+1"], ["createPlaylist", "name=新 + & 曲"],
            ["updatePlaylist", "playlistId=p", "songIdToAdd=t+1"], ["updatePlaylist", "playlistId=p", "name=New" + String(repeating: "长", count: 77)],
            ["updatePlaylist", "playlistId=p", "songIndexToRemove=1"], ["deletePlaylist", "id=p"]])
        #expect(store.notices.shown.contains { $0.text == "“Mix”已经变了，请再试一次。" && $0.kind == .failure })
    }

    @Test(arguments: [true, false]) func legacyLyricsAndPlainServerWrites(advertisesLyrics: Bool) async throws {
        let song = Song(id: "t+1", title: "A+B", artist: "甲 & 乙")
        let client = try api { request in
            switch request.url!.deletingPathExtension().lastPathComponent {
            case "getOpenSubsonicExtensions": return advertisesLyrics ? reply(request, #", "openSubsonicExtensions":[{"name":"songLyrics","versions":[1]}]"#) : reply(request, status: 404)
            case "getLyricsBySongId":
                #expect(advertisesLyrics); return reply(request, #", "lyricsList":{"structuredLyrics":[]}"#)
            case "getLyrics":
                let params = URLComponents(url: request.url!, resolvingAgainstBaseURL: false)?.queryItems ?? []
                #expect(params.contains(URLQueryItem(name: "title", value: song.title)))
                #expect(params.contains(URLQueryItem(name: "artist", value: song.artist)))
                return reply(request, #", "lyrics":{"artist":"甲 & 乙","title":"A+B","value":"[ar:甲 & 乙]\r\n[00:04.25][00:01.500]你好\n[00:03:5]再见\n[offset:+250]"}"#)
            case "star":
                #expect(request.httpMethod == "GET"); #expect(request.url?.query?.contains("id=t%2B1") == true); return reply(request)
            default: Issue.record("Unexpected method"); return reply(request, status: 501)
            }
        }
        #expect(try await client.lyrics(for: song) == [.init(seconds: 1.25, text: "你好"), .init(seconds: 3.25, text: "再见"), .init(seconds: 4, text: "你好")])
        try await client.write(.star, [("id", song.id)])
        #expect(LibraryLyric.parse("\n[ti:Title]\r\nOne\r\n\r\n二\n") == ["One", "", "二"].map { .init(seconds: nil, text: $0) })
        #expect(LibraryLyric.parse("").isEmpty)
    }

    @Test @MainActor func deniedWritePreservesLikesAndDoesNotSurfaceServerText() async throws {
        let client = try api { request in
            switch request.url!.deletingPathExtension().lastPathComponent {
            case "getStarred2": return reply(request, #", "starred2":{"song":[{"id":"t"}]}"#)
            case "unstar":
                let (_, response) = reply(request)
                let data = Data(#"{"subsonic-response":{"status":"failed","error":{"code":50,"message":"private-server-diagnostics"}}}"#.utf8)
                return (data, response)
            default: return reply(request)
            }
        }
        let store = try await store(client), extras = LibraryExtras(); defer { store.close() }
        await extras.refresh(store: store)
        await extras.toggleLike(Song(id: "t", title: "T"), store: store)
        #expect(extras.liked == ["t"])
        #expect(store.notices.shown.map(\.text) == [APIError.subsonic(50).localizedDescription])
    }

    @Test func apiKeyDoesNotMixAuthenticationMechanisms() throws {
        let login = try Login(server: "https://fixture.invalid/music", user: "local label", apiKey: "fixture +&/key")
        let client = SubsonicAPI(login: login)
        for url in [client.coverURL(id: "p"), client.connectURL, client.streamURL(for: Song(id: "s", title: "T"))] {
            let params = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
            #expect(params.first { $0.name == "apiKey" }?.value == "fixture +&/key")
            #expect(Set(params.map(\.name)).isDisjoint(with: ["u", "s", "t", "p"]))
            #expect(Set(["v", "c", "f"]).isSubset(of: Set(params.map(\.name))))
        }
    }

    @Test @MainActor func lateResponsesCannotCrossServers() async throws {
        let readGate = Gate(), editGate = Gate()
        let old = try api { request in
            switch request.url!.deletingPathExtension().lastPathComponent {
            case "updatePlaylist": await editGate.block(); return reply(request, status: 500)
            case "getPlaylist": await readGate.block(); return reply(request, #", "playlist":{"entry":[{"id":"old-only"}]}"#)
            case "getPlaylists": return reply(request, #", "playlists":{"playlist":[{"id":"old","name":"Old","songCount":1}]}"#)
            default: return reply(request)
            }
        }
        let fixture = DemoLibrary(), new = try api("https://second.invalid") { await fixture.respond($0) }
        let store = try await store(old), extras = LibraryExtras(); defer { store.close() }
        await extras.refresh(store: store)
        let read = Task { try await extras.playlistSongs("p", store: store) }
        let edit = Task { await extras.renamePlaylist("p", name: "x", store: store) }
        await readGate.awaitRequest(); await editGate.awaitRequest()
        try await store.load { new }; await extras.refresh(store: store)
        await readGate.release(); await editGate.release()
        await #expect(throws: CancellationError.self) { try await read.value }
        await edit.value
        #expect(extras.playlists.map(\.id) == ["p"] && extras.liked == ["t+1"])
        #expect(store.notices.shown.isEmpty); #expect(await fixture.writes.isEmpty)
    }
}
