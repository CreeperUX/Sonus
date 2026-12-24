using System.Net;
using System.Text;
using System.Text.Json;
using Sonus.Core.Audio;
using Xunit.Sdk;

namespace Sonus.Core.Tests;

/// <summary>
/// The shared behaviour data (docs/experience/behaviour-vectors.json; how it works: behaviour-vectors.md beside it) run
/// against this app's own code: every section, and what the app is known to do otherwise is listed by name.
/// </summary>
public class BehaviourVectorsTests
{
    /// <summary>What this app is known to do otherwise: "section/case" → why. A case that starts to pass must be taken off.</summary>
    private static readonly Dictionary<string, string> Known = new()
    {
    };

    private static readonly Dictionary<string, Action<JsonElement>> Run = new()
    {
        ["played"] = Played,
        ["autoQuality"] = AutoQualitySteps,
        ["replayGain"] = c => Assert.Equal(D(c, "gain")!.Value, QualityPolicy.ReplayGain(Enum.Parse<ReplayGainMode>(S(c, "by")!, ignoreCase: true), Tagged(c.GetProperty("tags"))), 0.0001),
        ["gain"] = Gain,
        ["badge"] = Badge,
        ["length"] = c => Assert.Equal(S(c, "text"), Formats.Duration(D(c, "seconds")!.Value)),
        ["longLength"] = c => Assert.Equal(S(c, "text"), Formats.LongDuration(D(c, "seconds")!.Value)),
        ["songs"] = c => Assert.Equal(S(c, "text"), Formats.Songs(I(c, "count")!.Value)),
        ["greeting"] = c => Assert.Equal(S(c, "text"), Formats.Greeting(new DateTime(2026, 1, 1, I(c, "hour")!.Value, I(c, "minute")!.Value, 0))),
        ["hiRes"] = c => Assert.Equal(B(c, "hiRes"), Song("t", "al", codec: S(c, "codec")!, bitDepth: I(c, "bitDepth")!.Value, sampleRate: I(c, "sampleRate")!.Value).IsHiRes),
        ["longUnheard"] = LongUnheard,
        ["lyrics"] = c => SameLines(c, LyricsParser.Parse(S(c, "text"))),
        ["structuredLyrics"] = StructuredLyrics,
        ["currentLine"] = c => Assert.Equal(I(c, "line"), LyricsParser.CurrentLine(c.GetProperty("times").EnumerateArray().Select(t => new LyricLine(N(t), "")).ToList(), D(c, "position")!.Value)),
    };

    private static readonly JsonElement Sections = Read();

    private static JsonElement Read()
    {
        string root = AppContext.BaseDirectory;
        while (!File.Exists(Path.Combine(root, "docs", "experience", "behaviour-vectors.json"))) root = Path.GetDirectoryName(root) ?? throw new InvalidOperationException("docs/experience/behaviour-vectors.json not found");
        return JsonDocument.Parse(File.ReadAllText(Path.Combine(root, "docs", "experience", "behaviour-vectors.json"))).RootElement.GetProperty("sections").Clone();
    }

    private static IEnumerable<(string Section, JsonElement Case)> All() =>
        Sections.EnumerateObject().SelectMany(s => s.Value.GetProperty("cases").EnumerateArray().Select(c => (s.Name, c)));

    private static IEnumerable<string> Keys() => All().Where(x => Run.ContainsKey(x.Section)).Select(x => $"{x.Section}/{S(x.Case, "name")}");

    public static IEnumerable<object[]> Cases() => Keys().Select(key => new object[] { key });

    [Theory, MemberData(nameof(Cases))]
    public void TheAppDoesWhatTheDataSays(string key)
    {
        var (section, c) = All().Single(x => $"{x.Section}/{S(x.Case, "name")}" == key);
        XunitException? wrong = null;
        try { Run[section](c); } catch (XunitException e) { wrong = e; }
        if (Known.ContainsKey(key)) Assert.True(wrong is not null, $"this passes now: take \"{key}\" off the known differences");
        else if (wrong is not null) Assert.Fail($"{key}: {wrong.Message}");
    }

