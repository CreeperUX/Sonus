using System.Collections.Specialized;
using System.Diagnostics;
using System.Net;
using System.Net.WebSockets;
using System.Text;
using System.Text.Json.Nodes;
using System.Web;
using Microsoft.UI.Dispatching;
using Sonus.Core.Connect;
using Sonus.Playback;
using Sonus.Services;

namespace Sonus.Core.Tests;

/// <summary>The protocol's reference server (tools/demo-server/connect-session.mjs) in a Node.js process: one for a class of
/// tests, whose worlds take turns with it.</summary>
public sealed class ReferenceServer : IDisposable
{
    private readonly Process _node;

    public ReferenceServer()
    {
        var utf8 = new UTF8Encoding(false);
        _node = Process.Start(new ProcessStartInfo("node", $"\"{Path.Combine(Repo.Root, "tests", "Sonus.Core.Tests", "World", "bridge.mjs")}\"")
        {
            RedirectStandardInput = true, RedirectStandardOutput = true, StandardInputEncoding = utf8, StandardOutputEncoding = utf8, UseShellExecute = false, CreateNoWindow = true,
        })!;
    }

    internal JsonObject Ask(JsonObject question)
    {
        _node.StandardInput.WriteLine(question.ToJsonString());
        _node.StandardInput.Flush();
        return JsonNode.Parse(_node.StandardOutput.ReadLine() ?? throw new InvalidOperationException("the reference server ended"))!.AsObject();
    }

    public void Dispose()
    {
        _node.StandardInput.Close();
        if (!_node.WaitForExit(2000)) _node.Kill();
        _node.Dispose();
    }
}

/// <summary>
/// The app's own player and session (src/Sonus/Services/MusicService.cs, SessionService.cs) and the protocol's reference
/// server together, with the clock, the window's thread, the audio engine and the network in the test's hands: what goes wrong
/// between them shows only when both run, with an answer that comes late, a connection that breaks, a song that cannot play.
/// The web client's tests have the same (web/test/world.mjs).
/// </summary>
public sealed class World : HttpMessageHandler
{
    private const string PhoneId = "a-phone-of-the-user", PcId = "this-computer-0";
    private readonly ReferenceServer _server;
    private readonly HashSet<string> _songs, _later;
    private readonly bool _connect;
    private readonly Dictionary<string, Socket> _open = [];
    private readonly List<Socket> _sockets = [];
    private readonly List<Pc> _pcs = [];
    private bool _phone;
    private long? _timer;

    /// <param name="songs">The library.</param>
    /// <param name="later">Songs added after the app read it.</param>
    /// <param name="can">What the server says it can do (null: everything).</param>
    /// <param name="old">A server from before plays had numbers.</param>
    public World(ReferenceServer server, string[] songs, string[]? later = null, bool connect = true, string[]? can = null, bool old = false, double seconds = 100)
    {
        SynchronizationContext.SetSynchronizationContext(null); // (the test runner's would send what waits to the thread pool)
        Log.Lines.Clear();
        (_server, _songs, _later, _connect, Seconds) = (server, [.. songs], [.. later ?? []], connect, seconds);
        var about = new JsonObject();
        foreach (string id in _songs.Concat(_later))
            about[id] = new JsonObject { ["title"] = id, ["artist"] = "a", ["album"] = "al " + id, ["albumId"] = "al-" + id, ["durationMs"] = (long)(seconds * 1000), ["folder"] = "" };
        Ask("new", null, new JsonObject { ["songs"] = about, ["can"] = old ? "nothing" : can is null ? null : new JsonArray([.. can.Select(c => (JsonNode)c)]) });
    }

    public Clock Clock { get; } = new();
    /// <summary>How long every song is.</summary>
    public double Seconds { get; }

    // ---------------------------------------------------------------- what goes wrong
    /// <summary>What happens to a song that is played (null: it plays).</summary>
    public Func<string, AudioEngine.Fault?> Broken { get; set; } = _ => null;
    /// <summary>No sound data comes, and nobody says so.</summary>
    public bool NoData { get; set; }
    /// <summary>No request reaches the server (its connection is another matter).</summary>
    public bool Down { get; set; }
    /// <summary>How long a request takes there and back, and a message over the connection one way (ms).</summary>
    public int HttpLag { get; set; } = 30;
    public int Lag { get; set; } = 20;
    /// <summary>How much later the app hears of the answer to a command than of the sessions the server sends (ms): that goes over the thread
    /// pool, the sessions straight to the window.</summary>
    public int AckLag { get; set; }
    /// <summary>How far the server's clock is from this one (ms).</summary>
    public int ServerClock { get; set; }
    private long ServerNow => Clock.GetUtcNow().ToUnixTimeMilliseconds() + ServerClock;
    private bool _reachable = true;

