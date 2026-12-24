using Sonus.Core;
using Sonus.Core.Connect;
using Microsoft.UI.Dispatching;

namespace Sonus.Services;

/// <summary>
/// Sonus Connect version 2 in the app (docs/protocol/connect.md), on a server that offers it: the user has one playback
/// session, kept on the server. Every device shows it; what the user does here (play something, queue, skip, seek, change
/// the order) is sent as a command, and the session's active device plays it. This device's engine plays only while it is
/// the active device (MusicService follows the session then, and reports what really happens); the device picker moves
/// playback (a transfer). UI thread only; the client's events are brought here.
/// </summary>
public sealed class SessionService : IDisposable
{
    private readonly MusicService _music;
    private readonly DispatcherQueue _ui;
    private readonly SessionClient _client;
    private long _appliedRev = -1, _appliedQueueRev = -1;
    private double _sentVolume = -1;
    private bool _sentMuted, _disposed;
    private readonly SessionAsLeft _left = new();
    private volatile PlaybackSession? _resumed; // how this device said it plays in the last hello

    /// <param name="transport">The connection's clock and sockets (tests have their own).</param>
    public SessionService(MusicService music, DispatcherQueue ui, AppSettings settings, string name, SessionTransport? transport = null)
    {
        _music = music; _ui = ui;
        // this device's own id, made once and kept: a reconnect, or the next start, is the same device
        if (!SessionClient.IsValidId(settings.ConnectDeviceId)) { settings.ConnectDeviceId = SessionClient.NewDeviceId(); settings.Save(); }
        _client = new SessionClient(music.Client, settings.ConnectDeviceId!, name, "desktop", canPlay: true, $"Sonus {Updates.UpdateService.Current.ToString(3)} (Windows)", transport)
        {
            Resume = StillPlays,
            VolumeNow = () => (_music.Volume, _music.Muted),
        };
        _client.ConnectionChanged += on => UiThread.Post(_ui, "session connection", () => OnConnection(on));
        _client.SessionChanged += () => UiThread.Post(_ui, "session", () => Apply(follow: true));
        _client.QueueChanged += () => UiThread.Post(_ui, "session queue", () => Apply(follow: true));
        _client.DevicesChanged += () => UiThread.Post(_ui, "session devices", () => { if (!_disposed) Changed?.Invoke(); });
        _client.VolumeAsked += (volume, muted, _) => UiThread.Post(_ui, "session volume", () =>
        {
            if (_disposed) return;
            if (muted is { } m) _music.SetMuted(m);
            if (volume is { } v) _music.SetVolume(v);
        });
        _client.MarksChanged += () => UiThread.Post(_ui, "marks", () => { if (!_disposed) _music.LookForMarks(); });
        _client.Failed += (code, message) => UiThread.Post(_ui, "session error", () => OnError(code, message));
        music.AttachSession(this);
        music.PlayerChanged += SayVolume;
        music.ConnectionChanged += OnServerReachable;
        _client.Start();
    }

    public string Id => _client.DeviceId;
    public bool IsConnected => _client.IsConnected;
    public PlaybackSession Session => _client.Session;
    public IReadOnlyList<SessionDevice> Devices => _client.Devices;
    public long ServerNow => _client.ServerNow;
    public long ServerTimeOf(DateTimeOffset here) => _client.ServerTimeOf(here);
    /// <summary>Whether the server does something the first version 2 did not (<see cref="SessionClient.ServerCan"/>).</summary>
    public bool ServerCan(string what) => _client.ServerCan(what);
    /// <summary>The rev of the session this device followed last: what its reports are about.</summary>
    public long FollowedRev => _appliedRev;

    /// <summary>This device plays the session.</summary>
    public bool IsActiveHere => _client.IsActive;

    /// <summary>Another device plays the session (not this one, not none).</summary>
    public SessionDevice? ActiveElsewhere => Session.ActiveDevice is { } a && a != Id ? Devices.FirstOrDefault(d => d.Id == a) ?? new SessionDevice(a, NameOf(a), "other", "", true, 0, 1, false) : null;

    public string NameOf(string id) => id == Id ? "这台电脑" : Devices.FirstOrDefault(d => d.Id == id)?.Name ?? (Session.LastDevice?.Id == id ? Session.LastDevice.Name : "另一台设备");

    /// <summary>Where the session plays, as the bar says it: "正在「手机」上播放" while another device plays it, "上次在「书房电脑」
    /// 播放" when none does; null while this device plays it, or when there is nothing to play.</summary>
    public string? Where =>
        Session.Current is null ? null
        : Session.ActiveDevice is { } a ? a == Id ? null : $"正在「{NameOf(a)}」上播放"
        : Session.LastDevice is { } last ? $"上次在「{NameOf(last.Id)}」播放" : null;

