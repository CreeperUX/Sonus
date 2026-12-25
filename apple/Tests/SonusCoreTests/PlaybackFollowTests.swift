#if os(macOS)
import AVFoundation
import Foundation
import Testing
@testable import SonusCore

/// The player and the demo server together: what goes wrong between them only shows when both run, a connection that breaks,
/// a server that is gone, songs that cannot play. Silent, like the others of its kind.
extension SoundTests.DemoPlaybackTests {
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
    /// With what there is to know of the player when it does not come.
    private func until(_ step: String, of a: MusicStore, _ condition: () -> Bool) async throws {
        do { try await until(step, condition) } catch {
            let player = "connected \(a.connected), at \(a.output.position) of \(a.duration), audible \(a.output.isAudible), playing \(a.playing), key \(a.output.key ?? "none")"
            let ends = "alone \(a.aloneKey ?? "no"), ended \(a.ended?.key ?? "no"), unsaid \(a.unsaid.count), next \(a.streams.following?.id ?? "none"), trouble \(a.trouble?.message ?? "no")"
            let waits = "waiting \(a.waitingSince != nil), seeking \(a.isSeeking), \(a.ownPosition), notices \(a.notices.shown.map(\.text))"
            let session = a.state.map { "session \($0.revision) at \($0.position), playing \($0.playing), key \($0.key ?? "none"), its at \($0.at)" } ?? "no session"
            Issue.record("\(player); \(ends); \(waits); \(session)")
            throw error
        }
    }
    private func player(_ id: String, _ api: SubsonicAPI, sound: AVQueuePlayer? = nil) async throws -> MusicStore {
        let output = AudioOutput(player: sound); output.volume = 0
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
        // (The seek is the server's to answer: with the line cut before that, this device would stay at the song's beginning.)
        try await until("跳到结尾前，下一首已备好", of: a) { a.output.isAudible && a.output.position > songs[0].duration - 5.5 && a.streams.following?.id == songs[1].id }
        try await hook(api, "connect2/drop?device=alone_mac&hold=\(milliseconds)")
        try await until("自己接着放下一首", of: a) { !a.connected && a.current?.id == songs[1].id && a.output.isAudible }
        let source = a.output.source
        try await patiently("会话跟上来了") { a.connected && a.state?.trackID == songs[1].id && a.streams.key == a.state?.key }
        #expect(a.output.source == source && a.output.isAudible && a.playing) // the same sound, not begun again
        try await until("会话的进度是这里的") { abs((a.state?.position ?? 0) - a.output.position) < 1.5 && a.output.position > 2 }
        let room: Room = try await ask(api, "connect2")
        #expect(room.session.current?.trackId == songs[1].id && room.session.playing)
        #expect(a.unsaid.isEmpty && a.heard.current?.number == a.state?.play)
    }

