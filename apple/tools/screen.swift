// 把 CI 那台电脑的屏幕换成它有的最大一档（宽不超过 1920），窗口才放得下。只在用完就扔的机器上用，见 demo.sh。
import CoreGraphics

let screen = CGMainDisplayID()
let modes = (CGDisplayCopyAllDisplayModes(screen, nil) as? [CGDisplayMode] ?? []).filter { $0.width <= 1920 && $0.isUsableForDesktopGUI() }
if let best = modes.max(by: { ($0.width * $0.height, $0.pixelWidth) < ($1.width * $1.height, $1.pixelWidth) }) { CGDisplaySetDisplayMode(screen, best, nil) }
print("屏幕 \(CGDisplayPixelsWide(screen)) × \(CGDisplayPixelsHigh(screen))，可选：\(Set(modes.map { "\($0.width)×\($0.height)@\($0.pixelWidth / $0.width)" }).sorted())")
