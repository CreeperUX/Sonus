using System.Collections.Concurrent;
using System.Diagnostics;
using System.Runtime.InteropServices;
using Microsoft.UI.Dispatching;
using NAudio.CoreAudioApi;
using NAudio.Wave;
using Sonus.Core.Audio;

namespace Sonus.Playback;

/// <summary>
/// Built-in Windows playback backend: pure C# decoders (FLAC, Ogg/Opus, WAV, MP3) fed by HTTP Range streaming
/// into a decoupled ring buffer and rendered directly via WASAPI (<see cref="WasapiPlayer"/>), with Windows
/// System Media Transport Controls (<see cref="SmtcBridge"/>).
///
/// Design invariants:
/// - All network I/O and decoding happen off the UI thread and off the real-time WASAPI audio thread.
/// - Seeking uses FLAC SEEKTABLE / Ogg granule bisection / WAV O(1) offset for sub-second response even on
///   96/192 kHz 24-bit FLACs, including immediate seeks right after playback starts and mid-song takeovers.
/// - Preloaded next tracks open only their 128 KB prefix so gapless transitions splice at 0 samples without
///   holding extra idle streaming sockets.
/// - Honors SONUS_E2E_SILENT=1 by running the full decode/resample/WASAPI clock while outputting digital silence,
///   preserving logical Volume/Muted values for E2E checks.
/// </summary>
internal sealed class NativeAudioBackend : IAudioBackend
{
    private const long NoPendingSeek = long.MinValue;
    private const int MaxConsecutiveOutputRecoveries = 3;
    private const long SlowSeekLoadingThresholdMs = 250;
    private const long SustainedPlaybackResetMs = 5000;
    private static readonly bool Silent = Environment.GetEnvironmentVariable("SONUS_E2E_SILENT") == "1";

    private readonly DispatcherQueue _ui;
    private readonly BlockingCollection<Action> _work = [];
    private readonly Thread _engineThread;
    private readonly SmtcBridge _smtc;
    private readonly ManualResetEventSlim _wakeDecode = new(false);

    // WASAPI output (created lazily on engine thread, reused across tracks until output device changes)
    private readonly object _outputLock = new();
    private volatile WasapiPlayer? _wasapi;
    private int _expectedIntentionalStops;
    private volatile bool _outputStarted;
    private volatile bool _outputInvalidated;
    private int _outputStopEpoch;
    private int _consecutiveOutputRecoveries;
    private long _playbackHealthySinceTick;
    private PcmRingBuffer? _ring;
    private RenderWaveProvider? _renderProvider;
    private int _outRate = 48000;
    private int _outChannels = 2;
    private int _pipelineOutRate = 48000;
    private int _pipelineOutChannels = 2;
    private string? _preferredDeviceId;
    private bool _usingFallbackDefault;

    // Headless fallback timer if the machine has no active audio render endpoint
    private Timer? _headlessClock;
    private bool _headlessMode;

    // Per-load generation and cancellation
    private int _generation;
    private int _ringGeneration; // only equals _generation once DecodeLoopAsync has cleared _ring and produced PCM for this load
    private int _firstAudioPostedGen;
    private CancellationTokenSource? _decodeCts;
    private CancellationTokenSource? _preloadCts;
    private HttpAudioStream? _activeHttp;

    // Preloaded next track handoff between preload task and decode loop
    private readonly object _preloadLock = new();
    private DecodedTrack? _readyNext;
    private HttpAudioStream? _readyNextHttp;
    private int _nextVersion;
    private bool _nextCleared;

    // Atomic seek handoff from Seek() to DecodeLoopAsync
    private long _pendingSeekBits = NoPendingSeek;
    private volatile bool _initialHeaderDone;

    // Playback state read from UI thread, updated from engine / audio threads
    private volatile EngineState _state = EngineState.Stopped;
    private volatile string? _currentId, _nextId, _error;
    private volatile bool _errorIsOutputDevice;
    private volatile bool _errorIsNetwork;
    private volatile EngineItem? _audibleItem, _queuedNextItem;
    private long _audibleTrackInstanceId;
    private long _reloadNextOnAdvanceInstanceId;
    private volatile EngineItem? _reloadNextOnAdvanceItem;
    private volatile StreamMetadata? _activeStream;
    private double _position;
    private double _volume = 1.0;
    private double _gainMultiplier = 1.0;
    private double? _duration;
    private volatile bool _muted;
    private volatile bool _wantPlay;
    private int _wishes; // how often a song was loaded, played, paused or stopped from outside: the last one counts
    private volatile bool _audioStartedForGen;
    private volatile bool _endedSignaledForGen;
    private volatile bool _buffering;
    private volatile bool _seekInFlight;
    private long _seekStartedTick;
    private long _trackOriginFrame;
    private double _trackOriginSeconds;
    private int _activeTimeOffsetSeconds;
    // The metadata of a promoted next song carried on from a new representation, for when its boundary is crossed
    // (the boundary carries the old one): written by the decode loop, read by the render callback.
    private volatile StreamMetadata? _promotedMeta;
    private long _promotedMetaInstance;
    private float _smoothedGain = 1.0f;

    // Fallback legacy backend for formats outside the built-in decoders (e.g. M4A/AAC/ALAC/Vorbis)
    private LegacyAudioBackend? _fallback;
    private volatile bool _usingFallback;

    private Timer? _timelineTimer;
    private Stopwatch? _loadClock;
    private bool _disposed;

    public NativeAudioBackend(DispatcherQueue ui)
    {
        _ui = ui;
        _smtc = new SmtcBridge(ui);
        _smtc.PlayPressed += () => Post(() => PlayRequested?.Invoke());
        _smtc.PausePressed += () => Post(() => PauseRequested?.Invoke());
        _smtc.PositionDragged += to => Post(() => SeekRequested?.Invoke(to));
        _smtc.NextPressed += () => Post(() => NextRequested?.Invoke());
        _smtc.PreviousPressed += () => Post(() => PreviousRequested?.Invoke());

        _engineThread = new Thread(RunEngineLoop) { IsBackground = true, Name = "audio engine (native)" };
        _engineThread.SetApartmentState(ApartmentState.MTA);
        _engineThread.Start();
        Do(() =>
        {
            _smtc.Initialize();
            _timelineTimer = new Timer(_ => Do(UpdateSmtcTimeline), null, 1000, 1000);
        });
    }

    public EngineState State => _usingFallback && _fallback is not null ? _fallback.State : _state;
    public string? CurrentId => _usingFallback && _fallback is not null ? _fallback.CurrentId : _currentId;
    public string? NextId => _usingFallback && _fallback is not null ? _fallback.NextId : _nextId;
    public double Position => _usingFallback && _fallback is not null ? _fallback.Position : Volatile.Read(ref _position);
    public double? Duration => _usingFallback && _fallback is not null ? _fallback.Duration : _duration;
    public string? Error => _usingFallback && _fallback is not null ? _fallback.Error : _error;
    public bool ErrorIsOutputDevice => !_usingFallback && _errorIsOutputDevice;
    public bool ErrorIsNetwork => _usingFallback && _fallback is not null ? _fallback.ErrorIsNetwork : _errorIsNetwork;
    public StreamMetadata? ActiveStream => _usingFallback ? null : _activeStream;
    public int ActiveTimeOffsetSeconds => _usingFallback && _fallback is not null ? _fallback.ActiveTimeOffsetSeconds : Volatile.Read(ref _activeTimeOffsetSeconds);

    public double Volume
    {
        get => Volatile.Read(ref _volume);
        set
        {
            double v = Math.Clamp(value, 0, 1);
            Volatile.Write(ref _volume, v);
            if (_fallback is { } fb) fb.Volume = v;
        }
    }

    public bool Muted
    {
        get => _muted;
        set
        {
            _muted = value;
            if (_fallback is { } fb) fb.Muted = value;
        }
    }

    public double GainMultiplier
    {
        get => Volatile.Read(ref _gainMultiplier);
        set
        {
            double g = Math.Max(0, value);
            Volatile.Write(ref _gainMultiplier, g);
            if (_fallback is { } fb) fb.GainMultiplier = g;
        }
    }

    public event Action? StateChanged;
    public event Action<string>? Advanced;
    public event Action? Ended;
    public event Action? NextRequested;
    public event Action? PreviousRequested;
    public event Action? PlayRequested;
    public event Action? PauseRequested;
    public event Action<double>? SeekRequested;
    public event Action<string?>? OutputDeviceFallback;

    private void RunEngineLoop()
    {
        foreach (var action in _work.GetConsumingEnumerable())
        {
            try { action(); }
            catch (Exception ex) { Log.Write($"[engine] {ex.GetType().Name}: {ex.Message}"); }
        }
    }

    private void Do(Action action)
    {
        try { _work.Add(action); }
        catch (InvalidOperationException) { /* disposed */ }
    }

    private void Post(int generation, Action action) => Post(() => { if (generation == Volatile.Read(ref _generation)) action(); });
    private void Post(Action action) => _ui.TryEnqueue(() => { try { action(); } catch (Exception ex) { Log.Write($"[engine ui] {ex}"); } });

