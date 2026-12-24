using System.Net;
using System.Text;
using Sonus.Core.Connect;

namespace Sonus.Core.Tests;

/// <summary>Likes and plays from the user's other devices (rule L1; docs/protocol/connect.md, Marks).</summary>
public class MarksTests
{
    private readonly FakeTime _time = new();
    private readonly List<(string? Since, TaskCompletionSource<SonusMarks> Answer)> _asked = [];
    private readonly List<(TimeSpan After, Action Run)> _later = [];
    private readonly List<string> _used = [];
    private bool _drop;
    private readonly MarksFollower _marks;

    public MarksTests()
    {
        SynchronizationContext.SetSynchronizationContext(null); // an answer goes on at once, on this thread
        _marks = new(since => { var t = new TaskCompletionSource<SonusMarks>(); _asked.Add((since, t)); return t.Task; },
            (answer, skip) => { if (_drop) return false; _used.AddRange(answer.Songs.Where(s => !skip(s.Id)).Select(s => s.Id)); return true; },
            (after, run) => _later.Add((after, run)), _time);
    }

    private void Answer(string? next, params string[] ids) => _asked[^1].Answer.SetResult(new(next, ids.Select(id => new SongMarks(id, null, 1, null)).ToList()));

    [Fact]
    public void OneQuestionAtATimeAndNotTwoInTwoSeconds()
    {
        _marks.From(1000);
        _marks.Want(); _marks.Want();
        Assert.Equal("1000", Assert.Single(_asked).Since);
        Answer("1500.7", "a");
        Assert.Equal(["a"], _used);
        // told while it was under way: once more, two seconds after the last
        Assert.Single(_asked);
        Assert.Equal(TimeSpan.FromSeconds(2), Assert.Single(_later).After);
        _marks.Want(); // one is waiting
        Assert.Single(_later);
        _time.Pass(2); _later[0].Run();
        Assert.Equal("1500.7", _asked[1].Since); // exactly as it came
        Answer(null);
        _time.Pass(5);
        _marks.Want();
        Assert.Equal("1500.7", _asked[2].Since);
    }

    [Fact]
    public void AnAnswerThatWasNotUsedOrNeverCameIsAskedForAgain()
    {
        _marks.From(1000);
        _marks.Want();
        _asked[^1].Answer.SetException(new ServerUnreachableException("gone"));
        _time.Pass(5); _marks.Want();
        Assert.Equal("1000", _asked[^1].Since);
        _drop = true; // the library was read anew meanwhile
        Answer("2000", "a");
        _time.Pass(5); _marks.Want();
        Assert.Equal("1000", _asked[^1].Since);
    }

    [Fact]
    public async Task WhatTheUserChangesMeanwhileIsLeftAloneAndAskedForAgain()
    {
        _marks.Want();
        var star = new TaskCompletionSource();
        var own = _marks.OwnAsync("a", () => star.Task); // the like is on its way
        Answer("2000", "a", "b");
        Assert.Equal(["b"], _used);
        Assert.Empty(_later); // not before the like is done
        star.SetResult();
        await own;
        _time.Pass(2); Assert.Single(_later).Run();
        await _marks.OwnAsync("b", () => Task.CompletedTask); // began and ended while the question was under way
        await Assert.ThrowsAsync<SubsonicException>(() => _marks.OwnAsync("c", () => throw new SubsonicException(50, "no"))); // refused: the same
        Answer("3000", "a", "b", "c", "d");
        Assert.Equal(["b", "a", "d"], _used);
        Assert.Equal(2, _later.Count);
    }

