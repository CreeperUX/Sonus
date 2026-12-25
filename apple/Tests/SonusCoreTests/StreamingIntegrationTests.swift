#if os(macOS)
import Foundation
import Testing
@testable import SonusCore

extension SoundTests.DemoPlaybackTests {
    private struct MediaEvent: Decodable {
        let op: String; let id, fmt, method, tier, range, validator, mirror: String?; let offset, code: Int?
    }
    private struct Fixture {
        let process: Process, origin: URL, store: MusicStore, output: AudioOutput
        func events() async throws -> [MediaEvent] {
            let (data, _) = try await URLSession.shared.data(from: origin.appendingPathComponent("events"))
            return try JSONDecoder().decode([MediaEvent].self, from: data)
        }
        @MainActor func close() { store.close(); process.terminate() }
    }
    private func fixture(_ mode: String) async throws -> Fixture {
        let script = URL(fileURLWithPath:#filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent("tools/rendition-fixture.mjs")
        let p = Process(), pipe = Pipe()
        p.executableURL = URL(fileURLWithPath:try #require(ProcessInfo.processInfo.environment["SONUS_TEST_NODE"]))
        p.arguments = [script.path,mode]; p.standardOutput = pipe; try p.run()
        do {
            let port = try #require(String(data:pipe.fileHandleForReading.availableData,encoding:.utf8).flatMap { UInt16($0.trimmingCharacters(in:.whitespacesAndNewlines)) })
            let base = URL(string:"http://127.0.0.1:\(port)")!, out = AudioOutput(); out.volume = 0
            let store = MusicStore(deviceID:"test_playback",name:"验收设备",output:out)
            try await store.load { try await SubsonicAPI.signIn(server:base.absoluteString,user:"demo",password:"demo") }
            return Fixture(process:p,origin:base,store:store,output:out)
        } catch { p.terminate(); throw error }
    }
    @Test func losslessToMeteredTierPreload() async throws {
        let f = try await fixture("normal"); defer { f.close() }
        let s = f.store, a = try #require(s.songs.first), watch = Watch(f.output); defer { watch.end() }
        s.play(a,in:s.songs)
        try await until("FLAC 带强 ETag 开始解码播放") { f.output.isAudible && s.qualityBadge.contains("无损") }
        s.setQuality(.init(wifi:.high,loudnessLevel:.normal,loudnessMode:.track)); #expect(s.current?.id == a.id)
        try await until("下一首按新音质衔接") { s.current?.id == "second" && f.output.isAudible && !s.qualityBadge.isEmpty }
        let log = try await f.events()
        #expect(log.contains { $0.fmt == "flac" && $0.code == 206 && $0.validator == "\"first-v1-flac\"" })
        #expect(log.contains { $0.id == "second" && $0.fmt == "opus" && $0.tier == "high" && $0.method == "GET" })
        // 较早的系统不能解 Ogg 时必须实际收到 MP3，不能继续挂 Opus 徽标。
        if s.qualityBadge.contains("MP3") { #expect(log.contains { $0.id == "second" && $0.fmt == "mp3" && $0.tier == "" && $0.method == "GET" }) }
        else { #expect(s.qualityBadge.contains("Opus")) }
        print("实际播放：第一首 FLAC；下一首 \(s.qualityBadge)。")
        #expect(f.output.volume == 0)
        #expect(watch.stops.isEmpty, "换音质不是系统停的：\(watch.stops)")
    }
    @Test func newRepresentationRestartsBeforeDecodingOldBytes() async throws {
        let f = try await fixture("changed"); defer { f.close() }
        let song = try #require(f.store.songs.last); f.store.play(song,in:[song]); f.store.seek(2)
        try await until("新版 FLAC 从目标位置播放") { f.output.isAudible && f.output.position >= 1.9 && f.store.qualityBadge.contains("无损") }
        let log = try await f.events()
        #expect(log.contains { $0.code == 200 && $0.validator == "\"second-v1-flac\"" })
        #expect(log.contains { $0.code == 206 && $0.validator == "\"second-v2-flac\"" })
        #expect(!log.contains { $0.fmt == "mp3" })
    }
    @Test(arguments: ["live", "live-chunked"]) func liveTranscodeReopensAtAbsoluteSeek(_ mode: String) async throws {
        let f = try await fixture(mode); defer { f.close() }
        let watch = Watch(f.output); defer { watch.end() }
        let song = try #require(f.store.songs.first); f.store.play(song,in:[song])
        try await until("实时转码开始") { f.output.isAudible }
        f.store.seek(9)
        try await until("新转码流从九秒继续播放") { f.output.isAudible && f.output.position >= 9 && f.output.position < 12 }
        let log = try await f.events()
        let trace = log.filter { $0.op == "stream" }.map { ($0.method ?? "") + ":" + ($0.tier ?? "") + "@" + String($0.offset ?? -1) }
        #expect(log.contains { $0.method == "GET" && $0.offset == 9 }, "\(trace)")
        #expect(watch.stops.isEmpty, "重新载入不是系统停的：\(watch.stops)")
        #expect(f.store.qualityBadge.contains("MP3"))
    }
    @Test func connectAdvancesNaturalEndOnce() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let audio = AudioOutput(), remote = AudioOutput(); audio.volume = 0; remote.volume = 0
        let a = MusicStore(deviceID:"transition_mac",name:"播放",output:audio), b = MusicStore(deviceID:"transition_remote",name:"遥控",output:remote)
        defer { a.close(); b.close() }
        try await a.load { api }; try await b.load { api }; try await until("两端已连接") { a.connected && b.connected }
        let songs = Array(a.songs.filter { $0.duration > 30 }.prefix(2)); try #require(songs.count == 2)
        a.play(songs[0], in:songs); try await until("前曲出声") { audio.isAudible && b.current?.id == songs[0].id }
        let oldKey = audio.key; b.seek(songs[0].duration - 1.2)
        try await until("服务端随自然结束仅推进一次，两端显示同一首") {
            a.current?.id == songs[1].id && b.current?.id == songs[1].id && audio.key != nil && audio.key != oldKey && audio.isAudible && remote.key == nil
        }
        #expect(a.queueEntries.isEmpty && b.queueEntries.isEmpty)
    }
    @Test func mirrorProbeFailureKeepsOriginalTierAndPosition() async throws {
        let f = try await fixture("mirror-expired"); defer { f.close() }
        let song = try #require(f.store.songs.last)
        f.store.play(song,in:[song]); f.store.seek(2)
        try await until("镜像拒绝后原站继续无损播放") { f.output.isAudible && f.output.position >= 1.9 && f.store.qualityBadge.contains("无损") }
        let events = try await f.events()
        #expect(events.filter { $0.op == "route" && $0.mirror == "1" }.count == 1)
        #expect(events.contains { $0.op == "route" && $0.mirror == "0" && $0.method == "GET" })
        #expect(!events.contains { $0.fmt == "mp3" })
    }
    @Test func unreadableRenditionRetriesAsMP3() async throws {
        let f = try await fixture("broken"); defer { f.close() }
        let song = try #require(f.store.songs.last); f.store.setQuality(.init(wifi:.high)); f.store.play(song,in:[song])
        try await until("坏播放版兼容重试") { f.output.isAudible && f.store.qualityBadge.contains("MP3") }
        let log = try await f.events(); #expect(log.contains { $0.tier == "high" && $0.method == "GET" }); #expect(log.contains { $0.fmt == "mp3" && $0.method == "GET" })
    }
}
#endif
