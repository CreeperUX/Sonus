using System.Text.Json;
using Sonus.Core;
using Sonus.Core.Audio;
using Sonus.Core.Connect;
using Sonus.Playback;
using Microsoft.UI.Dispatching;

namespace Sonus.Services;

public enum PlayerState { Stopped, Loading, Playing, Paused, Error }

/// <summary>A message for the bottom of the window, with an optional action.</summary>
public sealed record ToastMessage(string Text, bool IsError = false, string? ActionLabel = null, Action? Action = null);

/// <summary>
/// Everything the window shows and does with the music: the server (client), the library and playlists, the queue, the
/// player. Lives on the UI thread; every event is raised there. Pages read it and call it. What it shows is what the server
/// and the engine report, except a like: that shows at once and goes back if the server refuses it.
/// With Sonus Connect version 2 (<see cref="Session"/>) the queue and what plays are the user's session on the server: the
/// actions below become its commands, what it shows is the session, and the engine plays only while this device is the
/// session's active device.
/// </summary>
public sealed class MusicService : IDisposable
{
    /// <summary>Services not yet disposed (tests check a sign-out leaves none behind).</summary>
    public static int Alive;
    private bool _disposed;
    private readonly DispatcherQueue _ui;
    private readonly AppSettings _settings;
    private readonly TimeProvider _time;
    private readonly DispatcherQueueTimer _tick;
    private DateTimeOffset _savedAt = DateTimeOffset.MinValue, _refreshedAt = DateTimeOffset.MinValue;
    private DispatcherQueueTimer? _saveTimer;
    private DispatcherQueueTimer? _marksTimer;
    private readonly MarksFollower _marks;
    private int _reads;                 // how often the library was read: an answer about its marks belongs to one reading
    private DateTimeOffset _readAt;     // from before it was read first
    private int _loads;                 // what the engine was given to do: something that waits meanwhile is about that no more
    private int _askedFor = -1;         // the load whose failure the server is being asked about
    private long _askedAt;              // the last time the server was asked whether it is there, while a song waited for sound
    private (string Id, double At)? _retried; // the place where a song was tried once more after the network was away
    private readonly record struct CachedRenditions(SongRenditions Data, long FetchedTickMs);
    private const long RenditionsTtlIncompleteMs = 30_000;
    private const long RenditionsTtlCompleteMs = 600_000;

    private readonly Dictionary<string, CachedRenditions> _renditions = [];
    private readonly HashSet<string> _renditionsLoading = [];
    private readonly Dictionary<string, string?> _requestedTier = [];
    private bool _suppressNextNowPlaying;
    private bool _fallbackOutputToasted;
    private readonly AutoQuality _auto = new();
    private long _bufferingSinceTick;

    /// <param name="time">The clock (tests have their own).</param>
    public MusicService(SubsonicClient client, AppSettings settings, DispatcherQueue ui, TimeProvider? time = null)
    {
        Client = client; _settings = settings; _ui = ui; _time = time ?? TimeProvider.System;
        _heard = new HeardPlays(_time);
        Interlocked.Increment(ref Alive);
        Queue = new PlayQueue(id => Library.Track(id)) { Order = settings.Order };
        var core = ResolveInitialCore(settings.PlaybackCore);
        Engine = new AudioEngine(ui, core) { Volume = settings.Volume, Muted = settings.Muted };
        Engine.StateChanged += OnEngineState;
        Engine.Advanced += OnAdvanced;
        Engine.Ended += OnEnded;
        Engine.NextRequested += () => Next();
        Engine.PreviousRequested += () => Previous();
        // the system's media controls do what the app's buttons do, on the device that plays (rule I2)
        Engine.PlayRequested += () => { if (!IsActive) TogglePlay(); };
        Engine.PauseRequested += () => { if (IsActive) Pause(); };
        Engine.SeekRequested += Seek;
        Engine.OutputDeviceFallback += OnOutputDeviceFallback;
        Queue.Changed += (_, _) => { QueueChanged?.Invoke(); RefreshPreload(); ScheduleSave(); };
        client.ConnectionChanged += OnConnection;
        _tick = ui.CreateTimer();
        _tick.Interval = TimeSpan.FromMilliseconds(250);
        _tick.Tick += (_, _) => UiThread.Run("the player's tick", OnTick);
        _tick.Start();
        _marks = MarksOfOthers();
        ReplayGain = settings.ReplayGain;
        WifiQuality = settings.WifiQuality;
        CellularQuality = settings.CellularQuality;
        LoudnessLevel = settings.LoudnessLevel;
        LoudnessMode = settings.LoudnessMode;
        AlwaysOriginal = settings.AlwaysOriginal;
        IsMeteredNetwork = DetectMeteredNetwork();
        try { Windows.Networking.Connectivity.NetworkInformation.NetworkStatusChanged += OnNetworkStatusChanged; }
        catch { /* headless / unsupported connectivity profile */ }
    }

    private void OnConnection(object? sender, bool online) => UiThread.Post(_ui, "server reachable", () => { if (_disposed) return; IsOnline = online; ConnectionChanged?.Invoke(); });

