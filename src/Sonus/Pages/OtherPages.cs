using Sonus.Controls;
using Sonus.Core;
using Sonus.Playback;
using Sonus.Services;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Sonus.Pages;

/// <summary>Search. Empty: one tile per genre. With words: the top result, songs, then artists, albums and playlists.</summary>
public sealed class SearchPage : View
{
    private readonly string _query;
    public override string Title => _query.Length > 0 ? $"搜索：{_query}" : "搜索";

    public SearchPage(MusicService music, IShell shell, string query) : base(music, shell)
    {
        _query = query.Trim();
        if (_query.Length == 0)
        {
            Browse(Scaffold().Body);
            return;
        }
        // the results are the head of a list of songs, which fills when "歌曲" is chosen (up to 200: only those in view are built)
        var (head, listTint) = ListScaffold();
        var status = Ui.Text("正在搜索…", "MutedOnPageStyle");
        head.Children.Add(status);
        var songs = new TrackList(music, shell, "search", _query, [], covers: true, label: "歌曲");
        ShowList(songs, head, listTint);
        _ = Results(head, status, songs);
    }

    private void Browse(StackPanel body)
    {
        var heading = Ui.Text("浏览全部", "PageTitleStyle");
        AutomationProperties.SetHeadingLevel(heading, AutomationHeadingLevel.Level1);
        body.Children.Add(heading);
        body.Children.Add(Ui.Row(8, Ui.Icon(Glyphs.Info, 14, Ui.Brush("MutedOnWindowBrush")), Ui.Text("在音乐库中搜索标题、艺人和专辑。", "MutedOnPageStyle")));
        var genres = Music.Library.Albums.GroupBy(a => a.Genre).OrderByDescending(g => g.Count()).ToList();
        var tiles = Ui.Repeater<IGrouping<string, Album>>(
            new UniformGridLayout { MinItemWidth = 188, MinItemHeight = 108, MinColumnSpacing = 12, MinRowSpacing = 12, ItemsStretch = UniformGridLayoutItemsStretch.Fill },
            g =>
            {
                var tile = new Button
                {
                    HorizontalAlignment = HorizontalAlignment.Stretch, VerticalAlignment = VerticalAlignment.Stretch,
                    HorizontalContentAlignment = HorizontalAlignment.Stretch, VerticalContentAlignment = VerticalAlignment.Stretch,
                    CornerRadius = new CornerRadius(SonusValues.Corner.Panel), Padding = new Thickness(14), BorderThickness = new Thickness(0),
                    Background = new SolidColorBrush(Ui.ToColor(ColourFor(g.Key).Darker(0.2))),
                };
                var grid = new Grid();
                // white in both themes: the tile has its cover's colour; large, which 3 : 1 is enough for
                var name = Ui.Text(g.Key, size: SonusValues.FontSize.Section, foreground: new SolidColorBrush(Microsoft.UI.Colors.White), bold: true);
                name.HorizontalAlignment = HorizontalAlignment.Left; name.VerticalAlignment = VerticalAlignment.Top;
                var art = new Artwork(64, false, Glyphs.Album) { Url = Music.CoverUrl(g.First().Id, 128), HorizontalAlignment = HorizontalAlignment.Right, VerticalAlignment = VerticalAlignment.Bottom, Margin = new Thickness(0, 0, -22, -24) };
                art.CenterPoint = new System.Numerics.Vector3(32, 32, 0);
                art.Rotation = 25;
                if (Motion.Enabled)
                {
                    art.RotationTransition = new ScalarTransition { Duration = Motion.Control };
                    art.ScaleTransition = new Vector3Transition { Duration = Motion.Control };
                    tile.PointerEntered += (_, _) => { art.Rotation = 20; art.Scale = new System.Numerics.Vector3(1.04f, 1.04f, 1); };
                    tile.PointerExited += (_, _) => { art.Rotation = 25; art.Scale = System.Numerics.Vector3.One; };
                }
                grid.Children.Add(art); grid.Children.Add(name);
                tile.Content = grid;
                AutomationProperties.SetName(tile, g.Key);
                tile.Click += (_, _) => Shell.Navigate($"genre:{g.Key}");
                _ = Recolor(tile, g.First().Id);
                return tile;
            }, stagger: true);
        tiles.ItemsSource = genres;
        AutomationProperties.SetName(tiles, "按流派浏览");
        body.Children.Add(tiles);
    }

    private static Rgb ColourFor(string key)
    {
        uint h = 2166136261; foreach (char c in key) { h ^= c; h *= 16777619; }
        return new((byte)(60 + h % 120), (byte)(50 + (h >> 8) % 110), (byte)(60 + (h >> 16) % 120));
    }

    private async Task Recolor(Button tile, string albumId)
    {
        if (await ArtworkColor.GetAsync(Music.CoverUrl(albumId, 64)) is { } c) tile.Background = new SolidColorBrush(Ui.ToColor(c.Darker(0.15)));
    }

