using System.Security.Cryptography;

namespace Sonus.Core;

/// <summary>One time a song is played: how long it made sound here, and the number the session gave the play (Sonus
/// Connect; null: none, and this device counts it itself).</summary>
public sealed class HeardPlay
{
    internal HeardPlay(string trackId, long? number) { TrackId = trackId; Number = number; }

    public string TrackId { get; }
    public long? Number { get; internal set; }
    /// <summary>How long it made sound, all in all.</summary>
    public double Ms { get; internal set; }
    /// <summary>When it was first heard: the time of the play.</summary>
    public DateTimeOffset? At { get; internal set; }
    internal bool Counted;
    internal long Told;
}

/// <summary>What a report says of a play (docs/protocol/connect.md, Plays). All in all, so saying it again changes nothing.</summary>
public sealed record SessionHeard(long Play, string TrackId, long Ms, string Run);

/// <summary>
/// How long songs were really heard here (rule T10 of docs/experience/README.md; docs/protocol/connect.md, Plays): a song
/// counts as played once half of it, or 4 minutes, made sound. With a session whose server counts, the server does, by what
/// this device says of the play's number; every other song this device counts for itself. The player says a few times a
/// second where the sound is (<see cref="Sample"/>): what is jumped over, waiting for data and pauses do not add up,
/// playing muted does. A song the engine went on to by itself has no number before the session follows: its time is kept
/// until then, and counted here when the session went somewhere else.
/// </summary>
public sealed class HeardPlays(TimeProvider? time = null, string? run = null)
{
    private const double Long = 240_000; // ms: enough of any song, and of one whose length nobody knows
    private const int Kept = 5;          // the current play and the four before it: what the server still takes something for
    private const double Slack = 100;    // ms: the engine's position and the clock are not read at the very same moment

    private readonly TimeProvider _time = time ?? TimeProvider.System;
    private readonly List<HeardPlay> _numbered = [];
    private readonly List<HeardPlay> _ahead = []; // went on to by the engine alone, in order: the session may still follow
    private readonly List<HeardPlay> _over = [];  // left without a number: for this device to count, if they were heard enough
    private (string Source, double Position, long At)? _last;
    private long _number; // the play the session was at when this device last followed it

    /// <summary>This start of the app: after a restart its time begins at 0 again, and the server adds both.</summary>
    public string Run { get; } = run ?? Convert.ToHexStringLower(RandomNumberGenerator.GetBytes(9));

    /// <summary>The play whose song sounds here; null: nothing does.</summary>
    public HeardPlay? Current { get; private set; }

    /// <summary>Heard long enough to count as played.</summary>
    public static bool Enough(double ms, double seconds) => ms >= (seconds > 0 ? Math.Min(Long, seconds * 1000 / 2) : Long);

    /// <summary>A song begins that this device counts itself (no session, or its server does not count).</summary>
    public void Begin(string trackId)
    {
        Leave();
        Current = new HeardPlay(trackId, null);
    }

    /// <summary>The engine went on to this song by itself: the session has no number for it yet.</summary>
    public void WentOn(string trackId)
    {
        if (Current is { Number: null } own && !_ahead.Contains(own)) _over.Add(own);
        Current = new HeardPlay(trackId, null);
        _ahead.Add(Current);
    }

    /// <summary>The session is at this play of this song, here. A play that this device had before goes on (playback came back
    /// to it); the first song the engine went on to by itself gets its number, when it is that one.</summary>
    public void Follow(string trackId, long number)
    {
        if (_ahead.Count > 0)
        {
            if (number == _number) return; // the session has not followed yet
            if (number > _number && _ahead[0].TrackId == trackId)
            {
                var first = _ahead[0];
                _ahead.RemoveAt(0);
                first.Number = _number = number;
                Keep(first);
                return;
            }
        }
        else if (Current is { } now && now.Number == number && now.TrackId == trackId) return;
        Leave();
        _number = number;
        Current = _numbered.Find(p => p.Number == number && p.TrackId == trackId);
        if (Current is null) Keep(Current = new HeardPlay(trackId, number));
    }

    /// <summary>Nothing sounds here any more. What has no number by now gets none.</summary>
    public void Leave()
    {
        if (Current is { Number: null } own && !_ahead.Contains(own)) _over.Add(own);
        _over.AddRange(_ahead);
        _ahead.Clear();
        Current = null;
    }

    private void Keep(HeardPlay p)
    {
        _numbered.Add(p);
        if (_numbered.Count > Kept) _numbered.RemoveAt(0);
    }

    /// <summary>Where the sound is: the song that makes it (null: none does now) and its position in seconds.</summary>
    public void Sample(string? source, double position)
    {
        long now = _time.GetTimestamp();
        var was = _last;
        _last = source is null ? null : (source, position, now);
        if (Current is not { } p || p.TrackId != source || was is not { } w || w.Source != source) return;
        // no more than the time that went by: the rest is a jump
        double ms = Math.Min((position - w.Position) * 1000, _time.GetElapsedTime(w.At, now).TotalMilliseconds + Slack);
        if (!(ms > 0)) return;
        p.At ??= _time.GetUtcNow() - TimeSpan.FromMilliseconds(ms);
        p.Ms += ms;
    }

    /// <summary>The position is about to change by itself (a seek, a song loaded): the next sample starts anew.</summary>
    public void Moved() => _last = null;

    /// <summary>The plays that have just been heard long enough, each once. One with a number is the server's: it is to be told
    /// now. One without is this device's to count. <paramref name="lengthOf"/>: a song's length in seconds, 0 when unknown.</summary>
    public IReadOnlyList<HeardPlay> TakeCounted(Func<string, double> lengthOf)
    {
        List<HeardPlay>? counted = null;
        void Look(HeardPlay p)
        {
            if (p.Counted || !Enough(p.Ms, lengthOf(p.TrackId))) return;
            p.Counted = true;
            (counted ??= []).Add(p);
        }
        foreach (var p in _over) Look(p);
        _over.Clear();
        foreach (var p in _numbered) Look(p);
        if (Current is { Number: null } own && !_ahead.Contains(own)) Look(own);
        return counted ?? [];
    }

    /// <summary>What the server is to be told of the play with this number; null when there is nothing (yet).</summary>
    public SessionHeard? Saying(long number) =>
        _numbered.Find(p => p.Number == number) is { } p && Math.Round(p.Ms) > 0 ? Say(p) : null;

    /// <summary>What the server has not been told yet, the oldest play first; <paramref name="over"/>: only of plays that do
    /// not sound any more (the current one is told with the reports).</summary>
    public IReadOnlyList<SessionHeard> Untold(bool over = false) =>
        _numbered.Where(p => Math.Round(p.Ms) > p.Told && !(over && p == Current)).Select(Say).ToList();

    /// <summary>The server has got this.</summary>
    public void Told(SessionHeard said)
    {
        if (_numbered.Find(p => p.Number == said.Play && p.TrackId == said.TrackId) is { } p) p.Told = Math.Max(p.Told, said.Ms);
    }

    private SessionHeard Say(HeardPlay p) => new(p.Number!.Value, p.TrackId, (long)Math.Round(p.Ms), Run);
}