    // ---------------------------------------------------------------- public commands (from UI thread, return immediately)
    public void Load(EngineItem item, EngineItem? next, bool autoplay)
    {
        Interlocked.Increment(ref _wishes);
        LoadInternal(item, next, autoplay, isRecoveryReload: false);
    }

    private void LoadInternal(EngineItem item, EngineItem? next, bool autoplay, bool isRecoveryReload)
    {
        if (!isRecoveryReload)
            Interlocked.Exchange(ref _consecutiveOutputRecoveries, 0);
        int gen = Interlocked.Increment(ref _generation);
        // Immediately gate RenderAudio off the previous track's ring data before clearing _ring on the engine thread
        Volatile.Write(ref _ringGeneration, 0);
        _usingFallback = false;
        _error = null;
        _errorIsOutputDevice = false;
        _errorIsNetwork = false;
        _currentId = item.Id;
        _nextId = next?.Id;
        _audibleItem = item;
        _queuedNextItem = next;
        Volatile.Write(ref _reloadNextOnAdvanceInstanceId, 0);
        _reloadNextOnAdvanceItem = null;
        _duration = item.DurationHint is { } hint && hint > 0 ? hint : null;
        _activeStream = null;
        _promotedMeta = null;
        _activeTimeOffsetSeconds = Math.Max(0, item.TimeOffsetSeconds);
        _wantPlay = autoplay;
        _outputStarted = false;
        Interlocked.Increment(ref _outputStopEpoch);
        _audioStartedForGen = false;
        _endedSignaledForGen = false;
        _buffering = false;
        _seekInFlight = false;
        _initialHeaderDone = false;
        Volatile.Write(ref _playbackHealthySinceTick, 0);
        Interlocked.Exchange(ref _pendingSeekBits, NoPendingSeek);
        double initialPos = item.TimeOffsetSeconds > 0 ? item.TimeOffsetSeconds : Math.Max(0, item.StartAt);
        Volatile.Write(ref _position, initialPos);
        Volatile.Write(ref _trackOriginFrame, 0);
        Volatile.Write(ref _trackOriginSeconds, initialPos);

        CancelCurrentWorkers();
        SetState(autoplay ? EngineState.Loading : EngineState.Paused);

        Do(() =>
        {
            if (gen != Volatile.Read(ref _generation)) return;
            _fallback?.Stop();
            StopOutputLocked();
            _ring?.Clear();
            ClearReadyNext();

            _remoteShown = null;
            _smtc.UpdateMetadata(item);
            _smtc.UpdateStatus(autoplay ? EngineState.Loading : EngineState.Paused);
            _loadClock = autoplay ? Stopwatch.StartNew() : null;

            var cts = new CancellationTokenSource();
            _decodeCts = cts;
            _ = Task.Run(() => DecodeLoopAsync(gen, item, next, autoplay, cts.Token));
        });
    }

    public void SetNext(EngineItem? next)
    {
        if (_usingFallback && _fallback is not null) { _fallback.SetNext(next); return; }
        if (next?.Id == _nextId) return;
        _nextId = next?.Id;
        _queuedNextItem = next;
        int gen = Volatile.Read(ref _generation);
        Do(() =>
        {
            if (gen != Volatile.Read(ref _generation) || _currentId is null) return;
            CancelPreloadWorker();
            ClearReadyNext(markCleared: true);
            if (next is not null) StartPreload(gen, next);
            _wakeDecode.Set();
        });
    }

    public void Play()
    {
        if (_usingFallback && _fallback is not null) { _fallback.Play(); return; }
        if (_state is EngineState.Error or EngineState.Stopped) return;
        _wantPlay = true;
        int gen = Volatile.Read(ref _generation), wish = Interlocked.Increment(ref _wishes);
        if (_state == EngineState.Paused) SetState(EngineState.Loading);
        Do(() =>
        {
            if (gen != Volatile.Read(ref _generation) || wish != Volatile.Read(ref _wishes)) return;
            _wantPlay = true;
            if (_state == EngineState.Paused) SetState(EngineState.Loading);
            if (_outputInvalidated)
            {
                HandleDeferredOutputRecovery(gen);
                return;
            }
            if (Volatile.Read(ref _ringGeneration) == gen && (_ring is { AvailableFrames: > 0 } || _ring is { ProducerEof: true }))
            {
                // (starting the output takes a while: paused meanwhile, it is not playing)
                if (StartOutputSafe(gen) && wish == Volatile.Read(ref _wishes))
                {
                    SetState(EngineState.Playing);
                    _smtc.UpdateStatus(EngineState.Playing);
                }
            }
            _wakeDecode.Set();
        });
    }

    public void Pause()
    {
        if (_usingFallback && _fallback is not null) { _fallback.Pause(); return; }
        _wantPlay = false;
        _outputStarted = false;
        Interlocked.Increment(ref _outputStopEpoch);
        int wish = Interlocked.Increment(ref _wishes);
        if (_state is EngineState.Playing or EngineState.Loading) SetState(EngineState.Paused);
        Do(() =>
        {
            bool last = wish == Volatile.Read(ref _wishes); // (else what came since has its turn next)
            if (last) _wantPlay = false;
            PauseOutputLocked();
            if (!last) return;
            if (_state is EngineState.Playing or EngineState.Loading) SetState(EngineState.Paused); // (what was under way said so just now)
            _smtc.UpdateStatus(EngineState.Paused);
        });
    }

    public void Stop()
    {
        Interlocked.Increment(ref _wishes);
        Interlocked.Increment(ref _generation);
        Volatile.Write(ref _ringGeneration, 0);
        _usingFallback = false;
        _wantPlay = false;
        _currentId = null;
        _nextId = null;
        _audibleItem = null;
        _queuedNextItem = null;
        _duration = null;
        _activeStream = null;
        _promotedMeta = null;
        _activeTimeOffsetSeconds = 0;
        _error = null;
        _errorIsOutputDevice = false;
        _errorIsNetwork = false;
        _seekInFlight = false;
        Interlocked.Exchange(ref _consecutiveOutputRecoveries, 0);
        Volatile.Write(ref _reloadNextOnAdvanceInstanceId, 0);
        _reloadNextOnAdvanceItem = null;
        CancelCurrentWorkers();
        SetState(EngineState.Stopped);
        Do(() =>
        {
            _fallback?.Stop();
            StopOutputLocked();
            _ring?.Clear();
            ClearReadyNext();
            _remoteShown = null;
            _smtc.Clear();
        });
    }

    public void Seek(double seconds)
    {
        if (_usingFallback && _fallback is not null) { _fallback.Seek(seconds); return; }
        double target = Math.Max(0, seconds);
        Volatile.Write(ref _seekStartedTick, Environment.TickCount64);
        _seekInFlight = true;
        Volatile.Write(ref _position, target);
        Interlocked.Exchange(ref _pendingSeekBits, BitConverter.DoubleToInt64Bits(target));
        // If we are already past header parsing, abort any blocked sequential HTTP read so seek runs at once
        if (_initialHeaderDone)
        {
            try { _activeHttp?.AbortActiveStream(); } catch { }
        }
        _wakeDecode.Set();
    }

    public async Task SetOutputAsync(string? deviceId)
    {
        var done = new TaskCompletionSource();
        Do(() =>
        {
            try
            {
                _preferredDeviceId = string.IsNullOrEmpty(deviceId) ? null : deviceId;
                _usingFallbackDefault = false;
                Interlocked.Exchange(ref _consecutiveOutputRecoveries, 0);
                bool hadActiveTrack = !_usingFallback && _audibleItem is not null &&
                                      _state is EngineState.Playing or EngineState.Paused or EngineState.Loading;
                var resumeItem = _audibleItem;
                var resumeNext = _queuedNextItem;
                double resumePos = Volatile.Read(ref _position);
                bool wasPlaying = _wantPlay;

                // Recreate WASAPI output on the new device; when playing/paused mid-song, rebuild the decode
                // pipeline from the current position so the new device's sample rate and channel count always match
                // (preventing pitch/speed shift, dropped audio, or lost gapless boundaries).
                RecreateOutputLocked(restartPlaying: false);

                if (hadActiveTrack && resumeItem is not null)
                {
                    Log.Write($"[engine] output switched to '{_preferredDeviceId ?? "default"}' ({_outRate} Hz {_outChannels} ch); resuming {resumeItem.Id} at {resumePos:0.0} s");
                    LoadInternal(BuildReloadItem(resumeItem, resumePos, representationChanged: false), resumeNext, autoplay: wasPlaying, isRecoveryReload: false);
                }
                done.SetResult();
            }
            catch (Exception ex) { done.SetException(ex); }
        });
        await done.Task;
        if (_fallback is { } fb) await fb.SetOutputAsync(deviceId);
    }

