namespace Sonus.Core.Tests;

/// <summary>What counts as a play (rule T10, D2), and who counts it (docs/protocol/connect.md, Plays).</summary>
public class HeardPlaysTests
{
    private readonly FakeTime _time = new();
    private readonly HeardPlays _heard;
    private double _at;

    public HeardPlaysTests() => _heard = new(_time, "run1");

    /// <summary>A song sounds for a while, looked at four times a second.</summary>
    private void Sound(string id, double seconds)
    {
        _heard.Sample(id, _at);
        for (double t = 0; t < seconds; t += 0.25) { _time.Pass(0.25); _at += 0.25; _heard.Sample(id, _at); }
    }

    private void Seek(double to) { _at = to; _heard.Moved(); }
    private List<string> Counted(double length = 200) => _heard.TakeCounted(_ => length).Select(p => $"{p.TrackId}:{p.Number}").ToList();

    [Fact]
    public void HalfTheSongReallyHeardCountsOnce()
    {
        _heard.Begin("a");
        var began = _time.GetUtcNow();
        Sound("a", 99);
        Assert.Empty(Counted());
        Sound("a", 2);
        var p = Assert.Single(_heard.TakeCounted(_ => 200));
        Assert.Equal(("a", null, began), (p.TrackId, p.Number, p.At));
        Sound("a", 90);
        Assert.Empty(Counted());
    }

    [Fact]
    public void WhatIsJumpedOverIsNotHeard()
    {
        _heard.Begin("a");
        Sound("a", 5);
        Seek(150);
        Sound("a", 40);
        Assert.Empty(Counted());
        Assert.InRange(_heard.Current!.Ms, 44_900, 45_100);
        // a jump nobody announced (the engine's own) adds no more than the time that went by
        _time.Pass(0.25); _at += 100; _heard.Sample("a", _at);
        Assert.InRange(_heard.Current!.Ms, 45_100, 45_500);
    }

    [Fact]
    public void PausesWaitingAndJumpsWhilePausedAddNothing()
    {
        _heard.Begin("a");
        Sound("a", 10);
        _heard.Sample(null, _at); // paused: nothing sounds
        _time.Pass(60);
        _at = 90;                 // moved while paused
        _heard.Sample(null, _at);
        _time.Pass(60);
        _heard.Sample("a", _at);
        Assert.InRange(_heard.Current!.Ms, 9_900, 10_100);
        _time.Pass(30); // it waits for data: the position stands still
        _heard.Sample("a", _at);
        Assert.InRange(_heard.Current!.Ms, 9_900, 10_100);
    }

    [Theory]
    [InlineData(1000, 239, 242)] // four minutes are enough of a long song
    [InlineData(0, 239, 242)]    // and of one whose length nobody knows
    [InlineData(4, 1.5, 2.25)]
    public void HowMuchIsEnough(double length, double notYet, double enough)
    {
        Assert.False(HeardPlays.Enough(notYet * 1000, length));
        Assert.True(HeardPlays.Enough(enough * 1000, length));
    }

    [Fact]
    public void TheSameSongAgainIsAnotherPlay()
    {
        _heard.Begin("a");
        Sound("a", 101);
        Assert.Equal(["a:"], Counted());
        _heard.Begin("a"); Seek(0);
        Sound("a", 60);
        Assert.Empty(Counted());
        Sound("a", 41);
        Assert.Equal(["a:"], Counted());
    }

    [Fact]
    public void APlayWithANumberIsToldNotCountedHere()
    {
        _heard.Follow("a", 7);
        Sound("a", 10);
        Assert.Equal(new SessionHeard(7, "a", 10_000, "run1"), _heard.Saying(7));
        var said = Assert.Single(_heard.Untold());
        _heard.Told(said);
        Assert.Empty(_heard.Untold());
        _heard.Follow("a", 7); // the session changed otherwise: the same play
        Sound("a", 91);
        Assert.Equal(["a:7"], Counted()); // enough: the server is told at once
        Assert.InRange(Assert.Single(_heard.Untold()).Ms, 100_900, 101_100); // all in all
    }

    [Fact]
    public void PlaybackThatComesBackGoesOnWithItsPlay()
    {
        _heard.Follow("a", 7);
        Sound("a", 10);
        _heard.Leave(); // another device plays it now
        Assert.Empty(Counted());
        _time.Pass(30);
        _heard.Follow("a", 7); Seek(40);
        Sound("a", 5);
        Assert.Equal(15_000, _heard.Saying(7)!.Ms);
    }

    [Fact]
    public void ASongTheEngineWentOnToKeepsItsTimeUntilTheSessionHasIt()
    {
        _heard.Follow("a", 7);
        Sound("a", 200);
        _heard.WentOn("b"); Seek(0);
        Sound("b", 120);
        Assert.Equal(["a:7"], Counted()); // b is not anybody's yet
        Assert.All(_heard.Untold(), h => Assert.Equal(7, h.Play)); // no number that no session gave
        _heard.Follow("a", 7); // still the old one (a mode changed, say)
        Assert.Null(_heard.Current!.Number);
        _heard.Follow("b", 8);
        Assert.Equal(["b:8"], Counted());
        Assert.InRange(_heard.Saying(8)!.Ms, 119_900, 120_100);
        Sound("b", 10);
        Assert.InRange(_heard.Saying(8)!.Ms, 129_900, 130_100);
    }

    [Fact]
    public void SongsPlayedWhileTheConnectionWasDownGetTheirNumbersInOrder()
    {
        _heard.Follow("a", 7);
        _heard.WentOn("b"); Sound("b", 150);
        _heard.WentOn("c"); Seek(0); Sound("c", 20);
        _heard.Follow("b", 8);
        Assert.Equal("c", _heard.Current!.TrackId); // which sounds
        Assert.Equal(["b:8"], Counted());
        _heard.Follow("c", 9);
        Assert.InRange(_heard.Saying(9)!.Ms, 19_900, 20_100);
        Assert.Empty(Counted());
    }

    [Fact]
    public void ASongTheSessionNeverHadIsCountedHere()
    {
        _heard.Follow("a", 7);
        _heard.WentOn("b"); Sound("b", 150);
        _heard.WentOn("c"); Seek(0); Sound("c", 20);
        _heard.Follow("x", 12); // the session had moved on when the connection was back
        Assert.Equal(["b:"], Counted()); // c was not heard enough
        Assert.Equal("x", _heard.Current!.TrackId);
        _heard.WentOn("y"); Seek(0); Sound("y", 150);
        _heard.Leave(); // or it plays elsewhere now
        Assert.Equal(["y:"], Counted());
        Assert.Empty(Counted());
    }

    [Fact]
    public void OnlyTheCurrentPlayAndTheFourBeforeAreKept()
    {
        for (int i = 1; i <= 7; i++) { _heard.Follow("a", i); Seek(0); Sound("a", 1); }
        Assert.Equal([3, 4, 5, 6, 7], _heard.Untold().Select(h => h.Play));
    }
}
