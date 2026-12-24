using Sonus.Services;

namespace Sonus.Core.Tests;

/// <summary>Changes of a playlist that another device may have changed since it was shown here (rule L5 of
/// docs/experience/README.md): they are made to the playlist as it is.</summary>
public class PlaylistChangesTests(ReferenceServer server) : WorldTests(server)
{
    private (World, Pc, List<string>) With(params string[] songs)
    {
        var w = New(["one", "two", "three", "four"]);
        w.Playlists["p"] = [.. songs];
        return (w, w.Start(), w.Playlists["p"]);
    }

    private static List<string> Shown(Pc pc) => pc.Music.Playlist("p")!.Entries;

    [Fact]
    public void TheSongThatWasMeantGoes()
    {
        var (w, pc, _) = With("one", "two", "three");
        w.Playlists["p"].RemoveAt(0); // elsewhere
        pc.Do(m => m.RemoveFromPlaylistAsync("p", 1, "two"));
        Assert.Equal(["three"], w.Playlists["p"]); Assert.Equal(["three"], Shown(pc));
    }

    [Fact]
    public void TheCopyThatWasMeantGoes()
    {
        var (w, pc, _) = With("one", "two", "one", "three");
        w.Playlists["p"].Insert(0, "four");
        pc.Do(m => m.RemoveFromPlaylistAsync("p", 2, "one"));
        Assert.Equal(["four", "one", "two", "three"], w.Playlists["p"]);
    }

    [Fact]
    public void ASongThatIsGoneAlreadyTakesNoOtherWithIt()
    {
        var (w, pc, _) = With("one", "two", "one");
        w.Playlists["p"].RemoveAt(2);
        var ex = Assert.Throws<InvalidOperationException>(() => pc.Do(m => m.RemoveFromPlaylistAsync("p", 2, "one"))); // (and nobody says 已移除)
        Assert.Contains("在别处改过", ex.Message);
        Assert.Equal(["one", "two"], w.Playlists["p"]); Assert.Equal(["one", "two"], Shown(pc));
        Assert.DoesNotContain(w.Calls, c => c.Method == "updatePlaylist");
    }

    [Fact]
    public void UndoPutsTheSongBackAndKeepsWhatWasAddedSince()
    {
        var (w, pc, _) = With("one", "two", "three");
        var undo = pc.Do(m => m.RemoveFromPlaylistAsync("p", 1, "two"));
        Assert.Equal(["one", "three"], w.Playlists["p"]);
        w.Playlists["p"].Insert(0, "four"); w.Playlists["p"].Add("four");
        pc.Do(_ => undo());
        Assert.Equal(["four", "one", "two", "three", "four"], w.Playlists["p"]); Assert.Equal(w.Playlists["p"], Shown(pc));
    }

    [Fact]
    public void AMoveKeepsWhatWasAddedSince()
    {
        var (w, pc, _) = With("one", "two", "three");
        w.Playlists["p"].Insert(0, "four");
        pc.Do(m => m.MoveInPlaylistAsync("p", 2, 1));
        Assert.Equal(["four", "one", "three", "two"], w.Playlists["p"]); Assert.Equal(w.Playlists["p"], Shown(pc));
    }

    [Fact]
    public void ChangesInAHurryAreMadeOneAfterTheOther()
    {
        var (w, pc, _) = With("one", "two", "three", "four");
        var shown = Shown(pc);
        pc.Do(m => Task.WhenAll(m.RemoveFromPlaylistAsync("p", 0, "one", shown), m.RemoveFromPlaylistAsync("p", 1, "two", shown), m.MoveInPlaylistAsync("p", 3, 2, shown)));
        Assert.Equal(["four", "three"], w.Playlists["p"]); Assert.Equal(["four", "three"], Shown(pc));
    }

    [Fact]
    public void SongsAreAddedToThePlaylistAsItIs()
    {
        var (w, pc, _) = With("one");
        w.Playlists["p"].Add("four");
        pc.Do(m => m.AddToPlaylistAsync("p", ["two"]));
        Assert.Equal(["one", "four", "two"], Shown(pc));
    }

    [Fact]
    public void WithoutTheServerNothingChanges()
    {
        var (w, pc, _) = With("one", "two");
        w.Down = true;
        Assert.Throws<ServerUnreachableException>(() => pc.Do(m => m.RemoveFromPlaylistAsync("p", 0, "one")));
        Assert.Equal(["one", "two"], Shown(pc));
        w.Down = false;
        pc.Do(m => m.RemoveFromPlaylistAsync("p", 0, "one"));
        Assert.Equal(["two"], w.Playlists["p"]);
    }