    // Opening a decoder can itself need more Ranges (e.g. the last Ogg granule). Retry a failed mirror
    // here while no samples have been produced. Once playing, the representation-change paths below
    // rebuild at the audible position, seek target or next-track boundary instead.
    private static async Task<(HttpAudioStream Http, IAudioDecoder Decoder)> OpenTrackAsync(
        EngineItem item, bool probeOnly, CancellationToken ct)
    {
        while (true)
        {
            var http = await HttpAudioStream.OpenAsync(HttpAudioStream.SharedClient, new Uri(item.Url),
                initialProbeOnly: probeOnly, ct: ct, mirror: item.Mirror).ConfigureAwait(false);
            try
            {
                using var cancel = ct.Register(http.Cancel);
                ct.ThrowIfCancellationRequested();
                http.OnDiagnostic = msg => Log.Write($"[engine] {item.Id}: {msg}");
                return (http, AudioDecoderFactory.Open(http, http.Metadata.ContentType, ownsStream: true, onDiagnostic: http.OnDiagnostic));
            }
            catch (Exception ex) when (http.IsMirror && !ct.IsCancellationRequested && ex is IOException or InvalidDataException)
            {
                item.Mirror.FallBack();
                http.Dispose();
            }
            catch { http.Dispose(); throw; }
        }
    }