    private async Task Results(StackPanel body, TextBlock status, TrackList songList)
    {
        SearchResult r;
        try { r = await Music.SearchAsync(_query); }
        catch (Exception ex) when (ex is ServerUnreachableException or SubsonicException) { status.Text = ex.Message; return; }
        catch (System.Text.Json.JsonException) { status.Text = "搜索失败：服务器的回应无法识别。"; return; } // not "nothing found" (rule L4)
        var playlists = Music.SearchPlaylists(_query).Select(p => p.Id).ToList();
        if (r.Count + playlists.Count == 0)
        {
            status.Text = "";
            body.Children.Add(Ui.Column(6, Ui.Text($"没有找到“{_query}”", "SectionTitleStyle"), Ui.Text("换个关键词，或检查拼写。", "MutedOnPageStyle")));
            return;
        }
        status.Text = $"找到 {r.Count + playlists.Count} 项";
        var options = new List<(string, string)>();
        if (r.Tracks.Count > 0) options.Add(("track", "歌曲"));
        if (r.Artists.Count > 0) options.Add(("artist", "艺人"));
        if (r.Albums.Count > 0) options.Add(("album", "专辑"));
        if (playlists.Count > 0) options.Add(("playlist", "歌单"));
        var chips = new Chips("搜索结果", options);
        body.Children.Add(chips);
        var host = new StackPanel { Spacing = 28 };
        body.Children.Add(host);
        void Render(string? kind, bool animate)
        {
            host.Children.Clear();
            songList.SetIds(kind == "track" ? r.Tracks : []);
            if (kind is null)
            {
                var top = new Grid { ColumnSpacing = 24 };
                top.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(2, GridUnitType.Star), MaxWidth = 460 });
                top.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(3, GridUnitType.Star) });
                var best = r.Best(playlists);
                if (best is not null) top.Children.Add(TopResult(best, r.Tracks));
                if (r.Tracks.Count > 0)
                {
                    var songs = Ui.Column(8, Ui.Text("歌曲", "SectionTitleStyle"), new TrackList(Music, Shell, "search", _query, r.Tracks.Take(4).ToList(), showAlbum: false, covers: true, contextIds: () => r.Tracks, label: "歌曲", header: false));
                    Grid.SetColumn(songs, best is null ? 0 : 1);
                    if (best is null) Grid.SetColumnSpan(songs, 2);
                    top.Children.Add(songs);
                }
                host.Children.Add(top);
                host.Children.Add(Cards.Shelf(Music, Shell, "艺人", r.Artists.Select(id => new CardRef("artist", id)).ToList()));
                host.Children.Add(Cards.Shelf(Music, Shell, "专辑", r.Albums.Select(id => new CardRef("album", id)).ToList()));
                host.Children.Add(Cards.Shelf(Music, Shell, "歌单", playlists.Select(id => new CardRef("playlist", id)).ToList()));
            }
            else if (kind != "track") host.Children.Add(Cards.Grid(Music, Shell, (kind == "artist" ? r.Artists : kind == "album" ? r.Albums : playlists).Select(id => new CardRef(kind, id))));
            if (animate && kind != "track") Motion.Enter(host, rise: 14, move: TimeSpan.FromMilliseconds(240));
        }
        chips.Changed += kind => Render(kind, animate: true);
        Render(null, animate: false);
    }

    private FrameworkElement TopResult(CardRef best, IReadOnlyList<string> songs)
    {
        var song = best.Type == "track" ? Music.Library.Track(best.Id) : null;
        var (title, subtitle, cover, circle, glyph) = Cards.Describe(Music, best);
        var card = new Grid { Background = Ui.Brush("HoverBrush"), CornerRadius = new CornerRadius(SonusValues.Corner.Panel), Padding = new Thickness(20), MinHeight = 220 };
        Motion.BrushFade(card);
        card.PointerEntered += (_, _) => card.Background = Ui.Brush("SurfaceHoverBrush");
        card.PointerExited += (_, _) => card.Background = Ui.Brush("HoverBrush");
        var art = new Artwork(96, circle, glyph, SonusValues.Corner.Panel) { Url = cover, HorizontalAlignment = HorizontalAlignment.Left, Shadow = new ThemeShadow(), Translation = new System.Numerics.Vector3(0, 0, 16) };
        if (best.Type == "playlist") Cards.Decorate(art, Music.Playlist(best.Id));
        var name = Ui.Link(title, () => Shell.Navigate(song is null ? Cards.RouteOf(best) : $"album:{song.AlbumId}"), 28, Ui.Brush("TextPrimaryBrush"), bold: true);
        var kind = best.Type switch { "artist" => "艺人", "album" => $"专辑 · {Music.Library.Album(best.Id)?.Artist}", "track" => $"歌曲 · {song?.Artist}", _ => "歌单" };
        card.Children.Add(Ui.Column(12, art, name, Ui.Text(kind, "MutedOnPageStyle")));
        // a song plays among the results, as in the list beside it
        bool Current() => song is null ? Music.IsContext(best.Type, best.Id) : Music.IsContext("search", _query) && Music.Queue.Current == song.Id;
        var play = Ui.PlayButton($"播放 {title}", (_, _) =>
        {
            if (song is null) Music.TogglePlayContext(best.Type, best.Id);
            else if (Current()) Music.TogglePlay();
            else Music.PlayContext("search", _query, song.Id, ids: songs, index: 0);
        }, 48);
        play.HorizontalAlignment = HorizontalAlignment.Right; play.VerticalAlignment = VerticalAlignment.Bottom;
        card.Children.Add(play);
        void Sync() => Ui.SetPlaying(play, Music.IsActive && Current(), title);
        Sync();
        On(() => Music.PlayerChanged += Sync, () => Music.PlayerChanged -= Sync);
        return Ui.Column(8, Ui.Text("最佳结果", "SectionTitleStyle"), card);
    }
}

/// <summary>"显示全部" of a home shelf, or a genre (its albums and songs).</summary>
public sealed class CollectionPage : View
{
    private readonly string _title;
    public override string Title => _title;

