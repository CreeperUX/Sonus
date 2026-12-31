using System.Net;
using System.Net.Http.Headers;
using Sonus.Core.Audio;

namespace Sonus.Core.Tests;

public sealed class MediaMirrorTests
{
    private const string Host = "0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com";
    private const string Signature = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    private const string Signed = "https://" + Host + "/music/m/1/v1?X-Amz-Algorithm=AWS4-HMAC-SHA256&" +
        "X-Amz-Credential=key%2F20261217%2Fauto%2Fs3%2Faws4_request&X-Amz-Date=20261217T120000Z&" +
        "X-Amz-Expires=3600&X-Amz-SignedHeaders=host&X-Amz-Signature=" + Signature;
    private static readonly string HeadSignature = Signed.Replace(Signature, new string('f', 64));
    private static readonly SubsonicClient Client = new(Login.WithApiKey("https://home.example/music", "user", "a+b/c"), "PC");
    private static readonly Uri Song = new(Client.StreamUrl("track", sonusQuality: "lossless"));

    private sealed class Fake(Func<HttpRequestMessage, HttpResponseMessage> reply) : HttpMessageHandler
    {
        public List<HttpRequestMessage> Calls { get; } = [];
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage req, CancellationToken ct)
        {
            Calls.Add(req);
            return Task.FromResult(reply(req));
        }
    }

    private static HttpResponseMessage Redirect(string url = Signed) => new(HttpStatusCode.Found)
    {
        Headers = { Location = new Uri(url) },
    };

    private static HttpResponseMessage Binary(byte[] bytes, string type = "image/jpeg") => new(HttpStatusCode.OK)
    {
        Content = new ByteArrayContent(bytes) { Headers = { ContentType = new MediaTypeHeaderValue(type) } },
    };

    private static HttpResponseMessage Audio(HttpRequestMessage req, byte[] data, string etag)
    {
        var range = req.Headers.Range!.Ranges.Single();
        int start = (int)range.From!.Value;
        int last = (int)Math.Min(range.To ?? data.Length - 1, data.Length - 1);
        var response = Binary(data[start..(last + 1)], "audio/wav");
        response.StatusCode = HttpStatusCode.PartialContent;
        response.Content.Headers.ContentRange = new ContentRangeHeaderValue(start, last, data.Length);
        response.Headers.ETag = new EntityTagHeaderValue($"\"{etag}\"");
        return response;
    }

    [Fact]
    public void OnlyMediaOptsInAndFallbackPreservesAuthenticationAndQuery()
    {
        var token = new SubsonicClient(new Login("https://home.example/music", "user", "salt", "token"), "Sonus (PC)");
        foreach (var client in new[] { Client, token })
        {
            foreach (var url in new[] { client.CoverUrl("a&b", 512), client.StreamUrl("id#1", "mp3", "high", 33) })
            {
                Assert.EndsWith("&sonusMirror=1", url);
                var direct = MediaMirror.OriginUrl(url + "#cover");
                Assert.Equal(url[..^1] + "0#cover", direct);
                Assert.Null(MediaMirror.OriginUrl(direct!));
            }
        }
        Assert.Null(MediaMirror.OriginUrl("https://home.example/stream?id=sonusMirror=1#&sonusMirror=1"));
        Assert.Null(MediaMirror.OriginUrl(Signed));
        Assert.Null(MediaMirror.OriginUrl(Song.OriginalString + "&sonusMirror=1"));
        Assert.DoesNotContain("sonusMirror", Client.Url("ping"));
        Assert.Equal("https://home.example/x?sonusMirror=0&timeOffset=12",
            MediaMirror.OriginUrl("https://home.example/x?sonusMirror=1&timeOffset=12"));
    }

    [Theory]
    [InlineData("ok")]
    [InlineData("403")]
    [InlineData("invalid")]
    [InlineData("network")]
    [InlineData("chain")]
    public async Task CoverOnlyRetriesTheOriginalLoginAndDoesNotForwardCredentials(string mode)
    {
        string url = Client.CoverUrl("art", 128);
        var origin = new Fake(r => r.RequestUri!.OriginalString == url ? Redirect() : Binary([2]));
        var bucket = new Fake(_ => mode switch
        {
            "403" => new HttpResponseMessage(HttpStatusCode.Forbidden),
            "network" => throw new HttpRequestException(Signed),
            "chain" => Redirect("https://other.example/file"),
            _ => Binary([1]),
        });
        using var home = new HttpClient(origin);
        home.DefaultRequestHeaders.Authorization = new AuthenticationHeaderValue("Bearer", "credential");
        home.DefaultRequestHeaders.Add("Cookie", "session=home");
        using var objects = new HttpClient(bucket);
        var bytes = await new MediaMirror(objects).GetCoverAsync(home, url, validateMirror: _ => Task.FromResult(mode != "invalid"));
        var signed = Assert.Single(bucket.Calls);
        Assert.Equal(Signed, signed.RequestUri!.OriginalString);
        Assert.Empty(signed.Headers);
        Assert.Equal(mode == "ok" ? 1 : 2, origin.Calls.Count);
        Assert.Equal(mode == "ok" ? 1 : 2, bytes.Single());
        Assert.Equal(mode == "ok" ? url : MediaMirror.OriginUrl(url), origin.Calls.Last().RequestUri!.OriginalString);
    }

    [Theory]
    [InlineData("http://objects.example/a?X-Amz-Signature=private")]
    [InlineData("https://other.example/x")]
    [InlineData("https://other.example/x?X-Amz-Signature=private&apiKey=bad")]
    [InlineData("https://someone@objects.example/x?X-Amz-Signature=private")]
    [InlineData("http://home.example/x")]
    [InlineData(Signed + "&apiKey=bad")]
    [InlineData(Signed + "#fragment")]
    [InlineData("https://" + Host + "/bucket/object?X-Amz-Signature=private")]
    public async Task NeverFollowAnUnsafeLocation(string target)
    {
        var origin = new Fake(_ => Redirect(target));
        var bucket = new Fake(_ => Binary([1]));
        using var home = new HttpClient(origin);
        using var objects = new HttpClient(bucket);
        var error = await Assert.ThrowsAsync<HttpRequestException>(() => new MediaMirror(objects).GetCoverAsync(home, Client.CoverUrl("id")));
        Assert.DoesNotContain("X-Amz-", error.ToString());
        Assert.Single(origin.Calls);
        Assert.Empty(bucket.Calls);
    }

    [Fact]
    public async Task EvenFullSignaturesRequireAnOptedInMediaRequestAndTheR2AccountHost()
    {
        var bucket = new Fake(_ => Binary([1]));
        using var objects = new HttpClient(bucket);
        foreach (var (url, target) in new[]
        {
            (Client.CoverUrl("art"), Signed.Replace(Host, Host + ".example")),
            (Client.CoverUrl("art"), Signed.Replace(Host, Host + ":8443")),
            (Client.CoverUrl("art"), Signed.Replace("https:", "http:")),
            (Client.Url("ping", ("sonusMirror", 1)), Signed),
            (MediaMirror.OriginUrl(Client.CoverUrl("art"))!, Signed),
        })
        {
            using var home = new HttpClient(new Fake(_ => Redirect(target)));
            await Assert.ThrowsAsync<HttpRequestException>(() => new MediaMirror(objects).GetCoverAsync(home, url));
        }
        Assert.Empty(bucket.Calls);
    }

    [Fact]
    public async Task OldServerOrDirectRefusalDoesNotTriggerMirrorRecovery()
    {
        var origin = new Fake(r => r.RequestUri == Song ? Audio(r, new byte[1024], "origin") : new HttpResponseMessage(HttpStatusCode.Forbidden));
        using var home = new HttpClient(origin);
        var mirror = new MediaMirror();
        using var stream = await HttpAudioStream.OpenAsync(home, Song, mirror: mirror);
        Assert.False(stream.IsMirror);
        Assert.Null(stream.Metadata.Quality);
        await Assert.ThrowsAsync<HttpRequestException>(() => mirror.GetCoverAsync(home, Client.CoverUrl("denied")));
        Assert.False(mirror.OriginOnly);
        Assert.Equal(2, origin.Calls.Count);
    }

    [Fact]
    public async Task HeadAndGetHaveDistinctSignaturesAndRangesReuseOnlyGet()
    {
        var origin = new Fake(r => Redirect(r.Method == HttpMethod.Head ? HeadSignature : Signed));
        var bucket = new Fake(r => r.Method == HttpMethod.Head ? new HttpResponseMessage(HttpStatusCode.OK)
            : Audio(r, new byte[512 * 1024], "object"));
        using var home = new HttpClient(origin);
        using var objects = new HttpClient(bucket);
        var mirror = new MediaMirror(objects);
        Assert.True(await mirror.ProbeAsync(home, Song, CancellationToken.None));
        using var stream = await HttpAudioStream.OpenAsync(home, Song, initialProbeOnly: true, mirror: mirror);
        Assert.True(stream.IsMirror);
        Assert.Equal("original", stream.Metadata.Quality);
        Assert.False(StreamUrlHelper.IsServerAppliedTimeOffset(stream.Metadata, 15));
        var track = new Track { Id = "1", Title = "", Artist = "", ArtistId = "", Album = "", AlbumId = "", AlbumArtist = "", Suffix = "mp3", Bitrate = 128 };
        Assert.Equal("MP3 128", QualityPolicy.FormatBadge(stream.Metadata, null, track, "lossless").Text);
        stream.PromoteToStreaming();
        Assert.Equal(2, origin.Calls.Count);
        Assert.Equal(3, bucket.Calls.Count);
        Assert.Equal(HttpMethod.Head, bucket.Calls[0].Method);
        Assert.Equal(HeadSignature, bucket.Calls[0].RequestUri!.OriginalString);
        Assert.All(bucket.Calls.Skip(1), r =>
        {
            Assert.Equal(HttpMethod.Get, r.Method);
            Assert.Equal(Signed, r.RequestUri!.OriginalString);
        });
        Assert.Equal("bytes=0-65535", bucket.Calls[1].Headers.Range!.ToString());
        Assert.Equal("bytes=65536-", bucket.Calls[2].Headers.Range!.ToString());
        Assert.Equal("\"object\"", bucket.Calls[2].Headers.IfRange!.ToString());
    }

    [Fact]
    public async Task ExpiredOnOpenRetriesOnceEvenIfOriginFailsAndNeverReportsSignature()
    {
        var origin = new Fake(r => r.RequestUri == Song ? Redirect() : new HttpResponseMessage(HttpStatusCode.BadGateway));
        var bucket = new Fake(_ => throw new HttpRequestException(Signed));
        using var home = new HttpClient(origin);
        using var objects = new HttpClient(bucket);
        var error = await Assert.ThrowsAsync<HttpRequestException>(() => HttpAudioStream.OpenAsync(home, Song, mirror: new MediaMirror(objects)));
        Assert.DoesNotContain("X-Amz-", error.ToString());
        Assert.Equal(HttpStatusCode.BadGateway, error.StatusCode);
        Assert.Equal(2, origin.Calls.Count);
        Assert.Equal(MediaMirror.OriginUrl(Song.OriginalString), origin.Calls.Last().RequestUri!.OriginalString);
        Assert.Single(bucket.Calls);
    }

    [Fact]
    public async Task CancellationDuringObjectFetchDoesNotStartAnOriginDownload()
    {
        using var cts = new CancellationTokenSource();
        var origin = new Fake(_ => Redirect());
        using var home = new HttpClient(origin);
        using var objects = new HttpClient(new Fake(_ => { cts.Cancel(); throw new OperationCanceledException(cts.Token); }));
        var mirror = new MediaMirror(objects);
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => HttpAudioStream.OpenAsync(home, Song, ct: cts.Token, mirror: mirror));
        Assert.Single(origin.Calls);
        Assert.False(mirror.OriginOnly);
    }

    [Theory]
    [InlineData("expired")]
    [InlineData("changed206")]
    [InlineData("probe")]
    [InlineData("promotion")]
    [InlineData("ignored")]
    public async Task MirrorRangeFailureRequiresANewDecoderAtAbsoluteTime(string mode)
    {
        // A sample 8 seconds in has a different byte offset at the origin: a stale Range would play the wrong audio.
        var remote = Wave(16000);
        var local = Wave(24000);
        var origin = new Fake(r => r.RequestUri == Song ? Redirect() : Audio(r, local, "local"));
        var bucket = new Fake(r => r.Headers.IfRange is null ? Audio(r, remote, "remote") : mode switch
        {
            "changed206" => Audio(r, remote, "changed"),
            "ignored" => Binary(remote, "audio/wav"),
            _ => new HttpResponseMessage(HttpStatusCode.Forbidden),
        });
        using var home = new HttpClient(origin);
        using var objects = new HttpClient(bucket);
        var mirror = new MediaMirror(objects);
        int links;
        using (var stream = await HttpAudioStream.OpenAsync(home, Song, initialProbeOnly: true, mirror: mirror))
        using (var decoder = new WavDecoder(stream))
        {
            stream.ProbeMode = mode == "probe";
            decoder.SeekSample(8 * decoder.SampleRate);
            if (mode == "promotion") Assert.Throws<StreamRepresentationChangedException>(stream.PromoteToStreaming);
            else Assert.Throws<StreamRepresentationChangedException>(() => decoder.ReadFloats(new float[1]));
            Assert.True(mirror.OriginOnly);
            // Another object at once; a refusal only after a few fresh links. No origin bytes ever enter the old stream.
            links = mode is "changed206" or "ignored" ? 1 : 4;
            Assert.Equal(links, origin.Calls.Count);
            Assert.All(origin.Calls, r => { Assert.Equal(Song, r.RequestUri); Assert.Null(r.Headers.IfRange); });
            Assert.Equal(links == 1 ? 2 : 1 + links, bucket.Calls.Count);
        }
        int tried = bucket.Calls.Count;
        using var fresh = await HttpAudioStream.OpenAsync(home, Song, initialProbeOnly: true, mirror: mirror);
        using var reopened = new WavDecoder(fresh);
        reopened.SeekSample(8 * reopened.SampleRate);
        var sample = new float[1];
        Assert.Equal(1, reopened.ReadFloats(sample));
        Assert.Equal(0.5f, sample[0]);
        Assert.Equal(links + 2, origin.Calls.Count);
        Assert.All(origin.Calls.Skip(links), r => Assert.Equal(MediaMirror.OriginUrl(Song.OriginalString), r.RequestUri!.OriginalString));
        Assert.Null(origin.Calls[links].Headers.IfRange);
        Assert.Equal("\"local\"", origin.Calls[links + 1].Headers.IfRange!.ToString());
        Assert.Equal(tried, bucket.Calls.Count);
    }

    /// <summary>A body whose connection ends after some bytes: closed (short), or with the transport's error.</summary>
    private sealed class Broken(byte[] data, int after, Exception? error) : MemoryStream(data)
    {
        public override ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken ct = default)
        {
            int left = after - (int)Position;
            if (left <= 0) return error is null ? ValueTask.FromResult(0) : ValueTask.FromException<int>(error);
            return base.ReadAsync(buffer[..Math.Min(left, buffer.Length)], ct);
        }
    }

    private static HttpResponseMessage Breaks(HttpRequestMessage req, byte[] data, string etag, int after, Exception? error)
    {
        var whole = Audio(req, data, etag);
        var content = new StreamContent(new Broken(whole.Content.ReadAsByteArrayAsync().Result, after, error));
        foreach (var header in whole.Content.Headers) content.Headers.TryAddWithoutValidation(header.Key, header.Value);
        whole.Content = content;
        return whole;
    }

    private static byte[] Noise(int size)
    {
        var bytes = new byte[size];
        new Random(7).NextBytes(bytes);
        return bytes;
    }

    private static string Link(int n) => Signed.Replace(Signature, new string("0123456789abcdef"[n], 64));

    [Theory]
    [InlineData("reset")]
    [InlineData("closed")]
    [InlineData("expired")]
    [InlineData("unreachable")]
    public async Task ALostMirrorConnectionGoesOnOnTheMirrorWithAFreshLink(string mode)
    {
        // R2 closes a connection that stood still (paused, the read-ahead full): the song stays on R2.
        var song = Noise(900_000);
        int links = 0;
        var origin = new Fake(_ => Redirect(Link(++links)));
        int gets = 0;
        var bucket = new Fake(r => ++gets switch
        {
            1 => Breaks(r, song, "object", 300_000, mode == "closed" ? null : new IOException(Signed, new System.Net.Sockets.SocketException(10054))),
            2 when mode == "expired" => new HttpResponseMessage(HttpStatusCode.Forbidden),
            2 when mode == "unreachable" => throw new HttpRequestException(Signed),
            _ => Audio(r, song, "object"),
        });
        using var home = new HttpClient(origin);
        using var objects = new HttpClient(bucket);
        var mirror = new MediaMirror(objects);
        var log = new List<string>();
        using var stream = await HttpAudioStream.OpenAsync(home, Song, mirror: mirror);
        stream.OnDiagnostic = log.Add;
        var heard = new byte[song.Length];
        await Task.Run(() => stream.ReadExactly(heard));
        Assert.Equal(song, heard);
        Assert.Equal(0, stream.Read(new byte[1]));
        Assert.True(stream.IsMirror);
        Assert.False(mirror.OriginOnly);
        int lost = mode is "expired" or "unreachable" ? 2 : 1;
        Assert.Equal(lost, stream.ReconnectCount);
        Assert.Equal(1 + lost, bucket.Calls.Count);
        for (int i = 0; i < bucket.Calls.Count; i++) Assert.Equal(Link(i + 1), bucket.Calls[i].RequestUri!.OriginalString);
        Assert.All(bucket.Calls.Skip(1), r =>
        {
            Assert.Equal("bytes=300000-", r.Headers.Range!.ToString());
            Assert.Equal("\"object\"", r.Headers.IfRange!.ToString());
        });
        // the server is only asked for links: never with the bucket's validator, never for the song itself
        Assert.All(origin.Calls, r => { Assert.Equal(Song, r.RequestUri); Assert.Null(r.Headers.IfRange); });
        Assert.Equal(lost, log.Count);
        Assert.All(log, line => { Assert.DoesNotContain("X-Amz-", line); Assert.DoesNotContain("cloudflarestorage", line); });
        if (mode == "reset") Assert.Contains("SocketException ConnectionReset", log[0]);
        if (mode == "expired") Assert.Contains("HTTP 403", log[1]);
    }

    private sealed class Hangs(Func<HttpRequestMessage, HttpResponseMessage?> reply) : HttpMessageHandler
    {
        public int Calls;
        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage req, CancellationToken ct)
        {
            Calls++;
            if (reply(req) is { } answer) return answer;
            await Task.Delay(Timeout.Infinite, ct);
            throw new InvalidOperationException();
        }
    }

    [Fact]
    public async Task ABucketThatHangsKeepsTheSongWaitingNoLongerThanThePatience()
    {
        var song = Noise(400_000);
        var origin = new Fake(_ => Redirect());
        var bucket = new Hangs(null!);
        bucket = new Hangs(r => bucket.Calls == 1 ? Breaks(r, song, "object", 200_000, null) : null);
        using var home = new HttpClient(origin);
        using var objects = new HttpClient(bucket);
        var mirror = new MediaMirror(objects);
        using var stream = await HttpAudioStream.OpenAsync(home, Song, mirror: mirror);
        stream.MirrorPatience = TimeSpan.FromSeconds(1);
        var clock = System.Diagnostics.Stopwatch.StartNew();
        await Task.Run(() => Assert.Throws<StreamRepresentationChangedException>(() => stream.ReadExactly(new byte[song.Length])));
        Assert.InRange(clock.Elapsed.TotalSeconds, 0.8, 3); // one whole wait for an answer alone would be 4
        Assert.True(mirror.OriginOnly);
    }

    [Fact]
    public async Task ASongIsLeftToTheServerOnceItServesItItself()
    {
        // The bucket is down, or the computer came home: the server no longer sends us away.
        var song = Noise(400_000);
        int asked = 0;
        var origin = new Fake(r => ++asked == 1 ? Redirect() : Audio(r, song, "server"));
        var bucket = new Fake(r => Breaks(r, song, "object", 200_000, null));
        using var home = new HttpClient(origin);
        using var objects = new HttpClient(bucket);
        var mirror = new MediaMirror(objects);
        using var stream = await HttpAudioStream.OpenAsync(home, Song, mirror: mirror);
        var heard = new byte[song.Length];
        await Task.Run(() => Assert.Throws<StreamRepresentationChangedException>(() => stream.ReadExactly(heard)));
        Assert.True(mirror.OriginOnly);
        Assert.Equal(song[..200_000], heard[..200_000]);
        Assert.Equal(2, origin.Calls.Count);
        Assert.Single(bucket.Calls);
    }

    [Fact]
    public async Task WithoutAnyConnectionTheMirrorIsNotGivenUp()
    {
        var song = Noise(400_000);
        bool down = false;
        var origin = new Fake(_ => down ? throw new HttpRequestException("no route") : Redirect());
        var bucket = new Fake(r =>
        {
            if (down) throw new HttpRequestException(Signed);
            down = true;
            return Breaks(r, song, "object", 200_000, null);
        });
        using var home = new HttpClient(origin);
        using var objects = new HttpClient(bucket);
        var mirror = new MediaMirror(objects);
        using var stream = await HttpAudioStream.OpenAsync(home, Song, mirror: mirror);
        await Task.Run(() =>
        {
            var error = Assert.ThrowsAny<IOException>(() => stream.ReadExactly(new byte[song.Length]));
            Assert.IsNotType<StreamRepresentationChangedException>(error);
            Assert.True(HttpAudioStream.IsNetworkTransportError(error)); // the player waits for the network
            Assert.DoesNotContain("X-Amz-", error.ToString());
        });
        Assert.False(mirror.OriginOnly);
        Assert.Single(bucket.Calls);
    }

    [Fact]
    public async Task TheServerSaysWhatTheMirrorPlays()
    {
        var origin = new Fake(_ =>
        {
            var response = Redirect();
            foreach (var (name, value) in new[] { ("Quality", "lossless"), ("Format", "flac"), ("Sample-Rate", "96000"), ("Bit-Depth", "24"), ("Bit-Rate", "2900") })
                response.Headers.Add("X-Sonus-" + name, value);
            return response;
        });
        // (what the bucket itself says does not count)
        var bucket = new Fake(r => { var a = Audio(r, new byte[200_000], "object"); a.Headers.Add("X-Sonus-Quality", "bucket"); return a; });
        using var home = new HttpClient(origin);
        using var objects = new HttpClient(bucket);
        using var stream = await HttpAudioStream.OpenAsync(home, Song, mirror: new MediaMirror(objects));
        var said = stream.Metadata;
        Assert.Equal(("lossless", "flac", 96000, 24, 2900), (said.Quality, said.Format, said.SampleRate, said.BitDepth, said.BitRate));
        var track = new Track { Id = "1", Title = "", Artist = "", ArtistId = "", Album = "", AlbumId = "", AlbumArtist = "", Suffix = "dsf", SampleRate = 2822400 };
        Assert.Equal("无损 · 96 kHz/24 位", QualityPolicy.FormatBadge(said, null, track, "lossless").Text);
    }

    private static byte[] Wave(int rate)
    {
        int size = rate * 2 * 16;
        using var ms = new MemoryStream();
        using var w = new BinaryWriter(ms);
        w.Write("RIFF"u8); w.Write(36 + size); w.Write("WAVEfmt "u8); w.Write(16);
        w.Write((short)1); w.Write((short)1); w.Write(rate); w.Write(rate * 2); w.Write((short)2); w.Write((short)16);
        w.Write("data"u8); w.Write(size); w.Write(new byte[size]);
        ms.Position = 44 + 8 * rate * 2;
        w.Write((short)16384);
        return ms.ToArray();
    }
}
