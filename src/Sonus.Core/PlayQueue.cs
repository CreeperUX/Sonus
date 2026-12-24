namespace Sonus.Core;

/// <summary>One row of the queue panel: a song queued by hand ("queue"), or what follows in the playing context ("context").</summary>
public sealed record QueueEntry(string Id, string TrackId, bool Manual);

/// <summary>A drag in the queue panel: every entry in the new order, the moved ones, and whether they are now among the songs
/// queued by hand.</summary>
public sealed record QueueMove(IReadOnlyList<string> Order, IReadOnlyList<string> Keys, bool Manual);

/// <summary>
/// What plays and what comes next: the playing context (an album, a playlist … in playback order), the position in it,
/// and the songs queued by hand, which play first. The player asks it for the next song; nothing here plays audio.
/// While the context is shuffled, each of its songs has its place: its index in the context's own order (null: dragged in
/// since the shuffling began). So a song that a list holds twice is two songs. It does what the server's queue does
/// (tools/demo-server/connect-session.mjs, the reference): docs/protocol/connect-vectors.json is replayed on it.
/// </summary>
public sealed class PlayQueue(Func<string, Track?> lookup, Random? random = null)
{
    private readonly Random _random = random ?? Random.Shared;
    private List<string> _context = [];
    private List<int?>? _places; // while the context is shuffled: the place of each of its songs, to come back to its own order
    private int _pointer = -1;
    private List<Queued> _manual = [];
    private int _nextId;
    private PlaybackOrder _order = PlaybackOrder.Default;

    /// <summary>A song queued by hand; with its place when it was dragged out of the shuffled context.</summary>
    private sealed record Queued(string Id, string TrackId, int? Place = null);

    public PlayContext? Context { get; private set; }
    public string? Current { get; private set; }
    /// <summary>The entry the current song was when it became current ("q3", "c5:tr1"), kept while the queue is rearranged.</summary>
    public string? CurrentKey { get; private set; }
    public PlaybackOrder Order { get => _order; init { _order = value; _places = Shuffled(value) ? [] : null; } }
    public bool StopAfterCurrent { get; set; }

    /// <summary>The order or the songs to come changed.</summary>
    public event EventHandler? Changed;

    public IReadOnlyList<string> ContextIds => _context;
    public int Pointer => _pointer;

    /// <summary>Hand-queued songs first, then the rest of the context.</summary>
    public IReadOnlyList<QueueEntry> Entries =>
        _manual.Select(m => new QueueEntry(m.Id, m.TrackId, true))
            .Concat(_context.Skip(_pointer + 1).Select((t, i) => new QueueEntry($"c{_pointer + 1 + i}:{t}", t, false))).ToList();

    private static bool Grouped(PlaybackOrder o) => o is PlaybackOrder.ShuffleAlbums or PlaybackOrder.ShuffleFolders;
    private static bool Shuffled(PlaybackOrder o) => o == PlaybackOrder.ShuffleTracks || Grouped(o);

    /// <summary>What keeps songs together when shuffling by album or by folder.</summary>
    private string Group(string id, PlaybackOrder order) =>
        (order == PlaybackOrder.ShuffleAlbums ? lookup(id)?.AlbumId : System.IO.Path.GetDirectoryName(lookup(id)?.Path ?? "")) ?? "";

    private string At(int pointer)
    {
        _pointer = pointer;
        Current = _context[pointer];
        CurrentKey = $"c{pointer}:{Current}";
        return Current;
    }

    /// <summary>Plays from a context: from <paramref name="startId"/> (the copy at <paramref name="startIndex"/> in
    /// <paramref name="ids"/>, when that is it: a list may hold a song twice), or its first song (a random one when
    /// shuffling; by album or folder the first of a random one). Returns the song to play, or null when the context has none.</summary>
    public string? Start(PlayContext context, IReadOnlyList<string> ids, string? startId, bool shuffle = false, int? startIndex = null)
    {
        if (shuffle && !Shuffled(Order)) _order = PlaybackOrder.ShuffleTracks;
        var known = ids.Where(id => lookup(id) is not null).ToList();
        if (known.Count == 0) return null;
        int at = -1;
        if (startId is not null && startIndex is { } picked && picked >= 0 && picked < ids.Count && ids[picked] == startId && lookup(startId) is not null)
            at = ids.Take(picked).Count(id => lookup(id) is not null);
        if (at < 0 && startId is not null) at = known.IndexOf(startId);
        if (at < 0 && Grouped(Order))
        {
            var groups = known.Select(id => Group(id, Order)).Distinct().ToList();
            string first = groups[_random.Next(groups.Count)];
            at = known.FindIndex(id => Group(id, Order) == first);
        }
        if (at < 0) at = Shuffled(Order) || Order == PlaybackOrder.Random ? _random.Next(known.Count) : 0;
        Begin(known);
        _pointer = at;
        if (Shuffled(Order)) Arrange(Order); else _places = null;
        Context = context;
        At(_pointer);
        Changed?.Invoke(this, EventArgs.Empty);
        return Current;
    }

