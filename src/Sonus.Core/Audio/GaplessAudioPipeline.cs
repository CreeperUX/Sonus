using NAudio.Dsp;
using NAudio.Wave;
using NAudio.Wave.SampleProviders;

namespace Sonus.Core.Audio;

/// <summary>A decoded track ready to be rendered through <see cref="GaplessAudioPipeline"/>.</summary>
public sealed class DecodedTrack : IDisposable
{
    private static long _nextInstanceId;

    /// <summary>Unique per-instance token distinguishing consecutive plays of the same song ID (e.g. RepeatTrack).</summary>
    public long InstanceId { get; private init; } = Interlocked.Increment(ref _nextInstanceId);
    public string Id { get; }
    public IAudioDecoder Decoder { get; }
    public StreamMetadata? Metadata { get; }
    /// <summary>Optional tag/object carried with the track (e.g. EngineItem for SMTC display on gapless switch).</summary>
    public object? Tag { get; }

    /// <summary>Cached track duration in seconds (captured on the decode/preload thread so ring-buffer handoff never does I/O under lock).</summary>
    public double DurationSeconds { get; }

    public DecodedTrack(string id, IAudioDecoder decoder, StreamMetadata? metadata = null, object? tag = null)
    {
        Id = id;
        Decoder = decoder;
        Metadata = metadata;
        Tag = tag;
        DurationSeconds = decoder.DurationSeconds;
    }

    /// <summary>The same play of <paramref name="same"/> (its id, tag and <see cref="InstanceId"/>) carried on by another
    /// decoder: its stream changed representation mid-play (<see cref="GaplessAudioPipeline.ContinueCurrentWith"/>).</summary>
    public DecodedTrack(DecodedTrack same, IAudioDecoder decoder, StreamMetadata? metadata)
        : this(same.Id, decoder, metadata, same.Tag)
    {
        InstanceId = same.InstanceId;
    }

    public void Dispose() => Decoder.Dispose();
}

/// <summary>Recorded when the pipeline crosses seamlessly from one track into the preloaded next track.</summary>
public readonly record struct TrackTransition(int OutputFrameOffset, DecodedTrack NewTrack);

/// <summary>
/// Sample-accurate gapless audio rendering pipeline in pure C# (unit-testable without WASAPI).
/// Adapts each track's sample rate (via NAudio's WDL windowed-sinc resampler) and channel count to a fixed
/// output format, splices the preloaded next track at the exact sample after the current track's EOF with
/// zero silence frames, and applies volume, loudness gain (with soft peak limiting above 0.95), and silent mode.
/// </summary>
public sealed class GaplessAudioPipeline : IDisposable
{
    private readonly int _outRate;
    private readonly int _outChannels;
    private DecodedTrack? _current;
    private ISampleProvider? _currentChannelProvider;
    private DecodedTrack? _next;
    private ISampleProvider? _nextChannelProvider;
    // Single continuous sinc resampler placed AFTER the same-rate track splice so WDL's 128-tap FIR kernel
    // convolves seamlessly across track A -> track B without zero-padding or a ~3 ms seam dip.
    private SameRateSpliceProvider? _splicer;
    private SincResamplingSampleProvider? _resampler;
    private long _resamplerOutFrames;
    private readonly Queue<(long TargetOutFrame, DecodedTrack NewTrack)> _pendingResampledTransitions = new();
    private long _currentOutputFrames;
    private double _currentBaseSeconds;
    private float _smoothedGain = 1.0f;

    public int OutputSampleRate => _outRate;
    public int OutputChannels => _outChannels;
    public DecodedTrack? Current => _current;
    public DecodedTrack? Next => _next;

    /// <summary>Decoded position in seconds for the current track (before downstream ring-buffer latency).</summary>
    public double DecodedPositionSeconds => _currentBaseSeconds + (_currentOutputFrames / (double)_outRate);

    /// <summary>App volume in [0, 1].</summary>
    public float Volume { get; set; } = 1.0f;

    /// <summary>Muted flag (outputs silence while keeping clock/decoding running).</summary>
    public bool Muted { get; set; }

    /// <summary>Additional linear gain multiplier (e.g. EBU R128 loudness normalization, may exceed 1.0).</summary>
    public float GainMultiplier { get; set; } = 1.0f;

    /// <summary>When true (SONUS_E2E_SILENT=1), runs full decode+resample then zeroes output samples.</summary>
    public bool SilentMode { get; set; }

