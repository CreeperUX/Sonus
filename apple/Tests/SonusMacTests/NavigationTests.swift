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
#endif
