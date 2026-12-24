using Sonus.Playback;
using Sonus.Services;
using Fault = Sonus.Playback.AudioEngine.Fault;

namespace Sonus.Core.Tests;

/// <summary>The app's player and the session's server together: plays that count, songs that cannot play, a network that is
/// away for a moment, songs this device has not read yet, and what the person and the user's phone do meanwhile.</summary>
public class PlayerTests(ReferenceServer server) : WorldTests(server)
{
    private static readonly string[] Twenty = [.. Enumerable.Range(0, 20).Select(i => $"s{i}")];

    // ---------------------------------------------------------------- plays (rule T10)
    [Theory, InlineData(false), InlineData(true)]
    public void SongsHeardToTheEndCountOnceEach(bool old)
    {
        var w = New(old: old); var pc = w.Start();
        string[] Counted() => old ? w.Scrobbled : [.. w.Plays];
        pc.Play(List); w.Run(305_000);
        Assert.Equal(List, Counted()); Is(w, pc, "three", PlayerState.Paused);
        pc.Do(m => m.Resume(), 60_000);
        Assert.Equal([.. List, "three"], Counted());
        Assert.Empty(old ? w.Plays : w.Scrobbled); // by one side only
        if (old) Assert.DoesNotContain(w.Sent, m => m["heard"] is not null || World.What(m) == "heard");
    }

    [Fact]
    public void WithoutConnectThisDeviceCounts()
    {
        var w = New(connect: false); var pc = w.Start();
        pc.Play("one", "two"); w.Run(30_500); pc.Do(m => m.Seek(79), 21_000); w.Run(105_000);
        Assert.Equal(["one", "two"], w.Scrobbled); Assert.Equal(PlayerState.Stopped, pc.State);
        pc.Do(m => { m.SetOrder(PlaybackOrder.RepeatTrack); m.Resume(); }, 210_000);
        Assert.Equal(["one", "two", "two", "two"], w.Scrobbled);
    }