    /// <summary>Stops everything this session runs (the player, its thread, the timers) and lets go of the window's handlers:
    /// a signed-out or failed session must not keep playing or saving the queue.</summary>
    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        _tick.Stop();
        _saveTimer?.Stop();
        _marksTimer?.Stop();
        Client.ConnectionChanged -= OnConnection;
        try { Windows.Networking.Connectivity.NetworkInformation.NetworkStatusChanged -= OnNetworkStatusChanged; } catch { }
        LibraryChanged = PlaylistsChanged = PlayerChanged = QueueChanged = ConnectionChanged = null;
        TrackChanged = null; PositionChanged = null; Toast = null;
        Engine.Stop();
        Engine.Dispose();
        Interlocked.Decrement(ref Alive);
    }

    internal TimeProvider Time => _time;
    private DateTimeOffset Now => _time.GetLocalNow();
    private long Ticks => (long)_time.GetElapsedTime(0).TotalMilliseconds;

    public SubsonicClient Client { get; }
    public AudioEngine Engine { get; }
    public PlayQueue Queue { get; }
    public ServerInfo Server { get; private set; } = new("音乐服务器", "音乐服务器", SubsonicClient.ApiVersion, false);
    public LibrarySnapshot Library { get; private set; } = LibrarySnapshot.Empty;
    public List<Playlist> Playlists { get; private set; } = [];
    public bool IsOnline { get; private set; } = true;

    public Track? Current => Library.Track(Queue.Current);
    public PlayerState State { get; private set; } = PlayerState.Stopped;
    public string? Error { get; private set; }
    public double Position { get; private set; }
    /// <summary>The current song's length: the library's (the engine's only when the library has none; while another device
    /// plays, the session's).</summary>
    public double Duration => Elsewhere ? (_session is { DurationMs: > 0 } s ? s.DurationMs / 1000.0 : Current?.Duration ?? 0)
        : Current is { Duration: > 0 } t ? t.Duration : Engine.CurrentId == Current?.Id ? Engine.Duration ?? 0 : 0;
    public double Volume { get; private set; }
    public bool Muted => Engine.Muted;
    public ReplayGainMode ReplayGain { get; private set; }
    public AudioQuality WifiQuality { get; private set; }
    public AudioQuality CellularQuality { get; private set; }
    public LoudnessLevel LoudnessLevel { get; private set; }
    public LoudnessMode LoudnessMode { get; private set; }
    public bool AlwaysOriginal { get; private set; }
    public bool IsMeteredNetwork { get; private set; }
    public int AutoDowngradeSteps => _auto.Lowered;
    public AudioQuality ActiveNetworkQuality => IsMeteredNetwork ? CellularQuality : WifiQuality;
    public QualityBadgeInfo QualityBadge => Current is { } t && State != PlayerState.Stopped
        ? QualityPolicy.FormatBadge(
            Engine.CurrentId == t.Id ? Engine.ActiveStream : null,
            _renditions.TryGetValue(t.Id, out var r) ? r.Data : null,
            t,
            _requestedTier.GetValueOrDefault(t.Id))
        : QualityBadgeInfo.Empty;
    public AudioCore PlaybackCore => Engine.Core;
    public string OutputId => Engine.UsingFallbackOutputDevice ? "" : (_settings.OutputDeviceId ?? "");
    public bool IsActive => State is PlayerState.Playing or PlayerState.Loading;

    public event Action? LibraryChanged, PlaylistsChanged, PlayerChanged, QueueChanged, ConnectionChanged;
    /// <summary>A song's like, play count or last played changed.</summary>
    public event Action<Track>? TrackChanged;
    public event Action<double>? PositionChanged;
    public event Action<ToastMessage>? Toast;

    // ---------------------------------------------------------------- start and stay in step
    public async Task StartAsync()
    {
        var clock = System.Diagnostics.Stopwatch.StartNew();
        Server = await Client.ConnectAsync();
        long connected = clock.ElapsedMilliseconds;
        _readAt = _time.GetUtcNow();
        // the library and the playlists at the same time (songs of playlists are matched against the library afterwards)
        var library = Client.LoadLibraryAsync();
        var playlists = Client.GetPlaylistsAsync(Remember);
        try { Library = await library; }
        catch { _ = playlists.ContinueWith(p => _ = p.Exception, TaskScheduler.Default); throw; } // its failure is not ours to report
        long loaded = clock.ElapsedMilliseconds;
        var server = await playlists;
        MergeUnknown();
        Playlists = [LikedPlaylist(), LibraryPlaylist(), .. server];
        Log.Write($"[start] connected in {connected} ms, library in {loaded - connected} ms, playlists done at {clock.ElapsedMilliseconds} ms");
        _refreshedAt = Now;
        Volume = _settings.Volume;
        ApplyVolume();
        if (!string.IsNullOrEmpty(_settings.OutputDeviceId))
        {
            // Keep _settings.OutputDeviceId intact even if the device is powered off/unplugged right now so Sonus
            // automatically reconnects to it on a future launch once available again (review3 2 win 3).
            try { await Engine.SetOutputAsync(_settings.OutputDeviceId); } catch (Exception ex) { Log.Write($"output device unavailable at startup: {ex.Message}"); }
        }
    }

    private readonly System.Collections.Concurrent.ConcurrentQueue<JsonElement> _unknown = new(); // no lock: the UI thread takes them (UiSynchronizationContext)

    /// <summary>A song from a playlist, the play queue or a radio: called by the client on any thread. Songs the library does
    /// not have are kept aside and added by <see cref="MergeUnknown"/> on the UI thread, all at once.</summary>
    private string Remember(JsonElement song)
    {
        string id = song.GetProperty("id").GetString()!;
        if (!Library.TrackById.ContainsKey(id)) _unknown.Enqueue(song.Clone());
        return id;
    }

    /// <summary>Adds the songs <see cref="Remember"/> kept aside to the library (one regrouping, on the UI thread). True: there were some.</summary>
    private bool MergeUnknown()
    {
        List<JsonElement> songs = [];
        while (_unknown.TryDequeue(out var song)) songs.Add(song);
        // songs set aside while the library was still loading are mostly in it now: only the rest are read
        songs = songs.Where(s => !Library.TrackById.ContainsKey(s.GetProperty("id").GetString()!)).ToList();
        if (songs.Count == 0) return false;
        var albums = Library.AlbumById.ToDictionary(x => x.Key, x => x.Value);
        var added = songs.Select(s => LibraryBuilder.TrackOf(s, albums)).DistinctBy(t => t.Id).ToList();
        if (added.Count == 0) return false;
        Library = LibraryBuilder.Group([.. Library.Tracks, .. added], albums);
        Log.Write($"[library] {added.Count} songs from playlists or the queue were not in the library: added");
        return true;
    }

    private readonly Dictionary<string, Task<bool>> _strangers = []; // songs the library was read without → whether the server has them

    /// <summary>A song the session names and this device has not read yet (added since) is asked for, once: the next
    /// <see cref="TakeIn"/> has it. False: the server has none. Fails when the server cannot be asked, and is asked again then.</summary>
    private Task<bool> AskForAsync(string id)
    {
        if (_strangers.TryGetValue(id, out var asked) && !asked.IsFaulted) return asked;
        return _strangers[id] = Ask();
        async Task<bool> Ask()
        {
            if (await Client.SongAsync(id) is not { } song) return false;
            Remember(song);
            return true;
        }
    }

    /// <summary>The songs asked for since the library was read are part of it from now on, and show.</summary>
    private void TakeIn()
    {
        if (!MergeUnknown()) return;
        RebuildSpecialPlaylists();
        RefreshPreload();
        QueueChanged?.Invoke();
        PlayerChanged?.Invoke();
    }

    /// <summary>Makes these songs known: what the session is at and what comes next has names to show, and can be loaded ahead.</summary>
    private async Task MeetAsync(IEnumerable<string> ids)
    {
        var strangers = ids.Distinct().Where(id => Library.Track(id) is null && !(_strangers.TryGetValue(id, out var asked) && !asked.IsFaulted)).ToList();
        if (strangers.Count == 0) return;
        bool found = false;
        try { foreach (var some in strangers.Chunk(4)) found |= (await Task.WhenAll(some.Select(AskForAsync))).Contains(true); }
        catch (Exception ex) when (ex is ServerUnreachableException or SubsonicException or JsonException) { Log.Write($"songs of the queue: {ex.Message}"); }
        if (_disposed) return;
        TakeIn();
        if (found && Now - _refreshedAt > TimeSpan.FromMinutes(1)) await RefreshAsync(); // there may be more new ones
    }

    private Playlist LikedPlaylist() => new()
    {
        Id = "liked", Name = "我喜欢的音乐", Kind = PlaylistKind.Liked, Owner = Client.Login.User,
        Entries = Library.Tracks.Where(t => t.Liked).OrderByDescending(t => t.StarredAt ?? DateTimeOffset.MinValue).Select(t => t.Id).ToList(),
    };
    private Playlist LibraryPlaylist() => new()
    {
        Id = "library", Name = "音乐库 · 全部歌曲", Kind = PlaylistKind.Library, Owner = Server.Name,
        Comment = $"{Server.Name} 音乐库（{new Uri(Client.Login.Server).Authority}）", Entries = Library.Tracks.Select(t => t.Id).ToList(),
    };
    private void RebuildSpecialPlaylists()
    {
        Playlists = [LikedPlaylist(), LibraryPlaylist(), .. Playlists.Where(p => p.Kind is PlaylistKind.User or PlaylistKind.ReadOnly)];
        PlaylistsChanged?.Invoke();
    }

    public Playlist? Playlist(string id) => Playlists.FirstOrDefault(p => p.Id == id);

    /// <summary>Reads the playlists again, and the library when the server's song count changed (another device, a rescan).</summary>
    public async Task RefreshAsync()
    {
        _refreshedAt = Now;
        try
        {
            if (await Client.SongCountAsync() is { } n && n != Library.Tracks.Count)
            {
                _renditions.Clear();
                Library = await Client.LoadLibraryAsync();
                _reads++;
                _strangers.Clear();
                RefreshPreload();
                LibraryChanged?.Invoke();
            }
            await ReadPlaylistsAsync();
        }
        catch (Exception ex) when (ex is ServerUnreachableException or SubsonicException) { Log.Write($"refresh: {ex.Message}"); }
        LookForMarks();
    }

    // ---------------------------------------------------------------- likes and plays from the user's other devices
    /// <summary>Takes over what the user likes and plays on other devices, and what the server counts itself (rule L1;
    /// docs/protocol/connect.md, Marks), without reading the library again.</summary>
    private MarksFollower MarksOfOthers()
    {
        int reading = 0;
        return new(since => { reading = _reads; return Client.MarksAsync(since); }, (answer, skip) =>
        {
            if (_disposed || reading != _reads) return false; // about songs that were read anew meanwhile
            bool news = false;
            foreach (var m in answer.Songs)
            {
                if (Library.Track(m.Id) is not { } t || skip(m.Id) || !t.Take(m)) continue;
                news = true;
                TrackChanged?.Invoke(t);
            }
            if (news) RebuildSpecialPlaylists();
            return true;
        }, (after, run) =>
        {
            if (_disposed) return;
            _marksTimer?.Stop();
            _marksTimer = _ui.CreateTimer();
            _marksTimer.Interval = after;
            _marksTimer.IsRepeating = false;
            _marksTimer.Tick += (_, _) => UiThread.Run("marks", () => { if (!_disposed) run(); });
            _marksTimer.Start();
        }, _time);
    }

    /// <summary>Asks what changed, on a server that can say (one without Connect's marks shows it after the next start).</summary>
    internal void LookForMarks() { if (!_disposed && Session?.ServerCan("marks") == true) _marks.Want(); }

    /// <summary>The window came to the front: refresh at most once a minute.</summary>
    public void OnActivated()
    {
        if (Now - _refreshedAt > TimeSpan.FromMinutes(1)) _ = RefreshAsync();
    }

    public async Task GoOnlineAsync()
    {
        try { await Client.ConnectAsync(); await RefreshAsync(); }
        catch (Exception ex) when (ex is ServerUnreachableException or SubsonicException) { Toast?.Invoke(new(ex.Message, true)); }
    }

    // ---------------------------------------------------------------- playing
    /// <summary>The songs of a context: an album, a playlist, an artist, a genre, the library.</summary>
    public (PlayContext Context, IReadOnlyList<string> Ids) ContextOf(string kind, string id, IReadOnlyList<string>? ids = null)
    {
        switch (kind)
        {
            case "album": { var a = Library.Album(id); return (new(kind, id, a?.Title ?? ""), ids ?? a?.TrackIds ?? []); }
            case "playlist": { var p = Playlist(id); return (new(kind, id, p?.Name ?? ""), ids ?? p?.Entries ?? []); }
            case "artist": return (new(kind, id, Library.Artist(id)?.Name ?? ""), ids ?? Library.ArtistTracks(id));
            case "genre": return (new(kind, id, id), ids ?? Library.Tracks.Where(t => t.Genre == id).Select(t => t.Id).ToList());
            case "search": return (new(kind, id, $"搜索“{id}”"), ids ?? []);
            default: return (new("library", "all", "音乐库"), ids ?? Library.Tracks.Select(t => t.Id).ToList());
        }
    }

    public bool IsContext(string kind, string id) => Queue.Context is { } c && c.Kind == kind && c.Id == id;
    public bool IsContextPlaying(string kind, string id) => IsContext(kind, id) && IsActive;

    /// <param name="index">The place of <paramref name="trackId"/> in the list that was picked: a list may hold it twice (rule P3).</param>
    public void PlayContext(string kind, string id, string? trackId = null, bool shuffle = false, IReadOnlyList<string>? ids = null, int? index = null)
    {
        var (context, list) = ContextOf(kind, id, ids);
        Play(context, list, trackId, shuffle, index);
    }

    public void Play(PlayContext context, IReadOnlyList<string> ids, string? trackId = null, bool shuffle = false, int? index = null)
    {
        // without the songs this library does not have; the picked one's place is then among the rest
        int? at = index is { } i && i >= 0 && i < ids.Count && ids[i] == trackId ? ids.Take(i).Count(x => Library.Track(x) is not null) : null;
        var known = ids.Where(x => Library.Track(x) is not null).ToList();
        if (known.Count == 0) return;
        if (Session is { } session) { session.PlayContext(context, known, trackId, at, shuffle); return; }
        _failures = 0;
        if (Queue.Start(context, known, trackId, shuffle, at) is { } start)
        {
            SaveOrder();
            EnsureRenditions([start, .. Queue.Entries.Take(19).Select(e => e.TrackId)]);
            Load(start, autoplay: true);
        }
    }

    /// <summary>Play / pause a context's big button: pauses it when it is the one playing.</summary>
    public void TogglePlayContext(string kind, string id)
    {
        if (IsContext(kind, id)) { if (IsActive) Pause(); else Resume(); }
        else PlayContext(kind, id);
    }

    public void TogglePlay()
    {
        if (Queue.Current is null)
        {
            // nothing loaded: the songs queued by hand first (rule P6)
            if (Queue.Entries.Any(e => e.Manual)) PlayQueued();
            else PlayContext("playlist", Playlist("liked")?.Entries.Count > 0 ? "liked" : "library");
            return;
        }
        if (IsActive) Pause(); else Resume();
    }

    private void PlayQueued()
    {
        if (Command("play")) return;
        _failures = 0;
        if (Queue.Next() is { } id) Load(id, autoplay: true);
    }

    private double EnginePosition => Engine.Position;

    // A stream that starts at a server-side offset counts too, whatever it says about ranges: seeking it in place lands
    // off by the offset (a cached copy of an offset transcode used to come with ranges, review 4 §2.1)
    private bool IsLiveTranscodeUnseekable =>
        Client.SupportsRenditions
        && (Engine.ActiveStream is { Quality: "transcode", AcceptsRanges: false } || Engine.ActiveTimeOffsetSeconds > 0);

    /// <summary>
    /// Whether this song, asked for now, would come as a live transcode that only <c>timeOffset</c> can start midway:
    /// asked for by tier, and that tier's rendition not known to be ready. Never for the original file (seekable), and
    /// never for a plain transcode URL without <c>sonusQuality</c> (always-original on a format this app cannot decode):
    /// its reply carries no <c>X-Sonus-*</c>, and a cached copy of it at an offset comes with ranges, so it cannot be told
    /// from a file starting at 0:00 and would be seeked to twice the offset. Such a song starts at 0:00, as before.
    /// The tier is worked out now, not remembered from the song's last load (a network or setting change since makes
    /// that stale; a song never loaded here has none).
    /// </summary>
    private bool NeedsTimeOffset(Track t)
    {
        if (!Client.SupportsRenditions) return false;
        string? reqTier = QualityPolicy.ResolveStreamRequest(
            t.Suffix, ActiveNetworkQuality, IsMeteredNetwork, AlwaysOriginal, _auto.Lowered, Client.SupportsRenditions).SonusQuality;
        if (string.IsNullOrEmpty(reqTier) || reqTier == "original") return false;
        bool top = reqTier is "lossless" or "veryHigh";
        if (!_renditions.TryGetValue(t.Id, out var cached))
        {
            // not known yet (just started, a takeover): a playable lossy original at lossless or very high is sent as it
            // is, seekable; asking it for an offset would get an Opus re-encode instead
            string suffix = (t.Suffix ?? "").Trim().ToLowerInvariant();
            return !(top && t.BitDepth == 0 && suffix is not ("wma" or "mpc"));
        }
        string srcFmt = (!string.IsNullOrEmpty(cached.Data.SourceFormat) ? cached.Data.SourceFormat : t.Suffix ?? "").Trim().ToLowerInvariant();
        bool isUnplayableLossy = srcFmt is "wma" or "mpc";
        if (!cached.Data.SourceLossless && !isUnplayableLossy && top)
            return false; // playable lossy served directly as original
        string lookup = isUnplayableLossy && top ? "high" : reqTier;
        return !cached.Data.Renditions.Any(r => string.Equals(r.Tier, lookup, StringComparison.OrdinalIgnoreCase));
    }

    private EngineItem ItemFor(Track t, double startAt = 0, int timeOffset = 0)
    {
        var req = QualityPolicy.ResolveStreamRequest(
            t.Suffix, ActiveNetworkQuality, IsMeteredNetwork, AlwaysOriginal, _auto.Lowered, Client.SupportsRenditions);
        _requestedTier[t.Id] = req.SonusQuality;
        string url = Client.StreamUrl(t.Id, transcodeTo: req.TranscodeTo, sonusQuality: req.SonusQuality, timeOffset: timeOffset);
        string? cover = (Library.Album(t.AlbumId)?.CoverArt ?? t.CoverArt) is { } art ? Client.CoverUrl(art, 512) : null;
        return new EngineItem(t.Id, url, t.Title, t.Artist, t.Album, cover, startAt, timeOffset, t.Duration > 0 ? t.Duration : null);
    }

    private bool IsRenditionsFresh(CachedRenditions entry)
    {
        bool complete = entry.Data.Loudness is not null
            && entry.Data.Renditions.Count >= (entry.Data.SourceLossless ? 4 : 2);
        long ttl = complete ? RenditionsTtlCompleteMs : RenditionsTtlIncompleteMs;
        return Ticks - entry.FetchedTickMs < ttl;
    }

    private void EnsureRenditions(params string?[] ids)
    {
        if (!Client.SupportsRenditions) return;
        var need = ids.Where(id => !string.IsNullOrEmpty(id)
            && !(_renditions.TryGetValue(id!, out var c) && IsRenditionsFresh(c))
            && _renditionsLoading.Add(id!)).Select(id => id!).Distinct().ToList();
        if (need.Count == 0) return;
        _ = FetchRenditionsAsync(need);
    }

    private async Task FetchRenditionsAsync(List<string> ids)
    {
        try
        {
            var found = await Client.GetSonusRenditionsAsync(ids);
            long fetchedAt = Ticks;
            UiThread.Post(_ui, "renditions", () =>
            {
                if (_disposed) return;
                foreach (var id in ids) _renditionsLoading.Remove(id);
                if (found.Count == 0) return;
                foreach (var (id, info) in found) _renditions[id] = new CachedRenditions(info, fetchedAt);
                if (Current is { } cur && found.ContainsKey(cur.Id)) ApplyVolume(cur);
                PlayerChanged?.Invoke();
            });
        }
        catch (Exception ex)
        {
            UiThread.Post(_ui, "renditions failed", () => { foreach (var id in ids) _renditionsLoading.Remove(id); });
            Log.Write($"[quality] getSonusRenditions: {ex.Message}");
        }
    }

    private void Load(string trackId, bool autoplay, double at = 0, bool useTimeOffset = false, bool preservePlaybackStats = false)
    {
        Listen();
        _heard.Moved();
        _loads++;
        _stopped = null; _fetching = null;
        if (Library.Track(trackId) is not { } t) { Engine.Stop(); StopHere(StoppedHere.Report.Nothing, "这首歌已不在音乐库中。"); return; }
        // (with a session whose server counts, the play is the session's: ApplySession)
        if (!preservePlaybackStats && !ServerCounts) _heard.Begin(trackId);
        _suppressNextNowPlaying = preservePlaybackStats;
        _bufferingSinceTick = 0;
        if (!preservePlaybackStats) { _auto.Begin(); _retried = null; }
        int timeOffset = useTimeOffset && at >= 1 ? (int)Math.Floor(at) : 0;
        Position = timeOffset > 0 ? timeOffset : at;
        Error = null;
        ApplyVolume(t);
        var next = PreloadFor(trackId);
        EnsureRenditions(trackId, next?.Id);
        Engine.Load(ItemFor(t, startAt: timeOffset > 0 ? 0 : at, timeOffset: timeOffset), next, autoplay);
        SetState(autoplay ? PlayerState.Loading : PlayerState.Paused);
        PositionChanged?.Invoke(Position);
    }

    /// <summary>Loads a song to start at <paramref name="at"/> seconds. On a playback-library server a song whose requested
    /// tier is not known to be ready may come as a live transcode, which cannot be seeked in: it is asked for at the offset
    /// (the engine drops the offset again when the reply turns out seekable). Resuming after a network stop, a Connect
    /// takeover, the queue continued or restored, the core switched: they all used to start such a song at 0:00 (review 4
    /// §2.6). <paramref name="samePlay"/>: the same play goes on, so it is not counted or scrobbled again.</summary>
    private void LoadAt(string trackId, bool autoplay, double at, bool samePlay = false)
    {
        bool offset = at >= 1 && Library.Track(trackId) is { } t && NeedsTimeOffset(t);
        Load(trackId, autoplay, at, useTimeOffset: offset, preservePlaybackStats: samePlay);
    }

    /// <summary>Seeks on a currently playing unseekable live transcode without resetting play-count/scrobble state:
    /// if the requested rendition has finished generating, switches directly to the seekable rendition without timeOffset.</summary>
    private void SeekLiveTranscode(Track cur, double targetSeconds, bool autoplay)
    {
        bool offset = NeedsTimeOffset(cur);
        if (offset && _renditionsLoading.Add(cur.Id))
            _ = FetchRenditionsAsync([cur.Id]);
        Load(cur.Id, autoplay: autoplay, at: targetSeconds, useTimeOffset: offset, preservePlaybackStats: true);
    }

    /// <summary>What to load after <paramref name="current"/>: what the queue (or the session) says follows. Once this device
    /// has gone on by itself without a connection, that is what its copy of the session's queue says.</summary>
    private EngineItem? PreloadFor(string current) =>
        (Session is { } s && (s.IsConnected || !_follow.IsBehind) ? _follow.IsBehind ? null : _session?.Next : Queue.Peek()) is { } n && n != current && Library.Track(n) is { } nt ? ItemFor(nt) : null;

    private void RefreshPreload()
    {
        if (Current is null || Engine.CurrentId != Queue.Current) return;
        if (Session is { IsConnected: true } && _follow.IsBehind) return; // the session is about to say what follows
        Engine.SetNext(PreloadFor(Queue.Current!));
    }

    /// <summary>The queue goes along with the engine, which went on to these songs by itself: what sounds is what shows, also
    /// for as long as the session cannot be told (nobody may have noticed yet that the connection is gone).</summary>
    private void GoAlong(IEnumerable<string> songs)
    {
        foreach (string id in songs.ToList())
        {
            if (Queue.Peek() != id) return;
            Queue.Next(ended: true);
        }
    }

    private void OnEnded()
    {
        // (a song whose length nobody knew is as long as it was)
        CountHeard(id => LengthOf(id) is > 0 and var known ? known : Engine.CurrentId == id ? Position : 0);
        NoteSongEnded();
        if (Session is { } s)
        {
            if (!s.PlaysHere || _follow.Key is null) return;
            if (_follow.Ended()) SayEnded(); // the session says what follows
            if (!s.IsConnected) Stop();      // until the connection is back
            else if (State == PlayerState.Playing) SetState(PlayerState.Loading); // nothing sounds until it has
            return;
        }
        if (Queue.Next(ended: true) is { } id) Load(id, autoplay: true); else Stop();
    }

    private void OnAdvanced(string id)
    {
        if (Session is { } s)
        {
            // the engine went on by itself to the preloaded song (gapless): the session moves there on the report
            if (!s.PlaysHere || _follow.Key is null) return;
            CountHeard(LengthOf);
            if (!_follow.IsBehind) SayEnded();
            _follow.WentOn(id);
            if (ServerCounts) _heard.WentOn(id); else _heard.Begin(id);
            Position = EnginePosition;
            GoAlong([id]);
            NoteSongEnded();
            EnsureRenditions(id, _session?.Next);
            ApplyVolume(Library.Track(id));
            SetState(PlayerState.Playing);
            NowPlaying(Library.Track(id));
            return;
        }
        // The engine moved on by itself (gapless): move the queue there too, then load what comes after
        if (Queue.Peek() == id) Queue.Next(ended: true);
        else if (Queue.Current != id) { Load(Queue.Next(ended: true) ?? id, autoplay: true); return; }
        CountHeard(LengthOf);
        _heard.Begin(id);
        Position = EnginePosition;
        NoteSongEnded();
        EnsureRenditions(id, Queue.Peek());
        ApplyVolume(Current);
        SetState(PlayerState.Playing);
        NowPlaying();
    }

    // ---------------------------------------------------------------- what was heard, and who counts it
    private readonly HeardPlays _heard;
    internal HeardPlays Heard => _heard;

    /// <summary>The session's server counts the plays, by what the devices say they heard (docs/protocol/connect.md, Plays);
    /// otherwise this device counts its own.</summary>
    private bool ServerCounts => Session?.ServerCan("counts") == true;

    private double LengthOf(string id) => Library.Track(id) is { Duration: > 0 } t ? t.Duration : Engine.CurrentId == id ? Engine.Duration ?? 0 : 0;

    /// <summary>Looks where the sound is: four times a second, and before it is moved or taken away.</summary>
    private void Listen()
    {
        _heard.Sample(Engine.State == EngineState.Playing ? Engine.CurrentId : null, EnginePosition);
        CountHeard(LengthOf);
    }

    private void CountHeard(Func<string, double> lengthOf)
    {
        foreach (var p in _heard.TakeCounted(lengthOf))
        {
            if (p.Number is null) { _ = CountPlay(p); continue; }
            // the server's: told at once, so that it counts now; its marks bring the new count, where it has them
            TellHeard();
            if (Session?.ServerCan("marks") != true) ShowPlay(p);
        }
    }

    private async Task CountPlay(HeardPlay p)
    {
        try
        {
            await _marks.OwnAsync(p.TrackId, async () =>
            {
                await Client.ScrobbleAsync(p.TrackId, submission: true, p.At);
                ShowPlay(p);
            });
        }
        catch (Exception ex) when (ex is ServerUnreachableException or SubsonicException or JsonException) { Log.Write($"scrobble: {ex.Message}"); }
    }

    private void ShowPlay(HeardPlay p)
    {
        if (_disposed || Library.Track(p.TrackId) is not { } t) return;
        t.PlayCount++;
        t.LastPlayed = p.At;
        TrackChanged?.Invoke(t);
    }

    /// <summary>Tells the server what it does not know yet of the plays that have a number.</summary>
    private void TellHeard(bool over = false)
    {
        if (ServerCounts && Session is { IsConnected: true } s) foreach (var h in _heard.Untold(over)) s.Tell(h);
    }

    /// <summary>The connection to the session is about to be closed for good.</summary>
    internal void LeaveSession()
    {
        Listen();
        _heard.Leave();
        CountHeard(LengthOf);
        TellHeard();
    }

    private void OnOutputDeviceFallback(string? deviceId)
    {
        if (_disposed) return;
        // Preserve the user's saved _settings.OutputDeviceId so Sonus reconnects to their DAC when it returns (review3 2 win 3).
        if (string.IsNullOrEmpty(deviceId) && !_fallbackOutputToasted)
        {
            _fallbackOutputToasted = true;
            Toast?.Invoke(new("原音频输出设备不可用，已临时切换回系统默认输出设备。"));
        }
        PlayerChanged?.Invoke();
    }

    private void OnEngineState()
    {
        switch (Engine.State)
        {
            case EngineState.Playing:
                _failures = 0;
                bool started = State is PlayerState.Loading;
                SetState(PlayerState.Playing);
                if (started && !_suppressNextNowPlaying) NowPlaying();
                _suppressNextNowPlaying = false;
                SayHere("playing");
                break;
            case EngineState.Paused:
                SetState(PlayerState.Paused); ScheduleSave(soon: true);
                if (_pressed != false || !_loadedSaid) SayHere("paused"); // (PauseHere said so)
                if (Session is { PlaysHere: true } && _session?.Playing == true && _pressed is null) _ = PressAsync(false); // (the system can pause it, too)
                break;
            case EngineState.Loading: SetState(PlayerState.Loading); break;
            case EngineState.Error:
                if (State == PlayerState.Error) break; // (said already)
                if (Engine.ErrorIsOutputDevice)
                {
                    // the output device is no fault of the song's: it stays where it is, to be tried again (rule T9)
                    string msg = Engine.Error ?? "音频输出设备不可用";
                    StopHere(StoppedHere.Report.Paused, msg);
                    Toast?.Invoke(new(msg, true));
                    break;
                }
                _ = GiveUpAsync(Engine.Error, Engine.ErrorIsNetwork);
                break;
            case EngineState.Stopped when State is not PlayerState.Error: break; // Ended decides what follows
        }
    }

    private int _failures; // songs in a row that could not play

    private StoppedHere? _stopped; // the current song stopped here with an error, and what the session was told of it

    /// <summary>
    /// The engine could not go on. A server that is not there is no fault of the song's (rule T9): it stays where it is, to
    /// be tried again. With a server that answers it is the song's (rule T8), but once more from the same place first when
    /// the network was away for a moment.
    /// </summary>
    private async Task GiveUpAsync(string? why, bool network)
    {
        int load = _loads;
        if (_askedFor == load || (Engine.CurrentId ?? Queue.Current) is not { } id) return;
        _askedFor = load;
        if (State == PlayerState.Playing) SetState(PlayerState.Loading);
        long asked = Ticks;
        bool there = await Client.AnswersAsync(TimeSpan.FromSeconds(5));
        if (_disposed || load != _loads) return;
        if (!there) { ServerGone(); return; }
        double at = Position; // (as it is by now: it may have been moved meanwhile)
        bool paused = State == PlayerState.Paused || (Session is { IsConnected: true } && !(_pressed ?? _session?.Playing == true));
        if ((network || Ticks - asked > 2000) && !(_retried is { } r && r.Id == id && Math.Abs(r.At - at) < 1))
        {
            Log.Write($"[play] {id} stopped at {at:0} s ({why}), the server is there: once more");
            _retried = (id, at);
            LoadAt(id, autoplay: !paused, at, samePlay: true);
            return;
        }
        if (Session is null && !paused && SkipUnplayable()) return;
        // (with a session: the server skips it and says so)
        StopHere(paused || Session is null ? StoppedHere.Report.Nothing : StoppedHere.Report.Failed, $"无法播放“{Library.Track(id)?.Title}”：{why}");
    }

    /// <summary>The current song waits for sound: is the server there at all? A player may wait for ever and say nothing.</summary>
    private async Task AskAsync()
    {
        int load = _loads;
        if (await Client.AnswersAsync(TimeSpan.FromSeconds(5)) || _disposed || load != _loads || State != PlayerState.Loading) return;
        ServerGone();
    }

    private void ServerGone()
    {
        string message = $"连不上服务器，{NameOfCurrent}停在这里。";
        _loads++;
        Engine.Stop();
        StopHere(StoppedHere.Report.Paused, message);
        if (Client.IsOnline) Toast?.Invoke(new(message, true)); // (else: said when the connection was lost)
    }

    private string NameOfCurrent => Current is { } t ? $"“{t.Title}”" : "这首歌";

    /// <summary>The current song stops here with an error, and the session is told what that is for it.</summary>
    private void StopHere(StoppedHere.Report said, string message)
    {
        _stopped = new StoppedHere(said, Session?.FollowedRev ?? 0);
        if (_pressed == true) _pressed = null;
        if (said == StoppedHere.Report.Paused) Stops++;
        SetState(PlayerState.Error, message);
        if (said == StoppedHere.Report.Paused) SayHere("paused");
        else if (said == StoppedHere.Report.Failed) SayHere("failed");
    }

    /// <summary>A song that can't play is skipped, as Spotify does (the next song: repeat one does not loop on it), with a
    /// toast that names it; after five in a row, or at the end, it stops on the error with 重试. True when it skipped.</summary>
    private bool SkipUnplayable()
    {
        string name = NameOfCurrent;
        if (++_failures < 5 && Queue.Next() is { } next)
        {
            Toast?.Invoke(new($"无法播放{name}，已跳到下一首。"));
            Load(next, autoplay: true);
            return true;
        }
        Toast?.Invoke(new(_failures >= 5 ? $"无法播放{name}；连续 {_failures} 首都无法播放，已停止播放。" : $"无法播放{name}，后面没有歌曲了。", true));
        return false;
    }

    private void NowPlaying(Track? song = null)
    {
        if ((song ?? Current) is { } t) _ = Quietly(() => Client.ScrobbleAsync(t.Id, submission: false));
        ScheduleSave(soon: true);
    }

    private void OnTick()
    {
        if (_disposed) return;
        if (Elsewhere)
        {
            // another device plays (or none): the session's position, moving on while it plays there
            if (State != PlayerState.Playing || _session is not { } s) return;
            Position = s.PositionAt(Session!.ServerNow) / 1000.0;
            PositionChanged?.Invoke(Position);
            if (Ticks - _remoteShownAt >= 1000) ShowRemote(s);
            return;
        }
        Listen();
        if (Session is not null && _sayPositionAt > 0 && Ticks >= _sayPositionAt) // a seek done, or something refused
        {
            bool all = _sayAll;
            _sayPositionAt = 0; _sayAll = false;
            if (!all || !SayState()) SayHere("position");
        }
        // Monitor sustained buffering stalls; only auto-downgrade when the active network setting is Auto
        if (State == PlayerState.Loading && Engine.State == EngineState.Loading)
        {
            long now = Ticks;
            if (_bufferingSinceTick == 0) _bufferingSinceTick = now;
            else if (now - Math.Max(_bufferingSinceTick, _askedAt) >= 10_000) { _askedAt = now; _ = AskAsync(); }
            else if (now - _bufferingSinceTick >= AutoQuality.WaitMs && Client.SupportsRenditions && !AlwaysOriginal && ActiveNetworkQuality == AudioQuality.Auto && _auto.Waited(IsMeteredNetwork))
            {
                Log.Write($"[quality] slow buffering (>4.5s), auto-downgrade step -> {_auto.Lowered} (next track)");
                RefreshPreload();
                PlayerChanged?.Invoke();
            }
        }
        else _bufferingSinceTick = 0;
        if (State != PlayerState.Playing) return;
        Position = EnginePosition;
        PositionChanged?.Invoke(Position);
        if (Now - _savedAt > TimeSpan.FromSeconds(30)) ScheduleSave(soon: true); // the position, for another device
        if (Session is not null && Ticks - _saidAt > 30_000) SayHere("position"); // at least every 30 s
    }

    // Play, pause and a seek are done at once by the device that plays (rule C4 of docs/experience/README.md): an answer would
    // have to come first otherwise, and never does over a connection that died without anybody noticing (the computer slept, the
    // network is another one). They go out as commands all the same: so the server has them in the order they were pressed in,
    // among the next song and an album played, here and on other devices.

    /// <summary>What plays here is paused, played on and moved here. False: another device plays, or what follows is the
    /// session's to say (a song that broke off or is not known yet, one that has ended): a command, and only when the server
    /// cannot be asked this device by itself (<see cref="ByItself"/>).</summary>
    private bool InHand => Session is not { } s || (s.PlaysHere && (!s.IsConnected
        || (_follow.Key is not null && _stopped is null && _fetching is null && State != PlayerState.Error && Engine.State != EngineState.Error
            && (Engine.State != EngineState.Stopped || !_follow.IsBehind))));

    /// <summary>For a command that the server did not get.</summary>
    private Func<bool> ByItself(Action what) => () =>
    {
        if (_disposed || Elsewhere) return false;
        what();
        return true;
    };

    // Play (true) or pause was pressed on this device while it plays the session, and the server has not answered yet: until it
    // has, the session is followed in everything but that, whatever song it goes to. (An answer comes after the session it is
    // about: what is pressed on another device later is followed.) Null: nothing was.
    private bool? _pressed;
    private int _presses, _seeks; // how often play or pause was pressed, and a place: the last one counts
    private int _seeksTold;       // the last place pressed here that the server has
    // that place, and the entry it was pressed in, until the server has answered on this connection; Held: the last session (its rev)
    // in which somebody else had gone to a place meanwhile
    private (string? Key, double At, int Connection, long Held)? _sought;
    private bool _pressIsSaid;    // the command is on its way, or waits for the connection
    private int _endSaidOn = -1;  // the connection on which the end of a song was reported last

    /// <summary>Play (true) or pause was pressed here, and the session has not heard of it.</summary>
    internal bool? Pressed => _pressed;
    /// <summary>How often either was, and which one last.</summary>
    internal (int Number, bool Play) LastPress { get; private set; }
    /// <summary>A place was, and the server has not said that it has it.</summary>
    internal bool IsSought => _seeks != _seeksTold;
    internal int Seeks => _seeks;
    internal void SeekIsTold(int seeks) => _seeksTold = Math.Max(_seeksTold, seeks);
    /// <summary>The session's song has ended here, and the session does not know it yet.</summary>
    internal bool IsPast => _follow.IsBehind;
    /// <summary>What sounds here goes on, with the song the session has.</summary>
    internal void GoesOn() { if (IsActive) _pressed ??= true; }
    /// <summary>Another song was picked after the pause.</summary>
    internal void ForgetPause() { if (_pressed == false) _pressed = null; }
    /// <summary>How often the music has stopped here by itself (rule T9). A play or a song asked for before that is over with it.</summary>
    internal int Stops { get; private set; }
    /// <summary>The song asked for before that waits: nothing sounds until somebody presses play.</summary>
    internal void StaysStopped() => _pressed ??= false;
    /// <summary>The play or pause pressed here last comes after what was sent just now.</summary>
    internal void TellLastPress() => _ = PressAsync(LastPress.Play, late: true);

    /// <summary>The server has been told, or need not be: the session counts now. (Unless a command says it, too, and waits.)</summary>
    internal void PressIsTold() { if (!_pressIsSaid) _pressed = null; }

    public void Pause()
    {
        bool now = InHand || IsAskedFor;
        if (now && State == PlayerState.Error) return;
        if (now) PauseHere();
        if (Session is not null) _ = PressAsync(false, now ? null : PauseHere);
    }

    private void PauseHere()
    {
        if (_follow.IsBehind && Engine.State == EngineState.Stopped) { Stop(); return; } // (nothing sounds, and nothing is to follow)
        Listen();
        if (!IsAskedFor) Engine.Pause();
        SetState(PlayerState.Paused); ScheduleSave(soon: true);
        if (!IsAskedFor) SayHere("paused"); // (where it is; that it is, says the command)
    }

    public void Resume()
    {
        // through the session, a song that stopped here with an error too: it has to say "playing" before the sound starts
        bool now = InHand || IsAskedFor;
        if (now && Queue.Current is null) return;
        if (now) ResumeHere(); else _stopped?.PlayAsked();
        if (Session is not null) _ = PressAsync(true, now ? null : ResumeHere);
    }

    private void ResumeHere()
    {
        if (Queue.Current is not { } id) return;
        _failures = 0;
        Session?.ReconnectNow();
        PlayOn(id);
        if (!IsAskedFor) SayHere("playing"); // (once more when it sounds: by then the session's clock is ahead)
    }

    /// <summary>The song that plays here is not known yet: it is asked for, and plays then or not (<see cref="FetchEntryAsync"/>).</summary>
    private bool IsAskedFor => Session is { PlaysHere: true } && _fetching is not null;

    /// <summary>Play or pause was pressed. <paramref name="here"/>: it is done by the session that answers, and by this device
    /// itself when none does and neither was pressed since; null: it is done. <paramref name="late"/>: pressed a while ago, and
    /// to be told now.</summary>
    private async Task PressAsync(bool play, Action? here = null, bool late = false)
    {
        var s = Session!;
        int press = ++_presses, stops = Stops;
        if (!late) LastPress = (LastPress.Number + 1, play);
        _pressed = s.PlaysHere ? play : null; // (what another device plays is that one's)
        // (done, and there is no connection: told when there is one again, unless something else waits to be told before it)
        _pressIsSaid = here is not null || s.IsConnected || s.HasLine;
        if (!_pressIsSaid) return;
        int connection = s.Connection;
        var reply = await s.SendAsync(play ? "play" : "pause", here: here is null ? () => true : ByItself(() => { if (press == _presses) here(); }), first: late);
        if (_disposed || press != _presses) return;
        _pressIsSaid = false;
        // (without an answer it is told once there is another connection: SessionIsBack, or now when there is one already)
        if (reply.Code is "offline" or "timeout" or "away") { if (s.Connection != connection && _session is { } now) SettlePress(now); return; }
        // The session that answers has this device try again (FollowHere). None comes when it was playing already: it had
        // not heard yet that the song stopped here.
        if (reply.Ok && play && _stopped is not null && stops == Stops && s.IsActiveHere && _session is { Playing: true, Current: { } cur } && cur.Key == _follow.Key)
            LoadEntry(cur, play: true, Position, samePlay: true);
        if (_pressed is null) return;
        _pressed = null;
        if (s.IsActiveHere && s.Session.Playing != play) s.FollowAgain(); // (pressed otherwise on another device since)
    }

    /// <summary>What was pressed here without a connection, once there is one: the session says it, or it is told.</summary>
    private void SettlePress(PlaybackSession s)
    {
        if (_pressed is not { } pressed || _pressIsSaid || _follow.IsBehind || Session is not { IsActiveHere: true, IsConnected: true }) return;
        if (s.Playing == pressed) _pressed = null; else _ = PressAsync(pressed, late: true);
    }

    private void PlayOn(string id)
    {
        // (the session is at another song already, and this one sounds until the server has heard that this device plays)
        if (Engine.CurrentId is not null && Engine.State != EngineState.Stopped && _session?.Current is { } other && _follow.Key is { } mine && mine != other.Key) id = Engine.CurrentId;
        if (Library.Track(id) is null && _session?.Current is { } cur && cur.TrackId == id) // not read yet: it is asked for
        {
            if (_fetching == cur.Key) SetState(PlayerState.Loading); else LoadEntry(cur, play: true, Position);
            return;
        }
        // (at the end of the list the song still shows, and the engine has stopped)
        if (State is PlayerState.Error or PlayerState.Stopped || Engine.State is EngineState.Error or EngineState.Stopped || Engine.CurrentId != id)
        {
            bool failed = State == PlayerState.Error || Engine.State == EngineState.Error;
            _follow.Restarted();
            LoadAt(id, autoplay: true, at: State == PlayerState.Stopped ? 0 : Position, samePlay: failed && _heard.Current?.TrackId == id);
            return;
        }
        if (Engine.State == EngineState.Playing) return;
        Engine.Play();
        SetState(PlayerState.Loading);
    }

    public void Next()
    {
        if (Command("next")) return;
        _failures = 0;
        if (Queue.Next() is { } id) Load(id, autoplay: true); else Stop();
    }

    public void Previous()
    {
        if (Command("previous")) return; // the server goes back to the start more than 3 s in, as below
        _failures = 0;
        if (Position > 3) { Seek(0); return; }
        if (Queue.Previous() is { } id) Load(id, autoplay: true); else Seek(0);
    }

    public void Stop()
    {
        Listen();
        _loads++;
        Engine.Stop();
        Position = 0;
        SetState(PlayerState.Stopped);
        PositionChanged?.Invoke(0);
    }

    public void Seek(double seconds)
    {
        int seek = ++_seeks;
        double to = Math.Max(0, seconds);
        bool now = InHand;
        if (now) SeekIn(seconds); else { Position = to; PositionChanged?.Invoke(to); }
        // (without a connection it is told once there is one again, unless something else waits to be told before it)
        if (Session is { } s && (!now || s.IsConnected || s.HasLine)) _ = SeekAsync(s, seek, to, now);
    }

    private async Task SeekAsync(SessionService s, int seek, double to, bool now)
    {
        string? key = (now ? _follow.Key : null) ?? s.Session.Current?.Key;
        string? next = now && _follow.IsBehind ? Engine.CurrentId : null; // (the engine has gone on to it, and the session is about to)
        _sought = now && s.IsConnected ? (key, to, s.Connection, 0) : null;
        // (it may have waited: where it is by now)
        var reply = await s.SeekAsync(() => (long)((now && _follow.Key == key && !_follow.IsBehind ? PositionHere : to) * 1000), own: now,
            here: now ? () => true : ByItself(() => { if (seek == _seeks) SeekIn(to); }), isOver: IsOver);
        if (reply.Ok) SeekIsTold(seek);
        if (seek == _seeks)
        {
            long held = _sought?.Held ?? 0;
            _sought = null;
            // (somebody sought after this one, and the session that says so was here before the answer)
            if (reply.Ok && held > reply.Rev && s.PlaysHere && s.Session.Current?.Key == key) FollowHere(s.Session, moved: true);
        }
        // the session is at another song than the one it was pressed for, or that one has ended here since
        bool IsOver() => s.Session.Current is { } cur && (cur.Key != key ? next is null || cur.TrackId != next : now && next is null && _follow.IsBehind);
    }

    private void SeekIn(double seconds)
    {
        Position = Math.Clamp(seconds, 0, Duration > 0 ? Duration : seconds);
        if (State == PlayerState.Error) { PositionChanged?.Invoke(Position); return; } // where it is tried again
        if (Current is { } cur && Engine.CurrentId == cur.Id && IsLiveTranscodeUnseekable)
        {
            SeekLiveTranscode(cur, Position, autoplay: State is PlayerState.Playing or PlayerState.Loading);
            ScheduleSave();
            return;
        }
        MoveTo(Position);
        ScheduleSave();
    }

    /// <summary>Moves the sound (what it jumps over is not heard).</summary>
    private void MoveTo(double seconds)
    {
        Listen();
        _heard.Moved();
        Engine.Seek(seconds);
        Position = seconds;
        PositionChanged?.Invoke(seconds);
    }

    public void SetVolume(double v)
    {
        Volume = Math.Clamp(v, 0, 1);
        if (Volume > 0 && Engine.Muted) Engine.Muted = false;
        ApplyVolume();
        _settings.Volume = Volume; _settings.Muted = Engine.Muted; _settings.Save();
        PlayerChanged?.Invoke();
    }

    public void SetMuted(bool muted) { Engine.Muted = muted; _settings.Muted = muted; _settings.Save(); PlayerChanged?.Invoke(); }

    public void SetReplayGain(ReplayGainMode mode) { ReplayGain = mode; _settings.ReplayGain = mode; _settings.Save(); ApplyVolume(); PlayerChanged?.Invoke(); }

    public void SetWifiQuality(AudioQuality quality)
    {
        if (WifiQuality == quality) return;
        WifiQuality = quality; _settings.WifiQuality = quality; _settings.Save();
        _auto.Reset();
        RefreshPreload();
        PlayerChanged?.Invoke();
    }

    public void SetCellularQuality(AudioQuality quality)
    {
        if (CellularQuality == quality) return;
        CellularQuality = quality; _settings.CellularQuality = quality; _settings.Save();
        _auto.Reset();
        RefreshPreload();
        PlayerChanged?.Invoke();
    }

    public void SetLoudnessLevel(LoudnessLevel level)
    {
        if (LoudnessLevel == level) return;
        LoudnessLevel = level; _settings.LoudnessLevel = level;
        _settings.Save();
        ApplyVolume();
        PlayerChanged?.Invoke();
    }

    public void SetLoudnessMode(LoudnessMode mode)
    {
        if (LoudnessMode == mode) return;
        LoudnessMode = mode; _settings.LoudnessMode = mode; _settings.Save();
        ApplyVolume();
        PlayerChanged?.Invoke();
    }

    public void SetAlwaysOriginal(bool on)
    {
        if (AlwaysOriginal == on) return;
        AlwaysOriginal = on; _settings.AlwaysOriginal = on; _settings.Save();
        _auto.Reset();
        RefreshPreload();
        PlayerChanged?.Invoke();
    }

    /// <summary>A song ended by itself: after two that did not wait for data the automatic quality goes up again.</summary>
    private void NoteSongEnded()
    {
        if (!_auto.Ended()) return;
        Log.Write($"[quality] recovered one quality step -> downgrade={_auto.Lowered}");
        RefreshPreload();
    }

    private static bool DetectMeteredNetwork()
    {
        if (Environment.GetEnvironmentVariable("SONUS_TEST_METERED") is { Length: > 0 } env)
            return env == "1" || env.Equals("true", StringComparison.OrdinalIgnoreCase);
        try
        {
            var cost = Windows.Networking.Connectivity.NetworkInformation.GetInternetConnectionProfile()?.GetConnectionCost();
            if (cost is null) return false;
            return cost.NetworkCostType is Windows.Networking.Connectivity.NetworkCostType.Fixed or Windows.Networking.Connectivity.NetworkCostType.Variable
                || cost.Roaming || cost.OverDataLimit;
        }
        catch { return false; }
    }

    private void OnNetworkStatusChanged(object? sender) => UiThread.Post(_ui, "network status", () =>
    {
        if (_disposed) return;
        bool metered = DetectMeteredNetwork();
        if (metered == IsMeteredNetwork) return;
        IsMeteredNetwork = metered;
        _auto.Reset();
        Log.Write($"[quality] network changed -> {(metered ? "metered" : "unmetered")} (next track)");
        RefreshPreload();
        PlayerChanged?.Invoke();
    });

    private static AudioCore ResolveInitialCore(AudioCore saved) =>
        Environment.GetEnvironmentVariable("SONUS_AUDIO_CORE") switch
        {
            var s when string.Equals(s, "legacy", StringComparison.OrdinalIgnoreCase) => AudioCore.Legacy,
            var s when string.Equals(s, "native", StringComparison.OrdinalIgnoreCase) => AudioCore.Native,
            _ => saved,
        };

    public void SetPlaybackCore(AudioCore core)
    {
        if (core == Engine.Core) return;
        bool wasPlaying = State is PlayerState.Playing or PlayerState.Loading;
        string? trackId = Elsewhere ? null : Queue.Current;
        double at = Position;
        _settings.PlaybackCore = core;
        _settings.Save();
        Engine.SetCore(core);
        ApplyVolume();
        if (trackId is not null && State != PlayerState.Stopped)
            LoadAt(trackId, autoplay: wasPlaying, at: at, samePlay: true);
        PlayerChanged?.Invoke();
    }

    /// <summary>The volume after replay gain, which only lowers it.</summary>
    public double EffectiveVolume(Track? t) => Volume * QualityPolicy.ReplayGain(ReplayGain, t);

    private void ApplyVolume(Track? t = null)
    {
        var track = t ?? Current;
        if (LoudnessLevel != LoudnessLevel.Off)
        {
            var loudness = track is not null && _renditions.TryGetValue(track.Id, out var r) ? r.Data.Loudness : null;
            Engine.Volume = Volume;
            Engine.GainMultiplier = QualityPolicy.ComputeLoudnessGain(
                LoudnessLevel, LoudnessMode, loudness, track?.AlbumGain, track?.TrackGain,
                allowBoost: Engine.Core == AudioCore.Native,
                rgAlbumPeak: track?.AlbumPeak, rgTrackPeak: track?.TrackPeak);
        }
        else
        {
            Engine.GainMultiplier = 1.0;
            Engine.Volume = EffectiveVolume(track);
        }
    }

    public void SetOrder(PlaybackOrder order)
    {
        if (Session is { } s) { s.SetMode(order); return; } // the session's order (the setting stays this device's own)
        Queue.SetOrder(order); // the queue keeps the context's own order (search results, a radio) to come back to
        SaveOrder();
        PlayerChanged?.Invoke();
    }

    private void SaveOrder() { _settings.Order = Queue.Order; _settings.Save(); }

    public void SetStopAfterCurrent(bool on)
    {
        if (Command("stopAfterCurrent", new { on })) return;
        Queue.StopAfterCurrent = on; RefreshPreload(); PlayerChanged?.Invoke();
    }

    public async Task SetOutputAsync(string deviceId)
    {
        _fallbackOutputToasted = false;
        await Engine.SetOutputAsync(deviceId);
        _settings.OutputDeviceId = string.IsNullOrEmpty(deviceId) ? null : deviceId; _settings.Save();
        PlayerChanged?.Invoke();
    }

    private void SetState(PlayerState s, string? error = null)
    {
        State = s;
        Error = s == PlayerState.Error ? error : null;
        PlayerChanged?.Invoke();
    }

    // ---------------------------------------------------------------- the queue
    /// <summary>True once the songs are in the queue (with a session: when the server has taken them; a refusal it says itself).</summary>
    public async Task<bool> QueueAddAsync(IReadOnlyList<string> ids, bool next = false)
    {
        if (Session is { } s) return (await s.SendAsync("add", () => new { ids, next })).Ok;
        Queue.Add(ids, next);
        return true;
    }
    /// <summary>A drag in the queue panel: every entry in the new order, the moved ones, and whose section they are in now.</summary>
    public async Task QueueMoveAsync(QueueMove move)
    {
        if (Session is { } s) await s.SendAsync("move", () => new { order = move.Order, keys = move.Keys, manual = move.Manual });
        else Queue.Move(move.Order, move.Keys, move.Manual);
    }
    public void QueueRemove(IEnumerable<string> entryIds) { if (!Command("remove", new { entries = entryIds.ToList() })) Queue.Remove(entryIds); }
    /// <summary>Clears the songs queued by hand, or the rest of the list. The songs queued by hand that are gone now, for
    /// Undo (<see cref="QueueAddAsync"/>, next: rule W6; the protocol has no way back for the list); null: it was refused.</summary>
    public async Task<IReadOnlyList<string>?> QueueClearAsync(bool manual)
    {
        var songs = manual ? Queue.Entries.Where(e => e.Manual).Select(e => e.TrackId).ToList() : [];
        if (Session is { } s) return (await s.SendAsync("clear", () => new { manual })).Ok ? songs : null;
        Queue.Clear(manual);
        return songs;
    }
    public void QueueJump(string entryId) { if (!Command("jump", new { entry = entryId }, s => s.Current?.Key == entryId) && Queue.Jump(entryId) is { } id) { _failures = 0; Load(id, autoplay: true); } }

    /// <summary>A radio from a song: the song, then similar ones from the server (without Last.fm there: songs of the same
    /// artist or genre from the library).</summary>
    public async Task<bool> StartRadioAsync(string trackId)
    {
        if (Library.Track(trackId) is not { } seed) return false;
        var ids = (await Client.SimilarSongsAsync(trackId, Remember)).Where(id => id != trackId).ToList();
        MergeUnknown();
        if (ids.Count == 0)
            ids = Library.Tracks.Where(x => x.Id != trackId && (x.ArtistId == seed.ArtistId || x.Genre == seed.Genre)).OrderBy(_ => Random.Shared.Next()).Take(50).Select(x => x.Id).ToList();
        if (ids.Count == 0) return false;
        Play(new PlayContext("radio", trackId, $"{seed.Title} 电台"), [trackId, .. ids], trackId);
        return true;
    }

    // ---------------------------------------------------------------- continue on another device
    private void ScheduleSave(bool soon = false)
    {
        if (Queue.Current is null || Session is not null) return; // with a session the server keeps it (rule 6)
        _saveTimer ??= _ui.CreateTimer();
        _saveTimer.Stop();
        _saveTimer.Interval = TimeSpan.FromMilliseconds(soon ? 1 : 1500);
        _saveTimer.IsRepeating = false;
        _saveTimer.Tick -= SaveNow;
        _saveTimer.Tick += SaveNow;
        _saveTimer.Start();
    }

    private void SaveNow(DispatcherQueueTimer sender, object args) => UiThread.Run("saving the queue", () =>
    {
        if (_disposed || Queue.Current is not { } current) return;
        _savedAt = Now;
        var ids = Queue.ForServer();
        double at = Engine.CurrentId == current ? EnginePosition : Position;
        _ = Quietly(() => Client.SavePlayQueueAsync(ids, current, at));
    });

    /// <summary>Saves the queue now (the window is closing).</summary>
    public async Task SaveQueueNowAsync()
    {
        if (Queue.Current is not { } current || State == PlayerState.Stopped || Session is not null) return;
        try { await Client.SavePlayQueueAsync(Queue.ForServer(), current, EnginePosition).WaitAsync(TimeSpan.FromSeconds(2)); }
        catch (Exception ex) { Log.Write($"queue not saved on close: {ex.Message}"); }
    }

    public DateTimeOffset QueueSavedAt => _savedAt;

    public async Task<RemoteQueue?> RemoteQueueAsync()
    {
        var q = await Client.GetPlayQueueAsync(Remember);
        MergeUnknown();
        return q;
    }

    /// <summary>Takes over a saved queue: its song at its position, paused.</summary>
    public void ContinueQueue(RemoteQueue q, string label)
    {
        if (Queue.Adopt(new PlayContext("queue", "continue", label), q.TrackIds, q.Current) is { } id) LoadAt(id, autoplay: false, at: q.Position);
    }

    /// <summary>Takes over another device's playback (a Sonus Connect transfer): its queue, at its song and position,
    /// playing or paused as asked. False when the song is not in this library.</summary>
    public bool TakeOver(PlayContext context, IReadOnlyList<string> ids, int index, double position, bool play)
    {
        string? current = index >= 0 && index < ids.Count ? ids[index] : null;
        if (current is null || Queue.Adopt(context, ids, current, index) is not { } id) return false;
        LoadAt(id, autoplay: play, at: Math.Max(0, position));
        return true;
    }

    // ---------------------------------------------------------------- Sonus Connect version 2: the session
    /// <summary>The user's playback session on the server (Sonus Connect version 2), when the server offers it.</summary>
    public SessionService? Session { get; private set; }
    internal void AttachSession(SessionService session) => Session = session;

    private PlaybackSession? _session;   // the session as last applied
    private readonly SessionFollow _follow = new(); // the entry the engine has loaded, and what it went on to by itself
    private string? _fetching;           // the entry whose song this device had not read yet: it is asked for
    private bool _loadedSaid;            // `loaded` was reported for the entry
    private long _saidAt, _sayPositionAt;
    private bool _sayAll;                // then not only where it is, but whether it plays

    /// <summary>With a session, another device plays it (or none does): this one shows it and its engine is silent.</summary>
    private bool Elsewhere => Session is { PlaysHere: false };

    /// <summary>Where the session plays, for the bar and the panel ("正在「手机」上播放", "上次在「书房电脑」播放"); null while this
    /// device plays it, or without a session.</summary>
    public string? Where => Session?.Where;

    /// <summary>The user's action as a command for the session (true: done that way); without a connection it waits a moment
    /// for it.</summary>
    private bool Command(string action, object? fields = null, Func<PlaybackSession, bool>? isDone = null)
    {
        if (Session is not { } s) return false;
        s.Send(action, fields, isDone);
        return true;
    }

    /// <summary>The session changed: its queue is shown; this device's engine follows it while this is the active device,
    /// and is stopped at once otherwise (rule 4).</summary>
    /// <param name="follow">False: this device plays on as it does, and the session will follow it (<see cref="SessionIsBack"/>).</param>
    /// <param name="own">The session's position is one this device reported (<see cref="SessionAsLeft.IsOwn"/>).</param>
    internal void ApplySession(PlaybackSession s, SessionQueue q, bool here, bool follow, bool own)
    {
        if (_disposed) return;
        // (and at the start of a song that has just begun there: the end this device reported, on a server without numbers)
        bool moved = !own && (_session is not { } was || was.Current?.Key != s.Current?.Key || was.Play != s.Play || s.JumpedSince(was, by: 250)
            || (was.Playing && s is { Playing: false, PositionMs: 0 }));
        // (what another device plays is that one's; but a pause may be on its way behind an album played here just before)
        if (!here) { if (s.Playing || !_pressIsSaid) _pressed = null; _seeksTold = _seeks; }
        _session = s;
        Listen();
        if (here && ServerCounts && s.Current is { } play && (follow || HasLoaded(play.Key))) _heard.Follow(play.TrackId, s.Play);
        var context = s.Context is { } c ? new PlayContext(c.Kind ?? "queue", c.Id ?? "", c.Label ?? "") : null;
        Queue.Mirror(context, q.Order, q.Pointer, q.Manual.Select(m => (m.Key, m.TrackId)).ToList(), s.Current?.TrackId, s.Current?.Key, SessionModes.Parse(s.Mode), s.StopAfterCurrent);
        if (s.Current is { } cur)
        {
            string[] soon = [cur.TrackId, .. Queue.Entries.Take(19).Select(e => e.TrackId)];
            EnsureRenditions(soon);
            _ = MeetAsync(soon);
        }
        if (!here) ShowElsewhere(s);
        else
        {
            if (follow) FollowHere(s, moved); else RefreshPreload();
            GoAlong(_follow.Ahead);
            if (follow) SettlePress(s);
        }
        TellHeard(over: true); // of a song just left
        PlayerChanged?.Invoke();
    }

    /// <summary>The engine plays nothing of the session any more.</summary>
    private void Silence()
    {
        if (_follow.Key is not null || Engine.CurrentId is not null) Engine.Stop();
        _loads++;
        _follow.Leave();
        _stopped = null; _fetching = null;
        _sayPositionAt = 0; _sayAll = false;
        _heard.Leave();
        CountHeard(LengthOf);
    }

    private void ShowElsewhere(PlaybackSession s)
    {
        Silence(); // the device playback left stops at once
        State = s.Current is null ? PlayerState.Stopped : s.Playing ? PlayerState.Playing : PlayerState.Paused;
        Error = null;
        Position = s.PositionAt(Session!.ServerNow) / 1000.0;
        PositionChanged?.Invoke(Position);
        ShowRemote(s);
    }

    private long _remoteShownAt;

    /// <summary>What the session plays elsewhere, for the system's media controls: they control that device (rule I2).</summary>
    private void ShowRemote(PlaybackSession s)
    {
        _remoteShownAt = Ticks;
        EngineItem? item = null;
        if (s.Current is { } cur)
        {
            var t = Library.Track(cur.TrackId);
            string? art = t is null ? s.Now?.CoverArt : Library.Album(t.AlbumId)?.CoverArt ?? t.CoverArt;
            item = new EngineItem(cur.TrackId, "", t?.Title ?? s.Now?.Title ?? "", t?.Artist ?? s.Now?.Artist ?? "", t?.Album ?? s.Now?.Album ?? "",
                art is null ? null : Client.CoverUrl(art, 512), DurationHint: Duration > 0 ? Duration : null);
        }
        Engine.ShowRemote(item, s.Playing, Position);
    }

    /// <summary>The active device's engine made to match the session: the current entry loaded, the position (when more than
    /// 1.5 s off), playing or paused, the next song preloaded. <paramref name="moved"/>: somebody sought in it. When nobody did
    /// and it is off all the same, the session's clock went on while this device waited for data, or while its report was on the
    /// way: it does not jump over as much, nor back. What was pressed here stands until the server has answered.</summary>
    private void FollowHere(PlaybackSession s, bool moved)
    {
        if (s.Current is not { } cur)
        {
            Silence();
            Position = 0;
            SetState(PlayerState.Stopped);
            return;
        }
        double want = s.PositionAt(Session!.ServerNow) / 1000.0;
        bool endSaid = _follow.IsBehind && _endSaidOn == Session.Connection;
        var step = _follow.Follow(cur, s.Play, fromStart: moved && s.PositionMs == 0);
        // (a place was pressed here in this song after what the session answers now: that one stands)
        if (_sought is { } sought && sought.Key == cur.Key && sought.Connection == Session.Connection)
        {
            if (moved) _sought = sought with { Held = s.Rev };
            (moved, want) = (false, step == FollowStep.Load ? sought.At : PositionHere);
        }
        else if (step is FollowStep.Load or FollowStep.Again) _seeksTold = _seeks; // (it was about the song before)
        if ((step == FollowStep.There || (endSaid && step != FollowStep.Wait)) && _pressed == true && !_pressIsSaid) _pressed = null; // (that the song before it ended said so)
        bool plays = _pressed ?? s.Playing;
        bool over = _stopped is not null && _pressed != true && Session.IsPlayOver; // (what plays now may be a play from before the music stopped here)
        switch (step)
        {
            case FollowStep.Wait: return;
            case FollowStep.Past: SayEnded(); return;
            case FollowStep.There:
                // the engine is there already (it went on by itself), maybe for long: where it is is told, not followed, unless
                // somebody sought in that song meanwhile (it begins at 0)
                _loadedSaid = false;
                if (moved && s.PositionMs > 0) break;
                if (!plays && Engine.State is EngineState.Playing or EngineState.Loading) { Engine.Pause(); SetState(PlayerState.Paused); }
                else SayState();
                RefreshPreload();
                return;
            case FollowStep.Load:
                _loadedSaid = false;
                LoadEntry(cur, plays && !over, want);
                if (over && _pressed is null) _ = PressAsync(false, late: true);
                return;
        }
        if (_fetching == cur.Key) return;
        if (_stopped is { } stopped)
        {
            var next = stopped.Follow(s.Playing, s.Rev, s.Play, asked: over);
            if (plays && (next == StoppedHere.Step.TryAgain || (step == FollowStep.Again && s.Playing && !over))) LoadEntry(cur, play: true, want, samePlay: step == FollowStep.Same);
            else if (next == StoppedHere.Step.SayPaused) SayHere("paused");
            else if (!s.Playing) { Position = want; PositionChanged?.Invoke(want); } // where it goes on from
            return;
        }
        switch (Engine.State)
        {
            case EngineState.Error: // what becomes of it is being found out (GiveUpAsync)
                if (moved) { Position = want; PositionChanged?.Invoke(want); }
                return;
            case EngineState.Stopped:
                // the song ended here: played again from the session's position when the session plays on (repeat one,
                // play after the end); near its end the session may not have heard of it yet (a server that numbers the plays
                // leaves no doubt: FollowStep.Wait)
                if (plays && (step == FollowStep.Again || !_follow.IsBehind || Duration <= 0 || want < Duration - 2)) { LoadEntry(cur, play: true, want); return; }
                if (!plays) { Position = want; SetState(PlayerState.Paused); PositionChanged?.Invoke(want); }
                return;
        }
        if (moved && Math.Abs(EnginePosition - want) > 1.5)
        {
            if (Engine.State == EngineState.Loading) { LoadAt(cur.TrackId, plays, want, samePlay: true); return; }
            if (IsLiveTranscodeUnseekable && Library.Track(cur.TrackId) is { } liveTrack)
            {
                SeekLiveTranscode(liveTrack, want, autoplay: plays);
                _sayPositionAt = Ticks + 500;
                return;
            }
            MoveTo(want);
            _sayPositionAt = Ticks + 500;
        }
        if (plays && Engine.State == EngineState.Paused) { Engine.Play(); SetState(PlayerState.Loading); }
        else if (!plays && Engine.State is EngineState.Playing or EngineState.Loading) { Listen(); Engine.Pause(); SetState(PlayerState.Paused); }
        else if (step == FollowStep.There) SayState();
        RefreshPreload();
    }

    /// <summary>Loads the session's current entry. A song this device has not read yet (an album added since) is asked for
    /// first, and nothing sounds meanwhile: the old song must not play on under its name.</summary>
    private void LoadEntry(SessionCurrent cur, bool play, double at, bool samePlay = false)
    {
        _follow.Restarted();
        if (Library.Track(cur.TrackId) is not null) { LoadAt(cur.TrackId, play, at, samePlay); return; }
        Listen();
        _heard.Moved();
        _loads++;
        Engine.Stop();
        _stopped = null;
        Position = at;
        SetState(play ? PlayerState.Loading : PlayerState.Paused);
        _ = FetchEntryAsync(cur);
    }

    private async Task FetchEntryAsync(SessionCurrent cur)
    {
        _fetching = cur.Key;
        int load = _loads;
        bool there = true;
        try { await AskForAsync(cur.TrackId); }
        catch (Exception ex) when (ex is ServerUnreachableException or SubsonicException or JsonException) { there = false; }
        if (_disposed || load != _loads) return;
        _fetching = null;
        if (!there) { ServerGone(); return; }
        TakeIn();
        if (_session is not { } s) return;
        bool plays = _pressed ?? s.Playing;
        if (Library.Track(cur.TrackId) is not null) LoadAt(cur.TrackId, plays, s.PositionAt(Session!.ServerNow) / 1000.0);
        else StopHere(plays ? StoppedHere.Report.Failed : StoppedHere.Report.Nothing, "这首歌已不在音乐库中。");
    }

    /// <summary>What the engine really did, for the session (the active device only): `loaded` first for a new entry. Nothing
    /// while the session is at a song the engine has left; and nothing is kept while the connection is down
    /// (<see cref="SessionIsBack"/>).</summary>
    private void SayHere(string evt)
    {
        if (Session is not { IsActiveHere: true, IsConnected: true } s || _follow.Key is not { } key || _follow.IsBehind) return;
        Listen();
        double pos = PositionHere;
        if (!_loadedSaid && evt != "failed")
        {
            _loadedSaid = true;
            var t = Library.Track(Engine.CurrentId ?? Queue.Current);
            // the library's length first: the engine's can lag behind a gapless change (it would hold every device's position)
            s.Report("loaded", key, pos, t is { Duration: > 0 } ? t.Duration : Engine.Duration,
                t is null ? null : new SessionNow(t.Title, t.Artist, t.Album, t.AlbumId, Library.Album(t.AlbumId)?.CoverArt ?? t.CoverArt));
        }
        s.Report(evt, key, pos, heard: HeardHere);
        _saidAt = Ticks;
    }

    /// <summary>Where the current song is. An engine that stopped at a song's end stays there, but the last song of the list
    /// waits at its start then.</summary>
    private double PositionHere => State == PlayerState.Error || Engine.State is EngineState.Stopped or EngineState.Error ? Position : EnginePosition;

    /// <summary>The session refused what this device said: a change made elsewhere had come before it. By now this device has
    /// followed that; what it does, and where it is, is said once more.</summary>
    internal void SayAgain() { _sayPositionAt = Ticks + 250; _sayAll = true; }

    /// <summary>Where this device is in the session's song (ms): at its end once the engine has gone on to the next.</summary>
    internal long PlaceIn(PlaybackSession s) => (long)((_follow.IsBehind && s.DurationMs > 0 ? s.DurationMs / 1000.0 : PositionHere) * 1000);

    /// <summary>The session's entry has ended here.</summary>
    private void SayEnded()
    {
        _endSaidOn = Session?.Connection ?? 0;
        if (Session is { } s && _follow.Key is { } key) s.Report("ended", key, _session is { DurationMs: > 0 } now ? now.DurationMs / 1000.0 : Position, heard: HeardHere);
    }

    private SessionHeard? HeardHere => ServerCounts ? _heard.Saying(_follow.Play) : null;

    /// <summary>What this device does now, for a session that may think otherwise. False: there is nothing to say.</summary>
    private bool SayState()
    {
        string? evt = _stopped is { } stopped ? stopped.Said switch
            {
                StoppedHere.Report.Paused => "paused",
                StoppedHere.Report.Failed when _session?.Playing == true => "failed",
                _ => null,
            }
            : Engine.State switch
            {
                EngineState.Playing => "playing",
                EngineState.Paused => "paused",
                EngineState.Loading when _session?.Playing == false => "playing", // play was pressed here; the data is on its way
                // the last song waits to be played again: from another place, if it was sought here
                EngineState.Stopped when _session is { Playing: false } now && Math.Abs(Position * 1000 - now.PositionMs) > 500 => "position",
                _ => null,
            };
        if (evt is not null) SayHere(evt);
        return evt is not null;
    }

    /// <summary>The connection to the session is there (again): what happened here meanwhile is told, once and as it is now.
    /// <paramref name="says"/> false: what this device does is told otherwise.</summary>
    internal void SessionIsBack(bool says = true)
    {
        if (_disposed || Session is not { } s) return;
        if (s.IsActiveHere && says) { if (_follow.IsBehind) SayEnded(); else SayState(); SettlePress(s.Session); }
        TellHeard();
        if (s.ServerCan("marks")) { _marks.From(s.ServerTimeOf(_readAt)); LookForMarks(); }
    }

    /// <summary>The connection to the session is gone: what follows is what this device's copy of the queue says.</summary>
    internal void SessionIsAway()
    {
        if (_disposed) return;
        if (_follow.IsBehind && Engine.State == EngineState.Stopped && !Elsewhere) Stop(); // the song has ended, and nobody says what follows
        RefreshPreload();
    }

    /// <summary>The engine has that entry of the session loaded, or had it last.</summary>
    internal bool HasLoaded(string? key) => key is not null && key == _follow.Key;

    /// <summary>What this device says when it reconnects: it plays on, at the entry the session still has (its end, when the
    /// engine has gone on to the next by itself). Called on the connection's thread.</summary>
    internal SessionResume? StillPlays(PlaybackSession s)
    {
        if (_follow.Key is not { } key || (Engine.CurrentId is null && _stopped is null && _fetching is null && !_follow.IsBehind)) return null;
        // (one that broke off a moment ago and is about to be tried again plays, too: GiveUpAsync; and one that is being asked for)
        bool plays = Engine.State is EngineState.Playing or EngineState.Loading || (IsActive && (Engine.State == EngineState.Error || _fetching is not null));
        return new SessionResume(s.Rev, plays, PlaceIn(s), key);
    }

    // ---------------------------------------------------------------- likes and playlists
    // likes wanted but not yet sent, and the songs whose like is on its way to the server
    private readonly Dictionary<string, bool> _likeWanted = [];
    private readonly HashSet<string> _likeSending = [];

    /// <summary>
    /// Likes or unlikes a song. The heart changes at once and the server is told after. One request per song is on its way
    /// at a time and the last wish is sent last (liking and unliking quickly could otherwise reach the server the other way
    /// round); if the server refuses or cannot be reached, the heart shows what the server has.
    /// </summary>
    public async Task SetLikedAsync(string trackId, bool liked)
    {
        if (Library.Track(trackId) is not { } t || t.Liked == liked) return;
        var before = t.StarredAt;
        void Show(bool on, DateTimeOffset? at) { t.Liked = on; t.StarredAt = at; TrackChanged?.Invoke(t); RebuildSpecialPlaylists(); }
        Show(liked, liked ? Now : null);
        _likeWanted[trackId] = liked;
        if (!_likeSending.Add(trackId)) return; // the request on its way sends this wish after it
        bool server = !liked; // what the server has
        try
        {
            await _marks.OwnAsync(trackId, async () =>
            {
                while (_likeWanted[trackId] is var want && want != server)
                {
                    await Client.SetStarredAsync(trackId, want);
                    server = want;
                }
            });
        }
        catch
        {
            if (Library.Track(trackId) is { } now && now.Liked != server) { t = now; Show(server, server ? before ?? Now : null); }
            throw;
        }
        finally { _likeSending.Remove(trackId); _likeWanted.Remove(trackId); }
    }

    /// <summary>The name a new playlist gets (rule L5).</summary>
    public string NewPlaylistName => $"我的歌单 #{Playlists.Count(x => x.Kind == PlaylistKind.User) + 1}";

    /// <summary>The server has a web page to make smart playlists and change their rules (docs/protocol/smart-playlists.md).</summary>
    public bool HasSmartEditor => Client.Extensions.Contains("sonusSmartPlaylists");

    /// <summary>A playlist the user may change; <paramref name="songs"/>: its songs, which the rules of a smart one decide.</summary>
    private Playlist Own(string id, bool songs = true)
    {
        if (Playlist(id) is not { } p) throw new InvalidOperationException("找不到这个歌单。");
        if (songs ? p.IsEditable : p.CanBeRenamed) return p;
        throw new InvalidOperationException(p.IsSmart && p.IsMine ? "智能歌单的歌由规则决定，不能手动增减。" : p.IsMine ? "这个歌单跟着服务器上的文件走，只能播放，不能修改。" : "这是别人的歌单，只能播放，不能修改。");
    }

    public async Task<Playlist> CreatePlaylistAsync(string name, IReadOnlyList<string> trackIds)
    {
        string? id = await Client.CreatePlaylistAsync(name, trackIds);
        if (id is not null) _playlistChanges[id] = ++_changes;
        await ReadPlaylistsAsync();
        return (id is not null ? Playlist(id) : Playlists.Where(p => p.Kind == PlaylistKind.User && p.Name == name).MaxBy(p => p.Changed)) ?? throw new InvalidOperationException("歌单已创建，但没能读回来。");
    }

    public async Task RenamePlaylistAsync(string id, string name)
    {
        Own(id, songs: false);
        await Client.UpdatePlaylistAsync(id, name: name);
        Show(id, name: name);
    }

    public async Task DeletePlaylistAsync(string id)
    {
        Own(id, songs: false);
        await Client.DeletePlaylistAsync(id);
        Playlists.RemoveAll(p => p.Id == id);
        Show(id);
    }

    public async Task AddToPlaylistAsync(string id, IReadOnlyList<string> trackIds)
    {
        if (id == "liked") { foreach (var t in trackIds) await SetLikedAsync(t, true); return; }
        Own(id);
        await InTurnAsync(id, async () =>
        {
            await Client.UpdatePlaylistAsync(id, add: trackIds);
            List<string> now;
            try { now = await SongsOfAsync(id); } // as the server has it: another device may have changed it, too
            catch (Exception ex) when (ex is ServerUnreachableException or SubsonicException or JsonException) { now = [.. Playlist(id)?.Entries ?? [], .. trackIds]; }
            Show(id, now);
        });
    }

    /// <summary>Takes one song out of a playlist: the one at <paramref name="index"/> of <paramref name="shown"/> (the songs
    /// as the person sees them; null: as they are known here), not another copy of it. Returns what takes it back: the song at
    /// its place again, whatever has changed since.</summary>
    public async Task<Func<Task>> RemoveFromPlaylistAsync(string id, int index, string trackId, IReadOnlyList<string>? shown = null)
    {
        if (id == "liked") { await SetLikedAsync(trackId, false); return () => SetLikedAsync(trackId, true); }
        shown ??= Own(id).Entries;
        List<string> left = [];
        int at = -1;
        await ChangePlaylistAsync(id, async now =>
        {
            at = PlaylistPlaces.Of(shown, now, index);
            if (at < 0 || now[at] != trackId) return null;
            await Client.UpdatePlaylistAsync(id, removeIndexes: [at]);
            left = [.. now[..at], .. now[(at + 1)..]];
            return left;
        });
        return () => ChangePlaylistAsync(id, now => RewriteAsync(id, PlaylistPlaces.PutBack(left, now, at, trackId)));
    }

    /// <summary>A playlist's songs in another order: the one at <paramref name="from"/> of <paramref name="shown"/> now sits
    /// before the one at <paramref name="before"/> (null: at the end).</summary>
    public Task MoveInPlaylistAsync(string id, int from, int? before, IReadOnlyList<string>? shown = null)
    {
        shown ??= Own(id).Entries;
        return ChangePlaylistAsync(id, async now => PlaylistPlaces.Moved(shown, now, from, before) is { } moved ? await RewriteAsync(id, moved) : null);
    }

    private async Task<List<string>?> RewriteAsync(string id, List<string> songs) { await Client.OverwritePlaylistAsync(id, songs); return songs; }

    private async Task<List<string>> SongsOfAsync(string id)
    {
        var songs = await Client.PlaylistSongsAsync(id, Remember);
        MergeUnknown();
        return songs;
    }

    /// <summary>A change that goes by places: made to the playlist as the server has it now, since another device may have
    /// changed it. <paramref name="change"/> makes it and returns the songs after it; null: the song it is about is gone.</summary>
    private Task ChangePlaylistAsync(string id, Func<List<string>, Task<List<string>?>> change) => InTurnAsync(id, async () =>
    {
        Own(id);
        var now = await SongsOfAsync(id);
        List<string>? changed = null;
        try { changed = await change(now); }
        finally { if (changed is not null || Playlist(id)?.Entries.SequenceEqual(now) == false) Show(id, changed ?? now); }
        if (changed is null) throw new InvalidOperationException("这个歌单刚刚在别处改过，现在显示的是新的。请再试一次。");
    });

    private readonly Dictionary<string, Task> _playlistTurns = []; // playlist → the end of its last change under way

    /// <summary>One change of a playlist after the other: each begins with the songs the one before left.</summary>
    private async Task InTurnAsync(string id, Func<Task> change)
    {
        var before = _playlistTurns.GetValueOrDefault(id);
        var done = new TaskCompletionSource();
        _playlistTurns[id] = done.Task;
        try
        {
            if (before is not null) await before;
            await change();
        }
        finally
        {
            if (_playlistTurns[id] == done.Task) _playlistTurns.Remove(id);
            done.SetResult();
        }
    }

    private readonly Dictionary<string, int> _playlistChanges = []; // playlist → the number of its last change here
    private int _changes;

    /// <summary>A playlist was changed here (its songs, its name, or it is gone): it shows as it is now.</summary>
    private void Show(string id, List<string>? entries = null, string? name = null)
    {
        _playlistChanges[id] = ++_changes;
        if (Playlist(id) is { } p) { p.Entries = entries ?? p.Entries; p.Name = name ?? p.Name; p.Changed = Now; }
        PlaylistsChanged?.Invoke();
    }

    /// <summary>Reads the playlists from the server. What was changed here meanwhile is newer than what it answers.</summary>
    private async Task ReadPlaylistsAsync()
    {
        int began = _changes;
        bool Newer(string id) => _playlistChanges.GetValueOrDefault(id) > began;
        var server = await Client.GetPlaylistsAsync(Remember);
        MergeUnknown();
        Playlists = [LikedPlaylist(), LibraryPlaylist(), .. server.Select(p => Newer(p.Id) ? Playlist(p.Id) : p).OfType<Playlist>(),
            .. Playlists.Where(p => Newer(p.Id) && server.TrueForAll(x => x.Id != p.Id))];
        PlaylistsChanged?.Invoke();
    }

    // ---------------------------------------------------------------- searching and reading
    public async Task<SearchResult> SearchAsync(string query)
    {
        var r = await Client.SearchAsync(query);
        return new SearchResult(r.Tracks.Where(id => Library.Track(id) is not null).ToList(), r.Albums.Where(id => Library.Album(id)?.TrackIds.Count > 0).ToList(),
            r.Artists.Where(id => Library.Artist(id) is not null).ToList());
    }

    public IEnumerable<Playlist> SearchPlaylists(string query) => Playlists.Where(p => p.Name.Contains(query, StringComparison.CurrentCultureIgnoreCase));

    public Task<IReadOnlyList<LyricLine>?> LyricsAsync(Track t) => Client.LyricsAsync(t);

    public Task<ArtistInfo?> ArtistInfoAsync(string artistId) => Client.ArtistInfoAsync(artistId);

    public string? CoverUrl(string? albumId, int size = 300) => (Library.Album(albumId)?.CoverArt) is { } art ? Client.CoverUrl(art, size) : null;

    /// <summary>Runs a request whose failure only needs logging (now playing, saving the queue).</summary>
    private static async Task Quietly(Func<Task> request)
    {
        try { await request(); }
        catch (Exception ex) when (ex is ServerUnreachableException or SubsonicException or JsonException) { Log.Write($"background request: {ex.Message}"); }
    }

    public void RaiseToast(ToastMessage message) => Toast?.Invoke(message);
}