    /// <summary>
    /// When true (default), applies volume/mute/gain inside <see cref="Read"/>. Set to false when a downstream
    /// real-time consumer applies gain via <see cref="ApplyGainBuffer"/> so volume/mute changes take effect
    /// without waiting for ring-buffer latency.
    /// </summary>
    public bool ApplyGainInPipeline { get; set; } = true;

    public GaplessAudioPipeline(int outputSampleRate, int outputChannels)
    {
        _outRate = outputSampleRate;
        _outChannels = outputChannels;
    }

    /// <summary>Replaces the active track (and optionally sets the next track), disposing any prior tracks.</summary>
    public void SetCurrent(DecodedTrack? track, double startSeconds = 0)
    {
        _current?.Dispose();
        _current = track;
        _currentChannelProvider = track is not null ? BuildChannelProvider(track.Decoder) : null;
        ResetResamplerForCurrent();
        _currentBaseSeconds = Math.Max(0, startSeconds);
        _currentOutputFrames = 0;
    }

    /// <summary>Replaces the preloaded next track, disposing any previous preloaded track.</summary>
    public void SetNext(DecodedTrack? next)
    {
        if (ReferenceEquals(_next, next)) return;
        _next?.Dispose();
        _next = next;
        _nextChannelProvider = next is not null ? BuildChannelProvider(next.Decoder) : null;
    }

    /// <summary>
    /// Carries the current track on from <paramref name="replacement"/>, a fresh decoder of the same play (made with
    /// <see cref="DecodedTrack(DecodedTrack, IAudioDecoder, StreamMetadata?)"/>, so it keeps the track's InstanceId)
    /// whose stream changed representation mid-play, from the very input sample the current decoder had got to, so
    /// what it produces joins what was already produced. With the same sample rate and channel count (a lossless
    /// rendition of the original; Opus after a live Opus transcode) only the decoder is swapped: the resampler keeps
    /// its history and nothing is skipped or doubled. Otherwise it is a seek on the new decoder (a fresh resampler).
    /// The new decoder is positioned before anything changes, so if that throws the pipeline is as it was (the caller
    /// disposes <paramref name="replacement"/>); then the old decoder is disposed. Returns the position it carries on
    /// from, in seconds. Used when a preloaded next song's rendition got ready right as it was promoted: nothing of it
    /// has been heard yet, and the change stays gapless.
    /// </summary>
    public double ContinueCurrentWith(DecodedTrack replacement)
    {
        var old = _current;
        if (old is null || ReferenceEquals(old, replacement))
        {
            SetCurrent(replacement);
            return 0;
        }
        var from = old.Decoder;
        var to = replacement.Decoder;
        if (to.SampleRate == from.SampleRate && to.Channels == from.Channels)
        {
            to.SeekSample(from.CurrentSample);
            // the splicer (when resampling) reads _currentChannelProvider through the pipeline: its count, the
            // resampler's history and the output frame count all carry on
            _current = replacement;
            _currentChannelProvider = BuildChannelProvider(to);
            old.Dispose();
            return to.SampleRate > 0 ? to.CurrentSample / (double)to.SampleRate : DecodedPositionSeconds;
        }
        double seconds = from.SampleRate > 0 ? from.CurrentSample / (double)from.SampleRate : DecodedPositionSeconds;
        to.SeekSample(Math.Max(0, (long)Math.Round(seconds * to.SampleRate)));
        _current = replacement;
        old.Dispose();
        return SeekCurrent(seconds);
    }

    /// <summary>Seeks the current track to <paramref name="seconds"/> and resets the resampler cleanly.</summary>
    public double SeekCurrent(double seconds)
    {
        if (_current is null) return 0;
        long sample = Math.Max(0, (long)Math.Round(seconds * _current.Decoder.SampleRate));
        _current.Decoder.SeekSample(sample);
        double actual = _current.Decoder.SampleRate > 0 ? _current.Decoder.CurrentSample / (double)_current.Decoder.SampleRate : seconds;
        // Rebuild channel provider + resampler so no pre-seek FIR history bleeds into the post-seek audio
        _currentChannelProvider = BuildChannelProvider(_current.Decoder);
        ResetResamplerForCurrent();
        _currentBaseSeconds = actual;
        _currentOutputFrames = 0;
        return actual;
    }

