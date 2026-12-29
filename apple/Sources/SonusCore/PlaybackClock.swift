import Combine

/// Where the song is, in seconds. Not one of what MusicStore publishes: it changes twice a second while something plays, and
/// whatever watches the store for the song, the queue or the devices would be made anew each time. Only what shows the position
/// watches this.
@MainActor public final class PlaybackClock: ObservableObject {
    @Published public internal(set) var position = 0.0
}
