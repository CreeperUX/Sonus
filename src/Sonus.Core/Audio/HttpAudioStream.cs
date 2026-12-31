using System.Net;
using System.Net.Http.Headers;

namespace Sonus.Core.Audio;

/// <summary>
/// Read-only stream over an HTTP audio endpoint designed for both resilient sequential playback and fast
/// HTTP Range seeking:
/// - Retries initial <see cref="OpenAsync"/> on transient network/5xx errors (up to 3 attempts) so brief Wi-Fi
///   roaming blips do not immediately fail and skip tracks.
/// - Captures strong <c>ETag</c> headers and sends <c>If-Range</c> on every subsequent Range request so the server
///   never splices bytes across different representations (e.g. original file -> newly generated rendition).
/// - Keeps the first 128 KB pinned in memory for zero-RTT magic-byte sniffing, FLAC STREAMINFO/SEEKTABLE reads,
///   and Ogg header reads (including non-seekable chunked live transcodes).
/// - Once sequential reading crosses past the initial prefix (or after a seek/promotion), runs a background
///   1 MB compressed read-ahead ring buffer so brief Wi-Fi drops are absorbed far beyond the 2 s PCM ring.
/// - Uses bounded Range blocks (64 KB lossy / 128 KB lossless) cached in an LRU during <see cref="ProbeMode"/>
///   and tail granule peeks.
/// - Reading from the mirror, reconnects there the same way with a fresh link (<see cref="RetryMirror"/>), and leaves
///   it for the home server only when that does not help.
/// - Enforces per-read I/O timeouts and reconnects across 6 attempts (~10.2 s total backoff) on mid-stream drops,
///   while <see cref="AbortActiveStream"/> cancels an in-flight read immediately (0 ms delay, 0 old-offset retries)
///   for snappy seeking.
/// </summary>
public sealed class HttpAudioStream : Stream
{
    /// <summary>Dedicated HTTP client with AutomaticDecompression disabled so byte offsets match Range headers.</summary>
    public static readonly HttpClient SharedClient = new(new SocketsHttpHandler
    {
        PooledConnectionLifetime = TimeSpan.FromMinutes(5),
        ConnectTimeout = TimeSpan.FromSeconds(10),
        AutomaticDecompression = DecompressionMethods.None,
        AllowAutoRedirect = false,
        MaxConnectionsPerServer = 16,
    })
    {
        Timeout = Timeout.InfiniteTimeSpan, // controlled per-operation via linked timeout CancellationToken
    };

    private const int HeaderCacheCapacity = 128 * 1024;
    private const int InitialProbeBytes = 64 * 1024;
    private const int PrefetchBufferCapacity = 4 * 1024 * 1024; // 4 MB compressed read-ahead (~8.5 s at 24/96, ~4.3 s at 24/192)
    private const int MaxProbeCachedBlocks = 16;
    private const int MaxDiscardSkipBytes = 256 * 1024;
    private const int MaxOpenAttempts = 4; // 3 retries: 500 + 1500 + 3000 ms = 5.0 s total backoff
    private const int MaxRetryAttempts = 6; // 5 retries: 200 + 500 + 1500 + 3000 + 5000 ms = 10.2 s total backoff
    private const int MaxMirrorAttempts = 4; // 3 retries (at once, then 200 + 500 ms) before the home server takes over
    private static readonly TimeSpan MirrorAnswer = TimeSpan.FromSeconds(8);
    private static readonly TimeSpan MirrorReconnect = TimeSpan.FromSeconds(4); // and never past MirrorPatience

    /// <summary>Default per-request / per-read I/O timeout (prevents infinite hangs on silent half-open TCP drops).</summary>
    public static readonly TimeSpan DefaultReadTimeout = TimeSpan.FromSeconds(15);

    /// <summary>
    /// Returns true when <paramref name="ex"/> represents a network/transport outage (offline, DNS/connect failure,
    /// read timeout, broken socket, 502/503/504 gateway outage, or Range transport mismatch) rather than a
    /// track-specific HTTP refusal (404 Not Found, 410 Gone, 403 Forbidden, 500 Internal Server Error) or corrupt data.
    /// </summary>
    public static bool IsNetworkTransportError(Exception ex) => ex switch
    {
        TimeoutException => true,
        HttpRangeNotHonoredException => true,
        HttpRequestException hre => hre.StatusCode is null
            or HttpStatusCode.RequestTimeout
            or HttpStatusCode.BadGateway
            or HttpStatusCode.ServiceUnavailable
            or HttpStatusCode.GatewayTimeout,
        IOException and not EndOfStreamException => true,
        _ => false,
    };

    private readonly MediaRequest _request;
    private readonly EntityTagHeaderValue? _etag;
    private readonly CancellationTokenSource _cts = new();
    private CancellationTokenSource _abortCts = new();
    private readonly object _stateLock = new();

    private readonly byte[] _headerPrefix;
    private int _headerPrefixLen;

    // Small LRU cache for bounded probe reads (bisection & tail scans)
    private readonly Dictionary<long, byte[]> _probeCache = new();
    private readonly LinkedList<long> _probeLru = new();
    private readonly Dictionary<long, LinkedListNode<long>> _probeLruNodes = new();

    // Pending initial live response (kept idle until sequential reads move past the pinned prefix)
    private HttpResponseMessage? _pendingResponse;
    private Stream? _pendingStream;
    private long _pendingStreamPos;

    // Active background 1 MB compressed read-ahead session
    private PrefetchSession? _activeSession;
    private bool _activeStreamEnded;

    private long _length;
    private long _position;
    private readonly bool _acceptsRanges;
    private int _probeBlockSize;
    private long _totalHttpRequests;
    private long _totalBytesFetched;
    private int _reconnectCount;
    private long _mirrorLostAt;
    private bool _mirrorLost;
    private volatile bool _seekAbortRequested;
    private bool _disposed;

    public StreamMetadata Metadata { get; }
    public bool IsMirror => _request.IsMirror;
    public bool AcceptsRanges => _acceptsRanges;
    public long TotalHttpRequests => Interlocked.Read(ref _totalHttpRequests);
    public long TotalBytesFetched => Interlocked.Read(ref _totalBytesFetched);
    public int ReconnectCount => Volatile.Read(ref _reconnectCount);
    public Action<string>? OnDiagnostic { get; set; }

