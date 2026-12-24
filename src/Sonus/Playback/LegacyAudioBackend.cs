using System.Collections.Concurrent;
using Microsoft.UI.Dispatching;
using Sonus.Core.Audio;
using Windows.Devices.Enumeration;
using Windows.Media;
using Windows.Media.Core;
using Windows.Media.Playback;
using Sonus.Controls;

namespace Sonus.Playback;

/// <summary>
/// Legacy playback backend built on Windows' MediaPlayer + MediaPlaybackList (Media Foundation).
/// Preserved verbatim alongside <see cref="NativeAudioBackend"/> so the user can switch back at any time
/// in Settings -> Advanced if a track or device hits an issue, and as an automatic per-track fallback for
/// formats outside the built-in decoders (such as original M4A/AAC/ALAC files).
/// </summary>
internal sealed class LegacyAudioBackend : IAudioBackend
{
    private readonly DispatcherQueue _ui;
    private readonly BlockingCollection<Action> _work = [];
    private readonly Thread _thread;
    private MediaPlayer _player = null!;
    private MediaPlaybackList _list = null!;
    private readonly Dictionary<MediaPlaybackItem, Binding> _bindings = [];
    private Timer? _poll;
    private bool _wantPlay;
    private double _pendingSeek; // where a loaded song starts, applied once Media Foundation has opened it
    private double _startAt; // where the song being loaded starts (the watchdog in Poll)
    private int _timeOffsetSec; // server-side timeOffset applied to a live-transcode URL
    // A song loaded to play from a position plays once it is open and there (SeekCompleted), as a song loaded paused and
    // played later does. Played at once, Media Foundation's FLAC decoder starts from the beginning, and the seek once open
    // fails it (DecodeError): a song taken over from another device mid-song was skipped (the owner's FLACs, 0.7.0).
    private bool _playWhenOpen;
    private DateTime _loadingSince = DateTime.MaxValue; // a play that has not started yet (the watchdog in Poll)
    private int _nudges;

    // read by the UI thread, written by the engine thread
    private volatile EngineState _state = EngineState.Stopped;
    private volatile string? _currentId, _nextId, _error;
    private volatile bool _errorIsNetwork;
    private double _position, _volume = 1, _gainMultiplier = 1;
    private double? _duration;
    private double? _staleDuration; // the song before a gapless change: the session can report its length for a while
    private volatile bool _muted;
    /// <summary>A test instance that must not be heard (SONUS_E2E_SILENT=1, set by tools/e2e): its player stays muted, whatever
    /// the app's own volume and mute say (the tests read those, and set them).</summary>
    private static readonly bool Silent = Environment.GetEnvironmentVariable("SONUS_E2E_SILENT") == "1";
    /// <summary>Counts loads (written on the UI thread). An event raised for an earlier load is dropped, so a late "ended" or
    /// "failed" of the previous song never acts on the one just chosen.</summary>
    private int _generation;

    private System.Diagnostics.Stopwatch? _loadClock;
    private long _openedAt = -1;

    public LegacyAudioBackend(DispatcherQueue ui)
    {
        _ui = ui;
        _thread = new Thread(Run) { IsBackground = true, Name = "audio engine (legacy)" };
        _thread.SetApartmentState(ApartmentState.MTA);
        _thread.Start();
        Do(Create);
    }

    public EngineState State => _state;
    public string? CurrentId => _currentId;
    public string? NextId => _nextId;
    public double Position => Volatile.Read(ref _position);
    public double? Duration => _duration;
    public string? Error => _error;
    public bool ErrorIsOutputDevice => false;
    public bool ErrorIsNetwork => _errorIsNetwork;
    public StreamMetadata? ActiveStream => null;
    public int ActiveTimeOffsetSeconds => Volatile.Read(ref _timeOffsetSec);

