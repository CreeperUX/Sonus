using Sonus.Core.Connect;

namespace Sonus.Core.Tests;

/// <summary>What the active device's engine does about a session (docs/protocol/connect.md).</summary>
public class SessionFollowTests
{
    private readonly SessionFollow _follow = new();
    private FollowStep At(string key, long play) => _follow.Follow(new SessionCurrent(key, key[(key.IndexOf(':') + 1)..], key[0] == 'q'), play);

    [Fact]
    public void AnEntryIsLoadedOnceAndAgainWhenItBeginsAgain()
    {
        Assert.Equal(FollowStep.Load, At("c0:a", 1));
        Assert.Equal(FollowStep.Same, At("c0:a", 1));
        Assert.Equal(FollowStep.Load, At("c1:b", 2));
        Assert.True(_follow.Ended());
        Assert.Equal(FollowStep.Wait, At("c1:b", 2)); // the end is reported; something else changed meanwhile
        Assert.Equal(FollowStep.Again, At("c1:b", 3)); // repeat one
        Assert.False(_follow.IsBehind);
        _follow.Leave();
        Assert.Equal(FollowStep.Load, At("c1:b", 3));
    }

    [Fact]
    public void AServerWithoutNumbersIsFollowedByItsEntries()
    {
        Assert.Equal(FollowStep.Load, At("c0:a", 0));
        Assert.True(_follow.Ended());
        Assert.Equal(FollowStep.Same, At("c0:a", 0)); // maybe the same song again: the position says so
        Assert.True(_follow.IsBehind);
        Assert.Equal(FollowStep.Same, _follow.Follow(new("c0:a", "a", false), 0, fromStart: true)); // it has heard of the end
        Assert.False(_follow.IsBehind);
        // it stopped after that song, and the engine had gone on to the next
        _follow.WentOn("b");
        Assert.Equal(FollowStep.Wait, At("c0:a", 0));
        Assert.Equal(FollowStep.Load, _follow.Follow(new("c0:a", "a", false), 0, fromStart: true));
        Assert.False(_follow.IsBehind);
    }

    [Fact]
    public void TheSessionFollowsTheSongTheEngineWentOnTo()
    {
        At("c0:a", 1);
        _follow.WentOn("b");
        Assert.Equal(FollowStep.Wait, At("c0:a", 1));
        Assert.True(_follow.IsBehind);
        Assert.Equal(FollowStep.There, At("c1:b", 2));
        Assert.False(_follow.IsBehind);
        Assert.Equal(FollowStep.Same, At("c1:b", 2));
    }

    [Fact]
    public void TheSessionWentSomewhereElse()
    {
        At("c0:a", 1);
        _follow.WentOn("b");
        Assert.Equal(FollowStep.Load, At("q1:x", 2));
        _follow.WentOn("b");
        Assert.Equal(FollowStep.Load, At("q1:x", 3)); // it stopped after that song: at its start again, and the engine is at another
    }

    [Fact]
    public void SongsThatEndedWhileTheConnectionWasDownAreGoneThroughOneByOne()
    {
        At("c0:a", 1);
        _follow.WentOn("b");
        Assert.False(_follow.Ended()); // b's end: the session is still at a
        Assert.Equal("c0:a", _follow.Key);
        Assert.Equal(FollowStep.Past, At("c1:b", 2)); // b ended here, too: said now
        Assert.True(_follow.IsBehind);
        Assert.Equal(FollowStep.Load, At("c2:c", 3));

        _follow.WentOn("d"); _follow.WentOn("e");
        Assert.Equal(FollowStep.Past, At("c3:d", 4));
        Assert.Equal(FollowStep.There, At("c4:e", 5));
    }