    /// <summary>The session, its queue or the devices changed (or the connection came or went).</summary>
    public event Action? Changed;

    // ---------------------------------------------------------------- the session, shown and followed
    /// <param name="follow">False: what this device does is the truth, and the session is to follow it.</param>
    private void Apply(bool follow)
    {
        if (_disposed) return;
        var s = Session;
        var q = _client.Queue;
        // the queue message comes first: wait for it when the session names a newer one
        if (q.QueueRev < s.QueueRev) return;
        if (s.Rev == _appliedRev && q.QueueRev == _appliedQueueRev) return;
        _appliedRev = s.Rev; _appliedQueueRev = q.QueueRev;
        _left.Followed(s);
        _music.ApplySession(s, q, IsActiveHere, follow, _left.IsOwn(s));
        Changed?.Invoke();
    }

    private void OnConnection(bool on)
    {
        if (_disposed) return;
        if (on)
        {
            // Nobody played, paused or sought in the session while the connection was down: what this device does is the truth,
            // and is told now. Otherwise the session as it is now is followed first: a command given meanwhile wins.
            bool left = IsActiveHere && _music.HasLoaded(Session.Current?.Key) && _left.Is(Session, _resumed);
            _left.Forget();
            _appliedRev = -1;
            Apply(follow: !left);
            _music.SessionIsBack();
            _sentVolume = -1; SayVolume();
        }
        else _music.SessionIsAway();
        Log.Write($"[session] {(on ? "connected" : "connection lost")} as {Id}");
        Changed?.Invoke();
    }

    /// <summary>What this device says when it reconnects while it is the active one. Called on the connection's thread.</summary>
    private SessionResume? StillPlays()
    {
        var s = _client.Session;
        var resume = _client.IsActive ? _music.StillPlays(s) : null;
        _resumed = resume is null ? null : s with { Playing = resume.Playing, PositionMs = resume.PositionMs, At = ServerNow };
        return resume;
    }

    private void OnError(string code, string message)
    {
        if (_disposed) return;
        Log.Write($"[session] error {code}: {message}");
        // stale and notActive: the session moved on meanwhile, and what it is now is on its way
        if (code is "stale" or "notActive" or "timeout") return;
        _music.RaiseToast(new(message, code != "unplayable"));
    }

    // ---------------------------------------------------------------- what this device does: commands
    /// <summary>A command for the session; a refusal comes back as a toast. While the connection is down it is tried again
    /// at once and the command waits a few seconds for it. <paramref name="fields"/> are put together once there is a
    /// connection: they can depend on what the server can do.</summary>
    public async Task<SessionReply> SendAsync(string action, Func<object?>? fields = null)
    {
        var offline = new SessionReply(false, Session.Rev, "offline");
        if (_disposed) return offline;
        if (!IsConnected)
        {
            _client.ReconnectNow();
            for (int i = 0; i < 60 && !IsConnected && !_disposed; i++) await Task.Delay(TimeSpan.FromMilliseconds(50), _music.Time);
            if (_disposed) return offline;
            if (!IsConnected) { SayOffline(); return offline; }
        }
        var reply = await _client.CommandAsync(action, fields?.Invoke());
        // (what the server refuses it says itself: OnError)
        if (!_disposed && reply.Code == "timeout") _music.RaiseToast(new("服务器没有回应，稍后再试。", true));
        else if (!_disposed && reply.Code == "offline" && !IsConnected) SayOffline();
        return reply;
    }

    public void Send(string action, object? fields = null) => _ = SendAsync(action, () => fields);

    /// <summary>The server answers again (MusicService's requests): the session's connection is tried at once too.</summary>
    private void OnServerReachable() { if (!_disposed && _music.IsOnline && !IsConnected) _client.ReconnectNow(); }

    public void SayOffline() => _music.RaiseToast(new("正在重新连接服务器，稍后再试。", true));

    /// <summary>Plays a context (rule 3), from the copy of <paramref name="startId"/> at <paramref name="startIndex"/>. The
    /// server arranges it; one from before it could (its <c>can</c> has no <c>arrange</c>) gets albums and folders arranged
    /// by this device.</summary>
    public void PlayContext(PlayContext context, IReadOnlyList<string> ids, string? startId, int? startIndex, bool shuffle) => _ = SendAsync("playContext", () =>
    {
        var (songs, at) = SessionModes.Window(ids, startId, startIndex);
        string? start = startId;
        IReadOnlyList<string>? arranged = null;
        if (!ServerCan("arrange") && _music.Queue.Order is PlaybackOrder.ShuffleAlbums or PlaybackOrder.ShuffleFolders)
        {
            var q = new PlayQueue(id => _music.Library.Track(id)) { Order = _music.Queue.Order };
            start = q.Start(context, songs, startId, shuffle, at) ?? startId;
            arranged = q.ContextIds;
        }
        return new
        {
            context = new { kind = context.Kind, id = context.Id, label = context.Label }, ids = songs, startId = start,
            startIndex = ServerCan("startIndex") ? at : null, shuffle = shuffle ? true : (bool?)null, order = arranged,
        };
    });

