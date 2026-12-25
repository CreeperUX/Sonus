using Sonus.Playback;
using Sonus.Services;
using Fault = Sonus.Playback.AudioEngine.Fault;

namespace Sonus.Core.Tests;

/// <summary>
/// The player and the session's server through whatever may happen, in an order nobody would think of. The same seeds every
/// time; SONUS_FUZZ=from-to takes others (SONUS_FUZZ=0-2000 after a change of the player). A failure tells its story.
/// </summary>
public class PlayerFuzzTests(ReferenceServer server) : WorldTests(server)
{
    private static readonly string[] Six = ["s0", "s1", "s2", "s3", "s4", "s5"];

    private static IEnumerable<int> Seeds(int count)
    {
        if (Environment.GetEnvironmentVariable("SONUS_FUZZ")?.Split('-') is not [var from, var to]) return Enumerable.Range(0, count);
        return Enumerable.Range(int.Parse(from), int.Parse(to) - int.Parse(from));
    }

    private static void All(int count, Func<int, List<string>, string?> run)
    {
        int seeds = 0;
        List<string> wrong = [];
        foreach (int seed in Seeds(count))
        {
            seeds++;
            List<string> story = [];
            string? what;
            try { what = run(seed, story); } catch (Exception ex) { what = ex.ToString(); }
            if (what is not null) wrong.Add($"seed {seed}: {what}\n    {string.Join("\n    ", story)}");
        }
        Assert.True(wrong.Count == 0, $"{wrong.Count} of {seeds}\n{string.Join('\n', wrong.Take(5))}");
    }

    /// <summary>Whatever went before, a loss of the connection by itself changes nothing, and what is done here during it holds
    /// (a pause, play, a seek, the next song, an album), whatever the phone queues meanwhile. When the server could not be asked
    /// for another song, the person is told.</summary>
    /// <param name="unnoticed">Nobody knows of the loss at first.</param>
    [Theory, InlineData(false, false, false, false), InlineData(true, false, false, false), InlineData(false, true, false, false), InlineData(true, true, false, false), InlineData(false, true, true, false), InlineData(true, true, true, false)]
    [InlineData(false, false, false, true), InlineData(true, false, false, true), InlineData(false, true, false, true), InlineData(true, true, false, true), InlineData(false, true, true, true), InlineData(true, true, true, true)]
    public void ALossChangesNothing(bool old, bool acts, bool phoneQueues, bool unnoticed) => All(40, (seed, story) =>
    {
        const double length = 200;
        var r = new Random(seed);
        var w = New(Six, old: old, seconds: length); var pc = w.Start();
        w.Lag = new[] { 0, 1, 3, 8, 20, 20, 60, 150 }[r.Next(8)]; story.Add($"lag {w.Lag}");
        string[] some = [.. Six.Take(r.Next(1, 5))];
        int from = r.Next(some.Length);
        pc.PlayAt(from, some); story.Add($"play {string.Join(' ', some)} from {from}");
        for (int left = r.Next(1, 6); left > 0; left--)
        {
            double at = r.NextDouble() * length;
            var order = (PlaybackOrder)r.Next(7);
            bool on = r.Next(2) == 0;
            (string what, Action<MusicService> act) = r.Next(9) switch
            {
                0 => ("pause", (Action<MusicService>)(m => m.Pause())),
                1 => ("resume", m => m.Resume()),
                2 => ("next", m => m.Next()),
                3 => ("previous", m => m.Previous()),
                4 => ($"seek {at:0.0}", m => m.Seek(at)),
                5 => ($"order {order}", m => m.SetOrder(order)),
                6 => ($"stop after {on}", m => m.SetStopAfterCurrent(on)),
                7 => ("near the end", m => m.Seek(length - 1)),
                _ => ("queue s5", m => _ = m.QueueAddAsync(["s5"])),
            };
            int then = r.Next(10, 7000);
            pc.Do(act, then); story.Add($"{what}, {then} ms");
        }
        w.Run(2500);
        double position = w.Position;
        if (!w.PlaysHere || ((w.Playing || acts) && position > length - 90)) return null; // (it would end meanwhile: another story)

        (string? song, bool plays, long since) = (w.Song, w.Playing, w.Clock.Ms);
        double Now() => position + (plays ? (w.Clock.Ms - since) / 1000.0 : 0);
        int press = r.Next(5);
        // (with a change meanwhile it has to be back within the server's 10 s: the app tries after 1, 3 and 7 s, then after 15.
        // After play or pause pressed here it need not)
        int away = phoneQueues && press >= 2 ? r.Next(300, 6500) : new[] { 300, 2000, 6000, 15_000, 35_000 }[r.Next(5)];
        if (unnoticed) w.Die(); else w.Drop();
        w.Run(200); story.Add($"loss of {away} ms ({(plays ? "plays" : "paused")} {song} at {position:0.0})");
        if (acts)
        {
            double at = r.NextDouble() * (length - 100);
            position = Now(); since = w.Clock.Ms;
            switch (press)
            {
                case 0: pc.Do(m => m.Pause(), 0); plays = false; story.Add("pause"); break;
                case 1: pc.Do(m => m.Resume(), 0); plays = true; story.Add("resume"); break;
                case 2: pc.Do(m => m.Seek(at), 0); position = at; story.Add($"seek {at:0.0}"); break;
                case 3: if (w.Session["next"] is null) return null; pc.Do(m => m.Next(), 0); story.Add("next"); break; // (the end of the list: it stops)
                default: pc.Do(m => m.Play(new PlayContext("album", "z", "z"), ["s2", "s3"], "s2", index: 0), 0); story.Add("play s2 s3"); break;
            }
        }
        if (phoneQueues) { w.PhoneQueues("s4"); story.Add("the phone queues s4"); }
        w.Run(away); if (unnoticed) w.Drop();
        w.Back(); w.Run(Reconnected);
        if (acts && press >= 3)
        {
            story.AddRange(w.Trace.TakeLast(25));
            if (Agree(w, pc) is { } wrong) return wrong;
            bool another = w.Session["context"]?["id"]?.GetValue<string>() == "z" || (press == 3 && w.Song != song);
            if (!another && pc.Toasts.Count == 0 && press == 4) return "it was not done, and nobody was told";
            return w.PlaysHere && w.Playing || (!plays && (!another || w.ActiveDevice is null)) ? null : $"{w.Song} is not heard here";
        }
        if (w.Song != song || pc.Song != song) return $"another song: {w.Song}, here {pc.Song}";
        if (w.Playing != plays || pc.Music.IsActive != plays) return $"{(w.Playing ? "plays" : "is paused")}, here {pc.State}";
        return Math.Abs(w.Position - Now()) > 2.5 || Math.Abs(pc.Music.Position - Now()) > 2.5 ? $"at {w.Position:0.0}, here {pc.Music.Position:0.0}, not {Now():0.0}" : null;
    });