    // ---------------------------------------------------------------- decode producer loop (thread pool)
    private async Task DecodeLoopAsync(int gen, EngineItem item, EngineItem? initialNext, bool autoplay, CancellationToken ct)
    {
        GaplessAudioPipeline? pipeline = null;
        IAudioDecoder? openingDecoder = null;
        bool openingMirror = false;
        try
        {
            // Ensure WASAPI output format is known before constructing the pipeline
            EnsureOutputInitialized();
            if (ct.IsCancellationRequested || gen != Volatile.Read(ref _generation)) return;

            int outRate = _outRate;
            int outCh = _outChannels;
            _pipelineOutRate = outRate;
            _pipelineOutChannels = outCh;

            // Open HTTP stream: use header-only probe when starting mid-song via Range (not when using timeOffset)
            bool midStart = item.StartAt > 0.25 && item.TimeOffsetSeconds <= 0;
            HttpAudioStream http;
            try
            {
                (http, openingDecoder) = await OpenTrackAsync(item, midStart, ct).ConfigureAwait(false);
            }
            catch (UnsupportedAudioFormatException ex)
            {
                Log.Write($"[engine] {item.Id}: {ex.Message} -> delegating to legacy backend");
                if (!ct.IsCancellationRequested && gen == Volatile.Read(ref _generation))
                    DelegateToFallback(gen, item, initialNext, autoplay);
                return;
            }

            if (ct.IsCancellationRequested || gen != Volatile.Read(ref _generation)) return;
            _activeHttp = http;
            var meta = http.Metadata;
            openingMirror = http.IsMirror;
            var decoder = openingDecoder;
            EngineItem effectiveItem = item;
            double actualStart = 0;
            int effectiveOffset = 0;
            if (item.TimeOffsetSeconds > 0)
            {
                if (StreamUrlHelper.IsServerAppliedTimeOffset(meta, item.TimeOffsetSeconds))
                {
                    effectiveOffset = item.TimeOffsetSeconds;
                    actualStart = item.TimeOffsetSeconds;
                }
                else
                {
                    // Server returned a ready seekable rendition or original starting at 0:00 despite timeOffset=:
                    // clear offset to 0, strip timeOffset from URL, and seek cleanly via HTTP Range! (review3 1.2)
                    Log.Write($"[engine] {item.Id}: server returned seekable {meta.Quality ?? "stream"} from 0:00 despite timeOffset={item.TimeOffsetSeconds}; clearing offset and seeking via Range");
                    effectiveItem = item with { Url = StreamUrlHelper.WithTimeOffset(item.Url, 0), TimeOffsetSeconds = 0, StartAt = item.TimeOffsetSeconds };
                    _audibleItem = effectiveItem;
                    if (decoder.CanSeek)
                    {
                        long targetSample = (long)item.TimeOffsetSeconds * decoder.SampleRate;
                        decoder.SeekSample(targetSample);
                        actualStart = decoder.SampleRate > 0 ? decoder.CurrentSample / (double)decoder.SampleRate : item.TimeOffsetSeconds;
                    }
                }
            }
            else if (item.StartAt > 0 && decoder.CanSeek)
            {
                long targetSample = (long)Math.Round(item.StartAt * decoder.SampleRate);
                decoder.SeekSample(targetSample);
                actualStart = decoder.SampleRate > 0 ? decoder.CurrentSample / (double)decoder.SampleRate : item.StartAt;
            }

            var currentTrack = new DecodedTrack(effectiveItem.Id, decoder, meta, effectiveItem);
            pipeline = new GaplessAudioPipeline(outRate, outCh) { ApplyGainInPipeline = false };
            pipeline.SetCurrent(currentTrack, actualStart);
            openingDecoder = null; // owned by pipeline
            Volatile.Write(ref _audibleTrackInstanceId, currentTrack.InstanceId);
            _activeTimeOffsetSeconds = effectiveOffset;
            _initialHeaderDone = true;

            if (ct.IsCancellationRequested || gen != Volatile.Read(ref _generation)) return;

            double? decodedDur = decoder.DurationSeconds > 0
                ? (effectiveOffset > 0 ? decoder.DurationSeconds + effectiveOffset : decoder.DurationSeconds)
                : null;
            _duration = effectiveItem.DurationHint is { } durHint && durHint > 0 ? durHint : decodedDur;
            _activeStream = currentTrack.Metadata;
            Volatile.Write(ref _trackOriginFrame, 0);
            Volatile.Write(ref _trackOriginSeconds, actualStart);
            Volatile.Write(ref _position, actualStart);
            // Only now (after the old ring has been cleared) allow RenderAudio to consume this generation's frames
            _ring?.Clear();
            Volatile.Write(ref _ringGeneration, gen);

            // Start preloading the next song right away (128 KB prefix only, zero idle connections)
            if (initialNext is not null)
                Do(() => { if (gen == Volatile.Read(ref _generation)) StartPreload(gen, initialNext); });

            float[] chunk = new float[2048 * outCh];
            var transitions = new List<TrackTransition>(2);
            int seenNextVersion = -1;
            int startQueuedEpoch = -1;
            int minStartFrames = Math.Max(1024, outRate / 20); // ~50 ms before unpausing WASAPI
            bool clearSeekAfterWrite = false;
            long boundaryWrittenInstanceId = currentTrack.InstanceId;
            DecodedTrack? pendingManualTransition = null;

            while (!ct.IsCancellationRequested && gen == Volatile.Read(ref _generation))
            {
                // 1. Handle any pending Seek immediately
                long seekBits = Interlocked.Exchange(ref _pendingSeekBits, NoPendingSeek);
                if (seekBits != NoPendingSeek)
                {
                    double targetSec = BitConverter.Int64BitsToDouble(seekBits);
                    try
                    {
                        _activeHttp?.ClearSeekAbort();
                        double landed;
                        long audibleInstance = Volatile.Read(ref _audibleTrackInstanceId);
                        EngineItem? audible = _audibleItem;
                        if (pipeline.Current?.InstanceId != audibleInstance && audible is not null)
                        {
                            // Producer already decoded past track A's EOF into track B (including repeated same-ID
                            // track under RepeatTrack) while speakers are still playing the last ~1-2 s of track A:
                            // re-open track A at targetSec and re-preload track B cleanly.
                            var (reopenedHttp, reopenedDec) = await OpenTrackAsync(audible, targetSec > 0.25, ct).ConfigureAwait(false);
                            try
                            {
                                var reopenedMeta = reopenedHttp.Metadata;
                                _activeHttp = reopenedHttp;
                                var reopenedTrack = new DecodedTrack(audible.Id, reopenedDec, reopenedMeta, audible);
                                landed = 0;
                                if (targetSec > 0 && reopenedDec.CanSeek)
                                {
                                    long sample = (long)Math.Round(targetSec * reopenedDec.SampleRate);
                                    reopenedDec.SeekSample(sample);
                                    landed = reopenedDec.SampleRate > 0 ? reopenedDec.CurrentSample / (double)reopenedDec.SampleRate : targetSec;
                                }
                                pipeline.SetCurrent(reopenedTrack, landed);
                                pipeline.SetNext(null);
                                Volatile.Write(ref _audibleTrackInstanceId, reopenedTrack.InstanceId);
                                boundaryWrittenInstanceId = reopenedTrack.InstanceId;
                                pendingManualTransition = null;
                                Volatile.Write(ref _reloadNextOnAdvanceInstanceId, 0);
                                _reloadNextOnAdvanceItem = null;
                                _duration = reopenedTrack.DurationSeconds > 0 ? reopenedTrack.DurationSeconds : null;
                                _activeStream = reopenedMeta;
                                var queuedNext = _queuedNextItem;
                                if (queuedNext is not null)
                                    Do(() => { if (gen == Volatile.Read(ref _generation)) StartPreload(gen, queuedNext); });
                            }
                            catch
                            {
                                reopenedDec.Dispose();
                                throw;
                            }
                        }
                        else
                        {
                            landed = pipeline.SeekCurrent(targetSec);
                        }

                        lock (_outputLock)
                        {
                            _ring?.Clear();
                        }
                        Volatile.Write(ref _trackOriginFrame, 0);
                        Volatile.Write(ref _trackOriginSeconds, landed);
                        Volatile.Write(ref _position, landed);
                        _buffering = false;
                        _endedSignaledForGen = false;
                        // Defer clearing _seekInFlight until the first post-seek PCM chunk is written into _ring so
                        // RenderAudio never sees an empty ring right after seek (prevents Loading -> Playing flicker).
                        clearSeekAfterWrite = true;
                    }
                    catch (OperationCanceledException) { break; }
                    catch (StreamRepresentationChangedException ex)
                    {
                        // Representation changed on server during seek (e.g. pending rendition became ready): reload
                        // cleanly at the requested seek target (NOT the stale pre-seek position!).
                        Log.Write($"[engine] seek to {targetSec:0.0}s hit representation change on {_currentId}: {ex.Message} -> reloading at {targetSec:0.0}s");
                        _seekInFlight = false;
                        clearSeekAfterWrite = false;
                        var reloadItem = _audibleItem ?? item;
                        var reloadNext = _queuedNextItem;
                        bool wasPlaying = _wantPlay;
                        Do(() =>
                        {
                            if (gen == Volatile.Read(ref _generation))
                                LoadInternal(BuildReloadItem(reloadItem, targetSec, representationChanged: true), reloadNext, autoplay: wasPlaying, isRecoveryReload: false);
                        });
                        return;
                    }
                    catch (Exception ex) when (ex is not OperationCanceledException)
                    {
                        if (Interlocked.Read(ref _pendingSeekBits) == NoPendingSeek)
                        {
                            _seekInFlight = false;
                            clearSeekAfterWrite = false;
                        }
                        Log.Write($"[engine] seek to {targetSec:0.0}s failed on {_currentId}: {ex.Message}");
                    }
                }

                // 2. Attach or clear preloaded Next track whenever SetNext updated it
                AttachPendingNext(pipeline, ref seenNextVersion);

                var ring = _ring;
                if (ring is null) break;

                // 3. Produce PCM into ring buffer if there is room
                if (!ring.ProducerEof && ring.FreeFrames >= 2048)
                {
                    transitions.Clear();
                    int got;
                    try
                    {
                        got = pipeline.Read(chunk, transitions);
                    }
                    catch (OperationCanceledException) { break; }
                    catch (StreamRepresentationChangedException ex)
                    {
                        long audibleInstance = Volatile.Read(ref _audibleTrackInstanceId);
                        var curTrack = pipeline.Current;
                        if (curTrack is not null && curTrack.InstanceId != audibleInstance)
                        {
                            // Representation changed on the PRELOADED NEXT TRACK while track A is still audible in _ring:
                            // NEVER reload track A (that would cut off A ~1.5 s early).
                            var nextItem = curTrack.Tag as EngineItem ?? _queuedNextItem;
                            if (curTrack.InstanceId != boundaryWrittenInstanceId && nextItem is not null)
                            {
                                // Track B's boundary has not entered _ring yet -> reopen B fresh right here for true gapless!
                                Log.Write($"[engine] preloaded next {nextItem.Id} changed representation ({ex.Message}); reopening fresh before boundary");
                                HttpAudioStream? freshHttp = null;
                                try
                                {
                                    IAudioDecoder freshDec;
                                    (freshHttp, freshDec) = await OpenTrackAsync(nextItem, false, ct).ConfigureAwait(false);
                                    var freshMeta = freshHttp.Metadata;
                                    _activeHttp = freshHttp;
                                    lock (_preloadLock) { _attachedNextHttp = null; }
                                    freshHttp = null;
                                    var freshTrack = new DecodedTrack(nextItem.Id, freshDec, freshMeta, nextItem);
                                    pipeline.SetCurrent(freshTrack, 0);
                                    pendingManualTransition = freshTrack;
                                    continue;
                                }
                                catch (OperationCanceledException)
                                {
                                    freshHttp?.Dispose();
                                    break;
                                }
                                catch (Exception reopenEx)
                                {
                                    freshHttp?.Dispose();
                                    Log.Write($"[engine] preloaded next {nextItem.Id} fresh reopen failed ({reopenEx.Message}); letting audible track finish");
                                    pipeline.SetNext(null);
                                    ring.MarkEof();
                                    continue;
                                }
                            }

                            // Track B's boundary already entered _ring: let track A finish uninterrupted, then reload B from 0.0 on advance.
                            Log.Write($"[engine] preloaded next {nextItem?.Id ?? curTrack.Id} changed representation after boundary ({ex.Message}); deferring clean reload to track advance");
                            if (nextItem is not null)
                            {
                                _reloadNextOnAdvanceItem = nextItem;
                                Volatile.Write(ref _reloadNextOnAdvanceInstanceId, curTrack.InstanceId);
                            }
                            pipeline.SetNext(null);
                            ring.MarkEof();
                            continue;
                        }

                        // Representation changed on the currently audible track: seamlessly reload it at its current position.
                        Log.Write($"[engine] {item.Id}: {ex.Message} -> reloading cleanly at {Volatile.Read(ref _position):0.0} s");
                        var reloadItem = _audibleItem ?? item;
                        var reloadNext = _queuedNextItem;
                        double reloadPos = Volatile.Read(ref _position);
                        bool wasPlaying = _wantPlay;
                        Do(() =>
                        {
                            if (gen == Volatile.Read(ref _generation))
                                LoadInternal(BuildReloadItem(reloadItem, reloadPos, representationChanged: true), reloadNext, autoplay: wasPlaying, isRecoveryReload: false);
                        });
                        return;
                    }
                    catch (IOException) when (Interlocked.Read(ref _pendingSeekBits) != NoPendingSeek)
                    {
                        // Active HTTP stream was intentionally aborted by Seek(): loop back to execute seek!
                        continue;
                    }

                    if (got > 0)
                    {
                        if (pendingManualTransition is not null)
                        {
                            transitions.Insert(0, new TrackTransition(0, pendingManualTransition));
                            pendingManualTransition = null;
                        }
                        int framesWritten = ring.Write(chunk.AsSpan(0, got), transitions.Count > 0 ? transitions : null);
                        if (transitions.Count > 0)
                            boundaryWrittenInstanceId = transitions[^1].NewTrack.InstanceId;
                        if (clearSeekAfterWrite && Interlocked.Read(ref _pendingSeekBits) == NoPendingSeek)
                        {
                            clearSeekAfterWrite = false;
                            _seekInFlight = false;
                            if (_outputInvalidated && _wantPlay)
                                Do(() => HandleDeferredOutputRecovery(gen));
                        }
                        // When a preloaded next track is promoted to current, immediately open its streaming
                        // connection past the 64 KB prefix so playback continues smoothly without delay.
                        if (transitions.Count > 0)
                        {
                            HttpAudioStream? promotedHttp;
                            lock (_preloadLock) { promotedHttp = _attachedNextHttp; _attachedNextHttp = null; }
                            if (promotedHttp is not null)
                            {
                                _activeHttp = promotedHttp;
                                try
                                {
                                    promotedHttp.PromoteToStreaming();
                                }
                                catch (OperationCanceledException) { break; }
                                catch (StreamRepresentationChangedException ex)
                                {
                                    var promotedTrack = transitions[^1].NewTrack;
                                    var nextItem = promotedTrack.Tag as EngineItem ?? _queuedNextItem;
                                    // Expiration can take longer than A's remaining audio. If B already crossed the
                                    // boundary, reload at the *audible* position; otherwise defer its one origin open
                                    // until the boundary instead of trying it under the short gapless deadline too.
                                    if (promotedHttp.IsMirror && nextItem is not null)
                                    {
                                        _reloadNextOnAdvanceItem = nextItem;
                                        Volatile.Write(ref _reloadNextOnAdvanceInstanceId, promotedTrack.InstanceId);
                                        if (promotedTrack.InstanceId == Volatile.Read(ref _audibleTrackInstanceId))
                                        {
                                            Do(() =>
                                            {
                                                if (gen == Volatile.Read(ref _generation))
                                                    LoadInternal(BuildReloadItem(nextItem, Position, representationChanged: true), _queuedNextItem, _wantPlay, isRecoveryReload: false);
                                            });
                                            return;
                                        }
                                        pipeline.SetNext(null);
                                        ring.MarkEof();
                                        continue;
                                    }
                                    // B's representation changed right as it was promoted past its 64 KB prefix (its
                                    // rendition got ready while A played: the usual case while the playback library is
                                    // being made). Nothing of B has been heard, and what B produced so far sits in the
                                    // ring right after A's end: reopen B on its new representation and carry on from
                                    // exactly there, so the change stays gapless (review 4 §2.5). It used to let A finish
                                    // and reload B from 0 on the advance: a gap at the start of B.
                                    if (nextItem is not null && ReferenceEquals(pipeline.Current, promotedTrack))
                                    {
                                        HttpAudioStream? freshHttp = null;
                                        // only while what is left of A in the ring plays: past B's boundary the old
                                        // deferral (reload B on the advance) would no longer fire
                                        double ringLeft = ring.AvailableFrames / (double)Math.Max(1, pipeline.OutputSampleRate);
                                        using var inTime = CancellationTokenSource.CreateLinkedTokenSource(ct);
                                        inTime.CancelAfter(TimeSpan.FromSeconds(Math.Clamp(ringLeft - 0.3, 0.2, 1.5)));
                                        try
                                        {
                                            IAudioDecoder freshDec;
                                            (freshHttp, freshDec) = await OpenTrackAsync(nextItem, false, inTime.Token).ConfigureAwait(false);
                                            var freshMeta = freshHttp.Metadata;
                                            var openedHttp = freshHttp;
                                            freshHttp = null; // the decoder owns it now
                                            if (freshDec.CanSeek)
                                            {
                                                var carried = new DecodedTrack(promotedTrack, freshDec, freshMeta);
                                                double at;
                                                try { at = pipeline.ContinueCurrentWith(carried); }
                                                catch { carried.Dispose(); throw; } // the pipeline is as it was
                                                _activeHttp = openedHttp;
                                                // B is not audible yet: its boundary in the ring carries the old
                                                // representation's metadata, so the new one waits for that boundary
                                                Volatile.Write(ref _promotedMetaInstance, promotedTrack.InstanceId);
                                                _promotedMeta = freshMeta;
                                                Log.Write($"[engine] promote {nextItem.Id} hit representation change ({ex.Message}); carried on from the new one at {at:0.000} s");
                                                continue;
                                            }
                                            freshDec.Dispose();
                                        }
                                        catch (OperationCanceledException) when (ct.IsCancellationRequested) { freshHttp?.Dispose(); break; }
                                        catch (Exception reopenEx)
                                        {
                                            // (a reopen that did not make it in time lands here too)
                                            freshHttp?.Dispose();
                                            Log.Write($"[engine] promote {nextItem.Id}: reopening on the new representation failed ({reopenEx.Message})");
                                        }
                                    }
                                    // Could not carry on (the new one cannot seek, or did not open): let A play out its
                                    // remaining ring buffer untouched, then reload B cleanly at 0.0 on advance.
                                    Log.Write($"[engine] promote {nextItem?.Id ?? promotedTrack.Id} hit representation change ({ex.Message}); deferring clean reload to track advance");
                                    if (nextItem is not null)
                                    {
                                        _reloadNextOnAdvanceItem = nextItem;
                                        Volatile.Write(ref _reloadNextOnAdvanceInstanceId, promotedTrack.InstanceId);
                                    }
                                    pipeline.SetNext(null);
                                    ring.MarkEof();
                                    continue;
                                }
                                catch (Exception promoteEx)
                                {
                                    Log.Write($"[engine] promote streaming warning: {promoteEx.Message}");
                                }
                            }
                        }

                        // Start WASAPI output as soon as ~50 ms is buffered and playback is wanted
                        // (covers initial load as well as resuming after Pause + Seek cleared the ring)
                        if (_wantPlay && !_outputStarted && ring.AvailableFrames >= minStartFrames)
                        {
                            int epoch = Volatile.Read(ref _outputStopEpoch);
                            if (startQueuedEpoch != epoch)
                            {
                                startQueuedEpoch = epoch;
                                Do(() =>
                                {
                                    if (gen != Volatile.Read(ref _generation) || !_wantPlay || _outputStarted) return;
                                    StartOutputSafe(gen);
                                });
                            }
                        }
                        else if (_buffering && _wantPlay && ring.AvailableFrames >= minStartFrames)
                        {
                            _buffering = false;
                            Do(() =>
                            {
                                if (gen != Volatile.Read(ref _generation) || !_wantPlay) return;
                                SetState(EngineState.Playing);
                                _smtc.UpdateStatus(EngineState.Playing);
                            });
                        }
                        if (framesWritten > 0) continue;
                    }
                    else
                    {
                        ring.MarkEof();
                        if (clearSeekAfterWrite && Interlocked.Read(ref _pendingSeekBits) == NoPendingSeek)
                        {
                            clearSeekAfterWrite = false;
                            _seekInFlight = false;
                        }
                        // Very short track (< 50 ms) that already hit EOF: still start WASAPI so it plays & fires Ended
                        if (_wantPlay && !_outputStarted)
                        {
                            int epoch = Volatile.Read(ref _outputStopEpoch);
                            if (startQueuedEpoch != epoch)
                            {
                                startQueuedEpoch = epoch;
                                Do(() =>
                                {
                                    if (gen != Volatile.Read(ref _generation) || !_wantPlay || _outputStarted) return;
                                    StartOutputSafe(gen);
                                });
                            }
                        }
                    }
                }

                // 4. Ring is full or at EOF: ensure output is running if playback was requested, then sleep
                if (_wantPlay && !_outputStarted && (ring.AvailableFrames >= minStartFrames || ring.ProducerEof))
                {
                    int epoch = Volatile.Read(ref _outputStopEpoch);
                    if (startQueuedEpoch != epoch)
                    {
                        startQueuedEpoch = epoch;
                        Do(() =>
                        {
                            if (gen != Volatile.Read(ref _generation) || !_wantPlay || _outputStarted) return;
                            StartOutputSafe(gen);
                        });
                    }
                }
                _wakeDecode.Reset();
                if (Interlocked.Read(ref _pendingSeekBits) != NoPendingSeek) continue;
                try { _wakeDecode.Wait(25, ct); }
                catch (OperationCanceledException) { break; }
            }
        }
        catch (OperationCanceledException)
        {
            // Normal cancellation on Load/Stop/Dispose
        }
        catch (StreamRepresentationChangedException) when (openingDecoder is not null && openingMirror && item.Mirror.OriginOnly)
        {
            // A takeover's initial SeekSample failed before the pipeline was installed.
            Do(() =>
            {
                if (gen == Volatile.Read(ref _generation))
                    LoadInternal(BuildReloadItem(item, Position, representationChanged: true), _queuedNextItem, _wantPlay, isRecoveryReload: false);
            });
        }
        catch (Exception ex)
        {
            if (!ct.IsCancellationRequested && gen == Volatile.Read(ref _generation))
            {
                bool isDeviceErr = ex is AudioOutputDeviceException;
                bool isNetworkErr = !isDeviceErr && HttpAudioStream.IsNetworkTransportError(ex);
                string msg = DescribeException(ex);
                Log.Write($"[engine] {item.Id} failed ({ex.GetType().Name}, device={isDeviceErr}, network={isNetworkErr}): {ex.Message}");
                Do(() =>
                {
                    if (gen != Volatile.Read(ref _generation)) return;
                    _error = msg;
                    _errorIsOutputDevice = isDeviceErr;
                    _errorIsNetwork = isNetworkErr;
                    _wantPlay = false;
                    StopOutputLocked();
                    SetState(EngineState.Error);
                    _smtc.UpdateStatus(EngineState.Stopped);
                });
            }
        }
        finally
        {
            if (gen == Volatile.Read(ref _generation)) _activeHttp = null;
            openingDecoder?.Dispose();
            pipeline?.Dispose();
        }
    }