    /// <summary>The connection is dead: what is sent over it, either way, is lost, and nobody has noticed until it breaks.</summary>
    public void Die() => _sockets.ForEach(s => s.Dead = true);

    /// <summary>The connection breaks, and there is no other until <see cref="Back"/>.</summary>
    public void Drop()
    {
        _reachable = false;
        foreach (var (id, socket) in _open.ToList())
        {
            _open.Remove(id);
            Deliver(Ask("drop", id));
        }
        Break();
    }

    /// <summary>The server is started again (an upgrade): the session is as it was stored, and there is no connection until
    /// <see cref="Back"/>.</summary>
    public void Restart()
    {
        _reachable = _phone = false;
        _open.Clear();
        Ask("restart");
        Break();
    }

    private void Break()
    {
        foreach (var socket in _sockets.ToList()) socket.Break();
        _sockets.Clear();
    }

    /// <summary>A connection can be made again: the app finds out when it tries the next time.</summary>
    public void Back() => _reachable = true;

    // ---------------------------------------------------------------- the session on the server
    private JsonObject _state = null!;
    public JsonNode Session => _state["session"]!;
    public bool Playing => Session["playing"]!.GetValue<bool>();
    public string? Song => Session["current"]?["trackId"]?.GetValue<string>();
    public string? ActiveDevice => Session["activeDevice"]?.GetValue<string>();
    public bool PlaysHere => ActiveDevice == PcId;
    public string[] Queued => [.. _state["queue"]!["manual"]!.AsArray().Select(m => m!["trackId"]!.GetValue<string>())];
    public double Position { get { Ask("look"); return _state["position"]!.GetValue<double>() / 1000; } }
    /// <summary>The plays the server counted.</summary>
    public List<string> Plays { get; } = [];
    /// <summary>The plays the app counted itself.</summary>
    public string[] Scrobbled => [.. Calls.Where(c => c.Method == "scrobble" && c.Fields["submission"] == "true").Select(c => c.Fields["id"]!)];
    /// <summary>What the app sent over the connection.</summary>
    public List<JsonObject> Sent { get; } = [];
    public IEnumerable<string> Said => Sent.Select(What);
    public static string What(JsonObject m) => (m["event"] ?? m["action"] ?? m["type"])!.GetValue<string>();
    /// <summary>What went over the connection, both ways, for a test that failed.</summary>
    public List<string> Trace { get; } = [];
    private void Traced(string way, JsonObject m)
    {
        if (m["session"] is JsonObject s) Trace.Add($"{Clock.Ms / 1000.0:0.00} {way} {m["type"]} rev={s["rev"]} {s["current"]?["key"]} play={s["play"]} {(s["playing"]!.GetValue<bool>() ? "plays" : "paused")} {s["positionMs"]} on {s["activeDevice"]}");
        else if (way != "←") Trace.Add($"{Clock.Ms / 1000.0:0.00} {way} {What(m)} {m["key"]} {m["positionMs"]} rev={m["rev"]} {m["resume"]?.ToJsonString()}");
    }
    public List<(string Method, NameValueCollection Fields)> Calls { get; } = [];
    public Dictionary<string, List<string>> Playlists { get; } = [];

    /// <summary>The phone does something. It has connected before, and what it asks is on the server at once.</summary>
    public void Phone(string action, object? fields = null)
    {
        if (!_phone) Deliver(Ask("hello", PhoneId, new JsonObject { ["type"] = "hello", ["deviceId"] = PhoneId, ["name"] = "phone", ["kind"] = "phone", ["canPlay"] = true, ["client"] = "x" }));
        _phone = true;
        var m = fields is null ? [] : System.Text.Json.JsonSerializer.SerializeToNode(fields)!.AsObject();
        (m["type"], m["action"]) = ("command", action);
        Deliver(Ask("message", PhoneId, m));
    }

    public void PhonePlays(params string[] ids) => Phone("playContext", new { ids, context = new { kind = "album", id = "y", label = "y" } });
    public void PhoneQueues(params string[] ids) => Phone("add", new { ids });
    public void ToThePhone() => Phone("transfer", new { to = PhoneId });
    public void ToThePc() => Phone("transfer", new { to = PcId });
    /// <summary>The app on the phone is closed.</summary>
    public void PhoneLeaves() { Deliver(Ask("leave", PhoneId)); _phone = false; }

