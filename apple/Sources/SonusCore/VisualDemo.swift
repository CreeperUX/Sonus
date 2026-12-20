#if DEBUG && os(macOS)
import Foundation

extension MusicStore {
    /// 截图验收不读写钥匙串，也不能接管用户已有的设备编号。
    @MainActor public static func visualDemo() -> MusicStore {
        let out = AudioOutput(); out.volume = 0
        return MusicStore(deviceID: UUID().uuidString, name: "界面验收", output: out)
    }
    @MainActor public func loadVisualDemo(port: UInt16) async throws {
        try await load { try await SubsonicAPI.signIn(server: "http://127.0.0.1:\(port)", user: "demo", password: "demo") }
    }
}
#endif
