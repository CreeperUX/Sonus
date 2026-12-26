#if os(macOS)
import SwiftUI
import SonusCore

// Select the property wrapper on SDKs that also declare a State macro.
typealias ViewState<Value> = SwiftUI.State<Value>

@main
@MainActor
struct SonusMacApp: App {
    @StateObject private var store: MusicStore
    @ViewState private var menus: MenuState // (what it says is for the menus alone)
    @StateObject private var outputs = MacOutputDevices()

    @NSApplicationDelegateAdaptor(SonusDelegate.self) private var delegate
    @ViewState private var restoring = true

    init() {
        let store: MusicStore
        #if DEBUG
        store = VisualCheck.enabled ? .visualDemo() : MusicStore()
        #else
        store = MusicStore()
        #endif
        _store = StateObject(wrappedValue: store)
        _menus = ViewState(wrappedValue: MenuState(store))
    }

    var body: some Scene {
        Window(SonusDelegate.title, id: SonusDelegate.window) {
            SessionView(store: store, menus: menus, restoring: $restoring, delegate: delegate)
                .frame(minWidth: 640, minHeight: 500)
                .environmentObject(outputs)
                .onAppear {
                    delegate.attach(store)
                    #if DEBUG
                    if VisualCheck.enabled { return }
                    #endif
                    outputs.start(store)
                }
                .task {
                    #if DEBUG
                    if VisualCheck.enabled { return }
                    #endif
                    guard Bundle.main.bundleURL.pathExtension == "app" else { return }
                    await MacUpdater.shared.checkIfDue()
                }
        }
        .defaultSize(width: 1160, height: 760)
        .windowResizability(.contentMinSize)
        .commands { SonusCommands(store: store, state: menus) }
        Settings { DesktopSettings(store: store).environmentObject(outputs) }
            .defaultSize(width: 560, height: 640).windowResizability(.contentSize)
    }
}

@MainActor
final class SonusDelegate: NSObject, NSApplicationDelegate {
    static let window = "player", title = "Sonus"
    /// The window with the pages, not the one of the settings.
    static var player: NSWindow? { NSApp?.windows.first(where: isPlayer) }
    static func isPlayer(_ window: NSWindow) -> Bool { window.title == title && window.canBecomeMain }
    /// It, or a popover of it.
    static func belongsToPlayer(_ window: NSWindow) -> Bool { isPlayer(window) || window.parent.map(isPlayer) == true }
    /// Light, dark, or as the system. For the whole app: SwiftUI's own preference leaves the search field of a dark window with
    /// the dark text of a light one.
    static let themeKey = "SonusTheme"
    static func dress(_ theme: String) {
        NSApp.appearance = theme == "system" ? nil : NSAppearance(named: theme == "light" ? .aqua : .darkAqua)
    }
    func applicationWillFinishLaunching(_ notification: Notification) { Self.dress(UserDefaults.standard.string(forKey: Self.themeKey) ?? "system") }

    /// Opens the window again, or brings it to the front.
    var open: () -> Void = {}
    private var started: Task<Void, Never>?
    /// What the app does once when it starts. It goes on when the window is closed meanwhile.
    func start(_ work: @escaping @MainActor () async -> Void) {
        if started == nil { started = Task { await work() } }
    }
    private weak var store: MusicStore?
    private var media: SystemMediaControls?
    func attach(_ store: MusicStore) {
        self.store = store
        #if DEBUG
        if VisualCheck.enabled { return }
        #endif
        guard media == nil else { return }
        media = SystemMediaControls(store)
        let computer = NSWorkspace.shared.notificationCenter
        // (On the main queue, and at once: the computer waits for the first before it sleeps.)
        computer.addObserver(forName: NSWorkspace.willSleepNotification, object: nil, queue: .main) { [weak store] _ in
            MainActor.assumeIsolated { store?.systemWillSleep() }
        }
        computer.addObserver(forName: NSWorkspace.didWakeNotification, object: nil, queue: .main) { [weak store] _ in
            MainActor.assumeIsolated { store?.systemDidWake() }
        }
    }