    /// <summary>Takes over a queue saved elsewhere (continue on another device): at <paramref name="index"/>, when that is the
    /// current song, else at its first copy.</summary>
    public string? Adopt(PlayContext context, IReadOnlyList<string> ids, string current, int index = -1)
    {
        var known = ids.Where(id => lookup(id) is not null).ToList();
        int at = index >= 0 && index < ids.Count && ids[index] == current && lookup(current) is not null
            ? ids.Take(index).Count(id => lookup(id) is not null) : known.IndexOf(current);
        if (at < 0) return null;
        _manual = [];
        Begin(known);
        if (!Shuffled(Order)) _places = null;
        Context = context;
        At(at);
        Changed?.Invoke(this, EventArgs.Empty);
        return current;
    }

    /// <summary>
    /// Sonus Connect version 2: the queue as the server holds it (the server runs this same logic; the app shows its
    /// result): the context in playback order, the pointer, the hand-queued songs with the server's keys, the current
    /// song with its key and the order. Changed is raised only when something differs. The context's own order is the
    /// server's to know: here the order it has now stands for it.
    /// </summary>
    public void Mirror(PlayContext? context, IReadOnlyList<string> order, int pointer, IReadOnlyList<(string Key, string TrackId)> manual, string? current, string? currentKey, PlaybackOrder playbackOrder, bool stopAfterCurrent)
    {
        if (Context == context && _pointer == pointer && Current == current && CurrentKey == currentKey && Order == playbackOrder && StopAfterCurrent == stopAfterCurrent
            && _context.SequenceEqual(order) && _manual.Select(m => (m.Id, m.TrackId)).SequenceEqual(manual)) return;
        _manual = manual.Select(m => new Queued(m.Key, m.TrackId)).ToList();
        Begin(order);
        if (!Shuffled(playbackOrder)) _places = null;
        _pointer = pointer;
        Context = context; Current = current; CurrentKey = currentKey; _order = playbackOrder; StopAfterCurrent = stopAfterCurrent;
        Changed?.Invoke(this, EventArgs.Empty);
    }

    /// <summary>The song that follows when the current one ends — what <see cref="Next"/>(ended: true) will return — without
    /// moving there (to load it early), or null when that is not a different song known now (stop after current, repeat one,
    /// random).</summary>
    public string? Peek()
    {
        if (StopAfterCurrent || Order == PlaybackOrder.RepeatTrack) return null;
        if (_manual.Count > 0) return _manual[0].TrackId;
        if (Order == PlaybackOrder.Random) return null;
        if (_pointer + 1 < _context.Count) return _context[_pointer + 1];
        return (Order == PlaybackOrder.RepeatPlaylist || Shuffled(Order)) && _context.Count > 0 ? _context[0] : null;
    }

    /// <summary>Moves to the next song (hand-queued first). Null: the end, playback stops.</summary>
    public string? Next(bool ended = false)
    {
        if (ended && StopAfterCurrent) { StopAfterCurrent = false; return null; }
        if (ended && Order == PlaybackOrder.RepeatTrack) return Current;
        if (_manual.Count > 0)
        {
            (Current, CurrentKey) = (_manual[0].TrackId, _manual[0].Id);
            _manual.RemoveAt(0);
            Changed?.Invoke(this, EventArgs.Empty);
            return Current;
        }
        return Step(1);
    }

    /// <summary>Moves to the previous song in the context (null at the start, unless repeating). While a hand-queued song plays,
    /// that is the context song that played before it.</summary>
    public string? Previous()
    {
        if (CurrentKey?.StartsWith('q') == true && _pointer >= 0 && _pointer < _context.Count)
        {
            At(_pointer);
            Changed?.Invoke(this, EventArgs.Empty);
            return Current;
        }
        return Step(-1);
    }

