import AVFoundation
import Foundation
import Testing
@testable import SonusCore

@Test func automaticQualityOneStepASong() {
    var auto = AutoQuality()
    auto.wait(most: 3); auto.wait(most: 3); #expect(auto.lowered == 1) // however often it waits
    auto.end(); #expect(auto.lowered == 1)
    auto.begin(); auto.end(); #expect(auto.lowered == 1); auto.begin(); auto.end(); #expect(auto.lowered == 0) // two smooth ones
    auto.wait(most: 1); auto.end(); auto.begin(); auto.end()
    auto.wait(most: 1); #expect(auto.lowered == 1) // at the lowest step a song that waits is not smooth either
    auto.end(); auto.begin(); auto.end(); #expect(auto.lowered == 1)
    auto.begin(); auto.begin(); auto.end(); #expect(auto.lowered == 0) // (one skipped by hand is none of the two)
    auto.wait(most: 0); #expect(auto.lowered == 0) // a quality chosen by hand
}

@Test func whyASongStopped() {
    func wrapped(_ error: NSError) -> Error {
        NSError(domain: AVFoundationErrorDomain, code: -11800, userInfo: [NSUnderlyingErrorKey: NSError(domain: "CoreMedia", code: 1, userInfo: [NSUnderlyingErrorKey: error])])
    }
    #expect(AudioFailure.reason(of: URLError(.networkConnectionLost)) == .network)
    #expect(AudioFailure.reason(of: wrapped(NSError(domain: NSURLErrorDomain, code: NSURLErrorTimedOut))) == .network)
    #expect(AudioFailure.reason(of: wrapped(NSError(domain: NSURLErrorDomain, code: NSURLErrorBadServerResponse))) == .song)
    #expect(AudioFailure.reason(of: NSError(domain: AVFoundationErrorDomain, code: -11819)) == .output)
    #expect(AudioFailure.reason(of: NSError(domain: AVFoundationErrorDomain, code: -11821)) == .song && AudioFailure.reason(of: nil) == .song)
}

@Test func aPositionOfItsOwnIsNoReasonToSeek() throws {
    func session(ms: Int, at: Int) throws -> ConnectState {
        var model = ConnectModel(deviceID: "a")
        let session = #"{"rev":1,"activeDevice":"a","current":{"key":"q1","trackId":"s"},"playing":true,"positionMs":\#(ms),"at":\#(at),"durationMs":200000}"#
        let queue = #"{"queueRev":1,"pointer":0,"order":["s"],"manual":[]}"#
        _ = model.receive(Data(#"{"type":"welcome","version":2,"deviceId":"a","serverTime":10000,"session":\#(session),"queue":\#(queue),"devices":[]}"#.utf8))
        return try #require(model.state)
    }
    var own = OwnPosition()
    func isOwn(_ ms: Int, at: Int, now: Double) throws -> Bool { try own.holds(for: session(ms: ms, at: at), now: now) }
    #expect(try !isOwn(0, at: 5000, now: 1)) // nothing was said yet
    own.say(60_250, now: 1); own.say(60_900, now: 1.6)
    #expect(try isOwn(60_250, at: 6000, now: 4)) // the answer to the first is here, the second on its way
    #expect(try isOwn(60_250, at: 6000, now: 4.1)) // the queue changed, say
    #expect(try !isOwn(20_000, at: 6000, now: 4.2)) // a seek in the same millisecond
    #expect(try isOwn(60_900, at: 6600, now: 4.4))
    #expect(try !isOwn(60_900, at: 9000, now: 5)) // the same place, said by somebody else
    own.say(0, now: 5)
    #expect(try !isOwn(0, at: 20_000, now: 16)) // it was refused, and this is another's
    own.say(5_000, now: 20); own.forget() // said on a connection that was dead
    #expect(try !isOwn(5_000, at: 30_000, now: 21)) // and somebody moved the song to that very place

    let state = try session(ms: 60_250, at: 6000), player = SessionFollow.Player(key: "q1", phase: .playing, position: 60.5)
    #expect(SessionFollow.step(state, deviceID: "a", player: player, want: 64.25, own: true) == .adjust(seek: nil, play: true))
    #expect(SessionFollow.step(state, deviceID: "a", player: player, want: 64.25) == .adjust(seek: 64.25, play: true))
}

@Test func otherDevicesSeeANameNotAHost() {
    #expect(DeviceName.clean("书房的 Mac mini", else: "Mac") == "书房的 Mac mini")
    #expect(DeviceName.clean("Living-Room.local", else: "Mac") == "Living Room")
    #expect(DeviceName.clean("  ", else: "Mac") == "Mac" && DeviceName.clean("localhost", else: "Mac") == "Mac")
}

@MainActor struct NoticesTests {
    @Test func threeAtTheMostAndAFailureStays() async {
        let notices = Notices(sleep: { _ in try? await Task.sleep(for: .seconds(60)) })
        var tried = 0
        notices.say("连不上", .failure, action: "重试") { tried += 1 }
        notices.say("一"); notices.say("二"); notices.say("三", action: "撤销") {}
        #expect(notices.shown.map(\.text) == ["连不上", "二", "三"])
        #expect(notices.shown.map(\.duration) == [nil, 5, 12])
        notices.say("二"); #expect(notices.shown.map(\.text) == ["连不上", "三", "二"]) // the same again, not twice
        notices.act(notices.shown[0].id); #expect(tried == 1 && notices.shown.count == 2)
        notices.say(CancellationError()); notices.say(ConnectFailure(code: "stale", message: "x")); #expect(notices.shown.count == 2)
        notices.say(ConnectFailure.offline); #expect(notices.shown.last?.text == "正在重新连接服务器，稍后再试。")
        notices.clear(); #expect(notices.shown.isEmpty)
    }
    @Test func eachUndoIsItsOwn() {
        let notices = Notices(sleep: { _ in try? await Task.sleep(for: .seconds(60)) })
        var back: [Int] = []
        notices.say("已移除“同名”", action: "撤销") { back.append(1) }
        notices.say("已移除“同名”", action: "撤销") { back.append(2) }
        #expect(notices.shown.count == 2)
        for id in notices.shown.map(\.id) { notices.act(id) }
        #expect(back == [1, 2])
        notices.say("停在这里", .failure, action: "重试") {}; notices.say("停在这里", .failure, action: "重试") {}
        #expect(notices.shown.count == 1) // trying again is the same whichever is pressed
        notices.clear()
    }
    @Test func itGoesByItself() async throws {
        let notices = Notices(sleep: { _ in })
        notices.say("好了")
        let deadline = ContinuousClock.now.advanced(by: .seconds(5))
        while !notices.shown.isEmpty, ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(2)) }
        #expect(notices.shown.isEmpty)
    }
}