    public event Action? StateChanged;
    public event Action<string>? Advanced;
    public event Action? Ended;
    public event Action? NextRequested, PreviousRequested, PlayRequested, PauseRequested;
    public event Action<double>? SeekRequested;
    public event Action<string?>? OutputDeviceFallback { add { } remove { } }

    private void Run()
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

    private double EffectivePlayerVolume => Math.Clamp(Volatile.Read(ref _volume) * Volatile.Read(ref _gainMultiplier), 0, 1);

    private void Create()
    {
        _player = new MediaPlayer { AudioCategory = MediaPlayerAudioCategory.Media, AutoPlay = false, Volume = EffectivePlayerVolume, IsMuted = _muted || Silent };
        _list = NewList();
        _player.Source = _list;
        _player.MediaOpened += (_, _) => Do(() =>
        {
            if (_loadClock is { } c && _openedAt < 0) _openedAt = c.ElapsedMilliseconds;
            bool moving = _pendingSeek > 0;
            ApplyPendingSeek();
            if (!moving) PlayWhenOpen(); // nowhere to move to: now
        });
        // the move to a loaded song's start position is done: it plays now
        _player.PlaybackSession.SeekCompleted += (_, _) => Do(PlayWhenOpen);
        _player.MediaEnded += (_, _) =>
        {
            int g = Volatile.Read(ref _generation);
            Do(() => { if (g == Volatile.Read(ref _generation) && _state != EngineState.Error) { SetState(EngineState.Stopped); Post(g, () => Ended?.Invoke()); } });
        };
        _player.MediaFailed += (_, e) =>
        {
            int g = Volatile.Read(ref _generation);
            var error = e.Error;
            var list = _list;
            Do(() =>
            {
                if (g != Volatile.Read(ref _generation) || !ReferenceEquals(list, _list)) return;
                // The player's failure names no song. While the current one plays on, it is not that song's: a list just
                // replaced (its sources are released) or the preloaded next one can raise it. A song that really fails stops.
                if (_player.PlaybackSession.PlaybackState == MediaPlaybackState.Playing && _state == EngineState.Playing)
                {
                    Log.Write($"[engine] a failure ({error}) while {_currentId} plays on: not this song's, ignored");
                    return;
                }
                if (RetryMirror(_list.CurrentItem ?? _list.Items.FirstOrDefault())) return;
                Log.Write($"[engine] {_currentId} failed ({error})");
                // WMF reports NetworkError for HTTP 404/500 missing files too: ask the server whether it is there at all
                FailAfterCheck(_currentId, error.ToString(), Url(_list.CurrentItem), error == MediaPlayerError.NetworkError);
            });
        };
        _player.PlaybackSession.PlaybackStateChanged += (s, _) => { var st = s.PlaybackState; Do(() => OnSessionState(st)); };
        var commands = _player.CommandManager;
        commands.IsEnabled = true;
        commands.NextBehavior.EnablingRule = MediaCommandEnablingRule.Always;
        commands.PreviousBehavior.EnablingRule = MediaCommandEnablingRule.Always;
        commands.NextReceived += (_, e) => { e.Handled = true; Post(() => NextRequested?.Invoke()); };
        // these the MediaPlayer would do by itself; the player does them as its own buttons (a session is told, an error tried again)
        commands.PlayReceived += (_, e) => { e.Handled = true; Post(() => PlayRequested?.Invoke()); };
        commands.PauseReceived += (_, e) => { e.Handled = true; Post(() => PauseRequested?.Invoke()); };
        commands.PositionReceived += (_, e) => { e.Handled = true; double to = _timeOffsetSec + e.Position.TotalSeconds; Post(() => SeekRequested?.Invoke(to)); };
        commands.PreviousReceived += (_, e) => { e.Handled = true; Post(() => PreviousRequested?.Invoke()); };
        _poll = new Timer(_ => Do(Poll), null, 200, 200);
    }

