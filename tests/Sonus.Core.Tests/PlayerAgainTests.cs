using Sonus.Playback;
using Sonus.Services;
using Fault = Sonus.Playback.AudioEngine.Fault;

namespace Sonus.Core.Tests;

/// <summary>A command that got no answer (docs/protocol/connect.md, What each device does with a <c>session</c>): it is sent once
/// more on the next connection when the session is still as it was. And commands that wait go in the order they were pressed in.</summary>
public class PlayerAgainTests(ReferenceServer server) : WorldTests(server)
{
    private static void Album(MusicService m) => m.Play(new PlayContext("album", "z", "z"), ["three", "one"], "three", index: 0);

    private static void Press(MusicService m, string what)
    {
        switch (what)
        {
            case "next": m.Next(); break;
            case "previous": m.Previous(); break;
            case "jump": m.QueueJump(m.Queue.Entries.First().Id); break;
            case "album": Album(m); break;
            case "the same": m.Play(new PlayContext("album", "x", "x"), ["one", "two", "four"], "one", index: 0); break;
            case "queue": _ = m.QueueAddAsync(["one"]); break;
            case "mode": m.SetOrder(PlaybackOrder.RepeatPlaylist); break;
            default: throw new ArgumentException(what);
        }
    }

    [Theory, InlineData("next"), InlineData("previous"), InlineData("jump"), InlineData("album"), InlineData("queue"), InlineData("mode")]
    public void OverADeadConnectionItIsSentOnceMore(string what)
    {
        foreach (int lag in new[] { 0, 1, 2, 5, 10, 20, 100, 400 }) // (this device tells where it is at once: that must not count)
        {
            var w = New(); var pc = w.Start(); w.Lag = lag;
            pc.PlayAt(1, List); w.Run(1500);
            w.Die(); pc.Do(m => Press(m, what), 9000);
            Is(w, pc, "two", PlayerState.Playing); // nothing has answered yet
            w.Run(5000);
            Is(w, pc, what is "previous" or "queue" or "mode" ? "two" : "three", PlayerState.Playing);
            if (what == "previous") Near(4, pc.Engine.Position, 2); // (its own start, by now)
            Assert.Equal(what == "queue" ? ["one"] : [], w.Queued);
            if (what == "mode") Assert.Equal("repeatAll", w.Session["mode"]!.GetValue<string>());
            Assert.True(w.PlaysHere); Near(w.Position, pc.Engine.Position); Assert.Empty(pc.Toasts);
        }
    }

    /// <summary>Several, in their order.</summary>
    [Fact]
    public void SeveralAreSentOnceMoreInTheirOrder()
    {
        var w = New(["one", "two", "three", "four", "five"]); var pc = w.Start();
        pc.Play("one", "two", "three", "four", "five"); w.Run(3000);
        w.Die();
        pc.Do(m => m.Next(), 500); pc.Do(m => { _ = m.QueueAddAsync(["one"]); }, 500); pc.Do(m => m.Next(), 500);
        for (int i = 0; i < 9; i++) pc.Do(m => { _ = m.QueueAddAsync(["five"]); }, 100);
        w.Run(15_000);
        Is(w, pc, "one", PlayerState.Playing); Assert.Equal(Enumerable.Repeat("five", 9), w.Queued); Assert.Empty(pc.Toasts);
    }

    [Theory, InlineData("pause"), InlineData("next"), InlineData("seek")]
    public void NotWhenSomebodyPressedSomethingMeanwhile(string pressed)
    {
        var w = New(["one", "two", "three", "four"]); var pc = w.Start();
        pc.Play("one", "two", "three", "four"); w.Run(3000);
        w.Die(); pc.Do(m => m.Next(), 2000); w.Phone(pressed, pressed == "seek" ? new { positionMs = 50_000 } : null); w.Run(15_000);
        Is(w, pc, pressed == "next" ? "two" : "one", pressed == "pause" ? PlayerState.Paused : PlayerState.Playing);
        Assert.Equal("服务器没有回应，稍后再试。", Assert.Single(pc.Toasts));
    }

    /// <summary>The server did it, and only the answer was lost: not twice. The person is told, unless the session shows it.</summary>
    [Theory, InlineData("next"), InlineData("album")]
    public void OnlyTheAnswerWasLost(string what)
    {
        var w = New(["one", "two", "three", "four"]); var pc = w.Start();
        pc.Play("one", "two", "four"); w.Run(3000); w.Lag = 300;
        pc.Do(m => Press(m, what), 400); w.Drop(); w.Run(300); w.Back(); w.Run(8000);
        Is(w, pc, what == "next" ? "two" : "three", PlayerState.Playing); Assert.True(w.PlaysHere);
        Assert.Equal(what == "next" ? 1 : 0, pc.Toasts.Count);
    }

    /// <summary>The same when the two clocks have drifted apart since the server last said its own.</summary>
    [Theory, InlineData(-5000), InlineData(-1000), InlineData(5000)]
    public void OnlyTheAnswerWasLostAndTheClocksDrifted(int off)
    {
        var w = New(["one", "two", "three", "four"]); var pc = w.Start();
        pc.Play("one", "two", "three", "four"); w.Run(3000); w.Lag = 300;
        w.ServerClock = off;
        pc.Do(m => m.Next(), 400); w.Drop(); w.Run(300); w.Back(); w.Run(8000);
        Is(w, pc, "two", PlayerState.Playing); Assert.True(w.PlaysHere);
    }

    /// <summary>It was done, and the session stopped because this device was away: the song is heard here.</summary>
    [Theory, InlineData("next", 200), InlineData("album", 200), InlineData("next", 20_000), InlineData("album", 20_000)]
    public void DoneAndThenThisDeviceWasAway(string what, int away)
    {
        var w = New(["one", "two", "three", "four"]); var pc = w.Start();
        pc.Play("one", "two", "four"); w.Run(3000); w.Lag = 300;
        pc.Do(m => Press(m, what), 400); w.Restart(); w.Run(away); w.Back(); w.Run(Reconnected);
        Is(w, pc, what == "next" ? "two" : "three", PlayerState.Playing); Assert.True(w.PlaysHere); Near(w.Position, pc.Engine.Position);
    }

