namespace Sonus.Core.Tests;

/// <summary>Moving songs in the queue panel (rule Q2): what is worked out from the rows is what the queue then is.</summary>
public class QueueMovesTests
{
    private readonly PlayQueue _queue = new(id => new Track { Id = id, Title = id, Artist = "", ArtistId = "", Album = "", AlbumId = "", AlbumArtist = "" });

    public QueueMovesTests()
    {
        _queue.Start(new PlayContext("album", "x", "X"), ["now", "a", "b", "c"], "now");
        _queue.Add(["m", "n"]);
    }

    private string Shown => string.Join(" ", _queue.Entries.Select(e => (e.Manual ? "+" : "") + e.TrackId));
    private string Key(string song) => _queue.Entries.First(e => e.TrackId == song).Id;
    private bool Do(QueueMove? move)
    {
        if (move is null) return false;
        _queue.Move(move.Order, move.Keys, move.Manual);
        return true;
    }
    private bool Drag(string song, string over, bool after) => Do(QueueMoves.To(_queue.Entries, Key(song), Key(over), after));
    private bool Step(string song, int direction) => Do(QueueMoves.Step(_queue.Entries, Key(song), direction));

    [Fact]
    public void DraggedWithinASectionAndBetweenThem()
    {
        Assert.Equal("+m +n a b c", Shown);
        Assert.True(Drag("c", "a", after: false));
        Assert.Equal("+m +n c a b", Shown);
        Assert.True(Drag("m", "n", after: true));
        Assert.Equal("+n +m c a b", Shown);
        Assert.True(Drag("b", "n", after: true)); // from the list into the songs queued by hand
        Assert.Equal("+n +b +m c a", Shown);
        Assert.True(Drag("n", "c", after: true)); // and the other way
        Assert.Equal("+b +m c n a", Shown);
    }

    [Fact]
    public void WhereItIsAlreadyIsNoMove()
    {
        Assert.False(Drag("a", "a", after: true));
        Assert.False(Drag("b", "a", after: true));
        Assert.False(Drag("a", "b", after: false));
        Assert.Null(QueueMoves.To(_queue.Entries, "c9:gone", Key("a"), after: false)); // the queue moved on meanwhile
        Assert.True(Drag("a", "n", after: true)); // the same place, but among those queued by hand
        Assert.Equal("+m +n +a b c", Shown);
    }

    [Fact]
    public void DroppedOnAHeading()
    {
        Assert.True(Do(QueueMoves.ToStart(_queue.Entries, Key("c"), manual: true)));
        Assert.Equal("+c +m +n a b", Shown);
        Assert.True(Do(QueueMoves.ToStart(_queue.Entries, Key("m"), manual: false)));
        Assert.Equal("+c +n m a b", Shown);
        Assert.False(Do(QueueMoves.ToStart(_queue.Entries, Key("m"), manual: false)));
    }

    [Fact]
    public void APlaceAtATimeOverTheBorderToo()
    {
        Assert.True(Step("a", 1));
        Assert.Equal("+m +n b a c", Shown);
        Assert.True(Step("b", -1)); // over the border first, where it is
        Assert.Equal("+m +n +b a c", Shown);
        Assert.True(Step("b", -1));
        Assert.Equal("+m +b +n a c", Shown);
        Assert.False(Step("m", -1));
        Assert.True(Step("n", 1));
        Assert.Equal("+m +b n a c", Shown);
        Assert.False(Step("c", 1));
        _queue.Clear(manual: true);
        Assert.True(Step("n", -1)); // with none queued by hand it is the first one
        Assert.Equal("+n a c", Shown);
    }

    [Fact]
    public void ASongLetGoInAGapGoesBesideTheNearestRow()
    {
        (double, double)[] rows = [(40, 88), (96, 144), (200, 248)]; // a gap of 8, then a heading
        Assert.Null(QueueMoves.Beside([], 10));
        Assert.Equal((0, false), QueueMoves.Beside(rows, 0));
        Assert.Equal((0, false), QueueMoves.Beside(rows, 63));
        Assert.Equal((0, true), QueueMoves.Beside(rows, 65));
        Assert.Equal((0, true), QueueMoves.Beside(rows, 91));  // the gap: behind the one above it,
        Assert.Equal((1, false), QueueMoves.Beside(rows, 93)); // or before the one below it, which is the same
        Assert.Equal((2, true), QueueMoves.Beside(rows, 900));
    }
}