    [Fact]
    public void PausedBecauseTheServerWasGoneAndTriedAgainOnPlay()
    {
        var stopped = new StoppedHere(StoppedHere.Report.Paused, 10);
        Assert.Equal(StoppedHere.Step.Nothing, stopped.Follow(true, 10, 1));   // "paused" is on its way
        Assert.Equal(StoppedHere.Step.SayPaused, stopped.Follow(true, 11, 1)); // the session had changed: refused, said again
        Assert.Equal(StoppedHere.Step.Nothing, stopped.Follow(true, 11, 1));
        Assert.Equal(StoppedHere.Step.Nothing, stopped.Follow(false, 12, 1));
        Assert.Equal(StoppedHere.Step.TryAgain, stopped.Follow(true, 13, 1));  // somebody pressed play
    }

    [Fact]
    public void ASongThatCannotPlay()
    {
        var failed = new StoppedHere(StoppedHere.Report.Failed, 10);
        Assert.Equal(StoppedHere.Step.Nothing, failed.Follow(true, 11, 1)); // the session moves on, or stops
        Assert.Equal(StoppedHere.Step.Nothing, failed.Follow(false, 12, 1));
        Assert.Equal(StoppedHere.Step.TryAgain, failed.Follow(true, 13, 1));
        // while the session was paused nothing was said: play tries it
        Assert.Equal(StoppedHere.Step.TryAgain, new StoppedHere(StoppedHere.Report.Nothing, 10).Follow(true, 11, 1));
    }

    [Fact]
    public void ASongThatCannotPlayOnAServerWithoutNumbers()
    {
        var failed = new StoppedHere(StoppedHere.Report.Failed, 10);
        Assert.Equal(StoppedHere.Step.Nothing, failed.Follow(true, 10, 0));
        Assert.Equal(StoppedHere.Step.SayPaused, failed.Follow(true, 11, 0)); // one song on repeat: it is at that song again
        Assert.Equal(StoppedHere.Step.Nothing, failed.Follow(true, 11, 0));
        Assert.Equal(StoppedHere.Step.Nothing, failed.Follow(false, 12, 0));
        Assert.Equal(StoppedHere.Step.TryAgain, failed.Follow(true, 13, 0));
    }

    [Fact]
    public void TheSongsTheEngineWentOnToAreKnown()
    {
        At("c0:a", 1);
        _follow.WentOn("b"); _follow.WentOn("c");
        Assert.Equal(["b", "c"], _follow.Ahead);
        At("c1:b", 2);
        Assert.Equal(["c"], _follow.Ahead);
    }

    private static readonly PlaybackSession Plays = new() { Rev = 5, Current = new("c0:a", "a", false), Play = 3, Playing = true, PositionMs = 10_000, At = 1000, DurationMs = 100_000 };

    [Fact]
    public void ASessionNobodyTouchedIsAsThisDeviceLeftIt()
    {
        var left = new SessionAsLeft();
        Assert.False(left.Is(Plays)); // it has not followed any yet
        left.Followed(Plays);
        Assert.True(left.Is(Plays with { Rev = 9, Mode = "random", QueueRev = 4, Next = "x" })); // a song queued, another order
        Assert.False(left.Is(Plays with { Playing = false, PositionMs = 12_000, At = 3000 }));   // paused elsewhere
        Assert.False(left.Is(Plays with { PositionMs = 50_000, At = 3000 }));                    // sought
        Assert.False(left.Is(Plays with { PositionMs = 12_000, At = 9000 }));                    // paused, and played on after a while
        Assert.False(left.Is(Plays with { Play = 4, PositionMs = 0, At = 3000 }));               // begun again
        Assert.False(left.Is(Plays with { Current = new("c1:b", "b", false) }));
        Assert.True(left.Is(Plays with { PositionMs = 15_000, At = 6000 }));                     // play pressed while it played
    }