    private void StartPreload(int gen, EngineItem next)
    {
        CancelPreloadWorker();
        var cts = new CancellationTokenSource();
        _preloadCts = cts;
        var ct = cts.Token;

        _ = Task.Run(async () =>
        {
            try
            {
                var (http, decoder) = await OpenTrackAsync(next, true, ct).ConfigureAwait(false);
                if (ct.IsCancellationRequested || gen != Volatile.Read(ref _generation)) { decoder.Dispose(); return; }
                StoreReadyNext(gen, next, decoder, http.Metadata, http);
            }
            catch (OperationCanceledException) { }
            catch (Exception ex)
            {
                // Preloaded next song failed (e.g. missing file or unsupported format): drop silently now so it is
                // loaded fresh (and properly reported or delegated) when its turn comes.
                Log.Write($"[engine] preload {next.Id} skipped ({ex.GetType().Name}): {ex.Message}");
                if (gen == Volatile.Read(ref _generation) && _nextId == next.Id) _nextId = null;
            }
        });
    }

    private HttpAudioStream? _attachedNextHttp;

    private void StoreReadyNext(int gen, EngineItem item, IAudioDecoder decoder, StreamMetadata meta, HttpAudioStream httpRef)
    {
        lock (_preloadLock)
        {
            if (gen != Volatile.Read(ref _generation)) { decoder.Dispose(); return; }
            _readyNext?.Dispose();
            _readyNext = new DecodedTrack(item.Id, decoder, meta, item);
            _readyNextHttp = httpRef;
            _nextCleared = false;
            _nextVersion++;
        }
        _wakeDecode.Set();
    }

