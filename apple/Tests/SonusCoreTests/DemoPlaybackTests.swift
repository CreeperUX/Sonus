#if os(macOS)
import Foundation
import Testing
@testable import SonusCore

extension SoundTests {
// 设置 SONUS_TEST_NODE 为 Node 可执行文件的绝对路径即可运行。只启动本地的临时演示服务器，不访问钥匙串。
@Suite(.enabled(if: ProcessInfo.processInfo.environment["SONUS_TEST_NODE"] != nil))
@MainActor struct DemoPlaybackTests {
    enum Failure: Error { case startup, timeout(String) }
    func until(_ step: String, _ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now.advanced(by: .seconds(12))
        while !condition() {
            guard ContinuousClock.now < deadline else { throw Failure.timeout(step) }
            try await Task.sleep(for: .milliseconds(50))
        }
    }
    func demo(connect: Bool) async throws -> (Process, SubsonicAPI) {
        let server = Process(), port = Int.random(in: 20000...59000)
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        server.executableURL = URL(fileURLWithPath: try #require(ProcessInfo.processInfo.environment["SONUS_TEST_NODE"]))
        server.arguments = [root.appendingPathComponent("tools/demo-server/demo-server.mjs").path, String(port), "--page-cap=73"]
        var env = ProcessInfo.processInfo.environment; env["SONUS_DEMO_CONNECT"] = connect ? "2" : "1"; env.removeValue(forKey: "SONUS_DEMO_CONNECT_STORE"); server.environment = env
        let log = Pipe(); server.standardOutput = log
        try server.run()
        // 演示服务仅在监听成功后写首行，端口冲突退出时读到 EOF。
        guard !log.fileHandleForReading.availableData.isEmpty, server.isRunning else { throw Failure.startup }
        do { return (server, try await SubsonicAPI.signIn(server: "http://127.0.0.1:\(port)", user: "demo", password: "demo")) }
        catch { server.terminate(); throw error }
    }
    @Test func transferWhilePlaying() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let audioA = AudioOutput(), audioB = AudioOutput(); audioA.volume = 0; audioB.volume = 0
        let a = MusicStore(deviceID: "demo_mac_a", name: "书房", output: audioA)
        let b = MusicStore(deviceID: "demo_mac_b", name: "客厅", output: audioB)
        defer { a.close(); b.close() }
        try await a.load { api }; try await b.load { api }
        try await until("两端上线") { a.connected && b.connected && a.devices.count == 2 }
        #expect(a.songs.count == 293)
        let song = try #require(a.songs.first { $0.duration > 60 }); a.play(song, in: a.songs)
        try await until("第一台实际播放") { audioA.isAudible && b.current?.id == song.id && audioB.key == nil }
        b.seek(16)
        try await until("遥控进度") { audioA.position >= 15 && audioA.isAudible }
        b.transfer(to: "demo_mac_b")
        try await until("第二台从原处出声，第一台释放音频") {
            audioA.key == nil && audioB.isAudible && audioB.position >= 15 && a.activeDeviceName == "客厅"
        }
        a.toggle(); try await until("两端同步暂停") { !b.playing && !audioB.wantsPlayback }
        let next = try #require(b.songs.last); a.enqueue(next)
        try await until("手动加入优先") { b.upcoming.first?.id == next.id }
    }
    @Test func resumeWithoutConnectV2() async throws {
        let (server, api) = try await demo(connect: false); defer { server.terminate() }
        let audio = AudioOutput(); audio.volume = 0
        let a = MusicStore(deviceID: "demo_legacy", name: "Mac", output: audio); defer { a.close() }
        let library = try await api.songs(), song = try #require(library.first { $0.duration > 60 })
        try await api.saveQueue(ids: [song.id], current: song.id, position: 12.5)
        try await a.load { api }
        #expect(!a.connected && !a.playing && a.current?.id == song.id)
        #expect(abs(a.position - 12.5) < 0.1)
        a.toggle(); try await until("恢复本地播放") { audio.isAudible && audio.position >= 12 }
        a.previous(); try await until("超过三秒的上一首回到本曲开头") { audio.position < 3 }
        a.seek(24); a.toggle(); await a.close()?.value
        let stored = try #require(try await api.savedQueue())
        #expect(stored.current == song.id && abs(stored.position - 24) < 1)
    }
}
}
#endif
