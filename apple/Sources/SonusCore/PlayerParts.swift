import Foundation

/// The sound of this device, as MusicStore needs it: AudioOutput, or a player without sound in the tests of lost connections.
@MainActor protocol SoundOutput: AnyObject {
    var onReady: () -> Void { get set }
    var onSeek: () -> Void { get set }
    var onStall: () -> Void { get set }
    var onFinish: (Bool) -> Void { get set }
    var finishedKey: String? { get }
    var finishedPosition: Double { get }
    var finishedSource: Int? { get }
    var finishedReason: AudioFailure { get }
    var key: String? { get }
    var position: Double { get }
    var duration: Double? { get }
    var source: Int? { get }
    var isAudible: Bool { get }
    var wantsPlayback: Bool { get }
    var volume: Double { get set }
    #if os(macOS)
    var outputDeviceUID: String? { get set }
    #endif
}
extension AudioOutput: SoundOutput {}

/// What is loaded into it, and what is ahead: PlaybackStreams, or a player without a network.
@MainActor protocol SongStreams: AnyObject {
    var key: String? { get }
    var song: Song? { get }
    var plan: StreamPlan? { get }
    var position: Double { get }
    var wantsPlayback: Bool { get }
    var following: Song? { get }
    var onBadge: (String) -> Void { get set }
    func configure(_ preferences: QualityPreferences, metered: Bool, downshift: Int)
    func start(_ song: Song, key: String, api: SubsonicAPI, at position: Double, play: Bool, allowAdopt: Bool)
    func expect(_ key: String, api: SubsonicAPI, at position: Double, play: Bool)
    func stop()
    func halt()
    func reopen(play: Bool)
    func rename(_ key: String)
    func setPlaying(_ play: Bool)
    func seek(_ position: Double)
    func preload(_ next: Song?)
    func retryAtOrigin(at p: Double) -> Bool
    func retryAsMP3(at p: Double) -> Bool
}
extension PlaybackStreams: SongStreams {}
