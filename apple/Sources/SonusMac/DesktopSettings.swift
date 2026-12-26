#if os(macOS)
import SwiftUI
import SonusCore

/// The settings, in the order and the words of the standard (rule E1), in the system's window for them.
struct DesktopSettings: View {
    @ObservedObject var store: MusicStore
    @AppStorage(SonusDelegate.themeKey) private var theme = "system"
    @EnvironmentObject private var outputs: MacOutputDevices
    @ObservedObject private var updater = MacUpdater.shared
    @ViewState private var confirmLogout = false

    var body: some View {
        ScrollViewReader { reader in
            Form {
                section("播放") {
                    Picker("播放顺序", selection: Binding(get: { store.playbackOrder }, set: store.setPlaybackOrder)) {
                        ForEach(PlaybackOrder.allCases, id: \.self) { Text(verbatim: $0.name).tag($0) }
                    }
                    Toggle("播完当前歌曲后停止", isOn: Binding(get: { store.stopAfterCurrent }, set: store.setStopAfterCurrent)).toggleStyle(.switch)
                }
                section("音质与音量") { PlaybackQualitySettings(store: store) }
                section("外观") {
                    Picker("主题", selection: $theme) { Text("跟随系统").tag("system"); Text("深色").tag("dark"); Text("浅色").tag("light") }.pickerStyle(.segmented).tint(Brand.accent)
                        .onChange(of: theme) { _, theme in SonusDelegate.dress(theme) }
                }
                section("输出设备") {
                    Picker("这台 Mac 的输出设备", selection: Binding(get: { outputs.selection }, set: outputs.choose)) {
                        Text("系统默认设备").tag("")
                        ForEach(outputs.devices) { device in Text(verbatim: device.name).tag(device.id) }
                        if !outputs.selection.isEmpty, !outputs.devices.contains(where: { $0.id == outputs.selection }) {
                            Text("所选设备已断开（暂用系统默认设备）").tag(outputs.selection)
                        }
                    }
                }
                if let login = store.libraryAPI?.login {
                    section("账号") {
                        LabeledContent("服务器") { Text(verbatim: login.server).lineLimit(2).textSelection(.enabled) }
                        LabeledContent("用户") { Text(verbatim: login.user).textSelection(.enabled) }
                        LabeledContent("这台设备的名字") { Text(verbatim: store.deviceName).textSelection(.enabled) }
                        LabeledContent("登录方式", value: login.apiKey == nil ? "用户名和密码" : "在浏览器中登录")
                        Button("退出登录") { confirmLogout = true }
                    }
                }
                section("更新") { MacUpdateSection() }
                section("键盘快捷键") { FactList(facts: DesktopKey.list) }
                section("高级") {
                    Toggle("始终用原文件", isOn: Binding(get: { store.quality.alwaysOriginal }, set: { on in
                        var quality = store.quality; quality.alwaysOriginal = on; store.setQuality(quality)
                    })).toggleStyle(.switch)
                    Text("不用服务器上做好的播放版。文件大，网络慢时可能会停顿。").font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted)
                }
                section("关于") {
                    LabeledContent("版本", value: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "开发版")
                    LabeledContent("许可", value: "标题字体 Chakra Petch：SIL Open Font License 1.1")
                }
            }
            .onChange(of: updater.wanted, initial: true) { _, wanted in
                guard wanted else { return }
                updater.wanted = false
                Task {
                    // (The window may just be opening.)
                    for wait in [50, 300] {
                        try? await Task.sleep(for: .milliseconds(wait))
                        reader.scrollTo(MacUpdateSection.place, anchor: UnitPoint(x: 0.5, y: 0.2))
                    }
                }
            }
        }
        .formStyle(.grouped).tint(Brand.accentText)
        .frame(width: 560).frame(minHeight: 360, idealHeight: 640, maxHeight: .infinity)
        .alert("退出登录？", isPresented: $confirmLogout) {
            Button("取消", role: .cancel) {}; Button("退出登录", role: .destructive) { store.signOut() }
        } message: { Text("这台 Mac 会停止播放，保存在钥匙串里的登录信息会删除。歌单、喜欢和播放记录都在服务器上，不受影响。") }
    }
    private func section<C: View>(_ title: String, @ViewBuilder _ content: () -> C) -> some View {
        Section { content() } header: { Text(verbatim: title) }
    }
}
#endif
