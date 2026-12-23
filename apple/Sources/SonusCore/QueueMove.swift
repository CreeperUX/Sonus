/// One move against the complete queue as it appeared when the gesture started. Keys identify
/// occurrences, not songs. A nil anchor means the end of the destination section, even if empty.
public struct QueueMove: Sendable {
    public let snapshot: [PlaybackQueueEntry]
    let ordered: [PlaybackQueueEntry]
    let keys: [String]
    let manual: Bool

    public init?(snapshot: [PlaybackQueueEntry], keys: [String], before anchor: String?, manual: Bool) {
        let selection = Set(keys)
        guard !keys.isEmpty, selection.count == keys.count,
              Set(snapshot.map(\.id)).count == snapshot.count else { return nil }
        let moved = snapshot.filter { selection.contains($0.id) }
        guard moved.count == keys.count else { return nil }

        var remaining = snapshot.filter { !selection.contains($0.id) }
        let destination: Int
        if let anchor {
            guard let i = remaining.firstIndex(where: { $0.id == anchor && $0.manual == manual }) else { return nil }
            destination = i
        } else {
            destination = manual ? remaining.firstIndex(where: { !$0.manual }) ?? remaining.endIndex : remaining.endIndex
        }
        remaining.insert(contentsOf: moved, at: destination)
        // Crossing the boundary can change only the section, without changing any row's position.
        guard remaining != snapshot || moved.contains(where: { $0.manual != manual }) else { return nil }
        self.snapshot = snapshot; ordered = remaining; self.keys = moved.map(\.id); self.manual = manual
    }

    /// As it is on the wire: every entry in its new order.
    init?(snapshot: [PlaybackQueueEntry], order: [String], keys: [String], manual: Bool) {
        let rows = Dictionary(snapshot.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        ordered = order.compactMap { rows[$0] }
        guard order.count == snapshot.count, ordered.count == order.count, Set(order).count == order.count, keys.allSatisfy({ rows[$0] != nil }) else { return nil }
        self.snapshot = snapshot; self.keys = keys; self.manual = manual
    }

    var arguments: [String: Any] { ["order": ordered.map(\.id), "keys": keys, "manual": manual] }
}
