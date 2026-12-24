#if os(macOS)
import Testing
@testable import SonusCore

extension SoundTests.DemoPlaybackTests {
    @Test func libraryChangesVisibleToSecondClient() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let store = MusicStore.visualDemoForTests(), other = SubsonicAPI(login: api.login)
        defer { store.close() }; try await store.load { api }
        let extras = LibraryExtras(); await extras.refresh(store: store)
        let track = try #require(store.songs.first { !extras.liked.contains($0.id) })
        await extras.toggleLike(track, store: store)
        #expect(try await other.likes()[track.id] != nil)
        let own = extras.playlists.filter(extras.owns).count
        let list = try #require(await extras.createPlaylist(with: [track], store: store))
        #expect(list.name == "我的歌单 #\(own + 1)" && list.songCount == 1 && !list.isSmart)
        #expect(try await other.playlists().contains { $0.name == list.name })
        let more = Array(store.songs.filter { $0.id != track.id }.prefix(2))
        await extras.add(more + [track], to: list, store: store)
        #expect(store.notices.shown.last?.text == "已将 2 首加入“\(list.name)”，另外 1 首已经在里面")
        let songs = try await extras.playlistSongs(list.id, store: store)
        #expect(songs.map(\.id) == [track.id, more[0].id, more[1].id])
        let moved = try #require(await extras.move(from: 0, to: 3, of: songs, in: list, store: store))
        #expect(moved.map(\.id) == [more[0].id, more[1].id, track.id])
        #expect(try await other.playlistSongs(list.id).map(\.id) == moved.map(\.id))
        let rest = await extras.remove(at: 0, of: moved, from: list, store: store)
        #expect(rest?.map(\.id) == [more[1].id, track.id])
        store.notices.act(try #require(store.notices.shown.last { $0.action == "撤销" }).id)
        try await until("移除后撤销") { extras.playlists.first { $0.id == list.id }?.songCount == 3 }
        #expect(try await other.playlistSongs(list.id).map(\.id) == moved.map(\.id))
        // Two taken out one after the other both come back, whatever else changed meanwhile.
        let once = try #require(await extras.remove(at: 1, of: moved, from: list, store: store))
        #expect(await extras.remove(at: 0, of: once, from: list, store: store)?.map(\.id) == [track.id])
        let undos = store.notices.shown.filter { $0.action == "撤销" }.map(\.id); #expect(undos.count == 2)
        let late = try #require(store.songs.first { song in !moved.contains { $0.id == song.id } })
        try await other.write(.updatePlaylist, [("playlistId", list.id), ("songIdToAdd", late.id)])
        for undo in undos.reversed() { store.notices.act(undo) }
        try await until("两次都撤销") { extras.playlists.first { $0.id == list.id }?.songCount == 4 }
        #expect(try await other.playlistSongs(list.id).map(\.id) == moved.map(\.id) + [late.id])
        await extras.remove(at: 1, of: moved, from: list, store: store); await extras.remove(at: 0, of: [moved[0], moved[2]], from: list, store: store)
        await extras.renamePlaylist(list.id, name: "更新后的歌单", store: store)
        #expect(try await other.playlistSongs(list.id).map(\.id) == [track.id, late.id])
        #expect(try await other.playlists().first { $0.id == list.id }?.name == "更新后的歌单")
        await extras.deletePlaylist(list.id, store: store)
        #expect(extras.smartPlaylistPage(store: store)?.absoluteString == api.login.server + "/#/smart/new")

        // What the server finds, and writes about an artist.
        let found = try await extras.search(track.artist, store: store)
        #expect(found.songs.contains { $0.id == track.id } && !found.artists.isEmpty && !found.albums.isEmpty)
        let artist = try #require(track.artistId), about = try #require(await extras.biography(of: artist, store: store))
        #expect(!about.text.isEmpty && !about.text.contains("<") && !about.text.contains("Read more") && about.link?.host == "www.last.fm")
        #expect(try await !other.playlists().contains { $0.id == list.id })
        let before = store.current?.id; await store.refreshLibrary(); #expect(store.current?.id == before)
        #expect(store.songs.first { $0.id == track.id }?.starred != nil)
    }
}
private extension MusicStore {
    static func visualDemoForTests() -> MusicStore { MusicStore(deviceID: "library_test", name: "曲库测试", output: AudioOutput()) }
}
#endif