    /// <summary>
    /// Reads interleaved float32 samples in output format into <paramref name="dest"/>.
    /// If the current track hits EOF and a preloaded next track is present, splices seamlessly inside the
    /// same buffer with zero gap (continuously through the same sinc resampler when sample rates match) and
    /// records the exact output frame offset in <paramref name="transitions"/>.
    /// Returns number of float values produced (less than <paramref name="dest"/>.Length only on final EOF).
    /// </summary>
    public int Read(Span<float> dest, List<TrackTransition>? transitions = null)
    {
        int written = 0;
        while (written < dest.Length && _currentChannelProvider is not null)
        {
            if (_resampler is not null)
            {
                long outBefore = _resamplerOutFrames;
                int got = _resampler.Read(dest[written..]);
                if (got > 0)
                {
                    int gotFrames = got / _outChannels;
                    long outAfter = outBefore + gotFrames;
                    _resamplerOutFrames = outAfter;
                    bool transitioned = false;
                    while (_pendingResampledTransitions.Count > 0 && _pendingResampledTransitions.Peek().TargetOutFrame <= outAfter)
                    {
                        var (targetOut, newTrack) = _pendingResampledTransitions.Dequeue();
                        int localFrame = (int)Math.Clamp(targetOut - outBefore, 0, gotFrames);
                        transitions?.Add(new TrackTransition((written / _outChannels) + localFrame, newTrack));
                        _currentBaseSeconds = 0;
                        _currentOutputFrames = Math.Max(0, outAfter - targetOut);
                        transitioned = true;
                    }
                    if (!transitioned)
                        _currentOutputFrames += gotFrames;
                    written += got;
                    continue;
                }

                // Continuous resampled stream reached EOF: flush any remaining queued transitions
                while (_pendingResampledTransitions.Count > 0)
                {
                    var (_, newTrack) = _pendingResampledTransitions.Dequeue();
                    transitions?.Add(new TrackTransition(written / _outChannels, newTrack));
                    _currentBaseSeconds = 0;
                    _currentOutputFrames = 0;
                }

                // Mixed-rate next track (splicer stopped so the previous rate could flush cleanly)
                if (_next is not null && _nextChannelProvider is not null)
                {
                    PromoteNextTrack();
                    transitions?.Add(new TrackTransition(written / _outChannels, _current!));
                    continue;
                }

                _current?.Dispose();
                _current = null;
                _currentChannelProvider = null;
                ResetResamplerForCurrent();
                break;
            }
            else
            {
                int got = _currentChannelProvider.Read(dest[written..]);
                if (got > 0)
                {
                    written += got;
                    _currentOutputFrames += got / _outChannels;
                    continue;
                }

                if (_next is not null && _nextChannelProvider is not null)
                {
                    PromoteNextTrack();
                    transitions?.Add(new TrackTransition(written / _outChannels, _current!));
                    continue;
                }

                _current?.Dispose();
                _current = null;
                _currentChannelProvider = null;
                break;
            }
        }

        if (written > 0 && ApplyGainInPipeline)
            ApplyGainBuffer(dest[..written], _outChannels, _outRate, Volume, Muted, GainMultiplier, SilentMode, ref _smoothedGain);
        return written;
    }

    private void PromoteNextTrack()
    {
        var finished = _current;
        _current = _next;
        _currentChannelProvider = _nextChannelProvider;
        _next = null;
        _nextChannelProvider = null;
        _currentBaseSeconds = 0;
        _currentOutputFrames = 0;
        ResetResamplerForCurrent();
        finished?.Dispose();
    }

    private void ResetResamplerForCurrent()
    {
        _pendingResampledTransitions.Clear();
        _resamplerOutFrames = 0;
        if (_current is not null && _current.Decoder.SampleRate != _outRate)
        {
            _splicer = new SameRateSpliceProvider(this, _current.Decoder.SampleRate, _outChannels);
            _resampler = new SincResamplingSampleProvider(_splicer, _outRate);
        }
        else
        {
            _splicer = null;
            _resampler = null;
        }
    }