    /// <summary>Per-request / per-read I/O timeout (defaults to <see cref="DefaultReadTimeout"/>).</summary>
    public TimeSpan IoTimeout { get; set; } = DefaultReadTimeout;

    /// <summary>
    /// How long to try the mirror again, once its connection is known to be lost, before the home server takes over: tries
    /// that hang included. (One that is open but silent is known to be lost after <see cref="IoTimeout"/>.)
    /// </summary>
    internal TimeSpan MirrorPatience { get; set; } = TimeSpan.FromSeconds(6);

    /// <summary>
    /// When true, reads outside the header cache fetch bounded blocks (<see cref="ProbeBlockSize"/>) into an LRU
    /// cache instead of opening a streaming open-ended response. Used by decoders during bisection and tail scans.
    /// </summary>
    public bool ProbeMode { get; set; }

    /// <summary>Block size for bounded probe requests (64 KB for lossy formats, 128 KB for lossless).</summary>
    public int ProbeBlockSize
    {
        get => _probeBlockSize;
        set => _probeBlockSize = Math.Clamp(value, 16 * 1024, 256 * 1024);
    }

    /// <summary>Bytes currently buffered ahead in the background compressed read-ahead ring (diagnostic/test helper).</summary>
    public int BufferedAheadBytes
    {
        get
        {
            lock (_stateLock) return _activeSession?.BufferedBytes ?? 0;
        }
    }

    private HttpAudioStream(
        MediaRequest request,
        StreamMetadata metadata,
        EntityTagHeaderValue? strongEtag,
        byte[] headerPrefix,
        int headerPrefixLen,
        HttpResponseMessage? liveResponse,
        Stream? liveStream,
        long liveStreamPos,
        int probeBlockSize,
        TimeSpan readTimeout)
    {
        _request = request;
        Metadata = metadata;
        _etag = strongEtag;
        _length = metadata.TotalBytes;
        _acceptsRanges = metadata.AcceptsRanges;
        _headerPrefix = headerPrefix;
        _headerPrefixLen = headerPrefixLen;
        _pendingResponse = liveResponse;
        _pendingStream = liveStream;
        _pendingStreamPos = liveStreamPos;
        _probeBlockSize = probeBlockSize;
        IoTimeout = readTimeout;
        _totalHttpRequests = 1;
        _totalBytesFetched = headerPrefixLen;
    }

    /// <summary>
    /// Opens the audio stream in a single round-trip, retrying up to 3 times on transient network or 5xx errors.
    /// When <paramref name="initialProbeOnly"/> is true (used when starting mid-song, e.g. takeover, or preloading
    /// the next song), requests only the first 64 KB so we parse headers/SEEKTABLE without downloading audio before
    /// the target seek offset or holding an extra idle TCP socket.
    /// </summary>
    public static async Task<HttpAudioStream> OpenAsync(
        HttpClient http,
        Uri uri,
        bool initialProbeOnly = false,
        int probeBlockSize = 128 * 1024,
        CancellationToken ct = default,
        TimeSpan? readTimeout = null,
        MediaMirror? mirror = null)
    {
        TimeSpan ioTimeout = readTimeout ?? DefaultReadTimeout;
        mirror ??= new MediaMirror();

        for (int attempt = 0; ; attempt++)
        {
            ct.ThrowIfCancellationRequested();
            var request = new MediaRequest(http, uri, HttpMethod.Get, mirror);
            try
            {
                return await OpenOnceAsync(request, initialProbeOnly, probeBlockSize, ct, ioTimeout).ConfigureAwait(false);
            }
            catch (Exception ex) when (request.IsMirror && !ct.IsCancellationRequested && ex is not OutOfMemoryException)
            {
                // No bytes handed out yet. Restart once, including the prefix, on the authenticated origin.
                mirror.FallBack();
            }
            catch (OperationCanceledException) when (ct.IsCancellationRequested)
            {
                throw;
            }
            catch (NonRetryableOpenException ex)
            {
                throw ex.InnerException!;
            }
            catch (Exception ex) when (!mirror.OriginOnly && attempt < MaxOpenAttempts - 1 && (ex is IOException or HttpRequestException))
            {
                int delayMs = attempt switch { 0 => 500, 1 => 1500, _ => 3000 };
                await Task.Delay(delayMs, ct).ConfigureAwait(false);
            }
        }
    }

    private sealed class NonRetryableOpenException(Exception inner) : Exception(inner.Message, inner);

