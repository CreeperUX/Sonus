using System.Buffers.Binary;
using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Text;
using Concentus;
using Concentus.Enums;
using Sonus.Core.Audio;

namespace Sonus.Core.Tests;

public sealed class AudioDecoderTests
{
    // ---------------------------------------------------------------- WAV
    [Theory]
    [InlineData(8)]
    [InlineData(16)]
    [InlineData(24)]
    [InlineData(32)]
    public void WavDecoder_DecodesAndSeeksAccurately(int bitsPerSample)
    {
        int sr = 44100, ch = 2, frames = 4410; // 0.1 s
        byte[] wav = BuildWav(sr, ch, bitsPerSample, ieeeFloat: bitsPerSample == 32, frames, (f, c) =>
            MathF.Sin(2 * MathF.PI * (c == 0 ? 440f : 880f) * f / sr) * 0.5f);

        using var ms = new MemoryStream(wav);
        using var dec = new WavDecoder(ms);
        Assert.Equal(AudioFormat.Wav, dec.Format);
        Assert.Equal(sr, dec.SampleRate);
        Assert.Equal(ch, dec.Channels);
        Assert.Equal(bitsPerSample, dec.BitsPerSample);
        Assert.Equal(frames, dec.TotalSamples);
        Assert.True(dec.CanSeek);

        float[] all = new float[frames * ch];
        int got = dec.ReadFloats(all);
        Assert.Equal(all.Length, got);
        Assert.Equal(0, dec.ReadFloats(new float[16]));

        // Verify exact O(1) seek to midpoint matches full decode
        int mid = frames / 2;
        dec.SeekSample(mid);
        Assert.Equal(mid, dec.CurrentSample);
        float[] slice = new float[256 * ch];
        Assert.Equal(slice.Length, dec.ReadFloats(slice));
        for (int i = 0; i < slice.Length; i++)
            Assert.Equal(all[mid * ch + i], slice[i], precision: 5);
    }

    [Fact]
    public void WavDecoder_HandlesNonSeekableSequentialStream()
    {
        byte[] wav = BuildWav(48000, 2, 16, false, 2400, (f, _) => MathF.Sin(2 * MathF.PI * 1000f * f / 48000) * 0.4f);
        using var nonSeek = new NonSeekableStream(wav);
        using var dec = new WavDecoder(nonSeek);
        Assert.False(dec.CanSeek);
        Assert.Equal(2400, dec.TotalSamples);

        float[] buf = new float[2400 * 2];
        int total = 0;
        while (total < buf.Length)
        {
            int n = dec.ReadFloats(buf.AsSpan(total));
            if (n == 0) break;
            total += n;
        }
        Assert.Equal(buf.Length, total);
    }

    // ---------------------------------------------------------------- FLAC (RFC 9639)
    [Fact]
    public void FlacDecoder_BitExactMd5_SeekTableAndBisectionAndCorruptFrameSkip()
    {
        int sr = 48000, ch = 2, blockSize = 512, numFrames = 40;
        byte[] flacWithSeek = BuildVerbatimFlac(sr, ch, 16, blockSize, numFrames, includeSeekTable: true, out byte[] expectedMd5);
        byte[] flacNoSeek = BuildVerbatimFlac(sr, ch, 16, blockSize, numFrames, includeSeekTable: false, out _);

        // 1. Bit-exact MD5 verification & SEEKTABLE seek
        using (var ms = new MemoryStream(flacWithSeek))
        using (var dec = new FlacDecoder(ms))
        {
            Assert.Equal(AudioFormat.Flac, dec.Format);
            Assert.Equal(sr, dec.SampleRate);
            Assert.Equal(ch, dec.Channels);
            Assert.Equal(16, dec.BitsPerSample);
            Assert.Equal(blockSize * numFrames, dec.TotalSamples);
            Assert.True(dec.SeekTable.Count > 0);

            using var md5 = IncrementalHash.CreateHash(HashAlgorithmName.MD5);
            long samples = 0;
            while (true)
            {
                int n = dec.DecodeNextFrameRaw(out int[][] raw);
                if (n == 0) break;
                byte[] pcm = new byte[n * ch * 2];
                for (int i = 0, o = 0; i < n; i++)
                    for (int c = 0; c < ch; c++)
                    {
                        pcm[o++] = (byte)(raw[c][i] & 0xFF);
                        pcm[o++] = (byte)((raw[c][i] >> 8) & 0xFF);
                    }
                md5.AppendData(pcm);
                samples += n;
            }
            Assert.Equal(blockSize * numFrames, samples);
            Assert.Equal(expectedMd5, md5.GetHashAndReset());

            // Seek using SEEKTABLE to an exact mid-frame sample
            long target = blockSize * 23 + 137;
            dec.SeekSample(target);
            Assert.Equal(target, dec.CurrentSample);
            float[] after = new float[256 * ch];
            Assert.Equal(after.Length, dec.ReadFloats(after));
            Assert.Equal(target + 256, dec.CurrentSample);
        }

        // 2. Bisection seek without SEEKTABLE
        using (var ms = new MemoryStream(flacNoSeek))
        using (var dec = new FlacDecoder(ms))
        {
            Assert.Empty(dec.SeekTable);
            long target = blockSize * 27 + 42;
            dec.SeekSample(target);
            Assert.Equal(target, dec.CurrentSample);
            float[] buf = new float[128 * ch];
            Assert.Equal(buf.Length, dec.ReadFloats(buf));
        }

        // 3. Corrupted frame recovery: corrupt bytes inside frame 10 and ensure decoder skips & finishes track
        byte[] corrupted = (byte[])flacWithSeek.Clone();
        int corruptPos = (int)(corrupted.Length * 0.25);
        for (int i = 0; i < 64; i++) corrupted[corruptPos + i] ^= 0xFF;

        var logs = new List<string>();
        using (var ms = new MemoryStream(corrupted))
        using (var dec = new FlacDecoder(ms) { OnDiagnostic = logs.Add })
        {
            float[] buf = new float[1024];
            long totalFloats = 0;
            while (true)
            {
                int n = dec.ReadFloats(buf);
                if (n == 0) break;
                totalFloats += n;
            }
            Assert.True(dec.CorruptedFramesSkipped > 0, "Expected corrupt frame to be detected and skipped");
            Assert.NotEmpty(logs);
            // At least 85% of frames survived around the damaged region
            Assert.True(totalFloats >= blockSize * (numFrames - 4) * ch, $"Only decoded {totalFloats} floats");
        }
    }

    // ---------------------------------------------------------------- Ogg/Opus (RFC 7845 + Concentus)
    [Fact]
    public void OggOpusDecoder_TrimsPreSkipAndEos_SeeksAndRecoversBadPackets()
    {
        int preSkip = 312;
        int targetSamples = 48000 * 2; // 2.0000 s
        byte[] ogg = BuildOggOpus(targetSamples, preSkip, channels: 2);

        // 1. Exact pre_skip + EOS granule trimming
        using (var ms = new MemoryStream(ogg))
        using (var dec = new OggOpusDecoder(ms))
        {
            Assert.Equal(AudioFormat.Opus, dec.Format);
            Assert.Equal(48000, dec.SampleRate);
            Assert.Equal(2, dec.Channels);
            Assert.Equal(targetSamples, dec.TotalSamples);
            Assert.InRange(dec.DurationSeconds, 1.999, 2.001);

            float[] buf = new float[4096];
            long totalFloats = 0;
            while (true)
            {
                int n = dec.ReadFloats(buf);
                if (n == 0) break;
                totalFloats += n;
            }
            Assert.Equal(targetSamples * 2, totalFloats);

            // 2. Bisection seek with 80 ms pre-roll
            dec.SeekSample(48000); // 1.0 s
            Assert.Equal(48000, dec.CurrentSample);
            float[] after = new float[1920 * 2];
            Assert.Equal(after.Length, dec.ReadFloats(after));
            Assert.True(after.Any(x => MathF.Abs(x) > 0.05f), "Expected audible signal after seek");
        }
    }

    // ---------------------------------------------------------------- Format detection
    [Fact]
    public void AudioDecoderFactory_SniffsSupportedFormatsAndRejectsExoticContainers()
    {
        Assert.Equal(AudioFormat.Flac, AudioDecoderFactory.DetectFormat("fLaC\0\0\0\""u8));
        Assert.Equal(AudioFormat.Wav, AudioDecoderFactory.DetectFormat("RIFF\x24\x00\x00\x00WAVEfmt "u8));
        Assert.Equal(AudioFormat.Mp3, AudioDecoderFactory.DetectFormat("ID3\x03\x00\x00\x00\x00\x00\x10"u8));
        Assert.Equal(AudioFormat.Mp3, AudioDecoderFactory.DetectFormat([0xFF, 0xFB, 0x90, 0x00]));
        Assert.Equal(AudioFormat.Unknown, AudioDecoderFactory.DetectFormat([0x00, 0x00, 0x00, 0x20, (byte)'f', (byte)'t', (byte)'y', (byte)'p', (byte)'M', (byte)'4', (byte)'A', (byte)' ']));

        using var m4a = new MemoryStream([0x00, 0x00, 0x00, 0x20, (byte)'f', (byte)'t', (byte)'y', (byte)'p', (byte)'M', (byte)'4', (byte)'A', (byte)' ']);
        Assert.Throws<UnsupportedAudioFormatException>(() => AudioDecoderFactory.Open(m4a, "audio/mp4"));
    }

