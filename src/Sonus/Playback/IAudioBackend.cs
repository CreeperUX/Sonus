using Sonus.Core.Audio;

namespace Sonus.Playback;

/// <summary>
/// Internal contract implemented by both <see cref="NativeAudioBackend"/> (built-in pure C# decoders over WASAPI)
/// and <see cref="LegacyAudioBackend"/> (Windows Media Foundation MediaPlayer). <see cref="AudioEngine"/>
/// delegates to the active backend so upper layers see one stable API.
/// </summary>
internal interface IAudioBackend : IDisposable
{
    EngineState State { get; }
    string? CurrentId { get; }
    string? NextId { get; }
    double Position { get; }
    double? Duration { get; }
    string? Error { get; }
    /// <summary>True when <see cref="Error"/> came from the audio output device (not an unplayable track).</summary>
    bool ErrorIsOutputDevice { get; }
    /// <summary>True when <see cref="Error"/> came from a network/transport failure (do not cascade-skip tracks).</summary>
    bool ErrorIsNetwork { get; }
    StreamMetadata? ActiveStream { get; }
    /// <summary>The server-side <c>timeOffset</c> the playing stream starts at (0: it starts at the song's start). Such a
    /// stream is never seeked in place: it is asked for again at the new offset.</summary>
    int ActiveTimeOffsetSeconds { get; }
    double Volume { get; set; }
    bool Muted { get; set; }
    double GainMultiplier { get; set; }

    event Action? StateChanged;
    event Action<string>? Advanced;
    event Action? Ended;
    event Action? NextRequested;
    event Action? PreviousRequested;
    /// <summary>Play, pause and a new position from the system's media controls (the media keys, the card in the volume
    /// flyout): the player decides what they mean, as for its own buttons.</summary>
    event Action? PlayRequested;
    event Action? PauseRequested;
    event Action<double>? SeekRequested;
    /// <summary>Raised when a pinned output device failed and playback fell back to the system default device (null).</summary>
    event Action<string?>? OutputDeviceFallback;

    void Load(EngineItem item, EngineItem? next, bool autoplay);
    void SetNext(EngineItem? next);
    void Play();
    void Pause();
    void Stop();
    void Seek(double seconds);
    Task SetOutputAsync(string? deviceId);
    /// <summary>What another device plays, for the system's media controls while this one is silent; null: nothing.</summary>
    void ShowRemote(EngineItem? item, bool playing, double position);
}