    private static async Task<HttpAudioStream> OpenOnceAsync(
        MediaRequest request,
        bool initialProbeOnly,
        int probeBlockSize,
        CancellationToken ct,
        TimeSpan ioTimeout)
    {
        var range = initialProbeOnly
            ? new RangeHeaderValue(0, InitialProbeBytes - 1)
            : new RangeHeaderValue(0, null);

        HttpResponseMessage resp;
        using (var sendCts = CreateLinkedTimeout(ct, ioTimeout))
        {
            try
            {
                resp = await request.SendAsync(range, null, sendCts.Token).ConfigureAwait(false);
            }
            catch (OperationCanceledException) when (!ct.IsCancellationRequested)
            {
                throw new IOException($"HTTP audio open timed out after {ioTimeout.TotalSeconds:0.0} s.");
            }
        }

        try
        {
            if (resp.StatusCode == HttpStatusCode.RequestedRangeNotSatisfiable && initialProbeOnly)
            {
                resp.Dispose();
                using var retryCts = CreateLinkedTimeout(ct, ioTimeout);
                try
                {
                    resp = await request.SendAsync(null, null, retryCts.Token).ConfigureAwait(false);
                }
                catch (OperationCanceledException) when (!ct.IsCancellationRequested)
                {
                    throw new IOException($"HTTP audio open timed out after {ioTimeout.TotalSeconds:0.0} s.");
                }
            }

            if (!resp.IsSuccessStatusCode)
            {
                int code = (int)resp.StatusCode;
                var httpEx = new HttpRequestException($"Response status code does not indicate success: {code} ({resp.ReasonPhrase}).", null, resp.StatusCode);
                if (code is >= 400 and < 500 && code != 408 && code != 429)
                    throw new NonRetryableOpenException(httpEx);
                throw httpEx;
            }

            string? contentType = resp.Content.Headers.ContentType?.MediaType;
            // Subsonic servers sometimes return HTTP 200 with application/json or text/xml on stream errors
            if (contentType is not null &&
                (contentType.Contains("json", StringComparison.OrdinalIgnoreCase) ||
                 contentType.Contains("xml", StringComparison.OrdinalIgnoreCase) ||
                 contentType.StartsWith("text/", StringComparison.OrdinalIgnoreCase)))
            {
                if (request.IsMirror) throw new InvalidDataException("Invalid mirror audio type.");
                using var bodyCts = CreateLinkedTimeout(ct, ioTimeout);
                string body = await resp.Content.ReadAsStringAsync(bodyCts.Token).ConfigureAwait(false);
                throw new NonRetryableOpenException(
                    new HttpRequestException($"Server returned {contentType} instead of audio: {Truncate(body, 160)}", null, resp.StatusCode));
            }

            // R2 only serves seekable originals. A 200 may omit Accept-Ranges; require an exact 206
            // and a strong validator on any subsequent byte request before trusting the new bytes.
            bool acceptsRanges = request.IsMirror || resp.StatusCode == HttpStatusCode.PartialContent ||
                                 resp.Headers.AcceptRanges.Any(v => v.Equals("bytes", StringComparison.OrdinalIgnoreCase));

            long totalLength;
            if (resp.StatusCode == HttpStatusCode.PartialContent)
                totalLength = resp.Content.Headers.ContentRange?.Length ?? -1;
            else
                totalLength = resp.Content.Headers.ContentLength ?? -1;

            if (request.IsMirror)
            {
                if (totalLength <= 0) throw new IOException("Mirror audio has no usable length.");
                if (resp.StatusCode == HttpStatusCode.PartialContent)
                    ValidateRange(resp, 0, range.Ranges.First().To, totalLength);
            }
            EntityTagHeaderValue? rawEtag = resp.Headers.ETag;
            EntityTagHeaderValue? strongEtag = rawEtag is { IsWeak: false } ? rawEtag : null;

            var meta = new StreamMetadata(
                ContentType: contentType,
                TotalBytes: totalLength,
                AcceptsRanges: acceptsRanges,
                // (a server that does not say what it sends us to only sends us to originals)
                Quality: Say("X-Sonus-Quality") ?? (request.IsMirror ? "original" : null),
                Format: Say("X-Sonus-Format"),
                SampleRate: Number(Say("X-Sonus-Sample-Rate")),
                BitDepth: Number(Say("X-Sonus-Bit-Depth")),
                BitRate: Number(Say("X-Sonus-Bit-Rate")),
                ETag: rawEtag?.ToString());

            string? Say(string name) => request.IsMirror ? request.Said(name) : Header(resp, name);

            byte[] headerBuf = new byte[HeaderCacheCapacity];
            int headerLen = 0;

            if (initialProbeOnly && resp.StatusCode == HttpStatusCode.PartialContent)
            {
                await using var s = await resp.Content.ReadAsStreamAsync(ct).ConfigureAwait(false);
                while (headerLen < headerBuf.Length)
                {
                    using var readCts = CreateLinkedTimeout(ct, ioTimeout);
                    int n;
                    try
                    {
                        n = await s.ReadAsync(headerBuf.AsMemory(headerLen, headerBuf.Length - headerLen), readCts.Token).ConfigureAwait(false);
                    }
                    catch (OperationCanceledException) when (!ct.IsCancellationRequested)
                    {
                        throw new IOException($"HTTP audio header probe timed out after {ioTimeout.TotalSeconds:0.0} s.");
                    }
                    if (n == 0) break;
                    headerLen += n;
                }
                if (request.IsMirror && headerLen != Math.Min(totalLength, InitialProbeBytes))
                    throw new IOException("Incomplete mirror prefix.");
                resp.Dispose();
                if (totalLength < 0) totalLength = headerLen;
                meta = meta with { TotalBytes = totalLength };
                return new HttpAudioStream(request, meta, strongEtag, headerBuf, headerLen, null, null, 0, probeBlockSize, ioTimeout);
            }
            else
            {
                // Keep the streaming response open, pre-filling only the initial 64 KB sniff slice so format detection
                // and header parsing need zero extra requests and quick skips / immediate seeks waste no bandwidth.
                var liveStream = await resp.Content.ReadAsStreamAsync(ct).ConfigureAwait(false);
                int targetPrefill = Math.Min(InitialProbeBytes, headerBuf.Length);
                if (totalLength >= 0 && totalLength < targetPrefill) targetPrefill = (int)totalLength;
                while (headerLen < targetPrefill)
                {
                    using var readCts = CreateLinkedTimeout(ct, ioTimeout);
                    int n;
                    try
                    {
                        n = await liveStream.ReadAsync(headerBuf.AsMemory(headerLen, targetPrefill - headerLen), readCts.Token).ConfigureAwait(false);
                    }
                    catch (OperationCanceledException) when (!ct.IsCancellationRequested)
                    {
                        await liveStream.DisposeAsync().ConfigureAwait(false);
                        throw new IOException($"HTTP audio initial read timed out after {ioTimeout.TotalSeconds:0.0} s.");
                    }
                    if (n == 0)
                    {
                        if (request.IsMirror) throw new IOException("Incomplete mirror prefix.");
                        if (totalLength < 0) totalLength = headerLen;
                        await liveStream.DisposeAsync().ConfigureAwait(false);
                        resp.Dispose();
                        meta = meta with { TotalBytes = totalLength };
                        return new HttpAudioStream(request, meta, strongEtag, headerBuf, headerLen, null, null, 0, probeBlockSize, ioTimeout);
                    }
                    headerLen += n;
                }
                return new HttpAudioStream(request, meta, strongEtag, headerBuf, headerLen, resp, liveStream, headerLen, probeBlockSize, ioTimeout);
            }
        }
        catch
        {
            resp.Dispose();
            throw;
        }
    }

    private static CancellationTokenSource CreateLinkedTimeout(CancellationToken outer, TimeSpan timeout)
    {
        var linked = CancellationTokenSource.CreateLinkedTokenSource(outer);
        if (timeout > TimeSpan.Zero && timeout != Timeout.InfiniteTimeSpan)
            linked.CancelAfter(timeout);
        return linked;
    }

    private CancellationTokenSource CreateIoTimeout()
    {
        CancellationToken abortToken;
        lock (_stateLock) abortToken = _abortCts.Token;
        var linked = CancellationTokenSource.CreateLinkedTokenSource(_cts.Token, abortToken);
        if (IoTimeout > TimeSpan.Zero && IoTimeout != Timeout.InfiniteTimeSpan)
            linked.CancelAfter(IoTimeout);
        return linked;
    }