    private JsonArray Ask(string op, string? id = null, JsonNode? msg = null)
    {
        _state = _server.Ask(new JsonObject { ["op"] = op, ["now"] = ServerNow, ["id"] = id, ["msg"] = msg?.DeepClone() });
        // the server looks at its clock when it wants to (the end of a grace period)
        if (_state["timer"]?.GetValue<long>() is { } at && at != _timer) Clock.In(at - ServerNow, () => { _timer = null; Deliver(Ask("tick")); });
        _timer = _state["timer"]?.GetValue<long>();
        return _state["out"]!.AsArray();
    }

    private void Deliver(JsonArray outs)
    {
        foreach (var o in outs)
        {
            if (o!["play"] is { } play) { Plays.Add(play["trackId"]!.GetValue<string>()); continue; }
            if (o["to"]?.GetValue<string>() is not { } to || o["msg"] is not { } message || !_open.TryGetValue(to, out var socket)) continue;
            byte[] text = Encoding.UTF8.GetBytes(message.ToJsonString());
            Clock.In(Lag, () => { if (_open.GetValueOrDefault(to) == socket) socket.Arrive(text); });
        }
    }

    internal Task<WebSocket> OpenAsync(Uri address, CancellationToken stop)
    {
        var opened = new TaskCompletionSource<WebSocket>();
        Clock.In(Lag, () =>
        {
            if (!_reachable) { opened.TrySetException(new WebSocketException("no way there")); return; }
            var socket = new Socket(this);
            _sockets.Add(socket);
            opened.TrySetResult(socket);
        });
        return opened.Task;
    }

    /// <summary>The app's end of a connection.</summary>
    private sealed class Socket(World world) : WebSocket
    {
        private readonly Queue<byte[]> _arrived = new();
        private TaskCompletionSource<WebSocketReceiveResult>? _reading;
        private ArraySegment<byte> _into;
        private WebSocketState _state = WebSocketState.Open;
        private Exception? _why;
        private string? _id;

        public bool Dead { get; set; }
        public override WebSocketState State => _state;
        public override WebSocketCloseStatus? CloseStatus => null;
        public override string? CloseStatusDescription => null;
        public override string? SubProtocol => null;

        public override Task SendAsync(ArraySegment<byte> data, WebSocketMessageType type, bool end, CancellationToken stop)
        {
            if (_state != WebSocketState.Open) throw new WebSocketException("closed");
            var m = JsonNode.Parse(data)!.AsObject();
            world.Sent.Add(m);
            world.Traced(Dead ? "→ (lost)" : "→", m);
            if (!Dead) world.Clock.In(world.Lag, () =>
            {
                if (Dead || _state is not (WebSocketState.Open or WebSocketState.CloseSent)) return;
                if (What(m) == "hello") { _id = m["deviceId"]!.GetValue<string>(); world._open[_id] = this; world.Deliver(world.Ask("hello", _id, m)); }
                else if (_id is not null && world._open.GetValueOrDefault(_id) == this) world.Deliver(world.Ask("message", _id, m));
            });
            return Task.CompletedTask;
        }

        public override Task<WebSocketReceiveResult> ReceiveAsync(ArraySegment<byte> into, CancellationToken stop)
        {
            (_reading, _into) = (new(), into);
            var reading = _reading.Task;
            Hand();
            return reading;
        }

        public void Arrive(byte[] text) { if (Dead) return; var m = JsonNode.Parse(text)!.AsObject(); world.Traced("←", m); if (world.AckLag > 0 && (string?)m["type"] == "ack") world.Clock.In(world.AckLag, () => Read(text)); else Read(text); }
        private void Read(byte[] text) { _arrived.Enqueue(text); Hand(); }

        public void Break() => End(new WebSocketException("the connection broke"));

        private void End(Exception why)
        {
            if (_state is not (WebSocketState.Open or WebSocketState.CloseSent)) return;
            (_state, _why) = (WebSocketState.Aborted, why);
            Hand();
        }

        private void Hand()
        {
            if (_reading is not { } reading) return;
            if (_state == WebSocketState.Aborted) { _reading = null; reading.TrySetException(_why!); return; }
            if (_state == WebSocketState.Closed) { _reading = null; reading.TrySetResult(new(0, WebSocketMessageType.Close, true)); return; }
            if (!_arrived.TryDequeue(out var text)) return;
            _reading = null;
            text.CopyTo(_into.AsSpan());
            reading.TrySetResult(new(text.Length, WebSocketMessageType.Text, true));
        }

