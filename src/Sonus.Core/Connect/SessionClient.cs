using System.Collections.Concurrent;
using System.Net.WebSockets;
using System.Security.Cryptography;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;
using System.Text.RegularExpressions;

namespace Sonus.Core.Connect;

/// <summary>The song a session plays: the queue entry it was when it became current (its key, kept while it plays), the
/// song, and whether it was queued by hand.</summary>
public sealed record SessionCurrent(string Key, string TrackId, bool Manual);

/// <summary>What any device shows of the current song without looking it up.</summary>
public sealed record SessionNow(string? Title, string? Artist, string? Album, string? AlbumId, string? CoverArt);

public sealed record SessionDeviceRef(string Id, string Name);

/// <summary>
/// The user's one playback session (docs/protocol/connect.md, Session), as the server holds it: what plays, where, the
/// position at the server's time <see cref="At"/>, the order. The server is its only source of truth.
/// </summary>
public sealed record PlaybackSession
{
    public long Rev { get; init; }
    /// <summary>The device that plays; null: nothing plays (rules 6, 7).</summary>
    public string? ActiveDevice { get; init; }
    /// <summary>The device that played last (while one plays: that one).</summary>
    public SessionDeviceRef? LastDevice { get; init; }
    public SessionCurrent? Current { get; init; }
    /// <summary>What follows when the current song ends, to preload; null when that is not known.</summary>
    public string? Next { get; init; }
    public bool Playing { get; init; }
    public long PositionMs { get; init; }
    public long At { get; init; }
    public long DurationMs { get; init; }
    public SessionNow? Now { get; init; }
    public string Mode { get; init; } = "default";
    public bool StopAfterCurrent { get; init; }
    public ConnectContext? Context { get; init; }
    public long QueueRev { get; init; }
    /// <summary>The number of this play: another whenever a song begins, the same one again included (0: an older server).</summary>
    public long Play { get; init; }

    /// <summary>The position at the server's time <paramref name="serverNow"/>. While playing it moves on, up to the song's
    /// end: the library's length, or the position the active device said last when that is further (a file can be longer
    /// than the library says).</summary>
    public long PositionAt(long serverNow)
    {
        long p = Playing ? PositionMs + Math.Max(0, serverNow - At) : PositionMs;
        return DurationMs > 0 ? Math.Min(p, Math.Max(DurationMs, PositionMs)) : p;
    }

    /// <summary>The position was moved since the session was as <paramref name="was"/>: it did not go on from there (or stand
    /// still). <paramref name="by"/>: how far off is nothing yet (ms).</summary>
    public bool JumpedSince(PlaybackSession was, long by) => Math.Abs(was.PositionAt(At) - PositionMs) > by;
}

public sealed record SessionManual(string Key, string TrackId);

/// <summary>The session's queue: the context in playback order, the pointer to its current song, the songs queued by hand.</summary>
public sealed record SessionQueue(long QueueRev, IReadOnlyList<string> Order, int Pointer, IReadOnlyList<SessionManual> Manual)
{
    public static readonly SessionQueue Empty = new(0, [], -1, []);
}

/// <summary>One of the user's connected devices (this one included).</summary>
public sealed record SessionDevice(string Id, string Name, string Kind, string Client, bool CanPlay, long ConnectedAt, double Volume, bool Muted);

/// <summary>What a device that was active and kept playing through a network loss says when it reconnects; the key is the
/// entry it means (one that went on to the next song by itself names the entry the session still has).</summary>
public sealed record SessionResume(long Rev, bool Playing, long PositionMs, string? Key = null);

/// <summary>The server's answer to a message: applied (the session's rev then), or an error code and message.</summary>
public sealed record SessionReply(bool Ok, long Rev, string? Code = null, string? Message = null);

/// <summary>The protocol's names of the playback orders.</summary>
public static class SessionModes
{
    public static string Of(PlaybackOrder order) => order switch
    {
        PlaybackOrder.RepeatPlaylist => "repeatAll", PlaybackOrder.RepeatTrack => "repeatOne", PlaybackOrder.Random => "random",
        PlaybackOrder.ShuffleTracks => "shuffleTracks", PlaybackOrder.ShuffleAlbums => "shuffleAlbums", PlaybackOrder.ShuffleFolders => "shuffleFolders",
        _ => "default",
    };