    private string? Step(int dir)
    {
        if (_context.Count == 0) return null;
        int at = _pointer + dir;
        if (Order == PlaybackOrder.Random) at = _random.Next(_context.Count);
        if (at >= _context.Count || at < 0)
        {
            if (Order == PlaybackOrder.RepeatPlaylist || Shuffled(Order)) at = dir > 0 ? 0 : _context.Count - 1;
            else return null;
        }
        At(at);
        Changed?.Invoke(this, EventArgs.Empty);
        return Current;
    }

    /// <summary>A new playback order. The song that plays goes on; the context goes on from where it is: the song at the
    /// pointer, which is not the song that plays while a hand-queued one does.</summary>
    public void SetOrder(PlaybackOrder order)
    {
        var was = Order;
        _order = order;
        if (_context.Count == 0) _places = Shuffled(order) ? [] : null; // (what is dragged into it while it is shuffled has no place)
        else if (Shuffled(order) || Shuffled(was))
        {
            // albums and folders have their songs as the list has them, not as another shuffling left them
            if (Shuffled(was) && (!Shuffled(order) || Grouped(order))) Unshuffle();
            if (Shuffled(order))
            {
                if (!Shuffled(was) || Grouped(order)) Begin(_context); // what to come back to: the order as it is now, drags included
                Arrange(order);
            }
        }
        Changed?.Invoke(this, EventArgs.Empty);
    }

    /// <summary>The context in its own order, its places given. Those of songs dragged out are of the shuffling that is over.</summary>
    private void Begin(IReadOnlyList<string> ids)
    {
        _context = [.. ids];
        _places = Enumerable.Range(0, ids.Count).Select(i => (int?)i).ToList();
        ForgetPlaces();
    }

    private void ForgetPlaces() => _manual = _manual.Select(m => m with { Place = null }).ToList();

    /// <summary>Back from shuffling: the context's own order, without the songs removed from the queue meanwhile. The songs
    /// that were dragged into it while it was shuffled are not in that order: those still to come follow where the context is, those that played
    /// stay behind the song they followed.</summary>
    private void Unshuffle()
    {
        var after = new Dictionary<int, List<string>> { [-1] = [] }; // a place (-1: before the first) → the dragged songs behind it
        int last = -1, played = 0;
        for (int i = 0; i < _context.Count; i++)
        {
            if (_places![i] is not { } place)
            {
                after[last].Add(_context[i]);
                if (i <= _pointer) played = after[last].Count;
            }
            else if (i <= _pointer)
            {
                (last, played) = (place, 0);
                after[place] = [];
            }
        }
        var own = _places!.Select((place, i) => (Place: place, Id: _context[i])).Where(s => s.Place is not null).OrderBy(s => s.Place).ToList();
        _context = [.. after[-1]];
        _pointer = played - 1;
        foreach (var (place, id) in own)
        {
            if (place == last) _pointer = _context.Count + played;
            _context.Add(id);
            if (after.TryGetValue(place!.Value, out var behind)) _context.AddRange(behind);
        }
        _places = null;
        ForgetPlaces();
    }

    public void Add(IEnumerable<string> trackIds, bool next = false)
    {
        var added = trackIds.Where(id => lookup(id) is not null).Select(id => new Queued($"q{++_nextId}", id)).ToList();
        _manual = next ? [.. added, .. _manual] : [.. _manual, .. added];
        Changed?.Invoke(this, EventArgs.Empty);
    }

    /// <summary>A drag in the queue panel: <paramref name="order"/> is every entry id in the new order, <paramref name="keys"/>
    /// the moved ones, which now belong to <paramref name="manual"/>'s section.</summary>
    public void Move(IReadOnlyList<string> order, IReadOnlyList<string> keys, bool manual)
    {
        int from = _pointer + 1;
        var places = _manual.ToDictionary(m => m.Id, m => m.Place);
        for (int i = from; i < _context.Count; i++) places[$"c{i}:{_context[i]}"] = _places?[i];
        var entries = Entries.ToDictionary(e => e.Id);
        var moved = keys.ToHashSet();
        var placed = order.Where(entries.ContainsKey).Select(id => moved.Contains(id) ? entries[id] with { Manual = manual } : entries[id]).ToList();
        _manual = placed.Where(e => e.Manual).Select(e => new Queued(e.Id.StartsWith('q') ? e.Id : $"q{++_nextId}", e.TrackId, places[e.Id])).ToList();
        var rest = placed.Where(e => !e.Manual).ToList();
        _context = [.. _context.Take(from), .. rest.Select(e => e.TrackId)];
        if (_places is not null) _places = [.. _places.Take(from), .. rest.Select(e => places[e.Id])];
        Changed?.Invoke(this, EventArgs.Empty);
    }

