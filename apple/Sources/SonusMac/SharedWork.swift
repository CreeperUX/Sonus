#if os(macOS)
import Foundation

/// Work that several views ask for at the same moment is done once for all of them, and given up when the last of them is gone.
@MainActor final class SharedWork<Key: Hashable, Value: Sendable> {
    private final class Job {
        let task: Task<Value, Error>
        var waiting: Set<UUID> = []
        init(_ task: Task<Value, Error>) { self.task = task }
    }
    private var jobs: [Key: Job] = [:]
    var isIdle: Bool { jobs.isEmpty }

    /// (Whoever is cancelled may still get the value, when others wait for it too.)
    func run(_ key: Key, _ work: @escaping @Sendable () async throws -> Value) async throws -> Value {
        let job = jobs[key] ?? Job(Task { try await work() }), me = UUID()
        jobs[key] = job; job.waiting.insert(me)
        defer { leave(key, job, me) }
        return try await withTaskCancellationHandler { try await job.task.value } onCancel: {
            Task { @MainActor in self.leave(key, job, me) }
        }
    }
    private func leave(_ key: Key, _ job: Job, _ me: UUID) {
        guard job.waiting.remove(me) != nil, job.waiting.isEmpty else { return }
        job.task.cancel() // (over already, unless all of them left before the end)
        if jobs[key] === job { jobs[key] = nil }
    }
}
#endif