    private void ClearReadyNext(bool markCleared = false)
    {
        lock (_preloadLock)
        {
            _readyNext?.Dispose();
            _readyNext = null;
            _readyNextHttp = null;
            if (markCleared) { _nextCleared = true; _nextVersion++; }
        }
    }

    private void AttachPendingNext(GaplessAudioPipeline pipeline, ref int seenVersion)
    {
        DecodedTrack? toAttach = null;
        HttpAudioStream? toAttachHttp = null;
        bool shouldClear = false;
        lock (_preloadLock)
        {
            if (_nextVersion == seenVersion) return;
            seenVersion = _nextVersion;
            if (_nextCleared)
            {
                shouldClear = true;
                _nextCleared = false;
                _attachedNextHttp = null;
            }
            else if (_readyNext is not null)
            {
                toAttach = _readyNext;
                toAttachHttp = _readyNextHttp;
                _readyNext = null;
                _readyNextHttp = null;
                _attachedNextHttp = toAttachHttp;
            }
        }
        if (shouldClear) pipeline.SetNext(null);
        else if (toAttach is not null) pipeline.SetNext(toAttach);
    }

    // ---------------------------------------------------------------- WASAPI output management
    private void EnsureOutputInitialized()
    {
        lock (_outputLock)
        {
            if (_outputInvalidated)
            {
                DisposeOutputLocked();
                _outputInvalidated = false;
            }
            if (_wasapi is not null || (_headlessMode && Silent)) return;
            CreateOutputLocked(forceSystemDefault: false);
        }
    }

    private void RecreateOutputLocked(bool restartPlaying)
    {
        lock (_outputLock)
        {
            DisposeOutputLocked();
            _outputInvalidated = false;
            CreateOutputLocked(forceSystemDefault: false);
            if (restartPlaying) StartOutputLocked();
        }
    }

    private WasapiPlayer BuildDefaultWasapiPlayer() =>
        new WasapiPlayerBuilder()
            .WithDefaultDeviceStreamRouting()
            .WithSharedMode()
            .WithEventSync()
            .WithLatency(60)
            .WithCategory(AudioStreamCategory.Media)
            .WithMmcssThreadPriority("Audio")
            .BuildAsync()
            .ConfigureAwait(false).GetAwaiter().GetResult();

    private void CreateOutputLocked(bool forceSystemDefault = false)
    {
        try
        {
            WasapiPlayer player;
            if (forceSystemDefault || string.IsNullOrEmpty(_preferredDeviceId))
            {
                if (forceSystemDefault && !string.IsNullOrEmpty(_preferredDeviceId))
                {
                    _usingFallbackDefault = true;
                    Post(() => OutputDeviceFallback?.Invoke(null));
                }
                else
                {
                    _usingFallbackDefault = false;
                }
                player = BuildDefaultWasapiPlayer();
            }
            else
            {
                using var mm = FindMmDevice(_preferredDeviceId);
                if (mm is not null)
                {
                    try
                    {
                        player = new WasapiPlayerBuilder()
                            .WithDevice(mm)
                            .WithSharedMode()
                            .WithEventSync()
                            .WithLatency(60)
                            .WithCategory(AudioStreamCategory.Media)
                            .WithMmcssThreadPriority("Audio")
                            .Build();
                        _usingFallbackDefault = false;
                    }
                    catch (Exception ex)
                    {
                        // Temporarily fall back to Windows default without erasing the user's preferred device setting.
                        Log.Write($"[engine] output device '{_preferredDeviceId}' failed ({ex.Message}), temporarily falling back to system default");
                        _usingFallbackDefault = true;
                        Post(() => OutputDeviceFallback?.Invoke(null));
                        player = BuildDefaultWasapiPlayer();
                    }
                }
                else
                {
                    Log.Write($"[engine] output device '{_preferredDeviceId}' not found, temporarily using system default");
                    _usingFallbackDefault = true;
                    Post(() => OutputDeviceFallback?.Invoke(null));
                    player = BuildDefaultWasapiPlayer();
                }
            }

            // Query mix format safely (fall back to 48 kHz stereo float which shared-mode WASAPI always accepts)
            int rate = 48000, ch = 2;
            try
            {
                var mix = player.DeviceMixFormat;
                if (mix is { SampleRate: >= 8000 and <= 384000, Channels: >= 1 and <= 2 })
                {
                    rate = mix.SampleRate;
                    ch = mix.Channels;
                }
                else if (mix is { SampleRate: >= 8000 and <= 384000 })
                {
                    rate = mix.SampleRate;
                }
            }
            catch { }

            _outRate = rate;
            _outChannels = ch;
            // 2.0 s PCM ring buffer (~768 KB at 48 kHz stereo): paired with HttpAudioStream's 4 MB read-ahead buffer.
            _ring = new PcmRingBuffer(rate * 2, ch);
            _renderProvider = new RenderWaveProvider(this, rate, ch);
            player.Init(_renderProvider);
            var subscribedPlayer = player;
            player.PlaybackStopped += (_, e) => OnWasapiPlaybackStopped(subscribedPlayer, e);
            Volatile.Write(ref _expectedIntentionalStops, 0);
            _wasapi = player;
            _headlessMode = false;
        }
        catch (Exception ex)
        {
            if (Silent)
            {
                // Headless CI / silent E2E environment without an audio endpoint: run silent clock
                Log.Write($"[engine] WASAPI init unavailable in silent test mode ({ex.Message}); using silent clock");
                _outRate = 48000;
                _outChannels = 2;
                _ring = new PcmRingBuffer(48000 * 2, 2);
                _renderProvider = new RenderWaveProvider(this, 48000, 2);
                _headlessMode = true;
                return;
            }
            _headlessMode = false;
            Log.Write($"[engine] WASAPI init failed ({ex.Message})");
            throw new AudioOutputDeviceException($"无法打开音频输出设备：{ex.Message}", ex);
        }
    }

    private void OnWasapiPlaybackStopped(WasapiPlayer stoppedPlayer, StoppedEventArgs e)
    {
        if (_disposed || !ReferenceEquals(_wasapi, stoppedPlayer)) return;
        // Ignore normal intentional stops (e.g. Load flushing the hardware buffer before starting a new track).
        if (e.Exception is null)
        {
            int prev = Volatile.Read(ref _expectedIntentionalStops);
            while (prev > 0)
            {
                if (Interlocked.CompareExchange(ref _expectedIntentionalStops, prev - 1, prev) == prev)
                    return;
                prev = Volatile.Read(ref _expectedIntentionalStops);
            }
        }
        // If paused or mid-seek (e.g. USB DAC unplugged while paused), defer recovery instead of dropping it so the
        // next Play() or seek completion rebuilds WASAPI cleanly rather than sticking in Loading.
        if (!_wantPlay || _seekInFlight)
        {
            _outputInvalidated = true;
            Log.Write($"[engine] WASAPI stopped while paused/seeking ({e.Exception?.Message ?? "设备已断开"}); deferring recovery");
            return;
        }
        Do(() => HandleUnexpectedOutputStop(stoppedPlayer, e.Exception));
    }

    private void TryRecoverOutputAndReload(string context, string failUserMessage)
    {
        int attempt = Interlocked.Increment(ref _consecutiveOutputRecoveries);
        if (attempt > MaxConsecutiveOutputRecoveries)
        {
            FailOutputDevice($"{context}: exceeded {MaxConsecutiveOutputRecoveries} consecutive recoveries", "音频输出设备持续异常，已停止播放，请检查输出设备设置");
            return;
        }

        var resumeItem = _audibleItem;
        var resumeNext = _queuedNextItem;
        double resumePos = Volatile.Read(ref _position);
        try
        {
            lock (_outputLock)
            {
                DisposeOutputLocked();
                _outputInvalidated = false;
                // Retry the user's preferred device once on the first recovery attempt in case of a brief glitch;
                // on subsequent attempts (or if unavailable) fall back temporarily to Windows default without wiping preference.
                bool forceDefault = attempt > 1 || _usingFallbackDefault;
                CreateOutputLocked(forceSystemDefault: forceDefault);
            }
            if (resumeItem is not null)
            {
                Log.Write($"[engine] {context} recovery #{attempt} succeeded ({_outRate} Hz {_outChannels} ch); reloading {resumeItem.Id} at {resumePos:0.0} s");
                LoadInternal(BuildReloadItem(resumeItem, resumePos, representationChanged: false), resumeNext, autoplay: true, isRecoveryReload: true);
            }
        }
        catch (Exception recEx)
        {
            FailOutputDevice($"{context} recovery #{attempt} failed ({recEx.Message})", failUserMessage);
        }
    }

    private void HandleDeferredOutputRecovery(int gen)
    {
        if (_disposed || _usingFallback || gen != Volatile.Read(ref _generation) || !_wantPlay) return;
        Log.Write("[engine] performing deferred WASAPI output recovery");
        TryRecoverOutputAndReload("deferred WASAPI", "音频输出设备已断开，未找到可用的输出设备");
    }