    public CollectionPage(MusicService music, IShell shell, string kind, string id) : base(music, shell)
    {
        if (kind == "genre")
        {
            var (head, genreTint) = ListScaffold();
            _title = id;
            var albums = music.Library.Albums.Where(a => a.Genre == id).ToList();
            TintFrom(genreTint, albums.FirstOrDefault()?.Id);
            var ids = music.Library.Tracks.Where(t => t.Genre == id).OrderByDescending(t => t.PlayCount).Select(t => t.Id).ToList();
            head.Children.Add(Hero.Build("流派", id, [Hero.Fact($"{albums.Count} 张专辑"), Hero.Fact(Formats.Songs(ids.Count))], null));
            head.Children.Add(Hero.Actions(music, "genre", id, id, null, sync => On(() => music.PlayerChanged += sync, () => music.PlayerChanged -= sync)));
            head.Children.Add(Cards.Shelf(music, shell, "专辑", albums.Select(a => new CardRef("album", a.Id)).ToList(), limit: 50));
            head.Children.Add(Ui.Text("歌曲", "SectionTitleStyle"));
            ShowList(new TrackList(music, shell, "genre", id, ids, covers: true, label: $"{id} 的歌曲"), head, genreTint);
            return;
        }
        var (_, body, tint) = Scaffold();
        var col = HomeShelves.From(music.Library, music.Playlists);
        (string title, IReadOnlyList<CardRef> refs) = id switch
        {
            "recent" => ("最近播放", col.Recent), "playlists" => ("你的歌单", col.Playlists), "artists" => ("你常听的艺人", col.TopArtists),
            "hires" => ("高解析度收藏", col.HiRes), "added" => ("最近添加", col.Added), _ => ("很久没听了", col.Forgotten),
        };
        _title = title;
        TintFrom(tint, refs.FirstOrDefault(r => r.Type == "album")?.Id);
        var heading = Ui.Text(title, "PageTitleStyle");
        AutomationProperties.SetHeadingLevel(heading, AutomationHeadingLevel.Level1);
        body.Children.Add(heading);
        body.Children.Add(Cards.Grid(music, shell, refs));
    }
}

/// <summary>The playing song's lyrics, large; the current line lit and kept in view (not for 5 s after the person scrolled);
/// click a line to go there. Lyrics without times are all lit, to be read.</summary>
public sealed class LyricsPage : View
{
    public override string Title => "歌词";
    private readonly StackPanel _head = new() { Spacing = 2, Margin = new Thickness(0, 0, 0, 12) };
    private readonly StackPanel _lines = new() { Spacing = 14 };
    private readonly ScrollViewer _scroller;
    private LyricsFollower? _lyrics;
    private string? _for;
    private int _loads;

    public LyricsPage(MusicService music, IShell shell) : base(music, shell)
    {
        var (scroller, body, tint) = Scaffold(48);
        _scroller = scroller;
        Ui.OnScrolledByHand(scroller, () => _lyrics?.Scrolled());
        tint.Height = 2000;
        TintFrom(tint, music.Current?.AlbumId);
        body.Children.Add(_head);
        body.Children.Add(_lines);
        On(() => music.PlayerChanged += Reload, () => music.PlayerChanged -= Reload);
        On(() => music.PositionChanged += Follow, () => music.PositionChanged -= Follow);
        Reload();
    }

    private async void Reload()
    {
        var t = Music.Current;
        if (t?.Id == _for) return;
        _for = t?.Id; _lyrics = null;
        int load = ++_loads;
        _head.Children.Clear();
        _lines.Children.Clear();
        if (t is null) { _head.Visibility = Visibility.Collapsed; _lines.Children.Add(Ui.Text("没有正在播放的歌曲", "PageTitleStyle")); return; }
        // song title and artist at the top (foobar2k's .f2k-lyrics-head), so the page still names what plays when the right panel is closed
        var songTitle = Ui.Link(t.Title, () => Shell.Navigate($"album:{t.AlbumId}"), 22, Ui.Brush("TextPrimaryBrush"), bold: true);
        if (songTitle.Content is TextBlock tb) tb.FontFamily = (FontFamily)Application.Current.Resources["AppDisplayFont"];
        var artist = Ui.Link(t.Artist, () => Shell.Navigate($"artist:{t.ArtistId}"), 14, Ui.Brush("TextPrimaryBrush"), reach: Ui.Reach.Down); // (the tint is strongest here: secondary text would be too pale on it in the dark theme)
        _head.Children.Add(songTitle);
        _head.Children.Add(artist);
        _head.Visibility = Visibility.Visible;
        IReadOnlyList<LyricLine>? lyrics = null;
        bool failed = false;
        try { lyrics = await Music.LyricsAsync(t); } catch (Exception ex) { Log.Write($"lyrics: {ex.Message}"); failed = true; }
        if (load != _loads) return;
        if (failed) // not "no lyrics" (rule L4)
        {
            var retry = Ui.PillButton("重试");
            retry.Click += (_, _) => { _for = null; Reload(); };
            _lines.Children.Add(Ui.Text("歌词未能载入", "PageTitleStyle"));
            _lines.Children.Add(retry);
            return;
        }
        if (lyrics is not { Count: > 0 }) { _lines.Children.Add(Ui.Text("这首歌没有歌词", "PageTitleStyle")); return; }
        _lyrics = new LyricsFollower(lyrics);
        if (!_lyrics.IsTimed)
        {
            foreach (var l in lyrics)
                _lines.Children.Add(new TextBlock { Text = l.Text.Length > 0 ? l.Text : " ", FontSize = SonusValues.FontSize.Lyrics, FontWeight = Microsoft.UI.Text.FontWeights.Bold, TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true, FontFamily = (FontFamily)Application.Current.Resources["AppDisplayFont"], Foreground = Ui.Brush("TextPrimaryBrush") });
            Motion.Enter(_lines, rise: 12, move: Motion.Push);
            return;
        }
        foreach (var l in lyrics)
        {
            var line = new Button
            {
                Content = new TextBlock { Text = l.Text.Length > 0 ? l.Text : "♪", FontSize = SonusValues.FontSize.Lyrics, FontWeight = Microsoft.UI.Text.FontWeights.Bold, TextWrapping = TextWrapping.Wrap, FontFamily = (FontFamily)Application.Current.Resources["AppDisplayFont"] },
                Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent), BorderThickness = new Thickness(0), Padding = new Thickness(0), Foreground = Ui.Brush("TextPrimaryBrush"),
                Opacity = Unlit,
            };
            // a line is lit by its opacity (the change fades); under the pointer it brightens instead of getting a box
            foreach (var key in new[] { "ButtonBackgroundPointerOver", "ButtonBackgroundPressed" }) line.Resources[key] = new SolidColorBrush(Microsoft.UI.Colors.Transparent);
            foreach (var key in new[] { "ButtonForegroundPointerOver", "ButtonForegroundPressed" }) line.Resources[key] = Ui.Brush("TextPrimaryBrush");
            Motion.OpacityFade(line);
            Motion.ScaleFade(line);
            line.Scale = new System.Numerics.Vector3(Behind, Behind, 1);
            line.SizeChanged += (_, e) => line.CenterPoint = new System.Numerics.Vector3(0, (float)e.NewSize.Height / 2, 0); // from its start
            int index = _lines.Children.Count;
            line.PointerEntered += (_, _) => line.Opacity = Math.Max(line.Opacity, 0.85);
            line.PointerExited += (_, _) => line.Opacity = OpacityOf(index);
            AutomationProperties.SetName(line, l.Text.Length > 0 ? l.Text : "间奏");
            if (l.Time is { } time) line.Click += (_, _) => { _lyrics?.Chosen(); Music.Seek(time); };
            _lines.Children.Add(line);
        }
        Motion.Enter(_lines, rise: 12, move: Motion.Push);
        Follow(Music.Position);
    }

    private const double Unlit = 0.66;  // the lines that are not sung, as in the web client: large text, which 3 : 1 is enough for
    private const float Behind = 0.94f; // their size: the sung one comes forward

    private double OpacityOf(int line) => line == _lyrics?.Line ? 1 : Unlit;

    private void Follow(double position)
    {
        if (_lyrics is not { IsTimed: true } lyrics) return;
        var (lit, bring) = lyrics.At(position);
        int at = lyrics.Line;
        if (lit)
            for (int i = 0; i < _lines.Children.Count; i++)
                if (_lines.Children[i] is Button b) { b.Opacity = OpacityOf(i); float s = i == at ? 1 : Behind; b.Scale = new System.Numerics.Vector3(s, s, 1); }
        if (bring && _lines.Children[at] is FrameworkElement el)
        {
            _scroller.UpdateLayout();
            var p = el.TransformToVisual(_scroller).TransformPoint(new Windows.Foundation.Point(0, 0));
            _scroller.ChangeView(null, Math.Max(0, _scroller.VerticalOffset + p.Y - _scroller.ViewportHeight / 3), null, disableAnimation: !Motion.Enabled);
        }
    }
}