    [Fact]
    public void EverySectionIsRunOrSaidToBeOutOfReach_AndTheKnownDifferencesAreCasesOfIt()
    {
        Assert.Equal(Sections.EnumerateObject().Select(s => s.Name).Order(), Run.Keys.Order());
        Assert.Empty(Known.Keys.Except(Keys()));
    }

    // ---------------------------------------------------------------- the sections that need more than a line

    /// <summary>The song sounds for heardMs, in pieces where it was moved, as the player looks at it.</summary>
    private static void Played(JsonElement c)
    {
        var time = new FakeTime();
        var heard = new HeardPlays(time);
        heard.Begin("t");
        double ms = D(c, "heardMs")!.Value;
        heard.Sample("t", 0);
        for (double at = 0; at < ms;) { double step = Math.Min(250, ms - at); time.Pass(step / 1000); at += step; heard.Sample("t", at / 1000); }
        heard.Moved();
        heard.Sample("t", D(c, "positionMs")!.Value / 1000);
        Assert.Equal(B(c, "counts"), heard.TakeCounted(_ => (D(c, "lengthMs") ?? 0) / 1000).Count == 1);
    }

    private static Track? Tagged(JsonElement tags) => tags.ValueKind != JsonValueKind.Object ? Song("t", "al") : new()
    {
        Id = "t", Title = "", Artist = "", ArtistId = "", Album = "", AlbumId = "", AlbumArtist = "", TrackGain = D(tags, "trackGain"), AlbumGain = D(tags, "albumGain"), TrackPeak = D(tags, "trackPeak"), AlbumPeak = D(tags, "albumPeak"),
    };

    private static void AutoQualitySteps(JsonElement c)
    {
        var most = Sections.GetProperty("autoQuality").GetProperty("most");
        Assert.Equal(I(most, "wifi"), QualityPolicy.MaxAutoDowngradeSteps(metered: false));
        Assert.Equal(I(most, "mobile"), QualityPolicy.MaxAutoDowngradeSteps(metered: true));
        bool mobile = S(c, "network") == "mobile", original = B(c, "original");
        var setting = new Dictionary<string, AudioQuality> { ["wifi"] = Quality(S(c, "wifi")!), ["mobile"] = Quality(S(c, "mobile")!) };
        var auto = new AutoQuality();
        AudioQuality Now() => setting[mobile ? "mobile" : "wifi"];
        string? Tier() => QualityPolicy.ResolveTier(Now(), mobile, original, auto.Lowered, serverHasRenditions: true);
        Assert.Equal(S(c, "start"), Tier());
        foreach (var step in c.GetProperty("steps").EnumerateArray())
        {
            switch (S(step, "do"))
            {
                case "network": mobile = S(step, "to") == "mobile"; auto.Reset(); break;
                case "setting": setting[S(step, "of")!] = Quality(S(step, "to")!); auto.Reset(); break;
                case "original": original = B(step, "on"); auto.Reset(); break;
                case "stall": if (D(step, "ms") >= AutoQuality.WaitMs && !original && Now() == AudioQuality.Auto) auto.Waited(mobile); break;
                case "end": auto.Ended(); break;
                case "skip": auto.Begin(); break;
                default: throw new InvalidOperationException($"a step this test does not know: {S(step, "do")}");
            }
            Assert.Equal((I(step, "lowered"), S(step, "tier")), (auto.Lowered, Tier()));
        }
    }

    private static AudioQuality Quality(string name) => Enum.Parse<AudioQuality>(name, ignoreCase: true);

    private static void Gain(JsonElement c)
    {
        var tags = c.GetProperty("tags");
        var measured = c.GetProperty("measured") is { ValueKind: JsonValueKind.Object } m ? new LoudnessInfo(D(m, "trackLufs"), D(m, "trackPeak"), D(m, "albumLufs"), D(m, "albumPeak")) : null;
        double gain = QualityPolicy.ComputeLoudnessGain(Enum.Parse<LoudnessLevel>(S(c, "level")!, ignoreCase: true), Enum.Parse<LoudnessMode>(S(c, "by")!, ignoreCase: true), measured,
            rgAlbum: D(tags, "albumGain"), rgTrack: D(tags, "trackGain"), rgAlbumPeak: D(tags, "albumPeak"), rgTrackPeak: D(tags, "trackPeak"));
        Assert.Equal(D(c, "gain")!.Value, gain, 0.001);
    }