    /// <summary>Play and pause pressed on the device that plays: the last of them holds, at once and without a break, however the
    /// connection is and whatever the phone queues. <paramref name="moves"/>: other songs are asked for meanwhile, too, here and
    /// on the phone, which also plays and pauses, takes the music and leaves.</summary>
    [Theory, InlineData(false, false), InlineData(true, false), InlineData(false, true), InlineData(true, true)]
    public void TheLastPressHolds(bool old, bool moves) => All(100, (seed, story) =>
    {
        var r = new Random(seed);
        var w = New(Six, old: old, seconds: 5000); var pc = w.Start();
        pc.Play(Six); w.Run(3000);
        w.Lag = r.Next(3) == 0 ? r.Next(0, 20) : r.Next(5, 400); story.Add($"lag {w.Lag}");
        bool dead = false;
        for (int left = r.Next(2, 12); left > 0; left--)
        {
            int then = new[] { 0, 10, 50, 200, 600, 2000, 12_000 }[r.Next(7)];
            double at = r.Next(4000);
            string[] some = [.. Enumerable.Range(0, r.Next(1, 5)).Select(_ => Six[r.Next(6)])];
            int jump = r.Next(6);
            (string what, Action act) = r.Next(moves ? 25 : 12) switch
            {
                < 3 => ("pause", () => pc.Do(m => m.Pause(), 0)),
                < 6 => ("resume", (Action)(() => pc.Do(m => m.Resume(), 0))),
                6 => ($"seek {at}", () => pc.Do(m => m.Seek(at), 0)),
                < 9 => ("the phone queues s4", () => w.PhoneQueues("s4")),
                9 => ("the connection breaks", () => { w.Drop(); dead = false; }),
                10 => ("the connection is dead, unnoticed", () => { w.Die(); dead = true; }),
                11 => ("a connection is possible", w.Back),
                < 14 => ("next", () => pc.Do(m => m.Next(), 0)),
                14 => ("previous", () => pc.Do(m => m.Previous(), 0)),
                15 => ($"jump {jump}", () => pc.Do(m => { if (m.Queue.Entries.Skip(jump).FirstOrDefault() is { } e) m.QueueJump(e.Id); }, 0)),
                16 => ($"play {string.Join(' ', some)}", () => pc.Do(m => m.Play(new PlayContext("album", "z", "z"), some, some[0], index: 0), 0)),
                17 => ("the phone: next", () => w.Phone("next")),
                18 => ("the phone: previous", () => w.Phone("previous")),
                19 => ($"the phone: play {string.Join(' ', some)}", () => w.PhonePlays(some)),
                20 => ("the phone: pause", () => w.Phone("pause")),
                21 => ("the phone: here", w.ToThePhone),
                22 => ("the phone leaves", w.PhoneLeaves),
                23 => ("the server starts again", () => { w.Restart(); dead = false; }),
                _ => ("the phone: play", () => w.Phone("play")),
            };
            story.Add($"{w.Clock.Ms / 1000.0:0.00} {what}, then {then} ms");
            act(); w.Run(then);
        }
        if (!pc.Session!.PlaysHere) return null; // (it has lost its place, and nothing was pressed: it is a command then)
        bool play = r.Next(2) == 0, taken = !w.PlaysHere
            && (w.ActiveDevice is not null || (!dead && pc.Session.Session.Rev != w.Session["rev"]!.GetValue<long>())); // (the phone has just taken it, or had it: this device hears of it in a moment)
        int told = pc.Engine.Told.Count, later = r.Next(0, 3000);
        story.Add($"{w.Clock.Ms / 1000.0:0.00} {(play ? "resume" : "pause")}, the last, then {later} ms");
        pc.Do(m => { if (play) m.Resume(); else m.Pause(); }, 100);
        if (!taken && (pc.Engine.State is EngineState.Playing or EngineState.Loading) != play) return $"not at once: {pc.Engine.State}";
        w.Run(later / 2); w.PhoneQueues("s4"); w.Run(later);
        if (dead) w.Drop();
        w.Back(); w.Run(Reconnected);
        story.AddRange(w.Trace.TakeLast(25));
        if (Agree(w, pc) is { } wrong) return wrong;
        if (moves && !w.PlaysHere && (w.Playing || !play)) return null; // (the phone had begun to play during a loss)
        if (w.Playing != play) return $"the session {(w.Playing ? "plays" : "is paused")}";
        if (moves) // (another song may still have been on its way: it is loaded, and plays or not as was pressed last)
            return pc.Engine.Told.Skip(told + 1).FirstOrDefault(t => play ? t is "pause" or "stop" : t == "play" || (t.StartsWith("load", StringComparison.Ordinal) && !t.EndsWith("paused", StringComparison.Ordinal))) is { } wrongly ? $"told to {wrongly}" : null;
        // (paused, and no longer the device that plays: what it had loaded is let go)
        return pc.Engine.Told.Skip(told + 1).FirstOrDefault(t => !t.StartsWith("seek", StringComparison.Ordinal) && (play || t != "stop")) is { } other ? $"told to {other}" : null;
    });

