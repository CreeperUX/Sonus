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
            Text("自动").tag(AudioQuality.auto); Text("普通 · 96 kbps").tag(AudioQuality.normal)
            Text("高 · 160 kbps").tag(AudioQuality.high); Text("极高 · 256 kbps").tag(AudioQuality.veryHigh); Text("无损").tag(AudioQuality.lossless)
        }.disabled(store.quality.alwaysOriginal)
    }
    var body: some View {
        tier("Wi-Fi / 非计费网络", \.wifi)
        tier("移动 / 计费网络", \.metered)
        Text("自动模式在非计费网络优先无损，在计费网络优先高音质。持续缓冲时，下一首临时降低一档；手动设置不自动降档。")
            .font(.callout).foregroundStyle(Brand.muted)
        Toggle("始终用原文件", isOn: binding(\.alwaysOriginal)).toggleStyle(.switch)
        Text("音质切换从下一首起生效。不支持播放库的服务器使用原有串流方式；无法解码时请求兼容转码。")
            .font(.callout).foregroundStyle(Brand.muted)
        Divider()
        Picker("音量均衡", selection: binding(\.loudnessLevel)) {
            Text("关闭").tag(LoudnessLevel.off); Text("安静（−18 LUFS）").tag(LoudnessLevel.quiet)
            Text("正常（−14 LUFS）").tag(LoudnessLevel.normal); Text("大声（−11 LUFS）").tag(LoudnessLevel.loud)
        }
        if store.quality.loudnessLevel != .off {
            Picker("均衡模式", selection: binding(\.loudnessMode)) { Text("按专辑").tag(LoudnessMode.album); Text("按歌曲").tag(LoudnessMode.track) }
        } else {
            Picker("回放增益", selection: binding(\.replayGain)) {
                Text("按专辑").tag(ReplayGainMode.album); Text("按音轨").tag(ReplayGainMode.track); Text("不使用").tag(ReplayGainMode.off)
            }
        }
        Text("均衡优先使用服务器测得的响度和真峰值；缺少测量时使用歌曲的回放增益标签。不会改动播放栏或其他设备的音量。")
            .font(.callout).foregroundStyle(Brand.muted)
    }
}
#endif
