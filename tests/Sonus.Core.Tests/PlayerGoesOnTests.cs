using System.Text.Json.Nodes;
using Sonus.Playback;
using Sonus.Services;

namespace Sonus.Core.Tests;

/// <summary>Play was pressed here while the server could not be told, and it did not take what the hello said: what the person
/// hears goes on, where it is (docs/protocol/connect.md, What each device does with a <c>session</c>).</summary>
public class PlayerGoesOnTests(ReferenceServer server) : WorldTests(server)
{
    /// <summary>Paused here at 21 s; then the connection is away, or the server is started again.</summary>
    private (World, Pc) Away(bool restart = false, bool old = false)
    {
        var w = New(old: old); var pc = w.Start();
        pc.Play(List); w.Run(20_000); pc.Do(m => m.Pause(), 1000);
        if (restart) w.Restart(); else w.Drop();
        w.Run(15_000);
        return (w, pc);
    }

    /// <summary>Play is pressed here, 3 s later there is a connection again, and this device has said hello over it.</summary>
    private static int PlayAndConnect(World w, Pc pc, int lag = 20)
    {
        int told = pc.Engine.Told.Count, hellos = w.Said.Count(x => x == "hello");
        pc.Do(m => m.Resume(), 3000);
        w.Lag = lag; w.Back();
        w.Until(() => w.Said.Count(x => x == "hello") > hellos);
        return told;
    }

    private static IEnumerable<JsonObject> Commands(World w) => w.Sent.SkipWhile(m => World.What(m) != "hello").Where(m => m["type"]!.GetValue<string>() == "command");
    private static string[] SinceTheLastHello(World w) =>
        [.. w.Sent.Skip(w.Sent.FindLastIndex(m => World.What(m) == "hello")).Where(m => m["type"]!.GetValue<string>() == "command").Select(World.What)];

    /// <summary>What was heard went on: the engine was told nothing but that.</summary>
    private static void Told(Pc pc, int since, params string[] expected) => Assert.Equal(expected, pc.Engine.Told.Skip(since));

    // ---------------------------------------------------------------- what the phone did meanwhile
    [Theory, InlineData(false, false), InlineData(true, false), InlineData(false, true), InlineData(true, true)]
    public void ThePhoneHasItPausedAtTheSameSong(bool restart, bool old)
    {
        var (w, pc) = Away(restart, old);
        w.Phone("play"); w.Run(5000); w.Phone("pause"); w.Run(1000);
        int told = PlayAndConnect(w, pc); w.Run(5000);
        Is(w, pc, "one", PlayerState.Playing); Assert.True(w.PlaysHere);
        Told(pc, told, "play"); Near(w.Position, pc.Engine.Position, 0.3); Assert.InRange(pc.Engine.Position, 28, 31); // its own place, not the phone's
        Assert.Equal(["seek", "transfer", "play"], SinceTheLastHello(w).Append("play").Distinct());
        Assert.All(w.Sent.Where(m => World.What(m) == "transfer"), m => { Assert.True(m["play"]!.GetValue<bool>()); Assert.NotNull(m["rev"]); });
        Assert.Empty(pc.Toasts);
    }

    [Theory, InlineData(false), InlineData(true)]
    public void ThePhoneHasItPausedAtAnotherSong(bool restart)
    {
        var (w, pc) = Away(restart);
        w.Phone("play"); w.Phone("next"); w.Run(5000); w.Phone("pause"); w.Run(1000);
        int told = PlayAndConnect(w, pc, lag: 200); w.Run(5000);
        Is(w, pc, "two", PlayerState.Playing); Assert.True(w.PlaysHere);
        Told(pc, told, "play", "load two@5"); Near(w.Position, pc.Engine.Position); // the old song sounds until then
        Assert.DoesNotContain("seek", SinceTheLastHello(w));
    }

    [Theory, InlineData(false), InlineData(true)]
    public void ThePhoneHadItAndLeftAtTheSameSong(bool restart)
    {
        var (w, pc) = Away(restart);
        w.Phone("play"); w.Run(30_000); w.PhoneLeaves(); w.Run(1000);
        int told = PlayAndConnect(w, pc); w.Run(5000);
        Is(w, pc, "one", PlayerState.Playing); Assert.True(w.PlaysHere);
        Told(pc, told, "play"); Near(w.Position, pc.Engine.Position, 0.3); Assert.InRange(pc.Engine.Position, 28, 31);
        Assert.Equal(["seek", "play"], SinceTheLastHello(w));
    }