    /// <summary>Things are pressed and connections lost, and then the music stops here by itself (rule T9): whatever the server has
    /// heard of it, nothing sounds until somebody presses play. (Songs are not asked for when there may be a connection by then: the
    /// server's answer to that is followed.)</summary>
    [Fact]
    public void StoppedHereItStaysSo() => All(200, (seed, story) =>
    {
        var r = new Random(seed);
        var w = New(Six); var pc = w.Start();
        int Some() => new[] { 0, 10, 60, 300, 1000, 2900, 9000 }[r.Next(7)];
        void Do(string what, Action act) { int then = Some(); story.Add($"{w.Clock.Ms / 1000.0:0.00} {what}, then {then} ms"); act(); w.Run(then); }
        void Lose() { if (r.Next(3) is 0) Do("the connection breaks", w.Drop); else if (r.Next(3) is 0) Do("the server is started again", w.Restart); else Do("the connection is dead, unnoticed", w.Die); }
        bool lost = r.Next(2) == 0;
        pc.Play("s0", "s1", "s2", "s3"); w.Run(3000); w.Lag = new[] { 0, 5, 20, 100, 400 }[r.Next(5)]; w.Run(1500);
        for (int i = r.Next(1, 5); i > 0; i--)
        {
            double at = r.NextDouble() * 60;
            var (what, press) = (lost ? r.Next(7) : new[] { 0, 1, 1, 5, 6 }[r.Next(5)]) switch
            {
                0 => ("pause", (Action<MusicService>)(m => m.Pause())),
                < 3 => ("play", m => m.Resume()),
                3 => ("next", m => m.Next()),
                4 => ("an album", m => m.Play(new PlayContext("album", "x", "x"), ["s4", "s5"], "s4", index: 0)),
                5 => ($"seek {at:0.0}", m => m.Seek(at)),
                _ => ("queue s5", m => { _ = m.QueueAddAsync(["s5"]); }),
            };
            Do(what, () => pc.Do(press, 0));
            if (r.Next(3) == 0) Lose();
        }
        if (!lost)
        {
            w.Down = true;
            if (r.Next(2) == 0) Do("the phone goes to the next song and pauses", () => { w.Drop(); if (r.Next(2) == 0) w.ToThePhone(); w.Phone("next"); w.Phone("pause"); });
            Do("a connection is possible", w.Back);
        }
        else if (r.Next(2) == 0) w.Drop(); else w.Die();
        if (pc.Engine.State is not (EngineState.Playing or EngineState.Loading)) return null;
        int loads = pc.Engine.Loads.Count, told = pc.Engine.Told.Count, stops = pc.Music.Stops;
        w.Down = true; w.Broken = _ => Fault.Network; pc.Engine.Break(r.Next(2) == 0 ? Fault.Network : Fault.OutputDevice);
        // (a new connection just then, and the next song came: that one stops, too)
        Do("the music stops here", () => { for (int i = 0; i < 100; i++) { if (pc.Music.Stops == stops) told = pc.Engine.Told.Count; w.Run(1); } });
        if (pc.Music.Stops == stops) return pc.Engine.Loads.Count > loads || pc.State == PlayerState.Paused ? null : $"it did not stop: {pc.State}"; // (or the phone's pause)
        for (int i = r.Next(4); i > 0; i--)
        {
            int n = r.Next(4);
            if (n < 2) Do("a connection is possible", w.Back); else if (n == 2) Lose(); else Do("the phone queues", () => w.PhoneQueues("s3"));
        }
        if (r.Next(2) == 0) w.Run(6000);
        w.Down = false; w.Broken = _ => null; w.Back(); w.Run(Reconnected);
        story.AddRange(w.Trace.TakeLast(25));
        if (w.Playing) return "the session plays";
        if (pc.Engine.Told.Skip(told).FirstOrDefault(t => t == "play" || (t.StartsWith("load", StringComparison.Ordinal) && !t.EndsWith("paused", StringComparison.Ordinal))) is { } wrongly) return $"told to {wrongly}";
        pc.Do(m => m.Resume(), 25_000); // (the last connection may be dead, and nobody knows)
        if (Agree(w, pc) is not null) w.Run(1500); // (in the middle of a change)
        return Agree(w, pc) ?? (w.Playing ? null : "play was pressed, and nothing plays");
    });