    [Fact]
    public void APositionOfItsOwnIsKnownByTheTimeTheServerGaveIt()
    {
        var left = new SessionAsLeft();
        left.Followed(Plays);
        Assert.False(left.IsOwn(Plays));
        var first = left.Says(null, 12_000, at: 3000);
        left.Says(playing: true, 13_000, at: 4000);
        var echo = Plays with { PositionMs = 12_000, At = 4500 };
        left.Followed(echo); left.Answered(first);
        Assert.True(left.IsOwn(echo));                                        // also with another on the way
        Assert.True(left.IsOwn(echo with { Rev = 12, Mode = "random" }));     // a song queued since
        Assert.False(left.IsOwn(echo with { At = 9000 }));                    // somebody sought to that very position
        Assert.False(left.IsOwn(echo with { PositionMs = 50_000 }));          // or somewhere else, in the same millisecond
        // a report is answered once: the same position later is a seek, also before the server's word on the report is here
        var second = Plays with { PositionMs = 13_000, At = 5500 };
        left.Followed(second);
        Assert.True(left.IsOwn(second));
        left.Followed(second with { At = 9000 });
        Assert.False(left.IsOwn(second with { At = 9000 }));
        // and one that a dead connection swallowed is none once the next connection is there
        left.Says(null, 20_000, at: 12_000);
        left.Forget();
        left.Followed(Plays with { PositionMs = 20_000, At = 15_000 });
        Assert.False(left.IsOwn(Plays with { PositionMs = 20_000, At = 15_000 }));
    }

    [Fact]
    public void AReportThatNothingAnsweredMayHaveArrived()
    {
        var left = new SessionAsLeft();
        left.Followed(Plays);
        var answered = left.Says(playing: false, 20_000, at: 11_000);
        left.Answered(answered);
        Assert.False(left.Is(Plays with { Playing = false, PositionMs = 20_000, At = 11_020 })); // (that session is followed when it comes)
        left.Says(playing: false, 30_000, at: 21_000);
        left.Says(playing: null, 40_000, at: 25_000); // moved while paused
        Assert.True(left.Is(Plays));                                                             // neither arrived
        Assert.True(left.Is(Plays with { Playing = false, PositionMs = 30_000, At = 21_020 }));  // one did
        Assert.True(left.Is(Plays with { Playing = false, PositionMs = 40_000, At = 25_020 }));  // both
        Assert.False(left.Is(Plays with { Playing = true, PositionMs = 40_000, At = 27_000 }));  // and then somebody pressed play
        left.Forget();
        Assert.False(left.Is(Plays with { Playing = false, PositionMs = 30_000, At = 21_020 }));
        Assert.True(left.Is(Plays with { Playing = false, PositionMs = 50_000, At = 60_000 }, resumed: Plays with { Playing = false, PositionMs = 50_000, At = 59_990 }));
    }

    [Fact]
    public void ThePositionStopsAtTheEndOfTheSong()
    {
        var s = new PlaybackSession { Playing = true, PositionMs = 90_000, At = 1000, DurationMs = 100_000 };
        Assert.Equal(95_000, s.PositionAt(6000));
        Assert.Equal(100_000, s.PositionAt(60_000));
        Assert.Equal(101_500, (s with { PositionMs = 101_500 }).PositionAt(60_000)); // the file is longer than the library says
    }

    [Fact]
    public void TheWindowKeepsTheCopyThatWasPicked()
    {
        var ids = Enumerable.Range(0, 30).Select(i => i % 10 == 5 ? "twice" : $"s{i}").ToList();
        Assert.Equal(15, SessionModes.Window(ids, "twice", 15).StartIndex);
        Assert.Equal(5, SessionModes.Window(ids, "twice", 14).StartIndex); // another song stands there
        Assert.Null(SessionModes.Window(ids, null).StartIndex);
        var many = Enumerable.Range(0, 300).Select(i => i % 100 == 55 ? "twice" : $"s{i}").ToList();
        var (some, at) = SessionModes.Window(many, "twice", 155, limit: 200);
        Assert.Equal((200, 100, "twice", "s56"), (some.Count, at!.Value, some[at.Value], some[1])); // from 100 before it
    }
}
