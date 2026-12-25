using Sonus.Core;
using Sonus.Core.Connect;
using Microsoft.UI.Dispatching;

namespace Sonus.Services;

/// <summary>
/// Sonus Connect version 2 in the app (docs/protocol/connect.md), on a server that offers it: the user has one playback
/// session, kept on the server. Every device shows it; what the user does here (play something, queue, skip, change the
/// order) is sent as a command, and the session's active device plays it. This device's engine plays only while it is the
/// active device (MusicService follows the session then, and reports what really happens; play, pause and a seek pressed here
/// it does at once, and tells it); the device picker moves playback (a transfer). UI thread only; the client's events are
/// brought here.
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

    /// <summary>This device plays the session, or is about to again: play was pressed on it while the server could not be told,
    /// and no other device plays (<see cref="TellAsync"/>). The music does not stop until the server has answered.</summary>
    public bool PlaysHere => IsActiveHere || (NobodyPlays && (_telling > 0 || (IsConnected ? _music.Pressed == true : _music.Pressed is not null)));

    private bool NobodyPlays => Session is { Playing: false, Current: not null };

    /// <summary>Another device plays the session (not this one, not none).</summary>
    public SessionDevice? ActiveElsewhere => Session.ActiveDevice is { } a && a != Id ? Devices.FirstOrDefault(d => d.Id == a) ?? new SessionDevice(a, NameOf(a), "other", "", true, 0, 1, false) : null;

    public string NameOf(string id) => id == Id ? "这台电脑" : Devices.FirstOrDefault(d => d.Id == id)?.Name ?? (Session.LastDevice?.Id == id ? Session.LastDevice.Name : "另一台设备");

    /// <summary>Where the session plays, as the bar says it: "正在「手机」上播放" while another device plays it, "上次在「书房电脑」
    /// 播放" when none does; null while this device plays it, or when there is nothing to play.</summary>
    public string? Where =>
        Session.Current is null || PlaysHere ? null
        : Session.ActiveDevice is { } a ? $"正在「{NameOf(a)}」上播放"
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
        _music.ApplySession(s, q, PlaysHere, follow && IsActiveHere, _left.IsOwn(s));
        Changed?.Invoke();
    }

    /// <summary>The session as it is now is followed, seen before or not: until now something pressed here stood against it.</summary>
    internal void FollowAgain() { _appliedRev = -1; Apply(follow: true); }

    private void OnConnection(bool on)
    {
        if (_disposed) return;
        if (on)
        {
            Connection++; _ready = false;
            (_welcomed, _sounded) = (Session, _music.IsActive);
            SettleSong();
            // Nobody played, paused or sought in the session while the connection was down: what this device does is the truth,
            // and is told now. What the person pressed here meanwhile stands, and is told, too (TellAsync). Otherwise the session as
            // it is now is followed first: a command given meanwhile wins.
            bool pressed = _music.Pressed is not null || _music.IsSought, loaded = _music.HasLoaded(Session.Current?.Key);
            bool left = IsActiveHere && loaded && (_left.Is(Session, _resumed) || (pressed && _music.IsPast));
            bool tells = pressed && !left && !AnotherStands(_music.Pressed) && (loaded || _music.Pressed == true || (IsActiveHere && _music.Pressed is not null));
            _left.Forget();
            _appliedRev = -1;
            if (tells) _telling++;
            _pastNext = IsActiveHere && loaded && _music.IsPast;
            Apply(follow: !left && !tells);
            _playOut = null;
            _music.SessionIsBack(says: !tells);
            _sentVolume = -1; SayVolume();
            _ready = true;
            if (tells) _ = TellAsync(_music.Pressed); else SendLine();
        }
        else
        {
            _ready = false;
            _music.SessionIsAway();
            _lostAt = _music.Time.GetTimestamp();
            if (_line.Count > 0 && !_lineWaits) _ = GiveUpAsync(); // (it waited for what is lost now)
        }
        Log.Write($"[session] {(on ? "connected" : "connection lost")} as {Id}");
        Changed?.Invoke();
    }

    /// <summary>What the person hears goes on, where it is, and what was pressed here while the server could not be told stands
    /// (docs/protocol/connect.md, What each device does with a <c>session</c>): somebody has paused the session elsewhere, the
    /// phone had it and left, this device had said goodbye before the computer slept. The server is told where this device is,
    /// when the session is at the same song, and that it plays here or is paused (<paramref name="play"/>; null: only a place was
    /// pressed). Each command is about the session as this device knows it (its rev) and is decided anew when that has changed;
    /// after five in a row it is sent without, so that a device that keeps sending does not silence this one. When another
    /// device plays, this one is silent. What is pressed here meanwhile waits (<see cref="SendAsync"/>).</summary>
    private async Task TellAsync(bool? play)
    {
        var reply = new SessionReply(true, Session.Rev);
        int stops = _music.Stops;
        for (int tries = 0; !_disposed && IsConnected && !AnotherStands(play); tries++)
        {
            long? rev = tries < 5 ? Session.Rev : null;
            if (_music.HasLoaded(Session.Current?.Key))
            {
                int seeks = _music.Seeks;
                long at = _music.PlaceIn(Session);
                var says = _left.Says(null, at, ServerNow);
                reply = await _client.CommandAsync("seek", new { positionMs = at, rev });
                _left.Answered(says);
                if (reply.Code == "stale") continue;
                if (reply.Ok) _music.SeekIsTold(seeks);
                if (!reply.Ok || _disposed || AnotherStands(play)) break;
                if (rev is not null) rev = reply.Rev;
            }
            if (play is null || (play == false && !IsActiveHere)) break;
            if (play == true && stops != _music.Stops) break; // (the music has stopped here meanwhile)
            reply = await (Session.ActiveDevice is { } other && other != Id ? CommandAsync("transfer", new { to = Id, play = true, rev }, plays: true)
                : CommandAsync(play == true ? "play" : "pause", new { rev }, plays: play == true));
            if (reply.Code != "stale") break;
        }
        _telling--; // (another time already when the answer of the connection before comes late)
        // (without an answer the connection is gone again: this is done once more when it is back)
        if (_disposed || !IsConnected || _telling > 0 || reply.Code is "offline" or "timeout") return;
        if (IsActiveHere && play is not null) _music.SessionIsBack();
        else _music.PressIsTold();
        FollowAgain();
        SendLine();
    }

    /// <summary>What was pressed here (<paramref name="play"/>: play, pause, or null for a place) does not count against the
    /// session as it is: another device plays, or has it, and only play would take it from there.</summary>
    private bool AnotherStands(bool? play) => Session.Current is null || (Session.ActiveDevice is { } a && a != Id && (Session.Playing || play != true));

    private int _telling;

    /// <summary>Another song was asked for here, and no answer came (<see cref="SendAsync"/>). A pause pressed before that is not
    /// done any more, unless the song has come to nothing. And when the server had done it, unheard, and the session has stopped
    /// since because this device was away for longer: the song was to be heard here, unless pause was pressed here after it, or
    /// the music has stopped here since.</summary>
    private void SettleSong()
    {
        if (_song is not { } song) return;
        _song = null;
        bool waits = _line.Any(x => x.Number == song.Number), so = StillSo(song), moved = HasMoved(song);
        if (StoppedSince(song)) { if (moved && IsActiveHere && Session.Playing) _music.StaysStopped(); return; }
        if (PausedSince(song)) return;
        if (moved || (waits && so)) _music.ForgetPause(); // (it was done, or is about to be)
        if (!waits && !so && song.Sounds && StoppedWithoutUs(song) && !_music.HasLoaded(Session.Current?.Key)) _music.GoesOn();
    }

    /// <summary>The connection began with another song, or another play, than there was when that was asked for.</summary>
    private bool HasMoved(InLine one) => _welcomed.Play != one.Session.Play || _welcomed.Current?.Key != one.Session.Current?.Key;

    /// <summary>The session stands at another song than when that was asked for, and nobody plays: this device was the last.</summary>
    private bool StoppedWithoutUs(InLine one) => HasMoved(one) && Session is { ActiveDevice: null, Playing: false } && Session.LastDevice?.Id == Id;

    private bool PausedSince(InLine one) => one.Presses != _music.LastPress.Number && !_music.LastPress.Play;

    /// <summary>The music has stopped here by itself since that was asked for (rule T9): a play or a song has ended with it.</summary>
    private bool StoppedSince(InLine one) => one.Stops != _music.Stops && (one.Action == "play" || one.AnotherSong);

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
    /// <summary>A command for the session; a refusal comes back as a toast. While the connection is down it is tried again at once
    /// and the command waits a few seconds for it; and until the server has been told what was pressed here (<see
    /// cref="TellAsync"/>). Without an answer (the connection closed, or was given up) it is sent once more on the next one, when
    /// that is there within three seconds too, and the session is still as it was. <paramref name="fields"/> are put together when
    /// it is sent: they can depend on what the server can do. <paramref name="here"/>: when the server cannot be asked, or has not
    /// answered for three seconds, whether this device has done it by itself. <paramref name="first"/>: it was pressed before what
    /// waits. <paramref name="isDone"/>: whether a session shows what was asked for. <paramref name="isOver"/>: whether it means
    /// nothing any more when it is to be sent; it is dropped then, and nobody need know.</summary>
    public async Task<SessionReply> SendAsync(string action, Func<object?>? fields = null, Func<bool>? here = null, bool first = false,
        Func<PlaybackSession, bool>? isDone = null, Func<bool>? isOver = null)
    {
        if (_disposed) return Offline;
        var one = new InLine(++_asked, action, fields, isDone, Session, ServerNow, _music.Time.GetUtcNow(), PlaysHere, _music.LastPress.Number, _music.Stops, Connection, _music.Time.GetTimestamp()) { IsOver = isOver };
        if (one.AnotherSong) SeekIsOver(one);
        var sent = !IsConnected || !(first || (_ready && _telling == 0 && _line.Count == 0)) ? WaitInLineAsync(one)
            : action == "seek" && _songsOut > 0 ? WaitForSongAsync(one)
            : isOver?.Invoke() == true ? Task.FromResult(new SessionReply(true, Session.Rev)) : CommandAsync(action, fields?.Invoke(), action == "play");
        bool done = false;
        if (here is not null)
        {
            await Task.WhenAny(sent, Task.Delay(TimeSpan.FromSeconds(3), _music.Time));
            if (!sent.IsCompleted) done = here();
        }
        var reply = await sent;
        // (what the server refuses it says itself: OnError)
        if (_disposed || reply.Code is not ("timeout" or "offline" or InVain) || done || here?.Invoke() == true) return reply;
        if (reply.Code != InVain && action != "volume")
        {
            Unanswered();
            reply = await WaitInLineAsync(one with { Again = true, Since = _music.Time.GetTimestamp(), Reply = new() });
            if (_disposed) return reply;
            // (no answer again, as after a longer loss: it is settled at the next welcome, however late)
            if (reply.Code is "timeout" or "offline") Unanswered(); else if (reply.Code != InVain && _song?.Number == one.Number) _song = null;
        }
        if (reply.Code is "timeout" or NotAgain) SayNoAnswer(); else if (reply.Code is "offline" or InVain) SayOffline();
        return reply;
        void Unanswered()
        {
            one = one with { Sounds = PlaysHere && _music.IsActive };
            if (one is { AnotherSong: true, Here: true }) _song = one;
        }
    }

    private int _plays;     // how many went out
    // how often the music had stopped here when the last one did, and the session's song and which play of it that was; until the
    // server answers. Untold: the session was not this device's, or at another song than this one. What this device says of itself
    // when it reconnects does not end the play then: the next welcome can still play because of it
    private (int Stops, string? Key, long Play, bool Untold)? _playOut;
    private int _songsOut;  // commands for another song that have no answer yet

    /// <summary>The play that was sent last has no answer yet, and the music has stopped here since (rule T9): when the session
    /// plays that song now, that may be why, and nobody has pressed anything since.</summary>
    internal bool IsPlayOver => _playOut is { } play && play.Stops != _music.Stops && play.Key == Session.Current?.Key && play.Play == Session.Play;

    private async Task<SessionReply> CommandAsync(string action, object? fields, bool plays = false)
    {
        int mine = plays ? ++_plays : 0, connection = Connection;
        if (plays) _playOut = (_music.Stops, Session.Current?.Key, Session.Play, !IsActiveHere || !_music.HasLoaded(Session.Current?.Key));
        bool song = IsSong(action);
        if (song) _songsOut++;
        var reply = await _client.CommandAsync(action, fields);
        if (plays && mine == _plays && !(reply.Code is "timeout" or "offline" && _playOut is { Untold: true })) _playOut = null;
        if (song && --_songsOut == 0 && !_disposed && _seek is { } seek)
        {
            _seek = null;
            _ = WaitInLineAsync(seek, send: reply.Code is not ("timeout" or "offline") || connection != Connection); // (else the connection is about to end)
        }
        return reply;
    }

    private static bool IsSong(string action) => action is "next" or "previous" or "jump" or "playContext";

    /// <summary>A place in the song. <paramref name="own"/>: this device has gone there already, and the session that says so is
    /// not to be followed again. <paramref name="isOver"/>: the session is at another song than the one it was pressed for.</summary>
    public async Task<SessionReply> SeekAsync(Func<long> positionMs, bool own, Func<bool> here, Func<bool> isOver)
    {
        SessionAsLeft.Report? says = null;
        var reply = await SendAsync("seek", () =>
        {
            long at = positionMs();
            if (own) says = _left.Says(null, at, ServerNow);
            return new { positionMs = at };
        }, here, isDone: s => s.PositionMs == positionMs(), isOver: isOver);
        _left.Answered(says);
        return reply;
    }

    private SessionReply Offline => new(false, Session.Rev, "offline");
    private const string InVain = "away";      // it waited for the connection in vain
    private const string NotAgain = "changed"; // no answer, and the session is another by now: it is not sent once more
    private long _asked;
    private InLine? _song;             // another song was asked for here, and no answer came
    private PlaybackSession _welcomed = new(); // the session as the connection began with it, before this device told anything
    private bool _sounded;            // this device sounded then

    /// <summary>A command as it was asked for: the session, the server's time and this device's then, whether this device had the music, how
    /// often play or pause had been pressed and the music had stopped by itself, and the connection.</summary>
    private sealed record InLine(long Number, string Action, Func<object?>? Fields, Func<PlaybackSession, bool>? IsDone, PlaybackSession Session, long Now, DateTimeOffset At, bool Here, int Presses, int Stops, int Connection, long Since)
    {
        public Func<bool>? IsOver { get; init; }
        /// <summary>This device sounded when it was found that no answer comes.</summary>
        public bool Sounds { get; init; }
        public TaskCompletionSource<SessionReply> Reply { get; init; } = new();
        /// <summary>It was sent, and no answer came.</summary>
        public bool Again { get; init; }
        public bool AnotherSong => IsSong(Action);
    }

    // Commands given while there is no connection, or while the server is told what was pressed here before; and those that got
    // no answer. They wait together and go in the order they were given in: play and pause, pressed one after the other, would
    // mean the opposite the other way round.
    private readonly List<InLine> _line = [];
    // A place pressed while the server has not answered yet which song is there. What is pressed after it does not wait for it.
    private InLine? _seek;
    private bool _lineWaits, _pastNext; // (the song had ended here when the connection came back)
    private bool _ready;  // the connection is there, and what this device did without it has been told
    private long _lostAt; // when the last connection ended

    /// <summary>How many connections there have been.</summary>
    internal int Connection { get; private set; }

    /// <summary>Commands wait to be sent.</summary>
    internal bool HasLine => _line.Count > 0 || _seek is not null;

    /// <summary>A seek waits for the answer to the song asked for before it, and then goes the way of the others.</summary>
    private Task<SessionReply> WaitForSongAsync(InLine seek)
    {
        SeekIsOver(seek);
        _seek = seek;
        return seek.Reply.Task;
    }

    /// <summary>Another song, or another place, was asked for after the seek that waits: that one is over, also when the entry stays the
    /// same (the song before once more, the same album again).</summary>
    private void SeekIsOver(InLine by)
    {
        if (_seek is not { } seek || seek.Number > by.Number) return;
        _seek = null;
        seek.Reply.TrySetResult(new(true, Session.Rev));
    }

    private Task<SessionReply> WaitInLineAsync(InLine one, bool send = true)
    {
        int at = _line.FindIndex(x => x.Number > one.Number);
        _line.Insert(at < 0 ? _line.Count : at, one);
        ReconnectNow();
        if (!IsConnected) { if (!_lineWaits) _ = GiveUpAsync(); }
        else if (send && CanSendLine) SendLine(); // (there is another connection already)
        return one.Reply.Task;
    }

    private bool CanSendLine => IsConnected && _ready && _telling == 0 && _line.All(x => !x.Again || x.Connection != Connection);

    /// <summary>Those that have waited for a connection for three seconds have waited in vain.</summary>
    private async Task GiveUpAsync()
    {
        _lineWaits = true;
        while (!IsConnected && _line.Count > 0)
        {
            var first = _line.MinBy(x => x.Since)!;
            var left = TimeSpan.FromSeconds(3) - _music.Time.GetElapsedTime(Math.Max(first.Since, _lostAt));
            if (left > TimeSpan.Zero && !_disposed) await Task.Delay(left, _music.Time);
            else { _line.Remove(first); first.Reply.TrySetResult(new(false, Session.Rev, InVain)); }
        }
        _lineWaits = false;
    }

    /// <summary>The session, as this connection began with it, is as it was when that was asked for, or nobody has played, paused,
    /// sought or gone to a song since: nothing is done twice, and nobody's later press undone. (Not the session of now: this
    /// device has told what plays here, and others in the line went before. The time of the press is the earlier of what it was
    /// taken for then and what it is by this connection's word of the server's clock: what was known then may have been old.)</summary>
    private bool StillSo(InLine one) => _welcomed.Rev == one.Session.Rev
        || (one.Action is "play" or "pause" or "seek" or "next" or "previous" or "jump" or "playContext" && _welcomed.At <= Math.Min(one.Now, ServerTimeOf(one.At)));

    /// <summary>The connection is there, and the server knows what was pressed here. What was pressed about the music here is not
    /// for another device that has begun to play meanwhile; a song or an album picked is. A seek waits for the answer to the song
    /// asked for before it: whether it is still about the song that plays shows then. (Both from before this connection: it is not.)</summary>
    private void SendLine()
    {
        bool song = false;
        while (_line.Count > 0 && _line[0] is var next)
        {
            _line.RemoveAt(0);
            if (next.AnotherSong) SeekIsOver(next);
            if (next.Here && !IsActiveHere && Session.Playing && next.Action is "play" or "pause" or "seek" or "next" or "previous") next.Reply.TrySetResult(new(false, Session.Rev, "elsewhere"));
            else if (next.IsOver?.Invoke() == true || (song && next.Action == "seek" && next.Connection != Connection)) next.Reply.TrySetResult(new(true, Session.Rev)); // (a place in the song before)
            else if (next.Action == "seek" && _songsOut > 0) _ = WaitForSongAsync(next);
            else if (StoppedSince(next))
            {
                if (next.AnotherSong && !IsDone(next)) SayNoAnswer(); // (else it would be gone without a word)
                next.Reply.TrySetResult(new(false, Session.Rev, "stopped"));
            }
            else if (_pastNext && next is { Again: true, Action: "next" }) // (the song ended here meanwhile, so the next plays)
            {
                _pastNext = false;
                next.Reply.TrySetResult(new(true, Session.Rev));
            }
            else if (!next.Again || StillSo(next))
            {
                song |= next.AnotherSong;
                _ = Send(next, next.Action, next.Fields?.Invoke());
                // (what was pressed after it follows it: the new song waits. Unless that waits in the line itself)
                if (next is { Again: true, AnotherSong: true } && next.Presses != _music.LastPress.Number && PlaysHere && !_line.Any(x => x.Action is "play" or "pause")) _music.TellLastPress();
            }
            // it was done, and the session stopped because this device was away: the new song is to be heard here, as the one before
            else if (next is { AnotherSong: true, Sounds: true } && _sounded && StoppedWithoutUs(next) && !PausedSince(next)) _ = Send(next, "play", new { rev = Session.Rev });
            else next.Reply.TrySetResult(IsDone(next) ? new(true, Session.Rev) : new(false, Session.Rev, NotAgain));
        }
        bool IsDone(InLine one) => one.IsDone?.Invoke(_welcomed) ?? (one.Action == "play" ? _welcomed.Playing : one.Action == "pause" && !_welcomed.Playing);
        async Task Send(InLine one, string action, object? fields)
        {
            try { one.Reply.TrySetResult(await CommandAsync(action, fields, action == "play")); }
            catch (Exception ex) { one.Reply.TrySetException(ex); }
        }
    }

    /// <summary>The connection is tried again now, not when it is due: somebody wants something.</summary>
    internal void ReconnectNow() { if (!IsConnected) _client.ReconnectNow(); }

    public void Send(string action, object? fields = null, Func<PlaybackSession, bool>? isDone = null) => _ = SendAsync(action, () => fields, isDone: isDone);

    /// <summary>The server answers again (MusicService's requests): the session's connection is tried at once too.</summary>
    private void OnServerReachable() { if (!_disposed && _music.IsOnline && !IsConnected) _client.ReconnectNow(); }

    private void SayNoAnswer()
    {
        if (_noAnswerSaidAt is { } at && _music.Time.GetElapsedTime(at) < TimeSpan.FromSeconds(1)) return; // (once for several)
        _noAnswerSaidAt = _music.Time.GetTimestamp();
        _music.RaiseToast(new("服务器没有回应，稍后再试。", true));
    }
    private long? _noAnswerSaidAt;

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
    }, isDone: s => s.Playing && s.Context is { } now && now.Kind == context.Kind && now.Id == context.Id && (startId is null || s.Current?.TrackId == startId));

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
    }, isDone: s => s.Mode == SessionModes.Of(order));

    /// <summary>Moves playback to that device (rule 4); the one it leaves stops. Playing as before unless said.</summary>
    public void Transfer(string deviceId, bool? play = null) => _ = SendAsync("transfer", () => new { to = deviceId, play }, isDone: s => s.ActiveDevice == deviceId);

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
        _ = ToldAsync(_client.ReportAsync(evt, key, at, _appliedRev, durationMs, now, heard), heard, says, _music.Seeks);
    }

    /// <summary>How long this device made sound in a play (any device: one that just left a song).</summary>
    public void Tell(SessionHeard heard) { if (IsConnected) _ = ToldAsync(_client.HeardAsync(heard), heard); }

    /// <summary>The server takes what was heard also when it refuses the rest of the report.</summary>
    private async Task ToldAsync(Task<SessionReply> sent, SessionHeard? heard, SessionAsLeft.Report? says = null, int seeks = 0)
    {
        var reply = await sent;
        if (reply.Code is "offline" or "timeout") return;
        if (heard is not null) _music.Heard.Told(heard);
        _left.Answered(says);
        if (says is null || _disposed) return;
        if (reply.Code == "stale") _music.SayAgain(); else if (reply.Ok) _music.SeekIsTold(seeks);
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