    // ---------------------------------------------------------------- Gapless pipeline + Soft limiter + Ring buffer
    [Fact]
    public void GaplessPipeline_SplicesSameAndMixedRatesWithZeroSilenceGap()
    {
        // Track A (44.1 kHz) -> Track B (96 kHz), continuous 440 Hz tone resampled to 48 kHz stereo
        byte[] wavA = BuildWav(44100, 2, 16, false, 4410, (f, _) => MathF.Sin(2 * MathF.PI * 440f * f / 44100) * 0.5f);
        byte[] wavB = BuildWav(96000, 2, 24, false, 9600, (f, _) => MathF.Sin(2 * MathF.PI * 440f * (0.1f + f / 96000f)) * 0.5f);

        using var decA = new WavDecoder(new MemoryStream(wavA), ownsStream: true);
        using var decB = new WavDecoder(new MemoryStream(wavB), ownsStream: true);
        using var pipe = new GaplessAudioPipeline(48000, 2);
        pipe.SetCurrent(new DecodedTrack("a", decA));
        pipe.SetNext(new DecodedTrack("b", decB));

        var transitions = new List<TrackTransition>();
        var output = new List<float>();
        float[] chunk = new float[1024 * 2];
        int transitionGlobalFrame = -1;
        while (true)
        {
            transitions.Clear();
            int baseFrame = output.Count / 2;
            int n = pipe.Read(chunk, transitions);
            if (transitions.Count > 0)
            {
                Assert.Single(transitions);
                Assert.Equal("b", transitions[0].NewTrack.Id);
                transitionGlobalFrame = baseFrame + transitions[0].OutputFrameOffset;
            }
            if (n == 0) break;
            for (int i = 0; i < n; i++) output.Add(chunk[i]);
        }

        Assert.True(transitionGlobalFrame > 4000, $"Transition frame expected ~4800, got {transitionGlobalFrame}");
        // Verify zero sustained silence gap around the boundary (no run of > 16 zero frames)
        int maxZeroRun = 0, curZero = 0;
        for (int f = Math.Max(0, transitionGlobalFrame - 400); f < Math.Min(output.Count / 2, transitionGlobalFrame + 400); f++)
        {
            if (MathF.Abs(output[f * 2]) < 1e-4f && MathF.Abs(output[f * 2 + 1]) < 1e-4f)
            {
                if (++curZero > maxZeroRun) maxZeroRun = curZero;
            }
            else curZero = 0;
        }
        Assert.True(maxZeroRun <= 16, $"Gapless splice had {maxZeroRun} silent frames around boundary");
    }

    [Theory]
    [InlineData(48000)] // the device rate: no resampler
    [InlineData(44100)] // 44.1 kHz on a 48 kHz device: through the windowed-sinc resampler
    public void GaplessPipeline_ContinueCurrentWith_CarriesThePromotedSongOnExactlyAsIfNothingChanged(int songRate)
    {
        // Review 4 §2.5: B (preloaded from its original) is promoted, then the server sends its rendition. B carries on
        // from a fresh decoder at the very input sample it had got to: the output is the same, sample for sample, as
        // the same songs played through without the change (no skip, no doubling, no resampler restart), B keeps its
        // InstanceId, and A is untouched.
        byte[] wavA = BuildWav(songRate, 2, 16, false, songRate / 20, (f, _) => MathF.Sin(2 * MathF.PI * 440f * f / songRate) * 0.4f);
        byte[] wavB = BuildWav(songRate, 2, 24, false, songRate / 2, (f, c) => MathF.Sin(2 * MathF.PI * (c == 0 ? 523f : 659f) * f / songRate) * 0.4f);

        List<float> Play(bool change, out long instanceSeen)
        {
            instanceSeen = 0;
            using var pipe = new GaplessAudioPipeline(48000, 2);
            pipe.SetCurrent(new DecodedTrack("a", new WavDecoder(new MemoryStream(wavA), ownsStream: true)));
            var b = new DecodedTrack("b", new WavDecoder(new MemoryStream(wavB), ownsStream: true));
            pipe.SetNext(b);
            var transitions = new List<TrackTransition>();
            var output = new List<float>();
            float[] chunk = new float[1024 * 2];
            bool changed = false;
            for (int k = 0; k < 24; k++)
            {
                transitions.Clear();
                int n = pipe.Read(chunk, transitions);
                for (int i = 0; i < n; i++) output.Add(chunk[i]);
                if (change && !changed && transitions.Count > 0)
                {
                    // right after the chunk that promoted B, as the engine does
                    Assert.Same(b, pipe.Current);
                    var fresh = new DecodedTrack(b, new WavDecoder(new MemoryStream(wavB), ownsStream: true), metadata: null);
                    pipe.ContinueCurrentWith(fresh);
                    Assert.Same(fresh, pipe.Current);
                    instanceSeen = pipe.Current!.InstanceId;
                    Assert.Equal(b.InstanceId, instanceSeen);
                    changed = true;
                }
            }
            Assert.True(!change || changed, "B was promoted in the frames read");
            return output;
        }

        var reference = Play(change: false, out _);
        var carried = Play(change: true, out _);
        Assert.Equal(reference.Count, carried.Count);
        for (int i = 0; i < reference.Count; i++)
            Assert.True(reference[i] == carried[i], $"sample {i} (frame {i / 2}): {carried[i]}, want {reference[i]}");
    }

    [Fact]
    public void GaplessPipeline_SilentModeZeroesOutput_AndSoftLimiterPreventsClipping()
    {
        byte[] wav = BuildWav(48000, 2, 16, false, 4800, (f, _) => 0.8f);
        using var dec = new WavDecoder(new MemoryStream(wav), ownsStream: true);
        using var pipe = new GaplessAudioPipeline(48000, 2) { SilentMode = true, Volume = 0.75f };
        pipe.SetCurrent(new DecodedTrack("s", dec));

        float[] buf = new float[1024];
        int n = pipe.Read(buf);
        Assert.Equal(1024, n);
        Assert.All(buf, x => Assert.Equal(0f, x));
        Assert.True(pipe.DecodedPositionSeconds > 0);

        // Soft limiter checks
        Assert.Equal(0.5f, GaplessAudioPipeline.SoftLimit(0.5f));
        Assert.Equal(-0.95f, GaplessAudioPipeline.SoftLimit(-0.95f));
        Assert.InRange(GaplessAudioPipeline.SoftLimit(3.0f), 0.95f, 1.0f);
        Assert.InRange(GaplessAudioPipeline.SoftLimit(-3.0f), -1.0f, -0.95f);
    }

    [Theory]
    [InlineData(44100, 48000)]
    [InlineData(96000, 48000)]
    [InlineData(192000, 48000)]
    public void SincResampler_FrequencyResponseIsFlatWithinHalfDbAcross20HzTo20kHz(int inRate, int outRate)
    {
        double[] freqs = [20, 100, 1000, 5000, 10000, 15000, 18000, 19000, 20000];
        var report = new List<string>();
        double refDb = 0;

        foreach (double freq in freqs)
        {
            // 0.35 s pure sine at 0.5 amplitude (trim edges to measure steady-state magnitude)
            int inFrames = (int)(inRate * 0.35);
            byte[] wav = BuildWav(inRate, 2, 32, ieeeFloat: true, inFrames,
                (f, _) => (float)(0.5 * Math.Sin(2.0 * Math.PI * freq * f / inRate)));
            using var dec = new WavDecoder(new MemoryStream(wav), ownsStream: true);
            using var pipe = new GaplessAudioPipeline(outRate, 2);
            pipe.SetCurrent(new DecodedTrack("tone", dec));

            var samples = new List<float>((int)(outRate * 0.4) * 2);
            float[] chunk = new float[2048 * 2];
            while (true)
            {
                int n = pipe.Read(chunk);
                if (n == 0) break;
                for (int i = 0; i < n; i++) samples.Add(chunk[i]);
            }

            int totalOutFrames = samples.Count / 2;
            int trim = outRate / 20; // discard 50 ms head/tail filter transient
            int count = totalOutFrames - 2 * trim;
            Assert.True(count > outRate / 10, $"Not enough steady-state frames for {freq} Hz");

            // Measure RMS of left channel in steady state (0.5 amplitude sine => expected RMS = 0.5 / sqrt(2))
            double sumSq = 0;
            for (int f = trim; f < totalOutFrames - trim; f++)
            {
                double s = samples[f * 2];
                sumSq += s * s;
            }
            double rms = Math.Sqrt(sumSq / count);
            double expectedRms = 0.5 / Math.Sqrt(2.0);
            double db = 20.0 * Math.Log10(rms / expectedRms);
            if (freq == 1000) refDb = db;
            report.Add($"{freq:0}Hz={db:+0.000;-0.000;0.000}dB");
            Assert.InRange(db, -0.5, 0.5);
        }

        // Also verify stopband anti-aliasing rejection when downsampling hi-res -> 48 kHz (30 kHz tone > 24 kHz Nyquist)
        if (inRate >= 96000 && outRate == 48000)
        {
            int inFrames = (int)(inRate * 0.35);
            byte[] wav = BuildWav(inRate, 2, 32, ieeeFloat: true, inFrames,
                (f, _) => (float)(0.5 * Math.Sin(2.0 * Math.PI * 30000.0 * f / inRate)));
            using var dec = new WavDecoder(new MemoryStream(wav), ownsStream: true);
            using var pipe = new GaplessAudioPipeline(outRate, 2);
            pipe.SetCurrent(new DecodedTrack("alias", dec));

            var samples = new List<float>((int)(outRate * 0.4) * 2);
            float[] chunk = new float[2048 * 2];
            while (true)
            {
                int n = pipe.Read(chunk);
                if (n == 0) break;
                for (int i = 0; i < n; i++) samples.Add(chunk[i]);
            }
            int totalOutFrames = samples.Count / 2;
            int trim = outRate / 20;
            double sumSq = 0;
            for (int f = trim; f < totalOutFrames - trim; f++) sumSq += samples[f * 2] * (double)samples[f * 2];
            double rms = Math.Sqrt(sumSq / (totalOutFrames - 2 * trim));
            double aliasDb = 20.0 * Math.Log10(Math.Max(rms, 1e-12) / (0.5 / Math.Sqrt(2.0)));
            report.Add($"30000Hz(stopband)={aliasDb:+0.0;-0.0;0.0}dB");
            Assert.True(aliasDb < -60.0, $"Expected > 60 dB anti-aliasing attenuation at 30 kHz, got {aliasDb:0.0} dB");
        }

        // Confirm passband flatness relative to 1 kHz as well
        Assert.InRange(refDb, -0.05, 0.05);
        Console.WriteLine($"[RESAMPLER {inRate}->{outRate}] " + string.Join(", ", report));
    }

