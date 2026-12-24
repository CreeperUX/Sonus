namespace Sonus.Core.Tests;

/// <summary>The time of a <see cref="World"/>: it stands still until the test lets it pass, and then everything that is due
/// happens in order, on the test's thread.</summary>
public sealed class Clock : TimeProvider
{
    private static readonly DateTimeOffset Start = new(2026, 12, 23, 12, 0, 0, TimeSpan.Zero);
    private readonly PriorityQueue<Action, (long At, long Number)> _due = new();
    private readonly int _thread = Environment.CurrentManagedThreadId;
    private long _number, _stands;

    /// <summary>How much has passed (ms).</summary>
    public long Ms { get; private set; }

    public override DateTimeOffset GetUtcNow() => Start.AddMilliseconds(Ms);
    public override TimeZoneInfo LocalTimeZone => TimeZoneInfo.Utc;
    public override long TimestampFrequency => 1000;
    public override long GetTimestamp() => 1_000_000 + Ms;

    /// <summary>Something went on on another thread. A test whose outcome hangs on the thread pool would fail now and then:
    /// better always.</summary>
    public string? Strayed { get; private set; }
    internal void CheckThread() { if (Environment.CurrentManagedThreadId != _thread) Strayed ??= Environment.StackTrace; }

    public void In(double ms, Action what)
    {
        CheckThread();
        _due.Enqueue(what, (Ms + Math.Max(0, (long)Math.Ceiling(ms)), _number++));
    }

    /// <summary>The next thing that is due until then; null: nothing is, and it is then now.</summary>
    public Action? Next(long until)
    {
        if (_due.TryPeek(out var what, out var due) && due.At <= until)
        {
            _due.Dequeue();
            _stands = due.At > Ms ? 0 : _stands + 1;
            if (_stands > 20_000) throw new InvalidOperationException("Something goes round and round, and no time passes.");
            Ms = Math.Max(Ms, due.At);
            return what;
        }
        Ms = Math.Max(Ms, until);
        return null;
    }

    public override ITimer CreateTimer(TimerCallback callback, object? state, TimeSpan dueTime, TimeSpan period)
    {
        var timer = new Timer(this, () => callback(state));
        timer.Change(dueTime, period);
        return timer;
    }

    private sealed class Timer(Clock clock, Action callback) : ITimer
    {
        private int _set;

        public bool Change(TimeSpan dueTime, TimeSpan period)
        {
            int set = ++_set;
            if (dueTime != Timeout.InfiniteTimeSpan) clock.In(dueTime.TotalMilliseconds, Due);
            return true;
            void Due()
            {
                if (set != _set) return;
                if (period > TimeSpan.Zero) clock.In(period.TotalMilliseconds, Due);
                callback();
            }
        }

        public void Dispose() => _set++;
        public ValueTask DisposeAsync() { Dispose(); return ValueTask.CompletedTask; }
    }
}