    public void SetMode(PlaybackOrder order) => _ = SendAsync("mode", () =>
    {
        IReadOnlyList<string>? arranged = null;
        if (!ServerCan("arrange") && order is PlaybackOrder.ShuffleAlbums or PlaybackOrder.ShuffleFolders && _client.Queue.Order.Count > 0)
        {
            var q = new PlayQueue(id => _music.Library.Track(id));
            var (cq, now) = (_client.Queue, Session);
            q.Mirror(null, cq.Order, cq.Pointer, cq.Manual.Select(m => (m.Key, m.TrackId)).ToList(), now.Current?.TrackId, now.Current?.Key, SessionModes.Parse(now.Mode), now.StopAfterCurrent);
            q.SetOrder(order);
            arranged = q.ContextIds;
        }
        return new { mode = SessionModes.Of(order), order = arranged };
    });

    /// <summary>Moves playback to that device (rule 4); the one it leaves stops. Playing as before unless said.</summary>
    public void Transfer(string deviceId, bool? play = null) => Send("transfer", new { to = deviceId, play });

    /// <summary>Any device's volume (rule 8): this one's here, another's through the server.</summary>
    public void SetVolume(string deviceId, double? volume, bool? muted = null)
    {
        if (deviceId == Id)
        {
            if (muted is { } m) _music.SetMuted(m);
            if (volume is { } v) _music.SetVolume(v);
            return;
        }
        Send("volume", new { device = deviceId, volume, muted });
    }

    // ---------------------------------------------------------------- what this device's engine does: reports
    /// <summary>A report about the entry <paramref name="key"/> (the active device only). Nothing is kept while the connection
    /// is down: what this device does then is told when it is back (MusicService.SessionIsBack).</summary>
    public void Report(string evt, string key, double position, double? duration = null, SessionNow? now = null, SessionHeard? heard = null)
    {
        if (_disposed || !IsActiveHere || !IsConnected) return;
        long? durationMs = duration is { } d && d > 0 ? (long)(d * 1000) : null;
        long at = (long)Math.Max(0, position * 1000);
        var says = evt is "playing" or "paused" or "position" ? _left.Says(evt == "position" ? null : evt == "playing", at, ServerNow) : null;
        _ = ToldAsync(_client.ReportAsync(evt, key, at, _appliedRev, durationMs, now, heard), heard, says);
    }

    /// <summary>How long this device made sound in a play (any device: one that just left a song).</summary>
    public void Tell(SessionHeard heard) { if (IsConnected) _ = ToldAsync(_client.HeardAsync(heard), heard); }

    /// <summary>The server takes what was heard also when it refuses the rest of the report.</summary>
    private async Task ToldAsync(Task<SessionReply> sent, SessionHeard? heard, PlaybackSession? says = null)
    {
        var reply = await sent;
        if (reply.Code is "offline" or "timeout") return;
        if (heard is not null) _music.Heard.Told(heard);
        _left.Answered(says);
        if (says is not null && reply.Code == "stale") _music.SayAgain();
    }

    /// <summary>This device's volume, for the others' pickers (on every change).</summary>
    private void SayVolume()
    {
        if (_disposed || !IsConnected) return;
        double v = Math.Round(_music.Volume, 3);
        bool m = _music.Muted;
        if (v == _sentVolume && m == _sentMuted) return;
        _sentVolume = v; _sentMuted = m;
        _ = _client.DeviceAsync(v, m);
    }

    /// <summary>Leaves the session for good: the last of what was heard, then a goodbye. Ends when the server has read them,
    /// or after a second.</summary>
    public async Task LeaveAsync()
    {
        if (_disposed) return;
        _music.LeaveSession(); // while there is a connection
        _disposed = true;
        _music.PlayerChanged -= SayVolume;
        _music.ConnectionChanged -= OnServerReachable;
        try { await _client.DisposeAsync().AsTask().WaitAsync(TimeSpan.FromSeconds(1), _music.Time); }
        catch (Exception ex) { Log.Write($"[session] no answer to the goodbye: {ex.Message}"); } // (nothing keeps the app from closing)
    }

    public void Dispose() => _ = LeaveAsync();
}
