#if os(macOS)
import Foundation
import Testing
@testable import SonusCore

extension SoundTests {
@Suite(.enabled(if: ProcessInfo.processInfo.environment["SONUS_TEST_NODE"] != nil))
@MainActor struct PlaybackControlTests {
    @Test func remoteQueueModeAndVolumeReachTheirActualTargets() async throws {
        let fixture = DemoPlaybackTests()
        let (server, api) = try await fixture.demo(connect: true); defer { server.terminate() }
        let audioA = AudioOutput(), audioB = AudioOutput(); audioA.volume = 0; audioB.volume = 0
        let a = MusicStore(deviceID: "volume_mac_a", name: "工作室", output: audioA)
        let b = MusicStore(deviceID: "volume_mac_b", name: "客厅", output: audioB)
        defer { a.close(); b.close() }
        try await a.load { api }; try await b.load { api }
        try await fixture.until("设备上线") { b.connected && b.devices.count == 2 }
        let songs = Array(a.songs.prefix(6)), first = try #require(songs.first)
        a.play(first, in: songs)
        try await fixture.until("远程可以控制工作室") { b.outputDevice.id == a.deviceID && audioA.isAudible }
        b.setDeviceVolume(b.outputDevice.id, volume: 0.39, muted: true)
        try await fixture.until("保留远程静音前的音量") { b.outputDevice.muted && abs(b.outputDevice.volume - 0.39) < 0.001 }
        #expect(audioA.volume == 0 && !b.localDevice.muted && audioB.volume == 0 && audioB.key == nil)
        b.toggle(); try await fixture.until("暂停") { !a.playing && !audioA.wantsPlayback }
        b.setDeviceVolume(a.deviceID, muted: false)
        try await fixture.until("取消静音只改变出声设备") { !b.outputDevice.muted && abs(audioA.volume - 0.39) < 0.001 }
        b.setDeviceVolume(a.deviceID, volume: 0)
        try await fixture.until("静音输出用于后续播放测试") { audioA.volume == 0 }
        b.setPlaybackOrder(.repeatOne); try await fixture.until("同步单曲循环") { a.playbackOrder == .repeatOne }
        b.setStopAfterCurrent(true); try await fixture.until("同步播完本曲后停止") { a.stopAfterCurrent }
        b.enqueue([songs[3], songs[3]])
        try await fixture.until("两份歌曲具有不同入队记录") { b.queueEntries.prefix(2).allSatisfy(\.manual) && b.queueEntries.count >= 2 }
        let rows = Array(b.queueEntries.prefix(2)); #expect(rows[0].id != rows[1].id)
        b.remove(rows[1]); try await fixture.until("只移除第二份") { a.queueEntries.filter(\.manual) == [rows[0]] }
        b.jump(to: rows[0]); try await fixture.until("跳转后仍由原设备出声") { audioA.isAudible && b.current?.id == songs[3].id && audioB.key == nil }
        a.close(); try await fixture.until("原设备主动断开，显示上次设备") { b.activeDeviceID == nil && b.lastDeviceName == "工作室" && !b.playing }
        struct CloseFrame: Decodable { let deviceId: String; let explicit: Bool }
        let url = try #require(URL(string: api.login.server + "/__test/connect2/last-close"))
        let (data, _) = try await URLSession.shared.data(from: url)
        let close = try JSONDecoder().decode(CloseFrame.self, from: data)
        #expect(close.deviceId == a.deviceID && close.explicit)
        b.toggle(); try await fixture.until("正常关闭后另一端可以直接接手") { b.activeDeviceID == b.deviceID && audioB.isAudible }
    }
}
}
#endif
