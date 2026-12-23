import Foundation
import Testing
@testable import SonusCore

@Test func verificationPageStaysWithChosenServer() throws {
    let base = try Login.address("https://music.example:8443/music")
    #expect(try BrowserAuthorization.approvalURL("/music/#/device?code=ABCD", server: base).absoluteString == "https://music.example:8443/music/#/device?code=ABCD")
    for path in ["//elsewhere.example/login", "http://music.example:8443", "https://music.example", "javascript:alert(1)"] {
        #expect(throws: BrowserAuthorization.Failure.self) { try BrowserAuthorization.approvalURL(path, server: base) }
    }
}

#if os(macOS)
extension SoundTests.DemoPlaybackTests {
    @Test func browserApprovalAndRevocation() async throws {
        let (server, api) = try await demo(connect: true); defer { server.terminate() }
        let start = try await BrowserAuthorization.start(server: api.login.server)
        var approve = URLComponents(url: try #require(URL(string: api.login.server + "/__test/device")), resolvingAgainstBaseURL: false)!
        approve.queryItems = [URLQueryItem(name:"code",value:start.userCode),URLQueryItem(name:"decide",value:"allow")]
        _ = try await URLSession.shared.data(from: try #require(approve.url))
        let login = try await start.wait(), keyAPI = SubsonicAPI(login: login)
        #expect(login.apiKey != nil && login.user == "demo")
        #expect(try JSONDecoder().decode(Login.self, from: JSONEncoder().encode(login)).apiKey == login.apiKey)
        #expect(try await keyAPI.songs().count == 293)
        await BrowserAuthorization.revoke(login)
        await #expect(throws: (any Error).self) { try await keyAPI.songs() }
    }
}
#endif