    [Theory, InlineData(false), InlineData(true)]
    public void ThePhoneHadItAndLeftAtAnotherSong(bool restart)
    {
        var (w, pc) = Away(restart);
        w.Phone("play"); w.Phone("next"); w.Run(30_000); w.PhoneLeaves(); w.Run(1000);
        int told = PlayAndConnect(w, pc, lag: 200);
        w.Run(750); Assert.Equal((EngineState.Playing, "one"), (pc.Engine.State, pc.Engine.CurrentId));
        w.Run(5000);
        Is(w, pc, "two", PlayerState.Playing); Assert.True(w.PlaysHere);
        Told(pc, told, "play", "load two@30"); Near(w.Position, pc.Engine.Position);
    }

    /// <summary>This device is still the active one: it is back in time, or by its hello.</summary>
    [Theory, InlineData(false), InlineData(true)]
    public void ThePhonePausedItWhileThisDeviceHadItStill(bool next)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(20_000); w.Drop(); w.Run(500);
        pc.Do(m => m.Pause(), 500); if (next) w.Phone("next"); w.Phone("pause");
        int told = pc.Engine.Told.Count;
        pc.Do(m => m.Resume(), 2000); w.Back(); w.Run(8000);
        Is(w, pc, next ? "two" : "one", PlayerState.Playing); Assert.True(w.PlaysHere); Near(w.Position, pc.Engine.Position);
        if (!next) { Told(pc, told, "play"); Assert.InRange(pc.Engine.Position, 29, 32); }
    }

    [Theory, InlineData(200), InlineData(300)]
    public void ThePhoneSendsCommandsAllTheTime(int lag)
    {
        foreach (bool stays in new[] { false, true })
        {
            var (w, pc) = Away();
            w.Phone("play"); w.Run(5000); w.Phone("pause"); w.Run(1000); if (!stays) w.PhoneLeaves();
            int told = PlayAndConnect(w, pc, lag);
            for (int i = 0; i < 40; i++) { w.PhoneQueues("three"); w.Run(250); }
            w.Run(5000);
            Is(w, pc, "one", PlayerState.Playing); Assert.True(w.PlaysHere);
            Told(pc, told, "play"); Near(w.Position, pc.Engine.Position);
        }
    }

    [Theory, InlineData(20), InlineData(200)]
    public void ThePhonePlaysAfterAll(int lag)
    {
        foreach (bool stays in new[] { false, true })
            for (int when = 0; when <= 10 * lag; when += lag / 2)
            {
                var (w, pc) = Away();
                w.Phone("play"); w.Run(5000); w.Phone("pause"); w.Run(1000); if (!stays) w.PhoneLeaves();
                PlayAndConnect(w, pc, lag);
                w.Run(when); w.Phone("play"); pc.Do(m => m.Next(), 0); w.Run(3000);
                // whichever came last: one of the two plays, and only that one sounds
                Assert.True(w.Playing);
                Assert.Equal(w.PlaysHere ? EngineState.Playing : EngineState.Stopped, pc.Engine.State);
                if (when == 0) Assert.Equal(("one", false), (w.Song, w.PlaysHere)); // the next song was meant for this device
            }
    }

    // ---------------------------------------------------------------- what is pressed here while the server is told
    [Theory, InlineData(false), InlineData(true)]
    public void SoughtWhileTheServerIsTold(bool stays)
    {
        for (int when = 0; when <= 1300; when += 50)
        {
            var (w, pc) = Away();
            w.Phone("play"); w.Run(5000); w.Phone("pause"); w.Run(1000); if (!stays) w.PhoneLeaves();
            int told = PlayAndConnect(w, pc, lag: 200);
            w.Run(when); pc.Do(m => m.Seek(60), 5000);
            Is(w, pc, "one", PlayerState.Playing); Assert.True(w.PlaysHere);
            Told(pc, told, "play", "seek 60"); Near(65, pc.Engine.Position); Near(w.Position, pc.Engine.Position, 0.6);
        }
    }

    [Theory, InlineData(false), InlineData(true)]
    public void PausedAndPlayedWhileTheServerIsTold(bool another)
    {
        foreach (bool plays in new[] { false, true })
            for (int when = 0; when <= 1300; when += 50)
            {
                var (w, pc) = Away();
                w.Phone("play"); if (another) w.Phone("next"); w.Run(5000); w.PhoneLeaves(); w.Run(1000);
                PlayAndConnect(w, pc, lag: 200);
                w.Run(when); pc.Do(m => m.Pause(), 0); Assert.False(pc.Engine.State is EngineState.Playing or EngineState.Loading); // at once
                int told = pc.Engine.Told.Count;
                w.Run(150); if (plays) pc.Do(m => m.Resume(), 0);
                w.Run(5000);
                Is(w, pc, another ? "two" : "one", plays ? PlayerState.Playing : PlayerState.Paused);
                Assert.True(w.PlaysHere || (!plays && when <= 400)); // (paused before there was a connection: there was nothing to tell)
                Near(w.Position, pc.Music.Position);
                if (plays) Assert.DoesNotContain("pause", pc.Engine.Told.Skip(told)); else Assert.DoesNotContain(pc.Engine.Told.Skip(told), t => t == "play" || (t.StartsWith("load", StringComparison.Ordinal) && !t.EndsWith("paused", StringComparison.Ordinal)));
            }
    }

    [Theory, InlineData(false), InlineData(true)]
    public void NextAndPausePressedWhileTheServerIsTold(bool pauseFirst)
    {
        for (int when = 0; when <= 1300; when += 50)
        {
            var (w, pc) = Away();
            w.Phone("play"); w.Run(5000); w.Phone("pause"); w.Run(1000);
            PlayAndConnect(w, pc, lag: 200);
            w.Run(when);
            pc.Do(m => { if (pauseFirst) m.Pause(); else m.Next(); }, 60); pc.Do(m => { if (pauseFirst) m.Next(); else m.Pause(); }, 5000);
            Is(w, pc, "two", pauseFirst ? PlayerState.Playing : PlayerState.Paused); Assert.Empty(pc.Toasts);
            Assert.True(w.PlaysHere || when <= 400); // (paused before there was a connection: the phone has it)
        }
    }

    [Fact]
    public void WhatIsPressedWaitsHoweverLongTheServerIsTold()
    {
        var (w, pc) = Away();
        w.Phone("play"); w.Run(5000); w.PhoneLeaves();
        PlayAndConnect(w, pc, lag: 1500); w.Run(3100);
        pc.Do(m => m.Next(), 20_000);
        Is(w, pc, "two", PlayerState.Playing); Assert.Empty(pc.Toasts);
    }

    [Fact]
    public void ASongQueuedHereIsQueuedWhoeverPlays()
    {
        var (w, pc) = Away();
        w.Phone("play"); w.Run(5000); w.Phone("pause");
        PlayAndConnect(w, pc, lag: 200);
        w.Phone("play"); w.Run(250);
        pc.Do(m => { m.Next(); _ = m.QueueAddAsync(["three"]); }, 3000);
        Assert.Equal(("one", true, false), (w.Song, w.Playing, w.PlaysHere)); Assert.Equal(["three"], w.Queued);
    }

    [Fact]
    public void ThePauseAndPlayOfALossThatGoesOnWork()
    {
        var (w, pc) = Away();
        w.Phone("play"); w.Run(5000); w.PhoneLeaves(); w.Lag = 200;
        pc.Do(m => m.Resume(), 1000); w.Back(); w.Until(() => w.Said.Last() == "seek"); w.Drop(); w.Run(500);
        pc.Do(m => m.Pause(), 500); Assert.Equal(EngineState.Paused, pc.Engine.State);
        pc.Do(m => m.Resume(), 500); Assert.Equal(EngineState.Playing, pc.Engine.State);
        w.Back(); w.Run(Reconnected);
        Is(w, pc, "one", PlayerState.Playing); Assert.True(w.PlaysHere); Assert.Empty(pc.Toasts); Near(w.Position, pc.Engine.Position);
    }
}
