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
        Assert.Equal(StoppedHere.Step.Nothing, stopped.Follow(true, 10));   // "paused" is on its way
        Assert.Equal(StoppedHere.Step.SayPaused, stopped.Follow(true, 11)); // the session had changed: refused, said again
        Assert.Equal(StoppedHere.Step.Nothing, stopped.Follow(true, 11));
        Assert.Equal(StoppedHere.Step.Nothing, stopped.Follow(false, 12));
        Assert.Equal(StoppedHere.Step.TryAgain, stopped.Follow(true, 13));  // somebody pressed play
    }

    [Fact]
    public void ASongThatCannotPlay()
    {
        var failed = new StoppedHere(StoppedHere.Report.Failed, 10);
        Assert.Equal(StoppedHere.Step.Nothing, failed.Follow(true, 11)); // the session moves on, or stops
        Assert.Equal(StoppedHere.Step.Nothing, failed.Follow(false, 12));
        Assert.Equal(StoppedHere.Step.TryAgain, failed.Follow(true, 13));
        // while the session was paused nothing was said: play tries it
        Assert.Equal(StoppedHere.Step.TryAgain, new StoppedHere(StoppedHere.Report.Nothing, 10).Follow(true, 11));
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
