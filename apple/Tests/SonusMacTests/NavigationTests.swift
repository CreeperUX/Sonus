#if os(macOS)
import Testing
import SonusCore
@testable import SonusMac

@Test func desktopSearchDoesNotFillBackHistory() {
    var history = DesktopShellHistory()
    history.visit(.album(.server("album-a"))); history.visit(.search("")); history.visit(.search("Mi")); history.visit(.search("Mira"))
    history.back(); #expect(history.route == .album(.server("album-a")))
    history.forward(); #expect(history.route == .search("Mira"))
    history.back(); history.visit(.playlists); #expect(!history.canGoForward)
}

@Test func albumContextUsesDiscThenTrackOrder() {
    let songs = [("three",2,1), ("two",1,2), ("one",1,1)].map { key,disc,track in
        Song(id: key, title: key, artist: "Mira", album: "Orbit", albumId: "al1", track: track, discNumber: disc)
    }
    let index = LibraryIndex(songs: songs)
    #expect(index.albums.first?.tracks.map(\.id) == ["one","two","three"])
    #expect(index.artists.count == 1 && index.artists.first?.tracks.count == 3)
    #expect(index.recent.isEmpty && index.topArtists.isEmpty)
}

@Test func lyricsAreAPageToGoBackFrom() {
    var history = DesktopShellHistory()
    history.visit(.genre("Folk")); history.visit(.lyrics); history.visit(.lyrics)
    history.back(); #expect(history.route == .genre("Folk"))
}

/// The page takes the colour of its cover, no brighter than 120 of 255 (rule V2).
@Test func aCoversColour() throws {
    func pixels(_ red: UInt8, _ green: UInt8, _ blue: UInt8, _ alpha: UInt8 = 255) -> [UInt8] { (0..<144).flatMap { _ in [red, green, blue, alpha] } }
    let white = try #require(CoverCache.tint(pixels(255, 255, 255)))
    #expect(abs(white.redComponent - 120.0 / 255) < 0.001 && white.redComponent == white.blueComponent)
    let dark = try #require(CoverCache.tint(pixels(40, 20, 10)))
    #expect(abs(dark.redComponent * 255 - 40) < 0.01 && abs(dark.blueComponent * 255 - 10) < 0.01)
    let half = try #require(CoverCache.tint(pixels(20, 10, 5, 128))) // premultiplied
    #expect(abs(half.redComponent * 255 - 20.0 / 128 * 255) < 0.01)
    #expect(CoverCache.tint(pixels(0, 0, 0, 0)) == nil)
}

@Test func whatSongsComeFromHasTheNamesOfTheOtherClients() {
    let song = Song(id: "1", title: "1", artist: "Mira", album: "Orbit", albumId: "al1", artistId: "m"), index = LibraryIndex(songs: [song])
    #expect(DesktopItem(index.albums[0]).context.isSame(as: PlaybackContext(kind: "album", id: "al1", label: "")))
    #expect(DesktopItem(index.albums[0]).artistID == "m" && DesktopItem(index.artists[0]).context.kind == "artist")
    #expect(DesktopItem(LibraryPlaylist(id: "p", name: "Mix", owner: "me", songCount: 2, isSmart: true)).subtitle == "智能歌单 · me")
    #expect(DesktopItem.liked(count: 1).context.isSame(as: .liked) && DesktopItem.library([song]).context.isSame(as: .library))
}
#endif