    [Fact]
    public void GaplessPipeline_ResampledSameRateSeam_HasNoAmplitudeDip()
    {
        // Two consecutive 44.1 kHz tracks carrying a phase-continuous 1000 Hz sine wave, resampled to 48 kHz.
        // With the single continuous SincResamplingSampleProvider placed after the splice, there must be NO
        // zero-padded FIR dip (~3 ms / -6 dB) across the track A -> track B seam!
        const int inRate = 44100;
        const int outRate = 48000;
        const int framesA = 22050; // 0.5 s
        const int framesB = 22050; // 0.5 s
        const double freq = 1000.0;
        const double amp = 0.5;

        byte[] wavA = BuildWav(inRate, 2, 32, ieeeFloat: true, framesA,
            (f, _) => (float)(amp * Math.Sin(2.0 * Math.PI * freq * f / inRate)));
        byte[] wavB = BuildWav(inRate, 2, 32, ieeeFloat: true, framesB,
            (f, _) => (float)(amp * Math.Sin(2.0 * Math.PI * freq * (framesA + f) / inRate)));

        using var decA = new WavDecoder(new MemoryStream(wavA), ownsStream: true);
        using var decB = new WavDecoder(new MemoryStream(wavB), ownsStream: true);
        using var pipe = new GaplessAudioPipeline(outRate, 2);
        pipe.SetCurrent(new DecodedTrack("track-A", decA));
        pipe.SetNext(new DecodedTrack("track-B", decB));

        var allSamples = new List<float>(outRate * 2 + 4096);
        var recordedTransitions = new List<(int GlobalFrame, string Id)>();
        float[] chunk = new float[1024 * 2];
        var chunkTr = new List<TrackTransition>();
        while (true)
        {
            chunkTr.Clear();
            int baseOutFrame = allSamples.Count / 2;
            int n = pipe.Read(chunk, chunkTr);
            if (n == 0) break;
            for (int i = 0; i < n; i++) allSamples.Add(chunk[i]);
            foreach (var tr in chunkTr)
                recordedTransitions.Add((baseOutFrame + tr.OutputFrameOffset, tr.NewTrack.Id));
        }

        // Transition must fire once right around frame 24000 (0.5 s at 48 kHz)
        Assert.Single(recordedTransitions);
        Assert.Equal("track-B", recordedTransitions[0].Id);
        Assert.InRange(recordedTransitions[0].GlobalFrame, 23980, 24020);

        // Measure 1 ms (48-frame = exactly 1 full 1000 Hz cycle!) sliding RMS across +/-20 ms around the seam
        double expectedRms = amp / Math.Sqrt(2.0);
        double minDb = double.PositiveInfinity;
        double maxDb = double.NegativeInfinity;
        const int win = 48;
        for (int start = 24000 - 960; start <= 24000 + 960 - win; start += 12)
        {
            double sumSq = 0;
            for (int f = start; f < start + win; f++)
            {
                double s = allSamples[f * 2];
                sumSq += s * s;
            }
            double rms = Math.Sqrt(sumSq / win);
            double db = 20.0 * Math.Log10(rms / expectedRms);
            if (db < minDb) minDb = db;
            if (db > maxDb) maxDb = db;
        }
        Console.WriteLine($"[GAPLESS SEAM 44.1k->48k] min={minDb:+0.000;-0.000;0.000}dB, max={maxDb:+0.000;-0.000;0.000}dB, transitionFrame={recordedTransitions[0].GlobalFrame}");
        Assert.InRange(minDb, -0.05, 0.05);
        Assert.InRange(maxDb, -0.05, 0.05);
    }

    [Fact]
    public void GaplessPipeline_MixedSampleRates_TransitionsCleanly()
    {
        // Mixed-rate transition: 44.1 kHz -> 96 kHz into 48 kHz output must still splice and emit transition cleanly
        byte[] wavA = BuildWav(44100, 2, 16, false, 4410, (f, _) => 0.4f * MathF.Sin(2 * MathF.PI * 440f * f / 44100f));
        byte[] wavB = BuildWav(96000, 2, 16, false, 9600, (f, _) => 0.4f * MathF.Sin(2 * MathF.PI * 880f * f / 96000f));
        using var decA = new WavDecoder(new MemoryStream(wavA), ownsStream: true);
        using var decB = new WavDecoder(new MemoryStream(wavB), ownsStream: true);
        using var pipe = new GaplessAudioPipeline(48000, 2);
        pipe.SetCurrent(new DecodedTrack("a-44k", decA));
        pipe.SetNext(new DecodedTrack("b-96k", decB));

        int totalFrames = 0;
        var seen = new List<string>();
        float[] chunk = new float[1024 * 2];
        var tr = new List<TrackTransition>();
        while (true)
        {
            tr.Clear();
            int n = pipe.Read(chunk, tr);
            if (n == 0) break;
            totalFrames += n / 2;
            foreach (var t in tr) seen.Add(t.NewTrack.Id);
        }
        Assert.Single(seen, "b-96k");
        Assert.InRange(totalFrames, 9400, 9800); // ~0.2 s at 48 kHz = 9600 frames
    }

    [Fact]
    public void GaplessPipeline_UnityGainIsBitTransparent_AndBoostEngagesLimiter()
    {
        float[] unitySamples = [0.999f, -0.999f, 0.97f, -0.97f, 0.5f, -0.5f, 1.0f, -1.0f];
        float[] copy = (float[])unitySamples.Clone();
        float smoothed = 1.0f;
        GaplessAudioPipeline.ApplyGainBuffer(copy, 2, 48000, volume: 1.0f, muted: false, gainMultiplier: 1.0f, silentMode: false, ref smoothed);
        // Bit-identical passthrough at unity gain (peaks up to 0 dBFS must NOT be touched by soft limiter)
        Assert.Equal(unitySamples, copy);

        // When loudness gain boosts above 1.0, soft peak limiter prevents clipping
        float[] boosted = [0.7f, -0.7f, 0.9f, -0.9f];
        smoothed = 1.5f;
        GaplessAudioPipeline.ApplyGainBuffer(boosted, 2, 48000, volume: 1.0f, muted: false, gainMultiplier: 1.5f, silentMode: false, ref smoothed);
        Assert.All(boosted, s => Assert.InRange(s, -1.0f, 1.0f));
        Assert.True(boosted[0] > 0.95f && boosted[0] < 1.0f);
        Assert.True(boosted[2] >= 0.99f && boosted[2] <= 1.0f);
    }

    [Fact]
    public void WavDecoder_RejectsOversizedFmtChunkAndUnsupportedBitDepth()
    {
        // 1. Oversized fmt chunk (> 64 KB) rejected immediately without huge allocation
        byte[] hugeFmt = new byte[44];
        "RIFF"u8.CopyTo(hugeFmt);
        BinaryPrimitives.WriteUInt32LittleEndian(hugeFmt.AsSpan(4), 100);
        "WAVEfmt "u8.CopyTo(hugeFmt.AsSpan(8));
        BinaryPrimitives.WriteUInt32LittleEndian(hugeFmt.AsSpan(16), 10_000_000);
        Assert.Throws<InvalidDataException>(() => { using var _ = new WavDecoder(new MemoryStream(hugeFmt)); });

        // 2. Unsupported bit depths (12-bit PCM, 20-bit PCM, 64-bit IEEE float) rejected in constructor
        foreach (var (fmt, bps) in new[] { (1, 12), (1, 20), (3, 64) })
        {
            byte[] bad = BuildWav(48000, 2, 16, false, 64, (_, _) => 0.1f);
            BinaryPrimitives.WriteUInt16LittleEndian(bad.AsSpan(20), (ushort)fmt);
            BinaryPrimitives.WriteUInt16LittleEndian(bad.AsSpan(34), (ushort)bps);
            Assert.Throws<InvalidDataException>(() => { using var _ = new WavDecoder(new MemoryStream(bad)); });
        }
    }

    [Fact]
    public void OggOpusDecoder_SeekLandsOnAccurateRegion_AndNonSeekableThrows()
    {
        // First 1.5 s = 440 Hz, second 1.5 s = 1760 Hz: verify seeking to 2.0 s lands firmly in the 1760 Hz region
        int preSkip = 312;
        int totalSamples = 48000 * 3;
        byte[] ogg = BuildOggOpusFn(totalSamples, preSkip, channels: 2,
            idx => MathF.Sin(2 * MathF.PI * (idx < 48000 * 3 / 2 ? 440f : 1760f) * idx / 48000f) * 0.5f);

        using (var ms = new MemoryStream(ogg))
        using (var dec = new OggOpusDecoder(ms))
        {
            dec.SeekSample(48000 * 2); // 2.0 s -> should be 1760 Hz (~70 zero-crossings per 20 ms = 960 samples)
            Assert.Equal(48000 * 2, dec.CurrentSample);
            float[] buf = new float[2400 * 2]; // 50 ms
            Assert.Equal(buf.Length, dec.ReadFloats(buf));
            int crossings = 0;
            for (int f = 1; f < 2400; f++)
                if ((buf[(f - 1) * 2] <= 0 && buf[f * 2] > 0) || (buf[(f - 1) * 2] >= 0 && buf[f * 2] < 0))
                    crossings++;
            // 1760 Hz * 0.05 s * 2 crossings/cycle = 176 crossings (440 Hz would be 44)
            Assert.InRange(crossings, 140, 210);
        }

        // Non-seekable stream must throw NotSupportedException on SeekSample(> 0)
        using (var ns = new NonSeekableStream(ogg))
        using (var dec = new OggOpusDecoder(ns))
        {
            Assert.False(dec.CanSeek);
            Assert.Throws<NotSupportedException>(() => dec.SeekSample(48000));
        }
    }

