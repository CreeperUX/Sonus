namespace Sonus.Core.Connect;

/// <summary>A song's like and plays as the server has them now (<c>getSonusMarks</c>).</summary>
public sealed record SongMarks(string Id, DateTimeOffset? StarredAt, int PlayCount, DateTimeOffset? LastPlayed);

/// <summary>What may have changed since a time, and what to ask with the next time.</summary>
public sealed record SonusMarks(string? Next, IReadOnlyList<SongMarks> Songs);

/// <summary>
/// Likes and plays made on the user's other devices (rule L1 of docs/experience/README.md; docs/protocol/connect.md, Marks):
/// when to ask the server what changed, and what of the answer to leave alone. One question at a time and not more than one
/// in two seconds; told of a change meanwhile, it asks once more after. What the user changes here while a question is
/// under way is newer than its answer: that song is left alone, and asked for again. Everything on one thread (the UI's).
/// </summary>
/// <param name="ask">Asks the server what changed since that (null: ever). A failure is as good as no answer: the next
/// change, connection or look at the window asks again, from the same time.</param>
/// <param name="use">Takes an answer over, but the songs for which its second argument says true. False: it was not used.</param>
/// <param name="later">Runs something after a while (tests have a clock of their own).</param>
public sealed class MarksFollower(Func<string?, Task<SonusMarks>> ask, Func<SonusMarks, Func<string, bool>, bool> use,
    Action<TimeSpan, Action> later, TimeProvider? time = null)
{
    private static readonly TimeSpan Every = TimeSpan.FromSeconds(2);
    private readonly TimeProvider _time = time ?? TimeProvider.System;
    private readonly Dictionary<string, int> _under = [];  // the user's own changes that are under way
    private readonly HashSet<string> _changed = [];        // songs whose own change ended since the question went out
    private string? _since;
    private bool _asking, _waiting, _again, _left;
    private long? _askedAt;

    /// <summary>What to ask from the first time: the server's time (ms) from before the library was read.</summary>
    public void From(long serverTime) => _since ??= serverTime.ToString(System.Globalization.CultureInfo.InvariantCulture);

    /// <summary>Asks, now or as soon as it may.</summary>
    public void Want()
    {
        if (_asking) { _again = true; return; }
        if (_waiting) return;
        _waiting = true;
        var rest = _askedAt is { } at ? Every - _time.GetElapsedTime(at) : TimeSpan.Zero;
        if (rest > TimeSpan.Zero) later(rest, () => _ = AskAsync()); else _ = AskAsync();
    }

    private async Task AskAsync()
    {
        (_waiting, _asking) = (false, true);
        _askedAt = _time.GetTimestamp();
        _changed.Clear();
        try
        {
            var answer = await ask(_since);
            bool left = false;
            if (use(answer, id => { bool skip = _under.ContainsKey(id) || _changed.Contains(id); left |= skip; return skip; }) && answer.Next is { } next) _since = next;
            _left |= left;
        }
        catch (Exception ex) when (ex is ServerUnreachableException or SubsonicException or System.Text.Json.JsonException) { }
        finally { _asking = false; }
        if (_again || (_left && _under.Count == 0)) { _again = _left = false; Want(); }
    }

    /// <summary>A change of the user's own to a song, from before it shows until the server took or refused it.</summary>
    public async Task OwnAsync(string id, Func<Task> work)
    {
        _under[id] = _under.GetValueOrDefault(id) + 1;
        try { await work(); }
        finally
        {
            if (_under[id] > 1) _under[id]--; else _under.Remove(id);
            _changed.Add(id);
            if (_left && _under.Count == 0 && !_asking) { _left = false; Want(); }
        }
    }
}