    public static PlaybackOrder Parse(string? mode) => mode switch
    {
        "repeatAll" => PlaybackOrder.RepeatPlaylist, "repeatOne" => PlaybackOrder.RepeatTrack, "random" => PlaybackOrder.Random,
        "shuffleTracks" => PlaybackOrder.ShuffleTracks, "shuffleAlbums" => PlaybackOrder.ShuffleAlbums, "shuffleFolders" => PlaybackOrder.ShuffleFolders,
        _ => PlaybackOrder.Default,
    };

    /// <summary>At most <paramref name="limit"/> songs of a context (the protocol's limit): a window of them in their own
    /// order that holds the start song (from 100 before it), or the first ones. The server does the same. With them the place
    /// of the start song in the window: the copy at <paramref name="startIndex"/> when that is the song, else its first one.</summary>
    public static (IReadOnlyList<string> Ids, int? StartIndex) Window(IReadOnlyList<string> ids, string? startId, int? startIndex = null, int limit = 10_000)
    {
        int at = startId is null ? -1 : startIndex is { } i && i >= 0 && i < ids.Count && ids[i] == startId ? i : ids.ToList().IndexOf(startId);
        int from = ids.Count <= limit || at < 0 ? 0 : Math.Max(0, Math.Min(at - 100, ids.Count - limit));
        return (ids.Count <= limit ? ids : ids.Skip(from).Take(limit).ToList(), at < 0 ? null : at - from);
    }
}

/// <summary>What a <see cref="SessionClient"/> gets from outside: the clock and its connections. Tests have their own.</summary>
public sealed class SessionTransport
{
    public TimeProvider Time { get; init; } = TimeProvider.System;
    /// <summary>How long an answer is waited for while nothing else comes, too. After that the connection is gone, whether
    /// anybody has noticed or not (the computer slept, the network is another one): it is dropped and made anew. Up to three
    /// times as long on a slow one, or when something else comes.</summary>
    public TimeSpan ReplyTimeout { get; init; } = TimeSpan.FromSeconds(10);
    /// <summary>Opens a WebSocket.</summary>
    public Func<Uri, CancellationToken, Task<WebSocket>> OpenAsync { get; init; } = async (address, stop) =>
    {
        var ws = new ClientWebSocket();
        ws.Options.KeepAliveInterval = TimeSpan.FromSeconds(25);
        try { await ws.ConnectAsync(address, stop).ConfigureAwait(false); return ws; }
        catch { ws.Dispose(); throw; }
    };
    /// <summary>Everything happens in turn, on one thread, and what one thing sets off runs through this (a test's clock);
    /// null: on the thread pool.</summary>
    internal Action<Action>? InTurn { get; init; }
}

