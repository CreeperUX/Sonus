#if os(macOS)
import AppKit
import Combine
import SonusCore

@MainActor final class MacUpdater: ObservableObject {
    enum Phase: Equatable { case idle, checking, available, downloading, ready, opening, opened }
    static let shared = MacUpdater()
    @Published private(set) var phase: Phase = .idle
    @Published private(set) var release: MacUpdateRelease?
    @Published private(set) var message = ""
    @Published private(set) var installRestriction: String?
    /// The settings are opened for the updates, and go to them.
    @Published var wanted = false
    var busy: Bool { [.checking, .downloading, .opening].contains(phase) }

    private let transport: MacUpdateTransport
    private let verification: MacUpdateVerifying
    private let current: MacUpdateVersion?
    private let architecture: MacUpdateArchitecture
    private let defaults: UserDefaults
    private let now: () -> Date
    private let allowAutomatic: Bool
    private let openInstaller: (URL) async throws -> Void
    private var prepared: URL?
    static let automaticKey = "SonusMacUpdateAutoCheck"
    private static let checkedKey = "SonusMacUpdateLastCheck"
    private static let availableKey = "SonusMacUpdateFound"

    private convenience init() {
        let inApplications = Bundle.main.bundleURL.path == MacUpdateVerification.installation.path
        self.init(transport: MacUpdateGitHub(), verification: MacUpdateVerification(),
                  current: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String,
                  architecture: .current, defaults: .standard, now: Date.init,
                  allowAutomatic: inApplications && !CommandLine.arguments.contains("--visual-check")) { pkg in
            let installer = URL(fileURLWithPath: "/System/Library/CoreServices/Installer.app", isDirectory: true)
            _ = try await NSWorkspace.shared.open([pkg], withApplicationAt: installer, configuration: .init())
        }
        if !inApplications { installRestriction = MacUpdateVerification.developmentMessage }
    }

    init(transport: MacUpdateTransport, verification: MacUpdateVerifying, current: String?, architecture: MacUpdateArchitecture,
         defaults: UserDefaults, now: @escaping () -> Date, allowAutomatic: Bool,
         openInstaller: @escaping (URL) async throws -> Void) {
        self.transport = transport
        self.verification = verification
        self.current = current.flatMap(MacUpdateVersion.init)
        self.architecture = architecture
        self.defaults = defaults
        self.now = now
        self.allowAutomatic = allowAutomatic
        self.openInstaller = openInstaller
    }

    func checkIfDue() async {
        guard allowAutomatic, phase == .idle, defaults.object(forKey: Self.automaticKey) as? Bool != false else { return }
        if let last = defaults.object(forKey: Self.checkedKey) as? Date {
            let age = now().timeIntervalSince(last)
            if (0..<(23 * 3600)).contains(age), !defaults.bool(forKey: Self.availableKey) { return }
        }
        await check(automatic: true)
    }

    func checkManually() async { await check(automatic: false) }

    private func check(automatic: Bool) async {
        guard !busy else { return }
        guard let current else { message = "无法读取当前应用的正式版本号。"; return }
        discardPrepared()
        release = nil
        phase = .checking
        message = "正在检查更新…"
        do {
            _ = try await verification.installedTeam()
            installRestriction = nil
        } catch {
            installRestriction = error.localizedDescription
            if automatic { phase = .idle; message = ""; return }
        }
        do {
            release = try await transport.latest(after: current, for: architecture)
            defaults.set(now(), forKey: Self.checkedKey)
            defaults.set(release != nil, forKey: Self.availableKey)
            phase = release == nil ? .idle : .available
            message = release == nil ? "当前版本 \(current) 已是最新。" : ""
        } catch {
            phase = .idle
            message = error.isCancellation ? "" : "检查失败。\(error.localizedDescription)" // (the window was closed)
        }
    }

    func download() async {
        guard phase == .available, installRestriction == nil, let release else { return }
        phase = .downloading
        message = "正在下载并验证安装包…"
        do {
            let team = try await verification.installedTeam()
            let directory = FileManager.default.temporaryDirectory.appendingPathComponent("SonusUpdate-" + UUID().uuidString, isDirectory: true)
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
            let file = directory.appendingPathComponent(release.filename)
            prepared = file
            try await transport.download(release, to: file)
            try FileManager.default.setAttributes([.posixPermissions: 0o400], ofItemAtPath: file.path)
            try await verification.verify(file, release: release, team: team)
            phase = .ready
            message = "校验通过。确认后将由 macOS 安装器打开此更新。"
        } catch {
            discardPrepared()
            phase = .available
            message = error.isCancellation ? "" : "下载或验证失败。\(error.localizedDescription)"
        }
    }

    func installAfterConfirmation() async {
        guard phase == .ready, let file = prepared, let release else { return }
        phase = .opening
        message = "正在重新验证安装包…"
        do {
            let team = try await verification.installedTeam()
            try await verification.verify(file, release: release, team: team)
            try await openInstaller(file)
            prepared = nil // Installer still needs the file in the user's temporary directory.
            phase = .opened
            message = "已打开 macOS 安装器。请按系统提示完成安装，再重新打开 Sonus。"
        } catch {
            discardPrepared()
            phase = .available
            message = "无法打开安装器。\(error.localizedDescription)"
        }
    }

    private func discardPrepared() {
        if let prepared { try? FileManager.default.removeItem(at: prepared.deletingLastPathComponent()) }
        prepared = nil
    }
}
#endif