    /// A closed window ends nothing here: the music plays on, and ⌘Q ends it (docs/experience/README.md, section 11).
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }
    /// The Dock's icon, or the app opened once more, brings the window back.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        // (The settings may be open without it, and count as a window.)
        let player = Self.player
        if let player, player.isMiniaturized { player.deminiaturize(nil); return false }
        if player?.isVisible == true { return true }
        open(); return false
    }

    private var waitingForQueue = false

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard !waitingForQueue else { return .terminateLater }
        guard let write = store?.close() else { return .terminateNow }
        waitingForQueue = true
        func finish() {
            guard waitingForQueue else { return }; waitingForQueue = false
            sender.reply(toApplicationShouldTerminate: true)
        }
        Task { await write.value; finish() }
        Task { try? await Task.sleep(for: .seconds(2)); finish() }
        return .terminateLater
    }
}

private struct SessionView: View {
    @ObservedObject var store: MusicStore
    let menus: MenuState
    @Binding var restoring: Bool
    let delegate: SonusDelegate
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        Group {
            if restoring {
                ProgressView("正在载入音乐库…").foregroundStyle(Brand.text)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if store.signedIn {
                DesktopPlayer(store: store, menus: menus) // (the search field keeps the system's colour of text)
            } else if let reason = store.unreachable {
                UnreachableView(store: store, reason: reason).foregroundStyle(Brand.text)
            } else {
                LoginView(store: store).foregroundStyle(Brand.text)
            }
        }
        .background(Brand.window)
        .tint(Brand.accentText)
        .onAppear { [openWindow] in
            delegate.open = { openWindow(id: SonusDelegate.window) }
            delegate.start { await launch() }
        }
    }
    private func launch() async {
        #if DEBUG
        if VisualCheck.enabled {
            do {
                try await store.loadVisualDemo(port: VisualCheck.port)
                restoring = false
                if VisualCheck.argument("--check") != nil { await VisualCheck.behave(store: store) } else { try await VisualCheck.capture(store: store) }
                NSApp.terminate(nil)
            } catch { FileHandle.standardError.write(Data("界面验收失败：\(error)\n".utf8)); exit(1) }
            return
        }
        #endif
        await store.restore()
        restoring = false
    }
}

struct SonusMark: View {
    var body: some View {
        GeometryReader { proxy in
            let side = min(proxy.size.width, proxy.size.height)
            ZStack {
                RoundedRectangle(cornerRadius: side * 0.23)
                    .fill(LinearGradient(colors: [Brand.graphite, Brand.ink], startPoint: .top, endPoint: .bottom))
                Circle()
                    .strokeBorder(LinearGradient(colors: [Brand.gold, Brand.amber], startPoint: .top, endPoint: .bottom), lineWidth: side * 0.09)
                    .padding(side * 0.16)
                Image(systemName: "play.fill")
                    .font(.system(size: side * 0.26, weight: .bold))
                    .foregroundStyle(Brand.gold)
                    .offset(x: side * 0.022)
            }
        }
        .aspectRatio(1, contentMode: .fit)
        .accessibilityHidden(true)
    }
}

struct SessionMessage: View {
    let message: String
    var body: some View {
        Label {
            Text(verbatim: message).textSelection(.enabled)
        } icon: {
            Image(systemName: "exclamationmark.circle")
        }
        .font(.system(size: FontSize.secondary))
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(10)
        .background(.quaternary, in: RoundedRectangle(cornerRadius: 7))
        .accessibilityElement(children: .combine)
    }
}