    private MediaPlaybackList NewList()
    {
        var list = new MediaPlaybackList { AutoRepeatEnabled = false, ShuffleEnabled = false };
        list.CurrentItemChanged += (_, e) => { int g = Volatile.Read(ref _generation); Do(() => OnItemChanged(e, g)); };
        list.ItemFailed += (_, e) =>
        {
            string? id = Id(e.Item);
            var error = e.Error;
            Do(() =>
            {
                if (!ReferenceEquals(list, _list)) { Log.Write($"[engine] {id} failed in a list no longer playing ({error.ErrorCode}): ignored"); return; }
                if (!_bindings.ContainsKey(e.Item) || RetryMirror(e.Item)) return;
                Log.Write($"[engine] {id} failed ({error.ErrorCode}){(id != _currentId ? ", the preloaded next song" : "")}");
                FailAfterCheck(id, Describe(error), Url(e.Item), error.ErrorCode == MediaPlaybackItemErrorCode.NetworkError);
            });
        };
        return list;
    }

    private void Poll()
    {
        var session = _player.PlaybackSession;
        // A failed binding can reset Position to zero before ItemFailed arrives. Keep the last audible
        // position (or pending seek) until the new source is ready.
        if (_pendingSeek <= 0 && session.PlaybackState is MediaPlaybackState.Playing or MediaPlaybackState.Paused)
            Volatile.Write(ref _position, _timeOffsetSec + session.Position.TotalSeconds);
        _duration = CurrentDuration(session);
        if (_wantPlay && _state == EngineState.Loading && session.PlaybackState is MediaPlaybackState.Paused or MediaPlaybackState.None)
        {
            double waited = (DateTime.UtcNow - _loadingSince).TotalSeconds;
            // A song loaded from a position, open and moved there, waits for its stream to get that far (Media Foundation reads a
            // FLAC from the start: seconds for a song taken over late in it): asked again, never attached again (a list
            // attached again after that move fails the song, DecodeError). One not yet open is not played before it is.
            bool moved = _startAt > 0 && !_playWhenOpen;
            if (waited > 6 && _nudges < 2 && moved) { _nudges = 2; Log.Write($"[engine] play did not start in 6 s from {_startAt:0} s: asking again, the stream is still on its way ({_currentId})"); _player.Play(); }
            else if (waited > 6 && _nudges < 2) { _nudges = 2; Log.Write($"[engine] play did not start in 6 s: attaching the list again ({_currentId})"); _player.Source = null; _player.Source = _list; if (!_playWhenOpen) _player.Play(); }
            else if (waited > 2.5 && _nudges < 1) { _nudges = 1; Log.Write($"[engine] play did not start in 2.5 s: asking again ({_currentId}{(moved ? $", from {_startAt:0} s" : "")})"); if (!_playWhenOpen) _player.Play(); }
        }
    }

    /// <summary>The current song's length: its own source's when known; else the session's, unless that is still the length
    /// of the song before a gapless change (Media Foundation can keep reporting it for a while after the switch).</summary>
    private double? CurrentDuration(MediaPlaybackSession session)
    {
        var item = _list.CurrentItem ?? (_list.Items.Count > 0 ? _list.Items[0] : null);
        if (item is not null && Id(item) == _currentId && item.Source?.Duration is { TotalSeconds: > 0 } own) { _staleDuration = null; return own.TotalSeconds; }
        if (session.NaturalDuration is not { TotalSeconds: > 0 } natural) return null;
        if (_staleDuration is { } stale && Math.Abs(natural.TotalSeconds - stale) < 0.01) return null;
        _staleDuration = null;
        return natural.TotalSeconds;
    }

    /// <summary>Lets go of a song's stream at once: an HTTP connection left open per song (a MediaSource is only closed when
    /// disposed) piles up until Windows' connections to the server run out and the next song waits for one.</summary>
    private void Release(MediaPlaybackItem? item)
    {
        if (item is not null && _bindings.Remove(item, out var binding)) binding.Dispose();
        try { item?.Source?.Dispose(); } catch (Exception ex) { Log.Write($"[engine] release: {ex.Message}"); }
    }