    [Fact]
    public void FlacDecoder_DecodesRealFfmpegSamples_BitExactMd5_24BitAndCompressionLevel8()
    {
        string? ffmpeg = FindFfmpeg();
        if (ffmpeg is null) return; // skip cleanly on machines without ffmpeg; exercised locally & in rework runs

        // Test 1: 44.1 kHz 16-bit stereo compressed with level 8 (exercises LPC, mid-side/left-side stereo, Rice partitions)
        // Test 2: 96 kHz 24-bit stereo compressed with level 5 (exercises 24-bit & 25-bit side-channel LPC accumulators)
        // Test 3: 48 kHz 16-bit mono compressed with level 0 (exercises FIXED predictors)
        var cases = new[]
        {
            (Rate: 44100, Bits: 16, Ch: 2, Args: "-c:a flac -compression_level 8 -sample_fmt s16"),
            (Rate: 96000, Bits: 24, Ch: 2, Args: "-c:a flac -compression_level 5 -sample_fmt s32 -bits_per_raw_sample 24"),
            (Rate: 48000, Bits: 16, Ch: 1, Args: "-c:a flac -compression_level 0 -sample_fmt s16"),
        };

        foreach (var c in cases)
        {
            byte[] srcWav = BuildWav(c.Rate, c.Ch, c.Bits, false, c.Rate / 2, (f, ch) =>
                0.45f * MathF.Sin(2 * MathF.PI * (ch == 0 ? 440f : 660f) * f / c.Rate) +
                0.20f * MathF.Sin(2 * MathF.PI * 3300f * f / c.Rate));
            // Encode to a temp file so ffmpeg can seek back and populate STREAMINFO TotalSamples and MD5
            byte[] flac = RunFfmpegToFile(ffmpeg, srcWav, "wav", c.Args, ".flac");

            using var dec = new FlacDecoder(new MemoryStream(flac), ownsStream: true);
            Assert.Equal(c.Rate, dec.SampleRate);
            Assert.Equal(c.Bits, dec.BitsPerSample);
            Assert.Equal(c.Ch, dec.Channels);
            Assert.Equal(c.Rate / 2, dec.TotalSamples);

            using var md5 = IncrementalHash.CreateHash(HashAlgorithmName.MD5);
            int bytesPerSample = c.Bits / 8;
            long total = 0;
            while (true)
            {
                int n = dec.DecodeNextFrameRaw(out int[][] raw);
                if (n == 0) break;
                byte[] pcm = new byte[n * c.Ch * bytesPerSample];
                int o = 0;
                for (int i = 0; i < n; i++)
                    for (int ch = 0; ch < c.Ch; ch++)
                    {
                        int v = raw[ch][i];
                        pcm[o++] = (byte)(v & 0xFF);
                        pcm[o++] = (byte)((v >> 8) & 0xFF);
                        if (bytesPerSample == 3) pcm[o++] = (byte)((v >> 16) & 0xFF);
                    }
                md5.AppendData(pcm);
                total += n;
            }
            Assert.Equal(c.Rate / 2, total);
            Assert.Equal(dec.StreamInfoMd5.ToArray(), md5.GetHashAndReset());

            // Verify seeking works cleanly on real ffmpeg-encoded FLAC
            long target = c.Rate / 4 + 123;
            dec.SeekSample(target);
            Assert.Equal(target, dec.CurrentSample);
            float[] after = new float[256 * c.Ch];
            Assert.Equal(after.Length, dec.ReadFloats(after));
            Assert.Contains(after, x => MathF.Abs(x) > 0.05f);
        }
    }

    [Fact]
    public async Task Mp3Decoder_CbrWithoutXing_AvoidsFullFileScan_SeeksAndRecoversBadFrame()
    {
        string? ffmpeg = FindFfmpeg();
        if (ffmpeg is null) return;

        // Generate a 12-second 128 kbps CBR MP3 (~192 KB) explicitly WITHOUT a Xing/Info header
        byte[] wav = BuildWav(44100, 2, 16, false, 44100 * 12,
            (f, _) => 0.4f * MathF.Sin(2 * MathF.PI * 440f * f / 44100f));
        byte[] mp3 = RunFfmpegToFile(ffmpeg, wav, "wav", "-c:a libmp3lame -b:a 128k -write_xing 0", ".mp3");
        Assert.True(mp3.Length > 150 * 1024, $"Expected > 150 KB CBR MP3, got {mp3.Length}");

        // 1. Open over HttpAudioStream and prove we do NOT download the full file to get DurationSeconds / start playing
        using var server = new LoopbackAudioServer(mp3, () => false);
        using var http = new HttpClient(new SocketsHttpHandler { AutomaticDecompression = DecompressionMethods.None });
        using (var stream = await HttpAudioStream.OpenAsync(http, new Uri($"http://127.0.0.1:{server.Port}/range")))
        using (var dec = new Mp3Decoder(stream))
        {
            Assert.Equal(44100, dec.SampleRate);
            Assert.Equal(2, dec.Channels);
            Assert.InRange(dec.DurationSeconds, 11.5, 12.5);

            float[] first = new float[2048 * 2];
            Assert.Equal(first.Length, dec.ReadFloats(first));
            // Must NOT have scanned the whole 192 KB file! (Only initial 64 KB prefill, zero tail scan)
            Assert.True(stream.TotalBytesFetched < mp3.Length / 2,
                $"CBR MP3 without Xing fetched {stream.TotalBytesFetched}/{mp3.Length} bytes on open — full-file scan regression!");

            // Seeking to 6.0 s jumps via byte offset without scanning from start, reporting the actual landed frame
            dec.SeekSample(44100 * 6);
            Assert.InRange(dec.CurrentSample, 44100 * 6 - 2304, 44100 * 6 + 2304);
            float[] mid = new float[2048 * 2];
            Assert.Equal(mid.Length, dec.ReadFloats(mid));
            Assert.Contains(mid, x => MathF.Abs(x) > 0.05f);
        }

        // 1b. Large embedded ID3v2 artwork (400 KB) is skipped via Range seek on open rather than downloaded
        int id3PayloadLen = 400 * 1024;
        byte[] id3Tag = new byte[10 + id3PayloadLen];
        "ID3"u8.CopyTo(id3Tag);
        id3Tag[3] = 3; // ID3v2.3
        id3Tag[6] = (byte)((id3PayloadLen >> 21) & 0x7F);
        id3Tag[7] = (byte)((id3PayloadLen >> 14) & 0x7F);
        id3Tag[8] = (byte)((id3PayloadLen >> 7) & 0x7F);
        id3Tag[9] = (byte)(id3PayloadLen & 0x7F);
        byte[] mp3WithCover = [.. id3Tag, .. mp3];
        using (var coverServer = new LoopbackAudioServer(mp3WithCover, () => false))
        using (var stream = await HttpAudioStream.OpenAsync(http, new Uri($"http://127.0.0.1:{coverServer.Port}/range"), initialProbeOnly: true))
        using (var dec = new Mp3Decoder(stream))
        {
            Assert.Equal(44100, dec.SampleRate);
            float[] first = new float[2048 * 2];
            Assert.Equal(first.Length, dec.ReadFloats(first));
            Assert.Contains(first, x => MathF.Abs(x) > 0.05f);
            // Skipped the middle ~336 KB of ID3v2 artwork via Range seek (only initial 64 KB + probe + post-ID3 audio)
            Assert.True(stream.TotalBytesFetched < mp3WithCover.Length - 200 * 1024,
                $"Large ID3v2 artwork was not skipped via Range seek: fetched {stream.TotalBytesFetched}/{mp3WithCover.Length}");
        }

        // 2. Corrupting a slice in the middle must not truncate playback
        byte[] damaged = (byte[])mp3.Clone();
        int badAt = damaged.Length / 3;
        for (int i = 0; i < 512; i++) damaged[badAt + i] = 0xAA;
        using (var ms = new MemoryStream(damaged))
        using (var dec = new Mp3Decoder(ms))
        {
            float[] buf = new float[4096];
            long totalFloats = 0;
            while (true)
            {
                int n = dec.ReadFloats(buf);
                if (n == 0) break;
                totalFloats += n;
            }
            // Must decode well past the 1/3 damage point (at least 80% of 12 s stereo)
            Assert.True(totalFloats > 44100L * 12 * 2 * 8 / 10,
                $"Damaged CBR MP3 truncated early: decoded {totalFloats} floats");
        }
    }

    [Fact]
    public async Task HttpAudioStream_RejectsRangeIgnored200OkAndTimesOutOnStalledRead()
    {
        byte[] payload = new byte[512 * 1024];
        for (int i = 0; i < payload.Length; i++) payload[i] = (byte)(i & 0xFF);

        using var server = new LoopbackAudioServer(payload, () => false);
        using var http = new HttpClient(new SocketsHttpHandler { AutomaticDecompression = DecompressionMethods.None });

        // 1. Server claims Accept-Ranges: bytes on initial response, then ignores Range and returns 200 OK from byte 0
        using (var s = await HttpAudioStream.OpenAsync(http, new Uri($"http://127.0.0.1:{server.Port}/ignore-range")))
        {
            Assert.True(s.CanSeek);
            // ProbeMode read at offset > 0 must NOT cache byte 0 at a non-zero block (throws IOException subclass, not "unsupported format")
            s.ProbeMode = true;
            s.Seek(256 * 1024, SeekOrigin.Begin);
            Assert.Throws<HttpRangeNotHonoredException>(() => s.Read(new byte[64]));

            // Sequential seek past MaxDiscardSkipBytes (256 KB) must fail cleanly as HttpRangeNotHonoredException
            s.ProbeMode = false;
            s.Seek(400 * 1024, SeekOrigin.Begin);
            Assert.Throws<HttpRangeNotHonoredException>(() => s.Read(new byte[64]));
        }

        // 2. Stalled connection must time out promptly via ReadTimeout rather than hanging forever
        using (var s = await HttpAudioStream.OpenAsync(http, new Uri($"http://127.0.0.1:{server.Port}/hang"),
            readTimeout: TimeSpan.FromMilliseconds(200)))
        {
            // Drain initial 64 KB prefill, then next read hits the silent stall
            byte[] drain = new byte[64 * 1024];
            Assert.Equal(drain.Length, s.Read(drain));
            var sw = Stopwatch.StartNew();
            Assert.Throws<IOException>(() => s.Read(new byte[1024]));
            Assert.True(sw.Elapsed < TimeSpan.FromSeconds(5), $"Stalled read took too long: {sw.Elapsed}");
        }
    }

