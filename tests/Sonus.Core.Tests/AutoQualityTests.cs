using Sonus.Core.Audio;

namespace Sonus.Core.Tests;

/// <summary>The automatic quality's steps (rule S2).</summary>
public class AutoQualityTests
{
    private readonly AutoQuality _auto = new();

    [Fact]
    public void OneStepForASongHoweverOftenItWaitsAndNotBelowTheLowest()
    {
        Assert.True(_auto.Waited(metered: false));
        Assert.False(_auto.Waited(metered: false));
        for (int i = 0; i < 4; i++) { _auto.Begin(); _auto.Waited(metered: false); }
        Assert.Equal(3, _auto.Lowered);
        _auto.Reset();
        _auto.Waited(metered: true); _auto.Begin(); _auto.Waited(metered: true);
        Assert.Equal(1, _auto.Lowered);
    }

    [Fact]
    public void TwoSmoothSongsInARowRaiseItAStep()
    {
        _auto.Waited(false); _auto.Begin(); _auto.Waited(false);
        Assert.False(_auto.Ended()); // this one waited
        Assert.False(_auto.Ended());
        _auto.Waited(false);         // a wait in between, a step more
        Assert.False(_auto.Ended());
        Assert.False(_auto.Ended());
        Assert.True(_auto.Ended());
        Assert.Equal(2, _auto.Lowered);
        _auto.Begin();               // skipped by hand
        Assert.False(_auto.Ended());
        Assert.True(_auto.Ended());
    }

    [Fact]
    public void ASongThatWaitsAtTheLowestStepIsNotSmoothEither()
    {
        _auto.Waited(true); _auto.Ended();
        for (int i = 0; i < 3; i++) { _auto.Waited(true); Assert.False(_auto.Ended()); }
        Assert.Equal(1, _auto.Lowered);
    }
}
