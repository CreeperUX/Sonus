using Sonus.Playback;
using Sonus.Services;

namespace Sonus.Core.Tests;

/// <summary>The active device and a connection to the session that breaks (docs/protocol/connect.md, Lifetime; rule C4 of
/// docs/experience/README.md): it plays on, what is done here meanwhile holds, and a command given elsewhere wins.</summary>
public class PlayerLossTests(ReferenceServer server) : WorldTests(server)
{
    [Fact]
    public void BackAfterALossItGoesOnWhereItIs()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(25_000);
        w.Drop(); w.Run(25_000); // (the report due every 30 s falls into it)
        double at = pc.Engine.Position;
        w.Back(); w.Run(Reconnected);
        Near(at + 40, pc.Engine.Position); Near(at + 40, w.Position);
        Assert.Equal(["one@0"], pc.Engine.Loads);
    }

    [Theory, InlineData(false), InlineData(true)]
    public void PausedHereDuringALossItStaysPaused(bool phoneQueues)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        w.Drop(); w.Run(200);
        pc.Do(m => m.Pause());
        if (phoneQueues) w.PhoneQueues("three");
        w.Back(); w.Run(5000);
        Is(w, pc, "one", PlayerState.Paused);
        Assert.Equal(phoneQueues ? ["three"] : [], pc.Music.Queue.Entries.Where(e => e.Manual).Select(e => e.TrackId));
    }

    [Fact]
    public void SoughtHereDuringALossItStaysThereWhateverThePhoneQueues()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        w.Drop(); w.Run(200);
        pc.Do(m => m.Seek(60)); w.PhoneQueues("three");
        w.Back(); w.Run(5000);
        Near(65.4, pc.Engine.Position); Near(65.4, w.Position);
    }

    [Fact]
    public void PlayedOnHereDuringALossItPlaysOnWhateverThePhoneQueues()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        pc.Do(m => m.Pause(), 1000);
        w.Drop(); w.Run(200);
        pc.Do(m => m.Resume()); w.PhoneQueues("three");
        w.Back(); w.Run(5000);
        Is(w, pc, "one", PlayerState.Playing);
    }

    [Fact]
    public void PlayedOnHereDuringALossAndStillWaitingForDataItPlaysOn()
    {
        var w = New(); var pc = w.Start();
        w.PhonePlays(List); w.Phone("pause"); w.NoData = true; w.ToThePc(); w.Run(500);
        w.Drop(); w.Run(100);
        pc.Do(m => m.Resume()); w.Back(); w.Run(5000);
        w.PhoneQueues("three"); w.Run(1000);
        w.NoData = false; w.Run(3000);
        Is(w, pc, "one", PlayerState.Playing);
        int sent = w.Sent.Count;
        w.Run(4000);
        Assert.Equal(sent, w.Sent.Count); // and nothing chases
    }

    [Theory, InlineData("pause", null, PlayerState.Paused, 12), InlineData("seek", 70_000, PlayerState.Playing, 74)]
    public void ACommandGivenElsewhereDuringTheLossWins(string action, int? positionMs, PlayerState state, double at)
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(11_000);
        w.Drop(); w.Run(200);
        w.Phone(action, new { positionMs });
        w.Back(); w.Run(4000);
        Is(w, pc, "one", state);
        Near(at, pc.Music.Position); Near(at, w.Position);
    }

    [Fact]
    public void WhatThisDeviceSaidOnADeadConnectionIsForgotten()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(3000);
        w.Die(); int sent = w.Sent.Count;
        w.NoData = true; w.Run(1000); w.NoData = false; w.Run(5000); // says where it plays on, and nobody hears it
        var said = Assert.Single(w.Sent.Skip(sent), m => World.What(m) == "playing");
        w.Drop(); w.Back(); w.Run(3000);
        w.Phone("seek", new { positionMs = said["positionMs"]!.GetValue<long>() }); // the phone asks for that very place
        w.Run(1500);
        Assert.True(w.PlaysHere);
        Is(w, pc, "one", PlayerState.Playing); Near(w.Position, pc.Engine.Position, 0.5);
        Assert.InRange(pc.Engine.Position, 3, 7); // (not at 11, where it had got to by itself)
    }

    [Theory, InlineData(false), InlineData(true)]
    public void TheAnswerToAReportWasLostWithTheConnection(bool old)
    {
        var w = New(old: old); var pc = w.Start();
        pc.Play(List);
        w.Until(() => w.Said.Last() == "position");
        w.Run(20); w.Drop(); w.Run(500); // the server has got it; what it said is lost
        pc.Do(m => m.Pause()); w.Back(); w.Run(5000);
        Is(w, pc, "one", PlayerState.Paused);
    }

    [Fact]
    public void TheAnswerToWhatWasSaidAfterALossIsLostWithTheNext()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        w.Drop(); w.Run(200); pc.Do(m => m.Pause()); w.Back();
        w.Until(() => w.Said.Contains("paused"));
        w.Run(20); w.Drop(); w.Run(500);
        Assert.False(w.Playing);
        pc.Do(m => m.Resume()); w.Back(); w.Run(5000); // the session was playing when this device last heard of it
        Is(w, pc, "one", PlayerState.Playing);
    }

    [Fact]
    public void PausedWhileTheConnectionComesBack()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(10_000);
        w.Drop(); w.Run(14_000); w.Back();
        w.Until(() => w.Said.Count(e => e == "hello") == 2);
        pc.Do(m => m.Pause()); w.Run(3000); // the hello said that it plays
        Is(w, pc, "one", PlayerState.Paused);
    }

    [Theory, InlineData(false), InlineData(true)]
    public void PausedHereDuringALossLongerThanTheServerWaits(bool old)
    {
        var w = New(old: old); var pc = w.Start();
        pc.Play(List); w.Run(30_000);
        w.Drop(); w.Run(500);
        pc.Do(m => m.Pause()); w.Run(20_000); w.Back(); w.Run(Reconnected);
        Is(w, pc, "one", PlayerState.Paused);
        Assert.True(w.PlaysHere); Near(30.9, pc.Music.Position);
    }

    [Fact]
    public void ThePhoneTakesOverDuringALossAndThisDeviceIsSilentWhenItIsBack()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(30_000);
        w.Drop(); w.Run(1000); w.ToThePhone(); w.Run(25_000); w.Back(); w.Run(Reconnected);
        Assert.Equal(EngineState.Stopped, pc.Engine.State);
        Assert.False(w.PlaysHere);
        Assert.Equal(["one"], w.Plays.Concat(w.Scrobbled)); // (it was heard here for long enough)
    }

    [Theory, InlineData(false), InlineData(true)]
    public void ThePhoneGoesOnWhileThePcSleepsAndThenThePcPlays(bool old)
    {
        var w = New(old: old); var pc = w.Start();
        pc.Play(List); w.Run(20_000);
        w.Drop(); w.Run(15_000); w.Phone("play"); w.Run(5000); w.Back(); w.Run(Reconnected);
        Assert.Equal(EngineState.Stopped, pc.Engine.State);
        w.ToThePc(); w.Run(3000);
        Is(w, pc, w.Song!, PlayerState.Playing);
    }

    // ---------------------------------------------------------------- songs that end meanwhile
    [Fact]
    public void ASongThatEndedOnADeadConnection()
    {
        var w = New(); var pc = w.Start();
        w.Broken = id => id == "two" ? AudioEngine.Fault.Network : null; // (cannot be loaded ahead)
        pc.Play(List); w.Run(95_000);
        w.Die(); w.Run(6000);
        Assert.Equal(EngineState.Stopped, pc.Engine.State);
        w.Broken = _ => null; w.Drop(); w.Back(); w.Run(5000);
        Is(w, pc, "two", PlayerState.Playing);
    }

    [Fact]
    public void TheEngineWentOnOverADeadConnection()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(95_000);
        w.Die(); w.Run(60_000);
        Assert.Equal("two", pc.Engine.CurrentId);
        w.Drop(); w.Back(); w.Run(10_000);
        Is(w, pc, "two", PlayerState.Playing);
        w.Run(120_000);
        Assert.Equal(List, w.Plays.Concat(w.Scrobbled)); // each counted once
        Assert.Equal(["one@0"], pc.Engine.Loads);
    }

    [Fact]
    public void WhatSoundsIsWhatShowsAlsoBeforeTheLossIsNoticed()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(95_000);
        w.Die(); w.Run(12_000);
        Assert.Equal(("two", "two"), (pc.Engine.CurrentId, pc.Song));
        w.Drop(); w.Run(500);
        Assert.Equal(("two", "three"), (pc.Song, pc.Engine.NextId)); // and the one after it is loaded ahead from here
        double at = pc.Engine.Position;
        pc.Do(m => m.Pause()); pc.Do(m => m.Resume(), 1000);
        Assert.Equal("two", pc.Engine.CurrentId); Near(at + 1.4, pc.Engine.Position);
        Assert.Equal(["one@0"], pc.Engine.Loads);
    }

    [Fact]
    public void TwoSongsFurtherTheSessionFollowsOneAfterTheOther()
    {
        string[] songs = ["one", "two", "three", "four"];
        var w = New(songs, seconds: 30); var pc = w.Start();
        pc.Play(songs); w.Run(28_000);
        w.Drop(); w.Run(33_000);
        Assert.Equal("three", pc.Engine.CurrentId);
        w.Back(); // (the attempt after 31 s has just failed: the next is 30 s later)
        w.Run(Reconnected);
        Is(w, pc, "four", PlayerState.Playing);
        w.Run(30_000);
        Assert.Equal(songs.Order(), w.Plays.Concat(w.Scrobbled).Order());
        Assert.Equal(["one@0"], pc.Engine.Loads);
    }

    [Fact]
    public void InRandomOrderTheNextSongWaitsForTheConnection()
    {
        var w = New(); var pc = w.Start();
        pc.Do(m => m.SetOrder(PlaybackOrder.Random)); pc.Play(List); w.Run(98_000);
        w.Drop(); w.Run(4000);
        Assert.Equal(PlayerState.Stopped, pc.State);
        w.Back(); w.Run(10_000);
        Is(w, pc, w.Song!, PlayerState.Playing);
        Assert.Equal(["one"], w.Plays.Concat(w.Scrobbled));
    }

    [Fact]
    public void EndedOfflineAndPlayedAgainOffline()
    {
        var w = New(); var pc = w.Start();
        pc.Do(m => m.SetOrder(PlaybackOrder.Random)); pc.Play(List); w.Run(98_000);
        w.Drop(); w.Run(4000);
        pc.Do(m => m.Resume(), 5000); w.Back(); w.Run(Reconnected);
        Is(w, pc, "one", PlayerState.Playing);
        Near(45, pc.Engine.Position); Near(45, w.Position);
    }

    // ---------------------------------------------------------------- the end of the list, and a loss after it
    [Theory, InlineData(false), InlineData(true)]
    public void AfterTheEndOfTheListALossAndPlay(bool old)
    {
        var w = New(old: old); var pc = w.Start();
        pc.Play(List); w.Run(305_000);
        Is(w, pc, "three", PlayerState.Paused); Near(0, pc.Music.Position);
        w.Drop(); w.Run(15_000); w.Back(); w.Run(Reconnected);
        Is(w, pc, "three", PlayerState.Paused); Near(0, pc.Music.Position); Near(0, w.Position);
        pc.Do(m => m.Resume(), 3000);
        Is(w, pc, "three", PlayerState.Playing); Near(3, pc.Engine.Position);
    }

    [Theory, InlineData(false), InlineData(true)]
    public void AfterTheEndOfTheListPlayWithoutTheConnection(bool old)
    {
        var w = New(old: old); var pc = w.Start();
        pc.Play(List); w.Run(305_000);
        w.Drop(); w.Run(1000);
        pc.Do(m => m.Resume(), 5000);
        Assert.Equal((PlayerState.Playing, EngineState.Playing), (pc.State, pc.Engine.State));
        w.Back(); w.Run(Reconnected);
        Is(w, pc, "three", PlayerState.Playing); Near(45, pc.Engine.Position); Near(45, w.Position);
    }

    [Fact]
    public void AfterTheEndOfTheListASeekWithoutTheConnection()
    {
        var w = New(); var pc = w.Start();
        pc.Play(List); w.Run(305_000);
        w.Drop(); w.Run(500); pc.Do(m => m.Seek(40)); w.Back(); w.Run(5000);
        Near(40, pc.Music.Position); Near(40, w.Position);
        pc.Do(m => m.Resume(), 3000);
        Is(w, pc, "three", PlayerState.Playing); Near(43, pc.Engine.Position);
    }

    [Theory, InlineData(false, 3000), InlineData(true, 3000), InlineData(false, 60_000), InlineData(true, 60_000)]
    public void StoppedAfterThisSongItStaysStopped(bool old, double away)
    {
        var w = New(old: old); var pc = w.Start();
        pc.Play(List); pc.Do(m => m.SetStopAfterCurrent(true)); w.Run(105_000);
        Is(w, pc, "one", PlayerState.Paused);
        w.Drop(); w.Run(away); w.Back(); w.Run(Reconnected);
        Is(w, pc, "one", PlayerState.Paused);
    }

    [Theory, InlineData(false), InlineData(true)]
    public void AtTheEndOfTheListAQueuedSongDoesNotStartByItself(bool old)
    {
        var w = New(old: old); var pc = w.Start();
        pc.Play(List); w.Run(305_000);
        w.PhoneQueues("one"); w.Run(1000);
        w.Drop(); w.Run(3000); w.Back(); w.Run(10_000);
        Is(w, pc, "three", PlayerState.Paused);
    }

    [Fact]
    public void AServerWithoutNumbersComesBackToTheSameSong()
    {
        var w = New(old: true, seconds: 20); var pc = w.Start();
        pc.Do(m => m.SetOrder(PlaybackOrder.RepeatPlaylist)); pc.Play("one", "two"); w.Run(1000);
        w.Die(); w.Run(25_000);
        Assert.Equal("two", pc.Engine.CurrentId);
        w.Phone("clear", new { manual = false }); // after the first song the list is at the first again
        w.Drop(); w.Back(); w.Run(5000);
        Is(w, pc, "one", PlayerState.Playing); Assert.Equal("one", pc.Engine.CurrentId);
    }

    [Fact]
    public void AServerWithoutNumbersStoppedAfterASongTheEngineHadLeft()
    {
        var w = New(old: true); var pc = w.Start();
        pc.Play(List); w.Run(97_000);
        w.Die(); w.Run(8000);
        Assert.Equal("two", pc.Engine.CurrentId);
        w.Phone("stopAfterCurrent", new { on = true });
        w.Drop(); w.Back(); w.Run(5000);
        Is(w, pc, "one", PlayerState.Paused); Near(0, pc.Music.Position);
    }

    [Fact]
    public void ThePhonePlaysTheLastSongAgainWhileTheConnectionIsDead()
    {
        var w = New(["one"], old: true, seconds: 20); var pc = w.Start();
        pc.Play("one"); w.Run(25_000);
        Is(w, pc, "one", PlayerState.Paused);
        w.Phone("seek", new { positionMs = 10_000 }); w.Run(500);
        w.Die(); w.Phone("play"); w.Run(12_000); // the session's clock has come to the end; nothing has sounded
        w.Drop(); w.Back(); w.Run(3000);
        Assert.False(w.Playing); Assert.Equal(PlayerState.Paused, pc.State); // ended, not "plays" for ever
    }

    [Fact]
    public void TheEndWasSaidButItsAnswerLost()
    {
        var w = New(old: true); var pc = w.Start();
        pc.Do(m => m.Play(new PlayContext("album", "x", "x"), ["one"]));
        w.Until(() => w.Said.Last() == "ended");
        w.Run(20); w.Drop(); w.Run(500); w.Back(); w.Run(5000);
        Is(w, pc, "one", PlayerState.Paused);
        w.PhoneQueues("two"); w.Run(500); w.Drop(); w.Run(500); w.Back(); w.Run(5000);
        Is(w, pc, "one", PlayerState.Paused);
    }
}