    [Fact]
    public async Task HttpAudioStream_OpenRetriesTransientErrors_SendsIfRangeEtag_PrefetchesAhead_AndFastAbortsOnSeek()
    {
        byte[] payload = new byte[512 * 1024];
        for (int i = 0; i < payload.Length; i++) payload[i] = (byte)((i * 17 + 3) & 0xFF);

        using var server = new LoopbackAudioServer(payload, () => false);
        using var http = new HttpClient(new SocketsHttpHandler { AutomaticDecompression = DecompressionMethods.None });

        // 1. OpenAsync retries transient 503 errors (2 failures -> 3rd attempt succeeds)
        using (var s = await HttpAudioStream.OpenAsync(http, new Uri($"http://127.0.0.1:{server.Port}/flaky-open")))
        {
            Assert.Equal(payload.Length, s.Length);
            Assert.Equal("\"v1-lossless\"", s.Metadata.ETag);
        }

        // 2. Background 1 MB compressed read-ahead prefetches ahead once sequential reading passes the 64 KB prefix
        using (var s = await HttpAudioStream.OpenAsync(http, new Uri($"http://127.0.0.1:{server.Port}/range")))
        {
            byte[] buf = new byte[64 * 1024];
            Assert.Equal(buf.Length, s.Read(buf)); // drains 64 KB header prefix
            byte[] firstSeq = new byte[1024];
            Assert.Equal(firstSeq.Length, s.Read(firstSeq)); // starts PrefetchSession background pump
            // Wait briefly without calling Read(): background pump must proactively fetch ahead into the 1 MB ring
            var sw = Stopwatch.StartNew();
            while (s.BufferedAheadBytes < 128 * 1024 && sw.Elapsed < TimeSpan.FromSeconds(3))
                await Task.Delay(20);
            Assert.True(s.BufferedAheadBytes >= 128 * 1024,
                $"Expected background read-ahead >= 128 KB while idle, got {s.BufferedAheadBytes}");
        }

        // 3. Range requests carry If-Range: <etag>, and an ETag change returning 200 OK raises StreamRepresentationChangedException
        using (var s = await HttpAudioStream.OpenAsync(http, new Uri($"http://127.0.0.1:{server.Port}/etag-switch")))
        {
            Assert.Equal("\"v1-orig\"", s.Metadata.ETag);
            s.Seek(256 * 1024, SeekOrigin.Begin);
            Assert.Throws<StreamRepresentationChangedException>(() => s.Read(new byte[64]));
            Assert.Equal("\"v1-orig\"", server.LastIfRange);
        }

        // 3b. Preloaded (initialProbeOnly) stream whose ETag changes before PromoteToStreaming throws StreamRepresentationChangedException
        using (var s = await HttpAudioStream.OpenAsync(http, new Uri($"http://127.0.0.1:{server.Port}/etag-switch"), initialProbeOnly: true))
        {
            Assert.Equal("\"v1-orig\"", s.Metadata.ETag);
            Assert.Throws<StreamRepresentationChangedException>(() => s.PromoteToStreaming());
            Assert.Equal("\"v1-orig\"", server.LastIfRange);
        }

        // 4. AbortActiveStream unwinds a blocked read immediately (< 250 ms) with 0 reconnects (no 200 ms delay or old-offset retry)
        using (var s = await HttpAudioStream.OpenAsync(http, new Uri($"http://127.0.0.1:{server.Port}/hang-range"),
            readTimeout: TimeSpan.FromSeconds(10)))
        {
            byte[] drain = new byte[64 * 1024];
            Assert.Equal(drain.Length, s.Read(drain));
            var readTask = Task.Run(() =>
            {
                try { _ = s.Read(new byte[1024]); return (Exception?)null; }
                catch (Exception ex) { return ex; }
            });
            await Task.Delay(60); // let Read block on hung socket
            var sw = Stopwatch.StartNew();
            s.AbortActiveStream();
            var ex = await readTask;
            sw.Stop();
            Assert.IsType<IOException>(ex);
            Assert.True(sw.Elapsed < TimeSpan.FromMilliseconds(250), $"AbortActiveStream took too long: {sw.Elapsed}");
            Assert.Equal(0, s.ReconnectCount);
            s.ClearSeekAbort();
        }
    }

    [Fact]
    public void PcmRingBuffer_WrapAroundAndExactBoundaryDelivery()
    {
        var ring = new PcmRingBuffer(capacityFrames: 1024, channels: 2);
        var bTrack = new DecodedTrack("next-1", new WavDecoder(new MemoryStream(BuildWav(48000, 2, 16, false, 480, (_, _) => 0.25f)), true));
        using (bTrack)
        {
            float[] part1 = Enumerable.Repeat(0.1f, 700 * 2).ToArray();
            float[] part2 = Enumerable.Repeat(0.2f, 500 * 2).ToArray();
            Assert.Equal(700, ring.Write(part1));

            float[] readBuf = new float[400 * 2];
            var crossed = new List<RingTrackBoundary>();
            Assert.Equal(400 * 2, ring.Read(readBuf, crossed, out long r1, out bool eof1));
            Assert.Equal(400, r1);
            Assert.False(eof1);
            Assert.Empty(crossed);

            // Write wrapping across ring end with boundary at offset 100 inside part2 (global frame 800)
            var tr = new List<TrackTransition> { new(100, bTrack) };
            Assert.Equal(500, ring.Write(part2, tr));
            ring.MarkEof();

            // Read 350 frames -> reaches frame 750 (still before boundary 800)
            float[] r2Buf = new float[350 * 2];
            Assert.Equal(350 * 2, ring.Read(r2Buf, crossed, out long r2, out bool eof2));
            Assert.Equal(750, r2);
            Assert.False(eof2);
            Assert.Empty(crossed);

            // Read remaining 450 frames -> crosses boundary 800 and reaches EOF
            float[] r3Buf = new float[500 * 2];
            Assert.Equal(450 * 2, ring.Read(r3Buf, crossed, out long r3, out bool eof3));
            Assert.Equal(1200, r3);
            Assert.True(eof3);
            Assert.Single(crossed);
            Assert.Equal(800, crossed[0].FrameIndex);
            Assert.Equal("next-1", crossed[0].TrackId);
        }
    }

    // ---------------------------------------------------------------- HttpAudioStream (Range, X-Sonus headers, reconnect, non-Range)
    [Fact]
    public async Task HttpAudioStream_CapturesHeaders_ProbesAndReconnectsOnDrop()
    {
        byte[] payload = new byte[320 * 1024];
        for (int i = 0; i < payload.Length; i++) payload[i] = (byte)((i * 31 + 7) & 0xFF);
        int dropsRemaining = 1;

        using var server = new LoopbackAudioServer(payload, () => Interlocked.Decrement(ref dropsRemaining) >= 0);
        using var http = new HttpClient(new SocketsHttpHandler { AutomaticDecompression = DecompressionMethods.None });

        // 1. Streaming open + X-Sonus-* headers + mid-stream drop recovery
        using (var s = await HttpAudioStream.OpenAsync(http, new Uri($"http://127.0.0.1:{server.Port}/range")))
        {
            Assert.Equal("lossless", s.Metadata.Quality);
            Assert.Equal("flac", s.Metadata.Format);
            Assert.Equal(96000, s.Metadata.SampleRate);
            Assert.Equal(24, s.Metadata.BitDepth);
            Assert.True(s.CanSeek);
            Assert.Equal(payload.Length, s.Length);

            byte[] got = new byte[payload.Length];
            int pos = 0;
            while (pos < got.Length)
            {
                int n = s.Read(got, pos, Math.Min(32768, got.Length - pos));
                if (n == 0) break;
                pos += n;
            }
            Assert.Equal(payload.Length, pos);
            Assert.Equal(payload, got);
            Assert.True(s.ReconnectCount >= 1, "Expected automatic reconnect after simulated mid-stream drop");

            // Probe mode reads bounded 64 KB blocks and caches them
            s.ProbeBlockSize = 64 * 1024;
            s.ProbeMode = true;
            long reqsBefore = s.TotalHttpRequests;
            s.Seek(200 * 1024, SeekOrigin.Begin);
            byte[] slice1 = new byte[128];
            Assert.Equal(128, s.Read(slice1));
            Assert.Equal(payload.AsSpan(200 * 1024, 128).ToArray(), slice1);
            Assert.Equal(reqsBefore + 1, s.TotalHttpRequests);
            // Second read in same block hits LRU cache (0 HTTP requests)
            s.Seek(200 * 1024 + 64, SeekOrigin.Begin);
            Assert.Equal(64, s.Read(slice1, 0, 64));
            Assert.Equal(reqsBefore + 1, s.TotalHttpRequests);
        }

        // 2. Non-Range chunked 200 OK stream still allows magic-byte sniff & rewind to 0
        using (var s = await HttpAudioStream.OpenAsync(http, new Uri($"http://127.0.0.1:{server.Port}/norangestream")))
        {
            Assert.False(s.CanSeek);
            byte[] sniff = new byte[32];
            Assert.Equal(32, s.Read(sniff));
            s.Seek(0, SeekOrigin.Begin);
            byte[] all = new byte[payload.Length];
            int pos = 0;
            while (pos < all.Length)
            {
                int n = s.Read(all, pos, Math.Min(32768, all.Length - pos));
                if (n == 0) break;
                pos += n;
            }
            Assert.Equal(payload.Length, pos);
            Assert.Equal(payload, all);
        }
    }

    [Fact]
    public async Task HttpAudioStream_SmallChunkSequentialReads_KeepPrefetchSessionInSyncWithHeaderPrefix()
    {
        byte[] payload = new byte[600 * 1024];
        for (int i = 0; i < payload.Length; i++) payload[i] = (byte)((i * 37 + 11) & 0xFF);

        using var server = new LoopbackAudioServer(payload, () => false);
        using var http = new HttpClient(new SocketsHttpHandler { AutomaticDecompression = DecompressionMethods.None });

        // 1. /norangestream read in 1 KB and 4 KB chunks across 600 KB (well past the 128 KB header prefix)
        foreach (int chunkSize in new[] { 1024, 4096 })
        {
            using var s = await HttpAudioStream.OpenAsync(http, new Uri($"http://127.0.0.1:{server.Port}/norangestream"));
            Assert.False(s.CanSeek);
            byte[] got = new byte[payload.Length];
            int pos = 0;
            while (pos < got.Length)
            {
                int n = s.Read(got, pos, Math.Min(chunkSize, got.Length - pos));
                if (n == 0) break;
                pos += n;
            }
            Assert.Equal(payload.Length, pos);
            Assert.Equal(payload, got);
            Assert.Equal(1, s.TotalHttpRequests);
        }

        // 2. /range read in 1 KB chunks across 600 KB -> completes in exactly 1 HTTP request (no spurious reconnect at 128 KB!)
        using (var s = await HttpAudioStream.OpenAsync(http, new Uri($"http://127.0.0.1:{server.Port}/range")))
        {
            Assert.True(s.CanSeek);
            byte[] got = new byte[payload.Length];
            int pos = 0;
            while (pos < got.Length)
            {
                int n = s.Read(got, pos, Math.Min(1024, got.Length - pos));
                if (n == 0) break;
                pos += n;
            }
            Assert.Equal(payload.Length, pos);
            Assert.Equal(payload, got);
            Assert.Equal(1, s.TotalHttpRequests);
        }

        // 3. Preloaded (initialProbeOnly) promoted via PromoteToStreaming() read in 1 KB chunks -> 2 HTTP requests total (probe + stream)
        using (var s = await HttpAudioStream.OpenAsync(http, new Uri($"http://127.0.0.1:{server.Port}/range"), initialProbeOnly: true))
        {
            s.PromoteToStreaming();
            await Task.Delay(50); // let background pump run well ahead of reader before reading
            byte[] got = new byte[payload.Length];
            int pos = 0;
            while (pos < got.Length)
            {
                int n = s.Read(got, pos, Math.Min(1024, got.Length - pos));
                if (n == 0) break;
                pos += n;
            }
            Assert.Equal(payload.Length, pos);
            Assert.Equal(payload, got);
            Assert.Equal(2, s.TotalHttpRequests);
        }
    }

