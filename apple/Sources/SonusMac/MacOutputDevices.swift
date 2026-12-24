#if os(macOS)
import CoreAudio
import SwiftUI
import SonusCore

struct MacOutputDevice: Identifiable, Hashable { let id: String; let name: String }

/// 切换 AVPlayer 的播放目标，不更改系统的默认输出，也不请求麦克风权限。
@MainActor final class MacOutputDevices: ObservableObject {
    @Published private(set) var devices: [MacOutputDevice] = []
    @Published private(set) var selection = UserDefaults.standard.string(forKey: "SonusOutputDevice") ?? ""
    private weak var store: MusicStore?
    private let system = AudioObjectID(kAudioObjectSystemObject)
    private var list = AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyDevices, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    private var listener: AudioObjectPropertyListenerBlock?

    func start(_ store: MusicStore) {
        self.store = store; guard listener == nil else { return }
        let block: AudioObjectPropertyListenerBlock = { [weak self] _, _ in Task { @MainActor in self?.reload() } }
        if AudioObjectAddPropertyListenerBlock(system, &list, .main, block) == noErr { listener = block }
        reload()
    }
    func choose(_ uid: String) {
        selection = uid; UserDefaults.standard.set(uid, forKey: "SonusOutputDevice"); apply()
    }
    private func apply() { store?.selectOutput(devices.contains { $0.id == selection } ? selection : nil) }
    private func reload() {
        var size: UInt32 = 0
        guard AudioObjectGetPropertyDataSize(system, &list, 0, nil, &size) == noErr else { return }
        var ids = [AudioDeviceID](repeating: 0, count: Int(size) / MemoryLayout<AudioDeviceID>.size)
        if !ids.isEmpty && AudioObjectGetPropertyData(system, &list, 0, nil, &size, &ids) != noErr { return }
        let chosen = devices.first { $0.id == selection }
        devices = ids.compactMap { id in
            var streams = AudioObjectPropertyAddress(mSelector: kAudioDevicePropertyStreams, mScope: kAudioDevicePropertyScopeOutput, mElement: kAudioObjectPropertyElementMain)
            var bytes: UInt32 = 0
            guard AudioObjectGetPropertyDataSize(id, &streams, 0, nil, &bytes) == noErr, bytes > 0,
                  let uid = Self.property(id, kAudioDevicePropertyDeviceUID), let name = Self.property(id, kAudioObjectPropertyName) else { return nil }
            return MacOutputDevice(id: uid, name: name)
        }.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        // Gone while it plays: it stops, rather than going on in the room (rule T9).
        if let chosen, !devices.contains(where: { $0.id == chosen.id }) { store?.outputLost(chosen.name) }
        apply()
    }
    private static func property(_ id: AudioDeviceID, _ selector: AudioObjectPropertySelector) -> String? {
        var address = AudioObjectPropertyAddress(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
        var string: Unmanaged<CFString>?, size = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
        guard AudioObjectGetPropertyData(id, &address, 0, nil, &size, &string) == noErr else { return nil }
        return string?.takeRetainedValue() as String?
    }
    deinit { if let listener { AudioObjectRemovePropertyListenerBlock(system, &list, .main, listener) } }
}
#endif