    /// <summary>
    /// Applies smooth volume/mute/loudness gain with soft peak limiting above 0.95 (or zeroes when silent).
    /// Safe to invoke on the real-time WASAPI render thread (zero allocations).
    /// </summary>
    public static void ApplyGainBuffer(
        Span<float> samples,
        int channels,
        int sampleRate,
        float volume,
        bool muted,
        float gainMultiplier,
        bool silentMode,
        ref float smoothedGain)
    {
        if (silentMode)
        {
            samples.Clear();
            return;
        }

        float target = muted ? 0.0f : Math.Max(0.0f, volume * gainMultiplier);
        int frames = samples.Length / Math.Max(1, channels);
        float step = frames > 0 ? (target - smoothedGain) / Math.Max(frames, Math.Max(1, sampleRate / 200)) : 0;
        // Engage soft peak limiting only when loudness gain actually boosts above unity (volume * gainMultiplier > 1.0).
        // At unity gain (Volume = 1.0, GainMultiplier = 1.0), lossless audio passes through bit-transparent.
        bool needLimiter = target > 1.0001f || smoothedGain > 1.0001f;

        if (Math.Abs(target - smoothedGain) < 1e-5f)
        {
            smoothedGain = target;
            if (target == 0.0f) { samples.Clear(); return; }
            if (target == 1.0f && !needLimiter) return;
            for (int i = 0; i < samples.Length; i++)
            {
                float v = samples[i] * target;
                samples[i] = needLimiter ? SoftLimit(v) : v;
            }
            return;
        }

        float g = smoothedGain;
        for (int f = 0; f < frames; f++)
        {
            g += step;
            if ((step > 0 && g > target) || (step < 0 && g < target)) g = target;
            int baseIdx = f * channels;
            for (int c = 0; c < channels; c++)
            {
                float v = samples[baseIdx + c] * g;
                samples[baseIdx + c] = needLimiter ? SoftLimit(v) : v;
            }
        }
        smoothedGain = g;
    }

    /// <summary>Transparent below 0.95 (-0.45 dBFS); smooth tanh knee prevents digital clipping when loudness gain boosts quiet tracks.</summary>
    public static float SoftLimit(float x)
    {
        const float knee = 0.95f;
        float ax = MathF.Abs(x);
        if (ax <= knee) return x;
        float over = (ax - knee) / (1.0f - knee);
        float limited = knee + (1.0f - knee) * MathF.Tanh(over);
        return x >= 0 ? limited : -limited;
    }

    private ISampleProvider BuildChannelProvider(IAudioDecoder decoder)
    {
        ISampleProvider src = new DecoderSampleAdapter(decoder);
        if (decoder.Channels == 1 && _outChannels == 2)
            src = new MonoToStereoSampleProvider(src);
        else if (decoder.Channels != _outChannels)
            src = new ChannelRemixProvider(src, _outChannels);
        return src;
    }

    public void Dispose()
    {
        _current?.Dispose();
        _next?.Dispose();
        _current = null;
        _next = null;
        _currentChannelProvider = null;
        _nextChannelProvider = null;
        _splicer = null;
        _resampler = null;
        _pendingResampledTransitions.Clear();
    }

    /// <summary>
    /// Feeds consecutive same-sample-rate tracks continuously into a single <see cref="SincResamplingSampleProvider"/>
    /// so the 128-tap FIR filter never zero-pads or dips across gapless track boundaries. When the next track has a
    /// different sample rate (or no next track is queued), returns EOF so the resampler flushes cleanly first.
    /// </summary>
    private sealed class SameRateSpliceProvider(GaplessAudioPipeline owner, int inputSampleRate, int channels) : ISampleProvider
    {
        private long _totalInputFrames;
        public WaveFormat WaveFormat { get; } = WaveFormat.CreateIeeeFloatWaveFormat(inputSampleRate, channels);

        public int Read(float[] buffer, int offset, int count) => Read(buffer.AsSpan(offset, count));

        public int Read(Span<float> buffer)
        {
            int written = 0;
            while (written < buffer.Length && owner._currentChannelProvider is not null)
            {
                int got = owner._currentChannelProvider.Read(buffer[written..]);
                if (got > 0)
                {
                    written += got;
                    _totalInputFrames += got / channels;
                    continue;
                }

                // Same input sample rate on Next -> splice continuously without flushing WDL!
                if (owner._next is not null && owner._nextChannelProvider is not null && owner._next.Decoder.SampleRate == inputSampleRate)
                {
                    var finished = owner._current;
                    var promoted = owner._next;
                    owner._current = promoted;
                    owner._currentChannelProvider = owner._nextChannelProvider;
                    owner._next = null;
                    owner._nextChannelProvider = null;
                    finished?.Dispose();
                    long targetOutFrame = (long)Math.Round(_totalInputFrames * (double)owner._outRate / inputSampleRate);
                    owner._pendingResampledTransitions.Enqueue((targetOutFrame, promoted));
                    continue;
                }

                // End of playback or mixed sample rate: let SincResamplingSampleProvider flush cleanly
                break;
            }
            return written;
        }
    }

    private sealed class DecoderSampleAdapter(IAudioDecoder decoder) : ISampleProvider
    {
        public WaveFormat WaveFormat { get; } = WaveFormat.CreateIeeeFloatWaveFormat(decoder.SampleRate, decoder.Channels);
        public int Read(float[] buffer, int offset, int count) => decoder.ReadFloats(buffer.AsSpan(offset, count));
        public int Read(Span<float> buffer) => decoder.ReadFloats(buffer);
    }