    private void Release(MediaPlaybackList list)
    {
        foreach (var item in list.Items.ToList()) Release(item);
        list.Items.Clear();
    }

    private static string? Id(MediaPlaybackItem? item) => item?.Source?.CustomProperties.TryGetValue("id", out var id) == true ? id as string : null;
    private static string? Url(MediaPlaybackItem? item) => item?.Source?.CustomProperties.TryGetValue("url", out var url) == true ? url as string : null;

    private static readonly HttpClient Probe = new() { Timeout = TimeSpan.FromSeconds(5) };

    /// <summary>A failure Media Foundation calls a network error is one only when the server cannot be reached at all:
    /// it says NetworkError for a missing file (404, 500) too. A dead network stops playback, as on the new core; a song
    /// the server refuses is skipped, as before (review 4 §2.7). Other failures fail at once.</summary>
    private void FailAfterCheck(string? id, string message, string? url, bool mediaFoundationSaysNetwork)
    {
        if (!mediaFoundationSaysNetwork || string.IsNullOrEmpty(url)) { Fail(id, message, isNetwork: false); return; }
        int g = Volatile.Read(ref _generation);
        _ = Task.Run(async () =>
        {
            bool down = await IsServerUnreachableAsync(url);
            Do(() => { if (g == Volatile.Read(ref _generation)) Fail(id, down ? "网络错误，连不上服务器" : message, isNetwork: down); });
        });
    }

    /// <summary>The same server and sign-in as a stream URL, asking <c>ping</c> (the song's id and other parameters
    /// stay in the query; ping ignores them).</summary>
    internal static string PingUrl(string streamUrl)
    {
        var u = new UriBuilder(streamUrl);
        int at = u.Path.LastIndexOf('/');
        u.Path = (at >= 0 ? u.Path[..(at + 1)] : "/") + (u.Path.EndsWith(".view", StringComparison.OrdinalIgnoreCase) ? "ping.view" : "ping");
        return u.Uri.ToString();
    }

    /// <summary>True when a <c>ping</c> to the song's server cannot reach it (no route, DNS, refused, timed out, or a
    /// gateway saying it is down); false when the server answers anything else.</summary>
    internal static async Task<bool> IsServerUnreachableAsync(string url)
    {
        try
        {
            // the server, not the song: a request for a transcoding URL would start a transcode on the server
            using var request = new HttpRequestMessage(HttpMethod.Get, PingUrl(url));
            using var response = await Probe.SendAsync(request, HttpCompletionOption.ResponseHeadersRead);
            return response.StatusCode is System.Net.HttpStatusCode.RequestTimeout or System.Net.HttpStatusCode.BadGateway
                or System.Net.HttpStatusCode.ServiceUnavailable or System.Net.HttpStatusCode.GatewayTimeout;
        }
        catch (Exception ex)
        {
            return ex is TaskCanceledException || HttpAudioStream.IsNetworkTransportError(ex);
        }
    }

    private int CurrentIndex => _list.CurrentItem is { } item ? _list.Items.IndexOf(item) : 0;

    private void Remember()
    {
        _currentId = Id(_list.CurrentItem) ?? (_list.Items.Count > 0 ? Id(_list.Items[0]) : null);
        int at = CurrentIndex;
        _nextId = _list.Items.Count > at + 1 ? Id(_list.Items[at + 1]) : null;
    }

    // Never give Media Foundation a signed URI: it can issue HEAD against a GET signature and reuse
    // the link after expiry. Only mirrored, seekable originals need the managed HTTP stream. Plain
    // servers and live transcodes keep the Windows URL loader, with mirroring explicitly disabled.
    private sealed class Binding(EngineItem item) : IDisposable
    {
        private readonly CancellationTokenSource _released = new();
        private HttpAudioStream? _stream;
        public EngineItem Item => item;
        public bool Mirrored => Volatile.Read(ref _stream)?.IsMirror == true;
        public bool Retrying { get; set; }

