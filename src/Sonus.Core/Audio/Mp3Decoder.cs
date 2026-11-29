using System.Buffers.Binary;
using NLayer;

namespace Sonus.Core.Audio;

/// <summary>
/// Pure C# MP3 decoder backed by NLayer (MIT) for original MP3 playback and server-transcoded MP3 streams
/// (such as live DSD-to-MP3 transcodes) without Media Foundation.
///
/// Avoids calling NLayer's <see cref="MpegFile.Length"/> or <see cref="MpegFile.Duration"/> (which scan the
/// entire stream to EOF on CBR MP3 files lacking a Xing/VBRI header). Instead parses the first MPEG frame
/// header (and any Xing/Info/VBRI header) directly from the pinned header prefix for instant start, O(1)
/// byte-offset HTTP Range seeking, and bad-frame resync recovery without truncating the track.
/// </summary>
public sealed class Mp3Decoder : IAudioDecoder
{
    private static readonly int[] Mpeg1L3Bitrates = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0];
    private static readonly int[] Mpeg2L3Bitrates = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0];
    private static readonly int[] Mpeg1L2Bitrates = [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 0];
    private static readonly int[] Mpeg1L1Bitrates = [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448, 0];
    private static readonly int[] Mpeg2L1Bitrates = [0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256, 0];
    private static readonly int[] Mpeg1SampleRates = [44100, 48000, 32000, 0];
    private static readonly int[] Mpeg2SampleRates = [22050, 24000, 16000, 0];
    private static readonly int[] Mpeg25SampleRates = [11025, 12000, 8000, 0];

    private readonly Stream _stream;
    private readonly bool _ownsStream;
    private readonly long _firstAudioOffset;
    private readonly int _firstBitrateBps;
    private readonly int _samplesPerFrame;
    private readonly long _totalSamples;
    private readonly byte[]? _xingToc;
    private readonly long _xingAudioBytes;
    private MpegFile _mpeg;
    private float[] _scratch = new float[8192];

    public AudioFormat Format => AudioFormat.Mp3;
    public int SampleRate { get; }
    public int Channels { get; }
    public int BitsPerSample => 0;
    public long TotalSamples => _totalSamples;
    public long CurrentSample { get; private set; }
    public double DurationSeconds => SampleRate > 0 && _totalSamples > 0 ? (double)_totalSamples / SampleRate : 0;
    public bool CanSeek => _stream.CanSeek;
    public int CorruptedFramesSkipped { get; private set; }
    public Action<string>? OnDiagnostic { get; set; }

    public Mp3Decoder(Stream stream, bool ownsStream = false)
    {
        _stream = stream;
        _ownsStream = ownsStream;
        if (_stream.Position != 0) _stream.Seek(0, SeekOrigin.Begin);

        var http = _stream as HttpAudioStream;
        if (http is not null) http.ProbeBlockSize = 64 * 1024;

        // Parse ID3v2 + first MPEG frame + optional Xing/Info/VBRI header directly from the stream start
        // (entirely inside HttpAudioStream's pinned prefix — zero extra HTTP requests and zero full-file scan).
        var info = ProbeHeader(_stream);
        _firstAudioOffset = info.FirstFrameOffset;
        _firstBitrateBps = info.BitrateBps;
        _samplesPerFrame = info.SamplesPerFrame;
        _xingToc = info.XingToc;
        _xingAudioBytes = info.XingAudioBytes;

        // On seekable streams (e.g. HTTP Range), open directly at the first MPEG audio frame so large embedded
        // ID3v2 artwork tags are skipped via Range seek instead of being re-downloaded.
        long openOffset = _stream.CanSeek && _firstAudioOffset > 0 ? _firstAudioOffset : 0;
        if (_stream.Position != openOffset) _stream.Seek(openOffset, SeekOrigin.Begin);
        _mpeg = new MpegFile(new OffsetStream(_stream, openOffset));

        SampleRate = _mpeg.SampleRate > 0 ? _mpeg.SampleRate : info.SampleRate;
        Channels = _mpeg.Channels > 0 ? _mpeg.Channels : info.Channels;

        if (info.HeaderTotalFrames > 0 && _samplesPerFrame > 0)
        {
            _totalSamples = info.HeaderTotalFrames * _samplesPerFrame;
        }
        else if (_stream.CanSeek && _stream.Length > _firstAudioOffset && _firstBitrateBps > 0 && SampleRate > 0)
        {
            long audioBytes = _stream.Length - _firstAudioOffset;
            _totalSamples = (long)Math.Round(audioBytes * 8.0 / _firstBitrateBps * SampleRate);
        }
        else
        {
            _totalSamples = 0;
        }
    }

    public void SeekSample(long targetSample)
    {
        if (!_stream.CanSeek)
        {
            if (targetSample == 0) { CurrentSample = 0; return; }
            throw new NotSupportedException("Underlying MP3 stream is not seekable.");
        }

        long max = _totalSamples;
        targetSample = max > 0 ? Math.Clamp(targetSample, 0, max) : Math.Max(0, targetSample);

        if (targetSample == 0)
        {
            ReopenAt(_firstAudioOffset > 0 ? _firstAudioOffset : 0);
            CurrentSample = 0;
            return;
        }

        long estimatedByte = EstimateByteOffset(targetSample);
        long syncedOffset = FindNextValidFrameOffset(estimatedByte, maxScanBytes: 32 * 1024);
        if (syncedOffset < 0) syncedOffset = estimatedByte;

        ReopenAt(syncedOffset);
        CurrentSample = EstimateSampleFromByteOffset(syncedOffset, targetSample);
    }

    public int ReadFloats(Span<float> dest)
    {
        if (dest.IsEmpty) return 0;
        if (_scratch.Length < dest.Length) _scratch = new float[dest.Length];

        for (int recoveries = 0; recoveries < 16; recoveries++)
        {
            long posBefore = _stream.CanSeek ? _stream.Position : -1;
            try
            {
                int n = _mpeg.ReadSamples(_scratch, 0, dest.Length);
                if (n > 0)
                {
                    _scratch.AsSpan(0, n).CopyTo(dest);
                    CurrentSample += n / Math.Max(1, Channels);
                    return n;
                }

                // NLayer returned 0: either true EOF or a damaged frame mid-stream on a seekable file.
                if (_stream.CanSeek && _stream.Length - Math.Max(posBefore, _stream.Position) > 4096)
                {
                    long resumeFrom = Math.Max(posBefore + 1, _stream.Position + 1);
                    long nextFrame = FindNextValidFrameOffset(resumeFrom, maxScanBytes: 64 * 1024);
                    if (nextFrame > posBefore)
                    {
                        CorruptedFramesSkipped++;
                        if (CorruptedFramesSkipped <= 5 || CorruptedFramesSkipped % 50 == 0)
                            OnDiagnostic?.Invoke($"MP3 bad frame resynced (#{CorruptedFramesSkipped} at byte {posBefore} -> {nextFrame}, sample {CurrentSample})");
                        ReopenAt(nextFrame);
                        continue;
                    }
                }
                return 0;
            }
            catch (InvalidDataException ex)
            {
                CorruptedFramesSkipped++;
                if (CorruptedFramesSkipped <= 5 || CorruptedFramesSkipped % 50 == 0)
                    OnDiagnostic?.Invoke($"MP3 bad frame skipped (#{CorruptedFramesSkipped} at sample {CurrentSample}): {ex.Message}");

                if (!_stream.CanSeek)
                {
                    if (!TryResyncNonSeekableStream()) return 0;
                    continue;
                }
                long resumeFrom = Math.Max(posBefore + 1, _stream.Position);
                long nextFrame = FindNextValidFrameOffset(resumeFrom, maxScanBytes: 64 * 1024);
                if (nextFrame < 0 || nextFrame <= posBefore) return 0;
                ReopenAt(nextFrame);
            }
        }
        return 0;
    }

    private long EstimateByteOffset(long targetSample)
    {
        long totalBytes = Math.Max(0, _stream.Length - _firstAudioOffset);
        if (totalBytes <= 0) return _firstAudioOffset;

        if (_xingToc is not null && _totalSamples > 0)
        {
            double pct = Math.Clamp(targetSample * 100.0 / _totalSamples, 0.0, 99.999);
            int idx = (int)pct;
            double frac = pct - idx;
            double fa = _xingToc[idx];
            double fb = idx + 1 < 100 ? _xingToc[idx + 1] : 256.0;
            double fx = fa + frac * (fb - fa);
            long audioSpan = _xingAudioBytes > 0 ? Math.Min(_xingAudioBytes, totalBytes) : totalBytes;
            return Math.Clamp(_firstAudioOffset + (long)(fx / 256.0 * audioSpan), _firstAudioOffset, Math.Max(_firstAudioOffset, _stream.Length - 4));
        }

        if (_firstBitrateBps > 0 && SampleRate > 0)
        {
            long est = _firstAudioOffset + (long)((double)targetSample / SampleRate * (_firstBitrateBps / 8.0));
            return Math.Clamp(est, _firstAudioOffset, Math.Max(_firstAudioOffset, _stream.Length - 4));
        }

        if (_totalSamples > 0)
        {
            long est = _firstAudioOffset + (long)((double)targetSample / _totalSamples * totalBytes);
            return Math.Clamp(est, _firstAudioOffset, Math.Max(_firstAudioOffset, _stream.Length - 4));
        }
        return _firstAudioOffset;
    }

    private long EstimateSampleFromByteOffset(long byteOffset, long fallbackSample)
    {
        if (byteOffset <= _firstAudioOffset) return 0;
        long totalBytes = Math.Max(0, _stream.Length - _firstAudioOffset);
        if (totalBytes <= 0) return fallbackSample;
        long audioOffset = byteOffset - _firstAudioOffset;

        if (_xingToc is not null && _totalSamples > 0)
        {
            long audioSpan = _xingAudioBytes > 0 ? Math.Min(_xingAudioBytes, totalBytes) : totalBytes;
            if (audioSpan <= 0) return fallbackSample;
            double targetFx = Math.Clamp(audioOffset * 256.0 / audioSpan, 0.0, 256.0);
            int idx = 0;
            while (idx + 1 < 100 && _xingToc[idx + 1] <= targetFx) idx++;
            double fa = _xingToc[idx];
            double fb = idx + 1 < 100 ? _xingToc[idx + 1] : 256.0;
            double frac = fb > fa ? Math.Clamp((targetFx - fa) / (fb - fa), 0.0, 1.0) : 0.0;
            double pct = (idx + frac) / 100.0;
            return Math.Clamp((long)Math.Round(pct * _totalSamples), 0, _totalSamples);
        }

        if (_firstBitrateBps > 0 && SampleRate > 0)
        {
            long est = (long)Math.Round(audioOffset * 8.0 / _firstBitrateBps * SampleRate);
            return _totalSamples > 0 ? Math.Clamp(est, 0, _totalSamples) : Math.Max(0, est);
        }

        if (_totalSamples > 0)
            return Math.Clamp((long)Math.Round((double)audioOffset / totalBytes * _totalSamples), 0, _totalSamples);
        return fallbackSample;
    }

    private bool TryResyncNonSeekableStream()
    {
        // Scan forward sequentially up to 64 KB for two consecutive valid MPEG frames, then prepend the matched
        // bytes back in front of the live stream so NLayer resumes decoding cleanly without truncating the track.
        byte[] scan = new byte[64 * 1024];
        int filled = 0;
        while (filled < scan.Length)
        {
            int n = _stream.Read(scan, filled, Math.Min(4096, scan.Length - filled));
            if (n == 0) break;
            filled += n;
            for (int i = 0; i + 4 <= filled; i++)
            {
                if (!TryParseFrameHeader(scan, i, out var hdr)) continue;
                if (SampleRate > 0 && hdr.SampleRate != SampleRate) continue;
                if (hdr.FrameLength < 4 || i + hdr.FrameLength + 4 > filled) continue;
                if (!TryParseFrameHeader(scan, i + hdr.FrameLength, out var nextHdr) || nextHdr.SampleRate != hdr.SampleRate)
                    continue;
                byte[] remainder = scan.AsSpan(i, filled - i).ToArray();
                _mpeg.Dispose();
                _mpeg = new MpegFile(new PrependStream(remainder, _stream));
                return true;
            }
        }
        return false;
    }

    private void ReopenAt(long byteOffset)
    {
        _mpeg.Dispose();
        _stream.Seek(byteOffset, SeekOrigin.Begin);
        _mpeg = new MpegFile(new OffsetStream(_stream, byteOffset));
    }

    private long FindNextValidFrameOffset(long startOffset, int maxScanBytes)
    {
        if (!_stream.CanSeek || startOffset >= _stream.Length - 4) return -1;
        var http = _stream as HttpAudioStream;
        bool prevProbe = http?.ProbeMode ?? false;
        if (http is not null) http.ProbeMode = true;
        try
        {
            int len = (int)Math.Min(maxScanBytes, _stream.Length - startOffset);
            if (len < 4) return -1;
            _stream.Seek(startOffset, SeekOrigin.Begin);
            byte[] buf = new byte[len];
            int got = ReadUpTo(_stream, buf);
            for (int i = 0; i + 4 <= got; i++)
            {
                if (!TryParseFrameHeader(buf, i, out var hdr)) continue;
                if (SampleRate > 0 && hdr.SampleRate != SampleRate) continue;
                // Confirm a second valid MPEG sync follows at i + FrameLength when enough bytes are buffered
                if (hdr.FrameLength >= 4 && i + hdr.FrameLength + 4 <= got)
                {
                    if (!TryParseFrameHeader(buf, i + hdr.FrameLength, out var nextHdr) || nextHdr.SampleRate != hdr.SampleRate)
                        continue;
                }
                return startOffset + i;
            }
            return -1;
        }
        finally
        {
            if (http is not null) http.ProbeMode = prevProbe;
        }
    }

    private readonly record struct MpegFrameHeader(int MpegVersion, int Layer, int BitrateBps, int SampleRate, int Channels, int SamplesPerFrame, int FrameLength);

    private readonly record struct HeaderProbeInfo(
        long FirstFrameOffset,
        int BitrateBps,
        int SampleRate,
        int Channels,
        int SamplesPerFrame,
        long HeaderTotalFrames,
        long XingAudioBytes,
        byte[]? XingToc);

    private static HeaderProbeInfo ProbeHeader(Stream stream)
    {
        long scanStart = 0;
        byte[] id3 = new byte[10];
        int gotId3 = ReadUpTo(stream, id3);
        if (gotId3 == 10 && id3[0] == (byte)'I' && id3[1] == (byte)'D' && id3[2] == (byte)'3' &&
            (id3[6] & 0x80) == 0 && (id3[7] & 0x80) == 0 && (id3[8] & 0x80) == 0 && (id3[9] & 0x80) == 0)
        {
            int tagSize = ((id3[6] & 0x7F) << 21) | ((id3[7] & 0x7F) << 14) | ((id3[8] & 0x7F) << 7) | (id3[9] & 0x7F);
            bool hasFooter = (id3[5] & 0x10) != 0;
            scanStart = 10L + tagSize + (hasFooter ? 10 : 0);
        }

        var http = stream as HttpAudioStream;
        bool prevProbe = http?.ProbeMode ?? false;
        if (http is not null && scanStart >= 64 * 1024) http.ProbeMode = true;
        try
        {
            if (stream.CanSeek)
            {
                if (scanStart < stream.Length) stream.Seek(scanStart, SeekOrigin.Begin);
                else stream.Seek(0, SeekOrigin.Begin);
            }
            else if (scanStart == 0)
            {
                // Non-seekable stream: HttpAudioStream allows rewinding inside its 128 KB header prefix
                stream.Seek(0, SeekOrigin.Begin);
            }
            else
            {
                // Non-seekable with ID3v2: only skip if inside the pinned prefix so rewind to 0 still works
                if (scanStart <= 64 * 1024) stream.Seek(scanStart, SeekOrigin.Begin);
                else { stream.Seek(0, SeekOrigin.Begin); scanStart = 0; }
            }

            byte[] buf = new byte[16 * 1024];
            int got = ReadUpTo(stream, buf);
            for (int i = 0; i + 4 <= got; i++)
            {
                if (!TryParseFrameHeader(buf, i, out var hdr)) continue;
                // Confirm consecutive frame sync when inside buffer so random bytes don't fool us
                if (hdr.FrameLength >= 4 && i + hdr.FrameLength + 4 <= got)
                {
                    if (!TryParseFrameHeader(buf, i + hdr.FrameLength, out var nextHdr) || nextHdr.SampleRate != hdr.SampleRate)
                        continue;
                }

                long firstOffset = scanStart + i;
                long headerFrames = 0;
                long xingBytes = 0;
                byte[]? toc = null;

                // Check Xing / Info header inside first Layer III frame
                int sideInfoLen = hdr.MpegVersion == 1 ? (hdr.Channels == 1 ? 17 : 32) : (hdr.Channels == 1 ? 9 : 17);
                int xingPos = i + 4 + sideInfoLen;
                if (xingPos + 8 <= got &&
                    ((buf[xingPos] == (byte)'X' && buf[xingPos + 1] == (byte)'i' && buf[xingPos + 2] == (byte)'n' && buf[xingPos + 3] == (byte)'g') ||
                     (buf[xingPos] == (byte)'I' && buf[xingPos + 1] == (byte)'n' && buf[xingPos + 2] == (byte)'f' && buf[xingPos + 3] == (byte)'o')))
                {
                    uint flags = BinaryPrimitives.ReadUInt32BigEndian(buf.AsSpan(xingPos + 4, 4));
                    int cursor = xingPos + 8;
                    if ((flags & 0x01) != 0 && cursor + 4 <= got)
                    {
                        headerFrames = BinaryPrimitives.ReadUInt32BigEndian(buf.AsSpan(cursor, 4));
                        cursor += 4;
                    }
                    if ((flags & 0x02) != 0 && cursor + 4 <= got)
                    {
                        xingBytes = BinaryPrimitives.ReadUInt32BigEndian(buf.AsSpan(cursor, 4));
                        cursor += 4;
                    }
                    if ((flags & 0x04) != 0 && cursor + 100 <= got)
                    {
                        toc = buf.AsSpan(cursor, 100).ToArray();
                    }
                }
                else if (i + 36 + 18 <= got &&
                         buf[i + 36] == (byte)'V' && buf[i + 37] == (byte)'B' && buf[i + 38] == (byte)'R' && buf[i + 39] == (byte)'I')
                {
                    xingBytes = BinaryPrimitives.ReadUInt32BigEndian(buf.AsSpan(i + 36 + 10, 4));
                    headerFrames = BinaryPrimitives.ReadUInt32BigEndian(buf.AsSpan(i + 36 + 14, 4));
                }

                return new HeaderProbeInfo(firstOffset, hdr.BitrateBps, hdr.SampleRate, hdr.Channels, hdr.SamplesPerFrame, headerFrames, xingBytes, toc);
            }

            return new HeaderProbeInfo(0, 0, 0, 0, 1152, 0, 0, null);
        }
        finally
        {
            if (http is not null) http.ProbeMode = prevProbe;
        }
    }

    private static bool TryParseFrameHeader(ReadOnlySpan<byte> buf, int offset, out MpegFrameHeader header)
    {
        header = default;
        if (offset + 4 > buf.Length) return false;
        byte b0 = buf[offset], b1 = buf[offset + 1], b2 = buf[offset + 2], b3 = buf[offset + 3];
        if (b0 != 0xFF || (b1 & 0xE0) != 0xE0) return false;

        int verBits = (b1 >> 3) & 0x03;
        int layerBits = (b1 >> 1) & 0x03;
        int brIdx = (b2 >> 4) & 0x0F;
        int srIdx = (b2 >> 2) & 0x03;
        int padding = (b2 >> 1) & 0x01;
        int chMode = (b3 >> 6) & 0x03;

        if (verBits == 1 || layerBits == 0 || brIdx is 0 or 15 || srIdx == 3) return false;

        int mpegVersion = verBits switch { 3 => 1, 2 => 2, _ => 25 };
        int layer = 4 - layerBits; // 1, 2, or 3
        int sr = verBits switch { 3 => Mpeg1SampleRates[srIdx], 2 => Mpeg2SampleRates[srIdx], _ => Mpeg25SampleRates[srIdx] };
        int kbps = (mpegVersion == 1, layer) switch
        {
            (true, 1) => Mpeg1L1Bitrates[brIdx],
            (true, 2) => Mpeg1L2Bitrates[brIdx],
            (true, 3) => Mpeg1L3Bitrates[brIdx],
            (false, 1) => Mpeg2L1Bitrates[brIdx],
            _ => Mpeg2L3Bitrates[brIdx],
        };
        if (sr <= 0 || kbps <= 0) return false;

        int samplesPerFrame = layer switch
        {
            1 => 384,
            2 => 1152,
            _ => mpegVersion == 1 ? 1152 : 576,
        };
        int bitrateBps = kbps * 1000;
        int frameLen = layer == 1
            ? ((12 * bitrateBps / sr) + padding) * 4
            : (samplesPerFrame / 8 * bitrateBps) / sr + padding;
        if (frameLen < 4) return false;

        header = new MpegFrameHeader(mpegVersion, layer, bitrateBps, sr, chMode == 3 ? 1 : 2, samplesPerFrame, frameLen);
        return true;
    }

    private static int ReadUpTo(Stream s, byte[] dest)
    {
        int got = 0;
        while (got < dest.Length)
        {
            int n = s.Read(dest, got, dest.Length - got);
            if (n == 0) break;
            got += n;
        }
        return got;
    }

    public void Dispose()
    {
        _mpeg.Dispose();
        if (_ownsStream) _stream.Dispose();
    }

    /// <summary>
    /// Sequential read-only view over an underlying stream starting at <paramref name="origin"/>.
    /// Deliberately reports <see cref="CanSeek"/> as <c>false</c> to NLayer so <see cref="MpegFile"/> never
    /// performs tail probes or full-file CBR frame scans; <see cref="Mp3Decoder"/> owns all seeking and
    /// duration calculation directly on the underlying stream.
    /// </summary>
    private sealed class OffsetStream(Stream inner, long origin) : Stream
    {
        public override bool CanRead => inner.CanRead;
        public override bool CanSeek => false;
        public override bool CanWrite => false;
        public override long Length => throw new NotSupportedException();
        public override long Position
        {
            get => Math.Max(0, inner.Position - origin);
            set => throw new NotSupportedException();
        }

        public override int Read(byte[] buffer, int offset, int count) => inner.Read(buffer, offset, count);
        public override int Read(Span<byte> buffer) => inner.Read(buffer);
        public override long Seek(long offset, SeekOrigin seekOrigin) => throw new NotSupportedException();
        public override void Flush() { }
        public override void SetLength(long value) => throw new NotSupportedException();
        public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();
    }

    /// <summary>Feeds a resynced byte prefix before continuing sequentially from the underlying live stream.</summary>
    private sealed class PrependStream(byte[] prefix, Stream tail) : Stream
    {
        private int _prefixPos;
        public override bool CanRead => true;
        public override bool CanSeek => false;
        public override bool CanWrite => false;
        public override long Length => throw new NotSupportedException();
        public override long Position { get => _prefixPos; set => throw new NotSupportedException(); }

        public override int Read(byte[] buffer, int offset, int count) => Read(buffer.AsSpan(offset, count));

        public override int Read(Span<byte> buffer)
        {
            if (_prefixPos < prefix.Length)
            {
                int take = Math.Min(buffer.Length, prefix.Length - _prefixPos);
                prefix.AsSpan(_prefixPos, take).CopyTo(buffer[..take]);
                _prefixPos += take;
                return take;
            }
            return tail.Read(buffer);
        }

        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void Flush() { }
        public override void SetLength(long value) => throw new NotSupportedException();
        public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();
    }
}