    private static void Badge(JsonElement c)
    {
        var sent = new StreamMetadata(null, 0, true, S(c, "quality"), S(c, "format"), I(c, "sampleRate"), I(c, "bitDepth"), I(c, "bitRate"));
        Assert.Equal(new QualityBadgeInfo(S(c, "text")!, B(c, "lossless"), B(c, "hiRes")), QualityPolicy.FormatBadge(sent, null, null, null));
    }

    private static void LongUnheard(JsonElement c)
    {
        var tracks = new List<Track>();
        var albums = new List<Album>();
        foreach (var a in c.GetProperty("albums").EnumerateArray())
        {
            var album = new Album { Id = S(a, "id")!, Title = "", Artist = "", ArtistId = "ar" };
            foreach (var days in a.GetProperty("songs").EnumerateArray())
            {
                var song = Song($"{album.Id}{album.TrackIds.Count}", album.Id);
                song.LastPlayed = N(days) is { } d ? DateTimeOffset.Now.AddDays(-d) : null;
                tracks.Add(song);
                album.TrackIds.Add(song.Id);
            }
            albums.Add(album);
        }
        Assert.Equal(c.GetProperty("shown").EnumerateArray().Select(x => x.GetString()), HomeShelves.From(new LibrarySnapshot(tracks, albums, []), []).Forgotten.Select(x => x.Id));
    }

    private static void StructuredLyrics(JsonElement c)
    {
        string reply = """{"subsonic-response":{"status":"ok","lyricsList":{"structuredLyrics":[""" + c.GetProperty("entry").GetRawText() + "]}}}";
        using var http = new HttpClient(new Answer(reply));
        var client = new SubsonicClient(new Login("http://127.0.0.1:4533", "u", "s", "t"), "Sonus-Test", http);
        client.Extensions.Add("songLyrics");
        SameLines(c, client.LyricsAsync(Song("one", "al")).GetAwaiter().GetResult());
    }

    private sealed class Answer(string json) : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancel) =>
            Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(json, Encoding.UTF8, "application/json") });
    }

    private static void SameLines(JsonElement c, IReadOnlyList<LyricLine>? lines)
    {
        static LyricLine Rounded(double? time, string text) => new(time is { } t ? Math.Round(t, 6) : null, text);
        Assert.Equal(c.GetProperty("lines").EnumerateArray().Select(l => Rounded(D(l, "time"), S(l, "text")!)), (lines ?? []).Select(l => Rounded(l.Time, l.Text)));
    }

    private static Track Song(string id, string album, string codec = "FLAC", int bitDepth = 16, int sampleRate = 44100) => new()
    {
        Id = id, Title = id, Artist = "", ArtistId = "ar", Album = "", AlbumId = album, AlbumArtist = "", Codec = codec, BitDepth = bitDepth, SampleRate = sampleRate,
    };

    // ---------------------------------------------------------------- reading the data: null, and nothing at all, is null
    private static JsonElement? Field(JsonElement e, string name) => e.ValueKind == JsonValueKind.Object && e.TryGetProperty(name, out var v) ? v : null;
    private static double? N(JsonElement? v) => v is { ValueKind: JsonValueKind.Number } n ? n.GetDouble() : null;
    private static double? D(JsonElement e, string name) => N(Field(e, name));
    private static int? I(JsonElement e, string name) => D(e, name) is { } d ? (int)d : null;
    private static string? S(JsonElement e, string name) => Field(e, name) is { ValueKind: JsonValueKind.String } v ? v.GetString() : null;
    private static bool B(JsonElement e, string name) => Field(e, name) is { ValueKind: JsonValueKind.True };
}
