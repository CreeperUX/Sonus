import Foundation

/// Words that are the same in every client (docs/experience/README.md: N6, W8, D1).
public enum Words {
    public static func greeting(hour: Int) -> String { hour < 5 ? "夜深了" : hour < 12 ? "早上好" : hour < 18 ? "下午好" : "晚上好" }
    public static func songs(_ count: Int) -> String { "\(count) 首歌曲" }

    /// The length of a list: to the nearest minute, half up, and at least one.
    public static func length(_ seconds: Double) -> String {
        guard seconds.isFinite, seconds >= 0, seconds < 1e12 else { return "" }
        let minutes = max(1, Int((seconds / 60).rounded(.toNearestOrAwayFromZero)))
        return minutes < 60 ? "约 \(minutes) 分钟" : "约 \(minutes / 60) 小时 \(minutes % 60) 分钟"
    }

    /// The length of a song, or a place in it.
    public static func time(_ seconds: Double) -> String {
        guard seconds.isFinite, seconds >= 0, seconds < Double(Int.max) else { return "–:––" }
        let total = Int(seconds)
        if total >= 3600 { return String(format: "%d:%02d:%02d", total / 3600, total / 60 % 60, total % 60) }
        return String(format: "%d:%02d", total / 60, total % 60)
    }
}

public extension PlaybackOrder {
    var name: String {
        switch self {
        case .default: return "按顺序"
        case .repeatAll: return "列表循环"
        case .repeatOne: return "单曲循环"
        case .shuffleTracks: return "随机（按歌曲）"
        case .shuffleAlbums: return "随机（按专辑）"
        case .shuffleFolders: return "随机（按文件夹）"
        case .random: return "每次随便抽一首"
        }
    }
    /// What the bar's shuffle button turns on and off (rule T3).
    var afterShuffleButton: PlaybackOrder { isShuffled ? .default : .shuffleTracks }
    /// The bar's repeat button: the list, the song, off. It and the shuffle button turn each other off.
    var afterRepeatButton: PlaybackOrder { self == .repeatAll ? .repeatOne : self == .repeatOne ? .default : .repeatAll }
}

public extension LibraryLyric {
    /// The line that is being sung; nil: none yet, or lyrics without times.
    static func current(in lines: [LibraryLyric], at seconds: Double) -> Int? {
        lines.lastIndex { $0.seconds.map { $0 <= seconds } ?? false }
    }
}

/// Whether the lyrics follow the song: not for 5 s after the person scrolled them (rule L8).
public struct LyricFollow: Equatable, Sendable {
    private var until = Date.distantPast
    public init() {}
    public mutating func userScrolled(at now: Date) { until = now.addingTimeInterval(5) }
    public func follows(at now: Date) -> Bool { now >= until }
}