    /// <summary>A place pressed last, on a slow connection, after other songs, pauses and places: it counts when the song it was pressed
    /// in is still the one, and is not told to another.</summary>
    [Fact]
    public void APlaceIsOneInItsSong() => All(200, (seed, story) =>
    {
        var r = new Random(seed);
        var w = New(Six, seconds: 400); var pc = w.Start();
        pc.Play(r.Next(2) == 0 ? ["s0"] : ["s0", "s1", "s2"]); w.Run(5000);
        int lag = w.Lag = new[] { 5, 20, 100, 300, 700, 1800 }[r.Next(6)]; w.Run(3 * lag); w.AckLag = r.Next(3) * 2;
        void Do(string what, Action<MusicService> press)
        {
            double then = new[] { 0, 0.5, 1, 1.5, 1.9, 2.5, 6 }[r.Next(7)] * lag;
            story.Add($"{w.Clock.Ms / 1000.0:0.00} {what}, then {then} ms"); pc.Do(press, then);
        }
        for (int i = r.Next(1, 5); i > 0; i--)
        {
            int at = r.Next(200, 300);
            var (what, press) = r.Next(9) switch
            {
                0 => ("pause", (Action<MusicService>)(m => m.Pause())),
                1 => ("play", m => m.Resume()),
                8 => ("the same again", m => m.Play(new PlayContext("album", "x", "x"), ["s0", "s1", "s2"], "s0", index: 0)),
                < 4 => ("next", m => m.Next()),
                4 => ("previous", m => m.Previous()),
                5 => ("an album", m => m.Play(new PlayContext("album", "x", "x"), ["s4", "s5"], "s4", index: 0)),
                6 => ($"seek {at}", m => m.Seek(at)),
                _ => ("queue s5", m => { _ = m.QueueAddAsync(["s5"]); }),
            };
            Do(what, press);
        }
        string entry = pc.Session!.Session.Current!.Key;
        long pressed = w.Clock.Ms;
        Do("seek 100", m => m.Seek(100));
        bool phone = r.Next(4) == 0;
        if (phone) { story.Add($"{w.Clock.Ms / 1000.0:0.00} the phone: seek 30"); w.Phone("seek", new { positionMs = 30_000 }); }
        w.Run((8 * lag) + 5000);
        story.AddRange(w.Trace.TakeLast(25));
        if (Agree(w, pc) is { } wrong) return wrong;
        if (phone) return Math.Abs(w.Position - pc.Music.Position) <= 2 ? null : $"at {pc.Music.Position:0.0}, the session at {w.Position:0.0}";
        double place = w.Position, later = (w.Clock.Ms - pressed) / 1000.0;
        if (w.Session["current"]!["key"]!.GetValue<string>() != entry) return place < 60 ? null : $"at {place:0.0} in another song";
        return place >= 99.9 && place <= 100 + later + 0.1 && (!w.Playing || place >= 100 + later - 1 - (5 * lag / 1000.0)) ? null : $"at {place:0.0}, {later:0.0} s after the place was pressed";
    });