    private void HandleUnexpectedOutputStop(WasapiPlayer deadPlayer, Exception? ex)
    {
        if (_disposed || _usingFallback || !_wantPlay || _seekInFlight) return;
        lock (_outputLock)
        {
            if (!ReferenceEquals(_wasapi, deadPlayer)) return;
            if (ex is null && deadPlayer.PlaybackState == PlaybackState.Playing) return;
        }

        string reason = ex?.Message ?? "设备已断开";
        Log.Write($"[engine] WASAPI playback stopped unexpectedly ({reason}); attempting recovery");
        TryRecoverOutputAndReload("WASAPI unexpected stop", "音频输出设备已断开，未找到可用的输出设备");
    }

    private void FailOutputDevice(string logReason, string userMessage)
    {
        Log.Write($"[engine] {logReason}");
        CancelCurrentWorkers();
        _error = userMessage;
        _errorIsOutputDevice = true;
        _errorIsNetwork = false;
        _wantPlay = false;
        SetState(EngineState.Error);
        _smtc.UpdateStatus(EngineState.Stopped);
    }

    /// <summary>Starts WASAPI output, always reloading cleanly via LoadInternal if recreation is required (never hot-swapping _ring under a running decode loop).</summary>
    private bool StartOutputSafe(int gen)
    {
        try
        {
            if (_outputInvalidated)
            {
                HandleDeferredOutputRecovery(gen);
                return false;
            }
            StartOutputLocked();
            return true;
        }
        catch (Exception ex)
        {
            Log.Write($"[engine] WASAPI StartOutput failed ({ex.Message}); recreating output and reloading cleanly");
            TryRecoverOutputAndReload("WASAPI start", "音频输出设备不可用，请检查输出设备设置");
            return false;
        }
    }

    private static MMDevice? FindMmDevice(string winRtDeviceId)
    {
        try
        {
            using var enumerator = new MMDeviceEnumerator();
            foreach (var d in enumerator.EnumerateAudioEndPoints(DataFlow.Render, DeviceState.Active))
            {
                if (winRtDeviceId.Equals(d.ID, StringComparison.OrdinalIgnoreCase) ||
                    winRtDeviceId.Contains(d.ID, StringComparison.OrdinalIgnoreCase))
                    return d;
                d.Dispose();
            }
        }
        catch (Exception ex)
        {
            Log.Write($"[engine] device lookup failed: {ex.Message}");
        }
        return null;
    }

    private void StartOutputLocked()
    {
        lock (_outputLock)
        {
            if (_headlessMode)
            {
                _headlessClock ??= new Timer(_ => PumpHeadless(), null, 20, 20);
                _outputStarted = true;
                return;
            }
            if (_wasapi is null) CreateOutputLocked();
            if (_wasapi is not null && _wasapi.PlaybackState != PlaybackState.Playing)
                _wasapi.Play();
            _outputStarted = true;
        }
    }

    private void PauseOutputLocked()
    {
        lock (_outputLock)
        {
            _outputStarted = false;
            Interlocked.Increment(ref _outputStopEpoch);
            _headlessClock?.Dispose();
            _headlessClock = null;
            if (_wasapi is not null && _wasapi.PlaybackState == PlaybackState.Playing)
                _wasapi.Pause();
        }
    }

    private void StopOutputLocked()
    {
        lock (_outputLock)
        {
            _outputStarted = false;
            Interlocked.Increment(ref _outputStopEpoch);
            _headlessClock?.Dispose();
            _headlessClock = null;
            if (_wasapi is not null && _wasapi.PlaybackState != PlaybackState.Stopped)
            {
                Interlocked.Increment(ref _expectedIntentionalStops);
                _wasapi.Stop();
            }
        }
    }

    private void DisposeOutputLocked()
    {
        _outputStarted = false;
        Interlocked.Increment(ref _outputStopEpoch);
        _headlessClock?.Dispose();
        _headlessClock = null;
        var old = _wasapi;
        _wasapi = null;
        if (old is not null)
        {
            try { old.Stop(); } catch { }
            try { old.Dispose(); } catch { }
        }
    }

    private void PumpHeadless()
    {
        if (!_wantPlay || _renderProvider is null) return;
        byte[] dummy = new byte[(_outRate / 50) * _outChannels * sizeof(float)];
        _renderProvider.Read(dummy);
    }

    // ---------------------------------------------------------------- real-time WASAPI render callback
    private int RenderAudio(Span<byte> destBytes, List<RingTrackBoundary> crossedScratch)
    {
        var destFloats = MemoryMarshal.Cast<byte, float>(destBytes);
        var ring = _ring;
        int gen = Volatile.Read(ref _generation);

        if (ring is null || !_wantPlay || _seekInFlight || gen != Volatile.Read(ref _ringGeneration))
        {
            destFloats.Clear();
            // If a seek stays in flight > 250 ms (e.g. slow WAN fetch), transition to Loading so UI and auto-downgrade react
            if (_seekInFlight && _wantPlay && !_buffering &&
                Environment.TickCount64 - Volatile.Read(ref _seekStartedTick) >= SlowSeekLoadingThresholdMs)
            {
                _buffering = true;
                Do(() =>
                {
                    if (gen != Volatile.Read(ref _generation) || !_wantPlay || !_seekInFlight) return;
                    SetState(EngineState.Loading);
                    _smtc.UpdateStatus(EngineState.Loading);
                });
            }
            return destBytes.Length;
        }

        crossedScratch.Clear();
        int got = ring.Read(destFloats, crossedScratch, out long totalReadFrames, out bool isEof);

        if (got == 0)
        {
            destFloats.Clear();
            if (isEof)
            {
                if (!_endedSignaledForGen)
                {
                    _endedSignaledForGen = true;
                    Do(() => OnPlaybackDrained(gen));
                }
            }
            else if (!_buffering)
            {
                _buffering = true;
                Do(() =>
                {
                    if (gen != Volatile.Read(ref _generation) || !_wantPlay) return;
                    SetState(EngineState.Loading);
                    _smtc.UpdateStatus(EngineState.Loading);
                });
            }
            return destBytes.Length;
        }

        if (got < destFloats.Length)
            destFloats[got..].Clear();

        // Apply instant volume / mute / loudness gain + soft limiter (or zero output when SONUS_E2E_SILENT=1)
        GaplessAudioPipeline.ApplyGainBuffer(
            destFloats[..got],
            _outChannels,
            _outRate,
            (float)Volatile.Read(ref _volume),
            _muted,
            (float)Volatile.Read(ref _gainMultiplier),
            Silent,
            ref _smoothedGain);

        // Handle exact sample-accurate gapless track transitions as the speaker crosses the boundary
        for (int i = 0; i < crossedScratch.Count; i++)
        {
            var b = crossedScratch[i];
            _currentId = b.TrackId;
            Volatile.Write(ref _audibleTrackInstanceId, b.TrackInstanceId);
            _nextId = null;
            if (b.Tag is EngineItem nextItem)
            {
                _audibleItem = nextItem;
                if (_queuedNextItem?.Id == nextItem.Id) _queuedNextItem = null;
            }
            _duration = b.DurationSeconds > 0 ? b.DurationSeconds : (b.Tag is EngineItem ni ? ni.DurationHint : null);
            var promoted = _promotedMeta;
            if (promoted is not null && Volatile.Read(ref _promotedMetaInstance) == b.TrackInstanceId)
            {
                _activeStream = promoted; // B was carried on from a new representation (review 4 §2.5)
                _promotedMeta = null;
            }
            else _activeStream = b.Metadata;
            _activeTimeOffsetSeconds = 0;
            Volatile.Write(ref _trackOriginFrame, b.FrameIndex);
            Volatile.Write(ref _trackOriginSeconds, 0.0);
            var boundaryCopy = b;
            Do(() => OnTrackAdvanced(gen, boundaryCopy));
        }

        // Update audible playback position unless a seek is currently in flight (avoids 1-frame snap-back)
        if (!_seekInFlight && Interlocked.Read(ref _pendingSeekBits) == NoPendingSeek)
        {
            double latencySec = 0;
            try { if (_wasapi is { } w) latencySec = Math.Clamp(w.CurrentLatency.TotalSeconds, 0, 0.25); } catch { }
            long playedFramesInTrack = Math.Max(0, totalReadFrames - Volatile.Read(ref _trackOriginFrame));
            double pos = Volatile.Read(ref _trackOriginSeconds) + Math.Max(0, (playedFramesInTrack / (double)_outRate) - latencySec);
            if (_duration is { } d && d > 0 && pos > d) pos = d;
            Volatile.Write(ref _position, pos);
        }

        // Wake producer so it refills the ring buffer promptly
        _wakeDecode.Set();

        if (!_audioStartedForGen || _state == EngineState.Loading)
        {
            _audioStartedForGen = true;
            if (Volatile.Read(ref _playbackHealthySinceTick) == 0)
                Volatile.Write(ref _playbackHealthySinceTick, Environment.TickCount64);
            if (Interlocked.Exchange(ref _firstAudioPostedGen, gen) != gen || _state == EngineState.Loading)
                Do(() => OnFirstAudioRendered(gen));
        }
        else if (Volatile.Read(ref _consecutiveOutputRecoveries) > 0)
        {
            long healthySince = Volatile.Read(ref _playbackHealthySinceTick);
            if (healthySince > 0 && Environment.TickCount64 - healthySince >= SustainedPlaybackResetMs)
                Interlocked.Exchange(ref _consecutiveOutputRecoveries, 0);
        }

        if (isEof && !_endedSignaledForGen)
        {
            _endedSignaledForGen = true;
            Do(() => OnPlaybackDrained(gen));
        }

        return destBytes.Length;
    }

