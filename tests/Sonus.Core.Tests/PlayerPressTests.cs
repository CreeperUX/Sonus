using Sonus.Playback;
using Sonus.Services;

namespace Sonus.Core.Tests;

/// <summary>Play, pause and a seek pressed on the device that plays (rule C4 of docs/experience/README.md): they work at once
/// and hold, whether the connection is there, is away, is dead without anybody knowing, or comes back just then.</summary>
public class PlayerPressTests(ReferenceServer server) : WorldTests(server)
{
    private static readonly int[] Early = [0, 10, 20, 30, 40, 50, 60, 80];

    /// <summary>What was pressed was done without a break: nothing was loaded, paused or stopped but what the person did.</summary>
    private static void Told(Pc pc, int since, params string[] expected) =>
        Assert.Equal(expected, pc.Engine.Told.Skip(since).Where(t => !t.StartsWith("seek", StringComparison.Ordinal)));

    // ---------------------------------------------------------------- play after the server gave the device up
    [Theory, InlineData(false, false), InlineData(true, false), InlineData(false, true), InlineData(true, true)]
    public void PlayPressedBeforeItIsConnectedAgainPlaysOn(bool old, bool phoneQueues)
    {
        var w = New(old: old); var pc = w.Start();
        pc.Play(List); w.Run(20_000); pc.Do(m => m.Pause(), 1000);
        w.Drop(); w.Run(15_000);
        if (phoneQueues) w.PhoneQueues("three");
        int told = pc.Engine.Told.Count;
        pc.Do(m => m.Resume(), 2000); w.Back(); w.Run(Reconnected);
        Is(w, pc, "one", PlayerState.Playing); Assert.True(w.PlaysHere);
        Told(pc, told, "play");
        Near(62.5, pc.Engine.Position); Near(62.5, w.Position); // it went on from where it was, and never stopped
        Assert.Empty(pc.Toasts);
    }

    [Theory, InlineData(false), InlineData(true)]
    public void PlayPressedAfterTheServerWasStartedAgain(bool old)
    {
        var w = New(old: old); var pc = w.Start();
        pc.Play(List); w.Run(20_000); pc.Do(m => m.Pause(), 1000);
        w.Restart(); w.Run(2000);
        int told = pc.Engine.Told.Count;
        pc.Do(m => m.Resume(), 3000); w.Back(); w.Run(35_000);
        Is(w, pc, "one", PlayerState.Playing); Assert.True(w.PlaysHere);
        Told(pc, told, "play"); Near(58, pc.Engine.Position); Near(58, w.Position);
    }