    /// <summary>Anything in any order; then everything works again, and the app and the server have to agree.</summary>
    [Theory, InlineData(false, false), InlineData(true, false), InlineData(false, true), InlineData(true, true)]
    public void AnythingInAnyOrder(bool old, bool faults) => All(60, (seed, story) =>
    {
        const double length = 20;
        var r = new Random(seed);
        var w = New(Six, old: old, seconds: length); var pc = w.Start();
        bool requestsFailed = false, dead = false;
        var bad = new HashSet<string>();
        w.Broken = id => w.Down ? Fault.Network : bad.Contains(id) ? Fault.Song : null;
        for (int step = 0; step < 16; step++)
        {
            string[] some = [.. Enumerable.Range(0, r.Next(1, 5)).Select(_ => Six[r.Next(6)])];
            int from = r.Next(some.Length), then = new[] { 0, 15, 45, 100, 300, 1000, 3000, 9000, 15_000, 25_000 }[r.Next(10)];
            double at = r.NextDouble() * length;
            var order = (PlaybackOrder)r.Next(7);
            bool on = r.Next(2) == 0;
            string songs = string.Join(' ', some);
            (string what, Action act) = r.Next(faults ? 42 : 26) switch
            {
                < 3 => ($"play {songs} from {from}", (Action)(() => pc.Do(m => m.Play(new PlayContext("album", "x", "x"), some, some[from], index: from), 0))),
                < 5 => ("pause", () => pc.Do(m => m.Pause(), 0)),
                < 7 => ("resume", () => pc.Do(m => m.Resume(), 0)),
                7 => ("next", () => pc.Do(m => m.Next(), 0)),
                8 => ("previous", () => pc.Do(m => m.Previous(), 0)),
                9 => ($"seek {at:0.0}", () => pc.Do(m => m.Seek(at), 0)),
                10 => ($"queue {songs}", () => pc.Do(m => { _ = m.QueueAddAsync(some, on); }, 0)),
                11 => ($"order {order}", () => pc.Do(m => m.SetOrder(order), 0)),
                12 => ($"stop after {on}", () => pc.Do(m => m.SetStopAfterCurrent(on), 0)),
                13 or 21 => ("the phone: to the PC", w.ToThePc),
                14 => ("the phone: here", w.ToThePhone),
                15 => ("the phone: pause", () => w.Phone("pause")),
                16 => ("the phone: play", () => w.Phone("play")),
                17 => ("the phone: next", () => w.Phone("next")),
                18 => ($"the phone: seek {at:0.0}", () => w.Phone("seek", new { positionMs = (long)(at * 1000) })),
                19 => ($"the phone: queue {songs}", () => w.Phone("add", new { ids = some, next = on })),
                20 => ($"the phone: play {songs}", () => w.PhonePlays(some)),
                22 => ("the phone: previous", () => w.Phone("previous")),
                23 => ("the phone: clear", () => w.Phone("clear", new { manual = on })),
                24 => ("toggle", () => pc.Do(m => m.TogglePlay(), 0)),
                25 => ("clear", () => pc.Do(m => { _ = m.QueueClearAsync(on); }, 0)),
                26 => ("the connection breaks", () => { w.Drop(); dead = false; }),
                < 29 => ("a connection is possible", w.Back),
                29 => ("the server is gone", () => w.Down = requestsFailed = true),
                < 32 => ("the server is back", () => w.Down = false),
                32 => ("the network breaks what plays", () => { if (pc.Engine.State is EngineState.Playing or EngineState.Loading) { pc.Engine.Break(Fault.Network); requestsFailed = true; } }),
                < 35 => ("the window is busy", () => { pc.Window.Busy = true; w.Run(Math.Min(then, 1500)); pc.Window.Busy = false; }),
                < 37 => ("the connection is dead, unnoticed", () => { w.Die(); dead = true; }),
                < 39 => ("no data comes", () => w.NoData = true),
                < 41 => ("data comes again", () => w.NoData = false),
                _ => ($"{some[0]} {(on ? "cannot play" : "can play")}", () => { if (on) bad.Add(some[0]); else bad.Remove(some[0]); }),
            };
            story.Add($"{w.Clock.Ms / 1000.0:0.00} {what}, then {then} ms");
            act(); w.Run(then);
        }
        if (dead) { w.Drop(); w.Run(100); }
        w.Back(); w.Down = w.NoData = false; bad.Clear();
        w.Run(Reconnected);
        story.AddRange(w.Trace.TakeLast(25));
        story.Add($"now: {pc.State} {pc.Song} {pc.Music.Position:0.0} | engine {pc.Engine.State} {pc.Engine.CurrentId} {pc.Engine.Position:0.0} | session {(w.Playing ? "plays" : "paused")} {w.Song} {w.Position:0.0} on {w.ActiveDevice}; {string.Join(" / ", pc.Toasts.TakeLast(3))}");
        // (not in the middle of a change)
        for (int look = 0; Agree(w, pc) is { } wrong; look++) { if (look == 3) return wrong; w.Run(700 + 400 * look); }
        int sent = w.Sent.Count;
        w.Run(30_000);
        if (w.Sent.Count - sent > 30) return $"{w.Sent.Count - sent} messages in 30 s: {string.Join(' ', w.Said.Skip(sent).Take(12))}";
        foreach (var (song, heard) in pc.Engine.Heard)
        {
            int counted = w.Plays.Concat(w.Scrobbled).Count(p => p == song);
            if (counted * (length * 500 - 400) > heard + 400) return $"{song} counted {counted} times, heard {heard / 1000:0.0} s";
            if (counted == 0 && heard >= 6 * length * 1000 && !requestsFailed) return $"{song} never counted, heard {heard / 1000:0.0} s";
        }
        return null;
    });

    private static string? Agree(World w, Pc pc)
    {
        if (pc.Session is not { IsConnected: true }) return "not connected";
        if (pc.Song != w.Song) return $"shows {pc.Song}, the session is at {w.Song}";
        if (!w.PlaysHere)
            return pc.Engine.State != EngineState.Stopped ? $"plays though {w.ActiveDevice} is the active device" : pc.State == PlayerState.Playing != w.Playing ? $"shows {pc.State}, the session {(w.Playing ? "plays" : "is paused")}" : null;
        if (!w.Playing) return pc.Engine.State is EngineState.Playing or EngineState.Loading || pc.Music.IsActive ? $"the session is paused, here {pc.State}, engine {pc.Engine.State}" : null;
        if ((pc.State, pc.Engine.State) != (PlayerState.Playing, EngineState.Playing)) return $"the session plays, here {pc.State}, engine {pc.Engine.State}";
        if (pc.Engine.CurrentId != w.Song) return $"plays {pc.Engine.CurrentId}, the session {w.Song}";
        return Math.Abs(pc.Engine.Position - w.Position) > 2 ? $"at {pc.Engine.Position:0.0}, the session at {w.Position:0.0}" : null;
    }
}