/// <summary>Settings: playback, the output device, the account, keyboard shortcuts, about.</summary>
public sealed class SettingsPage : View
{
    public override string Title => "设置";

    public SettingsPage(MusicService music, IShell shell, Func<Task> signOut) : base(music, shell)
    {
        var (_, body, _) = Scaffold();
        body.MaxWidth = 820; body.HorizontalAlignment = HorizontalAlignment.Left;
        var heading = Ui.Text("设置", "PageTitleStyle");
        AutomationProperties.SetHeadingLevel(heading, AutomationHeadingLevel.Level1);
        body.Children.Add(heading);

        StackPanel Section(string title, string? intro = null)
        {
            var s = new StackPanel { Spacing = 12, Padding = new Thickness(20), CornerRadius = new CornerRadius(SonusValues.Corner.Panel), Background = Ui.Brush("RaisedBrush") };
            var h = Ui.Text(title, "SectionTitleStyle"); h.FontSize = 18;
            AutomationProperties.SetHeadingLevel(h, AutomationHeadingLevel.Level2);
            s.Children.Add(h);
            if (intro is not null) { var i = Ui.Text(intro, "MutedTextStyle"); i.TextWrapping = TextWrapping.Wrap; s.Children.Add(i); }
            body.Children.Add(s);
            return s;
        }

        // WinUI's RadioButtons fills column-first and gives each item a wide MinWidth, which wrapped "90%" under "80%"
        // while "100% / 110% / 125%" stayed on row 1. Row-major grids / rows keep options in natural reading order.
        bool syncingPlay = false;
        var orderButtons = new Dictionary<PlaybackOrder, RadioButton>();
        var orderGrid = new Grid { ColumnSpacing = 16, RowSpacing = 4 };
        for (int c = 0; c < 4; c++) orderGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var orders = Formats.Orders;
        for (int r = 0; r < (orders.Count + 3) / 4; r++) orderGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        for (int i = 0; i < orders.Count; i++)
        {
            var o = orders[i];
            var rb = new RadioButton { Content = Formats.Order(o), GroupName = "PlaybackOrder", MinWidth = 0, IsChecked = o == music.Queue.Order };
            rb.Checked += (_, _) => { if (!syncingPlay && o != music.Queue.Order) music.SetOrder(o); };
            Grid.SetRow(rb, i / 4); Grid.SetColumn(rb, i % 4);
            orderGrid.Children.Add(rb);
            orderButtons[o] = rb;
        }
        var orderBox = Ui.Column(6, Ui.Text("播放顺序", size: 14, foreground: Ui.Brush("TextPrimaryBrush")), orderGrid);
        AutomationProperties.SetName(orderBox, "播放顺序");
        var play = Section("播放");
        play.Children.Add(orderBox);
        var stop = new ToggleSwitch { Header = "播完当前歌曲后停止", IsOn = music.Queue.StopAfterCurrent };
        stop.Toggled += (_, _) => music.SetStopAfterCurrent(stop.IsOn);
        play.Children.Add(stop);
        void SyncPlay()
        {
            syncingPlay = true;
            if (orderButtons.TryGetValue(music.Queue.Order, out var rb)) rb.IsChecked = true;
            stop.IsOn = music.Queue.StopAfterCurrent;
            syncingPlay = false;
        }
        On(() => music.PlayerChanged += SyncPlay, () => music.PlayerChanged -= SyncPlay);

        var quality = Section("音质与音量", "支持播放库的服务器按所选档位串流；两项均选“无损”即为强制无损。选“自动”时，如果缓冲太慢，下一首会降一档（Wi-Fi 下最多三档，移动网络下最多一档），顺畅以后再升回来；手动选定的档位不会变。");
        bool syncingQuality = false;
        var qualityOptions = new[]
        {
            (Core.Audio.AudioQuality.Auto, "自动"),
            (Core.Audio.AudioQuality.Normal, "普通"),
            (Core.Audio.AudioQuality.High, "高"),
            (Core.Audio.AudioQuality.VeryHigh, "极高"),
            (Core.Audio.AudioQuality.Lossless, "无损"),
        };
        var wifiButtons = new Dictionary<Core.Audio.AudioQuality, RadioButton>();
        var wifiRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 20 };
        foreach (var (q, label) in qualityOptions)
        {
            var rb = new RadioButton { Content = label, GroupName = "WifiQuality", MinWidth = 0, IsChecked = q == music.WifiQuality };
            AutomationProperties.SetName(rb, $"Wi-Fi 音质：{label}");
            rb.Checked += (_, _) => { if (!syncingQuality && q != music.WifiQuality) music.SetWifiQuality(q); };
            wifiRow.Children.Add(rb);
            wifiButtons[q] = rb;
        }
        var wifiBox = Ui.Column(6, Ui.Text("Wi-Fi 下的音质", size: 14, foreground: Ui.Brush("TextPrimaryBrush")), wifiRow);
        AutomationProperties.SetName(wifiBox, "Wi-Fi 下的音质");
        quality.Children.Add(wifiBox);