        public MediaSource Source()
        {
            string? direct = MediaMirror.OriginUrl(item.Url);
            if (direct is null || item.Mirror.OriginOnly) return MediaSource.CreateFromUri(new Uri(direct ?? item.Url));
            var binder = new MediaBinder();
            binder.Binding += async (_, args) =>
            {
                var deferral = args.GetDeferral();
                using var cts = CancellationTokenSource.CreateLinkedTokenSource(_released.Token);
                args.Canceled += (_, _) => { try { cts.Cancel(); } catch (ObjectDisposedException) { } };
                try
                {
                    var uri = new Uri(item.Url);
                    var http = HttpAudioStream.SharedClient;
                    if (await item.Mirror.ProbeAsync(http, uri, cts.Token))
                    {
                        var stream = await HttpAudioStream.OpenAsync(http, uri, ct: cts.Token, mirror: item.Mirror);
                        if (stream.CanSeek && !cts.IsCancellationRequested)
                        {
                            Interlocked.Exchange(ref _stream, stream)?.Dispose();
                            args.SetStream(stream.AsRandomAccessStream(), stream.Metadata.ContentType ?? "application/octet-stream");
                            return;
                        }
                        stream.Dispose();
                    }
                    if (!cts.IsCancellationRequested) args.SetUri(new Uri(direct));
                }
                catch (OperationCanceledException) when (cts.IsCancellationRequested) { }
                catch (Exception ex) { Log.Write($"[engine] media binding failed ({ex.GetType().Name})"); }
                finally { deferral.Complete(); }
            };
            return MediaSource.CreateFromMediaBinder(binder);
        }

        public void Dispose()
        {
            _released.Cancel();
            Interlocked.Exchange(ref _stream, null)?.Dispose();
        }
    }

    private bool RetryMirror(MediaPlaybackItem? failed)
    {
        if (failed is null || !_bindings.TryGetValue(failed, out var binding) || !binding.Mirrored) return false;
        if (binding.Retrying) return true; // ItemFailed and MediaFailed can both fire
        binding.Retrying = true;
        var item = binding.Item;
        item.Mirror.FallBack();
        int at = _list.Items.IndexOf(failed);
        if (at < 0) return true;
        if (at > CurrentIndex)
        {
            _list.Items[at] = Item(item);
            Release(failed);
            return true;
        }
        if (item.Id != _currentId) return true;
        var next = _list.Items.Count > at + 1 ? _bindings[_list.Items[at + 1]].Item : null;
        double target = _pendingSeek > 0 ? _pendingSeek : Position;
        Load(item with { Url = StreamUrlHelper.WithTimeOffset(item.Url, 0), StartAt = target, TimeOffsetSeconds = 0 }, next, _wantPlay);
        return true;
    }

    private MediaPlaybackItem Item(EngineItem e)
    {
        var binding = new Binding(e);
        var source = binding.Source();
        source.CustomProperties["id"] = e.Id;
        source.CustomProperties["url"] = e.Url;
        // no start time on the item: the position it starts from is set once it is open (ApplyPendingSeek). Both together
        // added up (a song taken over 172 s in started at 344 s, past its end, and the next one played at once).
        var item = new MediaPlaybackItem(source);
        var props = item.GetDisplayProperties();
        props.Type = MediaPlaybackType.Music;
        props.MusicProperties.Title = e.Title;
        props.MusicProperties.Artist = e.Artist;
        props.MusicProperties.AlbumTitle = e.Album;
        item.ApplyDisplayProperties(props);
        _bindings[item] = binding;
        if (e.CoverUrl is { } cover)
            Covers.Thumbnail(_ui, cover, image => Do(() =>
            {
                if (!_bindings.ContainsKey(item)) return;
                props.Thumbnail = image;
                item.ApplyDisplayProperties(props);
            }));
        return item;
    }