    private void OnFirstAudioRendered(int gen)
    {
        if (gen != Volatile.Read(ref _generation) || !_wantPlay) return;
        if (_loadClock is { } c)
        {
            Log.Write($"[engine] {_currentId} playing (native) after {c.ElapsedMilliseconds} ms");
            _loadClock = null;
        }
        SetState(EngineState.Playing);
        _smtc.UpdateStatus(EngineState.Playing);
        UpdateSmtcTimeline();
    }

    private void OnTrackAdvanced(int gen, RingTrackBoundary boundary)
    {
        if (gen != Volatile.Read(ref _generation)) return;
        Log.Write($"[engine] gapless -> {boundary.TrackId} (duration {boundary.DurationSeconds:0.0} s)");
        if (boundary.Tag is EngineItem nextItem)
            _smtc.UpdateMetadata(nextItem);
        _smtc.UpdateStatus(EngineState.Playing);
        UpdateSmtcTimeline();
        if (boundary.TrackInstanceId == Volatile.Read(ref _reloadNextOnAdvanceInstanceId) &&
            _reloadNextOnAdvanceItem is { } reloadNextItem)
        {
            Volatile.Write(ref _reloadNextOnAdvanceInstanceId, 0);
            _reloadNextOnAdvanceItem = null;
            bool wasPlaying = _wantPlay;
            Log.Write($"[engine] reloading {reloadNextItem.Id} cleanly from 0.0 s after preloaded representation change");
            // Advance MusicService's queue index first, then reload B cleanly on the new representation
            LoadInternal(reloadNextItem with { StartAt = 0 }, null, autoplay: wasPlaying, isRecoveryReload: false);
            int newGen = Volatile.Read(ref _generation);
            Post(newGen, () => Advanced?.Invoke(boundary.TrackId));
            return;
        }
        Post(gen, () => Advanced?.Invoke(boundary.TrackId));
    }

    private void OnPlaybackDrained(int gen)
    {
        if (gen != Volatile.Read(ref _generation) || _state == EngineState.Error) return;
        _wantPlay = false;
        StopOutputLocked();
        SetState(EngineState.Stopped);
        _smtc.UpdateStatus(EngineState.Stopped);
        Post(gen, () => Ended?.Invoke());
    }

    private string? _remoteShown; // the song of another device that the media controls show (engine thread)

    public void ShowRemote(EngineItem? item, bool playing, double position)
    {
        int gen = Volatile.Read(ref _generation);
        Do(() =>
        {
            if (gen != Volatile.Read(ref _generation) || _currentId is not null) return; // this device plays again
            if (item is null) { if (_remoteShown is not null) _smtc.Clear(); _remoteShown = null; return; }
            if (_remoteShown != item.Id) _smtc.UpdateMetadata(item);
            _remoteShown = item.Id;
            _smtc.UpdateStatus(playing ? EngineState.Playing : EngineState.Paused);
            _smtc.UpdateTimeline(position, item.DurationHint);
        });
    }

    private void UpdateSmtcTimeline()
    {
        if (_state is EngineState.Playing or EngineState.Paused)
            _smtc.UpdateTimeline(Volatile.Read(ref _position), _duration);
    }

    // ---------------------------------------------------------------- fallback delegation for exotic containers
    private void DelegateToFallback(int gen, EngineItem item, EngineItem? next, bool autoplay)
    {
        Do(() =>
        {
            if (gen != Volatile.Read(ref _generation)) return;
            StopOutputLocked();
            _smtc.Clear();
            if (_fallback is null)
            {
                var fb = new LegacyAudioBackend(_ui)
                {
                    Volume = Volume,
                    Muted = Muted,
                    GainMultiplier = GainMultiplier,
                };
                fb.StateChanged += () => { if (_usingFallback) StateChanged?.Invoke(); };
                fb.Advanced += id => { if (_usingFallback) Advanced?.Invoke(id); };
                fb.Ended += () => { if (_usingFallback) Ended?.Invoke(); };
                fb.NextRequested += () => { if (_usingFallback) NextRequested?.Invoke(); };
                fb.PreviousRequested += () => { if (_usingFallback) PreviousRequested?.Invoke(); };
                fb.PlayRequested += () => { if (_usingFallback) PlayRequested?.Invoke(); };
                fb.PauseRequested += () => { if (_usingFallback) PauseRequested?.Invoke(); };
                fb.SeekRequested += to => { if (_usingFallback) SeekRequested?.Invoke(to); };
                if (_preferredDeviceId is { } dev) _ = fb.SetOutputAsync(dev);
                _fallback = fb;
            }
            _usingFallback = true;
            _fallback.Load(item, next, autoplay);
        });
    }

    // ---------------------------------------------------------------- helpers & cleanup
    private void CancelCurrentWorkers()
    {
        CancelPreloadWorker();
        var oldDecode = Interlocked.Exchange(ref _decodeCts, null);
        if (oldDecode is not null)
        {
            try { oldDecode.Cancel(); } catch { }
            try { oldDecode.Dispose(); } catch { }
        }
        try { _activeHttp?.Cancel(); } catch { }
        _wakeDecode.Set();
    }

    private void CancelPreloadWorker()
    {
        var oldPreload = Interlocked.Exchange(ref _preloadCts, null);
        if (oldPreload is not null)
        {
            try { oldPreload.Cancel(); } catch { }
            try { oldPreload.Dispose(); } catch { }
        }
    }

    private EngineItem BuildReloadItem(EngineItem item, double resumePos, bool representationChanged)
    {
        double clamped = Math.Max(0, resumePos);
        // When reloading because the representation changed (e.g. a ready rendition appeared), strip timeOffset
        // so the new seekable rendition opens cleanly at 0 and seeks via HTTP Range.
        // When reloading an active non-Range sonusQuality live transcode (device switch or WASAPI recovery),
        // rewrite timeOffset= so the transcode resumes near resumePos instead of restarting at 0:00.
        bool isNonSeekableTranscode = !representationChanged &&
                                      (_activeStream is { AcceptsRanges: false } || _activeTimeOffsetSeconds > 0) &&
                                      StreamUrlHelper.HasSonusQuality(item.Url);
        if (isNonSeekableTranscode)
        {
            int off = (int)Math.Floor(clamped);
            return item with
            {
                Url = StreamUrlHelper.WithTimeOffset(item.Url, off),
                StartAt = 0,
                TimeOffsetSeconds = off,
            };
        }
        return item with
        {
            Url = StreamUrlHelper.WithTimeOffset(item.Url, 0),
            StartAt = clamped,
            TimeOffsetSeconds = 0,
        };
    }

    private void SetState(EngineState s)
    {
        if (_state == s) return;
        _state = s;
        Post(() => StateChanged?.Invoke());
    }

    private static string DescribeException(Exception ex) => ex switch
    {
        HttpRequestException { StatusCode: System.Net.HttpStatusCode.NotFound or System.Net.HttpStatusCode.Gone } => "服务器上找不到这个文件",
        HttpRequestException { StatusCode: not null } hre when !HttpAudioStream.IsNetworkTransportError(hre) => "服务器没有给出音频",
        HttpRequestException => "网络错误，服务器没有给出音频",
        IOException => "网络错误，音频流中断",
        InvalidDataException => "解码失败，文件格式受损或无法读取",
        NotSupportedException => "格式不受支持或文件无法读取",
        _ => ex.Message,
    };

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        Interlocked.Increment(ref _generation);
        _wantPlay = false;
        CancelCurrentWorkers();
        Do(() =>
        {
            _timelineTimer?.Dispose();
            lock (_outputLock) DisposeOutputLocked();
            ClearReadyNext();
            _smtc.Dispose();
            _fallback?.Dispose();
        });
        _work.CompleteAdding();
    }

    private sealed class AudioOutputDeviceException(string message, Exception? inner = null) : InvalidOperationException(message, inner);

    /// <summary>Zero-allocation NAudio 3.3 <see cref="IWaveProvider"/> feeding WASAPI from the ring buffer.</summary>
    private sealed class RenderWaveProvider(NativeAudioBackend owner, int rate, int channels) : IWaveProvider
    {
        private readonly List<RingTrackBoundary> _crossedScratch = new(2);
        public WaveFormat WaveFormat { get; } = WaveFormat.CreateIeeeFloatWaveFormat(rate, channels);

        public int Read(byte[] buffer, int offset, int count) => Read(buffer.AsSpan(offset, count));
        public int Read(Span<byte> buffer) => owner.RenderAudio(buffer, _crossedScratch);
    }
}
