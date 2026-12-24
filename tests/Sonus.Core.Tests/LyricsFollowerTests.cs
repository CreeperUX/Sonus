namespace Sonus.Core.Tests;

/// <summary>Following the lyrics (rule L8).</summary>
public class LyricsFollowerTests
{
    private readonly FakeTime _time = new();
    private static readonly LyricLine[] Lines = [new(5, "a"), new(10, "b"), new(15, "c")];

    [Fact]
    public void TheLineBeingSungIsLitAndBroughtIntoView()
    {
        var f = new LyricsFollower(Lines, _time);
        Assert.Equal((true, false), f.At(0)); // none yet: all dim
        Assert.Equal((false, false), f.At(1));
        Assert.Equal((true, true), f.At(5));
        Assert.Equal(0, f.Line);
        Assert.Equal((false, false), f.At(6));
        Assert.Equal((true, true), f.At(12));
    }

    [Fact]
    public void AfterThePersonScrolledItWaitsFiveSeconds()
    {
        var f = new LyricsFollower(Lines, _time);
        f.At(5);
        f.Scrolled();
        Assert.Equal((false, false), f.At(6));
        _time.Pass(4);
        Assert.Equal((true, false), f.At(10)); // lit, but the view stays
        f.Scrolled(); // again: five seconds from now
        _time.Pass(4.9);
        Assert.Equal((false, false), f.At(14.7));
        _time.Pass(0.2);
        Assert.Equal((false, true), f.At(14.8)); // back to the line, though it is the same
        f.Scrolled();
        f.Chosen(); // a click on a line
        Assert.Equal((true, true), f.At(15));
    }

    [Fact]
    public void LyricsWithoutTimesAreNotFollowed()
    {
        var f = new LyricsFollower([new(null, "a"), new(null, "b")], _time);
        Assert.False(f.IsTimed);
        f.At(10);
        Assert.Equal(-1, f.Line);
        Assert.True(new LyricsFollower(Lines).IsTimed);
    }
}
