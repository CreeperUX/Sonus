#if os(macOS)
import Foundation
import Testing
@testable import SonusCore

extension SoundTests {
@Suite(.enabled(if: ProcessInfo.processInfo.environment["SONUS_TEST_NODE"] != nil))
@MainActor struct QueueSyncTests {
    @Test func remoteMovesMirrorServerKeysWithoutTakingPlaybackOrEditingInAdvance() async throws {
        let fixture = DemoPlaybackTests()
        let (server, api) = try await fixture.demo(connect: true); defer { server.terminate() }
        let output = AudioOutput(), remoteOutput = AudioOutput(); output.volume = 0; remoteOutput.volume = 0
        let a = MusicStore(deviceID: "move_output", name: "测试 A", output: output)
        let b = MusicStore(deviceID: "move_remote", name: "测试 B", output: remoteOutput)
        defer { a.close(); b.close() }
        try await a.load { api }; try await b.load { api }
        try await fixture.until("两端上线") { a.connected && b.connected && b.devices.count == 2 }
        let songs = Array(a.songs.prefix(3)); try #require(songs.count == 3)
        let current = songs[0], dup = songs[1], other = songs[2]
        a.play(current, in: [current, dup, other, dup]); try await fixture.until("设备 A 出声") { output.isAudible && b.playing }
        b.toggle(); try await fixture.until("暂停") { !b.playing && !output.wantsPlayback }
        b.seek(7); try await fixture.until("暂停位置已同步") { abs(output.position - 7) < 0.3 && abs(b.position - 7) < 0.3 }
        b.enqueue([dup, dup]); try await fixture.until("两份手动歌曲同步") { b.queueEntries.count == 5 && b.queueEntries == a.queueEntries }
        let rows = b.queueEntries, playingKey = try #require(output.key)
        let promote = try #require(QueueMove(snapshot: rows, keys: [rows[4].id], before: rows[0].id, manual: true))
        b.move(promote)
        #expect(b.queueEntries == rows) // only an incoming server snapshot can publish the new keys
        try await fixture.until("上下文末行移至手动首位") { b.queueEntries.filter(\.manual).count == 3 && a.queueEntries == b.queueEntries }
        let promoted = b.queueEntries
        #expect(promoted[0].id != rows[4].id && promoted[0].trackID == dup.id)
        #expect(Array(promoted[1...2]) == Array(rows[0...1]))
        let demote = try #require(QueueMove(snapshot: promoted, keys: [rows[0].id], before: nil, manual: false))
        a.move(demote); #expect(a.queueEntries == promoted)
        try await fixture.until("手动项移至上下文末尾") {
            a.queueEntries == b.queueEntries && a.queueEntries.filter(\.manual).count == 2
        }
        let fresh = a.queueEntries
        #expect(fresh.map(\.trackID) == [dup.id, dup.id, dup.id, other.id, dup.id])
        #expect(fresh.prefix(2).map(\.id) == [promoted[0].id, rows[1].id])
        b.move(promote) // stale gesture, followed by a round trip as a barrier
        b.enqueue(other); try await fixture.until("并发添加保留此前全部行") { a.queueEntries.count == 6 && a.queueEntries == b.queueEntries }
        #expect(Array(a.queueEntries.suffix(3)) == Array(fresh.suffix(3)))
        #expect(a.current?.id == current.id && output.key == playingKey && abs(output.position - 7) < 0.5)
        #expect(!a.playing && b.activeDeviceID == a.deviceID && remoteOutput.key == nil)

        b.toggle(); try await fixture.until("在设备 A 从原处继续出声") { output.isAudible && output.position >= 7 && b.playing }
        let playingRows = b.queueEntries
        let liveMove = try #require(QueueMove(snapshot: playingRows, keys: [playingRows[1].id], before: playingRows[0].id, manual: true))
        b.move(liveMove)
        try await fixture.until("播放中遥控器更改手动顺序") {
            a.queueEntries.first?.id == playingRows[1].id && a.queueEntries == b.queueEntries
        }
        #expect(output.isAudible && output.key == playingKey && output.position >= 7 && remoteOutput.key == nil)
    }

    @Test func legacyMovePersistsEditedOrderWithoutRestartingAudio() async throws {
        let fixture = DemoPlaybackTests()
        let (server, api) = try await fixture.demo(connect: false); defer { server.terminate() }
        let output = AudioOutput(); output.volume = 0
        let store = MusicStore(deviceID: "move_local", name: "测试本机", output: output); defer { store.close() }
        let songs = Array(try await api.songs().prefix(3)); try #require(songs.count == 3)
        let ids = songs.map(\.id)
        try await api.saveQueue(ids: ids, current: ids[0], position: 11)
        try await store.load { api }
        try await fixture.until("本机恢复已保存的歌曲") { output.key != nil && store.queueEntries.count == 2 }
        let key = try #require(output.key), rows = store.queueEntries
        let edit = try #require(QueueMove(snapshot: rows, keys: [rows[1].id], before: rows[0].id, manual: false))
        store.move(edit)
        #expect(store.queueEntries.map(\.trackID) == [ids[2], ids[1]])
        #expect(output.key == key && !store.playing && abs(store.position - 11) < 0.1)
        await store.close()?.value
        let saved = try #require(try await api.savedQueue())
        #expect(saved.ids == [ids[0], ids[2], ids[1]] && saved.current == ids[0])
    }
}
}
#endif
