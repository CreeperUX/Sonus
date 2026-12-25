namespace Sonus.Core.Tests;

/// <summary>A clock the test moves by hand.</summary>
internal sealed class FakeTime : TimeProvider
{
    private DateTimeOffset _now = new(2026, 12, 23, 12, 0, 0, TimeSpan.Zero);
    public override DateTimeOffset GetUtcNow() => _now;
    public override long TimestampFrequency => 1000;
    public override long GetTimestamp() => _now.ToUnixTimeMilliseconds();
    public void Pass(double seconds) => _now += TimeSpan.FromSeconds(seconds);
}
