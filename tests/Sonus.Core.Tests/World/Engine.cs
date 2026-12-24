using Microsoft.UI.Dispatching;
using Sonus.Core.Audio;
using Sonus.Core.Tests;

namespace Sonus.Playback;

public enum EngineState { Stopped, Loading, Playing, Paused, Error }

public sealed record EngineItem(string Id, string Url, string Title, string Artist, string Album, string? CoverUrl, double StartAt = 0, int TimeOffsetSeconds = 0, double? DurationHint = null);

/// <summary>
/// The player of the tests' World: silent, but towards MusicService as the app's (src/Sonus/Playback, the native core). What
/// it is told to do it does at once; changes of its state are posted to the window's thread, whatever was loaded since; that
/// a song ended or the next one began is posted too, but dropped when another was loaded meanwhile.
/// </summary>
public sealed class AudioEngine : IDisposable
{
    private const int OpenMs = 80, StepMs = 50;
    private readonly DispatcherQueue _ui;
    private readonly World _world;
    private int _load;
    private bool _open, _wanted, _nextReady, _disposed;
    private EngineItem? _next;

    public AudioEngine(DispatcherQueue ui, AudioCore core)
    {
        (_ui, _world, Core) = (ui, ui.World, core);
        Step();
    }

    public AudioCore Core { get; private set; }
    public EngineState State { get; private set; }
    public string? CurrentId { get; private set; }
    public string? NextId => _next?.Id;
    public double Position { get; private set; }
    public double? Duration { get; private set; }
    public string? Error { get; private set; }
    public bool ErrorIsOutputDevice { get; private set; }
    public bool ErrorIsNetwork { get; private set; }
    public bool UsingFallbackOutputDevice => false;
    public StreamMetadata? ActiveStream => null;
    public int ActiveTimeOffsetSeconds => 0;
    public double Volume { get; set; }
    public bool Muted { get; set; }
    public double GainMultiplier { get; set; } = 1;

    public event Action? StateChanged, Ended, NextRequested, PreviousRequested, PlayRequested, PauseRequested;
    public event Action<string>? Advanced;
    public event Action<double>? SeekRequested;
    public event Action<string?>? OutputDeviceFallback;

    // what the tests look at and do
    /// <summary>The songs it loaded, and from where: "one@0".</summary>
    public List<string> Loads { get; } = [];
    /// <summary>What it was told to do: "load one@0", "play", "pause", "seek 23.4", "stop".</summary>
    public List<string> Told { get; } = [];
    /// <summary>How long each song sounded, in ms.</summary>
    public Dictionary<string, double> Heard { get; } = [];
    /// <summary>The song of another device that the system's media controls show.</summary>
    public string? Remote { get; private set; }
    public enum Fault { Network, Song, OutputDevice }
    /// <summary>What plays breaks now.</summary>
    public void Break(Fault fault)
    {
        (Error, ErrorIsNetwork, ErrorIsOutputDevice, _wanted) = ("broken", fault == Fault.Network, fault == Fault.OutputDevice, false);
        Set(EngineState.Error);
    }
    public void PressPlay() => _ui.TryEnqueue(() => PlayRequested?.Invoke());
    public void PressPause() => _ui.TryEnqueue(() => PauseRequested?.Invoke());
    public void PressNext() => _ui.TryEnqueue(() => NextRequested?.Invoke());
    public void PressPrevious() => _ui.TryEnqueue(() => PreviousRequested?.Invoke());
    public void MoveTo(double seconds) => _ui.TryEnqueue(() => SeekRequested?.Invoke(seconds));
    public void LoseOutput() => _ui.TryEnqueue(() => OutputDeviceFallback?.Invoke(null));

    private void Set(EngineState state)
    {
        if (State == state) return;
        State = state;
        _ui.TryEnqueue(() => { if (!_disposed) StateChanged?.Invoke(); });
    }

    public void SetCore(AudioCore core) { Core = core; Stop(); }

    public void Load(EngineItem item, EngineItem? next, bool autoplay)
    {
        int load = ++_load;
        Loads.Add(FormattableString.Invariant($"{item.Id}@{item.StartAt:0.#}{(autoplay ? "" : " paused")}"));
        Told.Add("load " + Loads[^1]);
        (Error, ErrorIsNetwork, ErrorIsOutputDevice) = (null, false, false);
        (CurrentId, Duration, Position) = (item.Id, item.DurationHint, item.StartAt);
        (_next, _nextReady, _open, _wanted) = (next, false, false, autoplay);
        Set(autoplay ? EngineState.Loading : EngineState.Paused);
        _world.Clock.In(OpenMs, Open);
        void Open()
        {
            if (load != _load || _open || State == EngineState.Error) return;
            if (_world.NoData) { _world.Clock.In(100, Open); return; }
            if (_world.Broken(item.Id) is { } fault) { Break(fault); return; }
            _open = true;
            Preload();
            if (_wanted) Set(EngineState.Playing);
        }
    }

    private void Preload()
    {
        if (_next is not { } next) return;
        int load = _load;
        _world.Clock.In(OpenMs, () => { if (load == _load && _next == next && _open && !_world.NoData && _world.Broken(next.Id) is null) _nextReady = true; });
    }

    public void SetNext(EngineItem? next)
    {
        if (next?.Id == NextId) return;
        (_next, _nextReady) = (next, false);
        if (_open) Preload();
    }

    public void Play()
    {
        Told.Add("play");
        if (State is EngineState.Error or EngineState.Stopped) return;
        _wanted = true;
        if (State == EngineState.Paused) Set(EngineState.Loading);
    }

    public void Pause()
    {
        Told.Add("pause");
        _wanted = false;
        if (State is EngineState.Playing or EngineState.Loading) Set(EngineState.Paused);
    }

    public void Stop()
    {
        Told.Add("stop");
        _load++;
        (CurrentId, Duration, _next, _nextReady, _open, _wanted) = (null, null, null, false, false, false);
        (Error, ErrorIsNetwork, ErrorIsOutputDevice) = (null, false, false);
        Set(EngineState.Stopped);
    }

    public void Seek(double seconds) { Told.Add(FormattableString.Invariant($"seek {seconds:0.#}")); Position = Math.Max(0, seconds); }
    public Task SetOutputAsync(string? deviceId) => Task.CompletedTask;
    public void ShowRemote(EngineItem? item, bool playing, double position) => Remote = item?.Id;

    private void Step()
    {
        if (_disposed) return;
        _world.Clock.In(StepMs, Step);
        if (State == EngineState.Loading && _open && _wanted && !_world.NoData) Set(EngineState.Playing);
        if (State != EngineState.Playing) return;
        if (_world.NoData) { Set(EngineState.Loading); return; }
        Heard[CurrentId!] = Heard.GetValueOrDefault(CurrentId!) + StepMs;
        Position += StepMs / 1000.0;
        if (Position < _world.Seconds - 1e-6) return;
        int load = _load;
        void Post(Action what) => _ui.TryEnqueue(() => { if (load == _load) what(); });
        if (_nextReady && _next is { } next)
        {
            (CurrentId, Duration, Position, _next, _nextReady) = (next.Id, next.DurationHint, 0, null, false);
            Post(() => Advanced?.Invoke(next.Id));
            return;
        }
        (Position, _wanted) = (_world.Seconds, false);
        Set(EngineState.Stopped);
        Post(() => Ended?.Invoke());
    }

    public void Dispose() { _disposed = true; _load++; }
}
