import Foundation
#if os(macOS)
import SystemConfiguration
#else
import UIKit
#endif

/// What the user's other devices call this one (rule C3): the name it has in its settings, never a host name.
enum DeviceName {
    @MainActor static func here() -> String {
        #if os(macOS)
        let given = SCDynamicStoreCopyComputerName(nil, nil) as String?
        return clean(given ?? ProcessInfo.processInfo.hostName, else: "Mac")
        #else
        return clean(UIDevice.current.name, else: UIDevice.current.model)
        #endif
    }

    /// "Living-Room.local" is the network's way to write "Living Room".
    static func clean(_ name: String, else other: String) -> String {
        var name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        for suffix in [".local", ".localdomain", ".lan", ".home"] where name.lowercased().hasSuffix(suffix) {
            name = String(name.dropLast(suffix.count)).replacingOccurrences(of: "-", with: " ")
            break
        }
        return name.isEmpty || name.lowercased() == "localhost" ? other : name
    }
}
