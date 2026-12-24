import Foundation

/// The times of a server's answers: ISO 8601, with a fraction of a second or without.
public enum ServerTime {
    private static let whole = ISO8601DateFormatter()
    private static let fraction: ISO8601DateFormatter = {
        let format = ISO8601DateFormatter()
        format.formatOptions.insert(.withFractionalSeconds)
        return format
    }()
    /// Nil for none, and for .NET's empty timestamp.
    public static func date(_ text: String?) -> Date? {
        guard let text, !text.hasPrefix("0001-01-01") else { return nil }
        return fraction.date(from: text) ?? whole.date(from: text)
    }
    static func text(_ date: Date) -> String { whole.string(from: date) }
}

/// What the user likes, and what of their marks changes elsewhere (rules L1 and L6).
extension MusicStore {
    /// A like under way: what the user wants by now, and since when the server has it liked (nil: not).
    struct Liking {
        var wanted: Bool
        var had: String?
        var task: Task<Void, Never>?
    }

    /// Shown at once; when the server refuses it, back as it was. A change of mind meanwhile is sent after it.
    public func setLiked(_ song: Song, _ liked: Bool) async {
        guard let api else { return }
        learn([song])
        let id = song.id
        let shown = liked ? likes[id] ?? ServerTime.text(Date()) : nil
        if let task = likings[id]?.task {
            likings[id]?.wanted = liked; likes[id] = shown
            await task.value; return
        }
        guard (likes[id] != nil) != liked else { return }
        let task = Task {
            guard let marks else { return }
            await marks.own(id) { await sendLike(id, to: api) }
        }
        likings[id] = Liking(wanted: liked, had: likes[id], task: task)
        likes[id] = shown
        await task.value
    }
    private func sendLike(_ id: String, to api: SubsonicAPI) async {
        while let liking = likings[id], (liking.had != nil) != liking.wanted {
            do {
                try await api.write(liking.wanted ? .star : .unstar, [("id", id)])
                guard api.sessionID == self.api?.sessionID else { return }
                likings[id]?.had = liking.wanted ? likes[id] ?? ServerTime.text(Date()) : nil
            } catch {
                guard api.sessionID == self.api?.sessionID else { return }
                likings[id] = nil; likes[id] = liking.had; likeChanges += 1
                notices.say(error); return
            }
        }
        likings[id] = nil; likeChanges += 1
    }

    /// The liked songs, the latest first. Those the library does not have (any more) are left out.
    public func likedSongs() -> [Song] {
        var liked: [(song: Song, since: Date)] = []
        for (id, since) in likes { if let song = byID[id] { liked.append((song: song, since: ServerTime.date(since) ?? .distantPast)) } }
        liked.sort { a, b in a.since == b.since ? a.song.id < b.song.id : a.since > b.since }
        return liked.map { $0.song }
    }

    /// Asks what the user liked and played elsewhere. A server that does not say so on its Connect lists the likes.
    public func refreshMarks() async throws {
        if hasMarks { marks?.want(); return }
        guard let api else { return }
        for _ in 0..<3 {
            let changes = likeChanges, fresh = try await api.likes()
            guard api.sessionID == self.api?.sessionID else { return }
            guard changes == likeChanges else { continue } // one of the user's own is newer than this answer
            likes = keepingOwn(fresh); return
        }
    }
    /// Likes under way stay as they are shown.
    func keepingOwn(_ fresh: [String: String]) -> [String: String] {
        var fresh = fresh
        for id in likings.keys { fresh[id] = likes[id] }
        return fresh
    }

    /// The server's word on songs whose marks changed, but for those the user is changing (`skip`).
    func apply(_ marks: [SonusMarks.Item], skip: (String) -> Bool = { _ in false }) {
        var liked = likes, news: [String: SonusMarks.Item] = [:]
        for mark in marks where !skip(mark.id) {
            liked[mark.id] = mark.starred
            if let song = byID[mark.id], mark.played != song.played || mark.playCount ?? 0 != song.playCount ?? 0 { news[mark.id] = mark }
        }
        if liked != likes { likes = liked }
        guard !news.isEmpty else { return }
        func updated(_ song: Song) -> Song {
            guard let mark = news[song.id] else { return song }
            var song = song
            song.played = mark.played; song.playCount = mark.playCount
            return song
        }
        for id in news.keys { byID[id] = byID[id].map(updated) }
        songs = songs.map(updated)
        if let song = current, let fresh = byID[song.id], fresh != song { current = fresh }
    }
    /// This app counted the play itself, and the server will not say so.
    func applyOwnPlay(_ id: String, at date: Date) {
        guard let song = byID[id] else { return }
        apply([.init(id: id, starred: likes[id], played: ServerTime.text(date), playCount: (song.playCount ?? 0) + 1)])
    }
}