        /// <summary>A goodbye: the server closes its side once it has read it.</summary>
        public override Task CloseOutputAsync(WebSocketCloseStatus status, string? why, CancellationToken stop)
        {
            _state = WebSocketState.CloseSent;
            if (!Dead) world.Clock.In(world.Lag, () =>
            {
                if (_id is null || world._open.GetValueOrDefault(_id) != this) return;
                world._open.Remove(_id);
                world.Deliver(world.Ask("leave", _id));
                world.Clock.In(world.Lag, () => { _state = WebSocketState.Closed; Hand(); });
            });
            return Task.CompletedTask;
        }

        public override Task CloseAsync(WebSocketCloseStatus status, string? why, CancellationToken stop) => CloseOutputAsync(status, why, stop);
        /// <summary>The app gives the connection up: what reads from it hears of that in the way of the real one, and so does the
        /// server when there is a way there.</summary>
        public override void Abort()
        {
            End(new OperationCanceledException("Aborted"));
            if (!Dead) world.Clock.In(world.Lag, () =>
            {
                if (_id is null || world._open.GetValueOrDefault(_id) != this) return;
                world._open.Remove(_id);
                world.Deliver(world.Ask("drop", _id));
            });
        }
        public override void Dispose() { }
    }

    // ---------------------------------------------------------------- the Subsonic API
    protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken stop)
    {
        string method = request.RequestUri!.AbsolutePath.Split('/')[^1].Split('.')[0];
        var fields = HttpUtility.ParseQueryString(request.RequestUri.Query);
        Calls.Add((method, fields));
        var answer = new TaskCompletionSource<HttpResponseMessage>();
        bool lost = Down;
        Clock.In(HttpLag, () =>
        {
            if (lost || Down) answer.TrySetException(new HttpRequestException("no route"));
            else answer.TrySetResult(new(HttpStatusCode.OK) { Content = new ByteArrayContent(Encoding.UTF8.GetBytes(Answer(method, fields))) });
        });
        return answer.Task;
    }

    private JsonObject About(string id) => new()
    {
        ["id"] = id, ["title"] = id, ["album"] = "al " + id, ["albumId"] = "al-" + id, ["artist"] = "a", ["artistId"] = "ar", ["suffix"] = "mp3", ["duration"] = Seconds, ["track"] = 1,
    };

    private string Answer(string method, NameValueCollection fields)
    {
        var body = new JsonObject { ["status"] = "ok", ["version"] = "1.16.1", ["type"] = "sonus", ["openSubsonic"] = true };
        JsonArray Songs(IEnumerable<string> ids) => new([.. ids.Select(id => (JsonNode)About(id))]);
        string id = fields["id"] ?? fields["playlistId"] ?? "";
        switch (method)
        {
            case "getOpenSubsonicExtensions":
                body["openSubsonicExtensions"] = _connect ? new JsonArray(new JsonObject { ["name"] = "sonusConnect", ["versions"] = new JsonArray(1, 2) }) : [];
                break;
            case "search3": body["searchResult3"] = new JsonObject { ["song"] = Songs(fields["songOffset"] is null or "0" ? _songs : []) }; break;
            case "getScanStatus": body["scanStatus"] = new JsonObject { ["count"] = _songs.Count }; break;
            case "getSong" when _songs.Contains(id) || _later.Contains(id): body["song"] = About(id); break;
            case "getSong": (body["status"], body["error"]) = ("failed", new JsonObject { ["code"] = 70, ["message"] = "data not found" }); break;
            case "getSonusMarks": body["sonusMarks"] = new JsonObject { ["next"] = "1" }; break;
            case "getPlaylists": body["playlists"] = new JsonObject { ["playlist"] = new JsonArray([.. Playlists.Keys.Select(k => (JsonNode)new JsonObject { ["id"] = k, ["name"] = k, ["owner"] = "u" })]) }; break;
            case "getPlaylist": body["playlist"] = new JsonObject { ["id"] = id, ["entry"] = Songs(Playlists[id]) }; break;
            case "createPlaylist": Playlists[id] = [.. fields.GetValues("songId") ?? []]; break;
            case "updatePlaylist":
                foreach (int i in (fields.GetValues("songIndexToRemove") ?? []).Select(int.Parse).OrderDescending()) Playlists[id].RemoveAt(i);
                Playlists[id].AddRange(fields.GetValues("songIdToAdd") ?? []);
                break;
        }
        return new JsonObject { ["subsonic-response"] = body }.ToJsonString();
    }

    // ---------------------------------------------------------------- the app
    /// <summary>The app starts and connects.</summary>
    public Pc Start()
    {
        var pc = new Pc(this);
        _pcs.Add(pc);
        pc.Begin(new AppSettings { ConnectDeviceId = PcId });
        return pc;
    }

    /// <summary>Time passes until then (two minutes at most).</summary>
    public void Until(Func<bool> then)
    {
        for (long limit = Clock.Ms + 120_000; !then(); Run(5))
            if (Clock.Ms > limit) throw new TimeoutException("it did not happen: " + string.Join(' ', Said.TakeLast(20)));
    }

    /// <summary>Waits until that has ended, while the world's clock stands still. (What is cancelled when the app closes goes on on
    /// the thread pool, whose time is not the world's, and then on the window's thread.)</summary>
    public bool Ends(Task what)
    {
        for (int i = 0; i < 1000 && !what.IsCompleted; i++) { _pcs.ForEach(pc => pc.Window.Pump()); Task.WaitAny([what], 10); }
        return what.IsCompleted;
    }

    /// <summary>Time passes.</summary>
    public void Run(double ms)
    {
        long until = Clock.Ms + (long)ms;
        void Pump()
        {
            for (int rounds = 0; _pcs.Aggregate(false, (any, pc) => pc.Window.Pump() || any); rounds++)
                if (rounds > 20_000) throw new InvalidOperationException("The window's thread goes round and round.");
        }
        Pump();
        while (Clock.Next(until) is { } what) { what(); Pump(); }
        if (Clock.Strayed is { } where) throw new InvalidOperationException("something went on on another thread" + where);
        if (Log.Lines.Find(l => l.StartsWith("[ui]", StringComparison.Ordinal)) is { } thrown) throw new InvalidOperationException(thrown);
    }
}

