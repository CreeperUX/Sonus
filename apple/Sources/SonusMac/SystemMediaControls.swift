#if os(macOS)
import AppKit
import Combine
import MediaPlayer
import SonusCore

/// 系统媒体键和控制中心走与窗口按钮相同的队列/Connect 命令，不另起播放器。
@MainActor final class SystemMediaControls {
    private var subscriptions = Set<AnyCancellable>()
    private let store: MusicStore
    private var targets: [(MPRemoteCommand, Any)] = []
    private var coverTask: Task<Void,Never>?
    private var coverID: String?, art: MPMediaItemArtwork?
    private var lastPosition = -1.0, lastPlaying = false, lastID: String?

    init(_ store: MusicStore) {
        self.store = store
        let remote = MPRemoteCommandCenter.shared()
        listen(remote.togglePlayPauseCommand) { $0.toggle() }
        // (Whatever is shown: a press before this one may not have its answer yet, and the last one counts.)
        listen(remote.playCommand) { $0.resume() }
        listen(remote.pauseCommand) { $0.pause() }
        listen(remote.nextTrackCommand) { $0.next() }; listen(remote.previousTrackCommand) { $0.previous() }
        let seek = remote.changePlaybackPositionCommand
        targets.append((seek, seek.addTarget { [weak self] event in
            guard let seconds = (event as? MPChangePlaybackPositionCommandEvent)?.positionTime else { return .commandFailed }
            Task { @MainActor in self?.store.seek(seconds) }; return .success
        }))
        // @Published 在更新值之前发送，下一轮主线程再读完整的状态。
        store.objectWillChange.merge(with: store.clock.objectWillChange).receive(on: DispatchQueue.main).sink { [weak self] in self?.sync() }.store(in: &subscriptions)
        sync(force: true)
    }
    private func listen(_ command: MPRemoteCommand, _ action: @escaping @MainActor (MusicStore)->Void) {
        targets.append((command, command.addTarget { [weak self] _ in
            Task { @MainActor in if let self { action(self.store) } }; return .success
        }))
    }
    private func sync(force: Bool = false) {
        let song = store.current, p = store.position
        let center = MPNowPlayingInfoCenter.default()
        for (command, _) in targets { command.isEnabled = song != nil }
        if coverID != song?.coverArt {
            coverID = song?.coverArt; art = nil; coverTask?.cancel()
            if let song, let url = store.coverURL(for: song) {
                coverTask = Task { [weak self] in
                    guard let data = try? await SubsonicAPI.artworkData(from: url), !Task.isCancelled,
                          let image = NSImage(data: data), let self, self.coverID == song.coverArt else { return }
                    self.art = MPMediaItemArtwork(boundsSize: image.size) { _ in image }; self.sync(force: true)
                }
            }
        }
        guard force || song?.id != lastID || store.playing != lastPlaying || abs(p - lastPosition) >= 1.0 else { return }
        lastID = song?.id; lastPlaying = store.playing; lastPosition = p
        guard let song else { center.nowPlayingInfo = nil; center.playbackState = .stopped; return }
        var info: [String:Any] = [MPMediaItemPropertyTitle:song.title, MPMediaItemPropertyArtist:song.artist, MPMediaItemPropertyAlbumTitle:song.album,
                                MPMediaItemPropertyPlaybackDuration:store.duration, MPNowPlayingInfoPropertyElapsedPlaybackTime:p,
                                MPNowPlayingInfoPropertyPlaybackRate:store.playing ? 1.0 : 0.0]
        if let art { info[MPMediaItemPropertyArtwork] = art }
        center.nowPlayingInfo = info; center.playbackState = store.playing ? .playing : .paused
    }
    deinit { coverTask?.cancel(); for (command,target) in targets { command.removeTarget(target) } }
}
#endif
