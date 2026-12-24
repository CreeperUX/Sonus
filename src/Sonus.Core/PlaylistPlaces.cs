namespace Sonus.Core;

/// <summary>
/// Where songs are in a playlist that another device may have changed since it was shown here. What the user does is about
/// the songs as they were shown, and is done to the playlist as the server has it now. A playlist may hold a song more than
/// once (rule D4 of docs/experience/README.md), and each copy is one of its own.
/// </summary>
public static class PlaylistPlaces
{
    private const long Most = 4_000_000; // comparisons; beyond them copies are told apart by their order alone

    /// <summary>The place of the song that was at <paramref name="index"/>; −1: it is gone.</summary>
    public static int Of(IReadOnlyList<string> was, IReadOnlyList<string> now, int index) =>
        index >= 0 && index < was.Count ? All(was, now)[index] : -1;

    /// <summary>The songs as they are now, with the one that was at <paramref name="from"/> moved before the one that was at
    /// <paramref name="before"/> (when that is gone: before what followed it; null: to the end). Null: the song is gone.</summary>
    public static List<string>? Moved(IReadOnlyList<string> was, IReadOnlyList<string> now, int from, int? before)
    {
        var places = All(was, now);
        if (from < 0 || from >= was.Count || places[from] is var at && at < 0) return null;
        int to = places.Skip(before ?? was.Count).FirstOrDefault(p => p >= 0, now.Count);
        var songs = now.ToList();
        songs.Insert(to, now[at]);
        songs.RemoveAt(at < to ? at : at + 1);
        return songs;
    }

    /// <summary>A row was dragged to <paramref name="at"/>; <paramref name="places"/>: where the rows' songs are in the playlist, as
    /// the rows stand now. Not every song has a row (one that this device cannot find has none), so a row's number says nothing
    /// about its place. The song's place, and that of the one it is to stand before (null: the end). Null: it was let go where
    /// it had been.</summary>
    public static (int From, int? Before)? Dropped(IReadOnlyList<int> places, int at)
    {
        if (at < 0 || at >= places.Count) return null;
        int from = places[at];
        bool after = at == 0 || places[at - 1] < from, before = at == places.Count - 1 || from < places[at + 1];
        return after && before ? null : (from, at + 1 < places.Count ? places[at + 1] : null);
    }

    /// <summary>The songs as they are now, with one put back that was taken out at <paramref name="index"/>, which left
    /// <paramref name="left"/>: behind the song it followed (when that is gone: behind the one before it).</summary>
    public static List<string> PutBack(IReadOnlyList<string> left, IReadOnlyList<string> now, int index, string song)
    {
        var songs = now.ToList();
        songs.Insert(All(left, now).Take(index).LastOrDefault(p => p >= 0, -1) + 1, song);
        return songs;
    }

    /// <summary>The place of every song: what is still in the same order (the longest such part), then what was moved.</summary>
    private static int[] All(IReadOnlyList<string> was, IReadOnlyList<string> now)
    {
        var places = new int[was.Count];
        Array.Fill(places, -1);
        int head = 0, tail = 0;
        while (head < was.Count && head < now.Count && was[head] == now[head]) { places[head] = head; head++; }
        while (tail < was.Count - head && tail < now.Count - head && was[^(tail + 1)] == now[^(tail + 1)]) { tail++; places[^tail] = now.Count - tail; }
        int n = was.Count - head - tail, m = now.Count - head - tail;
        if (n == 0 || m == 0) return places;

        var taken = new bool[m];
        if ((long)n * m <= Most)
        {
            var same = new int[n + 1, m + 1]; // how many of the songs from i, and from j, are in the same order
            for (int i = n - 1; i >= 0; i--)
                for (int j = m - 1; j >= 0; j--)
                    same[i, j] = was[head + i] == now[head + j] ? same[i + 1, j + 1] + 1 : Math.Max(same[i + 1, j], same[i, j + 1]);
            for (int i = 0, j = 0; i < n && j < m;)
            {
                if (was[head + i] == now[head + j]) { places[head + i] = head + j; taken[j] = true; i++; j++; }
                else if (same[i + 1, j] >= same[i, j + 1]) i++;
                else j++;
            }
        }
        var rest = Enumerable.Range(0, m).Where(j => !taken[j]).GroupBy(j => now[head + j]).ToDictionary(g => g.Key, g => new Queue<int>(g));
        for (int i = 0; i < n; i++)
            if (places[head + i] < 0 && rest.TryGetValue(was[head + i], out var copies) && copies.TryDequeue(out int j)) places[head + i] = head + j;
        return places;
    }
}
