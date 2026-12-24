using Sonus.Playback;
using Sonus.Services;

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
            for (double part = 0; part <= 4; part += 0.5)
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