/// The sign-in is there, the server is not (rule W2).
private struct UnreachableView: View {
    @ObservedObject var store: MusicStore
    let reason: String
    var body: some View {
        VStack(spacing: 14) {
            SonusMark().frame(width: 56, height: 56)
            Text("无法连接到音乐服务器").font(.title2.bold()).accessibilityAddTraits(.isHeader)
            Text(verbatim: reason).foregroundStyle(Brand.muted).multilineTextAlignment(.center)
            HStack {
                Button("重试") { Task { await store.restore() } }.buttonStyle(.borderedProminent).keyboardShortcut(.defaultAction)
                Button("退出登录") { store.signOut() }
            }.controlSize(.large).disabled(store.busy)
            ProgressView().controlSize(.small).opacity(store.busy ? 1 : 0).accessibilityHidden(!store.busy)
        }.padding(40).frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

private struct LoginView: View {
    @ObservedObject var store: MusicStore
    @ViewState private var server = ""
    @ViewState private var user = ""
    @ViewState private var password = ""
    @ViewState private var submitting = false
    @FocusState private var focus: Field?
    @ViewState private var flow: BrowserAuthorization?
    @ViewState private var authorizationTask: Task<Void, Never>?
    @Environment(\.openURL) private var openURL
    private enum Field { case server, user, password }

    private var ready: Bool {
        !server.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty &&
        !user.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty &&
        !password.isEmpty && !submitting && !store.busy
    }

    var body: some View {
        GeometryReader { geo in
            ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                HStack(spacing: 10) { SonusMark().frame(width: 40, height: 40); Text(verbatim: "Sonus").font(Brand.title(FontSize.section)) }
                Text("连接你的音乐服务器").font(.largeTitle.bold()).accessibilityAddTraits(.isHeader)
                Text("登录你自己的 Sonus 服务器，或其他兼容 Subsonic 的服务器。歌单、喜欢和播放次数都保存在服务器上，所有设备共用。")
                    .foregroundStyle(Brand.muted).fixedSize(horizontal: false, vertical: true)
                VStack(alignment: .leading, spacing: 14) {
                    VStack(alignment: .leading) {
                        Text("服务器地址")
                        TextField("https://music.example.com", text: $server)
                            .accessibilityLabel("服务器地址").focused($focus, equals: .server)
                            .onSubmit { focus = .user }
                    }
                    VStack(alignment: .leading) {
                        Text("用户名")
                        TextField("用户名", text: $user).textContentType(.username)
                            .focused($focus, equals: .user).onSubmit { focus = .password }
                    }
                    VStack(alignment: .leading) {
                        Text("密码")
                        SecureField("密码", text: $password).textContentType(.password)
                            .focused($focus, equals: .password).onSubmit { login() }
                    }
                }
                .textFieldStyle(.roundedBorder).controlSize(.large)
                .disabled(submitting || store.busy)
                if server.lowercased().hasPrefix("http://") {
                    Text("HTTP 不会加密登录令牌。请只在可信的本机或局域网使用，外网请选择 HTTPS。")
                        .font(.system(size: FontSize.secondary)).foregroundStyle(.secondary)
                }
                if let message = store.message { SessionMessage(message: message) }
                HStack {
                    Button("登录", action: login).buttonStyle(.borderedProminent).controlSize(.large)
                        .disabled(!ready)
                    Button("在浏览器中登录", action: authorize).controlSize(.large)
                        .disabled(server.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || submitting || store.busy)
                    if submitting || store.busy { ProgressView().controlSize(.small).accessibilityLabel("正在登录") }
                }
                if let flow {
                    VStack(alignment: .leading, spacing: 10) {
                        Text("在浏览器中核对此代码，再允许这台 Mac 登录。")
                        Text(verbatim: flow.userCode).font(.title.monospaced().bold()).textSelection(.enabled)
                        HStack { Button("重新打开浏览器") { openURL(flow.verificationURL) }; Button("取消") { authorizationTask?.cancel() } }
                    }.padding(12).frame(maxWidth: .infinity, alignment: .leading).background(Brand.raised, in: RoundedRectangle(cornerRadius: Corner.panel))
                }
                Label("密码不会保存。登录令牌或设备密钥仅保存在 macOS 钥匙串中。", systemImage: "lock")
                    .font(.system(size: FontSize.secondary)).foregroundStyle(Brand.muted).fixedSize(horizontal: false, vertical: true)
            }
            .padding(32).frame(width: 460).background(Brand.panel, in: RoundedRectangle(cornerRadius: 12))
            .padding(24).frame(maxWidth: .infinity).frame(minHeight: geo.size.height)
            }
        }
        .onAppear {
            // A sign-in the server no longer takes is asked for again, not begun from nothing.
            if server.isEmpty, let last = store.lastLogin { server = last.server; user = last.user }
            focus = server.isEmpty ? .server : user.isEmpty ? .user : .password
        }
        .onDisappear { authorizationTask?.cancel() }
    }

    private func authorize() {
        guard !submitting, !store.busy else { return }
        submitting = true; store.message = nil
        authorizationTask = Task {
            defer { submitting = false; flow = nil; authorizationTask = nil }
            do {
                let request = try await BrowserAuthorization.start(server: server)
                try Task.checkCancellation(); flow = request; openURL(request.verificationURL)
                let login = try await request.wait(); try await store.finishAuthorization(login)
            } catch { if !Task.isCancelled, !error.isCancellation { store.message = MusicStore.signInFailure(error, server: server) } }
        }
    }

    private func login() {
        guard ready else { return }
        submitting = true
        Task {
            await store.signIn(server: server.trimmingCharacters(in: .whitespacesAndNewlines),
                               user: user.trimmingCharacters(in: .whitespacesAndNewlines), password: password)
            submitting = false
        }
    }
}
#endif