    /// As soon as a song sounds it can be moved.
    @Test func aSeekRightAfterTheBeginning() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let a = try await player("early_seek_mac", api); defer { a.close() }
        try await until("连上") { a.connected }
        let songs = Array(a.songs.filter { $0.duration > 100 }.prefix(5))
        for round in 0..<40 {
            let song = songs[round % songs.count], source = a.output.source, to = round % 2 == 0 ? 60 : song.duration - 4
            a.play([song], from: .library, at: 0)
            try await until("第 \(round) 次出声", of: a) { a.output.isAudible && a.output.source != source && a.streams.song?.id == song.id }
            try await Task.sleep(for: .milliseconds(round * 13 % 50))
            a.seek(to)
            try await until("第 \(round) 次跳转", of: a) { a.output.isAudible && a.output.position >= to }
        }
    }

    /// Nor is a place lost that is sought while the song is still being loaded.
    @Test func aSeekBeforeTheBeginning() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let a = try await player("loading_seek_mac", api); defer { a.close() }
        try await until("连上") { a.connected }
        let songs = Array(a.songs.filter { $0.duration > 100 }.prefix(5))
        for round in 0..<20 {
            let song = songs[round % songs.count]
            a.play([song], from: .library, at: 0)
            try await until("第 \(round) 次载入") { a.streams.song?.id == song.id }
            try await Task.sleep(for: .milliseconds(round * 7 % 60))
            a.seek(60)
            try await until("第 \(round) 次跳转", of: a) { a.output.isAudible && a.output.position >= 60 }
        }
    }

    /// Its successor sounds already when a song is over, before the session is there: it is paused like any other, and so is the
    /// session.
    @Test func aPauseBetweenTwoSongs() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let a = try await player("between_mac", api); defer { a.close() }
        try await until("连上") { a.connected }
        let songs = Array(a.songs.filter { $0.duration > 100 }.prefix(2)); a.play(songs, from: .library, at: 0)
        try await until("出声") { a.output.isAudible }
        a.seek(songs[0].duration - 5)
        try await until("跳到结尾前，下一首已备好", of: a) { a.output.isAudible && a.output.position > songs[0].duration - 5.5 && a.streams.following?.id == songs[1].id }
        try await hook(api, "connect2/slow?device=between_mac&ms=4000")
        try await until("第一首放完，下一首在响", of: a) { a.ended != nil && a.output.key == nil && a.output.isAudible }
        a.pause()
        try await until("3 秒后在本机停下", of: a) { !a.output.isAudible && !a.playing }
        #expect(a.ended != nil && a.output.key == nil) // (the session has not answered yet)
        try await patiently("会话停在下一首") { a.state?.trackID == songs[1].id && a.state?.playing == false && a.streams.key == a.state?.key }
        try await Task.sleep(for: .seconds(1)); #expect(!a.output.isAudible && !a.playing && a.output.position < 6)
        try await hook(api, "connect2/slow?device=between_mac&ms=0")
        a.resume(); try await until("接着放") { a.output.isAudible && a.playing && a.current?.id == songs[1].id }
    }

    /// The line breaks before the server has the seek: it is done here all the same, and told when the connection is back.
    @Test func aSeekThatDidNotArriveIsDoneHere() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let a = try await player("lost_seek_mac", api); defer { a.close() }
        try await until("连上") { a.connected }
        let song = try #require(a.songs.first { $0.duration > 100 }); a.play([song], from: .library, at: 0); try await until("出声") { a.output.isAudible }
        try await hook(api, "connect2/slow?device=lost_seek_mac&ms=3000")
        a.seek(60); try await Task.sleep(for: .milliseconds(300)); #expect(a.output.position < 10)
        try await hook(api, "connect2/drop?device=lost_seek_mac&hold=5500")
        try await until("本机跳过去", of: a) { !a.connected && a.output.isAudible && a.output.position >= 60 }
        try await hook(api, "connect2/slow?device=lost_seek_mac&ms=0") // (a place that takes 3 s to arrive is 3 s old)
        try await patiently("会话也在那里") { a.connected && a.state?.playing == true && (a.state?.position ?? 0) > 60 && abs((a.state?.position ?? 0) - a.output.position) < 1.5 }
        #expect(a.output.isAudible && a.playing && !a.notices.shown.contains { $0.kind == .failure })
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

    /// The session's clock goes on while the player waits for data; told where it is afterwards, nobody takes that for a jump.
    @Test func aWaitForDataIsNoJump() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let sound = AVQueuePlayer(), a = try await player("waiting_mac", api, sound: sound); defer { a.close() }
        try await until("连上") { a.connected }
        let song = try #require(a.songs.first { $0.duration > 100 })
        a.play([song], from: .library, at: 0); try await until("出声") { a.output.isAudible }
        a.seek(60); try await until("跳到 60 秒") { a.output.isAudible && a.output.position > 60 && a.lastAudible == true && a.waitingSince == nil }
        try await Task.sleep(for: .seconds(1)) // (each answer to a report starts the player that is to play)
        sound.pause() // (what a player that ran out of data looks like from here: it is to sound and does not)
        try await until("在等") { a.waitingSince != nil }
        try await Task.sleep(for: .seconds(4))
        #expect(a.playing && a.state?.playing == true)
        let at = a.output.position, rev = a.state?.revision ?? 0
        sound.play()
        try await until("会话知道它停过") { (a.state?.revision ?? 0) > rev && a.waitingSince == nil && abs((a.state?.position ?? 0) - at) < 1.5 }
        a.enqueue(a.songs[5]); try await until("别的变化") { a.queueEntries.first?.manual == true }
        try await Task.sleep(for: .milliseconds(300))
        #expect(a.output.isAudible && a.output.position < at + 3)
    }

    /// The way to the server takes longer than what counts as a jump: the answer to one's own report is behind by that, and what
    /// somebody queues meanwhile brings the same position once more. Neither moves the player.
    @Test func itsOwnReportIsNoReasonToSeek() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let sound = AVQueuePlayer(), a = try await player("slow_mac", api, sound: sound), phone = try await player("queueing_phone", api)
        defer { a.close(); phone.close() }
        try await until("两端上线") { a.connected && phone.connected && phone.devices.count == 2 }
        let song = try #require(a.songs.first { $0.duration > 100 })
        a.play([song], from: .library, at: 0); try await until("出声") { a.output.isAudible }
        a.seek(60); try await until("跳到 60 秒") { a.output.isAudible && a.output.position > 60 && a.lastAudible == true && a.waitingSince == nil }
        try await Task.sleep(for: .seconds(1))
        try await hook(api, "connect2/slow?device=slow_mac&ms=2500")
        sound.pause(); try await until("在等") { a.waitingSince != nil }
        try await Task.sleep(for: .seconds(3))
        let at = a.output.position
        phone.enqueue(phone.songs[5]); try await until("手机加了一首") { a.queueEntries.count == 1 }
        #expect(abs(a.output.position - at) < 1)
        sound.play(); try await until("接着出声") { a.output.isAudible }
        let from = a.output.position, began = ContinuousClock.now
        try await Task.sleep(for: .seconds(7)) // (time for more than two answers)
        let passed = began.duration(to: .now).components, seconds = Double(passed.seconds) + Double(passed.attoseconds) / 1e18
        #expect(a.output.isAudible && abs(a.output.position - from - seconds) < 1)
        // Somebody else's seek is followed all the same.
        phone.seek(20); try await until("手机上拖动") { a.output.isAudible && (20..<30).contains(a.output.position) }
    }

    /// The system stopped the player (its output went), the computer goes to sleep, the chosen output is gone.
    @Test func whatTheComputerStopsIsNotSaidToPlay() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let sound = AVQueuePlayer(), a = try await player("system_mac", api, sound: sound); defer { a.close() }
        let output = try #require(a.output as? AudioOutput)
        a.isStoppedBySystem = { output.isStopped }
        try await until("连上") { a.connected }
        a.play(Array(a.songs.prefix(2)), from: .library, at: 0)
        try await until("出声") { a.output.isAudible }
        try await Task.sleep(for: .milliseconds(30)) // (the player's own word for that has arrived)
        // At once: before anybody has looked, and with the answers to this device's reports still on their way.
        sound.pause(); #expect(output.isStopped)
        try await until("说成暂停") { !a.playing && a.state?.playing == false && !a.output.wantsPlayback }
        try await Task.sleep(for: .seconds(1)); #expect(!a.output.isAudible && !a.playing && a.state?.playing == false)
        a.toggle(); try await until("接着放") { a.output.isAudible && a.playing && a.state?.playing == true }
        try await Task.sleep(for: .seconds(1))
        // Somebody queues a song in that moment.
        sound.pause(); a.enqueue(a.songs[5])
        try await until("加了一首，还是暂停") { a.queueEntries.first?.manual == true && !a.playing && a.state?.playing == false }
        try await Task.sleep(for: .seconds(1)); #expect(!a.output.isAudible && !a.playing && a.state?.playing == false)
        a.toggle(); try await until("又接着放") { a.output.isAudible && a.playing && a.state?.playing == true }

        a.systemWillSleep(); #expect(!a.playing && !a.output.wantsPlayback)
        try await until("会话也暂停") { a.state?.playing == false }
        a.systemDidWake(); #expect(!a.connected) // a new connection says how things are
        try await until("重新连上") { a.connected }
        #expect(!a.playing && !a.output.isAudible)
        a.toggle(); try await until("人按了才放") { a.output.isAudible && a.state?.playing == true }

        a.outputLost("耳机"); #expect(!a.playing && a.trouble?.gone == true && !a.output.wantsPlayback)
        #expect(a.notices.shown.contains { $0.action == "重试" && $0.text.contains("耳机") })
        try await until("会话停下") { a.state?.playing == false && a.trouble?.told == true }
        a.toggle(); try await until("再试一次") { a.output.isAudible && a.trouble == nil && a.playing }
    }

    /// Looks all the time whether the player is taken for one that the system has stopped: nobody stops it in these tests. (In the last
    /// second a song that stands still may just be over; the app waits then, too.)
    @MainActor final class Watch {
        private(set) var looks = 0, stops: [String] = []
        var step = ""
        private var looking: Task<Void, Never>?
        init(_ output: AudioOutput) {
            looking = Task { @MainActor [weak self] in
                while !Task.isCancelled {
                    self?.look(at: output)
                    try? await Task.sleep(for: .milliseconds(3))
                }
            }
        }
        private func look(at output: AudioOutput) {
            looks += 1
            if output.isStopped, output.position < (output.duration ?? .infinity) - 1 { stops.append("\(step), at \(output.position)") }
        }
        func end() { looking?.cancel() }
    }
    /// The system's stop is seen here as in the app.
    private func watched(_ id: String, _ api: SubsonicAPI) async throws -> (MusicStore, AudioOutput, Watch) {
        let a = try await player(id, api), output = try #require(a.output as? AudioOutput)
        a.isStoppedBySystem = { output.isStopped }
        return (a, output, Watch(output))
    }
    private func step(_ name: String, _ watch: Watch, of a: MusicStore, _ condition: () -> Bool) async throws {
        watch.step = name
        try await until(name, of: a, condition)
        try await Task.sleep(for: .milliseconds(700)) // (what this device says of itself is answered)
    }

    /// The start of a song, a seek, another song, the end and a pause of one's own are none of the system's: looked at all the time.
    @Test func ordinaryPlaybackIsNotTakenForAStop() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let (a, output, watch) = try await watched("ordinary_mac", api); defer { watch.end(); a.close() }
        try await until("连上") { a.connected }
        let songs = Array(a.songs.filter { $0.duration > 100 }.prefix(4))
        a.play(songs, from: .library, at: 0); try await step("出声", watch, of: a) { output.isAudible }
        for place in [60.0, 20, 80] {
            a.seek(place); try await step("跳到 \(place) 秒", watch, of: a) { output.isAudible && output.position > place && output.position < place + 10 }
        }
        a.enqueue(a.songs[5]); a.next(); try await step("下一首", watch, of: a) { output.isAudible && a.current?.id == a.songs[5].id }
        a.next(); try await step("再下一首", watch, of: a) { output.isAudible && a.current?.id == songs[1].id && a.streams.following?.id == songs[2].id }
        a.seek(songs[1].duration - 2); try await step("自己接着放下一首", watch, of: a) { output.isAudible && a.current?.id == songs[2].id }
        a.toggle(); try await step("暂停", watch, of: a) { !output.isAudible && a.state?.playing == false }
        a.toggle(); try await step("继续", watch, of: a) { output.isAudible && a.state?.playing == true }
        a.pause(); a.resume(); try await step("暂停又继续", watch, of: a) { output.isAudible && a.state?.playing == true }
        #expect(watch.looks > 100 && watch.stops.isEmpty && a.presses.stops == 0 && a.playing, "\(watch.looks) looks, \(watch.stops)")
    }

    /// Nothing follows: the songs are over, or the same one begins again and is loaded anew for that.
    @Test func theEndWithNothingBehindItIsNotTakenForAStop() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let (a, output, watch) = try await watched("last_mac", api); defer { watch.end(); a.close() }
        try await until("连上") { a.connected }
        let song = try #require(a.songs.first { $0.duration > 100 })
        a.play([song], from: .library, at: 0); try await step("出声", watch, of: a) { output.isAudible }
        a.seek(song.duration - 2); try await step("放完了", watch, of: a) { a.state?.playing == false && !a.playing && !output.isAudible }
        a.toggle(); try await step("从头再放", watch, of: a) { output.isAudible && a.state?.playing == true && output.position < 20 }
        a.setPlaybackOrder(.repeatOne); try await step("单曲循环", watch, of: a) { a.playbackOrder == .repeatOne }
        for time in 1...2 {
            let play = try #require(a.state?.play)
            a.seek(song.duration - 2)
            try await step("第 \(time) 次又从头放", watch, of: a) { (a.state?.play ?? 0) > play && output.isAudible && output.position < 20 }
        }
        #expect(watch.looks > 100 && watch.stops.isEmpty && a.presses.stops == 0 && a.playing, "\(watch.looks) looks, \(watch.stops)")
    }

    /// The same song at the same place, asked for once more while it plays, as after a network that was away for a moment.
    @Test func aStreamLoadedAnewIsNotTakenForAStop() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let (a, output, watch) = try await watched("reload_mac", api); defer { watch.end(); a.close() }
        try await until("连上") { a.connected }
        a.play(Array(a.songs.filter { $0.duration > 100 }.prefix(2)), from: .library, at: 0); try await step("出声", watch, of: a) { output.isAudible }
        a.seek(30); try await step("跳到 30 秒", watch, of: a) { output.isAudible && output.position > 30 }
        for time in 1...3 {
            let source = try #require(output.source)
            a.streams.reopen(play: true)
            try await step("第 \(time) 次重新载入", watch, of: a) { output.source != source && output.isAudible && output.position > 30 }
        }
        #expect(watch.looks > 100 && watch.stops.isEmpty && a.presses.stops == 0 && a.playing, "\(watch.looks) looks, \(watch.stops)")
    }

    @Test func aPauseGivenElsewhereWhileItWentOnByItselfHolds() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let a = try await player("went_on_mac", api), phone = try await player("pausing_phone", api)
        defer { a.close(); phone.close() }
        try await until("两端上线") { a.connected && phone.connected && phone.devices.count == 2 }
        let songs = Array(a.songs.prefix(3)); a.play(songs, from: .library, at: 0)
        try await until("出声") { a.output.isAudible }
        a.seek(songs[0].duration - 5)
        // (The seek is the server's to answer: with the line cut before that, this device would stay at the song's beginning.)
        try await until("跳到结尾前，下一首已备好", of: a) { a.output.isAudible && a.output.position > songs[0].duration - 5.5 && a.streams.following?.id == songs[1].id }
        try await hook(api, "connect2/drop?device=went_on_mac&hold=5500")
        try await until("自己接着放下一首", of: a) { !a.connected && a.current?.id == songs[1].id && a.output.isAudible }
        phone.pause(); try await until("手机上暂停") { phone.state?.playing == false }
        try await patiently("回来后停下") { a.connected && a.unsaid.isEmpty && a.state?.trackID == songs[1].id && a.state?.playing == false }
        try await until("不出声") { !a.playing && !a.output.wantsPlayback && !a.output.isAudible }
        #expect(a.current?.id == songs[1].id && phone.state?.playing == false)
        phone.resume(); try await until("手机上接着放") { a.output.isAudible && a.playing && a.current?.id == songs[1].id }
    }

    /// Nothing was loaded ahead when the last song ended: play begins it again, and the session hears of it.
    @Test func playAfterTheLastSongWhileTheConnectionIsDown() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let a = try await player("over_mac", api); defer { a.close() }
        try await until("连上") { a.connected }
        let song = a.songs[0]; a.play([song], from: .library, at: 0); try await until("出声") { a.output.isAudible }
        a.seek(song.duration - 4); try await until("快到结尾", of: a) { a.output.isAudible && a.output.position > song.duration - 4.5 }
        try await hook(api, "connect2/drop?device=over_mac&hold=9000")
        try await until("放完了") { !a.connected && a.ended != nil && !a.playing && !a.output.isAudible }
        a.toggle(); try await until("从头再放", of: a) { a.output.isAudible && a.playing && a.output.position < 5 }
        try await patiently("会话也在放") { a.connected && a.state?.playing == true && abs((a.state?.position ?? 99) - a.output.position) < 1.5 }
        #expect(a.output.isAudible && a.unsaid.isEmpty && a.state?.trackID == song.id)
    }

    /// Only the WebSocket is down: said at once, and told to the session when it is back.
    @Test func aSongThatCannotPlayWhileTheConnectionIsDown() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let a = try await player("unheard_mac", SubsonicAPI(login: api.login) { request in
            if request.url?.path.contains("ping") == true { try await Task.sleep(for: .milliseconds(700)) } // (time to cut the line)
            return try await URLSession.shared.data(for: request)
        }); defer { a.close() }
        try await until("连上") { a.connected }
        let missing = try #require(a.songs.first { $0.id == "t57" }), other = try #require(a.songs.first { $0.id == "t0" })
        a.play([missing, other], from: .library, at: 0)
        try await until("载入") { a.streams.key != nil }
        try await hook(api, "connect2/drop?device=unheard_mac&hold=5000")
        try await until("说了，可以重试") { !a.connected && a.trouble != nil && a.notices.shown.contains { $0.action == "重试" && $0.text.contains(missing.title) } }
        try await patiently("回来后跳过") { a.connected && a.current?.id == other.id && a.output.isAudible && a.unsaid.isEmpty }
    }

    @Test func onlyTheLastWishToPlayCounts() async throws {
        let (server, api) = try await demo(connect: false); defer { server.terminate() }
        let a = try await player("wishes_mac", api); defer { a.close() }
        let songs = Array(a.songs.prefix(3))
        a.play(from: .liked) { try await Task.sleep(for: .milliseconds(400)); return [songs[0]] }
        a.play([songs[1]], from: .library); a.enqueue(songs[2]) // (what is queued is no other wish)
        try await Task.sleep(for: .milliseconds(900))
        #expect(a.current?.id == songs[1].id && a.queueEntries.map(\.trackID) == [songs[2].id])
        a.play(from: .liked) { [songs[0]] }; try await until("取来就放") { a.current?.id == songs[0].id && a.isCurrent(.liked) }
        a.play(from: .library) { [] }; try await until("空的") { a.notices.shown.contains { $0.text == "这个歌单还是空的" } }
        #expect(a.current?.id == songs[0].id)
    }

    /// A song of the list has another key at each place: the one it has now is what the next step needs.
    @Test(arguments: [true, false]) func aSongIsMovedStepAfterStep(connect: Bool) async throws {
        let (server, api) = try await demo(connect: connect); defer { server.terminate() }
        let a = try await player("steps_mac", api); defer { a.close() }
        try await until("就绪") { a.connected == connect }
        a.play(Array(a.songs.prefix(5)), from: .library, at: 0); try await until("队列") { a.queueEntries.count == 4 }
        let first = a.queueEntries[0]
        let second = try #require(await a.shift(first.id, by: 1))
        let third = try #require(await a.shift(second, by: 1))
        #expect(a.queueEntries[2].id == third && a.queueEntries[2].trackID == first.trackID)
        let back = try #require(await a.shift(third, by: -1)); #expect(a.queueEntries[1].id == back)
        let top = await a.shift(a.queueEntries[0].id, by: -1), gone = await a.shift("c99:x", by: 1)
        #expect(top == nil && gone == nil && a.notices.shown.isEmpty)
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