    public void Load(EngineItem item, EngineItem? next, bool autoplay)
    {
        Interlocked.Increment(ref _generation);
        _error = null;
        _errorIsNetwork = false;
        _currentId = item.Id; _nextId = next?.Id;
        int timeOffset = Math.Max(0, item.TimeOffsetSeconds);
        double seekAt = timeOffset > 0 ? 0 : Math.Max(0, item.StartAt);
        Volatile.Write(ref _timeOffsetSec, timeOffset); // read at once by ActiveTimeOffsetSeconds (set again in the queued work)
        Volatile.Write(ref _position, timeOffset > 0 ? timeOffset : seekAt);
        _duration = item.DurationHint; _staleDuration = null;
        SetState(autoplay ? EngineState.Loading : EngineState.Paused);
        Do(() =>
        {
            _wantPlay = autoplay;
            _timeOffsetSec = timeOffset;
            _pendingSeek = seekAt;
            _player.Pause();
            var list = NewList();
            list.Items.Add(Item(item));
            if (next is not null) list.Items.Add(Item(next));
            var old = _list;
            _list = list;
            _player.Source = list;
            Release(old);
            Remember();
            _nudges = 0;
            _loadingSince = autoplay ? DateTime.UtcNow : DateTime.MaxValue;
            _loadClock = autoplay ? System.Diagnostics.Stopwatch.StartNew() : null; _openedAt = -1;
            _startAt = seekAt;
            _playWhenOpen = autoplay && seekAt > 0;
            if (autoplay && !_playWhenOpen) _player.Play();
        });
    }

    public void SetNext(EngineItem? next)
    {
        if (next?.Id == _nextId) return;
        _nextId = next?.Id;
        Do(() =>
        {
            if (_list.Items.Count == 0) return;
            int at = CurrentIndex;
            if (next is not null && _list.Items.Count > at + 1 && Id(_list.Items[at + 1]) == next.Id) return;
            while (_list.Items.Count > at + 1) { Release(_list.Items[^1]); _list.Items.RemoveAt(_list.Items.Count - 1); }
            if (next is not null) _list.Items.Add(Item(next));
            Remember();
        });
    }

    public void Play()
    {
        if (_state is EngineState.Error or EngineState.Stopped) return;
        SetState(EngineState.Loading);
        Do(() =>
        {
            _wantPlay = true; _nudges = 0; _loadingSince = DateTime.UtcNow;
            if (_pendingSeek > 0) _playWhenOpen = true;
            if (!_playWhenOpen) _player.Play();
        });
    }

    public void Pause()
    {
        if (_state is EngineState.Playing or EngineState.Loading) SetState(EngineState.Paused);
        Do(() => { _wantPlay = false; _player.Pause(); });
    }

    public void Stop()
    {
        Interlocked.Increment(ref _generation);
        SetState(EngineState.Stopped);
        _currentId = null; _nextId = null;
        Do(() => { _wantPlay = false; _playWhenOpen = false; _startAt = 0; _timeOffsetSec = 0; _player.Pause(); var old = _list; _list = NewList(); _player.Source = _list; Release(old); });
    }

    public void Seek(double seconds)
    {
        Volatile.Write(ref _position, Math.Max(0, seconds));
        Do(() => { _pendingSeek = 0; _player.PlaybackSession.Position = TimeSpan.FromSeconds(Math.Max(0, seconds)); });
    }

    public double Volume
    {
        get => Volatile.Read(ref _volume);
        set { double v = Math.Clamp(value, 0, 1); Volatile.Write(ref _volume, v); Do(() => _player.Volume = EffectivePlayerVolume); }
    }

    public double GainMultiplier
    {
        get => Volatile.Read(ref _gainMultiplier);
        set { double g = Math.Max(0, value); Volatile.Write(ref _gainMultiplier, g); Do(() => _player.Volume = EffectivePlayerVolume); }
    }

    public bool Muted
    {
        get => _muted;
        set { _muted = value; Do(() => _player.IsMuted = value || Silent); }
    }