    /// <summary>The server never had it, and somebody paused the song before meanwhile: that holds, and nothing is done later.</summary>
    [Theory, InlineData("next"), InlineData("album")]
    public void NotDoneAndPausedOnThePhoneWhileThisDeviceWasAway(string what)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(3000);
        w.Die(); pc.Do(m => Press(m, what), 200); w.Drop(); w.Run(1000); w.Phone("pause"); w.Run(20_000); w.Back(); w.Run(Reconnected);
        Is(w, pc, "one", PlayerState.Paused); Assert.False(pc.Engine.State is EngineState.Playing or EngineState.Loading); Assert.Single(pc.Toasts);
    }

    /// <summary>A pause without an answer gives way to the song picked after it.</summary>
    [Theory, InlineData("next", false), InlineData("album", false), InlineData("next", true), InlineData("album", true)]
    public void ASongPickedAfterAPause(string what, bool onlyTheAnswerIsLost)
    {
        foreach (int lag in new[] { 0, 1, 5, 20, 300 })
        {
            var w = New(); var pc = w.Start();
            pc.Play("one", "three"); w.Run(3000); w.Lag = lag; w.Run(1000);
            if (!onlyTheAnswerIsLost) w.Die();
            pc.Do(m => m.Pause(), 0); pc.Do(m => Press(m, what), lag + 0.5);
            if (onlyTheAnswerIsLost) { w.Drop(); w.Run(300); w.Back(); }
            w.Run(20_000);
            Is(w, pc, "three", PlayerState.Playing); Assert.True(w.PlaysHere); Near(w.Position, pc.Engine.Position);
        }
    }

    /// <summary>The song picked after a pause came to nothing (the phone sought meanwhile): the pause stands, and the person is told
    /// of the song.</summary>
    [Theory, InlineData("next", 0), InlineData("album", 0), InlineData("next", 5000), InlineData("album", 5000)]
    public void ASongPickedAfterAPauseThatComesToNothing(string what, int away)
    {
        foreach (int lag in new[] { 0, 1, 20, 300 })
        {
            var w = New(); var pc = w.Start();
            pc.Play("one", "three"); w.Run(3000); w.Lag = lag; w.Run(1000);
            w.Die(); pc.Do(m => m.Pause(), 300); pc.Do(m => Press(m, what), 1000); int told = pc.Engine.Told.Count;
            w.Phone("seek", new { positionMs = 50_000 });
            if (away > 0) { w.Drop(); w.Run(away); w.Back(); }
            w.Run(Reconnected);
            Is(w, pc, "one", PlayerState.Paused); Silent(pc, told); Near(4, w.Position); Near(4, pc.Music.Position); Assert.Single(pc.Toasts);
        }
    }

    /// <summary>As that, away for longer than a command waits, but not long enough to be given up.</summary>
    [Theory, InlineData("next"), InlineData("album")]
    public void ASongPickedAfterAPauseAndThenAwayForAWhile(string what)
    {
        foreach (int lag in new[] { 0, 1, 20, 300 })
        {
            var w = New(); var pc = w.Start();
            pc.Play("one", "three"); w.Run(3000); w.Lag = lag; w.Run(1000);
            pc.Do(m => m.Pause(), 0); pc.Do(m => Press(m, what), lag + 0.5);
            w.Drop(); w.Run(5000); w.Back(); w.Run(8000);
            Is(w, pc, "three", PlayerState.Playing); Assert.True(w.PlaysHere); Near(w.Position, pc.Engine.Position);
        }
    }

    /// <summary>Sent once more, done then, and that answer is lost, too: as after the longer loss, the song is heard here.</summary>
    [Theory, InlineData("next", 20), InlineData("album", 20), InlineData("next", 300), InlineData("album", 300)]
    public void TheAnswerIsLostTwice(string what, int lag)
    {
        var w = New(["one", "two", "three", "four"]); var pc = w.Start();
        pc.Play("one", "two", "four"); w.Run(3000); w.Lag = lag;
        w.Die(); pc.Do(m => Press(m, what), 9000);
        for (int ms = 0; ms < 10_000 && w.Song == "one"; ms++) w.Run(1);
        Assert.Equal(what == "next" ? "two" : "three", w.Song); Assert.Equal("one", pc.Song);
        w.Drop(); w.Run(20_000); w.Back(); w.Run(Reconnected);
        Is(w, pc, what == "next" ? "two" : "three", PlayerState.Playing); Assert.True(w.PlaysHere); Near(w.Position, pc.Engine.Position); Assert.Single(pc.Toasts);
    }

    /// <summary>The list had come to its end here before anybody noticed that no answer comes: nothing sounds, and nothing
    /// begins by itself later.</summary>
    [Fact]
    public void NothingSoundedAnyMoreWhenTheLossWasNoticed()
    {
        var w = New(seconds: 20); var pc = w.Start();
        pc.Play("one"); w.Run(17_000); w.Lag = 300;
        pc.Do(m => Press(m, "album"), 400); w.Die(); w.Run(5000); Assert.False(pc.Engine.State is EngineState.Playing or EngineState.Loading);
        w.Drop(); w.Run(20_000); w.Back(); w.Run(Reconnected);
        Assert.False(w.Playing); Assert.False(pc.Engine.State is EngineState.Playing or EngineState.Loading); Assert.Equal("three", w.Song); Assert.Single(pc.Toasts);
    }

    /// <summary>The server had done it, and stopped since: nothing sounded here when the loss was noticed, and nothing begins to,
    /// also when the connection is back at once.</summary>
    [Theory, InlineData("next"), InlineData("album")]
    public void DoneAndStoppedWhileNothingSoundedHere(string what)
    {
        var w = New(["one", "two", "three", "four"]); var pc = w.Start();
        pc.Play("one", "two", "four"); w.Run(3000); pc.Do(m => m.Pause()); w.Lag = 300;
        pc.Do(m => Press(m, what), 400); w.Restart(); int told = pc.Engine.Told.Count; w.Run(200); w.Back(); w.Run(Reconnected);
        Assert.Equal((what == "next" ? "two" : "three", false), (w.Song, w.Playing)); Silent(pc, told);
    }

    private static void Silent(Pc pc, int since)
    {
        Assert.False(pc.Engine.State is EngineState.Playing or EngineState.Loading);
        Assert.DoesNotContain(pc.Engine.Told.Skip(since), t => t == "play" || (t.StartsWith("load", StringComparison.Ordinal) && !t.EndsWith("paused", StringComparison.Ordinal)));
    }

    /// <summary>The music stopped here by itself (rule T9), and what had been asked for before ended with it, whether the server had
    /// heard it or not: nothing sounds until somebody presses something.</summary>
    [Theory]
    [InlineData("play", false, Fault.Network), InlineData("next", false, Fault.Network), InlineData("album", false, Fault.Network)]
    [InlineData("play", true, Fault.Network), InlineData("next", true, Fault.Network), InlineData("album", true, Fault.Network)]
    [InlineData("the same", false, Fault.Network), InlineData("the same", true, Fault.Network)]
    [InlineData("play", false, Fault.OutputDevice), InlineData("next", false, Fault.OutputDevice), InlineData("next", true, Fault.OutputDevice)]
    public void WhatWasAskedForEndsWhenTheMusicStopsHere(string what, bool heard, Fault fault)
    {
        foreach (int away in new[] { 500, 1500, 5000, 9000, 20_000, 60_000 })
        {
            var w = New(["one", "two", "three", "four"]); var pc = w.Start();
            pc.Play("one", "two", "four"); w.Run(3000); if (what == "play") pc.Do(m => m.Pause());
            if (heard) w.Lag = 300; else w.Die();
            pc.Do(m => { if (what == "play") m.Resume(); else Press(m, what); }, 400); if (heard) w.Drop();
            w.Down = true; w.Broken = _ => Fault.Network; pc.Engine.Break(fault); w.Run(300);
            Assert.Equal(("one", PlayerState.Error), (pc.Song, pc.State));
            int told = pc.Engine.Told.Count;
            w.Run(away); w.Down = false; w.Broken = _ => null; w.Back(); w.Run(Reconnected);
            Assert.False(w.Playing, $"{away}: the session plays"); Silent(pc, told);
            pc.Do(m => m.Resume(), 3000);
            Assert.Equal((PlayerState.Playing, true, true, w.Song), (pc.State, w.Playing, w.PlaysHere, pc.Song)); Near(w.Position, pc.Engine.Position);
        }
    }

    /// <summary>As that, for a play that waits for the connection behind something else.</summary>
    [Fact]
    public void APlayThatWaitsEndsWhenTheMusicStopsHere()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(3000); pc.Do(m => m.Pause()); w.Drop(); w.Run(500);
        pc.Do(m => { _ = m.QueueAddAsync(["three"]); }, 0); pc.Do(m => m.Resume(), 300);
        w.Down = true; w.Broken = _ => Fault.Network; pc.Engine.Break(Fault.Network); w.Run(300);
        Assert.Equal(PlayerState.Error, pc.State); int told = pc.Engine.Told.Count;
        w.Down = false; w.Broken = _ => null; w.Back(); w.Run(Reconnected);
        Assert.False(w.Playing); Silent(pc, told); Assert.Equal(["three"], w.Queued);
    }

    /// <summary>The music stops here just while the server is told of a play (at its return, or as it is pressed on a slow
    /// connection): play does not follow, and the answer to the one that had gone out already is nobody's new press.</summary>
    [Theory, InlineData("lost"), InlineData("lost for long"), InlineData("slow"), InlineData("the phone had it"), InlineData("the phone has it")]
    [InlineData("lost, a song is queued"), InlineData("lost for long, a song is queued"), InlineData("slow, a song is queued"), InlineData("the phone had it, a song is queued"), InlineData("the phone has it, a song is queued")]
    public void ItStopsHereWhileTheServerIsToldOfAPlay(string how)
    {
        foreach (int lag in new[] { 20, 500 })
            for (int wait = 0; wait <= (8 * lag) + 1200; wait += Math.Max(40, lag / 5))
            {
                var w = New(); var pc = w.Start();
                pc.Play(List); w.Run(20_000); pc.Do(m => m.Pause(), 1000); w.PhoneQueues("three"); w.Lag = lag; w.Run(4 * lag);
                if (!how.StartsWith("slow", StringComparison.Ordinal)) Away(w, how);
                w.Down = true; w.Broken = _ => Fault.Network;
                pc.Do(m => m.Resume(), 0); w.Back();
                if (how.Contains("queued")) { int before = Math.Min(wait, lag); w.Run(wait - before); w.PhoneQueues("three"); w.Run(before); } else w.Run(wait);
                int told = pc.Engine.Told.Count;
                Stops(w, pc);
                int sent = w.Sent.Count;
                w.Run(5000); w.Down = false; w.Broken = _ => null; w.Run(20_000);
                Assert.False(w.Playing, $"{lag}, {wait}: the session plays"); Silent(pc, told);
                Assert.Equal((w.PlaysHere ? PlayerState.Error : PlayerState.Paused, "one"), (pc.State, pc.Song)); // (as the session, when it is not here)
                Assert.DoesNotContain(w.Said.Skip(sent), what => what is "play" or "transfer");
                pc.Do(m => m.Resume(), 3000);
                if (how.Contains("has it")) continue; // (the phone plays, then)
                Is(w, pc, "one", PlayerState.Playing); Assert.True(w.PlaysHere); Near(w.Position, pc.Engine.Position);
            }
    }

    private static void Away(World w, string how)
    {
        w.Drop(); w.Run(how.Contains("long") ? 15_000 : 100);
        if (how.Contains("phone")) { w.ToThePhone(); w.Phone("pause"); if (how.Contains("had")) w.PhoneLeaves(); }
    }

    private static void Stops(World w, Pc pc)
    {
        int stops = pc.Music.Stops;
        pc.Engine.Break(Fault.Network); w.Run(40); Assert.Equal(stops + 1, pc.Music.Stops);
    }

    /// <summary>And the phone goes to the next song, or plays this one, just then: that is followed.</summary>
    [Theory, InlineData("next", "lost"), InlineData("next", "lost for long"), InlineData("next", "the phone had it"), InlineData("next", "the phone has it")]
    [InlineData("play", "lost"), InlineData("play", "lost for long"), InlineData("play", "the phone had it"), InlineData("play", "the phone has it")]
    public void ItStopsHereAndThePhonePressesSomethingJustThen(string what, string how)
    {
        int hit = 0;
        foreach (int lag in new[] { 100, 500 })
            for (int wait = lag; wait <= (8 * lag) + 1200; wait += Math.Max(100, lag / 4))
                foreach (int gap in new[] { -lag, 0, lag / 2 }) // (before it stops, and after)
                {
                    var w = New(); var pc = w.Start();
                    pc.Play(List); w.Run(20_000); pc.Do(m => m.Pause(), 1000); w.PhoneQueues("three"); w.Lag = lag; w.Run(4 * lag);
                    Away(w, how); w.Down = true; w.Broken = _ => Fault.Network;
                    pc.Do(m => m.Resume(), 0); w.Back(); w.Run(wait - Math.Max(0, gap)); if (gap >= 0) w.Phone(what); w.Run(Math.Max(0, gap));
                    if (pc.Song != "one" || pc.Engine.State is not (EngineState.Playing or EngineState.Loading)) continue; // (followed already)
                    pc.Engine.Break(Fault.Network); w.Run(40); if (pc.Music.Stops == 0) continue; // (the phone has it by now)
                    hit++; if (gap < 0) { w.Run(-gap); w.Phone(what); }
                    w.Down = false; w.Broken = _ => null; w.Run(30_000);
                    string where = $"{lag}, {wait}, {gap}: ";
                    Assert.Equal(where + w.Song, where + pc.Song);
                    Assert.Equal((where, w.Playing && w.PlaysHere), (where, pc.State == PlayerState.Playing && pc.Engine.State == EngineState.Playing));
                    if (what == "next" && how == "lost") Assert.Equal((where + "three", true), (where + w.Song, w.Playing));
                }
        Assert.True(hit > 20, $"{hit}");
    }

    /// <summary>Nor when the phone has gone to the next song meanwhile, or begun this one again, and paused: the play of this device
    /// begins nothing there.</summary>
    [Theory, InlineData("here", "two"), InlineData("the phone had it", "two"), InlineData("the phone has it", "two"), InlineData("here", "one"), InlineData("the phone had it", "one")]
    [InlineData("the phone has it, and the connection dies", "two"), InlineData("the phone has it, and the connection dies", "one"), InlineData("the phone had it, and the connection dies", "two")]
    [InlineData("here, and the connection dies", "two"), InlineData("here, and the connection dies", "one")]
    public void ItStopsHereAndTheSessionIsAtAnotherSong(string how, string song)
    {
        int hit = 0;
        foreach (int lag in new[] { 20, 100, 500 })
            for (int wait = 0; wait <= (8 * lag) + 1200; wait += Math.Max(20, lag / 5))
            {
                var w = New(); var pc = w.Start();
                pc.Play(List); w.Run(20_000); pc.Do(m => m.Pause(), 1000); w.Lag = lag; w.Run(4 * lag);
                Away(w, how); if (song == "two") w.Phone("next"); else w.PhonePlays(List); w.Phone("pause"); if (how.Contains("had")) w.PhoneLeaves();
                w.Down = true; w.Broken = _ => Fault.Network;
                pc.Do(m => m.Resume(), 0); w.Back(); w.Run(wait);
                if (pc.Song != "one" && pc.Engine.CurrentId != "one") continue; // (followed already)
                int told = pc.Engine.Told.Count;
                pc.Engine.Break(Fault.Network); w.Run(40); if (pc.Music.Stops == 0) continue;
                hit++; if (how.Contains("dies")) w.Die();
                w.Run(5000); w.Down = false; w.Broken = _ => null; w.Run(20_000); if (how.Contains("dies")) { w.Back(); w.Run(Reconnected); }
                Assert.False(w.Playing, $"{lag}, {wait}: the session plays"); Silent(pc, told); Assert.Equal((song, song), (pc.Song, w.Song));
            }
        Assert.True(hit > 40, $"{hit}");
    }

    /// <summary>But a song the phone has begun anew since then plays, also when it is the same one: that is a play of its own.</summary>
    [Theory, InlineData(500), InlineData(4000)] // (within the 10 s after which the server gives this device up)
    public void ThePhoneBeginsTheSongAnewAfterItStoppedHere(double gap)
    {
        foreach (string what in new[] { "next, previous", "the same" })
        {
            var w = New(); var pc = w.Start();
            pc.Play(List); w.Run(20_000); pc.Do(m => m.Pause(), 1000);
            w.Drop(); w.Run(500); w.ToThePhone(); w.Phone("pause");
            int sent = w.Sent.Count; pc.Do(m => m.Resume(), 200); w.Back();
            for (int i = 0; i < 60_000 && !w.Sent.Skip(sent).Any(m => (string?)m["action"] == "transfer"); i++) w.Run(1);
            w.Run(w.Lag); Assert.True(w.Playing && w.PlaysHere); w.Die(); w.Run(20); // (done, and the answer is lost)
            w.Down = true; w.Broken = _ => Fault.Network; Stops(w, pc); w.Down = false; w.Broken = _ => null; w.Drop(); w.Run(200);
            if (what == "the same") w.PhonePlays(List); else { w.Phone("next"); w.Phone("previous"); }
            w.Run(gap); w.Back(); w.Run(Reconnected);
            Is(w, pc, "one", PlayerState.Playing); Assert.True(w.PlaysHere, what); Near(w.Position, pc.Engine.Position);
        }
    }

    /// <summary>A song picked just before the music stopped here is over, too, and the person is told.</summary>
    [Theory, InlineData("next", true), InlineData("album", true), InlineData("next", false), InlineData("album", false), InlineData("next, album", true), InlineData("next, album", false)]
    public void ASongThatEndsWhenTheMusicStopsHereIsSaid(string what, bool noticed)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(3000); if (noticed) w.Drop(); else w.Die(); w.Run(100);
        foreach (string one in what.Split(", ")) pc.Do(m => Press(m, one), 300);
        w.Down = true; w.Broken = _ => Fault.Network; Stops(w, pc);
        int told = pc.Engine.Told.Count;
        w.Down = false; w.Broken = _ => null; w.Back(); w.Run(Reconnected);
        Assert.False(w.Playing); Assert.Equal("one", w.Song); Silent(pc, told);
        Assert.Equal("服务器没有回应，稍后再试。", Assert.Single(pc.Toasts));
    }

    /// <summary>A place pressed before the server has answered a command for another song is about the song before. When it stays that
    /// one, the place counts, and nothing jumps back meanwhile.</summary>
    [Theory, InlineData("next", "two"), InlineData("album", "three"), InlineData("previous", "one"), InlineData("the same", "one"), InlineData("next, at the end", "one"), InlineData("next, and back", "one")]
    [InlineData("previous, a place, and again", "one"), InlineData("next, a place, and again", "four")]
    public void ASeekRightAfterAnotherSongWasAskedFor(string what, string song)
    {
        foreach (bool onThePhone in new[] { false, true })
            foreach (int lag in new[] { 20, 300, 700 })
                foreach (double part in new[] { 0, 0.5, 1, 1.5, 1.9 })
                {
                    var w = New(["one", "two", "three", "four"]); var pc = w.Start();
                    if (what.Contains("end")) pc.Play("one"); else pc.Play("one", "two", "four");
                    w.Run(20_000); if (onThePhone) w.ToThePhone(); w.Lag = lag; w.Run(2 * lag);
                    pc.Do(m =>
                    {
                        Press(m, what.Split(',')[0]); if (what.Contains("back")) m.Previous();
                        if (what.Contains("again")) { m.Seek(80); Press(m, what.Split(',')[0]); }
                    }, part * lag); int told = pc.Engine.Told.Count; pc.Do(m => m.Seek(50), 0);
                    Near(50, pc.Music.Position); // (here at once)
                    w.Run((4 * lag) + 3000);
                    string where = $"{onThePhone}, {lag}, {part}: ";
                    Assert.Equal((where + song, !what.Contains("end")), (where + w.Song, w.Playing)); Assert.Equal((song, !onThePhone), (pc.Song, w.PlaysHere));
                    if (song == "one") Assert.InRange(w.Position, 49.9, 60); else Assert.InRange(w.Position, 0, 10);
                    Near(w.Position, pc.Music.Position, 1.5 + (lag / 1000.0));
                    if (song == "one" && !what.Contains(" a")) Assert.Equal(onThePhone ? 0 : 1, pc.Engine.Told.Skip(told).Count(t => t.StartsWith("seek", StringComparison.Ordinal)));
                    Assert.Empty(pc.Toasts);
                }
    }

    /// <summary>A dead connection that nobody has noticed: next, pause and a seek, and later next again. What waits holds up nothing for
    /// good, and the order stays: next was pressed last, so it plays.</summary>
    [Theory, InlineData(300), InlineData(4000), InlineData(7000), InlineData(9000), InlineData(12_000)]
    public void ASeekThatWaitsKeepsTheOrder(double later)
    {
        foreach (int lag in new[] { 0, 40, 300 })
            foreach (string last in new[] { "next", "album", "play" })
            {
                var w = New(["one", "two", "three", "four"]); var pc = w.Start();
                pc.Play("one", "two", "three", "four"); w.Run(5000); w.Lag = lag; w.Run(3 * lag); w.Die();
                pc.Do(m => m.Next(), 300); pc.Do(m => m.Pause(), 300); pc.Do(m => m.Seek(50), later);
                pc.Do(m => { if (last == "play") m.Resume(); else Press(m, last); }, 300); w.Back(); w.Run(Reconnected);
                Assert.True(w.Playing && w.PlaysHere, $"{lag}, {last}"); Is(w, pc, w.Song!, PlayerState.Playing); Near(w.Position, pc.Engine.Position, 1.5);
            }
    }

    /// <summary>The same album picked again is the same entry, begun again, and a place pressed right behind it counts there, also when the
    /// answers take more than 3 s: a song that was paused plays as soon as the session says so, and one that plays does not jump back.</summary>
    [Theory, InlineData(300), InlineData(700), InlineData(1600), InlineData(1750), InlineData(1900)]
    public void TheSameAlbumAgainAndAPlace(int lag)
    {
        foreach (bool paused in new[] { false, true })
            foreach (double between in new[] { 0, 100, 300, 600, 1000 })
            {
                string where = $"{paused}, {between}: ";
                var w = New(); var pc = w.Start();
                pc.Play(List); w.Run(5000); if (paused) pc.Do(m => m.Pause(), 1000); w.Lag = lag; w.Run(4000);
                pc.Do(m => Press(m, "the same"), between); pc.Do(m => m.Seek(50), 0);
                double waited = between, last = 0; bool plays = false;
                for (; waited < 20_000; waited += 50)
                {
                    w.Run(50); double at = pc.Music.Position;
                    Assert.False(last >= 49 && at < 49, $"{where}back to {at:0.0} after {waited} ms"); last = at;
                    if (waited > (2 * lag) + 200 && !plays) { plays = true; Assert.True(pc.Engine.State == EngineState.Playing, $"{where}{pc.Engine.State}"); }
                }
                Is(w, pc, "one", PlayerState.Playing); Assert.InRange(w.Position, 50, 72); Near(w.Position, pc.Engine.Position, 1.5 + (lag / 1000.0)); Assert.Empty(pc.Toasts);
            }
    }

    /// <summary>The connection is back, and the server is being told what was pressed without it: previous and a place, pressed then, wait
    /// together. The place counts all the same, after the answer to previous.</summary>
    [Theory, InlineData(100), InlineData(400)]
    public void ASeekAndPreviousWhileTheServerIsTold(int lag)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(20_000); w.Lag = lag; w.Run(4 * lag);
        w.Drop(); w.Run(5000); w.Phone("pause"); pc.Do(m => m.Pause(), 500); pc.Do(m => m.Resume(), 500); w.Back();
        int sent = w.Sent.Count;
        for (int i = 0; i < 60_000 && !w.Sent.Skip(sent).Any(m => (string?)m["action"] == "seek"); i++) w.Run(1);
        Assert.Contains(w.Sent.Skip(sent), m => (string?)m["action"] == "seek");
        pc.Do(m => m.Previous(), 0); pc.Do(m => m.Seek(50), 0);
        Assert.DoesNotContain(w.Sent.Skip(sent), m => (string?)m["action"] == "previous"); // (it waits)
        w.Run((12 * lag) + 3000);
        Is(w, pc, "one", PlayerState.Playing); Assert.InRange(w.Position, 50, 65); Near(w.Position, pc.Engine.Position, 1.5 + (lag / 1000.0)); Assert.Empty(pc.Toasts);
    }

    /// <summary>The phone goes to a place right after this device, and that session is here before the answer to the place pressed here is: the
    /// phone's was the last, and it counts.</summary>
    [Theory, InlineData("seek"), InlineData("previous"), InlineData("seek, pause"), InlineData("the same")]
    public void ThePhoneSeeksRightAfterThisDevice(string what)
    {
        foreach (bool paused in new[] { false, true })
            foreach (int lag in new[] { 5, 100, 300 })
                foreach (int late in new[] { 0, 2, 8 }) // (a thread's turn, not a round trip)
                {
                    var w = New(); var pc = w.Start();
                    pc.Play(List); w.Run(5000); if (paused) pc.Do(m => m.Pause(), 1000); w.Lag = lag; w.Run(4 * lag); w.AckLag = late;
                    pc.Do(m => m.Seek(60), lag); Near(60, w.Position); w.Run(1); // (the server has it)
                    if (what == "the same") w.PhonePlays(List); else foreach (string one in what.Split(", ")) w.Phone(one, one == "seek" ? new { positionMs = 30_000 } : null);
                    w.Run((4 * lag) + 3000);
                    string where = $"{paused}, {lag}, {late}: ";
                    double place = what.StartsWith("seek", StringComparison.Ordinal) ? 30 : 0;
                    Assert.True(w.Position >= place - 0.1 && w.Position < place + 6, $"{where}the server is at {w.Position:0.0}");
                    Assert.True(Math.Abs(w.Position - pc.Music.Position) < 1.5 + (lag / 1000.0), $"{where}{pc.Music.Position:0.0} here, {w.Position:0.0} there");
                    Assert.Equal(w.Playing, pc.Engine.State == EngineState.Playing);
                }
    }

    /// <summary>And another song pressed after that place, still before the first answer, ends it, although the entry is the same until
    /// then: the new song begins at its start. What is pressed after the place does not wait for it.</summary>
    [Theory, InlineData(100), InlineData(300), InlineData(1000), InlineData(1900)]
    public void ASongAfterThePlaceBeforeTheFirstAnswer(int lag)
    {
        foreach (string first in new[] { "previous", "the same" })
            foreach (string last in new[] { "next", "album", "the same", "pause" })
            {
                string where = $"{first}, {last}: ";
                var w = New(); var pc = w.Start();
                pc.Play(List); w.Run(5000); w.Lag = lag; w.Run(5000);
                double step = Math.Min(100, lag / 2);
                pc.Do(m => Press(m, first), step); pc.Do(m => m.Seek(50), step);
                int sent = w.Sent.Count; pc.Do(m => { if (last == "pause") m.Pause(); else Press(m, last); }, 0);
                Assert.True(w.Sent.Count > sent, $"{where}it waits");
                w.Run((6 * lag) + 3000);
                Is(w, pc, last switch { "next" => "two", "album" => "three", _ => "one" }, last == "pause" ? PlayerState.Paused : PlayerState.Playing);
                if (last == "pause") Assert.InRange(w.Position, 49.9, 52); else Assert.InRange(w.Position, 0, 20);
                Near(w.Position, pc.Music.Position, 1.5 + (lag / 1000.0)); Assert.Empty(pc.Toasts);
            }
    }

    /// <summary>A place, and the song from its start right behind it, also when no data comes meanwhile and when the song began a moment ago, so
    /// that the session looks the same before and after both: it is played from its start.</summary>
    [Theory, InlineData(2), InlineData(100), InlineData(600), InlineData(1900)]
    public void ThePlaceEndsWhenTheSongBeginsAgain(int lag)
    {
        foreach (bool noData in new[] { false, true })
            foreach (string first in new[] { "previous", "the same", "" })
                foreach (string last in new[] { "previous", "the same" })
                    foreach (double part in new[] { 0, 0.5, 1, 2, 3 })
                    {
                        string where = $"{noData}, {first}, {last}, {part}: ";
                        var w = New(); var pc = w.Start();
                        pc.Play(List); w.Run(5000); w.Lag = lag; w.Run(4 * lag); w.NoData = noData;
                        if (first.Length > 0) pc.Do(m => Press(m, first), (2 * lag) + 300);
                        pc.Do(m => m.Seek(80), part * lag); pc.Do(m => Press(m, last), 0);
                        w.Run((4 * lag) + 500); w.NoData = false; w.Run(8000);
                        Assert.True(pc.Engine.Position < 10 + (lag / 250.0), $"{where}{pc.Engine.Position:0.0} here, {w.Position:0.0} there");
                        Is(w, pc, "one", PlayerState.Playing); Near(w.Position, pc.Engine.Position, 1.5 + (lag / 1000.0)); Assert.Empty(pc.Toasts);
                    }
    }

    /// <summary>The phone takes the music over, and plays, while a place waits: that was about the music here.</summary>
    [Theory, InlineData(300), InlineData(1000)]
    public void AnotherDevicePlaysWhileAPlaceWaits(int lag)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(5000); w.Lag = lag; w.Run(5000);
        pc.Do(m => Press(m, "the same"), 50); pc.Do(m => m.Seek(50), 0); w.ToThePhone();
        w.Run((6 * lag) + 3000);
        Assert.False(w.PlaysHere); Assert.True(w.Playing); Assert.InRange(w.Position, 0, 20); Assert.NotEqual(EngineState.Playing, pc.Engine.State);
    }

    /// <summary>A place pressed while the server has not answered yet what was pressed before it: the start of the song that begins again
    /// (the end of the list) is not gone to when its answers come.</summary>
    [Fact]
    public void ASeekRightAfterPlayAndPauseAtTheStart()
    {
        foreach (int lag in new[] { 20, 100, 300 })
            foreach (double part in new[] { 0.6, 1, 1.5, 1.9 })
            {
                var w = New(); var pc = w.Start();
                pc.Play("one"); w.Run(5000); w.Lag = lag; w.Run(2 * lag);
                pc.Do(m => m.Pause(), 4 * lag); pc.Do(m => m.Next(), 1.5 * lag); // (the end of the list: paused at its start)
                pc.Do(m => m.Resume(), 0); pc.Do(m => m.Pause(), part * lag); pc.Do(m => m.Seek(100), (6 * lag) + 3000);
                Is(w, pc, "one", PlayerState.Paused); Near(100, w.Position); Near(100, pc.Music.Position);
            }
    }

    /// <summary>The server went to the next song, and only the answer was lost: a place pressed meanwhile in the song before is
    /// not one in the new song.</summary>
    [Theory, InlineData(true), InlineData(false)]
    public void ASeekInTheSongBeforeIsNotToldToTheNewOne(bool paused)
    {
        foreach (int lag in new[] { 1, 20, 300 })
            foreach (int away in new[] { 200, 1000, 2500, 5000 })
            {
                var w = New(); var pc = w.Start();
                pc.Play(List); w.Run(20_000); w.Lag = lag; w.Run(1000);
                pc.Do(m => m.Next(), lag + 0.5); w.Drop(); w.Run(200);
                if (paused) pc.Do(m => m.Pause(), 100);
                pc.Do(m => m.Seek(50), away); w.Back(); w.Run(8000);
                Is(w, pc, "two", paused ? PlayerState.Paused : PlayerState.Playing); Assert.True(w.PlaysHere);
                Assert.InRange(w.Position, 0, 20); Near(w.Position, pc.Music.Position);
            }
    }

    /// <summary>Nor when it is sent at once: the session went on just now, and the window has not shown it yet.</summary>
    [Fact]
    public void ASeekInTheSongBeforeIsNotSentAtOnceEither()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(20_000);
        pc.Window.Busy = true; pc.Window.TryEnqueue(() => pc.Music.Seek(50)); w.Phone("next"); w.Run(200); pc.Window.Busy = false; w.Run(3000);
        Is(w, pc, "two", PlayerState.Playing); Assert.InRange(w.Position, 2, 5); Near(w.Position, pc.Engine.Position); Assert.DoesNotContain("seek", w.Said);
    }

    /// <summary>A place pressed in a song that has ended here since, before the server heard of it.</summary>
    [Fact]
    public void ASeekInASongThatHasEndedSinceIsNotToldToTheOneAfterIt()
    {
        foreach (int before in new[] { 1000, 200 }) // (it ends before the connection is back, and after)
        {
            var w = New(seconds: 30); var pc = w.Start();
            pc.Play(List); w.Run(15_000); w.Drop(); w.Run(500);
            pc.Do(m => Press(m, "mode"), 0); pc.Do(m => m.Seek(29.5), before); w.Back(); w.Run(8000); // (the seek waits behind the other)
            Is(w, pc, "two", PlayerState.Playing); Assert.InRange(w.Position, 6, 10); Near(w.Position, pc.Engine.Position); Assert.Empty(pc.Toasts);
        }
    }

    /// <summary>A place pressed while the next song waits was one in the song before.</summary>
    [Fact]
    public void ASeekThatWaitsBehindTheNextSongIsDropped()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(3000); w.Drop(); w.Run(500);
        pc.Do(m => m.Next(), 200); pc.Do(m => m.Seek(60), 200); w.Back(); w.Run(5000);
        Is(w, pc, "two", PlayerState.Playing); Assert.InRange(pc.Engine.Position, 1, 6); Near(w.Position, pc.Engine.Position); Assert.Empty(pc.Toasts);
    }

    /// <summary>Paused and played without the connection, and then the list came to its end here: it does not begin again.</summary>
    [Theory, InlineData(false, 1), InlineData(true, 1), InlineData(false, 2), InlineData(true, 2)]
    public void PlayedToTheEndWithoutTheConnection(bool old, int songs)
    {
        foreach (bool phone in new[] { false, true })
        {
            foreach (double away in new double[] { 8000, 50_000 })
            {
                var w = New(old: old, seconds: 20); var pc = w.Start();
                pc.Play(List[..songs]); w.Run(away < 10_000 ? songs * 20_000 - 4000 : 3000);
                w.Drop(); w.Run(500); pc.Do(m => m.Pause(), 200); pc.Do(m => m.Resume(), 200);
                if (phone) { w.Phone("previous"); w.Run(200); w.Phone("clear", new { manual = false }); }
                w.Run(away); w.Back(); w.Run(Reconnected);
                Assert.False(w.Playing); Assert.False(pc.Engine.State is EngineState.Playing or EngineState.Loading);
                Assert.False(pc.Music.IsActive); Assert.Equal(1, pc.Engine.Told.Count(t => t == "load s1@0" || t == "load one@0"));
            }
        }
    }

    /// <summary>And when the server puts the session at the start twice within a moment: as the connection comes back, since the
    /// phone had it begin again just before this device was given up, and for the end that is reported then. (The next song is
    /// sounding here by then, and the phone has cleared it.)</summary>
    [Theory, InlineData(false), InlineData(true)]
    public void PlayedToTheEndAndTheServerHadItBeginAgain(bool old)
    {
        var w = New(old: old, seconds: 20); var pc = w.Start();
        pc.Play("one", "two"); w.Run(5000); pc.Do(m => m.Pause(), 1000);
        w.Drop(); w.Run(9000); w.Phone("previous"); w.Run(200); pc.Do(m => m.Resume(), 10_000); w.Phone("clear", new { manual = false });
        w.Back();
        while (!pc.Session!.IsConnected) w.Run(100);
        w.Run(500);
        for (int s = 0; s < 40; s++)
        {
            Assert.False(w.Playing); Assert.False(pc.Engine.State is EngineState.Playing or EngineState.Loading); Assert.False(pc.Music.IsActive);
            w.Run(1000);
        }
    }

    /// <summary>Pause was pressed after it: the new song waits, and nothing sounds.</summary>
    [Theory, InlineData("next", 0), InlineData("next", 3000), InlineData("album", 0), InlineData("album", 3000), InlineData("album", 9950)]
    public void PausedAfterwardsTheNewSongWaits(string what, int when)
    {
        var w = New(); var pc = w.Start();
        pc.Play("one", "three"); w.Run(3000);
        w.Lag = when % 7; w.Die(); pc.Do(m => Press(m, what), when); pc.Do(m => m.Pause(), 0);
        Assert.Equal(EngineState.Paused, pc.Engine.State);
        int told = pc.Engine.Told.Count;
        w.Run(20_000);
        Is(w, pc, "three", PlayerState.Paused); Assert.True(w.PlaysHere); Assert.Empty(pc.Toasts);
        Assert.DoesNotContain(pc.Engine.Told.Skip(told), t => t == "play" || (t.StartsWith("load", StringComparison.Ordinal) && !t.EndsWith("paused", StringComparison.Ordinal)));
    }

    /// <summary>What waits for the connection waits in one line: an album is not overtaken by the pause pressed after it.</summary>
    [Theory, InlineData(true), InlineData(false)]
    public void WhatWaitsGoesInTheOrderItWasPressedIn(bool pauseLast)
    {
        for (int between = 0; between <= 1200; between += 300)
        {
            var w = New(); var pc = w.Start();
            pc.Play(List); w.Run(3000); w.Drop(); w.Run(500);
            pc.Do(m => { if (pauseLast) Album(m); else m.Pause(); }, between); pc.Do(m => { if (pauseLast) m.Pause(); else Album(m); }, 200);
            w.Back(); w.Run(5000);
            Is(w, pc, "three", pauseLast ? PlayerState.Paused : PlayerState.Playing); Assert.Empty(pc.Toasts);
        }
    }

    /// <summary>What was about the music here is not for the phone that plays by then; an album picked is.</summary>
    [Theory, InlineData("next", "two"), InlineData("album", "three")]
    public void ThePhonePlaysByThen(string what, string song)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(3000); w.Drop(); w.Run(500);
        w.PhonePlays("two", "one"); w.ToThePhone(); w.Run(500);
        pc.Do(m => Press(m, what), 100); w.Back(); w.Run(5000);
        Assert.Equal((song, true, false), (w.Song, w.Playing, w.PlaysHere)); Assert.Equal(EngineState.Stopped, pc.Engine.State); Assert.Empty(pc.Toasts);
    }

    // ---------------------------------------------------------------- a place
    /// <summary>After a seek alone only the place is told: it plays or not as the session says.</summary>
    [Theory, InlineData(false), InlineData(true)]
    public void SoughtHereAndPausedOnThePhoneDuringALoss(bool phoneLeaves)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(3000); w.Drop(); w.Run(500);
        if (phoneLeaves) { w.ToThePhone(); w.Run(500); w.PhoneLeaves(); } else w.Phone("pause");
        pc.Do(m => m.Seek(60), 500); w.Back(); w.Run(5000);
        Is(w, pc, "one", PlayerState.Paused); Near(61.5, w.Position); Near(w.Position, pc.Music.Position); Assert.Empty(pc.Toasts); // (it sounded on until then)
    }

    /// <summary>While a song loads a place that is asked for is gone to; the session's clock, which goes ahead, is not.</summary>
    [Theory, InlineData(false, false), InlineData(true, false), InlineData(false, true), InlineData(true, true)]
    public void SoughtWhileTheSongIsLoading(bool playsAlready, bool onThePhone)
    {
        foreach (int lag in new[] { 20, 100, 300, 1000 })
            for (double part = onThePhone ? 0 : 2; part <= 4; part += 0.5) // (here: the server has answered, so it is about this song)
            {
                var w = New(); var pc = w.Start();
                if (playsAlready) { pc.Play("two"); w.Run(3000); } else if (onThePhone) { pc.Play("two"); pc.Do(m => m.Pause()); }
                w.Lag = lag; w.Run(2 * lag); w.NoData = true;
                if (onThePhone) { w.PhonePlays("one", "three"); w.Run(part * lag); w.Phone("seek", new { positionMs = 60_000 }); }
                else { pc.Do(m => m.Play(new PlayContext("album", "x", "x"), ["one", "three"], "one", index: 0), part * lag); pc.Do(m => m.Seek(60), 0); }
                w.Run((6 * lag) + 3000); w.NoData = false; w.Run(3000 + (4 * lag));
                Is(w, pc, "one", PlayerState.Playing); Assert.InRange(pc.Engine.Position, 61, 70); Near(w.Position, pc.Engine.Position, (lag / 1000.0) + 1);
            }
    }
}
