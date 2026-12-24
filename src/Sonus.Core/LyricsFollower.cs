namespace Sonus.Core;

/// <summary>Which line of a song's lyrics is lit, and when the view goes to it (rule L8 of docs/experience/README.md): it
/// follows the song, but not for 5 s after the person scrolled.</summary>
public sealed class LyricsFollower(IReadOnlyList<LyricLine> lines, TimeProvider? time = null)
{
    public static readonly TimeSpan Pause = TimeSpan.FromSeconds(5);
    private readonly TimeProvider _time = time ?? TimeProvider.System;
    private int _shown = -1;    // the line the view is at
    private long? _scrolled;    // when the person last scrolled

    /// <summary>The lines have times; without them none is lit, and all are there to be read.</summary>
    public bool IsTimed { get; } = lines.Count > 0 && lines.All(l => l.Time is not null);

    /// <summary>The line being sung (−1: none yet).</summary>
    public int Line { get; private set; } = -2;

    /// <summary>The song is at this position: whether another line is lit now, and whether to bring it into view.</summary>
    public (bool Lit, bool Bring) At(double position)
    {
        int at = LyricsParser.CurrentLine(lines, position);
        bool lit = at != Line;
        Line = at;
        if (at < 0 || at == _shown || (_scrolled is { } then && _time.GetElapsedTime(then) < Pause)) return (lit, false);
        (_shown, _scrolled) = (at, null);
        return (lit, true);
    }

    /// <summary>The person scrolled: the view is theirs for a while.</summary>
    public void Scrolled() => (_scrolled, _shown) = (_time.GetTimestamp(), -1);

    /// <summary>The person went to a line: the view follows again at once.</summary>
    public void Chosen() => _scrolled = null;
}