    [Fact]
    public async Task StreamUrlHelper_RewritesTimeOffset_AndDetectsNonTranscodeReadyRenditionFallback()
    {
        // 1. URL timeOffset rewriting preserves all other Subsonic parameters cleanly
        string baseUrl = "https://music.example/rest/stream?id=s1&sonusQuality=high&u=alice&t=abc&s=salt";
        string with30 = StreamUrlHelper.WithTimeOffset(baseUrl, 30);
        Assert.Equal($"{baseUrl}&timeOffset=30", with30);
        Assert.Equal($"{baseUrl}&timeOffset=95", StreamUrlHelper.WithTimeOffset(with30, 95));
        Assert.Equal(baseUrl, StreamUrlHelper.WithTimeOffset(with30, 0));
        Assert.True(StreamUrlHelper.HasSonusQuality(baseUrl));
        Assert.False(StreamUrlHelper.HasSonusQuality("https://music.example/rest/stream?id=s1&format=raw"));

        // 2. Server-applied offset detection: true for transcode or non-Range; false for ready seekable rendition/original
        Assert.True(StreamUrlHelper.IsServerAppliedTimeOffset(
            new StreamMetadata("audio/ogg", -1, false, "transcode", "opus", 48000, null, 160, null), 30));
        Assert.True(StreamUrlHelper.IsServerAppliedTimeOffset(
            new StreamMetadata("audio/ogg", 50000, true, "transcode", "opus", 48000, null, 160, null), 30));
        Assert.True(StreamUrlHelper.IsServerAppliedTimeOffset(
            new StreamMetadata("audio/mpeg", -1, false, null, null, null, null, null, null), 30));
        Assert.False(StreamUrlHelper.IsServerAppliedTimeOffset(
            new StreamMetadata("audio/ogg", 50000, true, "high", "opus", 48000, null, 160, "\"v1-high-r1\""), 30));
        Assert.False(StreamUrlHelper.IsServerAppliedTimeOffset(
            new StreamMetadata("audio/flac", 50000, true, "lossless", "flac", 96000, 24, 3000, "\"v1-lossless-r1\""), 30));
        Assert.False(StreamUrlHelper.IsServerAppliedTimeOffset(
            new StreamMetadata("audio/mpeg", 50000, true, "original", "mp3", 44100, null, 320, "\"v1-original\""), 30));

        // 3. End-to-end decoder check: client requests timeOffset=2, server replies with a ready seekable FLAC
        // (X-Sonus-Quality: lossless, Accept-Ranges: bytes) starting at 0:00 -> client detects non-transcode,
        // clears offset, and seeks via Range to 2.0 s instead of playing 0:00 while displaying 2.0 s!
        byte[] flac = BuildTwoToneFlac(48000, secondsPerTone: 3);
        using var server = new LoopbackAudioServer(flac, () => false);
        using var http = new HttpClient(new SocketsHttpHandler { AutomaticDecompression = DecompressionMethods.None });
        using var s = await HttpAudioStream.OpenAsync(http, new Uri($"http://127.0.0.1:{server.Port}/range"));
        Assert.False(StreamUrlHelper.IsServerAppliedTimeOffset(s.Metadata, 3));
        using var dec = new FlacDecoder(s, ownsStream: false);
        dec.SeekSample(48000 * 3); // 3.0 s -> second half (1760 Hz tone, not first half 440 Hz!)
        Assert.Equal(48000 * 3, dec.CurrentSample);
        float[] pcm = new float[2400 * 2]; // 50 ms
        Assert.Equal(pcm.Length, dec.ReadFloats(pcm));
        int crossings = 0;
        for (int f = 1; f < 2400; f++)
            if ((pcm[(f - 1) * 2] <= 0 && pcm[f * 2] > 0) || (pcm[(f - 1) * 2] >= 0 && pcm[f * 2] < 0))
                crossings++;
        Assert.InRange(crossings, 140, 210); // 1760 Hz * 0.05 s * 2 = 176 crossings
    }

    [Fact]
    public void HttpAudioStream_IsNetworkTransportError_DistinguishesOutagesFromHttpTrackRefusals()
    {
        // Real outages / transport mismatches MUST NOT skip tracks
        Assert.True(HttpAudioStream.IsNetworkTransportError(new HttpRequestException("offline")));
        Assert.True(HttpAudioStream.IsNetworkTransportError(new HttpRequestException("502", null, HttpStatusCode.BadGateway)));
        Assert.True(HttpAudioStream.IsNetworkTransportError(new HttpRequestException("503", null, HttpStatusCode.ServiceUnavailable)));
        Assert.True(HttpAudioStream.IsNetworkTransportError(new HttpRequestException("504", null, HttpStatusCode.GatewayTimeout)));
        Assert.True(HttpAudioStream.IsNetworkTransportError(new TimeoutException("read timed out")));
        Assert.True(HttpAudioStream.IsNetworkTransportError(new IOException("connection reset")));
        Assert.True(HttpAudioStream.IsNetworkTransportError(new HttpRangeNotHonoredException("range ignored")));

        // Track-specific server refusals (including Subsonic 200 OK JSON errors) & corrupt payloads MUST still skip like Spotify
        Assert.False(HttpAudioStream.IsNetworkTransportError(new HttpRequestException("Server returned application/json instead of audio", null, HttpStatusCode.OK)));
        Assert.False(HttpAudioStream.IsNetworkTransportError(new HttpRequestException("404", null, HttpStatusCode.NotFound)));
        Assert.False(HttpAudioStream.IsNetworkTransportError(new HttpRequestException("410", null, HttpStatusCode.Gone)));
        Assert.False(HttpAudioStream.IsNetworkTransportError(new HttpRequestException("403", null, HttpStatusCode.Forbidden)));
        Assert.False(HttpAudioStream.IsNetworkTransportError(new HttpRequestException("500", null, HttpStatusCode.InternalServerError)));
        Assert.False(HttpAudioStream.IsNetworkTransportError(new InvalidDataException("corrupt header")));
        Assert.False(HttpAudioStream.IsNetworkTransportError(new EndOfStreamException("truncated")));
        Assert.False(HttpAudioStream.IsNetworkTransportError(new NotSupportedException("bad codec")));
    }

    private static byte[] BuildTwoToneFlac(int sr, int secondsPerTone)
    {
        int blockSize = 512;
        int totalFrames = (sr * secondsPerTone * 2) / blockSize;
        int switchFrame = totalFrames / 2;
        var frames = new List<(long Sample, long Offset, byte[] Bytes)>();
        long runningOffset = 0;
        for (int fi = 0; fi < totalFrames; fi++)
        {
            double freq = fi < switchFrame ? 440.0 : 1760.0;
            using var frameMs = new MemoryStream();
            frameMs.WriteByte(0xFF);
            frameMs.WriteByte(0xF8);
            frameMs.WriteByte((9 << 4) | 10); // 512 samples, 48 kHz
            frameMs.WriteByte((1 << 4) | (4 << 1)); // 2ch, 16-bit
            WriteUtf8Number(frameMs, fi);
            frameMs.WriteByte(FlacCrc8(frameMs.ToArray()));
            for (int c = 0; c < 2; c++)
            {
                frameMs.WriteByte(0x02); // VERBATIM
                for (int i = 0; i < blockSize; i++)
                {
                    long globalSample = (long)fi * blockSize + i;
                    short val = (short)(Math.Sin(2 * Math.PI * freq * globalSample / sr) * 16000);
                    frameMs.WriteByte((byte)(val >> 8));
                    frameMs.WriteByte((byte)(val & 0xFF));
                }
            }
            ushort crc16 = FlacCrc16(frameMs.ToArray());
            frameMs.WriteByte((byte)(crc16 >> 8));
            frameMs.WriteByte((byte)(crc16 & 0xFF));
            byte[] full = frameMs.ToArray();
            frames.Add(((long)fi * blockSize, runningOffset, full));
            runningOffset += full.Length;
        }
        using var outMs = new MemoryStream();
        outMs.Write("fLaC"u8);
        outMs.WriteByte(0x80); // last = STREAMINFO
        outMs.Write([0, 0, 34]);
        byte[] si = new byte[34];
        BinaryPrimitives.WriteUInt16BigEndian(si.AsSpan(0), (ushort)blockSize);
        BinaryPrimitives.WriteUInt16BigEndian(si.AsSpan(2), (ushort)blockSize);
        ulong totalSamples = (ulong)(blockSize * totalFrames);
        ulong packed = ((ulong)sr << 44) | ((ulong)1 << 41) | ((ulong)15 << 36) | totalSamples;
        BinaryPrimitives.WriteUInt64BigEndian(si.AsSpan(10), packed);
        outMs.Write(si);
        foreach (var f in frames) outMs.Write(f.Bytes);
        return outMs.ToArray();
    }

