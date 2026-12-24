import Foundation

/// Something that is to happen later, unless it is called off.
@MainActor final class Later {
    private var work: (@MainActor () -> Void)?
    init(_ work: @escaping @MainActor () -> Void) { self.work = work }
    /// It happened, or was called off.
    var isOver: Bool { work == nil }
    func callOff() { work = nil }
    func happen() { let work = work; self.work = nil; work?() }
}

/// The clocks, and what is to happen later: the computer's; in the tests of lost connections, those of a world whose time goes on
/// when the test says so.
struct Timing: Sendable {
    /// Seconds that go on while the computer sleeps, too.
    let now: @Sendable () -> TimeInterval
    /// Seconds the computer has been awake.
    let uptime: @Sendable () -> TimeInterval
    let schedule: @MainActor @Sendable (TimeInterval, @escaping @MainActor () -> Void) -> Later

    @MainActor @discardableResult func after(_ seconds: TimeInterval, _ work: @escaping @MainActor () -> Void) -> Later {
        schedule(max(0, seconds), work)
    }

    static let system: Timing = {
        let origin = ContinuousClock.now
        return Timing(now: {
            let passed = origin.duration(to: .now).components
            return Double(passed.seconds) + Double(passed.attoseconds) / 1e18
        }, uptime: { ProcessInfo.processInfo.systemUptime }, schedule: { seconds, work in
            let later = Later(work)
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(seconds))
                later.happen()
            }
            return later
        })
    }()
}
