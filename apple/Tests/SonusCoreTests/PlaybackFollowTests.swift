#if os(macOS)
import Foundation
import Testing
@testable import SonusCore

/// The player and the demo server together: what goes wrong between them only shows when both run, a connection that breaks,
/// a server that is gone, songs that cannot play. Silent, like the others of its kind.
extension DemoPlaybackTests {
    private struct Log: Decodable {
        struct Scrobble: Decodable { let id: String; let submission: Bool }
        let scrobbles: [Scrobble]
    }
    private struct Room: Decodable {
        struct Session: Decodable {
            struct Current: Decodable { let trackId: String }
            let current: Current?, playing: Bool, positionMs: Double
        }
        let session: Session
    }
    private func ask<T: Decodable>(_ api: SubsonicAPI, _ hook: String) async throws -> T {
        let url = try #require(URL(string: api.login.server + "/__test/" + hook))
        return try JSONDecoder().decode(T.self, from: try await URLSession.shared.data(from: url).0)
    }
    private struct Anything: Decodable {}
    private func hook(_ api: SubsonicAPI, _ hook: String) async throws { let _: Anything = try await ask(api, hook) }
    private func patiently(_ step: String, _ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now.advanced(by: .seconds(35))
        while !condition() {
            guard ContinuousClock.now < deadline else { throw Failure.timeout(step) }
            try await Task.sleep(for: .milliseconds(50))
        }
    }
    private func player(_ id: String, _ api: SubsonicAPI) async throws -> MusicStore {
        let output = AudioOutput(); output.volume = 0
        let store = MusicStore(deviceID: id, name: id, output: output)
        try await store.load { api }
        return store
    }

