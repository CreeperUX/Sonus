using System.Net;
using System.Net.Http.Headers;
using System.Text.RegularExpressions;

namespace Sonus.Core.Audio;

/// <summary>One playback (including its preload, seeks and decoder reloads), or one cover download.
/// Only the decision to stay on the origin survives a reload. Signed links belong to a single request method.</summary>
public sealed class MediaMirror
{
    private static readonly HttpClient Objects = new(new SocketsHttpHandler
    {
        AllowAutoRedirect = false, UseCookies = false, AutomaticDecompression = DecompressionMethods.None,
        PooledConnectionLifetime = TimeSpan.FromMinutes(5), ConnectTimeout = TimeSpan.FromSeconds(10),
    }) { Timeout = Timeout.InfiniteTimeSpan };

    private int _originOnly;
    internal HttpClient ObjectClient { get; }
    public MediaMirror() : this(Objects) { }
    internal MediaMirror(HttpClient objects) => ObjectClient = objects;
    public bool OriginOnly => Volatile.Read(ref _originOnly) != 0;
    public void FallBack() => Volatile.Write(ref _originOnly, 1);

    // Work on the original escaped query only. Never rebuild a login, or edit a Location URL.
    public static string? OriginUrl(string url)
    {
        int q = url.IndexOf('?');
        if (q < 0) return null;
        int end = url.IndexOf('#');
        if (end < 0) end = url.Length;
        if (end <= q) return null;
        const string flag = "sonusMirror=1";
        int index = -1;
        for (int start = q + 1; start < end;)
        {
            int next = url.IndexOf('&', start, end - start);
            if (next < 0) next = end;
            var part = url.AsSpan(start, next - start);
            if (part.StartsWith("sonusMirror=", StringComparison.OrdinalIgnoreCase))
            {
                if (index >= 0 || !part.SequenceEqual(flag)) return null;
                index = next - 1;
            }
            start = next + 1;
        }
        return index < 0 ? null : url[..index] + "0" + url[(index + 1)..];
    }

    /// <summary>Media Foundation needs to choose a URI or an app-provided stream before binding.
    /// Probe with HEAD only. The actual GET must start at the server again for its own signature.</summary>
    public async Task<bool> ProbeAsync(HttpClient http, Uri origin, CancellationToken ct)
    {
        var request = new MediaRequest(http, origin, HttpMethod.Head, this);
        try
        {
            using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct);
            timeout.CancelAfter(TimeSpan.FromSeconds(5));
            using var response = await request.SendAsync(null, null, timeout.Token).ConfigureAwait(false);
            return request.IsMirror;
        }
        catch (Exception ex) when (!ct.IsCancellationRequested && ex is HttpRequestException or IOException or OperationCanceledException)
        {
            if (request.IsMirror) FallBack();
            return false;
        }
    }

    public async Task<byte[]> GetCoverAsync(HttpClient http, string url, CancellationToken ct = default,
        Func<byte[], Task<bool>>? validateMirror = null)
    {
        var request = new MediaRequest(http, new Uri(url), HttpMethod.Get, this);
        try
        {
            var bytes = await Download(request, ct);
            if (request.IsMirror && validateMirror is not null && !await validateMirror(bytes))
                throw new InvalidDataException("Invalid mirror image.");
            return bytes;
        }
        catch (Exception ex) when (request.IsMirror && !ct.IsCancellationRequested && ex is not OutOfMemoryException)
        {
            FallBack();
            return await Download(new MediaRequest(http, new Uri(url), HttpMethod.Get, this), ct).ConfigureAwait(false);
        }

        static async Task<byte[]> Download(MediaRequest request, CancellationToken ct)
        {
            using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct);
            timeout.CancelAfter(TimeSpan.FromSeconds(20));
            using var response = await request.SendAsync(null, null, timeout.Token).ConfigureAwait(false);
            response.EnsureSuccessStatusCode();
            var type = response.Content.Headers.ContentType?.MediaType;
            if (request.IsMirror && type is not null && !type.StartsWith("image/", StringComparison.OrdinalIgnoreCase)
                && type != "application/octet-stream") throw new InvalidDataException("Invalid mirror cover type.");
            var bytes = await response.Content.ReadAsByteArrayAsync(timeout.Token).ConfigureAwait(false);
            if (bytes.Length == 0) throw new InvalidDataException("Empty cover.");
            return bytes;
        }
    }
}

/// <summary>Media-only redirect policy. The origin client must have automatic redirects disabled.
/// Keep a successful GET's object URL for that stream's Ranges, until it is renewed. HEAD never supplies a GET target.</summary>
internal sealed class MediaRequest(HttpClient http, Uri origin, HttpMethod method, MediaMirror mirror)
{
    private readonly string? _fallback = MediaMirror.OriginUrl(origin.OriginalString);
    private Uri? _object;
    private bool _direct;
    private HttpResponseHeaders? _said;
    public bool IsMirror { get; private set; }

    /// <summary>While the server is asked for a fresh link: it did not answer either, so the connection is down rather
    /// than the bucket.</summary>
    public bool OriginLost { get; private set; }

    /// <summary>What the server said of the object when it sent us there (X-Sonus-Quality and the like: the bucket knows
    /// nothing of them).</summary>
    public string? Said(string name) => _said is not null && _said.TryGetValues(name, out var values) ? values.FirstOrDefault() : null;

    /// <summary>The next request asks the server for a link again: the old one may have expired, and the server knows
    /// whether its bucket answers.</summary>
    public void Renew()
    {
        if (IsMirror) _object = null;
    }

