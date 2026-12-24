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
    /// <summary>The songs the engine went on to by itself, in order, that the session has not followed to.</summary>
    public IEnumerable<string> Ahead => _ahead;

    /// <summary>The engine plays nothing of the session.</summary>
    public void Leave() { _ahead.Clear(); _ended = false; Key = null; Play = 0; }

    /// <summary>The engine went on to the next song by itself.</summary>
    public void WentOn(string trackId) { _ahead.Enqueue(trackId); _ended = false; }

    /// <summary>The engine came to an end and nothing follows by itself. True: it is the end of the session's entry, to be
    /// reported (false: of a song the session has not followed to; that end is reported when it has).</summary>
    public bool Ended() { _ended = true; return _ahead.Count == 0; }

    /// <summary>What ended here plays again (repeat one, or the user pressed play while the connection was down).</summary>
    public void Restarted() => _ended = false;

    /// <summary>The session is at this entry, in this play. <paramref name="fromStart"/>: it was put at its
    /// very beginning.</summary>
    public FollowStep Follow(SessionCurrent current, long play, bool fromStart = false)
    {
        if (current.Key == Key && play == 0 && fromStart && IsBehind)
        {
            // a server without numbers has heard of the end, and is at that entry again: waiting for play (the end of the
            // queue, "stop after this song") or playing it once more. The engine may have gone on to another
            bool gone = _ahead.Count > 0;
            _ahead.Clear();
            _ended = false;
            return gone ? FollowStep.Load : FollowStep.Same;
        }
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
/// How the session plays as far as this device knows: as it was when this device last followed it, or as a report of its own
/// left it that nothing answered (the connection broke meanwhile). When it is like that still, now that the connection is
/// back, nobody has played, paused or sought in it: what this device does by now is the truth, whatever else has changed in
/// the session (a song was queued, the order is another one).
/// </summary>
public sealed class SessionAsLeft
{
    private const long Near = 1500; // ms: what a device lets pass before it seeks
    private readonly List<Report> _said = [];
    private PlaybackSession? _followed;
    private (long At, long PositionMs)? _own;

    /// <summary>This device follows the session as it is now.</summary>
    public void Followed(PlaybackSession session)
    {
        // (several can be on their way; the server takes them in turn, so those before the one it shows are done with, too)
        int answered = _said.FindIndex(s => s.Session.PositionMs == session.PositionMs && s.Session.Current?.Key == session.Current?.Key
            && (s.Playing ?? session.Playing) == session.Playing);
        if (answered >= 0) { _own = (session.At, session.PositionMs); _said.RemoveRange(0, answered + 1); }
        _followed = session;
    }

    /// <summary>The session's position is one that this device reported. The session's clock runs ahead of the sound then, by
    /// what the way to the server took and by every wait for data: nothing to seek for (docs/protocol/connect.md, What each
    /// device does with a <c>session</c>). Known by the time the server gave it and the position together: a seek may ask for the
    /// same position, or come in the same millisecond.</summary>
    public bool IsOwn(PlaybackSession session) => _own == (session.At, session.PositionMs);

    /// <summary>A report of this device: the session as it is with it, and whether it plays (null: it was about the position).</summary>
    public sealed record Report(PlaybackSession Session, bool? Playing);

    /// <summary>This device has said that it plays or is paused, and the session has not answered yet.</summary>
    public bool Waits => _said.Exists(s => s.Playing is not null);

    /// <summary>This device reports how it plays (<paramref name="playing"/> null: only where it is), at the server's time
    /// <paramref name="at"/>. What it returns is for <see cref="Answered"/>.</summary>
    public Report? Says(bool? playing, long positionMs, long at)
    {
        if ((_said.Count > 0 ? _said[^1].Session : _followed) is not { } was || _followed is not { } session) return null;
        var now = new Report(session with { Playing = playing ?? was.Playing, PositionMs = positionMs, At = at }, playing);
        _said.Add(now);
        return now;
    }

    /// <summary>The server took or refused that report: the session that says so has arrived, too.</summary>
    public void Answered(Report? said) { if (said is not null) _said.Remove(said); }

    /// <summary>Whether the session (as a welcome has it) plays as this device left it; <paramref name="resumed"/>: as it said
    /// it in the hello.</summary>
    public bool Is(PlaybackSession session, PlaybackSession? resumed = null) => Left(session, resumed).Any(was => !session.JumpedSince(was, Near));

    /// <summary>Whether nobody has played or paused it since (somebody may have sought in it).</summary>
    public bool Plays(PlaybackSession session, PlaybackSession? resumed = null) => Left(session, resumed).Any();

    private IEnumerable<PlaybackSession> Left(PlaybackSession session, PlaybackSession? resumed) =>
        _said.Select(s => s.Session).Append(_followed).Append(resumed).OfType<PlaybackSession>().Where(was =>
            was.Current is not null && was.Current.Key == session.Current?.Key && was.Play == session.Play && was.Playing == session.Playing);

    /// <summary>The reports of a connection that is gone get no answer any more.</summary>
    public void Forget() => _said.Clear();
}

/// <summary>
/// The current song stopped here with an error, and what the session was told of it. When the server or the output device is
/// gone, no song is at fault (rule T9 of docs/experience/README.md): "paused". A song that cannot play is "failed", but not
/// while the session is paused: the server stops at the fifth in a row, and would move on again at the sixth. Once the session
/// is paused and then plays again (any device pressed play), this device tries again rather than look as if it played.
/// A server without numbers for the plays that comes back to the very song that failed (one song on repeat) does not say so:
/// nothing can be tried again for it, and it is told "paused" rather than left to say that the song plays.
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

    /// <summary>The session as it is now, still at that song; <paramref name="play"/>: the number of its play (0: none).</summary>
    public Step Follow(bool playing, long rev, long play)
    {
        if (!playing) { _paused = true; return Step.Nothing; }
        if (_paused) return Step.TryAgain;
        if (rev == _rev || (said == Report.Failed && play > 0)) return Step.Nothing;
        _rev = rev;
        // paused: it was said of a session that had changed meanwhile, and refused; failed: the server is at this song again
        return Step.SayPaused;
    }
}
