#if os(macOS)
import Testing
@testable import SonusCore

extension DemoPlaybackTests {
    @Test func libraryChangesVisibleToSecondClient() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let store = MusicStore.visualDemoForTests(), other = SubsonicAPI(login: api.login)
        defer { store.close() }; try await store.load { api }
        let extras = LibraryExtras(); await extras.refresh(store: store)
        let track = try #require(store.songs.first { !extras.liked.contains($0.id) })
        await extras.toggleLike(track, store: store)
        #expect(try await other.likedIDs().contains(track.id))
        await extras.createPlaylist(name: "双端验收", song: track, store: store)
        let list = try #require(try await other.playlists().first { $0.name == "双端验收" })
        await extras.addToPlaylist(list.id, song: track, store: store)
        #expect(try await other.playlistSongs(list.id).map(\.id) == [track.id,track.id])
        await extras.removeFromPlaylist(list.id, at: 1, store: store)
        await extras.renamePlaylist(list.id, name: "更新后的歌单", store: store)
        #expect(try await other.playlistSongs(list.id).count == 1)
        #expect(try await other.playlists().first { $0.id == list.id }?.name == "更新后的歌单")
        await extras.deletePlaylist(list.id, store: store)
        #expect(try await !other.playlists().contains { $0.id == list.id })
        let before = store.current?.id; await store.refreshLibrary(); #expect(store.current?.id == before)
        #expect(store.songs.first { $0.id == track.id }?.starred != nil)
    }
}
private extension MusicStore {
    static func visualDemoForTests() -> MusicStore { MusicStore(deviceID: "library_test", name: "曲库测试", output: AudioOutput()) }
}
#endif
