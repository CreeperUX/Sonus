namespace Sonus.Core.Connect;

/// <summary>What the active device's engine is to do about a session (docs/protocol/connect.md, What each device does with a
/// <c>session</c>).</summary>
public enum FollowStep
{
    /// <summary>The entry the engine has: only its position, and whether it plays.</summary>
    Same,
    /// <summary>The same entry begins again (repeat one, a list that starts with it, the end of the queue).</summary>
    Again,
    /// <summary>Another entry: load it.</summary>
    Load,
    /// <summary>The song ended here, or the engine went on by itself, and the session has not followed yet: nothing.</summary>
    Wait,
    /// <summary>The session followed to the song the engine went on to: say what the engine does.</summary>
    There,
    /// <summary>The session followed to a song that has ended here, too, while the connection was down: report that end.</summary>
    Past,
}

/// <summary>
/// Where this device's engine is in the user's session: the entry it has loaded, and the songs it went on to by itself
/// (gapless) before the session followed, which can take long while the connection is down.
/// </summary>
public sealed class SessionFollow
{
    private readonly Queue<string> _ahead = new();
    private bool _ended;

    /// <summary>The session's entry the engine has loaded; null: none.</summary>
    public string? Key { get; private set; }
    /// <summary>The number of its play (0: the server gives none).</summary>
    public long Play { get; private set; }
    /// <summary>That entry has ended here and the session is still at it, as far as this device knows.</summary>
    public bool IsBehind => _ahead.Count > 0 || _ended;

    /// <summary>The engine plays nothing of the session.</summary>
    public void Leave() { _ahead.Clear(); _ended = false; Key = null; Play = 0; }

    /// <summary>The engine went on to the next song by itself.</summary>
    public void WentOn(string trackId) { _ahead.Enqueue(trackId); _ended = false; }

    /// <summary>The engine came to an end and nothing follows by itself. True: it is the end of the session's entry, to be
    /// reported (false: of a song the session has not followed to; that end is reported when it has).</summary>
    public bool Ended() { _ended = true; return _ahead.Count == 0; }

    /// <summary>What ended here plays again (repeat one, or the user pressed play while the connection was down).</summary>
    public void Restarted() => _ended = false;

    /// <summary>The session is at this entry, in this play.</summary>
    public FollowStep Follow(SessionCurrent current, long play)
    {
        bool ahead = _ahead.Count > 0;
        // (a server that numbers the plays gives another number after an end, whatever the entry)
        if (current.Key == Key && play == Play) return ahead || (_ended && play > 0) ? FollowStep.Wait : FollowStep.Same;
        bool same = current.Key == Key && !ahead, there = ahead && _ahead.Peek() == current.TrackId;
        (Key, Play) = (current.Key, play);
        if (there)
        {
            _ahead.Dequeue();
            return IsBehind ? FollowStep.Past : FollowStep.There;
        }
        _ahead.Clear();
        _ended = false;
        return same ? FollowStep.Again : FollowStep.Load;
    }
}

/// <summary>
/// The current song stopped here with an error, and what the session was told of it. When the server or the output device is
/// gone, no song is at fault (rule T9 of docs/experience/README.md): "paused". A song that cannot play is "failed", but not
/// while the session is paused: the server stops at the fifth in a row, and would move on again at the sixth. Once the session
/// is paused and then plays again (any device pressed play), this device tries again rather than look as if it played.
/// </summary>
public sealed class StoppedHere(StoppedHere.Report said, long rev)
{
    /// <summary>What the session was told: "paused", "failed", or nothing.</summary>
    public enum Report { Paused, Failed, Nothing }
    public enum Step { Nothing, SayPaused, TryAgain }

    private long _rev = rev;
    private bool _paused = said == Report.Nothing; // the session has been paused since

    public Report Said => said;

    /// <summary>Play was pressed here: whatever the session has heard of this, the next one that plays means it.</summary>
    public void PlayAsked() => _paused = true;

    /// <summary>The session as it is now, still at that song.</summary>
    public Step Follow(bool playing, long rev)
    {
        if (!playing) { _paused = true; return Step.Nothing; }
        if (_paused) return Step.TryAgain;
        if (said != Report.Paused || rev == _rev) return Step.Nothing;
        _rev = rev;
        return Step.SayPaused; // it was said of a session that had changed meanwhile, and refused
    }
}