        var cellButtons = new Dictionary<Core.Audio.AudioQuality, RadioButton>();
        var cellRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 20 };
        foreach (var (q, label) in qualityOptions)
        {
            var rb = new RadioButton { Content = label, GroupName = "CellularQuality", MinWidth = 0, IsChecked = q == music.CellularQuality };
            AutomationProperties.SetName(rb, $"移动网络音质：{label}");
            rb.Checked += (_, _) => { if (!syncingQuality && q != music.CellularQuality) music.SetCellularQuality(q); };
            cellRow.Children.Add(rb);
            cellButtons[q] = rb;
        }
        var cellBox = Ui.Column(6, Ui.Text("移动网络下的音质", size: 14, foreground: Ui.Brush("TextPrimaryBrush")), cellRow);
        AutomationProperties.SetName(cellBox, "移动网络下的音质");
        quality.Children.Add(cellBox);
        var qualityNote = Ui.Text("自动：Wi-Fi 下默认无损，移动网络（含计费网络）下默认高（Opus 160）。极高为 Opus 256，高为 Opus 160，普通为 Opus 96；无损保留原采样率，切网络后下一首生效。", "MutedTextStyle");
        qualityNote.TextWrapping = TextWrapping.Wrap;
        quality.Children.Add(qualityNote);

        var loudLevelButtons = new Dictionary<Core.Audio.LoudnessLevel, RadioButton>();
        var loudLevelRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 20 };
        foreach (var (lvl, label) in new[]
        {
            (Core.Audio.LoudnessLevel.Off, "关"),
            (Core.Audio.LoudnessLevel.Quiet, "安静"),
            (Core.Audio.LoudnessLevel.Normal, "正常"),
            (Core.Audio.LoudnessLevel.Loud, "大声"),
        })
        {
            var rb = new RadioButton { Content = label, GroupName = "LoudnessLevel", MinWidth = 0, IsChecked = lvl == music.LoudnessLevel };
            AutomationProperties.SetName(rb, $"音量均衡：{label}");
            rb.Checked += (_, _) => { if (!syncingQuality && lvl != music.LoudnessLevel) music.SetLoudnessLevel(lvl); };
            loudLevelRow.Children.Add(rb);
            loudLevelButtons[lvl] = rb;
        }
        var loudBox = Ui.Column(6, Ui.Text("音量均衡", size: 14, foreground: Ui.Brush("TextPrimaryBrush")), loudLevelRow);
        AutomationProperties.SetName(loudBox, "音量均衡");
        quality.Children.Add(loudBox);

        var loudModeButtons = new Dictionary<Core.Audio.LoudnessMode, RadioButton>();
        var loudModeRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 20 };
        foreach (var (mode, label) in new[] { (Core.Audio.LoudnessMode.Album, "按专辑"), (Core.Audio.LoudnessMode.Track, "按歌曲") })
        {
            var rb = new RadioButton { Content = label, GroupName = "LoudnessMode", MinWidth = 0, IsChecked = mode == music.LoudnessMode };
            AutomationProperties.SetName(rb, $"音量均衡方式：{label}");
            rb.Checked += (_, _) => { if (!syncingQuality && mode != music.LoudnessMode) music.SetLoudnessMode(mode); };
            loudModeRow.Children.Add(rb);
            loudModeButtons[mode] = rb;
        }
        var loudModeBox = Ui.Column(6, Ui.Text("均衡方式", size: 14, foreground: Ui.Brush("TextPrimaryBrush")), loudModeRow);
        AutomationProperties.SetName(loudModeBox, "均衡方式");
        loudModeBox.Visibility = music.LoudnessLevel == Core.Audio.LoudnessLevel.Off ? Visibility.Collapsed : Visibility.Visible;
        quality.Children.Add(loudModeBox);

        var rgButtons = new Dictionary<ReplayGainMode, RadioButton>();
        var rgRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 20 };
        foreach (var (mode, label) in new[] { (ReplayGainMode.Album, "按专辑"), (ReplayGainMode.Track, "按歌曲"), (ReplayGainMode.Off, "不使用") })
        {
            var rb = new RadioButton { Content = label, GroupName = "ReplayGain", MinWidth = 0, IsChecked = mode == music.ReplayGain };
            AutomationProperties.SetName(rb, $"回放增益：{label}");
            rb.Checked += (_, _) => { if (!syncingQuality && mode != music.ReplayGain) music.SetReplayGain(mode); };
            rgRow.Children.Add(rb);
            rgButtons[mode] = rb;
        }
        var rgBox = Ui.Column(6, Ui.Text("回放增益", size: 14, foreground: Ui.Brush("TextPrimaryBrush")), rgRow);
        AutomationProperties.SetName(rgBox, "回放增益");
        rgBox.Visibility = music.LoudnessLevel == Core.Audio.LoudnessLevel.Off ? Visibility.Visible : Visibility.Collapsed;
        quality.Children.Add(rgBox);

        var loudNote = Ui.Text("按曲库响度统一不同专辑的音量（安静 −18 / 正常 −14 / 大声 −11 LUFS），带防削波峰值保护；开启音量均衡后接管回放增益，关闭时恢复使用上方的回放增益设置。", "MutedTextStyle");
        loudNote.TextWrapping = TextWrapping.Wrap;
        quality.Children.Add(loudNote);

        void SyncQuality()
        {
            syncingQuality = true;
            if (wifiButtons.TryGetValue(music.WifiQuality, out var wb)) wb.IsChecked = true;
            if (cellButtons.TryGetValue(music.CellularQuality, out var cb)) cb.IsChecked = true;
            if (loudLevelButtons.TryGetValue(music.LoudnessLevel, out var lb)) lb.IsChecked = true;
            if (loudModeButtons.TryGetValue(music.LoudnessMode, out var mb)) mb.IsChecked = true;
            if (rgButtons.TryGetValue(music.ReplayGain, out var rgb)) rgb.IsChecked = true;
            bool loudOff = music.LoudnessLevel == Core.Audio.LoudnessLevel.Off;
            loudModeBox.Visibility = loudOff ? Visibility.Collapsed : Visibility.Visible;
            rgBox.Visibility = loudOff ? Visibility.Visible : Visibility.Collapsed;
            syncingQuality = false;
        }
        On(() => music.PlayerChanged += SyncQuality, () => music.PlayerChanged -= SyncQuality);

        var look = Section("外观");
        var themeRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 20 };
        foreach (var (theme, label) in new[] { (ThemeChoice.Dark, "深色"), (ThemeChoice.Light, "浅色"), (ThemeChoice.System, "跟随系统") })
        {
            var rb = new RadioButton { Content = label, GroupName = "Theme", MinWidth = 0, IsChecked = theme == shell.Theme };
            AutomationProperties.SetName(rb, $"主题：{label}");
            rb.Checked += (_, _) => { if (theme != shell.Theme) shell.SetTheme(theme); };
            themeRow.Children.Add(rb);
        }
        var themeBox = Ui.Column(6, Ui.Text("主题", size: 14, foreground: Ui.Brush("TextPrimaryBrush")), themeRow);
        AutomationProperties.SetName(themeBox, "主题");
        look.Children.Add(themeBox);
        bool syncingZoom = false;
        var zoomRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 20 };
        foreach (var z in Zooms)
        {
            var rb = new RadioButton { Content = $"{z * 100:0}%", GroupName = "UiZoom", MinWidth = 0, IsChecked = Math.Abs(z - shell.Zoom) < 0.001 };
            rb.Checked += (_, _) => { if (!syncingZoom && Math.Abs(z - shell.Zoom) > 0.001) shell.SetZoom(z); };
            zoomRow.Children.Add(rb);
        }
        var zoomBox = Ui.Column(6, Ui.Text("界面缩放", size: 14, foreground: Ui.Brush("TextPrimaryBrush")), zoomRow);
        AutomationProperties.SetName(zoomBox, "界面缩放");
        look.Children.Add(zoomBox);
        var zoomNote = Ui.Text("整个窗口一起缩放，像浏览器的缩放一样；也可以按 Ctrl + = 和 Ctrl + -，Ctrl + 0 恢复 100%。", "MutedTextStyle");
        zoomNote.TextWrapping = TextWrapping.Wrap;
        look.Children.Add(zoomNote);

        var output = Section("输出设备", "这台电脑上的音频输出设备。选“系统默认设备”时跟随 Windows 的设置。");
        var devices = new ComboBox { Header = "输出设备", MinWidth = 360 };
        output.Children.Add(devices);
        bool syncingDevices = false;
        void SyncDeviceSelection()
        {
            if (devices.Items.Count == 0) return;
            syncingDevices = true;
            int idx = 0;
            for (int i = 0; i < devices.Items.Count; i++)
            {
                if (devices.Items[i] is ComboBoxItem { Tag: string id } && id == music.OutputId) { idx = i; break; }
            }
            if (devices.SelectedIndex != idx) devices.SelectedIndex = idx;
            syncingDevices = false;
        }
        On(() => music.PlayerChanged += SyncDeviceSelection, () => music.PlayerChanged -= SyncDeviceSelection);
        _ = FillDevices(devices, () => syncingDevices);

        var acc = Section("账号", "歌单、喜欢、播放次数和“接着听”的队列都保存在这个服务器上，所有设备共用。");
        acc.Children.Add(Fact("服务器", music.Client.Login.Server));
        if (SubsonicClient.IsPlainOverInternet(music.Client.Login.Server))
        {
            var plain = Ui.Note(Glyphs.Error, "这个服务器用的是明文 HTTP：登录令牌会随每个请求明文经过互联网，被截获就能冒用你的账号。在服务器上配好 HTTPS 后，退出登录，再用 https:// 地址重新登录。", Ui.Brush("WarnBrush"));
            plain.Margin = new Thickness(196, 0, 0, 0); // under the value, past Fact's 180 px key and 16 px gap
            acc.Children.Add(plain);
        }
        acc.Children.Add(Fact("用户", music.Client.Login.User));
        acc.Children.Add(Fact("这台设备的名字", music.Client.ClientName));
        acc.Children.Add(Fact("登录方式", music.Client.Login.IsApiKey ? "在浏览器中登录（应用密钥，可在服务器网页上撤销）" : "用户名和密码"));
        acc.Children.Add(Fact("登录信息保存在", music.Client.Login.IsApiKey ? "Windows 凭据管理器（只有这台电脑的应用密钥，没有密码）" : "Windows 凭据管理器（只有令牌，没有密码）"));
        var signOutButton = Ui.PillButton(Ui.Row(8, Ui.Icon(Glyphs.SignOut, 14), Ui.Text("退出登录")), "退出登录", onCard: true);
        signOutButton.Click += async (_, _) => await signOut();
        acc.Children.Add(signOutButton);

        AddUpdates(Section("更新", "有新版本时右上角会出现提示。安装时下载这台电脑架构的安装程序，按 GitHub 记录的 SHA-256 校验，然后关闭程序、打开安装程序；登录和设置保留。"), shell.Updates);

        var keys = Section("键盘快捷键");
        foreach (var (k, what) in new[] { ("空格", "播放 / 暂停"), ("Ctrl + →  /  Ctrl + ←", "下一首 / 上一首"), ("Ctrl + ↑  /  Ctrl + ↓", "音量"), ("Alt + ↑  /  Alt + ↓", "在播放队列里移动选中的歌曲"), ("Ctrl + K  或  /", "搜索"), ("Alt + ←", "后退"), ("Alt + Shift + B", "喜欢正在播放的歌曲"), ("Ctrl + =  /  Ctrl + -  /  Ctrl + 0", "放大 / 缩小 / 恢复 100%"), ("媒体键", "播放、暂停、上一首、下一首（在别的设备上播放时，控制那一台）") })
            keys.Children.Add(Fact(k, what));

        var advanced = Section("高级");
        bool syncingCore = false;
        var coreButtons = new Dictionary<Core.Audio.AudioCore, RadioButton>();
        var coreRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 20 };
        foreach (var (core, label) in new[] { (Core.Audio.AudioCore.Native, "新（自带解码）"), (Core.Audio.AudioCore.Legacy, "旧（Windows Media Foundation）") })
        {
            var rb = new RadioButton { Content = label, GroupName = "PlaybackCore", MinWidth = 0, IsChecked = core == music.PlaybackCore };
            rb.Checked += (_, _) => { if (!syncingCore && core != music.PlaybackCore) music.SetPlaybackCore(core); };
            coreRow.Children.Add(rb);
            coreButtons[core] = rb;
        }
        var coreBox = Ui.Column(6, Ui.Text("播放核心", size: 14, foreground: Ui.Brush("TextPrimaryBrush")), coreRow);
        AutomationProperties.SetName(coreBox, "播放核心");
        var coreNote = Ui.Text("新核心自带 FLAC、Opus、WAV 和 MP3 解码，支持按寻址表即时跳进度和精确无缝衔接；如遇问题可随时切回旧核心。", "MutedTextStyle");
        coreNote.TextWrapping = TextWrapping.Wrap;
        var alwaysOriginal = new ToggleSwitch { Header = "始终用原文件", IsOn = music.AlwaysOriginal };
        AutomationProperties.SetName(alwaysOriginal, "始终用原文件");
        alwaysOriginal.Toggled += (_, _) => { if (!syncingCore && alwaysOriginal.IsOn != music.AlwaysOriginal) music.SetAlwaysOriginal(alwaysOriginal.IsOn); };
        advanced.Children.Add(alwaysOriginal);
        var originalNote = Ui.Text("开启后对本机可直接解码的格式始终请求服务器原始文件（音质设置不生效）；无法直解的格式（如 DSF/APE/WMA）仍请服务器转码以便正常播放。", "MutedTextStyle");
        originalNote.TextWrapping = TextWrapping.Wrap;
        advanced.Children.Add(originalNote);
        advanced.Children.Add(coreBox);
        advanced.Children.Add(coreNote);
        void SyncCore()
        {
            syncingCore = true;
            if (coreButtons.TryGetValue(music.PlaybackCore, out var rb)) rb.IsChecked = true;
            alwaysOriginal.IsOn = music.AlwaysOriginal;
            syncingCore = false;
        }
        On(() => music.PlayerChanged += SyncCore, () => music.PlayerChanged -= SyncCore);

        var about = Section("关于");
        about.Children.Add(Fact("程序", $"Sonus {typeof(App).Assembly.GetName().Version?.ToString(3)} · WinUI 3"));
        about.Children.Add(Fact("服务器", music.Server.Version));
        about.Children.Add(Fact("协议", $"Subsonic API {music.Server.ApiVersion}{(music.Server.OpenSubsonic ? " + OpenSubsonic" : "")}"));
        about.Children.Add(Fact("数据目录", AppPaths.DataDirectory));
        var noticesBtn = Ui.PillButton("第三方开源许可", "第三方开源许可", onCard: true);
        noticesBtn.Click += async (_, _) => await ShowThirdPartyNoticesAsync();
        about.Children.Add(noticesBtn);
        var note = Ui.Text("音乐文件夹、用户和 Last.fm 在服务器的网页里设置。", "MutedTextStyle"); note.TextWrapping = TextWrapping.Wrap;
        about.Children.Add(note);
    }

    private async Task ShowThirdPartyNoticesAsync()
    {
        string path = Path.Combine(AppContext.BaseDirectory, "THIRD-PARTY-NOTICES.txt");
        string text;
        try
        {
            text = File.Exists(path)
                ? await File.ReadAllTextAsync(path)
                : "未找到 THIRD-PARTY-NOTICES.txt。";
        }
        catch (Exception ex)
        {
            text = $"无法读取 THIRD-PARTY-NOTICES.txt：{ex.Message}";
        }
        var body = new TextBlock
        {
            Text = text,
            TextWrapping = TextWrapping.Wrap,
            IsTextSelectionEnabled = true,
            FontFamily = new FontFamily("Consolas"),
            FontSize = 12,
        };
        var dialog = Ui.ThemeDialog(new ContentDialog
        {
            XamlRoot = XamlRoot,
            Title = "第三方开源许可",
            CloseButtonText = "关闭",
            Content = new ScrollViewer
            {
                MaxHeight = 460,
                MinWidth = 540,
                Content = body,
            },
        });
        await dialog.ShowAsync();
    }

    /// <summary>
    /// 设置 › 更新, as Lumen's 设置 › 关于: where things stand, 检查更新 / 安装更新, the daily check and test versions, and
    /// where updates come from (the public repository's releases, nothing to sign in with).
    /// </summary>
    private void AddUpdates(StackPanel section, Updates.UpdateService updates)
    {
        var settings = updates.Settings;
        var status = Ui.Text("", size: 13, foreground: Ui.Brush("TextPrimaryBrush"));
        status.TextWrapping = TextWrapping.Wrap;
        AutomationProperties.SetName(status, "更新状态");
        AutomationProperties.SetLiveSetting(status, AutomationLiveSetting.Polite);
        var ring = new ProgressRing { Width = 18, Height = 18, IsActive = false, VerticalAlignment = VerticalAlignment.Center };
        var check = Ui.PillButton(Ui.Row(8, Ui.Icon(Glyphs.Refresh, 14), Ui.Text("检查更新")), "检查更新", onCard: true);
        var install = new Button { Content = "安装更新", Style = Ui.Style("AccentButtonStyle"), Padding = new Thickness(20, 8, 20, 8), CornerRadius = new CornerRadius(18) };
        AutomationProperties.SetName(install, "安装更新");
        var auto = new ToggleSwitch { Header = "启动时自动检查（每天一次）", IsOn = settings.AutoCheckUpdates };
        var pre = new ToggleSwitch { Header = "接收测试版", IsOn = settings.UpdatePrerelease };

        string repository = Core.Updates.GitHubUpdates.Repository;
        var sourceNote = Ui.Note(Glyphs.Info, $"更新来自 GitHub 上 Sonus 的公开仓库（{repository}）的发布版，不用登录。");
        var link = new HyperlinkButton { Content = "在 GitHub 上查看所有版本", NavigateUri = new Uri($"https://github.com/{repository}/releases"), Padding = new Thickness(0), MinHeight = SonusValues.Size.MinTarget, Margin = new Thickness(22, -10, 0, 0) };

        string current = Updates.UpdateService.CurrentText;
        void Sync(string? message = null)
        {
            var available = updates.Available;
            install.Visibility = available is null ? Visibility.Collapsed : Visibility.Visible;
            string last = settings.LastUpdateCheck is { } at ? $"上次检查：{at.ToLocalTime():yyyy-MM-dd HH:mm}。" : "";
            status.Text = message ?? (available is { } r ? $"当前版本 {current}，发现新版本 {r.DisplayVersion}{(r.IsPrerelease ? "（测试版）" : "")}。"
                : $"当前版本 {current}。{last}");
        }
        check.Click += async (_, _) =>
        {
            check.IsEnabled = false; ring.IsActive = true;
            try { Sync((await updates.CheckAsync()) is null ? $"当前版本 {current}，已是最新版本。" : null); }
            catch (Core.Updates.UpdateException ex) { Sync(ex.Message); }
            finally { ring.IsActive = false; check.IsEnabled = true; }
        };
        install.Click += async (_, _) => { if (updates.Available is { } r) await Updates.UpdateDialog.ShowAsync(XamlRoot, updates, r); };
        auto.Toggled += (_, _) => { settings.AutoCheckUpdates = auto.IsOn; settings.Save(); };
        pre.Toggled += (_, _) => { settings.UpdatePrerelease = pre.IsOn; settings.Save(); };
        void OnAvailable() => Sync();
        On(() => updates.AvailableChanged += OnAvailable, () => updates.AvailableChanged -= OnAvailable);
        Sync();

        section.Children.Add(status);
        section.Children.Add(Ui.Row(12, check, install, ring));
        section.Children.Add(auto);
        section.Children.Add(pre);
        section.Children.Add(sourceNote);
        section.Children.Add(link);
    }

    /// <summary>The zoom steps offered (the keyboard steps through the same ones).</summary>
    public static readonly double[] Zooms = [0.8, 0.9, 1.0, 1.1, 1.25];

    private static Grid Fact(string key, string value)
    {
        var g = new Grid { ColumnSpacing = 16 };
        g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(180) });
        g.ColumnDefinitions.Add(new ColumnDefinition());
        g.Children.Add(Ui.Text(key, "MutedTextStyle"));
        var v = Ui.Text(value, size: 13, foreground: Ui.Brush("TextPrimaryBrush"));
        v.IsTextSelectionEnabled = true; v.TextWrapping = TextWrapping.Wrap;
        Grid.SetColumn(v, 1);
        g.Children.Add(v);
        return g;
    }

    private async Task FillDevices(ComboBox box, Func<bool> isSyncing)
    {
        try
        {
            var list = await AudioEngine.OutputDevicesAsync();
            foreach (var d in list) box.Items.Add(new ComboBoxItem { Content = d.IsDefault && d.Id.Length > 0 ? $"{d.Name}（当前默认）" : d.Name, Tag = d.Id });
            box.SelectedIndex = Math.Max(0, list.FindIndex(d => d.Id == Music.OutputId));
            box.SelectionChanged += (_, _) => { if (!isSyncing() && box.SelectedItem is ComboBoxItem { Tag: string id } && id != Music.OutputId) _ = Shell.Run(() => Music.SetOutputAsync(id)); };
        }
        catch (Exception ex) { box.Items.Add(new ComboBoxItem { Content = "无法列出输出设备：" + ex.Message }); }
    }
}