    @Test func aBrokenConnectionDoesNotTakeThePlayerBack() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let a = try await player("broken_mac", api); defer { a.close() }
        try await until("连上") { a.connected }
        a.play(Array(a.songs.prefix(3)), from: .library, at: 1)
        try await until("出声") { a.output.isAudible && a.state?.play != nil }
        a.seek(100); try await until("跳到 100 秒") { a.output.isAudible && a.output.position > 100 }
        try await hook(api, "connect2/drop?device=broken_mac&hold=2500")
        try await until("断线") { !a.connected }
        #expect(a.isOnItsOwn)
        a.pause(); #expect(!a.playing) // its own audio does as it is told all the same
        try await until("本机暂停") { !a.output.isAudible }
        a.seek(130)
        try await until("回来") { a.connected }
        try await until("会话知道暂停在哪里") { a.state?.playing == false && abs((a.state?.position ?? 0) - 130) < 1.5 }
        #expect(!a.playing && abs(a.output.position - 130) < 1)
        a.resume(); try await until("接着放") { a.output.isAudible && a.playing && a.output.position > 130 }
    }

    /// Back while the server still waits for it, and after that, when `resume` takes playback up again.
    @Test(arguments: [5_500, 12_000]) func onToTheNextSongWhileTheConnectionIsDown(milliseconds: Int) async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let a = try await player("alone_mac", api); defer { a.close() }
        try await until("连上") { a.connected }
        let songs = Array(a.songs.prefix(3)); try #require(songs.count == 3)
        a.play(songs, from: .library, at: 0)
        try await until("出声") { a.output.isAudible }
        a.seek(songs[0].duration - 5)
        try await until("下一首已备好") { a.output.isAudible && a.streams.following?.id == songs[1].id }
        try await hook(api, "connect2/drop?device=alone_mac&hold=\(milliseconds)")
        try await until("自己接着放下一首") { !a.connected && a.current?.id == songs[1].id && a.output.isAudible }
        let source = a.output.source
        try await patiently("会话跟上来了") { a.connected && a.state?.trackID == songs[1].id && a.streams.key == a.state?.key }
        #expect(a.output.source == source && a.output.isAudible && a.playing) // the same sound, not begun again
        try await until("会话的进度是这里的") { abs((a.state?.position ?? 0) - a.output.position) < 1.5 && a.output.position > 2 }
        let room: Room = try await ask(api, "connect2")
        #expect(room.session.current?.trackId == songs[1].id && room.session.playing)
        #expect(a.unsaid.isEmpty && a.heard.current?.number == a.state?.play)
    }

    @Test(arguments: [true, false]) func aServerThatIsGoneIsNoSongThatCannotPlay(connect: Bool) async throws {
        let (server, api) = try await demo(connect: connect); defer { server.terminate() }
        let a = try await player("gone_mac", api); defer { a.close() }
        try await until("就绪") { a.connected == connect }
        let songs = Array(a.songs.prefix(3)); a.play(songs, from: .library, at: 0)
        try await until("出声") { a.output.isAudible }
        try await hook(api, "offline?on=1&sockets=keep")
        a.next()
        try await patiently("停在下一首，不再往下跳") { a.trouble != nil }
        #expect(a.trouble?.gone == true && !a.playing && a.current?.id == songs[1].id)
        #expect(a.notices.shown.contains { $0.action == "重试" && $0.duration == nil && $0.text.contains(songs[1].title) })
        if connect { try await until("会话也停下") { a.state?.playing == false && a.trouble?.told == true } }
        // Moved meanwhile, it goes on from there.
        a.seek(30); try await until("换了位置") { abs(a.position - 30) < 1 && (!connect || abs((a.state?.position ?? 0) - 30) < 1) }
        try await hook(api, "offline?on=0")
        a.toggle()
        try await patiently("从那里接着放") { a.output.isAudible && a.trouble == nil && a.output.position > 29.5 }
        #expect(a.current?.id == songs[1].id && !a.notices.shown.contains { $0.action == "重试" })
        if connect { try await until("会话知道") { a.state?.playing == true && abs((a.state?.position ?? 0) - a.output.position) < 1.5 } }
    }

    @Test(arguments: [true, false]) func aMissingFileIsSkippedAndSaid(connect: Bool) async throws {
        let (server, api) = try await demo(connect: connect); defer { server.terminate() }
        let a = try await player("skip_mac", api); defer { a.close() }
        try await until("就绪") { a.connected == connect }
        let missing = try #require(a.songs.first { $0.id == "t57" }), other = try #require(a.songs.first { $0.id == "t0" })
        a.play([missing, other], from: .library, at: 0)
        try await patiently("跳到下一首") { a.current?.id == other.id && a.output.isAudible }
        #expect(a.notices.shown.contains { $0.text.contains("无法播放“\(missing.title)”") && $0.kind == .warning })
        // Alone, there is nothing after it.
        a.play([missing], from: .library, at: 0)
        try await patiently("停下") { a.current?.id == missing.id && !a.playing && (a.state?.playing ?? false) == false && !a.output.isAudible && a.notices.shown.contains { $0.text.contains("后面没有歌曲了") } }
    }

    @Test func aSongAddedSinceTheLibraryWasReadPlays() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let a = try await player("old_library", SubsonicAPI(login: api.login) { request in
            let (data, response) = try await URLSession.shared.data(for: request)
            guard request.url?.path.hasSuffix("search3.view") == true else { return (data, response) }
            return (Data(String(decoding: data, as: UTF8.self).replacingOccurrences(of: "\"id\":\"t0\"", with: "\"id\":\"x0\"").utf8), response)
        })
        let b = try await player("new_library", api)
        defer { a.close(); b.close() }
        try await until("两端上线") { a.connected && b.connected && b.devices.count == 2 }
        let old = try #require(a.songs.first { $0.id == "t1" }); a.play([old], from: .library, at: 0)
        try await until("旧歌出声") { a.output.isAudible }
        let new = try #require(b.songs.first { $0.id == "t0" }); #expect(a.byID["t0"] == nil)
        b.play([new], from: .library, at: 0)
        try await until("新歌在原来的设备上出声") { a.output.isAudible && a.streams.song?.id == "t0" && a.current?.title == new.title && b.output.key == nil }
    }

    @Test func aPageKnowsWhatPlaysAndTheCopyThatWasPicked() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let a = try await player("pages_mac", api); defer { a.close() }
        try await until("连上") { a.connected }
        let songs = Array(a.songs.prefix(3)), list = PlaybackContext(kind: "playlist", id: "p", label: "两次")
        a.play([songs[0], songs[1], songs[0], songs[2]], from: list, at: 2)
        try await until("从第二份开始") { a.isCurrent(list) && a.output.isAudible }
        #expect(a.queueEntries.map(\.trackID) == [songs[2].id] && a.contextLabel == "两次")
        a.toggle([songs[0]], from: list); try await until("同一页的播放键是暂停") { !a.playing && a.isCurrent(list) }
        a.setPlaybackOrder(.shuffleTracks); try await until("随机") { a.playbackOrder == .shuffleTracks }
        a.setPlaybackOrder(.shuffleAlbums); try await until("按专辑") { a.playbackOrder == .shuffleAlbums }
        a.setPlaybackOrder(.default); try await until("回到自己的次序") { a.playbackOrder == .default && a.queueEntries.map(\.trackID) == [songs[2].id] }
        // The page's shuffle button sets the order, and plays.
        let other = PlaybackContext(kind: "album", id: "x", label: "另一张")
        a.play(songs, from: other, shuffle: true)
        try await until("随机并播放") { a.playbackOrder == .shuffleTracks && a.playing && a.isCurrent(other) && a.queueEntries.count == 2 }
        a.enqueue(songs[1]); try await until("服务器答应后才说") { a.notices.shown.contains { $0.text == "已加入播放队列" } && a.queueEntries.first?.manual == true }
        a.clearQueue(manual: true); try await until("清除") { a.queueEntries.allSatisfy { !$0.manual } && a.notices.shown.contains { $0.action == "撤销" } }
        let undo = try #require(a.notices.shown.first { $0.action == "撤销" }); a.notices.act(undo.id)
        try await until("撤销") { a.queueEntries.first?.manual == true }
        a.clearQueue(manual: false); try await until("清除列表剩下的") { a.queueEntries.allSatisfy(\.manual) }
        let log: Log = try await ask(api, "log")
        #expect(log.scrobbles.allSatisfy { !$0.submission }) // the server counts
    }

    @Test func nothingLoadedPlaysTheLikedSongs() async throws {
        let (server, api) = try await demo(connect: false); defer { server.terminate() }
        let a = try await player("liked_mac", api); defer { a.close() }
        let liked = a.likedSongs(); try #require(liked.count > 1)
        let since: [String] = liked.map { a.likes[$0.id] ?? "" }, latestFirst: [String] = since.sorted(by: >)
        #expect(since == latestFirst)
        a.toggle(); try await until("我喜欢的音乐") { a.output.isAudible && a.current?.id == liked[0].id && a.isCurrent(.liked) }
        a.next(); #expect(a.current?.id == liked[1].id)
        a.setPlaybackOrder(.shuffleTracks); #expect(a.playbackOrder == .shuffleTracks && a.current?.id == liked[1].id)
    }
}
#endif