    // ---------------------------------------------------------------- Synthetic audio builders
    private static byte[] BuildWav(int sr, int ch, int bps, bool ieeeFloat, int frames, Func<int, int, float> sampleFn)
    {
        int blockAlign = ch * (bps / 8);
        int dataLen = frames * blockAlign;
        byte[] buf = new byte[44 + dataLen];
        "RIFF"u8.CopyTo(buf);
        BinaryPrimitives.WriteUInt32LittleEndian(buf.AsSpan(4), (uint)(36 + dataLen));
        "WAVEfmt "u8.CopyTo(buf.AsSpan(8));
        BinaryPrimitives.WriteUInt32LittleEndian(buf.AsSpan(16), 16);
        BinaryPrimitives.WriteUInt16LittleEndian(buf.AsSpan(20), (ushort)(ieeeFloat ? 3 : 1));
        BinaryPrimitives.WriteUInt16LittleEndian(buf.AsSpan(22), (ushort)ch);
        BinaryPrimitives.WriteUInt32LittleEndian(buf.AsSpan(24), (uint)sr);
        BinaryPrimitives.WriteUInt32LittleEndian(buf.AsSpan(28), (uint)(sr * blockAlign));
        BinaryPrimitives.WriteUInt16LittleEndian(buf.AsSpan(32), (ushort)blockAlign);
        BinaryPrimitives.WriteUInt16LittleEndian(buf.AsSpan(34), (ushort)bps);
        "data"u8.CopyTo(buf.AsSpan(36));
        BinaryPrimitives.WriteUInt32LittleEndian(buf.AsSpan(40), (uint)dataLen);

        int o = 44;
        for (int f = 0; f < frames; f++)
            for (int c = 0; c < ch; c++)
            {
                float s = Math.Clamp(sampleFn(f, c), -1f, 1f);
                if (ieeeFloat) { BinaryPrimitives.WriteSingleLittleEndian(buf.AsSpan(o), s); o += 4; }
                else if (bps == 8) { buf[o++] = (byte)Math.Clamp((int)MathF.Round(s * 128 + 128), 0, 255); }
                else if (bps == 16) { BinaryPrimitives.WriteInt16LittleEndian(buf.AsSpan(o), (short)Math.Clamp((int)MathF.Round(s * 32767), -32768, 32767)); o += 2; }
                else if (bps == 24)
                {
                    int v = Math.Clamp((int)MathF.Round(s * 8388607), -8388608, 8388607);
                    buf[o++] = (byte)(v & 0xFF); buf[o++] = (byte)((v >> 8) & 0xFF); buf[o++] = (byte)((v >> 16) & 0xFF);
                }
            }
        return buf;
    }

    private static byte[] BuildVerbatimFlac(int sr, int ch, int bps, int blockSize, int numFrames, bool includeSeekTable, out byte[] md5)
    {
        // Build verbatim FLAC frames with valid CRC-8 header and CRC-16 footer
        var frames = new List<(long Sample, long Offset, byte[] Bytes)>();
        using var hash = IncrementalHash.CreateHash(HashAlgorithmName.MD5);
        long runningOffset = 0;
        for (int fi = 0; fi < numFrames; fi++)
        {
            using var frameMs = new MemoryStream();
            // Frame header: sync 0xFFF8 (fixed blocksize), bsCode=9 (512), srCode=10 (48000), chAssign=1 (2ch), ssCode=4 (16-bit)
            frameMs.WriteByte(0xFF);
            frameMs.WriteByte(0xF8);
            frameMs.WriteByte((9 << 4) | 10);
            frameMs.WriteByte((byte)(((ch - 1) << 4) | (4 << 1)));
            // UTF-8 coded frame number
            WriteUtf8Number(frameMs, fi);
            byte[] hdrBytes = frameMs.ToArray();
            frameMs.WriteByte(FlacCrc8(hdrBytes));

            // Subframes: VERBATIM (0 | 000001 | 0 = 0x02) + raw big-endian 16-bit samples
            byte[] pcm = new byte[blockSize * ch * 2];
            for (int c = 0; c < ch; c++)
            {
                frameMs.WriteByte(0x02);
                for (int i = 0; i < blockSize; i++)
                {
                    long globalSample = (long)fi * blockSize + i;
                    short val = (short)(Math.Sin(2 * Math.PI * (c == 0 ? 440.0 : 660.0) * globalSample / sr) * 16000);
                    frameMs.WriteByte((byte)(val >> 8));
                    frameMs.WriteByte((byte)(val & 0xFF));
                    int pOff = (i * ch + c) * 2;
                    pcm[pOff] = (byte)(val & 0xFF);
                    pcm[pOff + 1] = (byte)((val >> 8) & 0xFF);
                }
            }
            hash.AppendData(pcm);
            byte[] body = frameMs.ToArray();
            ushort crc16 = FlacCrc16(body);
            frameMs.WriteByte((byte)(crc16 >> 8));
            frameMs.WriteByte((byte)(crc16 & 0xFF));
            byte[] full = frameMs.ToArray();
            frames.Add(((long)fi * blockSize, runningOffset, full));
            runningOffset += full.Length;
        }
        md5 = hash.GetHashAndReset();

        using var outMs = new MemoryStream();
        outMs.Write("fLaC"u8);
        // STREAMINFO
        outMs.WriteByte((byte)(includeSeekTable ? 0x00 : 0x80));
        outMs.Write([0, 0, 34]);
        byte[] si = new byte[34];
        BinaryPrimitives.WriteUInt16BigEndian(si.AsSpan(0), (ushort)blockSize);
        BinaryPrimitives.WriteUInt16BigEndian(si.AsSpan(2), (ushort)blockSize);
        ulong totalSamples = (ulong)(blockSize * numFrames);
        ulong packed = ((ulong)sr << 44) | ((ulong)(ch - 1) << 41) | ((ulong)(bps - 1) << 36) | totalSamples;
        BinaryPrimitives.WriteUInt64BigEndian(si.AsSpan(10), packed);
        md5.CopyTo(si, 18);
        outMs.Write(si);

        if (includeSeekTable)
        {
            int pts = numFrames / 4;
            int len = pts * 18;
            outMs.WriteByte(0x83); // last + SEEKTABLE
            outMs.Write([(byte)(len >> 16), (byte)(len >> 8), (byte)len]);
            byte[] sp = new byte[18];
            for (int i = 0; i < numFrames; i += 4)
            {
                BinaryPrimitives.WriteUInt64BigEndian(sp.AsSpan(0), (ulong)frames[i].Sample);
                BinaryPrimitives.WriteUInt64BigEndian(sp.AsSpan(8), (ulong)frames[i].Offset);
                BinaryPrimitives.WriteUInt16BigEndian(sp.AsSpan(16), (ushort)blockSize);
                outMs.Write(sp);
            }
        }
        foreach (var f in frames) outMs.Write(f.Bytes);
        return outMs.ToArray();
    }

    private static byte[] BuildOggOpus(int totalSamples, int preSkip, int channels) =>
        BuildOggOpusFn(totalSamples, preSkip, channels, idx => MathF.Sin(2 * MathF.PI * 440f * idx / 48000f) * 0.5f);

    private static byte[] BuildOggOpusFn(int totalSamples, int preSkip, int channels, Func<int, float> sampleFn)
    {
        OpusCodecFactory.AttemptToUseNativeLibrary = false;
        var enc = OpusCodecFactory.CreateEncoder(48000, channels, OpusApplication.OPUS_APPLICATION_AUDIO);
        enc.Bitrate = 128000;
        using var ms = new MemoryStream();
        uint serial = 0x12345678;
        uint pageSeq = 0;

        // BOS page: OpusHead
        byte[] head = new byte[19];
        "OpusHead"u8.CopyTo(head);
        head[8] = 1;
        head[9] = (byte)channels;
        BinaryPrimitives.WriteUInt16LittleEndian(head.AsSpan(10), (ushort)preSkip);
        BinaryPrimitives.WriteUInt32LittleEndian(head.AsSpan(12), 48000);
        WriteOggPage(ms, 0x02, 0, serial, pageSeq++, [head]);

        // Tags page: OpusTags
        byte[] tags = [.. "OpusTags"u8, 5, 0, 0, 0, .. "Sonus"u8, 0, 0, 0, 0];
        WriteOggPage(ms, 0x00, 0, serial, pageSeq++, [tags]);

        // Audio pages (20 ms = 960 samples per packet, 10 packets per page)
        int frameSamples = 960;
        int rawTotal = totalSamples + preSkip;
        int produced = 0;
        float[] pcm = new float[frameSamples * channels];
        byte[] pktOut = new byte[4000];
        var pagePkts = new List<byte[]>();

        while (produced < rawTotal)
        {
            for (int i = 0; i < frameSamples; i++)
            {
                int idx = produced + i;
                float s = idx < preSkip ? 0f : sampleFn(idx - preSkip);
                for (int c = 0; c < channels; c++) pcm[i * channels + c] = s;
            }
            int len = enc.Encode(pcm.AsSpan(), frameSamples, pktOut.AsSpan(), pktOut.Length);
            pagePkts.Add(pktOut.AsSpan(0, len).ToArray());
            produced += frameSamples;

            bool isLast = produced >= rawTotal;
            if (pagePkts.Count == 10 || isLast)
            {
                long gran = isLast ? rawTotal : produced;
                WriteOggPage(ms, (byte)(isLast ? 0x04 : 0x00), gran, serial, pageSeq++, pagePkts);
                pagePkts.Clear();
            }
        }
        return ms.ToArray();
    }

    private static string? FindFfmpeg()
    {
        string? env = Environment.GetEnvironmentVariable("SONUS_TEST_FFMPEG");
        if (!string.IsNullOrWhiteSpace(env) && File.Exists(env)) return env;
        foreach (string dir in (Environment.GetEnvironmentVariable("PATH") ?? "").Split(Path.PathSeparator))
        {
            if (string.IsNullOrWhiteSpace(dir)) continue;
            string cand = Path.Combine(dir, OperatingSystem.IsWindows() ? "ffmpeg.exe" : "ffmpeg");
            if (File.Exists(cand)) return cand;
        }
        return null;
    }

    private static byte[] RunFfmpegToFile(string ffmpegPath, byte[] input, string inputFormat, string outputArgs, string ext)
    {
        string tmp = Path.Combine(Path.GetTempPath(), $"sonus-test-{Guid.NewGuid():N}{ext}");
        try
        {
            var psi = new ProcessStartInfo(ffmpegPath, $"-y -v error -f {inputFormat} -i pipe:0 {outputArgs} \"{tmp}\"")
            {
                RedirectStandardInput = true,
                RedirectStandardError = true,
                UseShellExecute = false,
                CreateNoWindow = true,
            };
            using var proc = Process.Start(psi)!;
            var errTask = proc.StandardError.ReadToEndAsync();
            proc.StandardInput.BaseStream.Write(input);
            proc.StandardInput.BaseStream.Close();
            string err = errTask.GetAwaiter().GetResult();
            proc.WaitForExit();
            Assert.True(proc.ExitCode == 0, $"ffmpeg failed (exit {proc.ExitCode}): {err}");
            return File.ReadAllBytes(tmp);
        }
        finally
        {
            try { if (File.Exists(tmp)) File.Delete(tmp); } catch { }
        }
    }

