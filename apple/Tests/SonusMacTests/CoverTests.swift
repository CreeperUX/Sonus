#if os(macOS)
import CoreGraphics
import Foundation
import ImageIO
import Testing
import UniformTypeIdentifiers
@testable import SonusMac

/// Counts from any thread.
private actor Count {
    private(set) var begun = 0, givenUp = 0
    func begin() { begun += 1 }
    func giveUp() { givenUp += 1 }
}

@MainActor @Test func whatSeveralAskForAtOnceIsDoneOnce() async throws {
    let work = SharedWork<String, Int>(), count = Count()
    @Sendable func seven() async throws -> Int { await count.begin(); try await Task.sleep(for: .milliseconds(30)); return 7 }
    async let one = work.run("a", seven), two = work.run("a", seven), other = work.run("b", seven)
    #expect(try await [one, two, other] == [7, 7, 7])
    #expect(await count.begun == 2 && work.isIdle)
    _ = try await work.run("a", seven); #expect(await count.begun == 3) // (nothing is kept here)
}

/// A row that scrolls away gives up its cover, unless another row still waits for the same one.
@MainActor @Test func workIsGivenUpWithTheLastWhoWaits() async throws {
    let work = SharedWork<String, Int>(), count = Count()
    @Sendable func long() async throws -> Int {
        await count.begin()
        do { try await Task.sleep(for: .milliseconds(200)) } catch { await count.giveUp(); throw error }
        return 7
    }
    let first = Task { try await work.run("a", long) }, second = Task { try await work.run("a", long) }
    try await Task.sleep(for: .milliseconds(30))
    first.cancel()
    #expect(try await second.value == 7); #expect(await count.givenUp == 0)

    let third = Task { try await work.run("a", long) }, fourth = Task { try await work.run("a", long) }
    try await Task.sleep(for: .milliseconds(30))
    third.cancel(); fourth.cancel()
    await #expect(throws: (any Error).self) { try await third.value }
    await #expect(throws: (any Error).self) { try await fourth.value }
    #expect(await count.givenUp == 1 && work.isIdle)
}

@MainActor @Test func whatFailsIsTriedAgainByTheNext() async throws {
    let work = SharedWork<String, Int>()
    await #expect(throws: URLError.self) { try await work.run("a") { throw URLError(.timedOut) } }
    #expect(try await work.run("a") { 7 } == 7)
}

/// A row keeps a small copy of the cover, a card a larger one; neither is made larger than the file.
@Test func aCoverIsDecodedInTheSizeItIsShownIn() throws {
    func file(_ side: Int) throws -> Data {
        let context = try #require(CGContext(data: nil, width: side, height: side, bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
                                             bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue))
        context.setFillColor(CGColor(red: 1, green: 0, blue: 0, alpha: 1)); context.fill(CGRect(x: 0, y: 0, width: side, height: side))
        let data = NSMutableData(), image = try #require(context.makeImage())
        let out = try #require(CGImageDestinationCreateWithData(data, UTType.jpeg.identifier as CFString, 1, nil))
        CGImageDestinationAddImage(out, image, nil); try #require(CGImageDestinationFinalize(out))
        return data as Data
    }
    let large = try file(600)
    #expect(try CoverCache.decode(large, pixels: CoverSize.card.pixels).width == 480)
    #expect(try CoverCache.decode(large, pixels: CoverSize.row.pixels).height == 176)
    #expect(try CoverCache.decode(file(64), pixels: CoverSize.card.pixels).width == 64)
    #expect(throws: (any Error).self) { try CoverCache.decode(Data("<svg/>".utf8), pixels: 480) }
}
#endif
