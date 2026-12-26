#if os(macOS)
import SwiftUI

@MainActor struct MacUpdateSection: View {
    static let place = "updates"
    @ObservedObject private var updater = MacUpdater.shared
    @ViewState private var confirmInstall = false
    @AppStorage(MacUpdater.automaticKey) private var automatic = true

    var body: some View {
        Toggle("启动时自动检查更新", isOn: $automatic).toggleStyle(.switch).id(Self.place).probe("updates", focused: false)
        VStack(alignment: .leading, spacing: 12) {
            if let release = updater.release {
                Text("Sonus for Mac \(release.version.description)").font(.headline)
                Text(verbatim: release.notes.isEmpty ? "此版本未提供更新说明。" : release.notes)
                    .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
            }
            if let restriction = updater.installRestriction { Text(verbatim: restriction).foregroundStyle(.secondary) }
            if !updater.message.isEmpty { Text(verbatim: updater.message).textSelection(.enabled) }
            HStack {
                Button("检查更新") { Task { await updater.checkManually() } }.disabled(updater.busy)
                if updater.phase == .available, updater.installRestriction == nil, let release = updater.release {
                    Button("下载更新（\(ByteCountFormatter.string(fromByteCount: release.size, countStyle: .file))）") {
                        Task { await updater.download() }
                    }
                }
                if updater.phase == .ready { Button("打开安装器…") { confirmInstall = true } }
                if updater.busy { ProgressView().controlSize(.small).accessibilityLabel(updater.message) }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .alert("打开 macOS 安装器？", isPresented: $confirmInstall) {
            Button("取消", role: .cancel) {}
            Button("打开安装器") { Task { await updater.installAfterConfirmation() } }
        } message: { Text("安装 Sonus for Mac \(updater.release?.version.description ?? "") 时，系统可能要求管理员授权。") }
    }
}
#endif
