#if os(macOS)
import SwiftUI
import SonusCore

// 与 Windows / Android 的 Sonus 调色板相同，深浅外观由系统解析。
enum Brand {
    private static func color(_ rgb: Int) -> NSColor {
        NSColor(srgbRed: Double(rgb >> 16) / 255, green: Double((rgb >> 8) & 255) / 255, blue: Double(rgb & 255) / 255, alpha: 1)
    }
    private static func adaptive(_ dark: Int, _ light: Int) -> Color { shaded(dark, 1, light, 1) }
    private static func shaded(_ dark: Int, _ darkOpacity: Double, _ light: Int, _ lightOpacity: Double) -> Color {
        Color(nsColor: NSColor(name: nil) { appearance in
            let isDark = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            return color(isDark ? dark : light).withAlphaComponent(isDark ? darkOpacity : lightOpacity)
        })
    }
    static let window = adaptive(0x040607, 0xDAD4CA), panel = adaptive(0x151B1F, 0xF8F6F1)
    static let raised = adaptive(0x20272C, 0xECE7DF), muted = adaptive(0xA9B0B3, 0x5C6265)
    static let text = adaptive(0xF4F1EB, 0x111416), accentText = adaptive(0xF8B700, 0x6C4C00)
    static let raisedHi = adaptive(0x2A3338, 0xE3DDD3), quiet = adaptive(0x839196, 0x5F6466)
    static let accent = adaptive(0xF8B700, 0xF8B700), accentHi = adaptive(0xFFC522, 0xFFC522), playButton = text, onPlayButton = adaptive(0x111416, 0xF8F6F1)
    static let toast = adaptive(0x1B2227, 0xFFFFFF)
    static let good = adaptive(0x80AB9E, 0x326D5D), warn = adaptive(0xD9A441, 0x805B00)
    static let bad = adaptive(0xC1877C, 0x944E46), info = adaptive(0x6497A7, 0x406878)
    static let line = shaded(0xEFEBE5, 0.14, 0x050607, 0.15), hover = shaded(0xEFEBE5, 0.07, 0x050607, 0.06)
    static let tile = shaded(0xF4F1EB, 0.09, 0x111416, 0.08), tileHover = shaded(0xF4F1EB, 0.17, 0x111416, 0.14)
    /// What a page is tinted with that has no cover, and the page of the liked songs.
    static let noCover = color(0x3A4148), liked = color(0x6B4E0A)
    static let gold = Color(nsColor: color(0xFFCE3D)), amber = Color(nsColor: color(0xE69900))
    static let graphite = Color(nsColor: color(0x293338)), ink = Color(nsColor: color(0x111416))
}

extension Brand {
    static func title(_ size: CGFloat) -> Font { .system(size: size, weight: .bold) }
}

struct DesktopSettings: View {
    @ObservedObject var store: MusicStore
    @AppStorage("SonusTheme") private var theme = "dark"
    @EnvironmentObject private var outputs: MacOutputDevices
    @ViewState private var confirmLogout = false
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 22) {
                Text("设置").font(.largeTitle.bold()).accessibilityAddTraits(.isHeader)
                section("播放") {
                    Picker("播放顺序", selection: Binding(get: { store.playbackOrder }, set: store.setPlaybackOrder)) {
                        ForEach(PlaybackOrder.allCases, id: \.self) { Text(verbatim: $0.name).tag($0) }
                    }
                    Toggle("播完当前歌曲后停止", isOn: Binding(get: { store.stopAfterCurrent }, set: store.setStopAfterCurrent)).toggleStyle(.switch)
                }
                section("音质与音量") { PlaybackQualitySettings(store: store) }
                section("输出设备") {
                    Picker("这台 Mac 的输出设备", selection: Binding(get: { outputs.selection }, set: outputs.choose)) {
                        Text("系统默认设备").tag("")
                        ForEach(outputs.devices) { device in Text(verbatim: device.name).tag(device.id) }
                        if !outputs.selection.isEmpty, !outputs.devices.contains(where: { $0.id == outputs.selection }) {
                            Text("所选设备已断开（暂用系统默认设备）").tag(outputs.selection)
                        }
                    }
                }
                section("外观") {
                    Picker("主题", selection: $theme) { Text("深色").tag("dark"); Text("浅色").tag("light"); Text("跟随系统").tag("system") }.pickerStyle(.segmented)
                }
                if let login = store.libraryAPI?.login {
                    section("账号") {
                        LabeledContent("服务器") { Text(login.server).lineLimit(2).textSelection(.enabled) }
                        LabeledContent("用户名", value: login.user)
                        LabeledContent("登录方式", value: login.apiKey == nil ? "用户名和密码" : "浏览器授权")
                        LabeledContent("凭证存储", value: "macOS 钥匙串")
                        Button("退出登录") { confirmLogout = true }
                    }
                }
                section("软件更新") { MacUpdateSection() }
                section("关于") {
                    LabeledContent("Sonus for Mac", value: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "开发版")
                }
            }.padding(24).frame(maxWidth: 680, alignment: .leading).frame(maxWidth: .infinity, alignment: .leading)
        }
        .alert("退出此服务器？", isPresented: $confirmLogout) {
            Button("取消", role: .cancel) {}; Button("退出登录", role: .destructive) { store.signOut() }
        } message: { Text("将停止这台 Mac 的播放，并清除保存在钥匙串中的凭证。") }
    }
    private func section<C: View>(_ title: String, @ViewBuilder _ content: () -> C) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(title).font(.title2.bold()); content()
        }.frame(maxWidth: .infinity, alignment: .leading).padding(16).background(Brand.raised, in: RoundedRectangle(cornerRadius: 8))
    }
}
#endif