    [Fact]
    public void AReadingFromBeforeAChangeDoesNotUndoItHere()
    {
        var (w, pc, _) = With("one", "two");
        w.HttpLag = 200;
        pc.Do(m => { _ = m.RefreshAsync(); }, 300);           // the list of playlists is there, their songs are asked for
        pc.Do(m => m.RemoveFromPlaylistAsync("p", 0, "one"), 5000);
        Assert.Equal(["two"], Shown(pc));
    }

    // ---------------------------------------------------------------- the places themselves
    private static string[] S(string songs) => [.. songs.Select(c => c.ToString())];

    [Theory]
    [InlineData("abc", "abc", 1, 1)]
    [InlineData("abc", "bc", 1, 0)]
    [InlineData("abc", "xabc", 2, 3)]
    [InlineData("abc", "ac", 1, -1)]
    [InlineData("aba", "ab", 2, -1)]   // the other copy is not the one
    [InlineData("aba", "ba", 2, 1)]
    [InlineData("aba", "ba", 0, -1)]
    [InlineData("abc", "bca", 0, 2)]   // moved elsewhere
    [InlineData("abcd", "dcba", 0, 3)]
    [InlineData("abc", "", 0, -1)]
    [InlineData("abc", "abc", 7, -1)]
    [InlineData("abc", "abc", -1, -1)]
    public void ASongIsFoundWhereItIsNow(string was, string now, int index, int place) => Assert.Equal(place, PlaylistPlaces.Of(S(was), S(now), index));

    [Theory]
    [InlineData("abac", "abac", 2, null, "abca")]
    [InlineData("abac", "abac", 2, 1, "aabc")]
    [InlineData("abac", "abac", 2, 0, "aabc")]
    [InlineData("abac", "abac", 0, 2, "baac")]
    [InlineData("abac", "abac", 1, 2, "abac")] // where it is
    [InlineData("abcd", "acdx", 3, 1, "adcx")] // before a song that is gone: before the one behind it
    [InlineData("abcd", "acdx", 2, 1, "acdx")]
    [InlineData("abcd", "acdx", 1, 0, null)]
    [InlineData("abcd", "abcdx", 0, null, "bcdxa")]
    public void ASongIsMoved(string was, string now, int from, int? before, string? then) =>
        Assert.Equal(then, PlaylistPlaces.Moved(S(was), S(now), from, before) is { } songs ? string.Concat(songs) : null);

    /// <summary>The places of the rows' songs after the drop. A song that this device cannot find has no row (2 in "0134").</summary>
    [Theory]
    [InlineData("0123", 2, null, null)] // let go where it was
    [InlineData("0231", 3, 1, null)]
    [InlineData("3012", 0, 3, 0)]
    [InlineData("0213", 2, 1, 3)]
    [InlineData("0134", 2, null, null)] // the song at 2 has no row: the row at 2 has not moved
    [InlineData("0143", 2, 4, 3)]
    [InlineData("0314", 1, 3, 1)]
    [InlineData("0341", 3, 1, null)]
    [InlineData("0423", 1, 4, 2)]
    [InlineData("0243", 1, null, null)]
    [InlineData("2", 0, null, null)]
    public void ARowIsDragged(string places, int at, int? from, int? before) =>
        Assert.Equal(from is { } f ? (f, before) : null, PlaylistPlaces.Dropped([.. places.Select(p => p - '0')], at));

    [Fact]
    public void ARowDraggedToTheRowThatHasTheNumberOfItsPlace()
    {
        // b cannot be found here: the rows are a c d e, and c, the song at 2, is dragged behind d: it is row 2 now
        var to = PlaylistPlaces.Dropped([0, 3, 2, 4], 2);
        Assert.Equal((2, 4), to);
        Assert.Equal("abdce", string.Concat(PlaylistPlaces.Moved(S("abcde"), S("abcde"), 2, 4)!));
    }

    [Theory]
    [InlineData("ac", "ac", 1, "aBc")]
    [InlineData("ac", "acx", 2, "acBx")]
    [InlineData("ac", "c", 1, "Bc")]     // the one before it is gone, too
    [InlineData("acd", "ad", 2, "aBd")]
    [InlineData("", "xy", 0, "Bxy")]
    public void ASongIsPutBack(string left, string now, int index, string then) => Assert.Equal(then, string.Concat(PlaylistPlaces.PutBack(S(left), S(now), index, "B")));

    [Fact]
    public void ALongPlaylistTurnedRoundIsStillGoneThrough()
    {
        var was = Enumerable.Range(0, 5000).Select(i => $"s{i}").ToList();
        Assert.Equal(4999, PlaylistPlaces.Of(was, was.AsEnumerable().Reverse().ToList(), 0));
    }
}