    private sealed class Server(Func<string, (int Status, string Body)> answer) : HttpMessageHandler
    {
        public readonly List<string> Urls = [];
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancel)
        {
            Urls.Add(request.RequestUri!.ToString());
            var (status, body) = answer(request.RequestUri.AbsolutePath);
            if (status == 0) return Task.Delay(Timeout.Infinite, cancel).ContinueWith<HttpResponseMessage>(_ => throw new TaskCanceledException(), cancel, TaskContinuationOptions.None, TaskScheduler.Default);
            return Task.FromResult(new HttpResponseMessage((HttpStatusCode)status) { Content = new StringContent(body, Encoding.UTF8, "application/json") });
        }
    }

    private static SubsonicClient Client(Server server) => new(new Login("http://music.test", "me", "s", "t"), "tests", new HttpClient(server));
    private static string Ok(string inner) => "{\"subsonic-response\":{\"status\":\"ok\",\"version\":\"1.16.1\"" + inner + "}}";

    [Fact]
    public async Task ReadsWhatTheServerSays()
    {
        var server = new Server(_ => (200, Ok(""","sonusMarks":{"next":"1798047917755.2291","song":[{"id":"a","starred":"2026-12-23T18:45:17.75+01:00","playCount":7,"played":"2026-12-22T10:00:00Z"},{"id":"b"}],"album":[],"artist":[]}""")));
        var marks = await Client(server).MarksAsync("1798047917000");
        Assert.Contains("since=1798047917000", server.Urls[0]);
        Assert.Equal("1798047917755.2291", marks.Next);
        var a = new Track { Id = "a", Title = "A", Artist = "", ArtistId = "", Album = "", AlbumId = "", AlbumArtist = "" };
        Assert.True(a.Take(marks.Songs[0]));
        Assert.Equal((true, 7), (a.Liked, a.PlayCount));
        Assert.Equal(new DateTimeOffset(2026, 12, 22, 10, 0, 0, TimeSpan.Zero), a.LastPlayed);
        Assert.False(a.Take(marks.Songs[0])); // twice does no harm, and is no news
        Assert.True(a.Take(marks.Songs[1])); // left out: not liked, never played
        Assert.Equal((false, 0, null), (a.Liked, a.PlayCount, a.StarredAt));
    }

    [Theory] // rule T9: is the server there at all?
    [InlineData(200, """{"subsonic-response":{"status":"ok"}}""", true)]
    [InlineData(200, """{"subsonic-response":{"status":"failed","error":{"code":40,"message":"no"}}}""", true)] // a refusal is an answer
    [InlineData(502, "bad gateway", false)] // a proxy whose server is gone
    [InlineData(500, "", false)]
    [InlineData(200, "<html>sign in to the hotel's Wi-Fi</html>", false)]
    [InlineData(200, """{"subsonic-resp""", false)]
    [InlineData(0, "", false)] // nothing in time
    public async Task WhetherTheServerAnswers(int status, string body, bool answers) =>
        Assert.Equal(answers, await Client(new Server(_ => (status, body))).AnswersAsync(TimeSpan.FromMilliseconds(status == 0 ? 50 : 5000)));

    [Theory] // rule L4: lyrics that could not be read are not "no lyrics"
    [InlineData(200, null, false)]  // an empty answer: none
    [InlineData(404, 200, false)]   // a method it does not have, and none by the other
    [InlineData(502, 200, true)]    // the one that would know failed, the other knows of none
    [InlineData(200, 502, true)]
    [InlineData(502, 502, true)]
    public async Task LyricsThatFailedAreNoLyricsOnlyWhenTheServerSaysSo(int byId, int? byName, bool fails)
    {
        var client = Client(new Server(path => path.Contains("getLyricsBySongId") ? (byId, Ok(",\"lyricsList\":{}")) : (byName ?? 200, Ok(",\"lyrics\":{}"))));
        client.Extensions.Add("songLyrics");
        var t = new Track { Id = "a", Title = "A", Artist = "", ArtistId = "", Album = "", AlbumId = "", AlbumArtist = "" };
        if (fails) await Assert.ThrowsAsync<SubsonicException>(() => client.LyricsAsync(t));
        else Assert.Null(await client.LyricsAsync(t));
    }

    [Fact]
    public async Task ASongTheServerDoesNotHave()
    {
        Assert.Null(await Client(new Server(_ => (200, """{"subsonic-response":{"status":"failed","error":{"code":70,"message":"no"}}}"""))).SongAsync("x"));
        Assert.Equal("x", (await Client(new Server(_ => (200, Ok(""","song":{"id":"x"}""")))).SongAsync("x"))!.Value.GetProperty("id").GetString());
        await Assert.ThrowsAsync<SubsonicException>(() => Client(new Server(_ => (502, ""))).SongAsync("x")); // that is no answer about the song
    }
}