    private static string? Header(HttpResponseMessage resp, string name) =>
        resp.Headers.TryGetValues(name, out var vals) ? vals.FirstOrDefault() : null;

    private static int? Number(string? text) =>
        int.TryParse(text, System.Globalization.CultureInfo.InvariantCulture, out int v) ? v : null;

    private static string Truncate(string s, int max) => s.Length <= max ? s : s[..max] + "...";

    private void AddFetchedBytes(long count) => Interlocked.Add(ref _totalBytesFetched, count);

    private void ExtendHeaderPrefix(long streamOffset, ReadOnlySpan<byte> data)
    {
        lock (_stateLock)
        {
            if (streamOffset < HeaderCacheCapacity && streamOffset == _headerPrefixLen)
            {
                int copyHdr = Math.Min(data.Length, HeaderCacheCapacity - _headerPrefixLen);
                if (copyHdr > 0)
                {
                    data[..copyHdr].CopyTo(_headerPrefix.AsSpan(_headerPrefixLen, copyHdr));
                    _headerPrefixLen += copyHdr;
                }
            }
        }
    }

    public override bool CanRead => true;
    public override bool CanSeek => _acceptsRanges && _length >= 0;
    public override bool CanWrite => false;
    public override long Length => _length;

    public override long Position
    {
        get => _position;
        set => Seek(value, SeekOrigin.Begin);
    }

    /// <summary>
    /// Immediately aborts any in-flight HTTP transfer or read-ahead pump without disposing the stream permanently
    /// (used before an urgent seek so blocked reads unwind in &lt;1 ms with zero retry backoff or old-offset reconnect).
    /// Call <see cref="ClearSeekAbort"/> right before executing the seek.
    /// </summary>
    public void AbortActiveStream()
    {
        lock (_stateLock)
        {
            _seekAbortRequested = true;
            try { _abortCts.Cancel(); } catch (ObjectDisposedException) { }
            CloseActiveStreamLocked();
        }
    }

    /// <summary>Re-arms I/O after a seek abort so the seek and subsequent reads proceed normally.</summary>
    public void ClearSeekAbort()
    {
        lock (_stateLock)
        {
            _seekAbortRequested = false;
            _mirrorLost = false; // what was waited for is not wanted any more
            if (_abortCts.IsCancellationRequested && !_disposed)
            {
                _abortCts.Dispose();
                _abortCts = new CancellationTokenSource();
            }
        }
    }

    /// <summary>
    /// Opens the sequential streaming connection + 1 MB background read-ahead right after the cached prefix when a
    /// preloaded track (opened with <c>initialProbeOnly: true</c>) is promoted to active playback.
    /// </summary>
    public void PromoteToStreaming()
    {
        if (_disposed || _cts.IsCancellationRequested || !_acceptsRanges) return;
        lock (_stateLock)
        {
            if (_activeSession is not null || _pendingStream is not null) return;
        }
        if (_length >= 0 && _headerPrefixLen >= _length) return;
        long savedPos = _position;
        try
        {
            _position = _headerPrefixLen;
            for (int attempt = 0; ; attempt++)
            {
                try
                {
                    EnsureActiveSessionAtPosition();
                    break;
                }
                catch (Exception ex) when (MirrorFailure(ex)) { RetryMirror(ex, attempt); }
            }
        }
        finally
        {
            _position = savedPos;
        }
    }

    /// <summary>Cancels all ongoing and future I/O immediately so a blocked read thread exits without waiting.</summary>
    public void Cancel()
    {
        try { _cts.Cancel(); } catch (ObjectDisposedException) { }
        lock (_stateLock) CloseActiveStreamLocked();
    }

    public override long Seek(long offset, SeekOrigin origin)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        long target = origin switch
        {
            SeekOrigin.Begin => offset,
            SeekOrigin.Current => _position + offset,
            SeekOrigin.End => _length >= 0 ? _length + offset : throw new NotSupportedException("Cannot seek from End when length is unknown."),
            _ => throw new ArgumentOutOfRangeException(nameof(origin)),
        };
        if (target < 0) target = 0;
        if (_length >= 0 && target > _length) target = _length;

        // Allow rewinding within the buffered header prefix even on non-seekable chunked streams
        // (needed so AudioDecoderFactory can sniff magic bytes and rewind to 0 before constructing the decoder).
        if (!CanSeek && target > _headerPrefixLen)
            throw new NotSupportedException("Stream does not support HTTP Range seeking.");

