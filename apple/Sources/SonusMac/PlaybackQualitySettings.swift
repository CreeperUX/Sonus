#if os(macOS)
import SwiftUI
import SonusCore

struct PlaybackQualitySettings: View {
    @ObservedObject var store: MusicStore
    private func binding<T>(_ key: WritableKeyPath<QualityPreferences,T>) -> Binding<T> {
        Binding(get: { store.quality[keyPath:key] }, set: { value in var next = store.quality; next[keyPath:key] = value; store.setQuality(next) })
    }
    private func tier(_ label: String, _ key: WritableKeyPath<QualityPreferences, AudioQuality>) -> some View {
        Picker(label, selection: binding(key)) {
            Text("自动").tag(AudioQuality.auto); Text("普通（96 kbps）").tag(AudioQuality.normal)
            Text("高（160 kbps）").tag(AudioQuality.high); Text("极高（256 kbps）").tag(AudioQuality.veryHigh); Text("无损").tag(AudioQuality.lossless)
        }.disabled(store.quality.alwaysOriginal)
    }
    var body: some View {
        tier("Wi-Fi 下的音质", \.wifi)
        tier("移动网络下的音质", \.metered)
        Text("自动：Wi-Fi 下从无损开始，移动网络（或按流量计费的网络）下从“高”开始；网络跟不上时，下一首自动降一档，顺畅后再升回来。改动从下一首起生效。")
            .font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted).fixedSize(horizontal: false, vertical: true)
        Divider()
        Picker("音量均衡", selection: binding(\.loudnessLevel)) {
            Text("关").tag(LoudnessLevel.off); Text("安静（−18 LUFS）").tag(LoudnessLevel.quiet)
            Text("正常（−14 LUFS）").tag(LoudnessLevel.normal); Text("大声（−11 LUFS）").tag(LoudnessLevel.loud)
        }
        if store.quality.loudnessLevel != .off {
            Picker("均衡方式", selection: binding(\.loudnessMode)) { Text("按专辑").tag(LoudnessMode.album); Text("按歌曲").tag(LoudnessMode.track) }
        } else {
            Picker("回放增益", selection: binding(\.replayGain)) {
                Text("按专辑").tag(ReplayGainMode.album); Text("按歌曲").tag(ReplayGainMode.track); Text("不使用").tag(ReplayGainMode.off)
            }
        }
        Text("让不同歌曲听起来一样响，不改动音量。按服务器测得的响度；没有测量时用文件里的回放增益。")
            .font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted).fixedSize(horizontal: false, vertical: true)
    }
}
#endif