    public void Remove(IEnumerable<string> entryIds)
    {
        var ids = entryIds.ToHashSet();
        // a context entry is "c<index>:<song>": only removed when that index still holds that song and is still to come
        // (an id from a menu left open across a song change must not remove another song)
        var contextIndexes = ids.Where(id => id.StartsWith('c')).Select(ContextIndex).Where(i => i >= 0).ToHashSet();
        _manual = _manual.Where(m => !ids.Contains(m.Id)).ToList();
        _context = _context.Where((_, i) => !contextIndexes.Contains(i)).ToList();
        _places = _places?.Where((_, i) => !contextIndexes.Contains(i)).ToList();
        Changed?.Invoke(this, EventArgs.Empty);
    }

    public void Clear(bool manual)
    {
        if (manual) _manual = [];
        else
        {
            _context = _context.Take(_pointer + 1).ToList();
            _places = _places?.Take(_pointer + 1).ToList();
        }
        Changed?.Invoke(this, EventArgs.Empty);
    }

    private int ContextIndex(string entryId)
    {
        int colon = entryId.IndexOf(':');
        if (colon < 2 || !int.TryParse(entryId[1..colon], System.Globalization.NumberStyles.None, System.Globalization.CultureInfo.InvariantCulture, out int i)) return -1;
        return i > _pointer && i < _context.Count && _context[i] == entryId[(colon + 1)..] ? i : -1;
    }

    /// <summary>Jumps to a queue entry; returns its song.</summary>
    public string? Jump(string entryId)
    {
        var e = Entries.FirstOrDefault(x => x.Id == entryId);
        if (e is null) return null;
        if (e.Manual) _manual = _manual.Where(m => m.Id != entryId).ToList();
        else _pointer = int.Parse(entryId[1..entryId.IndexOf(':')], System.Globalization.CultureInfo.InvariantCulture);
        (Current, CurrentKey) = (e.TrackId, entryId);
        Changed?.Invoke(this, EventArgs.Empty);
        return Current;
    }

    /// <summary>The queue as saved on the server: what played, the current song, what comes (hand-queued first), at most 500
    /// songs around the current one.</summary>
    public IReadOnlyList<string> ForServer() => Snapshot().Ids;

    /// <summary><see cref="ForServer"/>'s list and the current song's place in it (a song may be there twice): what
    /// another device takes over (Sonus Connect).</summary>
    public (IReadOnlyList<string> Ids, int Index) Snapshot()
    {
        if (Current is null) return ([], -1);
        var before = _context.Take(_pointer + 1).ToList();
        if (before.Count == 0 || before[^1] != Current || CurrentKey?.StartsWith('q') == true) before.Add(Current); // one queued by hand plays
        var all = before.Concat(_manual.Select(m => m.TrackId)).Concat(_context.Skip(_pointer + 1)).ToList();
        int from = Math.Max(0, before.Count - 100);
        return (all.Skip(from).Take(500).ToList(), before.Count - 1 - from);
    }

    /// <summary>Shuffles the context: its songs with their places, going on from the one at the pointer.</summary>
    private void Arrange(PlaybackOrder order)
    {
        var songs = _context.Select((id, i) => (Id: id, Place: _places![i], Index: i)).ToList();
        bool on = _pointer >= 0 && _pointer < songs.Count;
        var at = on ? songs[_pointer] : default;
        List<(string Id, int? Place, int Index)> to;
        if (order == PlaybackOrder.ShuffleTracks)
        {
            to = Shuffle(songs.Where(s => !on || s.Index != at.Index));
            if (on) to.Insert(0, at);
        }
        else
        {
            var groups = songs.GroupBy(s => Group(s.Id, order)).ToDictionary(g => g.Key, g => g.ToList());
            string? first = on ? Group(at.Id, order) : null;
            var keys = Shuffle(songs.Select(s => Group(s.Id, order)).Distinct().Where(k => k != first));
            if (first is not null) keys.Insert(0, first);
            to = keys.SelectMany(k => groups[k]).ToList();
        }
        _context = to.Select(s => s.Id).ToList();
        _places = to.Select(s => s.Place).ToList();
        _pointer = on ? to.FindIndex(s => s.Index == at.Index) : -1; // (-1: nothing of it has played)
    }

    private List<T> Shuffle<T>(IEnumerable<T> items)
    {
        var list = items.ToList();
        for (int i = list.Count - 1; i > 0; i--) { int j = _random.Next(i + 1); (list[i], list[j]) = (list[j], list[i]); }
        return list;
    }
}