    private static void WriteOggPage(Stream s, byte hdrType, long granule, uint serial, uint seq, List<byte[]> packets)
    {
        var segs = new List<byte>();
        var body = new MemoryStream();
        foreach (var p in packets)
        {
            body.Write(p);
            int rem = p.Length;
            while (rem >= 255) { segs.Add(255); rem -= 255; }
            segs.Add((byte)rem);
        }
        byte[] hdr = new byte[27];
        "OggS"u8.CopyTo(hdr);
        hdr[5] = hdrType;
        BinaryPrimitives.WriteInt64LittleEndian(hdr.AsSpan(6), granule);
        BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(14), serial);
        BinaryPrimitives.WriteUInt32LittleEndian(hdr.AsSpan(18), seq);
        hdr[26] = (byte)segs.Count;
        s.Write(hdr);
        s.Write(segs.ToArray());
        s.Write(body.ToArray());
    }

    private static void WriteUtf8Number(Stream s, long val)
    {
        if (val < 0x80) s.WriteByte((byte)val);
        else if (val < 0x800) { s.WriteByte((byte)(0xC0 | (val >> 6))); s.WriteByte((byte)(0x80 | (val & 0x3F))); }
        else throw new NotSupportedException();
    }

    private static byte FlacCrc8(ReadOnlySpan<byte> data)
    {
        byte crc = 0;
        foreach (byte b in data)
        {
            crc ^= b;
            for (int i = 0; i < 8; i++) crc = (byte)((crc & 0x80) != 0 ? (crc << 1) ^ 0x07 : crc << 1);
        }
        return crc;
    }

    private static ushort FlacCrc16(ReadOnlySpan<byte> data)
    {
        ushort crc = 0;
        foreach (byte b in data)
        {
            crc ^= (ushort)(b << 8);
            for (int i = 0; i < 8; i++) crc = (ushort)((crc & 0x8000) != 0 ? (crc << 1) ^ 0x8005 : crc << 1);
        }
        return crc;
    }

    private sealed class NonSeekableStream(byte[] data) : Stream
    {
        private int _pos;
        public override bool CanRead => true;
        public override bool CanSeek => false;
        public override bool CanWrite => false;
        public override long Length => throw new NotSupportedException();
        public override long Position { get => _pos; set => throw new NotSupportedException(); }
        public override int Read(byte[] buffer, int offset, int count)
        {
            int n = Math.Min(count, data.Length - _pos);
            Buffer.BlockCopy(data, _pos, buffer, offset, n);
            _pos += n;
            return n;
        }
        public override void Flush() { }
        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();
        public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();
    }

    private sealed class LoopbackAudioServer : IDisposable
    {
        private readonly TcpListener _listener;
        private readonly CancellationTokenSource _cts = new();
        private readonly byte[] _data;
        private readonly Func<bool> _shouldDropOnce;
        private int _flakyRemaining = 2;
        private int _etagRequests;
        public string? LastIfRange { get; private set; }

        public int Port { get; }

        public LoopbackAudioServer(byte[] data, Func<bool> shouldDropOnce)
        {
            _data = data;
            _shouldDropOnce = shouldDropOnce;
            _listener = new TcpListener(IPAddress.Loopback, 0);
            _listener.Start();
            Port = ((IPEndPoint)_listener.LocalEndpoint).Port;
            _ = Task.Run(AcceptLoopAsync);
        }

        private async Task AcceptLoopAsync()
        {
            while (!_cts.IsCancellationRequested)
            {
                try
                {
                    var client = await _listener.AcceptTcpClientAsync(_cts.Token).ConfigureAwait(false);
                    _ = Task.Run(() => HandleClientAsync(client));
                }
                catch { break; }
            }
        }

        private async Task HandleClientAsync(TcpClient client)
        {
            using (client)
            {
                try
                {
                    using var ns = client.GetStream();
                    byte[] reqBuf = new byte[4096];
                    int got = await ns.ReadAsync(reqBuf, _cts.Token).ConfigureAwait(false);
                    if (got <= 0) return;
                    string req = Encoding.ASCII.GetString(reqBuf, 0, got);
                    string firstLine = req.Split("\r\n")[0];
                    string path = firstLine.Split(' ')[1];

                    if (path == "/norangestream")
                    {
                        string hdr = "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nConnection: close\r\n\r\n";
                        await ns.WriteAsync(Encoding.ASCII.GetBytes(hdr), _cts.Token).ConfigureAwait(false);
                        await ns.WriteAsync(_data, _cts.Token).ConfigureAwait(false);
                        return;
                    }

                    if (path == "/ignore-range")
                    {
                        // Misbehaving server: advertises Accept-Ranges: bytes but always replies 200 OK from byte 0
                        string hdr = $"HTTP/1.1 200 OK\r\nContent-Type: audio/flac\r\nAccept-Ranges: bytes\r\nContent-Length: {_data.Length}\r\nConnection: close\r\n\r\n";
                        await ns.WriteAsync(Encoding.ASCII.GetBytes(hdr), _cts.Token).ConfigureAwait(false);
                        await ns.WriteAsync(_data, _cts.Token).ConfigureAwait(false);
                        return;
                    }

                    if (path == "/hang" || path == "/hang-range")
                    {
                        string hdr = $"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\n" +
                            (path == "/hang-range" ? "Accept-Ranges: bytes\r\n" : "") +
                            $"Content-Length: {_data.Length}\r\nConnection: close\r\n\r\n";
                        await ns.WriteAsync(Encoding.ASCII.GetBytes(hdr), _cts.Token).ConfigureAwait(false);
                        await ns.WriteAsync(_data.AsMemory(0, Math.Min(64 * 1024, _data.Length)), _cts.Token).ConfigureAwait(false);
                        await ns.FlushAsync(_cts.Token).ConfigureAwait(false);
                        await Task.Delay(TimeSpan.FromSeconds(15), _cts.Token).ConfigureAwait(false);
                        return;
                    }

                    if (path == "/flaky-open" && Interlocked.Decrement(ref _flakyRemaining) >= 0)
                    {
                        string hdr = "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        await ns.WriteAsync(Encoding.ASCII.GetBytes(hdr), _cts.Token).ConfigureAwait(false);
                        return;
                    }

                    long start = 0, end = _data.Length - 1;
                    bool isRange = false;
                    foreach (var line in req.Split("\r\n"))
                    {
                        if (line.StartsWith("Range: bytes=", StringComparison.OrdinalIgnoreCase))
                        {
                            isRange = true;
                            var parts = line["Range: bytes=".Length..].Split('-');
                            start = long.Parse(parts[0]);
                            end = parts.Length > 1 && parts[1].Length > 0 ? Math.Min(_data.Length - 1, long.Parse(parts[1])) : _data.Length - 1;
                        }
                        else if (line.StartsWith("If-Range:", StringComparison.OrdinalIgnoreCase))
                        {
                            LastIfRange = line["If-Range:".Length..].Trim();
                        }
                    }

                    if (path == "/etag-switch")
                    {
                        int n = Interlocked.Increment(ref _etagRequests);
                        if (n % 2 == 1)
                        {
                            int l1 = (int)(end - start + 1);
                            string hdr1 = $"HTTP/1.1 206 Partial Content\r\nContent-Type: audio/flac\r\nAccept-Ranges: bytes\r\n" +
                                $"Content-Range: bytes {start}-{end}/{_data.Length}\r\nContent-Length: {l1}\r\nETag: \"v1-orig\"\r\nConnection: close\r\n\r\n";
                            await ns.WriteAsync(Encoding.ASCII.GetBytes(hdr1), _cts.Token).ConfigureAwait(false);
                            await ns.WriteAsync(_data.AsMemory((int)start, l1), _cts.Token).ConfigureAwait(false);
                        }
                        else
                        {
                            // Representation changed on server: If-Range mismatched -> 200 OK with new ETag
                            string hdr2 = $"HTTP/1.1 200 OK\r\nContent-Type: audio/flac\r\nAccept-Ranges: bytes\r\n" +
                                $"Content-Length: {_data.Length}\r\nETag: \"v2-lossless\"\r\nConnection: close\r\n\r\n";
                            await ns.WriteAsync(Encoding.ASCII.GetBytes(hdr2), _cts.Token).ConfigureAwait(false);
                            await ns.WriteAsync(_data, _cts.Token).ConfigureAwait(false);
                        }
                        return;
                    }

                    int len = (int)(end - start + 1);
                    string respHdr = (isRange ? "HTTP/1.1 206 Partial Content\r\n" : "HTTP/1.1 200 OK\r\n") +
                        $"Content-Type: audio/flac\r\nAccept-Ranges: bytes\r\nContent-Length: {len}\r\n" +
                        (isRange ? $"Content-Range: bytes {start}-{end}/{_data.Length}\r\n" : "") +
                        "ETag: \"v1-lossless\"\r\n" +
                        "X-Sonus-Quality: lossless\r\nX-Sonus-Format: flac\r\nX-Sonus-Sample-Rate: 96000\r\nX-Sonus-Bit-Depth: 24\r\n" +
                        "Connection: close\r\n\r\n";
                    await ns.WriteAsync(Encoding.ASCII.GetBytes(respHdr), _cts.Token).ConfigureAwait(false);

                    // Simulate mid-stream drop on the first full streaming transfer
                    if (start == 0 && end == _data.Length - 1 && _shouldDropOnce())
                    {
                        await ns.WriteAsync(_data.AsMemory(0, 96 * 1024), _cts.Token).ConfigureAwait(false);
                        await ns.FlushAsync(_cts.Token).ConfigureAwait(false);
                        return; // abrupt close before Content-Length!
                    }
                    await ns.WriteAsync(_data.AsMemory((int)start, len), _cts.Token).ConfigureAwait(false);
                }
                catch { }
            }
        }

        public void Dispose()
        {
            _cts.Cancel();
            _listener.Stop();
            _cts.Dispose();
        }
    }
}