        _position = target;
        return _position;
    }

    public override int Read(byte[] buffer, int offset, int count) => Read(buffer.AsSpan(offset, count));

    public override int Read(Span<byte> buffer)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        _cts.Token.ThrowIfCancellationRequested();
        if (_seekAbortRequested) throw new IOException("HTTP read aborted for seek.");
        if (buffer.IsEmpty) return 0;
        if (_length >= 0 && _position >= _length) return 0;

        // 1. Serve from pinned header prefix cache whenever possible
        int hdrLen;
        lock (_stateLock) hdrLen = _headerPrefixLen;
        if (_position < hdrLen)
        {
            int avail = hdrLen - (int)_position;
            int take = Math.Min(buffer.Length, avail);
            _headerPrefix.AsSpan((int)_position, take).CopyTo(buffer[..take]);
            _position += take;
            return take;
        }

        // 2. Bounded probe mode (bisection, Ogg tail granule scan, MP3 frame resync)
        bool hasActiveAtPos;
        lock (_stateLock)
        {
            hasActiveAtPos = (_activeSession is not null && _activeSession.CoversOrMatches(_position)) ||
                             (_pendingStream is not null && _pendingStreamPos == _position);
        }
        bool isTailPeek = _acceptsRanges && _length > 256 * 1024 && _position >= _length - 65536 && !hasActiveAtPos;
        if ((ProbeMode || isTailPeek) && _acceptsRanges)
        {
            return ReadFromProbeCache(buffer);
        }

        // 3. Sequential streaming mode backed by the 1 MB background compressed read-ahead ring
        return ReadFromStreamingResponse(buffer);
    }

    private int ReadFromProbeCache(Span<byte> buffer)
    {
        int bs = _probeBlockSize;
        long blockIndex = _position / bs;
        int inBlock = (int)(_position % bs);
        byte[] block = GetOrFetchProbeBlock(blockIndex, bs);
        if (inBlock >= block.Length) return 0;
        int take = Math.Min(buffer.Length, block.Length - inBlock);
        block.AsSpan(inBlock, take).CopyTo(buffer[..take]);
        _position += take;
        return take;
    }

    private byte[] GetOrFetchProbeBlock(long blockIndex, int bs)
    {
        lock (_stateLock)
        {
            if (_probeCache.TryGetValue(blockIndex, out var hit))
            {
                TouchProbeLruLocked(blockIndex);
                return hit;
            }
        }

        long start = blockIndex * bs;
        if (_length >= 0 && start >= _length) return [];
        long end = _length >= 0 ? Math.Min(_length - 1, start + bs - 1) : start + bs - 1;

        Exception? lastErr = null;
        for (int attempt = 0; attempt < MaxRetryAttempts; attempt++)
        {
            _cts.Token.ThrowIfCancellationRequested();
            if (_seekAbortRequested) throw new IOException("HTTP range probe aborted for seek.");
            try
            {
                HttpResponseMessage resp;
                using (var sendCts = CreateIoTimeout())
                {
                    try
                    {
                        resp = SendRangeAsync(start, end, sendCts.Token)
                            .ConfigureAwait(false).GetAwaiter().GetResult();
                    }
                    catch (OperationCanceledException) when (!_cts.IsCancellationRequested)
                    {
                        if (_seekAbortRequested) throw new IOException("HTTP range probe aborted for seek.");
                        throw new IOException($"HTTP range probe timed out at {start}-{end}.");
                    }
                }

                using (resp)
                {
                    if (resp.StatusCode == HttpStatusCode.RequestedRangeNotSatisfiable) return [];
                    resp.EnsureSuccessStatusCode();

                    // Validate that the server actually honoured our Range + If-Range headers
                    if (resp.StatusCode == HttpStatusCode.PartialContent)
                    {
                        long? from = resp.Content.Headers.ContentRange?.From;
                        if (from is not null && from.Value != start)
                            throw new IOException($"Server returned Content-Range starting at {from.Value} instead of {start}.");
                    }
                    else if (start > 0)
                    {
                        throw new HttpRangeNotHonoredException($"Server ignored Range header on probe {start}-{end} (returned {(int)resp.StatusCode}).");
                    }

                    using var s = resp.Content.ReadAsStreamAsync(_cts.Token).ConfigureAwait(false).GetAwaiter().GetResult();
                    int expected = (int)(end - start + 1);
                    byte[] data = new byte[expected];
                    int got = 0;
                    while (got < expected)
                    {
                        using var readCts = CreateIoTimeout();
                        int n;
                        try
                        {
                            n = s.ReadAsync(data.AsMemory(got, expected - got), readCts.Token).AsTask()
                                .ConfigureAwait(false).GetAwaiter().GetResult();
                        }
                        catch (OperationCanceledException) when (!_cts.IsCancellationRequested)
                        {
                            if (_seekAbortRequested) throw new IOException("HTTP range probe aborted for seek.");
                            throw new IOException($"HTTP range probe read timed out at {start + got}.");
                        }
                        if (n == 0) break;
                        got += n;
                    }
                    if (got < expected && _request.IsMirror) throw new IOException("Incomplete mirror probe.");
                    if (got < expected) Array.Resize(ref data, got);

                    lock (_stateLock)
                    {
                        Interlocked.Increment(ref _totalHttpRequests);
                        AddFetchedBytes(data.Length);
                        PutProbeBlockLocked(blockIndex, data);
                    }
                    return data;
                }
            }
            catch (OperationCanceledException) when (_cts.IsCancellationRequested) { throw; }
            catch (Exception ex) when (MirrorFailure(ex)) { RetryMirror(ex, attempt); }
            catch (StreamRepresentationChangedException) { throw; }
            catch (HttpRangeNotHonoredException) { throw; }
            catch (NotSupportedException) { throw; }
            catch (IOException) when (_seekAbortRequested) { throw; }
            catch (Exception ex) when (attempt < MaxRetryAttempts - 1)
            {
                lastErr = ex;
                Interlocked.Increment(ref _reconnectCount);
                OnDiagnostic?.Invoke($"HTTP range probe retry {attempt + 1} at {start}-{end}: {ex.Message}");
                WaitRetryDelay(attempt);
            }
        }
        throw new IOException($"HTTP range probe failed at {start}-{end}: {lastErr?.Message}", lastErr);
    }

    private int ReadFromStreamingResponse(Span<byte> buffer)
    {
        Exception? lastErr = null;

        for (int attempt = 0; attempt < MaxRetryAttempts; attempt++)
        {
            _cts.Token.ThrowIfCancellationRequested();
            if (_seekAbortRequested) throw new IOException("HTTP stream read aborted for seek.");
            try
            {
                var session = EnsureActiveSessionAtPosition();
                if (session is null) return 0; // true EOF

                int n = session.Read(buffer, _position);
                if (n > 0)
                {
                    long posBefore = _position;
                    _position += n;
                    ExtendHeaderPrefix(posBefore, buffer[..n]);
                    return n;
                }

                // Session hit EOF: close it and verify whether we truly reached _length
                lock (_stateLock)
                {
                    if (ReferenceEquals(_activeSession, session))
                    {
                        CloseActiveStreamLocked();
                        _activeStreamEnded = true;
                    }
                }
                if (_length < 0 || _position >= _length) return 0; // true EOF

                if (_request.IsMirror) throw new IOException("Mirror stream ended early.");
                // Premature EOF on a known-length Range-capable stream -> reconnect!
                if (!_acceptsRanges) return 0;
                if (_seekAbortRequested) throw new IOException("HTTP stream read aborted for seek.");
                Interlocked.Increment(ref _reconnectCount);
                OnDiagnostic?.Invoke($"HTTP stream ended early at {_position}/{_length}, reconnecting (attempt {attempt + 1})");
                WaitRetryDelay(attempt);
            }
            catch (OperationCanceledException) when (_cts.IsCancellationRequested) { throw; }
            catch (Exception ex) when (MirrorFailure(ex)) { RetryMirror(ex, attempt); }
            catch (StreamRepresentationChangedException) { throw; }
            catch (HttpRangeNotHonoredException) { throw; }
            catch (NotSupportedException) { throw; }
            catch (IOException) when (_seekAbortRequested) { throw; }
            catch (Exception ex) when (attempt < MaxRetryAttempts - 1 && _acceptsRanges)
            {
                if (_seekAbortRequested) throw new IOException("HTTP stream read aborted for seek.");
                lastErr = ex;
                lock (_stateLock) CloseActiveStreamLocked();
                Interlocked.Increment(ref _reconnectCount);
                OnDiagnostic?.Invoke($"HTTP stream interrupted at {_position} ({ex.Message}), reconnecting (attempt {attempt + 1})");
                WaitRetryDelay(attempt);
            }
        }
        throw new IOException($"HTTP audio stream failed at {_position}: {lastErr?.Message}", lastErr);
    }

    private PrefetchSession? EnsureActiveSessionAtPosition()
    {
        // 1. Check if an active background prefetch session already matches _position (or can skip forward <= 32 KB)
        PrefetchSession? current;
        HttpResponseMessage? pendingResp = null;
        Stream? pendingStream = null;
        long pendingPos = 0;
        CancellationToken abortToken;
        lock (_stateLock)
        {
            current = _activeSession;
            abortToken = _abortCts.Token;
            if (current is null && _pendingStream is not null &&
                (_pendingStreamPos == _position || (_position > _pendingStreamPos && _position - _pendingStreamPos <= 32 * 1024)))
            {
                pendingResp = _pendingResponse;
                pendingStream = _pendingStream;
                pendingPos = _pendingStreamPos;
                _pendingResponse = null;
                _pendingStream = null;
            }
        }

        if (pendingResp is not null && pendingStream is not null)
        {
            // Promote the idle initial HTTP response into an active 1 MB background prefetch session
            var promoted = new PrefetchSession(this, pendingResp, pendingStream, pendingPos, _cts.Token, abortToken);
            lock (_stateLock)
            {
                if (_disposed || _cts.IsCancellationRequested || _seekAbortRequested)
                {
                    promoted.Dispose();
                    _cts.Token.ThrowIfCancellationRequested();
                    throw new IOException("HTTP stream read aborted for seek.");
                }
                _activeSession = promoted;
                _activeStreamEnded = false;
            }
            if (promoted.TryAdvanceTo(_position, maxSkipBytes: 32 * 1024))
                return promoted;
            current = promoted;
        }

        if (current is not null)
        {
            if (current.TryAdvanceTo(_position, maxSkipBytes: 32 * 1024))
                return current;
        }

        if (!_acceptsRanges)
        {
            if (_activeStreamEnded) return null;
            if (current is null) return null;
            throw new NotSupportedException("Cannot reposition a non-Range HTTP stream.");
        }

        if (_length >= 0 && _position >= _length)
        {
            lock (_stateLock) CloseActiveStreamLocked();
            return null;
        }

        lock (_stateLock)
        {
            CloseActiveStreamLocked();
            abortToken = _abortCts.Token;
        }

        HttpResponseMessage resp;
        using (var sendCts = CreateIoTimeout())
        {
            try
            {
                resp = SendRangeAsync(_position, null, sendCts.Token)
                    .ConfigureAwait(false).GetAwaiter().GetResult();
            }
            catch (OperationCanceledException) when (!_cts.IsCancellationRequested)
            {
                if (_seekAbortRequested) throw new IOException("HTTP reconnect aborted for seek.");
                throw new IOException($"HTTP reconnect timed out at {_position}.");
            }
        }

        try
        {
            if (resp.StatusCode == HttpStatusCode.RequestedRangeNotSatisfiable)
            {
                resp.Dispose();
                return null;
            }
            resp.EnsureSuccessStatusCode();

            long startOffset = resp.StatusCode == HttpStatusCode.PartialContent
                ? resp.Content.Headers.ContentRange?.From ?? _position
                : 0;

            var stream = resp.Content.ReadAsStreamAsync(_cts.Token).ConfigureAwait(false).GetAwaiter().GetResult();

            if (startOffset > _position)
            {
                stream.Dispose();
                throw new IOException($"Server returned Content-Range starting at {startOffset} past requested {_position}.");
            }

            if (startOffset < _position)
            {
                long skipRemaining = _position - startOffset;
                if (skipRemaining > MaxDiscardSkipBytes)
                {
                    stream.Dispose();
                    throw new HttpRangeNotHonoredException(
                        $"Server ignored Range header at offset {_position} (returned offset {startOffset}; discard limit is {MaxDiscardSkipBytes} bytes).");
                }

                byte[] discard = new byte[16384];
                while (skipRemaining > 0)
                {
                    using var readCts = CreateIoTimeout();
                    int n;
                    try
                    {
                        n = stream.ReadAsync(discard.AsMemory(0, (int)Math.Min(discard.Length, skipRemaining)), readCts.Token)
                            .AsTask().ConfigureAwait(false).GetAwaiter().GetResult();
                    }
                    catch (OperationCanceledException) when (!_cts.IsCancellationRequested)
                    {
                        stream.Dispose();
                        if (_seekAbortRequested) throw new IOException("HTTP stream skip aborted for seek.");
                        throw new IOException($"HTTP stream skip timed out at {startOffset}.");
                    }
                    if (n == 0) break;
                    skipRemaining -= n;
                }
            }

            var session = new PrefetchSession(this, resp, stream, _position, _cts.Token, abortToken);
            lock (_stateLock)
            {
                if (_disposed || _cts.IsCancellationRequested || _seekAbortRequested)
                {
                    session.Dispose();
                    _cts.Token.ThrowIfCancellationRequested();
                    throw new IOException("HTTP reconnect aborted for seek.");
                }
                _activeSession = session;
                _activeStreamEnded = false;
                Interlocked.Increment(ref _totalHttpRequests);
            }
            return session;
        }
        catch
        {
            resp.Dispose();
            throw;
        }
    }

    private bool MirrorFailure(Exception ex) => _request.IsMirror && !_seekAbortRequested &&
        !_cts.IsCancellationRequested && ex is not OutOfMemoryException;

    /// <summary>
    /// A connection to the mirror was lost. The bucket, and whatever is on the way to it, closes one that stands still
    /// (paused, or the read-ahead full), so it is opened again where it stopped, on a fresh link: every reconnect checks
    /// the object's strong ETag, its length and the exact range before a byte is used. Throws when that is not the way
    /// on: <see cref="StreamRepresentationChangedException"/> for the home server to take over, or, when the server does
    /// not answer either, the network's own failure (the mirror stays allowed for when it is back).
    /// </summary>
    private void RetryMirror(Exception ex, int attempt)
    {
        if (attempt == 0) _mirrorLostAt = Environment.TickCount64;
        _mirrorLost = true;
        bool lost = ex is HttpRequestException or OperationCanceledException ||
                    (ex is IOException and not (StreamRepresentationChangedException or HttpRangeNotHonoredException));
        if (lost && _request.OriginLost)
        {
            if (attempt >= MaxRetryAttempts - 1) throw new IOException($"HTTP audio stream lost at {_position}: no connection.");
        }
        else if (!lost || attempt >= MaxMirrorAttempts - 1 ||
                 Environment.TickCount64 - _mirrorLostAt >= MirrorPatience.TotalMilliseconds)
        {
            OnDiagnostic?.Invoke($"mirror given up at {_position}/{_length} ({Describe(ex)}, attempt {attempt + 1}), the home server takes over");
            throw _request.MirrorFailed();
        }
        lock (_stateLock) CloseActiveStreamLocked();
        Interlocked.Increment(ref _reconnectCount);
        OnDiagnostic?.Invoke($"mirror connection lost at {_position}/{_length} ({Describe(ex)}), reconnecting (attempt {attempt + 1})");
        _request.Renew();
        if (attempt > 0) WaitRetryDelay(attempt - 1);
    }

    /// <summary>What went wrong, for the log: kinds and codes only. A message can name the bucket's host or its link.</summary>
    private static string Describe(Exception ex)
    {
        var parts = new List<string>();
        for (Exception? e = ex; e is not null && parts.Count < 4; e = e.InnerException)
        {
            parts.Add(e switch
            {
                HttpRequestException { StatusCode: { } status } => $"HTTP {(int)status}",
                HttpRequestException h => $"{nameof(HttpRequestException)} {h.HttpRequestError}",
                HttpIOException h => $"{nameof(HttpIOException)} {h.HttpRequestError}",
                System.Net.Sockets.SocketException s => $"{nameof(System.Net.Sockets.SocketException)} {s.SocketErrorCode}",
                _ => e.GetType().Name,
            });
        }
        return string.Join(" < ", parts);
    }

    private async Task<HttpResponseMessage> SendRangeAsync(long start, long? end, CancellationToken ct)
    {
        if (_request.IsMirror && _etag is null) throw new InvalidDataException("Missing strong mirror ETag.");
        using var answer = CancellationTokenSource.CreateLinkedTokenSource(ct);
        if (_request.IsMirror) answer.CancelAfter(MirrorAnswerLimit());
        var resp = await _request.SendAsync(new RangeHeaderValue(start, end), _etag, answer.Token).ConfigureAwait(false);
        try
        {
            if (resp.IsSuccessStatusCode)
            {
                // Some object stores ignore If-Range. Check even 206 responses before accepting a single byte.
                if (_etag is not null && !_etag.Equals(resp.Headers.ETag))
                    throw new StreamRepresentationChangedException("Stream ETag changed.");
                if (_request.IsMirror)
                {
                    ValidateRange(resp, start, end, _length);
                    _mirrorLost = false;
                }
            }
            return resp;
        }
        catch { resp.Dispose(); throw; }
    }

    /// <summary>
    /// While the song stands still, a bucket that hangs gets what is left of the patience, not a full wait for each try.
    /// When the home server does not answer either, nobody waits to take over.
    /// </summary>
    private TimeSpan MirrorAnswerLimit()
    {
        if (!_mirrorLost) return MirrorAnswer;
        if (_request.OriginLost) return MirrorReconnect;
        double left = MirrorPatience.TotalMilliseconds - (Environment.TickCount64 - _mirrorLostAt);
        return TimeSpan.FromMilliseconds(Math.Clamp(left, 100, MirrorReconnect.TotalMilliseconds));
    }

    private static void ValidateRange(HttpResponseMessage response, long start, long? end, long length)
    {
        var range = response.Content.Headers.ContentRange;
        long last = Math.Min(end ?? length - 1, length - 1);
        if (response.StatusCode != HttpStatusCode.PartialContent || range is null || range.Unit != "bytes" ||
            range.From != start || range.To != last || range.Length != length ||
            (response.Content.Headers.ContentLength is long n && n != last - start + 1))
            throw new InvalidDataException("Invalid mirror range.");
    }

    private void WaitRetryDelay(int attempt)
    {
        // 5 retries across 10.2 s total backoff (200 + 500 + 1500 + 3000 + 5000 ms) to ride out Wi-Fi roaming
        int ms = attempt switch { 0 => 200, 1 => 500, 2 => 1500, 3 => 3000, _ => 5000 };
        CancellationToken abortToken;
        lock (_stateLock) abortToken = _abortCts.Token;
        using var linked = CancellationTokenSource.CreateLinkedTokenSource(_cts.Token, abortToken);
        linked.Token.WaitHandle.WaitOne(ms);
        _cts.Token.ThrowIfCancellationRequested();
        if (_seekAbortRequested) throw new IOException("HTTP retry aborted for seek.");
    }

    private void PutProbeBlockLocked(long blockIndex, byte[] data)
    {
        if (_probeCache.ContainsKey(blockIndex))
        {
            _probeCache[blockIndex] = data;
            TouchProbeLruLocked(blockIndex);
            return;
        }
        _probeCache[blockIndex] = data;
        var node = _probeLru.AddFirst(blockIndex);
        _probeLruNodes[blockIndex] = node;
        while (_probeCache.Count > MaxProbeCachedBlocks)
        {
            var victim = _probeLru.Last;
            if (victim is null) break;
            long k = victim.Value;
            _probeLru.Remove(victim);
            _probeLruNodes.Remove(k);
            _probeCache.Remove(k);
        }
    }

    private void TouchProbeLruLocked(long blockIndex)
    {
        if (_probeLruNodes.TryGetValue(blockIndex, out var node))
        {
            _probeLru.Remove(node);
            _probeLru.AddFirst(node);
        }
    }

    private void CloseActiveStreamLocked()
    {
        try { _activeSession?.Dispose(); } catch { }
        _activeSession = null;
        try { _pendingStream?.Dispose(); } catch { }
        try { _pendingResponse?.Dispose(); } catch { }
        _pendingStream = null;
        _pendingResponse = null;
    }

    public override void Flush() { }
    public override void SetLength(long value) => throw new NotSupportedException();
    public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();

    protected override void Dispose(bool disposing)
    {
        if (_disposed) return;
        _disposed = true;
        if (disposing)
        {
            try { _cts.Cancel(); } catch { }
            lock (_stateLock)
            {
                try { _abortCts.Cancel(); } catch { }
                CloseActiveStreamLocked();
                _abortCts.Dispose();
            }
            _cts.Dispose();
        }
        base.Dispose(disposing);
    }

    /// <summary>
    /// Background 1 MB compressed read-ahead ring buffer over one open sequential HTTP response.
    /// Continuously pulls compressed bytes off the socket whenever ring space is free so brief Wi-Fi drops
    /// are absorbed far beyond the downstream 2 s PCM ring buffer.
    /// </summary>
    private sealed class PrefetchSession : IDisposable
    {
        private readonly HttpAudioStream _owner;
        private readonly HttpResponseMessage _response;
        private readonly Stream _stream;
        private readonly CancellationTokenSource _sessionCts;
        private readonly object _lock = new();
        private readonly byte[] _ring = new byte[PrefetchBufferCapacity];

        private int _head;
        private int _tail;
        private int _count;
        private long _readOffset;
        private long _writeOffset;
        private bool _eof;
        private Exception? _error;
        private bool _disposed;

        public PrefetchSession(
            HttpAudioStream owner,
            HttpResponseMessage response,
            Stream stream,
            long startOffset,
            CancellationToken streamCt,
            CancellationToken abortCt)
        {
            _owner = owner;
            _response = response;
            _stream = stream;
            _readOffset = startOffset;
            _writeOffset = startOffset;
            _sessionCts = CancellationTokenSource.CreateLinkedTokenSource(streamCt, abortCt);
            _ = Task.Run(PumpAsync);
        }

        public int BufferedBytes { get { lock (_lock) return _count; } }

        public bool CoversOrMatches(long pos)
        {
            lock (_lock) return pos >= _readOffset && pos <= _readOffset + _count;
        }

        /// <summary>
        /// Checks whether this session is already at <paramref name="targetPos"/> or can advance forward by up to
        /// <paramref name="maxSkipBytes"/> (consuming buffered or incoming bytes) without opening a new HTTP request.
        /// </summary>
        public bool TryAdvanceTo(long targetPos, int maxSkipBytes)
        {
            lock (_lock)
            {
                if (targetPos == _readOffset) return true;
                if (targetPos < _readOffset || targetPos - _readOffset > maxSkipBytes) return false;

                long skip = targetPos - _readOffset;
                while (skip > 0)
                {
                    if (_count > 0)
                    {
                        int drop = (int)Math.Min(skip, _count);
                        _head = (_head + drop) % _ring.Length;
                        _count -= drop;
                        _readOffset += drop;
                        skip -= drop;
                        Monitor.PulseAll(_lock);
                        continue;
                    }
                    if (_error is not null || _eof || _disposed || _sessionCts.IsCancellationRequested)
                        return false;
                    Monitor.Wait(_lock, 25);
                }
                return true;
            }
        }

        public int Read(Span<byte> dest, long expectedPos)
        {
            lock (_lock)
            {
                while (_count == 0 && !_eof && _error is null && !_disposed)
                {
                    if (_owner._cts.IsCancellationRequested) _owner._cts.Token.ThrowIfCancellationRequested();
                    if (_owner._seekAbortRequested) throw new IOException("HTTP stream read aborted for seek.");
                    Monitor.Wait(_lock, 25);
                }

                if (_count > 0)
                {
                    int take = Math.Min(dest.Length, _count);
                    int first = Math.Min(take, _ring.Length - _head);
                    _ring.AsSpan(_head, first).CopyTo(dest[..first]);
                    int second = take - first;
                    if (second > 0)
                        _ring.AsSpan(0, second).CopyTo(dest.Slice(first, second));

                    _head = (_head + take) % _ring.Length;
                    _count -= take;
                    _readOffset += take;
                    Monitor.PulseAll(_lock);
                    return take;
                }

                if (_owner._cts.IsCancellationRequested) _owner._cts.Token.ThrowIfCancellationRequested();
                if (_owner._seekAbortRequested) throw new IOException("HTTP stream read aborted for seek.");
                if (_error is not null) throw _error;
                return 0;
            }
        }

        private async Task PumpAsync()
        {
            byte[] tmp = new byte[64 * 1024];
            var ct = _sessionCts.Token;
            try
            {
                while (!ct.IsCancellationRequested)
                {
                    int free;
                    lock (_lock)
                    {
                        while (_count >= _ring.Length && !_disposed && !ct.IsCancellationRequested)
                            Monitor.Wait(_lock, 50);
                        if (_disposed || ct.IsCancellationRequested) return;
                        free = _ring.Length - _count;
                    }

                    int want = Math.Min(tmp.Length, free);
                    int n;
                    using (var readCts = CreateLinkedTimeout(ct, _owner.IoTimeout))
                    {
                        try
                        {
                            n = await _stream.ReadAsync(tmp.AsMemory(0, want), readCts.Token).ConfigureAwait(false);
                        }
                        catch (OperationCanceledException) when (!ct.IsCancellationRequested)
                        {
                            throw new IOException($"HTTP stream read timed out at {_writeOffset} after {_owner.IoTimeout.TotalSeconds:0.0} s.");
                        }
                    }

                    if (n == 0)
                    {
                        lock (_lock) { _eof = true; Monitor.PulseAll(_lock); }
                        return;
                    }

                    _owner.AddFetchedBytes(n);

                    lock (_lock)
                    {
                        if (_disposed) return;
                        int first = Math.Min(n, _ring.Length - _tail);
                        Buffer.BlockCopy(tmp, 0, _ring, _tail, first);
                        int second = n - first;
                        if (second > 0)
                            Buffer.BlockCopy(tmp, first, _ring, 0, second);
                        _tail = (_tail + n) % _ring.Length;
                        _count += n;
                        _writeOffset += n;
                        Monitor.PulseAll(_lock);
                    }
                }
            }
            catch (Exception ex)
            {
                lock (_lock)
                {
                    if (!_disposed)
                    {
                        _error = ex;
                        Monitor.PulseAll(_lock);
                    }
                }
            }
        }

        public void Dispose()
        {
            lock (_lock)
            {
                if (_disposed) return;
                _disposed = true;
                Monitor.PulseAll(_lock);
            }
            try { _sessionCts.Cancel(); } catch { }
            try { _stream.Dispose(); } catch { }
            try { _response.Dispose(); } catch { }
            try { _sessionCts.Dispose(); } catch { }
        }
    }
}