    [Fact]
    public void PlayPressedConnectsAtOnce()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(20_000); pc.Do(m => m.Pause(), 1000);
        w.Drop(); w.Run(70_000); w.PhoneQueues("three"); w.Back(); w.Run(500); // (it tries again every 30 s by now)
        pc.Do(m => m.Resume(), 1000);
        Is(w, pc, "one", PlayerState.Playing); Assert.True(w.PlaysHere);
    }

    [Fact]
    public void ThePhonePlayedLastAndThePcGoesOnWhereItIs()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(20_000); pc.Do(m => m.Pause(), 1000);
        w.Drop(); w.Run(60_000); w.Phone("play"); w.Run(30_000); w.PhoneLeaves(); w.Run(60_000);
        pc.Do(m => m.Resume(), 3000); w.Back(); w.Run(1000);
        double there = w.Position; // where it sounds here, not where the phone left it
        w.Run(Reconnected);
        Is(w, pc, "one", PlayerState.Playing); Assert.True(w.PlaysHere);
        Assert.InRange(there, 23, 26); Near(w.Position, pc.Engine.Position);
        Assert.DoesNotContain("stop", pc.Engine.Told);
    }

    [Fact]
    public void ThePhoneLeftTheSessionAtAnotherSong()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(20_000); pc.Do(m => m.Pause(), 1000);
        w.Drop(); w.Run(60_000); w.Phone("play"); w.Phone("next"); w.Run(30_000); w.PhoneLeaves(); w.Run(5000);
        pc.Do(m => m.Resume(), 3000); w.Back(); w.Run(35_000);
        Is(w, pc, "two", PlayerState.Playing); Assert.True(w.PlaysHere);
        Near(w.Position, pc.Engine.Position); Assert.InRange(pc.Engine.Position, 30, 70);
    }

    [Fact]
    public void AnotherDevicePlaysByThenAndThisOneIsSilent()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(20_000); pc.Do(m => m.Pause(), 1000);
        w.Drop(); w.Run(15_000); w.Phone("play"); w.Run(2000);
        pc.Do(m => m.Resume(), 2000); w.Back(); w.Run(Reconnected);
        Assert.Equal(EngineState.Stopped, pc.Engine.State);
        Assert.True(w.Playing); Assert.False(w.PlaysHere);
        Assert.DoesNotContain(w.Sent.Where(m => m["type"]!.GetValue<string>() == "command").Select(World.What).Skip(1), a => a == "play");
    }

    [Fact]
    public void AnotherDevicePlaysWhileThisOneAsks()
    {
        foreach (int when in Early)
        {
            var w = New(); var pc = w.Start();
            pc.Play(List); w.Run(20_000); pc.Do(m => m.Pause(), 1000);
            w.Drop(); w.Run(15_000); w.PhoneQueues("three");
            pc.Do(m => m.Resume(), 2000); w.Back();
            w.Until(() => w.Said.Last() == "hello");
            w.Run(when); w.Phone("play"); w.Run(3000);
            // whichever came last: one of the two plays, and only that one sounds
            Assert.True(w.Playing);
            Assert.Equal(w.PlaysHere ? EngineState.Playing : EngineState.Stopped, pc.Engine.State);
        }
    }

    [Theory, InlineData(300), InlineData(15_000)]
    public void PlayAndThenPausePressedDuringTheLoss(double away)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(20_000); pc.Do(m => m.Pause(), 1000);
        w.Drop(); w.Run(away); w.PhoneQueues("three");
        pc.Do(m => m.Resume(), 2000); pc.Do(m => m.Pause(), 500); w.Back();
        int told = pc.Engine.Told.Count;
        w.Run(Reconnected);
        Assert.False(w.Playing); Assert.Equal(PlayerState.Paused, pc.State);
        Assert.DoesNotContain("play", pc.Engine.Told.Skip(told));
    }

    [Fact]
    public void PausedWhileItAsksToGoOn()
    {
        foreach (int when in Early)
        {
            var w = New(); var pc = w.Start();
            pc.Play(List); w.Run(20_000); pc.Do(m => m.Pause(), 1000);
            w.Drop(); w.Run(15_000); w.PhoneQueues("three");
            pc.Do(m => m.Resume(), 2000); w.Back();
            w.Until(() => w.Said.Last() == "hello");
            w.Run(when); pc.Do(m => m.Pause(), 5000);
            Is(w, pc, "one", PlayerState.Paused); Assert.NotEqual(EngineState.Playing, pc.Engine.State);
            pc.Do(m => m.Resume(), 3000);
            Is(w, pc, "one", PlayerState.Playing); Assert.True(w.PlaysHere);
        }
    }

    // ---------------------------------------------------------------- the phone does something else just then
    [Theory, InlineData(true, 20), InlineData(true, 300), InlineData(false, 20), InlineData(false, 300)]
    public void PressedDuringALossAndThePhoneQueuesWhenItIsBack(bool pause, int lag)
    {
        for (int when = 0; when <= 4 * lag; when += lag / 2)
        {
            var w = New(); var pc = w.Start();
            pc.Play(List); w.Run(10_000);
            if (!pause) pc.Do(m => m.Pause(), 1000);
            w.Lag = lag; w.Drop(); w.Run(300);
            pc.Do(m => { if (pause) m.Pause(); else m.Resume(); }, 300);
            int hellos = w.Said.Count(x => x == "hello"), told = pc.Engine.Told.Count;
            w.Back(); w.Until(() => w.Said.Count(x => x == "hello") > hellos);
            w.Run(when); w.PhoneQueues("three"); w.Run(6000);
            Is(w, pc, "one", pause ? PlayerState.Paused : PlayerState.Playing);
            Told(pc, told); Near(w.Position, pc.Engine.Position, 0.8);
        }
    }

    [Theory, InlineData(true, 20), InlineData(true, 300), InlineData(false, 20), InlineData(false, 300)]
    public void PressedWhileWhatThePhoneQueuedIsOnItsWay(bool pause, int lag)
    {
        for (int when = 0; when <= 2 * lag; when += lag / 2)
        {
            var w = New(); var pc = w.Start();
            pc.Play(List); w.Run(10_000);
            if (!pause) pc.Do(m => m.Pause(), 1000);
            w.Lag = lag; w.Run(1000);
            w.PhoneQueues("three"); w.Run(when);
            int told = pc.Engine.Told.Count;
            pc.Do(m => { if (pause) m.Pause(); else m.Resume(); }, 5000);
            Is(w, pc, "one", pause ? PlayerState.Paused : PlayerState.Playing);
            Told(pc, told, pause ? "pause" : "play");
        }
    }

    [Theory, InlineData(20), InlineData(300)]
    public void PlayPausePlayPressedQuickly(int lag)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000); pc.Do(m => m.Pause(), 1000);
        w.Lag = lag; int told = pc.Engine.Told.Count;
        pc.Do(m => m.Resume(), 150); pc.Do(m => m.Pause(), 150); pc.Do(m => m.Resume(), 5000);
        Is(w, pc, "one", PlayerState.Playing); Told(pc, told, "play", "pause", "play");
    }

    [Theory, InlineData(20), InlineData(300)]
    public void PausePressedTwiceRightAfterPlay(int lag)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000); pc.Do(m => m.Pause(), 1000);
        w.Lag = lag; int told = pc.Engine.Told.Count;
        pc.Do(m => m.Resume(), 10); pc.Do(m => m.Pause(), 10); pc.Do(m => m.Pause(), 5000);
        Is(w, pc, "one", PlayerState.Paused); Told(pc, told, "play", "pause", "pause");
        w.Phone("play"); w.Run(2000);
        Is(w, pc, "one", PlayerState.Playing); // and then what the phone says counts again
    }

    [Theory, InlineData(20), InlineData(300)]
    public void ThePhonePausesAfterPlayWasPressedHere(int lag)
    {
        for (int when = 3 * lag; when <= 6 * lag; when += lag / 2)
        {
            var w = New(); var pc = w.Start();
            pc.Play(List); w.Run(10_000); pc.Do(m => m.Pause(), 1000);
            w.Lag = lag;
            pc.Do(m => m.Resume(), when); w.Phone("pause"); w.Run(5000);
            Is(w, pc, "one", PlayerState.Paused); // the last word is the phone's
            Assert.NotEqual(EngineState.Playing, pc.Engine.State);
        }
    }

    /// <summary>Another song is asked for, here or on the phone, and pause or play is pressed here before it is there: that holds
    /// for the new song.</summary>
    [Theory, InlineData("next"), InlineData("previous"), InlineData("from its start"), InlineData("jump"), InlineData("play"), InlineData("the phone: next"), InlineData("the phone: play")]
    public void PressedWhileAnotherSongIsOnItsWay(string asked)
    {
        foreach (int lag in new[] { 20, 100, 300, 1000 })
            foreach (bool pause in new[] { true, false })
                for (int when = 0; when <= 5 * lag; when += lag / 2)
                {
                    var w = New(); var pc = w.Start();
                    pc.PlayAt(1, List); w.Run(5000);
                    if (!pause) pc.Do(m => m.Pause(), 1000);
                    w.Lag = lag; w.Run(4000);
                    if (asked == "previous") pc.Do(m => m.Seek(0.5), pause ? 1000 : (2 * lag) + 300); // (later than after 3 s it is the song's own start)
                    int told = pc.Engine.Told.Count;
                    switch (asked)
                    {
                        case "next": pc.Do(m => m.Next(), when); break;
                        case "previous" or "from its start": pc.Do(m => m.Previous(), when); break;
                        case "jump": pc.Do(m => m.QueueJump(m.Queue.Entries.First().Id), when); break;
                        case "play": pc.Do(m => m.Play(new PlayContext("album", "z", "z"), ["three", "one"], "three", index: 0), when); break;
                        case "the phone: next": w.Phone("next"); w.Run(when); break;
                        default: w.PhonePlays("three", "one"); w.Run(when); break;
                    }
                    int since = pc.Engine.Told.Count;
                    pc.Do(m => { if (pause) m.Pause(); else m.Resume(); }, 0);
                    Assert.Equal(!pause, pc.Engine.State is EngineState.Playing or EngineState.Loading); // at once
                    w.Run(5000 + (6 * lag));
                    Is(w, pc, asked switch { "previous" => "one", "from its start" => "two", _ => "three" }, pause ? PlayerState.Paused : PlayerState.Playing);
                    Assert.True(w.PlaysHere); Near(w.Position, pc.Music.Position);
                    if (pause) Assert.DoesNotContain(pc.Engine.Told.Skip(since), t => t == "play" || (t.StartsWith("load", StringComparison.Ordinal) && !t.EndsWith("paused", StringComparison.Ordinal))); // not a sound
                    else Assert.DoesNotContain("pause", pc.Engine.Told.Skip(told));
                }
    }

    /// <summary>And the other way round: another song asked for after the pause plays.</summary>
    [Theory, InlineData(20), InlineData(300)]
    public void NextPressedRightAfterPausePlays(int lag)
    {
        for (int when = 0; when <= 3 * lag; when += lag / 2)
        {
            var w = New(); var pc = w.Start();
            pc.Play(List); w.Run(10_000); w.Lag = lag;
            pc.Do(m => m.Pause(), when); pc.Do(m => m.Next(), 5000);
            Is(w, pc, "two", PlayerState.Playing); Near(w.Position, pc.Engine.Position);
        }
    }

    // ---------------------------------------------------------------- a connection that died, and nobody knows
    [Theory, InlineData(false), InlineData(true)]
    public void PausePressedOverADeadConnection(bool breaksAtTheFirstWord)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000); w.Die(); w.Run(500);
        pc.Do(m => m.Pause(), 40);
        Assert.Equal((EngineState.Paused, PlayerState.Paused), (pc.Engine.State, pc.State)); // at once
        if (breaksAtTheFirstWord) w.Drop();
        w.Back(); w.Run(15_000);
        Is(w, pc, "one", PlayerState.Paused); Near(10.9, pc.Music.Position); Near(10.9, w.Position);
        Assert.Empty(pc.Toasts);
    }

    [Theory, InlineData(false), InlineData(true)]
    public void PlayPressedOverADeadConnection(bool breaksAtTheFirstWord)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000); pc.Do(m => m.Pause(), 1000); w.Die(); w.Run(500);
        int told = pc.Engine.Told.Count;
        pc.Do(m => m.Resume(), 40);
        if (breaksAtTheFirstWord) w.Drop();
        w.Back(); w.Run(960);
        Assert.Equal((EngineState.Playing, PlayerState.Playing), (pc.Engine.State, pc.State));
        w.Run(15_000);
        Is(w, pc, "one", PlayerState.Playing); Told(pc, told, "play"); Near(26.4, pc.Engine.Position); Near(26.4, w.Position);
        Assert.Empty(pc.Toasts);
    }

    [Theory, InlineData(false), InlineData(true)]
    public void SoughtOverADeadConnection(bool breaksAtTheFirstWord)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000); w.Die(); w.Run(500);
        pc.Do(m => m.Seek(60), 40);
        Near(60, pc.Engine.Position, 0.3);
        if (breaksAtTheFirstWord) w.Drop();
        w.Back(); w.Run(15_000);
        Is(w, pc, "one", PlayerState.Playing); Near(75, pc.Engine.Position); Near(75, w.Position);
        Assert.Empty(pc.Toasts);
    }

    [Fact]
    public void AConnectionThatDoesNotAnswerIsMadeAnew()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000); w.Die(); w.Run(500);
        pc.Do(m => m.Next(), 9000); Is(w, pc, "one", PlayerState.Playing); // this only the server can say
        w.Run(2000); Is(w, pc, "two", PlayerState.Playing);
        pc.Do(m => m.Next(), 2000); Is(w, pc, "three", PlayerState.Playing); Assert.Empty(pc.Toasts);
    }

    [Fact]
    public void PausePressedAtASongThatIsStillAskedForOverADeadConnection()
    {
        var w = New(later: ["new"]); var pc = w.Start();
        w.HttpLag = 3000; w.PhonePlays("new", "one"); w.ToThePc(); w.Run(500); w.Die();
        pc.Do(m => m.Pause(), 14_000);
        Is(w, pc, "new", PlayerState.Paused); Assert.False(pc.Engine.State == EngineState.Playing);
        Assert.Empty(pc.Toasts);
    }

    /// <summary>What a press could not get done over a dead connection, 10 s later, is not done over what was pressed since.</summary>
    [Fact]
    public void PressedAgainBeforeTheDeadConnectionIsNoticed()
    {
        var w = New(later: ["new"]); var pc = w.Start();
        w.HttpLag = 3000; w.PhonePlays("new", "one"); w.ToThePc(); w.Run(500); w.Die();
        pc.Do(m => m.Pause(), 4000); pc.Do(m => m.Resume(), 1000); // the song is there by now
        Assert.Equal((EngineState.Playing, "new"), (pc.Engine.State, pc.Engine.CurrentId));
        int told = pc.Engine.Told.Count;
        w.Run(2000); pc.Do(m => m.Pause(), 200); pc.Do(m => m.Resume(), 10_000);
        Assert.Equal(["pause", "play"], pc.Engine.Told.Skip(told));
        w.Run(3000); Is(w, pc, "new", PlayerState.Playing); Near(w.Position, pc.Engine.Position); Assert.Empty(pc.Toasts);
    }

    [Fact]
    public void SoughtAgainBeforeTheDeadConnectionIsNoticed()
    {
        var w = New(later: ["new"]); var pc = w.Start();
        w.HttpLag = 3000; w.PhonePlays("new", "one"); w.ToThePc(); w.Run(500); w.Die();
        pc.Do(m => m.Seek(80), 5000); // not there yet: a command
        pc.Do(m => m.Seek(20), 9000);
        Is(w, pc, "new", PlayerState.Playing); Near(29, pc.Engine.Position); Near(29, w.Position); Assert.Equal(["seek 80", "seek 20"], pc.Engine.Told.Where(t => t.StartsWith("seek", StringComparison.Ordinal))); Assert.Empty(pc.Toasts);
    }

    /// <summary>A song that ended here is over a dead connection: pause, then play.</summary>
    [Fact]
    public void PressedAtTheEndOfASongOverADeadConnection()
    {
        var w = New(); var pc = w.Start();
        w.Broken = id => id == "two" ? AudioEngine.Fault.Network : null; // (cannot be loaded ahead)
        pc.Play(List); w.Run(97_000); w.Die(); w.Run(5000);
        Assert.Equal(EngineState.Stopped, pc.Engine.State);
        pc.Do(m => m.Pause(), 200); pc.Do(m => m.Resume(), 0);
        w.Broken = _ => null; w.Run(20_000);
        Assert.Equal(PlayerState.Playing, pc.State); Assert.True(w.Playing); Assert.DoesNotContain("pause", pc.Engine.Told);
    }

    /// <summary>Every answer takes longer than an answer is waited for at first.</summary>
    [Theory, InlineData(5100), InlineData(7000), InlineData(12_000)]
    public void ASlowConnectionIsNotMadeAnewForEver(int lag)
    {
        var w = New(seconds: 1000); var pc = w.Start();
        pc.Play(List); w.Run(10_000); w.Lag = lag;
        int hellos = w.Said.Count(x => x == "hello"), told = pc.Engine.Told.Count;
        w.Run(180_000);
        Assert.InRange(w.Said.Count(x => x == "hello") - hellos, 0, 2);
        Assert.Empty(pc.Engine.Told.Skip(told)); // no jump back
        Near(w.Position, pc.Engine.Position, (lag / 1000.0) + 1);
        hellos = w.Said.Count(x => x == "hello");
        pc.Do(m => m.Seek(500), 40_000); Near(540, pc.Engine.Position); Near(w.Position, pc.Engine.Position, (lag / 1000.0) + 1);
        pc.Do(m => m.Next(), 60_000);
        Is(w, pc, "two", PlayerState.Playing); Assert.Equal(hellos, w.Said.Count(x => x == "hello")); Assert.Empty(pc.Toasts);
    }

    /// <summary>Slow, but something comes all the time: the connection is there.</summary>
    [Fact]
    public void WhileSomethingComesTheConnectionIsThere()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000); w.Lag = 7000; w.Run(20);
        int hellos = w.Said.Count(x => x == "hello");
        pc.Do(m => m.Next(), 0);
        for (int i = 0; i < 20; i++) { w.PhoneQueues("three"); w.Run(1000); }
        Is(w, pc, "three", PlayerState.Playing); Assert.Equal(hellos, w.Said.Count(x => x == "hello")); Assert.Empty(pc.Toasts); // (queued by then)
    }

    /// <summary>Not for ever, though.</summary>
    [Fact]
    public void AnAnswerIsNotWaitedForForEverThoughOtherThingsCome()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(1000); w.Lag = 16_000;
        for (int i = 0; i < 17; i++) { w.PhoneQueues("three"); w.Run(1000); }
        int hellos = w.Said.Count(x => x == "hello");
        pc.Do(m => m.Next(), 0);
        for (int i = 0; i < 29; i++) { w.PhoneQueues("three"); w.Run(1000); }
        Assert.Equal(hellos, w.Said.Count(x => x == "hello"));
        for (int i = 0; i < 18; i++) { w.PhoneQueues("three"); w.Run(1000); } // (the new one takes 16 s to say hello)
        Assert.Equal(hellos + 1, w.Said.Count(x => x == "hello"));
    }

    /// <summary>A connection that was dead does not make the next one slow for good.</summary>
    [Fact]
    public void ADeadConnectionIsNoticedInTimeAgainLater()
    {
        var w = New(seconds: 5000); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        for (int i = 0; i < 4; i++)
        {
            w.Die(); pc.Do(m => m.QueueRemove([]), 25_000 * (i + 1)); w.Run(1000);
            Assert.True(pc.Session!.IsConnected);
            for (int seek = 0; seek < 20; seek++) pc.Do(m => m.Seek(100 + seek), 500);
        }
        int hellos = w.Said.Count(x => x == "hello");
        w.Die(); pc.Do(m => m.Next(), 11_500);
        Assert.Equal(hellos + 1, w.Said.Count(x => x == "hello"));
    }

    /// <summary>The server took a seek, and its answer was lost with a slow connection.</summary>
    [Theory, InlineData(1000), InlineData(2500)]
    public void ASeekWhoseAnswerIsLostHolds(int lag)
    {
        var w = New(seconds: 1000); var pc = w.Start();
        pc.Play(List); w.Run(10_000); w.Lag = lag;
        pc.Do(m => m.Seek(500), lag * 1.5); int told = pc.Engine.Told.Count;
        w.Drop(); w.Run(500); w.Back(); w.Run(20_000);
        Is(w, pc, "one", PlayerState.Playing); Assert.Empty(pc.Engine.Told.Skip(told)); Near(w.Position, pc.Engine.Position, (lag / 1000.0) + 0.5);
    }

    [Theory, InlineData(false, 3000), InlineData(true, 3000), InlineData(true, 30)]
    public void PlayPressedAtASongThatIsStillAskedForWithoutTheConnection(bool noticed, int httpLag)
    {
        var w = New(later: ["new"]); var pc = w.Start();
        w.PhonePlays("new", "one"); w.Phone("pause"); w.HttpLag = httpLag; w.Down = httpLag < 1000; w.ToThePc(); w.Run(500);
        w.Down = false; if (noticed) w.Drop(); else w.Die();
        pc.Do(m => m.Resume(), noticed ? 5000 : 14_000);
        Assert.Equal((PlayerState.Playing, "new"), (pc.State, pc.Engine.CurrentId));
        w.Back(); w.Run(5000);
        Is(w, pc, "new", PlayerState.Playing); Near(w.Position, pc.Engine.Position); Assert.Empty(pc.Toasts);
    }

    // ---------------------------------------------------------------- commands that wait for a connection
    [Theory, InlineData(5), InlineData(45), InlineData(1030), InlineData(1045)]
    public void WhatWaitsForTheConnectionGoesInTheOrderItWasPressed(double apart)
    {
        var w = New(); var pc = w.Start();
        w.PhonePlays(List); w.Phone("pause"); w.Run(1000); w.Drop(); w.Run(300);
        int sent = w.Sent.Count;
        pc.Do(m => m.Resume(), apart); pc.Do(m => m.Pause(), 0); w.Back(); w.Run(5000);
        Assert.Equal(["play", "pause"], w.Sent.Skip(sent).Where(m => m["type"]!.GetValue<string>() == "command").Select(World.What));
        Assert.False(w.Playing); Assert.Empty(pc.Toasts);
    }

    [Fact]
    public void WhatWaitedInVainIsNotSentLater()
    {
        var w = New(); var pc = w.Start();
        w.PhonePlays(List); w.Run(1000); w.Drop(); w.Run(300);
        pc.Do(m => m.Next(), 2900);
        Assert.Empty(pc.Toasts);
        w.Run(600);
        Assert.Single(pc.Toasts);
        w.Back(); pc.Do(m => m.Pause(), 1000);
        Assert.Equal("one", w.Song); Assert.False(w.Playing); Assert.Single(pc.Toasts);
    }

    // ---------------------------------------------------------------- a song that ends meanwhile
    [Fact]
    public void EndedOverADeadConnectionItDoesNotLookAsIfItPlayed()
    {
        var w = New(); var pc = w.Start();
        w.Broken = id => id == "two" ? AudioEngine.Fault.Network : null; // (cannot be loaded ahead)
        pc.Play(List); w.Run(97_000); w.Die(); w.Run(5000);
        Assert.Equal(EngineState.Stopped, pc.Engine.State); Assert.NotEqual(PlayerState.Playing, pc.State);
        w.Drop(); w.Run(1000);
        Assert.Equal(PlayerState.Stopped, pc.State);
        w.Broken = _ => null; w.Back(); w.Run(Reconnected);
        Is(w, pc, "two", PlayerState.Playing);
    }

    [Theory, InlineData(false), InlineData(true)]
    public void ThePhoneSoughtInTheSongThisDeviceHadGoneOnTo(bool old)
    {
        var w = New(old: old); var pc = w.Start();
        pc.Play(List); w.Run(97_000); w.Drop(); w.Run(3000);
        w.Phone("next"); w.Phone("seek", new { positionMs = 50_000 });
        w.Back(); w.Run(8000);
        Is(w, pc, "two", PlayerState.Playing); Near(w.Position, pc.Engine.Position); Assert.InRange(pc.Engine.Position, 50, 60);
    }

    // ---------------------------------------------------------------- the end
    [Fact]
    public void TheGoodbyeWaitsForTheServerWhateverElseItSays()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000); w.Lag = 400;
        w.PhoneQueues("three"); w.Run(200); // arrives after the goodbye has been said
        var bye = pc.Close();
        w.Run(700); Assert.False(bye.IsCompleted);
        w.Run(200); Assert.True(w.Ends(bye)); Assert.Null(w.ActiveDevice);
    }
}