    public StreamRepresentationChangedException MirrorFailed()
    {
        mirror.FallBack();
        // Never expose the signed target, response body, reason phrase or transport exception.
        return new StreamRepresentationChangedException("Mirror unavailable. Reopen on the origin.");
    }

    public async Task<HttpResponseMessage> SendAsync(RangeHeaderValue? range, EntityTagHeaderValue? etag, CancellationToken ct)
    {
        if (_object is null)
        {
            bool renewing = IsMirror;
            Uri uri = mirror.OriginOnly && _fallback is not null ? new Uri(_fallback) : origin;
            bool eligible = _fallback is not null && !mirror.OriginOnly;
            for (int hop = 0; ; hop++)
            {
                // (the bucket's validator means nothing to the server)
                using var request = MakeRequest(uri, renewing ? null : etag);
                HttpResponseMessage response;
                try
                {
                    response = await http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, ct).ConfigureAwait(false);
                }
                catch (Exception ex) when (renewing && ex is HttpRequestException or IOException or OperationCanceledException)
                {
                    OriginLost = true;
                    throw;
                }
                if (renewing)
                {
                    OriginLost = (int)response.StatusCode is 408 or 429 or >= 500;
                    if (OriginLost)
                    {
                        using (response) throw new HttpRequestException("No fresh link now.", null, response.StatusCode);
                    }
                }
                if ((int)response.StatusCode is not (301 or 302 or 303 or 307 or 308))
                {
                    if (renewing)
                    {
                        // The server serves it itself now (its bucket is down, or we came home): other bytes, perhaps.
                        response.Dispose();
                        throw MirrorFailed();
                    }
                    _direct = response.IsSuccessStatusCode;
                    return response;
                }
                using (response)
                {
                    var location = response.Headers.Location;
                    if (hop >= 5 || location is null || !Uri.TryCreate(uri, location, out var target) || target.UserInfo.Length != 0)
                        throw new HttpRequestException("Invalid media redirect.");
                    eligible &= Regex.IsMatch(uri.AbsolutePath, @"/rest/(stream|getCoverArt)(\.view)?\z") &&
                                MediaMirror.OriginUrl(uri.OriginalString) is not null;
                    if (eligible && (method == HttpMethod.Get || method == HttpMethod.Head) &&
                        response.StatusCode == HttpStatusCode.Found && IsSignedObject(target))
                    {
                        IsMirror = true;
                        if (_direct) throw MirrorFailed(); // never pass a local If-Range or cached prefix to R2
                        _object = target;
                        _said = response.Headers;
                        break;
                    }
                    if (target.IdnHost != uri.IdnHost || target.Query.Contains("X-Amz-", StringComparison.OrdinalIgnoreCase) ||
                        (target.Scheme != Uri.UriSchemeHttps &&
                        !(uri.Scheme == Uri.UriSchemeHttp && target.Scheme == Uri.UriSchemeHttp)))
                        throw new HttpRequestException("Unsafe media redirect.");
                    uri = target;
                }
            }
        }

        if (mirror.OriginOnly) throw MirrorFailed();
        using var signed = MakeRequest(_object, etag);
        var result = await mirror.ObjectClient.SendAsync(signed, HttpCompletionOption.ResponseHeadersRead, ct).ConfigureAwait(false);
        if (result.StatusCode == HttpStatusCode.OK || (range is not null && result.StatusCode == HttpStatusCode.PartialContent)) return result;
        var status = result.StatusCode;
        result.Dispose();
        throw new HttpRequestException("Mirror request failed.", null, status);

        HttpRequestMessage MakeRequest(Uri uri, EntityTagHeaderValue? validator)
        {
            var request = new HttpRequestMessage(method, uri);
            request.Headers.Range = range;
            if (validator is not null) request.Headers.IfRange = new RangeConditionHeaderValue(validator);
            return request;
        }
    }

    private static bool IsSignedObject(Uri target)
    {
        // Only the path-style R2 URL emitted by the server, not arbitrary HTTPS redirects that happen
        // to contain a signature parameter. Check its shape here; R2 verifies the signature and expiry.
        if (target.Scheme != Uri.UriSchemeHttps || !target.IsDefaultPort || target.Fragment.Length != 0 ||
            !Regex.IsMatch(target.IdnHost, @"\A[0-9a-f]{32}\.r2\.cloudflarestorage\.com\z") ||
            !Regex.IsMatch(target.AbsolutePath, @"\A/[^/]+/[^/]+(?:/[^/]+)*\z") || target.Query.Length < 2) return false;
        var fields = target.Query[1..].Split('&');
        return fields.Length == 6 && fields.Contains("X-Amz-Algorithm=AWS4-HMAC-SHA256") &&
               fields.Contains("X-Amz-SignedHeaders=host") &&
               fields.Any(s => Regex.IsMatch(s, @"\AX-Amz-Date=[0-9]{8}T[0-9]{6}Z\z")) &&
               fields.Any(s => Regex.IsMatch(s, @"\AX-Amz-Credential=[A-Za-z0-9]+%2F[0-9]{8}%2F[A-Za-z0-9-]+%2Fs3%2Faws4_request\z")) &&
               fields.Any(s => s.StartsWith("X-Amz-Expires=", StringComparison.Ordinal) &&
                               int.TryParse(s.AsSpan("X-Amz-Expires=".Length), out int seconds) && seconds is > 0 and <= 604800) &&
               fields.Any(s => Regex.IsMatch(s, @"\AX-Amz-Signature=[0-9a-f]{64}\z"));
    }
}
