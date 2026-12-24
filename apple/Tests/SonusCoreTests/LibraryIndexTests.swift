import Foundation
import Testing
@testable import SonusCore

@Test func anArtistsAlbumsNewestFirst() throws {
    let index = LibraryIndex(songs: [
        Song(id: "a", title: "a", artist: "Mira", album: "Old", albumId: "1", track: 2, artistId: "m", playCount: 1, genre: "Folk", year: 2001),
        Song(id: "b", title: "b", artist: "Mira", album: "Old", albumId: "1", track: 1, artistId: "m", genre: "Folk", year: 2001),
        Song(id: "c", title: "c", artist: "Mira", album: "New", albumId: "2", artistId: "m", genre: "Jazz", year: 2020),
        Song(id: "d", title: "d", artist: "Guest", album: "New", albumId: "2", artistId: "g", playCount: 3, genre: "Folk", year: 2020),
        Song(id: "e", title: "e", artist: "Other", album: "Else", albumId: "3", artistId: "o", genre: "Jazz")
    ])
    let mira = try #require(index.artist("m"))
    #expect(mira.albums.map(\.title) == ["New", "Old"] && mira.tracks.map(\.id) == ["c", "b", "a"])
    #expect(mira.genre == "Folk" && index.related(to: mira).map(\.id) == ["g"] && index.artist("Guest")?.id == "g")
    #expect(index.album(.server("2"))?.artist == "多位艺人" && index.album(.server("2"))?.year == 2020 && index.album(.server("9")) == nil)
    #expect(index.tracks(ofGenre: "Jazz").map(\.id) == ["c", "e"] && index.genres.map(\.name) == ["Folk", "Jazz"])
}

@Test func theWordsEveryClientHas() {
    #expect([0, 4, 5, 11, 12, 17, 18, 23].map(Words.greeting) == ["夜深了", "夜深了", "早上好", "早上好", "下午好", "下午好", "晚上好", "晚上好"])
    #expect([4800, 2100, 3600, 3576, 36060, 90, 150, 10].map(Words.length) == ["约 1 小时 20 分钟", "约 35 分钟", "约 1 小时 0 分钟", "约 1 小时 0 分钟", "约 10 小时 1 分钟", "约 2 分钟", "约 3 分钟", "约 1 分钟"])
    #expect([0, 59.9, 185, 3723].map(Words.time) == ["0:00", "0:59", "3:05", "1:02:03"])
    #expect(PlaybackOrder.default.afterShuffleButton == .shuffleTracks && PlaybackOrder.random.afterShuffleButton == .default)
    #expect(PlaybackOrder.shuffleTracks.afterRepeatButton == .repeatAll && PlaybackOrder.repeatAll.afterRepeatButton == .repeatOne && PlaybackOrder.repeatOne.afterRepeatButton == .default)
}

@Test func whatIsWrittenAboutAnArtistWithoutTheMarkup() {
    let about = ArtistBiography(markup: "Folk &amp; &quot;jazz&quot;.  <a href=\"https://www.last.fm/x\">Read more on Last.fm</a>.", link: "https://www.last.fm/x")
    #expect(about?.text == "Folk & \"jazz\"." && about?.link?.host == "www.last.fm")
    #expect(ArtistBiography(markup: " <a href='x'>Read more</a>", link: nil) == nil)
    #expect(ArtistBiography(markup: "x", link: "javascript:alert(1)")?.link == nil)
}

@Test func theLineThatIsSungAndWhoeverScrolls() {
    let lines = [5.0, 5, 10].map { LibraryLyric(seconds: $0, text: "x") }
    #expect([2, 5, 9.9, 10, 99].map { LibraryLyric.current(in: lines, at: $0) } == [nil, 1, 1, 2, 2])
    #expect(LibraryLyric.current(in: [LibraryLyric(seconds: nil, text: "x")], at: 7) == nil)
    var follow = LyricFollow(); let now = Date()
    #expect(follow.follows(at: now))
    follow.userScrolled(at: now)
    #expect(!follow.follows(at: now.addingTimeInterval(4.9)) && follow.follows(at: now.addingTimeInterval(5)))
}

@Test func aSmartPlaylistSaysSo() throws {
    let lists = try JSONDecoder().decode([LibraryPlaylist].self, from: Data(#"[{"id":"1","name":"A","owner":"me","readonly":true,"validUntil":"2026-12-23T18:45:17Z","songCount":3},{"id":"2","owner":"me","changed":"2026-01-01"}]"#.utf8))
    #expect(lists.map(\.isSmart) == [true, false] && lists[1].changed == "2026-01-01" && lists[1].name == "2")
}
