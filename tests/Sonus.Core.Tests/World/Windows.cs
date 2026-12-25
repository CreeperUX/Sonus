// What the app's MusicService and SessionService use of the app and of Windows, for the tests' World (World.cs): the
// window's thread, the settings, the log. The project compiles the two services themselves, so nothing here may do more
// than the real thing.
using Sonus.Core.Tests;

namespace Sonus
{
    /// <summary>What is written on the test's thread.</summary>
    public static class Log
    {
        [ThreadStatic] private static List<string>? _lines;
        public static List<string> Lines => _lines ??= [];
        public static void Write(string message) => Lines.Add(message);
    }

    /// <summary>The app's preferences, kept nowhere.</summary>
    public sealed class AppSettings
    {
        public double Volume { get; set; } = 0.8;
        public bool Muted { get; set; }
        public Core.ReplayGainMode ReplayGain { get; set; } = Core.ReplayGainMode.Album;
        public Core.Audio.AudioQuality WifiQuality { get; set; } = Core.Audio.AudioQuality.Auto;
        public Core.Audio.AudioQuality CellularQuality { get; set; } = Core.Audio.AudioQuality.Auto;
        public Core.Audio.LoudnessLevel LoudnessLevel { get; set; } = Core.Audio.LoudnessLevel.Off;
        public Core.Audio.LoudnessMode LoudnessMode { get; set; } = Core.Audio.LoudnessMode.Album;
        public bool AlwaysOriginal { get; set; }
        public Core.PlaybackOrder Order { get; set; } = Core.PlaybackOrder.Default;
        public string? OutputDeviceId { get; set; }
        public Core.Audio.AudioCore PlaybackCore { get; set; } = Core.Audio.AudioCore.Native;
        public string? ConnectDeviceId { get; set; }
        public void Save() { }
    }
}

namespace Sonus.Updates
{
    public static class UpdateService { public static Version Current { get; } = new(0, 0, 0); }
}

namespace Windows.Networking.Connectivity
{
    public delegate void NetworkStatusChangedEventHandler(object sender);
    public enum NetworkCostType { Unknown, Unrestricted, Fixed, Variable }
    public sealed record ConnectionCost(NetworkCostType NetworkCostType, bool Roaming, bool OverDataLimit);
    public sealed class ConnectionProfile { public ConnectionCost? GetConnectionCost() => null; }
    public static class NetworkInformation
    {
        public static event NetworkStatusChangedEventHandler? NetworkStatusChanged { add { } remove { } }
        public static ConnectionProfile? GetInternetConnectionProfile() => null;
    }
}

namespace Microsoft.UI.Dispatching
{
    public enum DispatcherQueuePriority { Low = -10, Normal = 0, High = 10 }

    /// <summary>The window's thread: what it is to do, one after the other. The test's thread is it for that while.</summary>
    public sealed class DispatcherQueue(World world) : SynchronizationContext
    {
        private readonly System.Collections.Concurrent.ConcurrentQueue<Action> _waiting = new(); // (at the end the thread pool has something for it, too: World.Ends)

        internal World World => world;

        /// <summary>The window's thread is busy: nothing is done until it is free again.</summary>
        public bool Busy { get; set; }

        /// <summary>The window is closed. What still waits in the app is cancelled then, and .NET goes on after a cancelled wait on
        /// the thread pool: from there it comes back here, as in the app. It says nothing any more by then.</summary>
        public bool Closed { get; set; }

        public bool TryEnqueue(Action what)
        {
            if (!Closed) world.Clock.CheckThread();
            _waiting.Enqueue(what);
            return true;
        }

        public bool TryEnqueue(DispatcherQueuePriority priority, Action what) => TryEnqueue(what);
        public override void Post(SendOrPostCallback what, object? state) => TryEnqueue(() => what(state));
        public override void Send(SendOrPostCallback what, object? state) => what(state);
        public override SynchronizationContext CreateCopy() => this;
        public DispatcherQueueTimer CreateTimer() => new(this);

        /// <summary>Does all there is to do. False: there was nothing.</summary>
        public bool Pump()
        {
            bool any = false;
            SetSynchronizationContext(this);
            try { while (!Busy && _waiting.TryDequeue(out var what)) { any = true; what(); } }
            finally { SetSynchronizationContext(null); }
            return any;
        }
    }

    public sealed class DispatcherQueueTimer(DispatcherQueue queue)
    {
        private int _set;
        public TimeSpan Interval { get; set; }
        public bool IsRepeating { get; set; } = true;
        public event Action<DispatcherQueueTimer, object>? Tick;
        public void Stop() => _set++;
        public void Start() => Wait(++_set);

        private void Wait(int set) => queue.World.Clock.In(Math.Max(1, Interval.TotalMilliseconds), () => queue.TryEnqueue(() =>
        {
            if (set != _set) return;
            if (IsRepeating) Wait(set);
            Tick?.Invoke(this, this);
        }));
    }
}
