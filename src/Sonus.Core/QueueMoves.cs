namespace Sonus.Core;

/// <summary>Moving songs in the queue panel (rule Q2 of docs/experience/README.md), by dragging or a place at a time with the
/// keyboard, between the two sections too: what the queue is to be after it. Null: nothing changes.</summary>
public static class QueueMoves
{
    /// <summary>The entry to before (or after) another one, into that one's section.</summary>
    public static QueueMove? To(IReadOnlyList<QueueEntry> entries, string key, string target, bool after)
    {
        int from = Find(entries, key), at = Find(entries, target);
        if (from < 0 || at < 0 || from == at) return null;
        int to = at + (after ? 1 : 0);
        return Moved(entries, from, to > from ? to - 1 : to, entries[at].Manual);
    }

    /// <summary>The entry to the start of a section (dropped on its heading).</summary>
    public static QueueMove? ToStart(IReadOnlyList<QueueEntry> entries, string key, bool manual)
    {
        int from = Find(entries, key);
        if (from < 0) return null;
        int to = manual ? 0 : entries.Count(e => e.Manual);
        return Moved(entries, from, to > from ? to - 1 : to, manual);
    }

    /// <summary>The entry a place up (−1) or down (+1). Over the border between the sections it first changes sections, where
    /// it is.</summary>
    public static QueueMove? Step(IReadOnlyList<QueueEntry> entries, string key, int direction)
    {
        int from = Find(entries, key), to = from + Math.Sign(direction);
        if (from < 0) return null;
        bool manual = entries[from].Manual;
        // the first song of the list with none queued by hand before it, going up: it is queued by hand now
        if (to < 0) return manual ? null : Moved(entries, from, from, manual: true);
        if (to >= entries.Count) return null;
        return entries[to].Manual == manual ? Moved(entries, from, to, manual) : Moved(entries, from, from, !manual);
    }

    /// <summary>Where a song that is let go at this height goes: beside the nearest row, before or after it. The gap between two
    /// rows is as good as they are.</summary>
    public static (int Row, bool After)? Beside(IReadOnlyList<(double Top, double Bottom)> rows, double y)
    {
        if (rows.Count == 0) return null;
        int near = Enumerable.Range(0, rows.Count).MinBy(i => Math.Max(Math.Max(rows[i].Top - y, y - rows[i].Bottom), 0));
        return (near, y > (rows[near].Top + rows[near].Bottom) / 2);
    }

    private static int Find(IReadOnlyList<QueueEntry> entries, string key)
    {
        for (int i = 0; i < entries.Count; i++) if (entries[i].Id == key) return i;
        return -1;
    }

    private static QueueMove? Moved(IReadOnlyList<QueueEntry> entries, int from, int to, bool manual)
    {
        if (from == to && entries[from].Manual == manual) return null;
        var order = entries.Select(e => e.Id).ToList();
        order.RemoveAt(from);
        order.Insert(to, entries[from].Id);
        return new QueueMove(order, [entries[from].Id], manual);
    }
}