    private void PlayWhenOpen()
    {
        if (!_playWhenOpen) return;
        _playWhenOpen = false;
        if (_wantPlay) _player.Play();
    }

    private void ApplyPendingSeek()
    {
        if (_pendingSeek <= 0) return;
        _player.PlaybackSession.Position = TimeSpan.FromSeconds(_pendingSeek);
        Volatile.Write(ref _position, _pendingSeek);
        _pendingSeek = 0;
    }

    private void OnSessionState(MediaPlaybackState s)
    {
        if (_state == EngineState.Error) return;
        if (s == MediaPlaybackState.Playing) ApplyPendingSeek();
        switch (s)
        {
            case MediaPlaybackState.Playing:
                _startAt = 0;
                if (_loadClock is { } c) { Log.Write($"[engine] {_currentId} playing (legacy) after {c.ElapsedMilliseconds} ms (opened after {_openedAt} ms)"); _loadClock = null; }
                SetState(EngineState.Playing);
                break;
            case MediaPlaybackState.Paused when _state == EngineState.Playing: _wantPlay = false; SetState(EngineState.Paused); break;
            case MediaPlaybackState.Opening or MediaPlaybackState.Buffering when _wantPlay: SetState(EngineState.Loading); break;
        }
    }

    private void OnItemChanged(CurrentMediaPlaybackItemChangedEventArgs e, int generation)
    {
        if (generation != Volatile.Read(ref _generation) || e.Reason != MediaPlaybackItemChangedReason.EndOfStream || Id(e.NewItem) is not { } id) return;
        if (e.NewItem is null || _list.Items.IndexOf(e.NewItem) < 0) return;
        while (_list.Items.Count > 0 && _list.Items[0] != e.NewItem) { Release(_list.Items[0]); _list.Items.RemoveAt(0); }
        Remember();
        _timeOffsetSec = 0;
        Volatile.Write(ref _position, 0);
        _staleDuration = _duration;
        _duration = null;
        Post(generation, () => Advanced?.Invoke(id));
    }

    private void Fail(string? id, string message, bool isNetwork = false)
    {
        if (id is not null && id != _currentId)
        {
            int at = CurrentIndex;
            while (_list.Items.Count > at + 1) { Release(_list.Items[^1]); _list.Items.RemoveAt(_list.Items.Count - 1); }
            Remember();
            return;
        }
        _error = message;
        _errorIsNetwork = isNetwork;
        _wantPlay = false;
        _player.Pause();
        SetState(EngineState.Error);
    }

    private static string Describe(MediaPlaybackItemError e) => e.ErrorCode switch
    {
        MediaPlaybackItemErrorCode.NetworkError => "网络错误，服务器没有给出音频",
        MediaPlaybackItemErrorCode.DecodeError => "解码失败",
        MediaPlaybackItemErrorCode.SourceNotSupportedError => "格式不受支持或文件无法读取",
        MediaPlaybackItemErrorCode.EncryptionError => "文件受保护",
        _ => e.ExtendedError?.Message ?? "未知错误",
    };

    private void SetState(EngineState s)
    {
        if (_state == s) return;
        _state = s;
        Post(() => StateChanged?.Invoke());
    }

    /// <summary>Not with this core: the media controls are the MediaPlayer's own and show what it has loaded.</summary>
    public void ShowRemote(EngineItem? item, bool playing, double position) { }

    public async Task SetOutputAsync(string? deviceId)
    {
        var device = string.IsNullOrEmpty(deviceId) ? null : await DeviceInformation.CreateFromIdAsync(deviceId);
        var done = new TaskCompletionSource();
        Do(() => { try { _player.AudioDevice = device; done.SetResult(); } catch (Exception ex) { done.SetException(ex); } });
        await done.Task;
    }

    public void Dispose()
    {
        Interlocked.Increment(ref _generation);
        Do(() => { _poll?.Dispose(); _player.Pause(); _player.Source = null; Release(_list); _player.Dispose(); });
        _work.CompleteAdding();
    }
}