/// <summary>The app: its player and its session, with a window's thread of its own.</summary>
public sealed class Pc
{
    private readonly World _world;

    internal Pc(World world) { _world = world; Window = new DispatcherQueue(world); }

    public DispatcherQueue Window { get; }
    public MusicService Music { get; private set; } = null!;
    public SessionService? Session { get; private set; }
    public AudioEngine Engine => Music.Engine;
    public List<string> Toasts { get; } = [];
    public PlayerState State => Music.State;
    public string? Song => Music.Current?.Id;

    internal void Begin(AppSettings settings)
    {
        var client = new SubsonicClient(new Login("https://music.invalid", "u", "s", "t"), "Sonus (tests)", new HttpClient(_world));
        bool started = false;
        Window.TryEnqueue(async () =>
        {
            Music = new MusicService(client, settings, Window, _world.Clock);
            Music.Toast += t => Toasts.Add(t.Text);
            await Music.StartAsync();
            if (SessionClient.Supported(client))
                Session = new SessionService(Music, Window, settings, "PC", new SessionTransport { Time = _world.Clock, OpenAsync = _world.OpenAsync, InTurn = what => _world.Clock.In(0, what) });
            started = true;
        });
        _world.Run(1000);
        if (!started) throw new InvalidOperationException("the app did not start: " + string.Join("; ", Log.Lines));
    }

    /// <summary>The person does something at the PC; then a while passes (ms).</summary>
    public void Do(Action<MusicService> what, double then = 400)
    {
        Window.TryEnqueue(() => what(Music));
        _world.Run(then);
    }

    /// <summary>As <see cref="Do(Action{MusicService}, double)"/>, for what ends later. Its result must be there by then.</summary>
    public T Do<T>(Func<MusicService, Task<T>> what, double then = 1000)
    {
        Task<T>? done = null;
        Do(m => { done = what(m); }, then);
        if (done is not { IsCompleted: true }) throw new TimeoutException();
        return done.GetAwaiter().GetResult();
    }

    public void Do(Func<MusicService, Task> what, double then = 1000) => Do(async m => { await what(m); return true; }, then);

    public void Play(params string[] ids) => PlayAt(0, ids);
    public void PlayAt(int index, params string[] ids) => Do(m => m.Play(new PlayContext("album", "x", "x"), ids, ids[index], index: index));

    /// <summary>The window is closed: everything ends in the order MainWindow has.</summary>
    public Task Close()
    {
        Task goodbye = Task.CompletedTask;
        Window.Closed = true;
        Do(m => { goodbye = Session?.LeaveAsync() ?? Task.CompletedTask; m.Dispose(); }, 0);
        return goodbye;
    }
}