    /// <summary>Downmixes multichannel (e.g. 5.1) to stereo or stereo to mono so any valid source plays cleanly.</summary>
    private sealed class ChannelRemixProvider(ISampleProvider source, int outChannels) : ISampleProvider
    {
        private readonly int _inChannels = source.WaveFormat.Channels;
        private float[] _tmp = [];
        public WaveFormat WaveFormat { get; } = WaveFormat.CreateIeeeFloatWaveFormat(source.WaveFormat.SampleRate, outChannels);

        public int Read(float[] buffer, int offset, int count) => Read(buffer.AsSpan(offset, count));

        public int Read(Span<float> buffer)
        {
            int outFrames = buffer.Length / outChannels;
            if (outFrames == 0) return 0;
            int needIn = outFrames * _inChannels;
            if (_tmp.Length < needIn) _tmp = new float[needIn];
            int gotIn = source.Read(_tmp.AsSpan(0, needIn));
            int frames = gotIn / _inChannels;
            for (int f = 0; f < frames; f++)
            {
                int i = f * _inChannels;
                int o = f * outChannels;
                if (outChannels == 2 && _inChannels >= 2)
                {
                    float l = _tmp[i], r = _tmp[i + 1];
                    if (_inChannels >= 3) { float center = _tmp[i + 2] * 0.7071f; l += center; r += center; }
                    if (_inChannels >= 6) { l += _tmp[i + 4] * 0.7071f; r += _tmp[i + 5] * 0.7071f; }
                    buffer[o] = l;
                    buffer[o + 1] = r;
                }
                else
                {
                    float sum = 0;
                    for (int c = 0; c < _inChannels; c++) sum += _tmp[i + c];
                    float mono = sum / _inChannels;
                    for (int c = 0; c < outChannels; c++) buffer[o + c] = mono;
                }
            }
            return frames * outChannels;
        }
    }
}

/// <summary>
/// Windowed-sinc FIR resampler backed by NAudio's <see cref="WdlResampler"/> in sinc mode (128-tap windowed sinc,
/// 32-phase polyphase interpolation). Replaces NAudio's default <see cref="WdlResamplingSampleProvider"/>, which leaves
/// <c>sinc = false</c> and falls back to linear interpolation + 2-pole IIR (causing steep high-frequency roll-off).
/// </summary>
public sealed class SincResamplingSampleProvider : ISampleProvider
{
    private readonly ISampleProvider _source;
    private readonly WdlResampler _resampler;
    private readonly int _channels;
    private bool _sourceEof;

    public WaveFormat WaveFormat { get; }

    public SincResamplingSampleProvider(ISampleProvider source, int newSampleRate, int sincSize = 128, int sincInterpSize = 32)
    {
        _source = source;
        _channels = source.WaveFormat.Channels;
        WaveFormat = WaveFormat.CreateIeeeFloatWaveFormat(newSampleRate, _channels);
        _resampler = new WdlResampler();
        _resampler.SetMode(interp: true, filtercnt: 0, sinc: true, sinc_size: sincSize, sinc_interpsize: sincInterpSize);
        _resampler.SetFeedMode(false); // output-driven
        _resampler.SetRates(source.WaveFormat.SampleRate, newSampleRate);
    }

    public int Read(float[] buffer, int offset, int count) => Read(buffer.AsSpan(offset, count));

    public int Read(Span<float> buffer)
    {
        int outFramesRequested = buffer.Length / _channels;
        if (outFramesRequested <= 0) return 0;

        int inFramesNeeded = _resampler.ResamplePrepare(outFramesRequested, _channels, out Span<float> inBuf);
        int inFloatsRead = 0;
        if (!_sourceEof && inFramesNeeded > 0)
        {
            int wantFloats = inFramesNeeded * _channels;
            // Loop until all requested input frames are supplied or source truly hits EOF;
            // passing fewer frames than ResamplePrepare requested triggers WdlResampler's flush mode.
            while (inFloatsRead < wantFloats)
            {
                int n = _source.Read(inBuf.Slice(inFloatsRead, wantFloats - inFloatsRead));
                if (n == 0) { _sourceEof = true; break; }
                inFloatsRead += n;
            }
        }

        int inFramesProvided = inFloatsRead / _channels;
        int outFramesProduced = _resampler.ResampleOut(buffer, inFramesProvided, outFramesRequested, _channels);
        return outFramesProduced * _channels;
    }
}