/// <summary>
/// Sonus Connect version 2, the client side (docs/protocol/connect.md): a WebSocket on rest/connect?protocol=2 that shows
/// this device the user's one playback session, its queue and devices, and carries this device's commands and, while it
/// is the active device, its reports. It keeps itself connected (backoff 1 s doubling to 30 s) until disposed, and says
/// <see cref="Resume"/>'s answer in each hello. Events come on a background thread, in the order the server sent them.
/// </summary>
public sealed partial class SessionClient : IAsyncDisposable
{
    public const int Version = 2;
    private static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web) { DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull };

    private readonly SubsonicClient _client;
    private readonly string _name, _kind, _clientName;
    private readonly bool _canPlay;
    private readonly SessionTransport _transport;
    private readonly CancellationTokenSource _stop = new();
    private readonly SemaphoreSlim _sending = new(1, 1);
    private readonly ConcurrentDictionary<string, TaskCompletionSource<SessionReply>> _waiting = new();
    private WebSocket? _ws;
    private TaskCompletionSource _over = new(); // the connection that is open has ended
    private Task? _loop;
    private long _offset; // server clock − ours, ms
    private int _refs;
    private volatile IReadOnlySet<string> _can = new HashSet<string>();
    private TaskCompletionSource _woken; // cuts the wait between two attempts short
    private long _cameAt;                // when the last message came
    private long _patience;              // how long an answer is waited for (ticks): twice as long as the latest took

    /// <param name="deviceId">This device's own id, made once per installation and kept (<see cref="NewDeviceId"/>).</param>
    /// <param name="name">How the other devices list this one ("书房电脑").</param>
    /// <param name="kind">desktop, web, phone, tablet, speaker or other.</param>
    /// <param name="canPlay">False: a remote that never plays.</param>
    /// <param name="clientName">The app and its version ("Sonus 0.6.0 (Windows)").</param>
    public SessionClient(SubsonicClient client, string deviceId, string name, string kind = "desktop", bool canPlay = true, string? clientName = null, SessionTransport? transport = null)
    {
        if (!IsValidId(deviceId)) throw new ArgumentException("A device id is 8–64 letters, digits, _ or -.", nameof(deviceId));
        _client = client; DeviceId = deviceId; _name = name; _kind = kind; _canPlay = canPlay; _clientName = clientName ?? client.ClientName;
        _transport = transport ?? new();
        _woken = new(Later);
    }

    /// <summary>How what waits goes on: on the thread pool, not in the middle of what it waited for.</summary>
    private TaskCreationOptions Later => _transport.InTurn is null ? TaskCreationOptions.RunContinuationsAsynchronously : TaskCreationOptions.None;

    /// <summary>The server offers version 2 (getOpenSubsonicExtensions, read when connecting).</summary>
    public static bool Supported(SubsonicClient client) => client.ExtensionVersions.TryGetValue(ConnectClient.Extension, out var v) && v.Contains(Version);

    [GeneratedRegex("^[A-Za-z0-9_-]{8,64}$")] private static partial Regex IdPattern();
    public static bool IsValidId(string? id) => id is not null && IdPattern().IsMatch(id);

    /// <summary>A new random device id (22 characters).</summary>
    public static string NewDeviceId() => Convert.ToBase64String(RandomNumberGenerator.GetBytes(16)).TrimEnd('=').Replace('+', '-').Replace('/', '_');

    public string DeviceId { get; }
    public bool IsConnected { get; private set; }
    /// <summary>Whether the server does something the first version 2 did not (<c>welcome</c>'s <c>can</c>): <c>arrange</c>,
    /// <c>startIndex</c>, <c>counts</c>, <c>marks</c>.</summary>
    public bool ServerCan(string what) => _can.Contains(what);
    /// <summary>The session as last heard (kept while reconnecting).</summary>
    public PlaybackSession Session { get; private set; } = new();
    public SessionQueue Queue { get; private set; } = SessionQueue.Empty;
    public IReadOnlyList<SessionDevice> Devices { get; private set; } = [];
    /// <summary>This device is the session's active device (as last heard).</summary>
    public bool IsActive => Session.ActiveDevice == DeviceId;

    /// <summary>The server's clock now (ms since the Unix epoch), for <see cref="PlaybackSession.PositionAt"/>.</summary>
    public long ServerNow => ServerTimeOf(_transport.Time.GetUtcNow());

    /// <summary>The server's clock (ms) at that time of this device's.</summary>
    public long ServerTimeOf(DateTimeOffset here) => here.ToUnixTimeMilliseconds() + Interlocked.Read(ref _offset);

    /// <summary>Asked on every (re)connect: what to say as <c>resume</c> (null: nothing). Called on a background thread.</summary>
    public Func<SessionResume?>? Resume { get; set; }

    /// <summary>Asked on every (re)connect: this device's volume, said in the hello. Called on a background thread.</summary>
    public Func<(double Volume, bool Muted)>? VolumeNow { get; set; }

    public event Action<bool>? ConnectionChanged;
    /// <summary>The session changed (or arrived with a welcome).</summary>
    public event Action? SessionChanged;
    public event Action? QueueChanged;
    public event Action? DevicesChanged;
    /// <summary>Another device changed this one's volume (volume, muted, from whom).</summary>
    public event Action<double?, bool?, string>? VolumeAsked;
    /// <summary>A like, a rating or a play of the user was written on the server (docs/protocol/connect.md, Marks).</summary>
    public event Action? MarksChanged;
    /// <summary>An error from the server (code, message), also those answering a message that is waited for.</summary>
    public event Action<string, string>? Failed;

    public void Start() => _loop ??= _transport.InTurn is null ? Task.Run(() => RunAsync(_stop.Token)) : RunAsync(_stop.Token);

    /// <summary>Tries again now rather than after the backoff (the server is reachable again, or the user wants something).</summary>
    public void ReconnectNow()
    {
        var woken = _woken;
        if (_transport.InTurn is { } later) later(() => woken.TrySetResult()); else woken.TrySetResult();
    }

    /// <summary>A command (any device): its action and fields, as in connect.md. Answers when the server applied or
    /// refused it (code "offline" without a connection, "timeout" without an answer: the connection is dropped then).</summary>
    public Task<SessionReply> CommandAsync(string action, object? fields = null) => RequestAsync("command", fields, ("action", action));

    /// <summary>A report (the active device only): what really happened to the entry <paramref name="key"/>, and how long
    /// this device has made sound in its play.</summary>
    public Task<SessionReply> ReportAsync(string evt, string key, long positionMs, long rev, long? durationMs = null, SessionNow? now = null, SessionHeard? heard = null) =>
        RequestAsync("report", new { key, positionMs, rev, durationMs, now, heard }, ("event", evt));

    /// <summary>How long this device made sound in a play, and nothing else (any device: one that just left a song).</summary>
    public Task<SessionReply> HeardAsync(SessionHeard heard) => RequestAsync("report", new { heard }, ("event", "heard"));

    /// <summary>This device's own volume, on every change.</summary>
    public Task<SessionReply> DeviceAsync(double volume, bool muted) => RequestAsync("device", new { volume, muted });

    private async Task<SessionReply> RequestAsync(string type, object? fields, params (string Key, string Value)[] head)
    {
        var ws = _ws;
        if (ws is null || ws.State != WebSocketState.Open || !IsConnected) return new SessionReply(false, Session.Rev, "offline", "未连接到服务器。");
        string reference = Interlocked.Increment(ref _refs).ToString(System.Globalization.CultureInfo.InvariantCulture);
        var message = new JsonObject { ["type"] = type, ["ref"] = reference };
        foreach (var (k, v) in head) message[k] = v;
        if (fields is not null && JsonSerializer.SerializeToNode(fields, Json) is JsonObject extra)
            foreach (var (k, v) in extra) message[k] = v?.DeepClone();
        var waiter = new TaskCompletionSource<SessionReply>(Later);
        _waiting[reference] = waiter;
        try
        {
            long sent = _transport.Time.GetTimestamp();
            if (!await SendAsync(ws, message).ConfigureAwait(false)) return new SessionReply(false, Session.Rev, "offline", "未连接到服务器。");
            return await IsAnsweredAsync(ws, waiter.Task, sent).ConfigureAwait(false) ? waiter.Task.Result : new SessionReply(false, Session.Rev, "timeout", "服务器没有回应。");
        }
        catch (OperationCanceledException) { return new SessionReply(false, Session.Rev, "offline", "未连接到服务器。"); }
        finally { _waiting.TryRemove(reference, out _); }
    }

    /// <summary>Waits for the answer to what was sent then. False: none came in time, and the connection is given up; or the
    /// client is done. On a slow connection the next answer is waited for longer.</summary>
    private async Task<bool> IsAnsweredAsync(WebSocket ws, Task answer, long sent)
    {
        while (!answer.IsCompleted && !_stop.IsCancellationRequested)
        {
            // (something else came since: the connection is there, and the way is long. Not for ever)
            long came = Interlocked.Read(ref _cameAt);
            var (left, atMost) = (Patience - _transport.Time.GetElapsedTime(Math.Max(sent, came)), 3 * Patience - _transport.Time.GetElapsedTime(sent));
            if (atMost < left) left = atMost;
            if (left > TimeSpan.Zero) { await Task.WhenAny(answer, Task.Delay(left, _transport.Time, _stop.Token)).ConfigureAwait(false); continue; }
            if (Interlocked.CompareExchange(ref _ws, null, ws) == ws) { WaitsFor(2 * Patience); ReconnectNow(); ws.Abort(); }
            return false;
        }
        if (!answer.IsCompleted) return false;
        if (_ws == ws) WaitsFor(2 * _transport.Time.GetElapsedTime(sent)); // (else the connection was closed)
        return true;
    }

    private TimeSpan Patience => TimeSpan.FromTicks(Math.Max(_transport.ReplyTimeout.Ticks, Interlocked.Read(ref _patience)));
    private void WaitsFor(TimeSpan patience) => Interlocked.Exchange(ref _patience, Math.Min(patience.Ticks, 3 * _transport.ReplyTimeout.Ticks));

    private async Task<bool> SendAsync(WebSocket ws, JsonNode message)
    {
        byte[] data = JsonSerializer.SerializeToUtf8Bytes(message, Json);
        try { await _sending.WaitAsync(_stop.Token).ConfigureAwait(false); }
        catch (OperationCanceledException) { return false; }
        try { await ws.SendAsync(data, WebSocketMessageType.Text, true, _stop.Token).ConfigureAwait(false); return true; }
        catch (Exception ex) when (ex is WebSocketException or OperationCanceledException or ObjectDisposedException or InvalidOperationException) { return false; } // the loop sees it and reconnects
        finally { _sending.Release(); }
    }

    private Uri Address()
    {
        string url = _client.Url("connect") + "&protocol=2";
        return new Uri(url.StartsWith("https:", StringComparison.OrdinalIgnoreCase) ? "wss:" + url[6..] : "ws:" + url[5..]);
    }

    /// <summary>Opens a connection; not for longer than an answer is waited for at most.</summary>
    private async Task<WebSocket> OpenAsync(CancellationToken stop)
    {
        using var late = new CancellationTokenSource(3 * _transport.ReplyTimeout, _transport.Time);
        using var either = CancellationTokenSource.CreateLinkedTokenSource(stop, late.Token);
        return await _transport.OpenAsync(Address(), either.Token).ConfigureAwait(false);
    }

    private async Task RunAsync(CancellationToken stop)
    {
        var wait = TimeSpan.FromSeconds(1);
        while (!stop.IsCancellationRequested)
        {
            try
            {
                using var ws = await OpenAsync(stop).ConfigureAwait(false);
                _over = new(Later);
                _ws = ws;
                var hello = new JsonObject { ["type"] = "hello", ["deviceId"] = DeviceId, ["name"] = _name, ["kind"] = _kind, ["canPlay"] = _canPlay, ["client"] = _clientName, ["can"] = new JsonArray("marks") };
                if (VolumeNow is { } said) { var (volume, muted) = said(); hello["volume"] = Math.Round(volume, 3); hello["muted"] = muted; }
                if (Resume?.Invoke() is { } resume) hello["resume"] = JsonSerializer.SerializeToNode(resume, Json);
                long asked = _transport.Time.GetTimestamp();
                if (await SendAsync(ws, hello).ConfigureAwait(false))
                {
                    var welcome = new TaskCompletionSource(Later);
                    _ = IsAnsweredAsync(ws, Task.WhenAny(welcome.Task, _over.Task), asked);
                    await ReceiveAsync(ws, stop, () => { wait = TimeSpan.FromSeconds(1); welcome.TrySetResult(); }).ConfigureAwait(false);
                }
            }
            catch (OperationCanceledException) when (stop.IsCancellationRequested) { break; }
            // (OperationCanceledException: also what reading from an aborted connection throws)
            catch (Exception ex) when (ex is WebSocketException or HttpRequestException or IOException or JsonException or InvalidOperationException or KeyNotFoundException or OperationCanceledException) { }
            finally
            {
                _ws = null;
                _over.TrySetResult();
                // (in the order they were sent in: some are sent once more)
                foreach (var (_, w) in _waiting.OrderBy(w => int.Parse(w.Key, System.Globalization.CultureInfo.InvariantCulture))) w.TrySetResult(new SessionReply(false, Session.Rev, "timeout", "连接断开了。"));
                if (IsConnected) { IsConnected = false; ConnectionChanged?.Invoke(false); }
            }
            using var waiting = CancellationTokenSource.CreateLinkedTokenSource(stop);
            await Task.WhenAny(_woken.Task, Task.Delay(wait, _transport.Time, waiting.Token)).ConfigureAwait(false);
            waiting.Cancel();
            wait = TimeSpan.FromSeconds(_woken.Task.IsCompleted ? 1 : Math.Min(30, wait.TotalSeconds * 2));
            if (_woken.Task.IsCompleted) _woken = new(Later);
        }
    }

    private async Task ReceiveAsync(WebSocket ws, CancellationToken stop, Action welcomed)
    {
        var buffer = new byte[64 * 1024];
        using var message = new MemoryStream();
        while (ws.State is WebSocketState.Open or WebSocketState.CloseSent) // (after a goodbye: until the server has closed its side)
        {
            var r = await ws.ReceiveAsync(buffer, stop).ConfigureAwait(false);
            if (r.MessageType == WebSocketMessageType.Close) return;
            Interlocked.Exchange(ref _cameAt, _transport.Time.GetTimestamp());
            message.Write(buffer, 0, r.Count);
            if (!r.EndOfMessage) continue;
            if (r.MessageType == WebSocketMessageType.Text && Handle(message.ToArray())) welcomed();
            message.SetLength(0);
        }
    }

    /// <summary>One message from the server; true for the welcome.</summary>
    private bool Handle(byte[] data)
    {
        using var doc = JsonDocument.Parse(data);
        var root = doc.RootElement;
        string? type = root.TryGetProperty("type", out var t) ? t.GetString() : null;
        SetClock(root);
        switch (type)
        {
            case "welcome":
                _can = Strings(root, "can");
                Queue = Read<SessionQueue>(root, "queue") ?? SessionQueue.Empty;
                Session = Read<PlaybackSession>(root, "session") ?? new();
                Devices = Read<List<SessionDevice>>(root, "devices") ?? [];
                IsConnected = true;
                ConnectionChanged?.Invoke(true);
                QueueChanged?.Invoke(); SessionChanged?.Invoke(); DevicesChanged?.Invoke();
                return true;
            case "session":
                if (Read<PlaybackSession>(root, "session") is { } s && s.Rev >= Session.Rev) { Session = s; SessionChanged?.Invoke(); }
                break;
            case "queue":
                if (Read<SessionQueue>(root, "queue") is { } q && q.QueueRev >= Queue.QueueRev) { Queue = q; QueueChanged?.Invoke(); }
                break;
            case "devices":
                Devices = Read<List<SessionDevice>>(root, "devices") ?? [];
                DevicesChanged?.Invoke();
                break;
            case "marks":
                MarksChanged?.Invoke();
                break;
            case "deviceCommand":
                if (root.TryGetProperty("action", out var a) && a.GetString() == "volume")
                    VolumeAsked?.Invoke(root.TryGetProperty("volume", out var v) && v.TryGetDouble(out double vol) ? vol : null,
                        root.TryGetProperty("muted", out var m) && m.ValueKind is JsonValueKind.True or JsonValueKind.False ? m.GetBoolean() : null,
                        root.TryGetProperty("from", out var f) ? f.GetString() ?? "" : "");
                break;
            case "ack":
                if (Ref(root) is { } ack && _waiting.TryGetValue(ack, out var done)) done.TrySetResult(new SessionReply(true, root.TryGetProperty("rev", out var rev) ? rev.GetInt64() : Session.Rev));
                break;
            case "error":
                string code = root.TryGetProperty("code", out var c) ? c.GetString() ?? "" : "", text = root.TryGetProperty("message", out var mm) ? mm.GetString() ?? "" : "";
                if (Ref(root) is { } failed && _waiting.TryGetValue(failed, out var w)) w.TrySetResult(new SessionReply(false, Session.Rev, code, text));
                Failed?.Invoke(code, text);
                break;
        }
        return false;
    }

    private static T? Read<T>(JsonElement root, string name) where T : class =>
        root.TryGetProperty(name, out var e) && e.ValueKind != JsonValueKind.Null ? e.Deserialize<T>(Json) : null;

    private static HashSet<string> Strings(JsonElement root, string name) =>
        root.TryGetProperty(name, out var e) && e.ValueKind == JsonValueKind.Array ? e.EnumerateArray().Where(x => x.ValueKind == JsonValueKind.String).Select(x => x.GetString()!).ToHashSet() : [];

    private static string? Ref(JsonElement root) => root.TryGetProperty("ref", out var r) && r.ValueKind == JsonValueKind.String ? r.GetString() : null;

    private void SetClock(JsonElement root)
    {
        if (root.TryGetProperty("serverTime", out var s) && s.TryGetInt64(out long server))
            Interlocked.Exchange(ref _offset, server - _transport.Time.GetUtcNow().ToUnixTimeMilliseconds());
    }

    public async ValueTask DisposeAsync()
    {
        // a goodbye first: the server then knows this device left on purpose (no grace period), then the loop stops
        if (_ws is { State: WebSocketState.Open } ws)
        {
            using var wait = new CancellationTokenSource(TimeSpan.FromSeconds(2), _transport.Time);
            bool mine = false;
            try
            {
                await _sending.WaitAsync(wait.Token).ConfigureAwait(false); // after what is being sent (the last of what was heard)
                mine = true;
                var over = _over.Task;
                await ws.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "bye", wait.Token).ConfigureAwait(false);
                // until the server has closed its side: it has read everything then (a connection torn down before that takes
                // with it what is still on the way)
                await over.WaitAsync(wait.Token).ConfigureAwait(false);
            }
            catch (Exception ex) when (ex is WebSocketException or ObjectDisposedException or OperationCanceledException or InvalidOperationException) { }
            finally { if (mine) _sending.Release(); }
        }
        _stop.Cancel();
        if (_loop is not null) { try { await _loop.ConfigureAwait(false); } catch (OperationCanceledException) { } }
    }
}