@MainActor struct StartTests {
    private func api(_ answer: @escaping @Sendable (String) throws -> String) throws -> SubsonicAPI {
        SubsonicAPI(login: try Login(server: "https://music.invalid", user: "demo", salt: "s", token: "t")) { request in
            let body = try answer(request.url!.deletingPathExtension().lastPathComponent)
            return (Data(#"{"subsonic-response":{\#(body)}}"#.utf8), HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!)
        }
    }
    private func store(_ defaults: UserDefaults? = nil) -> MusicStore {
        let output = AudioOutput(); output.volume = 0
        return MusicStore(deviceID: "start_test", name: "Mac", output: output, defaults: defaults)
    }

    @Test func withoutANetworkTheSignInStays() async throws {
        let store = store(), away = try api { _ in throw URLError(.notConnectedToInternet) }
        await store.restore { away }
        #expect(!store.signedIn && store.unreachable == "没有网络连接。" && store.message == nil)
        #expect(store.lastLogin?.server == "https://music.invalid" && store.lastLogin?.user == "demo")
        let there = try api { method in method == "search3" ? #""status":"ok","searchResult3":{}"# : #""status":"ok""# }
        await store.restore { there }
        #expect(store.signedIn && store.unreachable == nil)
        store.close()
    }
    /// The window was closed while the library loaded, say.
    @Test func whatWasGivenUpIsNoFailure() async throws {
        let store = store(), given = try api { _ in throw URLError(.cancelled) }
        await store.restore { given }
        #expect(!store.signedIn && store.unreachable == nil && store.message == nil)
        store.notices.say(URLError(.cancelled)); #expect(store.notices.shown.isEmpty)
        #expect(CancellationError().isCancellation && !URLError(.timedOut).isCancellation)
    }
    @Test func aRefusedSignInIsAskedForAgain() async throws {
        let store = store(), refused = try api { _ in #""status":"failed","error":{"code":40,"message":"x"}"# }
        await store.restore { refused }
        #expect(!store.signedIn && store.unreachable == nil && store.message != nil && store.lastLogin?.user == "demo")
        #expect(MusicStore.signInFailure(URLError(.cannotFindHost), server: "http://music.local:4533/x") == "连不上 music.local。检查地址和网络；服务器在外网时需要 HTTPS。")
        #expect(MusicStore.signInFailure(APIError.subsonic(40), server: "x") == "用户名或密码不正确。")
    }
    @Test func theVolumeAndTheOrderAreKept() throws {
        let name = "SonusTests-\(UUID().uuidString)", defaults = try #require(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        let first = store(defaults); #expect(first.localDevice.volume == 0.8)
        first.changeVolume(by: 1); #expect(abs(first.localDevice.volume - 0.85) < 0.001)
        first.setDeviceVolume(first.deviceID, volume: 0.4); first.setPlaybackOrder(.repeatAll)
        let second = store(defaults); #expect(second.localDevice.volume == 0.4 && second.playbackOrder == .repeatAll)
    }
}
