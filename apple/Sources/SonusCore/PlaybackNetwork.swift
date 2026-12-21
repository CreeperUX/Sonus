import Foundation
import Network

/// 热点/蜂窝与系统标记的高成本网络采用计费档；切换网络只更新下一首预载。
final class PlaybackNetwork {
    private let monitor = NWPathMonitor()
    init(change: @escaping @Sendable (Bool) -> Void) {
        monitor.pathUpdateHandler = { path in
            guard path.status == .satisfied else { return }
            change(path.isExpensive || path.usesInterfaceType(.cellular))
        }
        monitor.start(queue: DispatchQueue(label: "Sonus.network.quality"))
    }
    deinit { monitor.cancel() }
}
