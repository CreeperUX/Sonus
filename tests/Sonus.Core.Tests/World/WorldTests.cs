using Sonus.Services;

namespace Sonus.Core.Tests;

/// <summary>Tests that run in a <see cref="World"/>.</summary>
public abstract class WorldTests(ReferenceServer server) : IClassFixture<ReferenceServer>
{
    protected static readonly string[] List = ["one", "two", "three"];

    protected World New(string[]? songs = null, string[]? later = null, bool connect = true, string[]? can = null, bool old = false, double seconds = 100) =>
        new(server, songs ?? List, later, connect, can, old, seconds);

    protected static void Near(double expected, double actual, double by = 1.2) => Assert.InRange(actual, expected - by, expected + by);

    /// <summary>The app and the server say the same.</summary>
    protected static void Is(World w, Pc pc, string song, PlayerState state)
    {
        Assert.Equal((song, state), (pc.Song, pc.State));
        Assert.Equal((song, state == PlayerState.Playing), (w.Song, w.Playing));
    }

    /// <summary>It has ended by now. (What is cancelled at the end goes on on the thread pool, whose time is not the world's: that
    /// is waited for, and the world's clock stands still meanwhile.)</summary>
    protected static void Ended(Task what) => Assert.True(what.Wait(10_000));

    /// <summary>Until the app has tried to connect again (it waits 30 s at most between two attempts).</summary>
    protected const double Reconnected = 40_000;
}