    [Fact]
    public void HeardHereAndOnThePhoneIsOnePlayAndALossLosesNothing()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(26_000);
        w.ToThePhone(); w.Run(5000); w.ToThePc(); w.Run(20_000);
        w.Drop(); w.Run(8000);
        Assert.Empty(w.Plays); // (it has been heard long enough by now, but not told)
        w.Back(); w.Run(12_000);
        Assert.Equal(["one"], w.Plays); Assert.Empty(w.Scrobbled);
    }

    [Fact]
    public void ASongTwiceInARowPlaysAndCountsTwice()
    {
        var w = New(); var pc = w.Start();
        pc.Play("one", "one", "two"); w.Run(310_000);
        Assert.Equal(["one", "one", "two"], w.Plays); Assert.Equal(["one@0", "one@0"], pc.Engine.Loads);
    }

    [Fact]
    public void OnRepeatOneASongCountsEachTime()
    {
        var w = New(); var pc = w.Start();
        pc.Do(m => m.SetOrder(PlaybackOrder.RepeatTrack)); pc.Play(List); w.Run(310_000);
        Assert.Equal(["one", "one", "one"], w.Plays);
    }

    // ---------------------------------------------------------------- the window closes
    [Fact]
    public void ClosingTheWindowTellsWhatWasHeardAndSaysGoodbye()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(39_600);
        var goodbye = pc.Close();
        Assert.Equal(EngineState.Stopped, pc.Engine.State); // silent at once
        Assert.False(goodbye.IsCompleted);
        w.Run(200);
        Assert.True(goodbye.IsCompletedSuccessfully);
        Assert.Null(w.ActiveDevice); Assert.False(w.Playing); // no grace period: another device can go on at once
        Near(40, w.Sent.Last(m => m["heard"] is not null)["heard"]!["ms"]!.GetValue<double>() / 1000);
        var again = w.Start();
        Is(w, again, "one", PlayerState.Paused);
        again.Do(m => m.Resume(), 60_000);
        Assert.Equal(["one"], w.Plays); // one play, with what was heard before
    }

    [Theory, InlineData(true), InlineData(false)]
    public void ClosingTheWindowIsNotHeldUpByAServerThatIsGone(bool noticed)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(5000);
        w.Die();
        if (noticed) w.Drop();
        w.Run(100);
        var goodbye = pc.Close();
        w.Run(1000);
        Assert.True(goodbye.IsCompletedSuccessfully);
    }

    // ---------------------------------------------------------------- songs that cannot play (rules T8, T9)
    [Fact]
    public void ASongThatCannotPlayIsTriedAgainThroughTheSession()
    {
        var w = New(["one"]); var pc = w.Start();
        w.Broken = _ => Fault.Song; pc.Play("one"); w.Run(2000);
        Is(w, pc, "one", PlayerState.Error);
        w.Broken = _ => null; int before = w.Sent.Count;
        pc.Do(m => m.Resume(), 3000);
        Assert.Equal(["play", "loaded", "playing"], w.Said.Skip(before)); // one start, no chase
        Is(w, pc, "one", PlayerState.Playing);
    }

    [Theory, InlineData(PlaybackOrder.Default, false), InlineData(PlaybackOrder.Default, true), InlineData(PlaybackOrder.RepeatPlaylist, false), InlineData(PlaybackOrder.RepeatPlaylist, true)]
    public void FiveSongsInARowThatCannotPlayStopIt(PlaybackOrder order, bool old)
    {
        var w = New(Twenty, old: old); var pc = w.Start();
        pc.Do(m => m.SetOrder(order)); w.Broken = _ => Fault.Song;
        pc.Play(Twenty); w.Run(20_000);
        Assert.Equal(5, w.Said.Count(e => e == "failed"));
        Is(w, pc, "s5", PlayerState.Error); Assert.Contains("连续 5 首", pc.Toasts[^1]);
    }

    [Fact]
    public void WithoutConnectFiveInARowStopItToo()
    {
        var w = New(Twenty, connect: false); var pc = w.Start();
        w.Broken = _ => Fault.Song; pc.Play(Twenty); w.Run(20_000);
        Assert.Equal(("s4", PlayerState.Error, 5), (pc.Song, pc.State, pc.Toasts.Count));
    }

    [Theory, InlineData(false), InlineData(true)]
    public void OneSongThatCannotPlayOnRepeat(bool old)
    {
        var w = New(["one"], old: old); var pc = w.Start();
        pc.Do(m => m.SetOrder(PlaybackOrder.RepeatPlaylist)); w.Broken = _ => Fault.Song;
        pc.Play("one"); w.Run(20_000);
        Is(w, pc, "one", PlayerState.Error); // nobody is told that it plays
        Assert.InRange(w.Said.Count(e => e == "failed"), 1, 5);
        w.Broken = _ => null; w.Phone("play"); w.Run(1000);
        Is(w, pc, "one", PlayerState.Playing);
    }

    [Theory, InlineData(true), InlineData(false)]
    public void ANextSongThatCouldNotBeLoadedAheadIsLoadedAnew(bool connect)
    {
        var w = New(connect: connect); var pc = w.Start();
        w.Broken = id => id == "two" ? Fault.Network : null; pc.Play(List); w.Run(99_000);
        w.Broken = _ => null; w.Run(5000);
        Assert.Equal(("two", PlayerState.Playing), (pc.Song, pc.State)); Assert.Empty(pc.Toasts);
    }

    [Theory, InlineData(true), InlineData(false)]
    public void ANetworkAwayForAMomentIsNoSongThatCannotPlay(bool connect)
    {
        var w = New(connect: connect); var pc = w.Start();
        void Blip() { pc.Engine.Break(Fault.Network); w.Run(600); }
        pc.Play(List); w.Run(10_000);
        Blip(); w.Run(5000); Blip(); w.Run(60_000); Blip(); pc.Do(m => m.Seek(10), 20_000); Blip();
        Assert.Equal(("one", PlayerState.Playing), (pc.Song, pc.State)); Assert.Empty(pc.Toasts);
        // but one that breaks at the same place every time is
        w.Broken = id => id == "one" ? Fault.Network : null; pc.Engine.Break(Fault.Network); w.Run(3000);
        Assert.Equal("two", pc.Song);
    }

    [Theory, InlineData(true), InlineData(false)]
    public void EveryPlayHasItsOwnSecondTry(bool connect)
    {
        var w = New(connect: connect); var pc = w.Start();
        for (int i = 0; i < 3; i++)
        {
            int left = 1;
            w.Broken = id => id == "one" && left-- > 0 ? Fault.Network : null; // away for a moment as it starts
            pc.Play(List); w.Run(20_000);
            Assert.Equal(("one", PlayerState.Playing), (pc.Song, pc.State));
        }
        Assert.Empty(pc.Toasts);
    }

    [Theory, InlineData(true, true), InlineData(true, false), InlineData(false, true)]
    public void ASeekWhileTheServerIsAskedIsNotLost(bool connect, bool here)
    {
        var w = New(connect: connect); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        w.HttpLag = 1500; pc.Engine.Break(Fault.Network); w.Run(300);
        if (here) pc.Do(m => m.Seek(60), 5000); else { w.Phone("seek", new { positionMs = 60_000 }); w.Run(5000); }
        Near(64, pc.Engine.Position, 2);
        if (connect) Near(64, w.Position, 2);
    }

    [Fact]
    public void AnotherChangeWhileTheServerIsAskedJumpsOverNothing()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        w.HttpLag = 4000; pc.Engine.Break(Fault.Network); w.Run(3000); w.PhoneQueues("three"); w.Run(1100);
        Assert.StartsWith("one@10.", pc.Engine.Loads[^1]); // where it broke off
    }

    [Theory, InlineData(true), InlineData(false)]
    public void PausedWhileTheServerIsAsked(bool connect)
    {
        var w = New(connect: connect); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        w.HttpLag = 1500; pc.Engine.Break(Fault.Network); w.Run(300);
        pc.Do(m => m.TogglePlay(), 5000);
        Assert.Equal((PlayerState.Paused, EngineState.Paused), (pc.State, pc.Engine.State));
        pc.Do(m => m.Resume(), 1000);
        Assert.Equal(PlayerState.Playing, pc.State);
    }

    [Fact]
    public void AfterTheServerWasGoneASeekMovesThePlaceItGoesOnFrom()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(20_000);
        w.Down = true; w.Broken = _ => Fault.Network; pc.Engine.Break(Fault.Network); w.Run(1000);
        Is(w, pc, "one", PlayerState.Error);
        w.Down = false; w.Broken = _ => null; w.Phone("seek", new { positionMs = 70_000 }); w.Run(500);
        Near(70, pc.Music.Position);
        pc.Do(m => m.Resume(), 1000);
        Is(w, pc, "one", PlayerState.Playing); Near(71, pc.Engine.Position);
    }

    [Fact]
    public void AfterTheServerWasGoneThePhonePressesPlay()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(20_000);
        w.Down = true; w.Broken = _ => Fault.Network; pc.Engine.Break(Fault.Network); w.Run(1000);
        w.Down = false; w.Broken = _ => null; w.Phone("play"); w.Run(1000);
        Is(w, pc, "one", PlayerState.Playing); Near(21, pc.Engine.Position);
    }

    [Fact]
    public void NoDataAndNoServerIsSaidAfterAWhile()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        w.NoData = w.Down = true; w.Run(12_000);
        Is(w, pc, "one", PlayerState.Error);
        w.NoData = w.Down = false; pc.Do(m => m.Resume(), 1000);
        Is(w, pc, "one", PlayerState.Playing); Near(11, pc.Engine.Position);
    }

    [Fact]
    public void AnOutputDeviceThatFailsIsNoFaultOfTheSong()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        pc.Engine.Break(Fault.OutputDevice); w.Run(1000);
        Is(w, pc, "one", PlayerState.Error);
        pc.Do(m => m.Resume(), 60_000);
        Is(w, pc, "one", PlayerState.Playing); Near(70.4, pc.Engine.Position); Assert.Equal(["one"], w.Plays);
    }

    // ---------------------------------------------------------------- waiting for data
    [Fact]
    public void ASongThatWaitedForDataDoesNotJumpAheadByAsMuch()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        w.NoData = true; w.Run(4000); w.NoData = false; w.Run(1000);
        double at = pc.Engine.Position;
        Near(at, w.Position, 0.3); // the session's clock had moved on: it was told
        w.PhoneQueues("three"); w.Run(500);
        Near(at + 0.5, pc.Engine.Position, 0.3);
        // short waits add up
        at = pc.Engine.Position;
        for (int i = 0; i < 8; i++) { w.NoData = true; w.Run(250); w.NoData = false; w.Run(250); }
        w.PhoneQueues("two"); w.Run(500);
        Near(at + 2.5, pc.Engine.Position, 0.5); Near(pc.Engine.Position, w.Position, 0.3);
    }

    [Fact]
    public void ThePhoneQueuesASongWhileThisDeviceWaitsForData()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        double at = pc.Engine.Position;
        w.NoData = true; w.Run(4000); w.PhoneQueues("three"); w.Run(500);
        w.NoData = false; w.Run(1000);
        Near(at + 1, pc.Engine.Position, 0.3); Near(pc.Engine.Position, w.Position, 0.3);
        // but a place that was asked for is gone to
        w.Phone("seek", new { positionMs = 0 }); w.Run(1000);
        Near(1, pc.Engine.Position, 0.3); Near(pc.Engine.Position, w.Position, 0.3);
    }

    [Theory, InlineData(1000), InlineData(2000)]
    public void OnASlowConnectionWhatThisDeviceSaysItselfDoesNotPullItBack(int lag)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        double at = pc.Engine.Position;
        w.Lag = lag; int sent = w.Sent.Count;
        w.NoData = true; w.Run(3000); w.NoData = false; w.Run(15_000);
        Near(at + 15, pc.Engine.Position, 0.3);
        Assert.Single(w.Said.Skip(sent), e => e is "playing" or "position");
        // nor when several things it said are on the way, the phone's queue comes in between, and what it says every 30 s
        for (int i = 0; i < 3; i++) { w.NoData = true; w.Run(400); w.NoData = false; w.Run(200); }
        w.PhoneQueues("three"); w.Run(40_000);
        Near(at + 55.6, pc.Engine.Position, 0.5);
        Assert.Equal(["one@0"], pc.Engine.Loads);
    }

    [Fact]
    public void ASeekInTheSameMillisecondAsAReportIsDone()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        pc.Do(m => m.Seek(30), 0);
        w.Until(() => w.Said.Last() == "position");
        long at = w.Session["at"]!.GetValue<long>();
        for (int i = 0; i < 100 && w.Session["at"]!.GetValue<long>() == at; i++) w.Run(1);
        at = w.Session["at"]!.GetValue<long>();
        w.Phone("seek", new { positionMs = 70_000 }); // the server has just taken the report
        Assert.Equal(at, w.Session["at"]!.GetValue<long>());
        w.Run(2000);
        Near(72, pc.Engine.Position); Near(72, w.Position);
    }

    [Fact]
    public void OnASlowConnectionASeekIsDoneOnce()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        w.Lag = 1500;
        pc.Do(m => m.Seek(50), 3000); // (the way there and back)
        double at = pc.Engine.Position;
        Near(50, at);
        w.Run(20_000);
        Near(at + 20, pc.Engine.Position, 0.3);
    }

    [Fact]
    public void NorWhenThePhoneQueuesASongInTheMomentItPlaysOn()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        w.NoData = true; w.Run(4000);
        double at = pc.Engine.Position;
        w.NoData = false;
        w.Until(() => pc.Engine.State == EngineState.Playing);
        w.PhoneQueues("three"); // before the server has heard that it plays on
        for (int i = 0; i < 20; i++) { w.Run(50); Assert.InRange(pc.Engine.Position, at - 0.1, at + 1.2); }
        Near(pc.Engine.Position, w.Position, 0.3);
    }

    [Fact]
    public void ThePhoneSeeksWhileThisDeviceWaitsForData()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        w.NoData = true; w.Run(2000); w.Phone("seek", new { positionMs = 60_000 }); w.Run(1000); w.NoData = false; w.Run(2000);
        Is(w, pc, "one", PlayerState.Playing);
        Near(62, pc.Engine.Position, 1.5); Near(pc.Engine.Position, w.Position, 0.3);
    }

    // ---------------------------------------------------------------- songs this device has not read yet
    [Fact]
    public void ASongAddedSinceTheLibraryWasReadPlaysAndTheOldOneDoesNotSoundOnUnderIt()
    {
        var w = New(["one"], ["new"]); var pc = w.Start();
        pc.Play("one"); w.Run(10_000);
        w.PhonePlays("new"); w.Run(400);
        Is(w, pc, "new", PlayerState.Playing); Assert.Equal("new", pc.Engine.CurrentId);
        w.Run(60_000);
        Assert.Equal(["new"], w.Plays);
        Assert.Single(w.Calls, c => c.Method == "getSong");
    }

    [Fact]
    public void ANewSongPausedBeforeItWasAskedForBeginsWhereItWas()
    {
        var w = New(["one"], ["new"]); var pc = w.Start();
        w.HttpLag = 1000;
        w.Phone("playContext", new { ids = new[] { "new" }, positionMs = 60_000 }); w.ToThePc(); w.Run(300); w.Phone("pause"); w.Run(3000);
        Is(w, pc, "new", PlayerState.Paused);
        pc.Do(m => m.Resume(), 1000);
        Is(w, pc, "new", PlayerState.Playing); Near(61.3, pc.Engine.Position);
    }

    [Fact]
    public void ANewSongThatThePhonePlaysIsKnownHere()
    {
        var w = New(["one"], ["new"]); var pc = w.Start();
        int redrawn = 0; pc.Music.PlayerChanged += () => { if (pc.Song == "new") redrawn++; };
        w.PhonePlays("new", "one"); w.Run(5000);
        Assert.Equal(("new", PlayerState.Playing), (pc.Song, pc.State));
        Assert.True(redrawn > 0);
        Assert.Single(w.Calls, c => c.Method == "getSong");
    }

    [Fact]
    public void ANewSongThatThePhoneQueuesIsKnownHereAndLoadedAhead()
    {
        var w = New(["one"], ["new", "newer"]); var pc = w.Start();
        pc.Play("one"); w.Run(500);
        int redrawn = 0; pc.Music.QueueChanged += () => redrawn++;
        w.PhoneQueues("new", "newer", "gone"); w.Run(5000);
        Assert.Equal(["new", "newer"], pc.Music.Queue.Entries.Select(e => pc.Music.Library.Track(e.TrackId)?.Title));
        Assert.Equal("new", pc.Engine.NextId);
        Assert.Equal(2, redrawn); // as it was queued, and once they were known
        w.PhoneQueues("one"); w.Run(500);
        Assert.Equal(2, w.Calls.Count(c => c.Method == "getSong"));
    }

    [Fact]
    public void ASongTheServerCouldNotBeAskedForIsAskedForAgain()
    {
        var w = New(["one"], ["new"]); var pc = w.Start();
        pc.Play("one"); w.Down = true; w.PhoneQueues("new"); w.Run(1000);
        Assert.Null(pc.Music.Library.Track("new"));
        w.Down = false; w.PhoneQueues("one"); w.Run(1000);
        Assert.Equal("new", pc.Engine.NextId);
    }

    // ---------------------------------------------------------------- what the person does
    [Fact]
    public void PlayWhileItPlaysChangesNothing()
    {
        var w = New(connect: false); var pc = w.Start();
        pc.Play(List); w.Run(5000);
        pc.Do(m => m.Resume(), 5000); // (接着播放 in a toast from before)
        Assert.Equal(PlayerState.Playing, pc.State); Near(10.4, pc.Music.Position);
    }

    [Theory, InlineData(true), InlineData(false)]
    public void ThePlayKeyWithNothingLoadedDoesWhatTheButtonDoes(bool connect) // rule P6
    {
        var w = New(connect: connect); var pc = w.Start();
        pc.Engine.PressPlay(); w.Run(2000);
        Assert.Equal(("one", PlayerState.Playing), (pc.Song, pc.State)); Assert.Empty(pc.Toasts);
    }

    [Fact]
    public void TheMediaKeysControlTheDeviceThatPlays() // rule I2
    {
        var w = New(); var pc = w.Start();
        w.PhonePlays(List); w.Run(2000);
        Assert.Equal("one", pc.Engine.Remote);
        pc.Engine.PressPause(); w.Run(500); Assert.False(w.Playing);
        pc.Engine.PressPlay(); w.Run(500); Assert.True(w.Playing);
        Assert.False(w.PlaysHere);
    }

    [Theory, InlineData(true), InlineData(false)]
    public void ClearedSongsQueuedByHandComeBackWithUndo(bool connect) // rule W6
    {
        var w = New(connect: connect); var pc = w.Start();
        string[] Queued() => [.. pc.Music.Queue.Entries.Where(e => e.Manual).Select(e => e.TrackId)];
        pc.Play(List); pc.Do(m => m.QueueAddAsync(["three", "one"]));
        var cleared = pc.Do(m => m.QueueClearAsync(manual: true));
        Assert.Equal(["three", "one"], cleared); Assert.Empty(Queued());
        pc.Do(m => m.QueueAddAsync(["two"])); pc.Do(m => m.QueueAddAsync(cleared!, next: true));
        Assert.Equal(["three", "one", "two"], Queued());
        Assert.Equal([], pc.Do(m => m.QueueClearAsync(manual: false))); // no way back for the list
        Assert.All(pc.Music.Queue.Entries, e => Assert.True(e.Manual));
    }

    [Fact]
    public void AClearTheServerDidNotDoIsNotOffered()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); pc.Do(m => m.QueueAddAsync(["three"]));
        w.Drop();
        Assert.Null(pc.Do(m => m.QueueClearAsync(manual: true), 5000));
        Assert.Single(pc.Toasts);
    }

    [Fact]
    public void PlayAndPauseAtOnce()
    {
        var w = New(); var pc = w.Start();
        pc.Do(m => { m.Play(new PlayContext("album", "x", "x"), List, "one"); m.Pause(); }, 3000);
        Is(w, pc, "one", PlayerState.Paused);
        pc.Do(m => { m.Resume(); m.Pause(); m.Resume(); }, 3000);
        Is(w, pc, "one", PlayerState.Playing);
    }

    [Fact]
    public void ThePhoneMovesTheListOn()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(5000); pc.Do(m => m.Pause(), 2000);
        w.Phone("next"); w.Run(2000); Is(w, pc, "two", PlayerState.Playing); Assert.Equal("two", pc.Engine.CurrentId);
        w.Phone("previous"); w.Run(1000); Is(w, pc, "one", PlayerState.Playing); Assert.Equal("one", pc.Engine.CurrentId);
    }

    [Fact]
    public void AServerThatDoesNotArrangeAlbumsIsSentTheOrder()
    {
        var w = New(can: []); var pc = w.Start();
        pc.Play(List); pc.Do(m => m.SetOrder(PlaybackOrder.ShuffleAlbums)); pc.PlayAt(1, List);
        var mode = w.Sent.Single(m => World.What(m) == "mode"); var start = w.Sent.Last(m => World.What(m) == "playContext");
        string[] Order(System.Text.Json.Nodes.JsonObject m) => [.. m["order"]!.AsArray().Select(x => x!.GetValue<string>())];
        Assert.Equal((3, "one"), (Order(mode).Length, Order(mode)[0]));
        Assert.Equal((3, "two"), (Order(start).Length, Order(start)[0])); Assert.Null(start["startIndex"]);
        Is(w, pc, "two", PlayerState.Playing);
    }

    [Fact]
    public void NothingIsSentWhileNothingHappens()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(5000);
        int sent = w.Sent.Count; w.Run(25_000);
        Assert.InRange(w.Sent.Count - sent, 0, 1);
        pc.Do(m => m.Pause(), 1000);
        sent = w.Sent.Count; w.Run(60_000);
        Assert.Equal(sent, w.Sent.Count);
    }
}
